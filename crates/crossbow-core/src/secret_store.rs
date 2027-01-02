//! Local secret protection for subscription URLs, node credentials, and copies
//! of those values. Payloads use AES-256-GCM with versioned headers and AAD
//! binding purpose/metadata. The data key is protected with the operating
//! system where that is the normal method:
//!
//! - Windows: DPAPI for the current user (v2 adds optional entropy)
//! - macOS: Keychain (stable `store.id` account with legacy path-hash migration)
//! - Linux: Secret Service (GNOME Keyring / KWallet) when available; otherwise
//!   a strict 0600 key file beside the data directory, automatically migrated
//!   back into Secret Service once it becomes available again
//!
//! This module does not invent a cipher. A failed decrypt returns an error and
//! never replaces the caller's bytes.

#[cfg(any(target_os = "macos", target_os = "linux", test))]
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use pbkdf2::pbkdf2_hmac;
#[cfg(any(target_os = "macos", target_os = "linux", test))]
use sha2::Digest;
use sha2::Sha256;
use zeroize::Zeroize;

use crate::secure_write;
use crate::{Error, Result};

const MAGIC_V1: &[u8; 8] = b"CBXEN1\0\0";
const MAGIC_V2: &[u8; 8] = b"CBXEN2\0\0";
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;
pub(crate) const KEY_FILE: &str = "store.key";
#[cfg(any(target_os = "macos", target_os = "linux", test))]
pub(crate) const KEY_ID_FILE: &str = "store.id";
const MAX_SEAL_FILE_BYTES: u64 = 16 * 1024 * 1024;
#[cfg(any(target_os = "macos", target_os = "linux", test))]
const MAX_KEY_ID_BYTES: u64 = 128;
#[cfg(windows)]
const MAX_DPAPI_KEY_BYTES: u64 = 64 * 1024;
#[cfg(windows)]
const DPAPI_KEY_MAGIC_V2: &[u8; 8] = b"CBXDP2\0\0";
#[cfg(windows)]
const DPAPI_ENTROPY_V2: &[u8] = b"com.richard.crossbow.store.master-key.v2";

const PACKAGE_FORMAT: &str = "crossbow-sealed-package";
const PACKAGE_KDF: &str = "pbkdf2-sha256";
const PACKAGE_ITERATIONS: u32 = 600_000;
const MIN_PACKAGE_ITERATIONS: u32 = 100_000;
const MAX_PACKAGE_ITERATIONS: u32 = 2_000_000;
const MIN_PACKAGE_SALT_LEN: usize = 16;
const MIN_PASSWORD_CHARS: usize = 8;

/// Cryptographic domain separator bound into v2 AES-256-GCM AAD so ciphertexts
/// cannot be swapped between different file purposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SealPurpose {
    Store,
    RuntimeConfig,
}

impl SealPurpose {
    fn id(self) -> u8 {
        match self {
            SealPurpose::Store => 1,
            SealPurpose::RuntimeConfig => 2,
        }
    }

    fn aad(self) -> &'static [u8] {
        match self {
            SealPurpose::Store => b"CBXEN2\0\0\x01store",
            SealPurpose::RuntimeConfig => b"CBXEN2\0\0\x02runtime-config",
        }
    }
}

pub fn is_sealed(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC_V2) || bytes.starts_with(MAGIC_V1)
}

pub fn is_sealed_v2(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC_V2)
}

pub fn is_sealed_package(bytes: &[u8]) -> bool {
    serde_json::from_slice::<SealedPackage>(bytes)
        .ok()
        .is_some_and(|package| package.format == PACKAGE_FORMAT && matches!(package.version, 1 | 2))
}

/// Encrypt `plaintext` for `store.json` / snapshots under `data_dir`.
pub fn seal(data_dir: &Path, plaintext: &[u8]) -> Result<Vec<u8>> {
    seal_with_purpose(data_dir, plaintext, SealPurpose::Store)
}

/// Encrypt `plaintext` for files that live under `data_dir` with explicit AAD purpose.
pub fn seal_with_purpose(
    data_dir: &Path,
    plaintext: &[u8],
    purpose: SealPurpose,
) -> Result<Vec<u8>> {
    let mut key = get_or_create_master_key(data_dir)?;
    let sealed = seal_v2_with_key(&key, plaintext, purpose);
    key.zeroize();
    sealed
}

/// Decrypt a sealed `store.json` / snapshot blob (v2 with AAD or legacy v1).
/// Plaintext is rejected here.
pub fn unseal(data_dir: &Path, bytes: &[u8]) -> Result<Vec<u8>> {
    unseal_with_purpose(data_dir, bytes, SealPurpose::Store)
}

/// Decrypt a sealed blob with explicit expected purpose (v2 enforces purpose AAD;
/// legacy v1 stays read-only compatible).
pub fn unseal_with_purpose(
    data_dir: &Path,
    bytes: &[u8],
    expected_purpose: SealPurpose,
) -> Result<Vec<u8>> {
    if !is_sealed(bytes) {
        return Err(Error::Secret("not a sealed Crossbow blob".into()));
    }
    let mut key = load_existing_master_key(data_dir)?;
    let opened = unseal_with_key_and_purpose(&key, bytes, expected_purpose);
    key.zeroize();
    opened
}

/// Strictly decode a sealed store blob. Plaintext is rejected by default to
/// prevent silent downgrade attacks.
pub fn decode(data_dir: &Path, bytes: &[u8]) -> Result<Vec<u8>> {
    unseal(data_dir, bytes)
}

