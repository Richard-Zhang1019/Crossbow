//! Local secret protection for subscription URLs, node credentials, and copies
//! of those values. Payloads use AES-256-GCM. The data key is protected with
//! the operating system where that is the normal method:
//!
//! - Windows: DPAPI for the current user
//! - macOS: Keychain
//! - Linux: Secret Service (GNOME Keyring / KWallet) when available; otherwise
//!   a 0600 key file beside the data directory, still encrypting payloads with
//!   AES-256-GCM
//!
//! This module does not invent a cipher. A failed decrypt returns an error and
//! never replaces the caller's bytes.

use std::fs;
use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use pbkdf2::pbkdf2_hmac;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use sha2::Digest;
use sha2::Sha256;
use zeroize::Zeroize;

use crate::secure_write;
use crate::{Error, Result};

const MAGIC: &[u8; 8] = b"CBXEN1\0\0";
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;
pub(crate) const KEY_FILE: &str = "store.key";
const PACKAGE_FORMAT: &str = "crossbow-sealed-package";
const PACKAGE_KDF: &str = "pbkdf2-sha256";
const PACKAGE_ITERATIONS: u32 = 600_000;
const MIN_PACKAGE_ITERATIONS: u32 = 100_000;
const MAX_PACKAGE_ITERATIONS: u32 = 2_000_000;
const MIN_PACKAGE_SALT_LEN: usize = 16;
const MIN_PASSWORD_CHARS: usize = 8;

pub fn is_sealed(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC)
}

pub fn is_sealed_package(bytes: &[u8]) -> bool {
    serde_json::from_slice::<SealedPackage>(bytes)
        .ok()
        .is_some_and(|package| package.format == PACKAGE_FORMAT)
}

/// Encrypt `plaintext` for files that live under `data_dir`.
pub fn seal(data_dir: &Path, plaintext: &[u8]) -> Result<Vec<u8>> {
    let mut key = get_or_create_master_key(data_dir)?;
    let sealed = seal_with_key(&key, plaintext);
    key.zeroize();
    sealed
}

/// Decrypt a sealed blob. Legacy plaintext is rejected here; callers that
/// still accept old files should check [`is_sealed`] first.
pub fn unseal(data_dir: &Path, bytes: &[u8]) -> Result<Vec<u8>> {
    if !is_sealed(bytes) {
        return Err(Error::Secret("not a sealed Crossbow blob".into()));
    }
    let mut key = load_existing_master_key(data_dir)?;
    let opened = unseal_with_key(&key, bytes);
    key.zeroize();
    opened
}

/// Return plaintext for a sealed blob or a legacy unencrypted file.
pub fn decode(data_dir: &Path, bytes: &[u8]) -> Result<Vec<u8>> {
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
    let mut key = derive_package_key(password, &salt, PACKAGE_ITERATIONS);
    let sealed = seal_with_key(&key, plaintext)?;
    key.zeroize();
    let nonce = &sealed[MAGIC.len()..MAGIC.len() + NONCE_LEN];
    let ciphertext = &sealed[MAGIC.len() + NONCE_LEN..];
    let package = SealedPackage {
        format: PACKAGE_FORMAT.into(),
        version: 1,
        kdf: PACKAGE_KDF.into(),
        iterations: PACKAGE_ITERATIONS,
        salt: b64(&salt),
        nonce: b64(nonce),
        ciphertext: b64(ciphertext),
    };
    serde_json::to_vec_pretty(&package).map_err(Error::from)
}

pub fn unseal_package(bytes: &[u8], password: &str) -> Result<Vec<u8>> {
    let package: SealedPackage = serde_json::from_slice(bytes)
        .map_err(|_| Error::Secret("sealed package is unreadable".into()))?;
    if package.format != PACKAGE_FORMAT || package.version != 1 || package.kdf != PACKAGE_KDF {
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
    let mut blob = Vec::with_capacity(MAGIC.len() + nonce.len() + ciphertext.len());
    blob.extend_from_slice(MAGIC);
    blob.extend_from_slice(&nonce);
    blob.extend_from_slice(&ciphertext);
    let mut key = derive_package_key(password, &salt, package.iterations);
    let opened = unseal_with_key(&key, &blob);
    key.zeroize();
    opened
}

pub fn validate_password(password: &str) -> Result<()> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(Error::Secret(
            "config package password must be at least 8 characters".into(),
        ));
    }
    Ok(())
}

