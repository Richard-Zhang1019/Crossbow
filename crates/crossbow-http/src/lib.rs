//! Minimal HTTP framing helpers shared by `crossbow-service` and `crossbow-desktop`.
//!
//! Kept dependency-free so the privileged service binary never pulls in
//! `crossbow-core`'s heavier runtime dependencies.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

/// Failure returned while decoding an HTTP `Transfer-Encoding: chunked` body.
#[derive(Debug, PartialEq, Eq)]
pub enum ChunkedError<E> {
    /// Underlying reader returned an error.
    Read(E),
    /// A chunk size header exceeded `max_line_bytes` without a `\r\n` terminator.
    LineTooLong,
    /// Reader reached EOF before the terminating `0\r\n` chunk completed.
    UnexpectedEof,
    /// Chunk size line was not valid UTF-8 or valid hexadecimal.
    InvalidSize,
    /// Decoded body length would exceed `max_body_bytes` or overflow `usize`.
    BodyTooLarge,
    /// Buffered unread chunk data exceeded the safety ceiling.
    BufferTooLarge,
    /// Chunk payload was not immediately followed by `\r\n`.
    MalformedTerminator,
}

/// Incrementally decodes an HTTP `Transfer-Encoding: chunked` body.
///
/// `pending` contains any body bytes already read after the HTTP header
/// terminator. `read_more` must append newly read bytes to `pending` and return
/// the number of bytes appended (`0` signals EOF).
pub fn read_chunked<E, F>(
    mut pending: Vec<u8>,
    max_body_bytes: usize,
    max_line_bytes: usize,
    mut read_more: F,
) -> Result<Vec<u8>, ChunkedError<E>>
where
    F: FnMut(&mut Vec<u8>) -> Result<usize, E>,
{
    let mut out = Vec::new();
    let mut pos = 0usize;
    let max_buf = max_body_bytes
        .saturating_add(max_line_bytes)
        .saturating_add(65536);

    loop {
        let line_end = loop {
            if let Some(rel) = pending[pos..].windows(2).position(|w| w == b"\r\n") {
                break pos + rel;
            }
            if pending.len() - pos > max_line_bytes {
                return Err(ChunkedError::LineTooLong);
            }
            let n = read_more(&mut pending).map_err(ChunkedError::Read)?;
            if n == 0 {
                return Err(ChunkedError::UnexpectedEof);
            }
        };
        let size_line =
            std::str::from_utf8(&pending[pos..line_end]).map_err(|_| ChunkedError::InvalidSize)?;
        let hex = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex, 16).map_err(|_| ChunkedError::InvalidSize)?;
        pos = line_end + 2;
        if chunk_len == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(chunk_len) > max_body_bytes {
            return Err(ChunkedError::BodyTooLarge);
        }
        let needed = pos
            .checked_add(chunk_len)
            .and_then(|n| n.checked_add(2))
            .ok_or(ChunkedError::BodyTooLarge)?;
        while pending.len() < needed {
            if pending.len() > max_buf {
                return Err(ChunkedError::BufferTooLarge);
            }
            let n = read_more(&mut pending).map_err(ChunkedError::Read)?;
            if n == 0 {
                return Err(ChunkedError::UnexpectedEof);
            }
        }
        if &pending[pos + chunk_len..pos + chunk_len + 2] != b"\r\n" {
            return Err(ChunkedError::MalformedTerminator);
        }
        out.extend_from_slice(&pending[pos..pos + chunk_len]);
        pending.drain(..needed);
        pos = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_all(
        input: &[u8],
        max_body: usize,
        max_line: usize,
    ) -> Result<Vec<u8>, ChunkedError<&'static str>> {
        read_chunked(input.to_vec(), max_body, max_line, |_| Ok(0))
    }

    #[test]
    fn decodes_single_and_multiple_chunks_with_extensions_and_hex_case() {
        let single = b"5\r\nhello\r\n0\r\n\r\n";
        assert_eq!(decode_all(single, 1024, 64).unwrap(), b"hello");

        let multi = b"a;ext=1;foo=bar\r\n0123456789\r\nB\r\nabcdefghijk\r\n0\r\n\r\n";
        assert_eq!(
            decode_all(multi, 1024, 64).unwrap(),
            b"0123456789abcdefghijk"
        );
    }

    #[test]
    fn decodes_empty_body() {
        assert_eq!(decode_all(b"0\r\n\r\n", 0, 64).unwrap(), b"");
    }

    #[test]
    fn decodes_one_byte_at_a_time() {
        let data = b"4;x=y\r\ntest\r\n3\r\n123\r\n0\r\n\r\n";
        let mut idx = 0usize;
        let out = read_chunked(Vec::new(), 1024, 64, |buf| -> Result<usize, ()> {
            if idx >= data.len() {
                return Ok(0);
            }
            buf.push(data[idx]);
            idx += 1;
            Ok(1)
        })
        .unwrap();
        assert_eq!(out, b"test123");
    }

    #[test]
    fn rejects_body_too_large() {
        let data = b"5\r\nhello\r\n0\r\n\r\n";
        assert_eq!(decode_all(data, 4, 64), Err(ChunkedError::BodyTooLarge));
    }

    #[test]
    fn rejects_line_too_long() {
        let data = b"1234567890";
        assert_eq!(decode_all(data, 1024, 4), Err(ChunkedError::LineTooLong));
    }

    #[test]
    fn rejects_invalid_size() {
        assert_eq!(
            decode_all(b"zz\r\n", 1024, 64),
            Err(ChunkedError::InvalidSize)
        );
        assert_eq!(
            decode_all(&[0xff, 0xfe, b'\r', b'\n'], 1024, 64),
            Err(ChunkedError::InvalidSize)
        );
    }

    #[test]
    fn rejects_malformed_terminator() {
        assert_eq!(
            decode_all(b"3\r\nabcXX0\r\n\r\n", 1024, 64),
            Err(ChunkedError::MalformedTerminator)
        );
    }

    #[test]
    fn rejects_unexpected_eof_in_header_and_payload() {
        assert_eq!(
            decode_all(b"5\r", 1024, 64),
            Err(ChunkedError::UnexpectedEof)
        );
        assert_eq!(
            decode_all(b"5\r\nhel", 1024, 64),
            Err(ChunkedError::UnexpectedEof)
        );
    }

    #[test]
    fn passes_through_reader_error() {
        let res = read_chunked(Vec::new(), 1024, 64, |_| Err("boom"));
        assert_eq!(res, Err(ChunkedError::Read("boom")));
    }

    #[test]
    fn rejects_overflowing_chunk_size() {
        let max = format!("{:x}\r\n", usize::MAX);
        assert_eq!(
            decode_all(max.as_bytes(), usize::MAX, 64),
            Err(ChunkedError::BodyTooLarge)
        );
    }
}