/// Explicit migration helper: decrypts sealed blobs and allows legacy plaintext
/// only on initial upgrade/migration call sites.
pub fn decode_with_legacy_plaintext(data_dir: &Path, bytes: &[u8]) -> Result<Vec<u8>> {
    if is_sealed(bytes) {
        unseal(data_dir, bytes)
    } else {
        Ok(bytes.to_vec())
    }
}

pub fn seal_package(plaintext: &[u8], password: &str) -> Result<Vec<u8>> {
    validate_password(password)?;
    let mut salt = [0u8; 16];
    fill_random(&mut salt)?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    fill_random(&mut nonce_bytes)?;
    let mut package = SealedPackage {
        format: PACKAGE_FORMAT.into(),
        version: 2,
        kdf: PACKAGE_KDF.into(),
        iterations: PACKAGE_ITERATIONS,
        salt: b64(&salt),
        nonce: b64(&nonce_bytes),
        ciphertext: String::new(),
    };
    let aad = package_v2_aad(&package);
    let mut key = derive_package_key(password, &salt, PACKAGE_ITERATIONS);
    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|_| Error::Secret("could not initialize AES-256-GCM".into()))?;
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: plaintext,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| Error::Secret("could not encrypt sealed package".into()));
    key.zeroize();
    package.ciphertext = b64(&ciphertext?);
    serde_json::to_vec_pretty(&package).map_err(Error::from)
}

pub fn unseal_package(bytes: &[u8], password: &str) -> Result<Vec<u8>> {
    let package: SealedPackage = serde_json::from_slice(bytes)
        .map_err(|_| Error::Secret("sealed package is unreadable".into()))?;
    if package.format != PACKAGE_FORMAT
        || !matches!(package.version, 1 | 2)
        || package.kdf != PACKAGE_KDF
    {
        return Err(Error::Secret("sealed package format is unsupported".into()));
    }
    if !(MIN_PACKAGE_ITERATIONS..=MAX_PACKAGE_ITERATIONS).contains(&package.iterations) {
        return Err(Error::Secret(
            "sealed package KDF parameters are unsupported".into(),
        ));
    }
    let salt = unb64(&package.salt)?;
    if salt.len() < MIN_PACKAGE_SALT_LEN {
        return Err(Error::Secret("sealed package salt is invalid".into()));
    }
    let nonce = unb64(&package.nonce)?;
    let ciphertext = unb64(&package.ciphertext)?;
    if nonce.len() != NONCE_LEN {
        return Err(Error::Secret("sealed package nonce is invalid".into()));
    }
    if ciphertext.len() < 16 {
        return Err(Error::Secret(
            "sealed package ciphertext is truncated".into(),
        ));
    }
    let mut key = derive_package_key(password, &salt, package.iterations);
    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|_| Error::Secret("could not initialize AES-256-GCM".into()))?;
    let aad = if package.version == 2 {
        package_v2_aad(&package)
    } else {
        String::new()
    };
    let opened = cipher
        .decrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: &ciphertext,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| Error::Secret("could not decrypt local secrets".into()));
    key.zeroize();
    opened
}

fn package_v2_aad(package: &SealedPackage) -> String {
    format!(
        "crossbow-sealed-package:v2:{}:{}:{}:{}:{}:{}",
        package.format,
        package.version,
        package.kdf,
        package.iterations,
        package.salt,
        package.nonce
    )
}

pub fn validate_password(password: &str) -> Result<()> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(Error::Secret(
            "config package password must be at least 8 characters".into(),
        ));
    }
    Ok(())
}

fn seal_v2_with_key(
    key: &[u8; KEY_LEN],
    plaintext: &[u8],
    purpose: SealPurpose,
) -> Result<Vec<u8>> {
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|_| Error::Secret("could not initialize AES-256-GCM".into()))?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    fill_random(&mut nonce_bytes)?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(
            nonce,
            Payload {
                msg: plaintext,
                aad: purpose.aad(),
            },
        )
        .map_err(|_| Error::Secret("could not encrypt local secrets".into()))?;
    let mut out = Vec::with_capacity(MAGIC_V2.len() + 1 + NONCE_LEN + ciphertext.len());
    out.extend_from_slice(MAGIC_V2);
    out.push(purpose.id());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

#[cfg(test)]
fn seal_v1_with_key(key: &[u8; KEY_LEN], plaintext: &[u8]) -> Result<Vec<u8>> {
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|_| Error::Secret("could not initialize AES-256-GCM".into()))?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    fill_random(&mut nonce_bytes)?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plaintext)
        .map_err(|_| Error::Secret("could not encrypt local secrets".into()))?;
    let mut out = Vec::with_capacity(MAGIC_V1.len() + NONCE_LEN + ciphertext.len());
    out.extend_from_slice(MAGIC_V1);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

#[cfg(test)]
pub(crate) fn seal_v1_for_tests(data_dir: &Path, plaintext: &[u8]) -> Result<Vec<u8>> {
    let mut key = get_or_create_master_key(data_dir)?;
    let sealed = seal_v1_with_key(&key, plaintext);
    key.zeroize();
    sealed
}