fn seal_with_key(key: &[u8; KEY_LEN], plaintext: &[u8]) -> Result<Vec<u8>> {
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|_| Error::Secret("could not initialize AES-256-GCM".into()))?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    fill_random(&mut nonce_bytes)?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plaintext)
        .map_err(|_| Error::Secret("could not encrypt local secrets".into()))?;
    let mut out = Vec::with_capacity(MAGIC.len() + NONCE_LEN + ciphertext.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

fn unseal_with_key(key: &[u8; KEY_LEN], bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.len() < MAGIC.len() + NONCE_LEN + 16 || !bytes.starts_with(MAGIC) {
        return Err(Error::Secret("sealed blob is truncated".into()));
    }
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|_| Error::Secret("could not initialize AES-256-GCM".into()))?;
    let nonce = Nonce::from_slice(&bytes[MAGIC.len()..MAGIC.len() + NONCE_LEN]);
    cipher
        .decrypt(nonce, &bytes[MAGIC.len() + NONCE_LEN..])
        .map_err(|_| Error::Secret("could not decrypt local secrets".into()))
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
    match fs::read(&path) {
        Ok(blob) => dpapi_unprotect(&blob).map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(windows)]
fn store_master_key(data_dir: &Path, key: &[u8; KEY_LEN]) -> Result<()> {
    let blob = dpapi_protect(key)?;
    secure_write::write_private_atomic(&key_path(data_dir), &blob)?;
    Ok(())
}

#[cfg(windows)]
fn dpapi_protect(plaintext: &[u8]) -> Result<Vec<u8>> {
    dpapi(plaintext, true)
}

#[cfg(windows)]
fn dpapi_unprotect(blob: &[u8]) -> Result<[u8; KEY_LEN]> {
    let mut plain = dpapi(blob, false)?;
    let key = key_from_slice(&plain);
    plain.zeroize();
    key
}

#[cfg(windows)]
fn dpapi(input: &[u8], protect: bool) -> Result<Vec<u8>> {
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
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &in_blob,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        } else {
            CryptUnprotectData(
                &in_blob,
                std::ptr::null_mut(),
                std::ptr::null(),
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
    let entry = match keyring_entry(data_dir) {
        Ok(entry) => entry,
        #[cfg(target_os = "linux")]
        Err(keyring::Error::NoStorageAccess(_) | keyring::Error::PlatformFailure(_)) => {
            return load_fallback_key(data_dir);
        }
        Err(error) => {
            return Err(Error::Secret(format!(
                "OS credential store unavailable: {error}"
            )));
        }
    };
    match entry.get_secret() {
        Ok(mut secret) => {
            let key = key_from_slice(&secret);
            secret.zeroize();
            key.map(Some)
        }
        Err(keyring::Error::NoEntry) => load_fallback_key(data_dir),
        #[cfg(target_os = "linux")]
        Err(keyring::Error::NoStorageAccess(_) | keyring::Error::PlatformFailure(_)) => {
            load_fallback_key(data_dir)
        }
        #[cfg(target_os = "macos")]
        Err(error) => Err(Error::Secret(format!(
            "macOS Keychain read failed: {error}"
        ))),
        #[cfg(target_os = "linux")]
        Err(error) => Err(Error::Secret(format!(
            "Linux secret store read failed: {error}"
        ))),
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[cfg_attr(all(test, target_os = "linux"), allow(dead_code))]
fn store_keyring_key(data_dir: &Path, key: &[u8; KEY_LEN]) -> Result<()> {
    match keyring_entry(data_dir) {
        Ok(entry) => match entry.set_secret(key) {
            Ok(()) => {
                let _ = fs::remove_file(key_path(data_dir));
                Ok(())
            }
            #[cfg(target_os = "macos")]
            Err(error) => Err(Error::Secret(format!(
                "macOS Keychain is unavailable for the Crossbow data key: {error}"
            ))),
            #[cfg(target_os = "linux")]
            Err(keyring::Error::NoStorageAccess(_) | keyring::Error::PlatformFailure(_)) => {
                // Headless Linux may lack a usable Secret Service daemon. Keep the
                // data key in a 0600 file and continue encrypting with AES-256-GCM.
                secure_write::write_private_atomic(&key_path(data_dir), key)?;
                Ok(())
            }
            #[cfg(target_os = "linux")]
            Err(error) => Err(Error::Secret(format!(
                "Linux secret store write failed: {error}"
            ))),
        },
        #[cfg(target_os = "macos")]
        Err(error) => Err(Error::Secret(format!(
            "macOS Keychain is unavailable for the Crossbow data key: {error}"
        ))),
        #[cfg(target_os = "linux")]
        Err(keyring::Error::NoStorageAccess(_) | keyring::Error::PlatformFailure(_)) => {
            secure_write::write_private_atomic(&key_path(data_dir), key)?;
            Ok(())
        }
        #[cfg(target_os = "linux")]
        Err(error) => Err(Error::Secret(format!(
            "OS credential store unavailable: {error}"
        ))),
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn load_fallback_key(data_dir: &Path) -> Result<Option<[u8; KEY_LEN]>> {
    match fs::read(key_path(data_dir)) {
        Ok(mut bytes) => {
            let key = key_from_slice(&bytes);
            bytes.zeroize();
            key.map(Some)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[cfg_attr(all(test, target_os = "linux"), allow(dead_code))]
fn keyring_entry(data_dir: &Path) -> std::result::Result<keyring::Entry, keyring::Error> {
    let canonical = fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    let mut hasher = Sha256::new();
    hasher.update(canonical.to_string_lossy().as_bytes());
    let account = format!("{:x}", hasher.finalize());
    keyring::Entry::new("com.richard.crossbow.store", &account)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn load_master_key(data_dir: &Path) -> Result<Option<[u8; KEY_LEN]>> {
    match fs::read(key_path(data_dir)) {
        Ok(bytes) => key_from_slice(&bytes).map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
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
    let raw = match fs::read(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    if raw.is_empty() || is_sealed(&raw) {
        return Ok(false);
    }
    let sealed = seal(data_dir, &raw)?;
    secure_write::write_private_atomic(path, &sealed)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_round_trip_hides_plaintext() {
        let dir = tempfile::tempdir().unwrap();
        let secret = b"https://example.invalid/sub?token=s3cret-token";
        let sealed = seal(dir.path(), secret).unwrap();
        assert!(is_sealed(&sealed));
        assert!(!sealed.windows(secret.len()).any(|window| window == secret));
        assert_eq!(unseal(dir.path(), &sealed).unwrap(), secret);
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
    fn package_password_round_trip_and_rejects_wrong_password() {
        let plain = br#"{"package_version":2,"payload":{"profiles":[]}}"#;
        let sealed = seal_package(plain, "correct-horse").unwrap();
        assert!(is_sealed_package(&sealed));
        assert!(!sealed
            .windows(plain.len())
            .any(|window| window == plain.as_slice()));
        assert_eq!(unseal_package(&sealed, "correct-horse").unwrap(), plain);
        assert!(unseal_package(&sealed, "wrong-password").is_err());
        assert!(seal_package(plain, "short").is_err());
    }

    #[test]
    fn unseal_with_missing_key_does_not_create_key() {
        let writer = tempfile::tempdir().unwrap();
        let sealed = seal(writer.path(), b"secret-value").unwrap();
        let reader = tempfile::tempdir().unwrap();
        let err = unseal(reader.path(), &sealed).unwrap_err();
        assert!(matches!(err, Error::Secret(_)));
        assert!(!key_path(reader.path()).exists());
    }

    #[test]
    fn unseal_package_rejects_excessive_iterations_and_short_salt() {
        let excessive = serde_json::to_vec(&SealedPackage {
            format: PACKAGE_FORMAT.into(),
            version: 1,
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
            version: 1,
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

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_keychain_round_trip_cleans_up() {
        struct Cleanup(Option<keyring::Entry>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                if let Some(entry) = self.0.take() {
                    let _ = entry.delete_credential();
                }
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let entry = keyring_entry(dir.path()).unwrap();
        let _cleanup = Cleanup(Some(entry));
        let mut expected = [0u8; KEY_LEN];
        fill_random(&mut expected).unwrap();
        store_keyring_key(dir.path(), &expected).unwrap();
        assert_eq!(load_keyring_key(dir.path()).unwrap(), Some(expected));
    }
}
