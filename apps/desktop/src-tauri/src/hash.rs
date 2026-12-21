//! 共享 SHA-256 摘要与十六进制编码辅助（适配 `sha2` 0.11 / `digest` 0.11）。

use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};

pub(crate) struct Sha256Writer(Sha256);

impl Sha256Writer {
    pub(crate) fn new() -> Self {
        Self(Sha256::new())
    }

    pub(crate) fn finalize_bytes(self) -> [u8; 32] {
        self.0.finalize().into()
    }

    pub(crate) fn finalize_hex(self) -> String {
        encode_hex(&self.finalize_bytes())
    }
}

impl Write for Sha256Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn encode_hex(bytes: &[u8]) -> String {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(LUT[(b >> 4) as usize] as char);
        out.push(LUT[(b & 0x0f) as usize] as char);
    }
    out
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    encode_hex(&digest)
}

pub(crate) fn sha256_hex_reader<R: Read>(reader: &mut R) -> io::Result<String> {
    let mut writer = Sha256Writer::new();
    io::copy(reader, &mut writer)?;
    Ok(writer.finalize_hex())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn known_sha256_vectors_match() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn reader_and_writer_match_one_shot_digest() {
        let from_reader = sha256_hex_reader(&mut Cursor::new(b"abc")).unwrap();
        assert_eq!(from_reader, sha256_hex(b"abc"));

        let mut writer = Sha256Writer::new();
        writer.write_all(b"a").unwrap();
        writer.write_all(b"bc").unwrap();
        writer.flush().unwrap();
        assert_eq!(writer.finalize_hex(), sha256_hex(b"abc"));
    }
}