fn unseal_with_key_and_purpose(
    key: &[u8; KEY_LEN],
    bytes: &[u8],
    expected_purpose: SealPurpose,
) -> Result<Vec<u8>> {
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|_| Error::Secret("could not initialize AES-256-GCM".into()))?;
    if bytes.starts_with(MAGIC_V2) {
        let header_len = MAGIC_V2.len() + 1;
        if bytes.len() < header_len + NONCE_LEN + 16 {
            return Err(Error::Secret("sealed blob is truncated".into()));
        }
        if bytes[MAGIC_V2.len()] != expected_purpose.id() {
            return Err(Error::Secret("sealed blob purpose mismatch".into()));
        }
        let nonce = Nonce::from_slice(&bytes[header_len..header_len + NONCE_LEN]);
        return cipher
            .decrypt(
                nonce,
                Payload {
                    msg: &bytes[header_len + NONCE_LEN..],
                    aad: expected_purpose.aad(),
                },
            )
            .map_err(|_| Error::Secret("could not decrypt local secrets".into()));
    }
    if bytes.starts_with(MAGIC_V1) {
        let header_len = MAGIC_V1.len();
        if bytes.len() < header_len + NONCE_LEN + 16 {
            return Err(Error::Secret("sealed blob is truncated".into()));
        }
        let nonce = Nonce::from_slice(&bytes[header_len..header_len + NONCE_LEN]);
        return cipher
            .decrypt(nonce, &bytes[header_len + NONCE_LEN..])
            .map_err(|_| Error::Secret("could not decrypt local secrets".into()));
    }
    Err(Error::Secret("not a sealed Crossbow blob".into()))
}

fn load_existing_master_key(data_dir: &Path) -> Result<[u8; KEY_LEN]> {
    load_master_key(data_dir)?
        .ok_or_else(|| Error::Secret("local encryption key is missing".into()))
}

fn get_or_create_master_key(data_dir: &Path) -> Result<[u8; KEY_LEN]> {
    secure_write::ensure_private_dir(data_dir)?;
    if let Some(existing) = load_master_key(data_dir)? {
        return Ok(existing);
    }
    let mut key = [0u8; KEY_LEN];
    fill_random(&mut key)?;
    let stored = store_master_key(data_dir, &key);
    if let Err(error) = stored {
        key.zeroize();
        return Err(error);
    }
    Ok(key)
}

fn key_path(data_dir: &Path) -> PathBuf {
    data_dir.join(KEY_FILE)
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn key_id_path(data_dir: &Path) -> PathBuf {
    data_dir.join(KEY_ID_FILE)
}

pub(crate) fn fill_random(buf: &mut [u8]) -> Result<()> {
    getrandom::fill(buf).map_err(|error| Error::Secret(format!("random source failed: {error}")))
}

fn derive_package_key(password: &str, salt: &[u8], iterations: u32) -> [u8; KEY_LEN] {
    let mut key = [0u8; KEY_LEN];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), salt, iterations, &mut key);
    key
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn unb64(value: &str) -> Result<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(value)
        .map_err(|_| Error::Secret("sealed package encoding is invalid".into()))
}

fn map_strict_key_read_error(error: io::Error) -> Error {
    #[cfg(unix)]
    let is_symlink = error.raw_os_error() == Some(libc::ELOOP);
    #[cfg(not(unix))]
    let is_symlink = false;
    if is_symlink || error.kind() == io::ErrorKind::InvalidInput {
        Error::Secret(format!(
            "local key file rejected (symlink, reparse point, or non-regular file): {error}"
        ))
    } else if error.kind() == io::ErrorKind::PermissionDenied {
        Error::Secret(format!(
            "local key file permission/ownership check failed: {error}"
        ))
    } else if error.kind() == io::ErrorKind::InvalidData {
        Error::Secret(format!("local key file size is invalid: {error}"))
    } else {
        Error::Io(error)
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SealedPackage {
    format: String,
    version: u32,
    kdf: String,
    iterations: u32,
    salt: String,
    nonce: String,
    ciphertext: String,
}

#[cfg(windows)]
fn load_master_key(data_dir: &Path) -> Result<Option<[u8; KEY_LEN]>> {
    let path = key_path(data_dir);
    let blob = match secure_write::read_private_file_strict(&path, MAX_DPAPI_KEY_BYTES) {
        Ok(blob) => blob,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(map_strict_key_read_error(error)),
    };
    if let Some(rest) = blob.strip_prefix(DPAPI_KEY_MAGIC_V2) {
        dpapi_unprotect(rest, Some(DPAPI_ENTROPY_V2)).map(Some)
    } else {
        let key = dpapi_unprotect(&blob, None)?;
        let _ = store_master_key(data_dir, &key);
        Ok(Some(key))
    }
}

#[cfg(windows)]
fn store_master_key(data_dir: &Path, key: &[u8; KEY_LEN]) -> Result<()> {
    let protected = dpapi_protect(key, Some(DPAPI_ENTROPY_V2))?;
    let mut blob = Vec::with_capacity(DPAPI_KEY_MAGIC_V2.len() + protected.len());
    blob.extend_from_slice(DPAPI_KEY_MAGIC_V2);
    blob.extend_from_slice(&protected);
    secure_write::write_private_atomic(&key_path(data_dir), &blob)?;
    Ok(())
}

#[cfg(windows)]
fn dpapi_protect(plaintext: &[u8], entropy: Option<&[u8]>) -> Result<Vec<u8>> {
    dpapi(plaintext, entropy, true)
}

#[cfg(windows)]
fn dpapi_unprotect(blob: &[u8], entropy: Option<&[u8]>) -> Result<[u8; KEY_LEN]> {
    let mut plain = dpapi(blob, entropy, false)?;
    let key = key_from_slice(&plain);
    plain.zeroize();
    key
}

#[cfg(windows)]
fn dpapi(input: &[u8], entropy: Option<&[u8]>, protect: bool) -> Result<Vec<u8>> {
    use windows_sys::Win32::Foundation::{LocalFree, FALSE};
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let cb_data = u32::try_from(input.len())
        .map_err(|_| Error::Secret("Windows DPAPI input too large".into()))?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cb_data,
        pbData: input.as_ptr().cast_mut(),
    };
    let entropy_blob = match entropy {
        Some(bytes) => Some(CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(bytes.len())
                .map_err(|_| Error::Secret("Windows DPAPI entropy too large".into()))?,
            pbData: bytes.as_ptr().cast_mut(),
        }),
        None => None,
    };
    let entropy_ptr = entropy_blob
        .as_ref()
        .map_or(std::ptr::null(), |blob| blob as *const CRYPT_INTEGER_BLOB);
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &in_blob,
                std::ptr::null(),
                entropy_ptr,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        } else {
            CryptUnprotectData(
                &in_blob,
                std::ptr::null_mut(),
                entropy_ptr,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        }
    };
    if ok == FALSE || out_blob.pbData.is_null() {
        return Err(Error::Secret("Windows DPAPI operation failed".into()));
    }
    let len = out_blob.cbData as usize;
    let bytes = unsafe { std::slice::from_raw_parts(out_blob.pbData, len) }.to_vec();
    if !protect {
        unsafe {
            std::slice::from_raw_parts_mut(out_blob.pbData, len).zeroize();
        }
    }
    unsafe {
        LocalFree(out_blob.pbData as _);
    }
    Ok(bytes)
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
#[derive(Debug)]
enum KeyringError {
    NoEntry,
    #[cfg_attr(all(not(test), target_os = "macos"), allow(dead_code))]
    Unavailable(String),
    Fatal(String),
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
trait KeyringStore {
    fn get(&self, account: &str) -> std::result::Result<Vec<u8>, KeyringError>;
    fn set(&self, account: &str, secret: &[u8]) -> std::result::Result<(), KeyringError>;
    fn delete(&self, account: &str);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
struct OsKeyringStore;

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl OsKeyringStore {
    fn entry(account: &str) -> std::result::Result<keyring::Entry, KeyringError> {
        keyring::Entry::new("com.richard.crossbow.store", account).map_err(|error| {
            #[cfg(target_os = "linux")]
            if matches!(
                error,
                keyring::Error::NoStorageAccess(_) | keyring::Error::PlatformFailure(_)
            ) {
                return KeyringError::Unavailable(format!(
                    "OS credential store unavailable: {error}"
                ));
            }
            KeyringError::Fatal(format!("OS credential store unavailable: {error}"))
        })
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl KeyringStore for OsKeyringStore {
    fn get(&self, account: &str) -> std::result::Result<Vec<u8>, KeyringError> {
        let entry = Self::entry(account)?;
        entry.get_secret().map_err(|error| match error {
            keyring::Error::NoEntry => KeyringError::NoEntry,
            #[cfg(target_os = "linux")]
            keyring::Error::NoStorageAccess(_) | keyring::Error::PlatformFailure(_) => {
                KeyringError::Unavailable(format!("Linux secret store unavailable: {error}"))
            }
            #[cfg(target_os = "macos")]
            other => KeyringError::Fatal(format!("macOS Keychain read failed: {other}")),
            #[cfg(target_os = "linux")]
            other => KeyringError::Fatal(format!("Linux secret store read failed: {other}")),
        })
    }

    fn set(&self, account: &str, secret: &[u8]) -> std::result::Result<(), KeyringError> {
        let entry = Self::entry(account)?;
        entry.set_secret(secret).map_err(|error| {
            #[cfg(target_os = "linux")]
            if matches!(
                error,
                keyring::Error::NoStorageAccess(_) | keyring::Error::PlatformFailure(_)
            ) {
                return KeyringError::Unavailable(format!(
                    "Linux secret store unavailable: {error}"
                ));
            }
            #[cfg(target_os = "macos")]
            {
                KeyringError::Fatal(format!(
                    "macOS Keychain is unavailable for the Crossbow data key: {error}"
                ))
            }
            #[cfg(target_os = "linux")]
            {
                KeyringError::Fatal(format!("Linux secret store write failed: {error}"))
            }
        })
    }

    fn delete(&self, account: &str) {
        if let Ok(entry) = Self::entry(account) {
            let _ = entry.delete_credential();
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn read_store_id(data_dir: &Path) -> Result<Option<String>> {
    let path = key_id_path(data_dir);
    let raw = match secure_write::read_bounded_regular_nofollow(&path, MAX_KEY_ID_BYTES) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(map_strict_key_read_error(error)),
    };
    let text = std::str::from_utf8(&raw)
        .map_err(|_| Error::Secret("local store identifier is invalid".into()))?;
    let id = text.trim();
    if !(32..=64).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::Secret("local store identifier is invalid".into()));
    }
    Ok(Some(id.to_ascii_lowercase()))
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn get_or_create_store_id(data_dir: &Path) -> Result<String> {
    if let Some(existing) = read_store_id(data_dir)? {
        return Ok(existing);
    }
    let mut bytes = [0u8; 16];
    fill_random(&mut bytes)?;
    let mut id = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut id, "{b:02x}");
    }
    secure_write::write_private_atomic(&key_id_path(data_dir), id.as_bytes())?;
    Ok(id)
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn stable_account_name(id: &str) -> String {
    format!("id:{id}")
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn legacy_path_account_name(data_dir: &Path) -> String {
    let canonical = fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    let mut hasher = Sha256::new();
    hasher.update(canonical.to_string_lossy().as_bytes());
    format!("{:x}", hasher.finalize())
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn cleanup_matching_fallback_key(data_dir: &Path, keyring_key: &[u8; KEY_LEN]) {
    let path = key_path(data_dir);
    if path.symlink_metadata().is_err() {
        return;
    }
    if let Ok(Some(mut file_key)) = load_fallback_key(data_dir) {
        let matches = file_key == *keyring_key;
        file_key.zeroize();
        if matches {
            let _ = secure_write::secure_remove_regular_nofollow(&path);
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn load_key_from_backend(
    data_dir: &Path,
    backend: &dyn KeyringStore,
    allow_fallback: bool,
) -> Result<Option<[u8; KEY_LEN]>> {
    if let Some(id) = read_store_id(data_dir)? {
        match backend.get(&stable_account_name(&id)) {
            Ok(mut secret) => {
                let key = key_from_slice(&secret)?;
                secret.zeroize();
                if allow_fallback {
                    cleanup_matching_fallback_key(data_dir, &key);
                }
                return Ok(Some(key));
            }
            Err(KeyringError::Unavailable(_)) if allow_fallback => {
                return load_fallback_key(data_dir);
            }
            Err(KeyringError::Unavailable(msg) | KeyringError::Fatal(msg)) => {
                return Err(Error::Secret(msg));
            }
            Err(KeyringError::NoEntry) => {}
        }
    }

    let legacy_account = legacy_path_account_name(data_dir);
    match backend.get(&legacy_account) {
        Ok(mut secret) => {
            let key = key_from_slice(&secret)?;
            secret.zeroize();
            if let Ok(id) = get_or_create_store_id(data_dir) {
                if backend.set(&stable_account_name(&id), &key).is_ok() {
                    backend.delete(&legacy_account);
                }
            }
            if allow_fallback {
                cleanup_matching_fallback_key(data_dir, &key);
            }
            return Ok(Some(key));
        }
        Err(KeyringError::Unavailable(_)) if allow_fallback => {
            return load_fallback_key(data_dir);
        }
        Err(KeyringError::Unavailable(msg) | KeyringError::Fatal(msg)) => {
            return Err(Error::Secret(msg));
        }
        Err(KeyringError::NoEntry) => {}
    }

    if !allow_fallback {
        return Ok(None);
    }

    let Some(mut key) = load_fallback_key(data_dir)? else {
        return Ok(None);
    };
    let id = match get_or_create_store_id(data_dir) {
        Ok(id) => id,
        Err(error) => {
            key.zeroize();
            return Err(error);
        }
    };
    match backend.set(&stable_account_name(&id), &key) {
        Ok(()) => {
            cleanup_matching_fallback_key(data_dir, &key);
        }
        Err(KeyringError::Unavailable(_)) => {}
        Err(KeyringError::Fatal(msg)) => {
            key.zeroize();
            return Err(Error::Secret(msg));
        }
        Err(KeyringError::NoEntry) => {
            key.zeroize();
            return Err(Error::Secret(
                "OS credential store rejected migrated key".into(),
            ));
        }
    }
    Ok(Some(key))
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn store_key_to_backend(
    data_dir: &Path,
    backend: &dyn KeyringStore,
    key: &[u8; KEY_LEN],
    allow_fallback: bool,
) -> Result<()> {
    let id = get_or_create_store_id(data_dir)?;
    match backend.set(&stable_account_name(&id), key) {
        Ok(()) => {
            if allow_fallback {
                cleanup_matching_fallback_key(data_dir, key);
            }
            Ok(())
        }
        Err(KeyringError::Unavailable(_)) if allow_fallback => {
            secure_write::write_private_atomic(&key_path(data_dir), key)?;
            Ok(())
        }
        Err(KeyringError::Unavailable(msg) | KeyringError::Fatal(msg)) => Err(Error::Secret(msg)),
        Err(KeyringError::NoEntry) => Err(Error::Secret(
            "OS credential store rejected key write".into(),
        )),
    }
}

/// On Linux, proactively migrate a legacy/fallback `store.key` back into Secret
/// Service whenever the keyring is available again. Returns `Ok(true)` if the
/// fallback key file was removed.
pub fn migrate_fallback_key_to_keyring(data_dir: &Path) -> Result<bool> {
    #[cfg(all(not(test), target_os = "linux"))]
    {
        match key_path(data_dir).symlink_metadata() {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(map_strict_key_read_error(error)),
        }
        let _ = load_keyring_key(data_dir)?;
        Ok(!key_path(data_dir).exists())
    }
    #[cfg(not(all(not(test), target_os = "linux")))]
    {
        let _ = data_dir;
        Ok(false)
    }
}

#[cfg(all(not(test), any(target_os = "macos", target_os = "linux")))]
fn load_master_key(data_dir: &Path) -> Result<Option<[u8; KEY_LEN]>> {
    load_keyring_key(data_dir)
}

#[cfg(all(not(test), any(target_os = "macos", target_os = "linux")))]
fn store_master_key(data_dir: &Path, key: &[u8; KEY_LEN]) -> Result<()> {
    store_keyring_key(data_dir, key)
}

// Unit tests use per-TempDir key files so running `cargo test` never pollutes
// the developer's login Keychain with orphaned entries. Dedicated keyring
// tests invoke `load_keyring_key` / `store_keyring_key` directly with cleanup.
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
fn load_master_key(data_dir: &Path) -> Result<Option<[u8; KEY_LEN]>> {
    load_fallback_key(data_dir)
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
fn store_master_key(data_dir: &Path, key: &[u8; KEY_LEN]) -> Result<()> {
    secure_write::write_private_atomic(&key_path(data_dir), key)?;
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[cfg_attr(all(test, target_os = "linux"), allow(dead_code))]
fn load_keyring_key(data_dir: &Path) -> Result<Option<[u8; KEY_LEN]>> {
    let backend = OsKeyringStore;
    load_key_from_backend(data_dir, &backend, cfg!(target_os = "linux"))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[cfg_attr(all(test, target_os = "linux"), allow(dead_code))]
fn store_keyring_key(data_dir: &Path, key: &[u8; KEY_LEN]) -> Result<()> {
    let backend = OsKeyringStore;
    store_key_to_backend(data_dir, &backend, key, cfg!(target_os = "linux"))
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn load_fallback_key(data_dir: &Path) -> Result<Option<[u8; KEY_LEN]>> {
    match secure_write::read_private_file_strict(&key_path(data_dir), KEY_LEN as u64) {
        Ok(mut bytes) => {
            let key = key_from_slice(&bytes);
            bytes.zeroize();
            key.map(Some)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(map_strict_key_read_error(error)),
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn load_master_key(data_dir: &Path) -> Result<Option<[u8; KEY_LEN]>> {
    match secure_write::read_private_file_strict(&key_path(data_dir), KEY_LEN as u64) {
        Ok(mut bytes) => {
            let key = key_from_slice(&bytes);
            bytes.zeroize();
            key.map(Some)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(map_strict_key_read_error(error)),
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn store_master_key(data_dir: &Path, key: &[u8; KEY_LEN]) -> Result<()> {
    secure_write::write_private_atomic(&key_path(data_dir), key)?;
    Ok(())
}

fn key_from_slice(bytes: &[u8]) -> Result<[u8; KEY_LEN]> {
    bytes
        .try_into()
        .map_err(|_| Error::Secret("stored data key has an unexpected length".into()))
}

/// Seal a runtime configuration file in place when it still holds plaintext.
pub fn seal_file_if_plaintext(data_dir: &Path, path: &Path) -> Result<bool> {
    seal_file_if_plaintext_with_purpose(data_dir, path, SealPurpose::RuntimeConfig)
}

/// Seal a file in place with bounded no-follow reads when it still holds plaintext.
pub fn seal_file_if_plaintext_with_purpose(
    data_dir: &Path,
    path: &Path,
    purpose: SealPurpose,
) -> Result<bool> {
    let raw = match secure_write::read_bounded_regular_nofollow(path, MAX_SEAL_FILE_BYTES) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(map_strict_key_read_error(error)),
    };
    if raw.is_empty() || is_sealed(&raw) {
        return Ok(false);
    }
    let sealed = seal_with_purpose(data_dir, &raw, purpose)?;
    secure_write::write_private_atomic(path, &sealed)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;

    #[derive(Default)]
    struct MockKeyring {
        entries: RefCell<HashMap<String, Vec<u8>>>,
        unavailable: Cell<bool>,
        reject_writes: Cell<bool>,
    }

    impl KeyringStore for MockKeyring {
        fn get(&self, account: &str) -> std::result::Result<Vec<u8>, KeyringError> {
            if self.unavailable.get() {
                return Err(KeyringError::Unavailable("mock locked".into()));
            }
            self.entries
                .borrow()
                .get(account)
                .cloned()
                .ok_or(KeyringError::NoEntry)
        }

        fn set(&self, account: &str, secret: &[u8]) -> std::result::Result<(), KeyringError> {
            if self.unavailable.get() {
                return Err(KeyringError::Unavailable("mock locked".into()));
            }
            if self.reject_writes.get() {
                return Err(KeyringError::Fatal("mock write rejected".into()));
            }
            self.entries
                .borrow_mut()
                .insert(account.to_string(), secret.to_vec());
            Ok(())
        }

        fn delete(&self, account: &str) {
            self.entries.borrow_mut().remove(account);
        }
    }

    #[test]
    fn seal_round_trip_v2_hides_plaintext_and_binds_purpose_aad() {
        let dir = tempfile::tempdir().unwrap();
        let secret = b"https://example.invalid/sub?token=s3cret-token";
        let sealed = seal(dir.path(), secret).unwrap();
        assert!(is_sealed(&sealed));
        assert!(is_sealed_v2(&sealed));
        assert!(!sealed.windows(secret.len()).any(|window| window == secret));
        assert_eq!(unseal(dir.path(), &sealed).unwrap(), secret);
        assert!(unseal_with_purpose(dir.path(), &sealed, SealPurpose::RuntimeConfig).is_err());

        let mut swapped_header = sealed.clone();
        swapped_header[MAGIC_V2.len()] = SealPurpose::RuntimeConfig.id();
        assert!(
            unseal_with_purpose(dir.path(), &swapped_header, SealPurpose::RuntimeConfig).is_err()
        );
    }

    #[test]
    fn legacy_v1_blob_reads_and_re_seals_as_v2() {
        let dir = tempfile::tempdir().unwrap();
        let secret = b"legacy-v1-secret";
        let v1 = seal_v1_for_tests(dir.path(), secret).unwrap();
        assert!(is_sealed(&v1));
        assert!(!is_sealed_v2(&v1));
        assert_eq!(unseal(dir.path(), &v1).unwrap(), secret);
        let upgraded = seal(dir.path(), secret).unwrap();
        assert!(is_sealed_v2(&upgraded));
        assert_eq!(unseal(dir.path(), &upgraded).unwrap(), secret);
    }

    #[test]
    fn decode_rejects_plaintext_unless_explicit_migration() {
        let dir = tempfile::tempdir().unwrap();
        let plain = br#"{"schema_version":2}"#;
        assert!(matches!(decode(dir.path(), plain), Err(Error::Secret(_))));
        assert_eq!(
            decode_with_legacy_plaintext(dir.path(), plain).unwrap(),
            plain
        );
        let sealed = seal(dir.path(), plain).unwrap();
        assert_eq!(decode(dir.path(), &sealed).unwrap(), plain);
    }

    #[test]
    fn tampered_blob_does_not_decrypt() {
        let dir = tempfile::tempdir().unwrap();
        let mut sealed = seal(dir.path(), b"secret-value").unwrap();
        let last = sealed.len() - 1;
        sealed[last] ^= 0xff;
        assert!(unseal(dir.path(), &sealed).is_err());
    }

    #[test]
    fn package_v2_binds_header_aad_and_reads_legacy_v1() {
        let plain = br#"{"package_version":2,"payload":{"profiles":[]}}"#;
        let sealed = seal_package(plain, "correct-horse").unwrap();
        assert!(is_sealed_package(&sealed));
        assert!(!sealed
            .windows(plain.len())
            .any(|window| window == plain.as_slice()));
        let mut pkg: serde_json::Value = serde_json::from_slice(&sealed).unwrap();
        assert_eq!(pkg["version"], 2);
        assert_eq!(unseal_package(&sealed, "correct-horse").unwrap(), plain);
        assert!(unseal_package(&sealed, "wrong-password").is_err());
        assert!(seal_package(plain, "short").is_err());

        // Tampering with version (v2 -> v1) fails GCM authentication because AAD differs.
        pkg["version"] = serde_json::json!(1);
        let tampered = serde_json::to_vec(&pkg).unwrap();
        assert!(unseal_package(&tampered, "correct-horse").is_err());

        // Legacy v1 package without AAD still decrypts cleanly.
        let salt = [7u8; 16];
        let key = derive_package_key("correct-horse", &salt, MIN_PACKAGE_ITERATIONS);
        let v1_blob = seal_v1_with_key(&key, plain).unwrap();
        let v1_pkg = serde_json::to_vec(&SealedPackage {
            format: PACKAGE_FORMAT.into(),
            version: 1,
            kdf: PACKAGE_KDF.into(),
            iterations: MIN_PACKAGE_ITERATIONS,
            salt: b64(&salt),
            nonce: b64(&v1_blob[MAGIC_V1.len()..MAGIC_V1.len() + NONCE_LEN]),
            ciphertext: b64(&v1_blob[MAGIC_V1.len() + NONCE_LEN..]),
        })
        .unwrap();
        assert!(is_sealed_package(&v1_pkg));
        assert_eq!(unseal_package(&v1_pkg, "correct-horse").unwrap(), plain);
    }

    #[test]
    fn unseal_with_missing_key_does_not_create_key_or_store_id() {
        let writer = tempfile::tempdir().unwrap();
        let sealed = seal(writer.path(), b"secret-value").unwrap();
        let reader = tempfile::tempdir().unwrap();
        let err = unseal(reader.path(), &sealed).unwrap_err();
        assert!(matches!(err, Error::Secret(_)));
        assert!(!key_path(reader.path()).exists());
        assert!(!key_id_path(reader.path()).exists());
    }

    #[test]
    fn unseal_package_rejects_excessive_iterations_and_short_salt() {
        let excessive = serde_json::to_vec(&SealedPackage {
            format: PACKAGE_FORMAT.into(),
            version: 2,
            kdf: PACKAGE_KDF.into(),
            iterations: u32::MAX,
            salt: b64(&[0u8; 16]),
            nonce: b64(&[0u8; NONCE_LEN]),
            ciphertext: b64(&[0u8; 32]),
        })
        .unwrap();
        assert!(matches!(
            unseal_package(&excessive, "correct-horse"),
            Err(Error::Secret(_))
        ));

        let short_salt = serde_json::to_vec(&SealedPackage {
            format: PACKAGE_FORMAT.into(),
            version: 2,
            kdf: PACKAGE_KDF.into(),
            iterations: MIN_PACKAGE_ITERATIONS,
            salt: b64(&[0u8; 8]),
            nonce: b64(&[0u8; NONCE_LEN]),
            ciphertext: b64(&[0u8; 32]),
        })
        .unwrap();
        assert!(matches!(
            unseal_package(&short_salt, "correct-horse"),
            Err(Error::Secret(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn fallback_key_and_seal_file_reject_symlink_and_loose_perms() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let real_key = dir.path().join("real.key");
        let mut raw_key = [0u8; KEY_LEN];
        fill_random(&mut raw_key).unwrap();
        secure_write::write_private_atomic(&real_key, &raw_key).unwrap();

        let key_file = key_path(dir.path());
        std::os::unix::fs::symlink(&real_key, &key_file).unwrap();
        let err = load_fallback_key(dir.path()).unwrap_err().to_string();
        assert!(err.contains("symlink"), "{err}");

        fs::remove_file(&key_file).unwrap();
        fs::write(&key_file, raw_key).unwrap();
        fs::set_permissions(&key_file, fs::Permissions::from_mode(0o644)).unwrap();
        let err = load_fallback_key(dir.path()).unwrap_err().to_string();
        assert!(err.contains("permission") || err.contains("0644"), "{err}");

        let target = dir.path().join("plain.yaml");
        fs::write(&target, b"secret: true").unwrap();
        let link = dir.path().join("config.yaml");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(seal_file_if_plaintext(dir.path(), &link).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"secret: true");
    }

    #[test]
    fn keyring_migration_moves_linux_fallback_and_survives_directory_rename() {
        let dir1 = tempfile::tempdir().unwrap();
        let mock = MockKeyring::default();
        let mut key = [0u8; KEY_LEN];
        fill_random(&mut key).unwrap();

        // 1. Keyring unavailable -> fallback key written to store.key.
        mock.unavailable.set(true);
        store_key_to_backend(dir1.path(), &mock, &key, true).unwrap();
        assert!(key_path(dir1.path()).exists());
        assert_eq!(
            load_key_from_backend(dir1.path(), &mock, true).unwrap(),
            Some(key)
        );
        assert!(key_path(dir1.path()).exists());

        // 2. Keyring recovers (NoEntry) -> migrates key into keyring and deletes store.key.
        mock.unavailable.set(false);
        assert_eq!(
            load_key_from_backend(dir1.path(), &mock, true).unwrap(),
            Some(key)
        );
        assert!(!key_path(dir1.path()).exists());
        let id = read_store_id(dir1.path()).unwrap().unwrap();
        assert_eq!(
            mock.entries.borrow().get(&stable_account_name(&id)),
            Some(&key.to_vec())
        );

        // 3. Stale matching store.key on disk is deleted when keyring already has the key.
        secure_write::write_private_atomic(&key_path(dir1.path()), &key).unwrap();
        assert_eq!(
            load_key_from_backend(dir1.path(), &mock, true).unwrap(),
            Some(key)
        );
        assert!(!key_path(dir1.path()).exists());

        // 4. Moving data_dir (store.id travels with it) still finds the same key.
        let dir2 = tempfile::tempdir().unwrap();
        fs::write(key_id_path(dir2.path()), id.as_bytes()).unwrap();
        assert_eq!(
            load_key_from_backend(dir2.path(), &mock, true).unwrap(),
            Some(key)
        );

        // 5. Legacy path-hash keyring entry migrates to stable id:<store.id>.
        let dir3 = tempfile::tempdir().unwrap();
        let legacy_account = legacy_path_account_name(dir3.path());
        mock.entries
            .borrow_mut()
            .insert(legacy_account.clone(), key.to_vec());
        assert_eq!(
            load_key_from_backend(dir3.path(), &mock, false).unwrap(),
            Some(key)
        );
        assert!(!mock.entries.borrow().contains_key(&legacy_account));
        let new_id = read_store_id(dir3.path()).unwrap().unwrap();
        assert_eq!(
            mock.entries.borrow().get(&stable_account_name(&new_id)),
            Some(&key.to_vec())
        );
    }

    #[test]
    fn failed_keyring_migration_keeps_fallback_for_retry() {
        let dir = tempfile::tempdir().unwrap();
        let key = [0x33; KEY_LEN];
        secure_write::write_private_atomic(&key_path(dir.path()), &key).unwrap();
        let mock = MockKeyring::default();
        mock.reject_writes.set(true);

        assert!(matches!(
            load_key_from_backend(dir.path(), &mock, true),
            Err(Error::Secret(msg)) if msg == "mock write rejected"
        ));
        assert_eq!(load_fallback_key(dir.path()).unwrap(), Some(key));

        mock.reject_writes.set(false);
        assert_eq!(
            load_key_from_backend(dir.path(), &mock, true).unwrap(),
            Some(key)
        );
        assert!(!key_path(dir.path()).exists());
    }

    #[test]
    fn keyring_write_does_not_remove_a_different_fallback_key() {
        let dir = tempfile::tempdir().unwrap();
        let disk_key = [0x11; KEY_LEN];
        let keyring_key = [0x22; KEY_LEN];
        secure_write::write_private_atomic(&key_path(dir.path()), &disk_key).unwrap();
        let mock = MockKeyring::default();

        store_key_to_backend(dir.path(), &mock, &keyring_key, true).unwrap();
        assert_eq!(
            load_key_from_backend(dir.path(), &mock, true).unwrap(),
            Some(keyring_key)
        );
        assert_eq!(load_fallback_key(dir.path()).unwrap(), Some(disk_key));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_keychain_round_trip_uses_stable_id_and_cleans_up() {
        struct Cleanup(Option<String>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                if let Some(account) = self.0.take() {
                    OsKeyringStore.delete(&account);
                }
            }
        }

        let dir1 = tempfile::tempdir().unwrap();
        let id = get_or_create_store_id(dir1.path()).unwrap();
        let _cleanup = Cleanup(Some(stable_account_name(&id)));
        let mut expected = [0u8; KEY_LEN];
        fill_random(&mut expected).unwrap();
        store_keyring_key(dir1.path(), &expected).unwrap();
        assert_eq!(load_keyring_key(dir1.path()).unwrap(), Some(expected));

        // Copy only store.id to a new path to verify lookup does not depend on path.
        let dir2 = tempfile::tempdir().unwrap();
        secure_write::write_private_atomic(&key_id_path(dir2.path()), id.as_bytes()).unwrap();
        assert_eq!(load_keyring_key(dir2.path()).unwrap(), Some(expected));
    }
}
