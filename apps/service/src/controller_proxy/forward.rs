//! 上游控制器 HTTP 转发、`/configs` 响应脱敏与 WebSocket 双向透传。

use serde_json::Value;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use super::auth::{find_double_crlf, read_http_head_with_stop};
use super::{
    HttpRejection, HEADER_TIMEOUT, MAX_HEADER_BYTES, MAX_RESPONSE_BYTES, POLL_TIMEOUT,
    UPSTREAM_CONNECT_TIMEOUT, UPSTREAM_HTTP_TIMEOUT, WS_POLL_TIMEOUT,
};

const WRITE_CHUNK_BYTES: usize = 8 * 1024;

#[allow(clippy::too_many_arguments)]
pub(super) fn forward_http(
    client: &mut TcpStream,
    stop: &AtomicBool,
    upstream_addr: SocketAddr,
    upstream_secret: &str,
    method: &str,
    target: &str,
    body: &[u8],
    scrub_config: bool,
) -> Result<(), HttpRejection> {
    let mut upstream = TcpStream::connect_timeout(&upstream_addr, UPSTREAM_CONNECT_TIMEOUT)
        .map_err(|_| HttpRejection::bad_gateway("upstream controller unreachable"))?;
    let _ = upstream.set_nodelay(true);
    let _ = upstream.set_read_timeout(Some(POLL_TIMEOUT));
    let deadline = Instant::now() + UPSTREAM_HTTP_TIMEOUT;

    let mut req = format!(
        "{method} {target} HTTP/1.1\r\nHost: {upstream_addr}\r\nAuthorization: Bearer {upstream_secret}\r\nConnection: close\r\n"
    );
    if !body.is_empty() {
        use std::fmt::Write as _;
        let _ = write!(
            req,
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        );
    }
    req.push_str("\r\n");

    let write_deadline = Instant::now() + HEADER_TIMEOUT;
    write_poll(&mut upstream, req.as_bytes(), stop, write_deadline)
        .and_then(|()| write_poll(&mut upstream, body, stop, write_deadline))
        .map_err(|_| HttpRejection::bad_gateway("failed to write request to upstream"))?;

    if scrub_config {
        return relay_scrubbed_configs(client, &mut upstream, stop, deadline);
    }

    let mut total = 0usize;
    let mut buf = [0u8; 8192];
    loop {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return if total == 0 {
                Err(HttpRejection::bad_gateway("upstream response timed out"))
            } else {
                Ok(())
            };
        };
        if remaining.is_zero() {
            return if total == 0 {
                Err(HttpRejection::bad_gateway("upstream response timed out"))
            } else {
                Ok(())
            };
        }
        let _ = upstream.set_read_timeout(Some(remaining.min(POLL_TIMEOUT)));
        match upstream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                total = total.saturating_add(n);
                if total > MAX_RESPONSE_BYTES {
                    return Err(HttpRejection::bad_gateway("upstream response too large"));
                }
                if write_poll(client, &buf[..n], stop, deadline).is_err() {
                    break;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                continue
            }
            Err(_) => {
                return if total == 0 {
                    Err(HttpRejection::bad_gateway("upstream response read failed"))
                } else {
                    Ok(())
                };
            }
        }
    }
    Ok(())
}

fn write_poll(
    stream: &mut TcpStream,
    bytes: &[u8],
    stop: &AtomicBool,
    deadline: Instant,
) -> io::Result<()> {
    write_poll_with(bytes, stop, deadline, |chunk, timeout| {
        stream.set_write_timeout(Some(timeout))?;
        stream.write(chunk)
    })
}

pub(super) fn write_poll_with(
    mut bytes: &[u8],
    stop: &AtomicBool,
    deadline: Instant,
    mut write: impl FnMut(&[u8], Duration) -> io::Result<usize>,
) -> io::Result<()> {
    while !bytes.is_empty() {
        if stop.load(Ordering::Acquire) {
            return Err(io::Error::other("service stopping"));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let chunk = &bytes[..bytes.len().min(WRITE_CHUNK_BYTES)];
        match write(chunk, remaining.min(POLL_TIMEOUT)) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn read_upstream_poll(
    upstream: &mut TcpStream,
    buf: &mut [u8],
    stop: &AtomicBool,
    deadline: Instant,
    timeout_msg: &'static str,
    err_msg: &'static str,
) -> Result<usize, HttpRejection> {
    loop {
        if stop.load(Ordering::Acquire) {
            return Err(HttpRejection::bad_gateway("service stopping"));
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err(HttpRejection::bad_gateway(timeout_msg));
        };
        if remaining.is_zero() {
            return Err(HttpRejection::bad_gateway(timeout_msg));
        }
        let _ = upstream.set_read_timeout(Some(remaining.min(POLL_TIMEOUT)));
        match upstream.read(buf) {
            Ok(n) => return Ok(n),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                continue
            }
            Err(_) => return Err(HttpRejection::bad_gateway(err_msg)),
        }
    }
}

fn relay_scrubbed_configs(
    client: &mut TcpStream,
    upstream: &mut TcpStream,
    stop: &AtomicBool,
    deadline: Instant,
) -> Result<(), HttpRejection> {
    let mut raw = Vec::with_capacity(4096);
    let mut buf = [0u8; 4096];
    let head_end;
    loop {
        if let Some(pos) = find_double_crlf(&raw) {
            head_end = pos;
            break;
        }
        if raw.len() >= MAX_HEADER_BYTES {
            return Err(HttpRejection::bad_gateway("upstream headers too large"));
        }
        let n = read_upstream_poll(
            upstream,
            &mut buf,
            stop,
            deadline,
            "upstream header read timed out",
            "upstream header read failed",
        )?;
        if n == 0 {
            return Err(HttpRejection::bad_gateway("incomplete upstream headers"));
        }
        raw.extend_from_slice(&buf[..n]);
    }

    let head = std::str::from_utf8(&raw[..head_end])
        .map_err(|_| HttpRejection::bad_gateway("invalid upstream header encoding"))?;
    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| HttpRejection::bad_gateway("missing upstream status"))?;
    let status_code = status_line
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| HttpRejection::bad_gateway("invalid upstream status code"))?;
    if !(200..300).contains(&status_code) {
        let _ = write_simple_response(client, status_code, "Upstream Error", b"");
        return Ok(());
    }

    let mut chunked = false;
    let mut content_length: Option<usize> = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let lower = name.trim().to_ascii_lowercase();
            let val = value.trim();
            if lower == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            } else if lower == "content-length" {
                content_length = val.parse::<usize>().ok();
            }
        }
    }

    let initial_body = &raw[head_end + 4..];
    let body = if chunked {
        read_chunked_body(upstream, initial_body, stop, deadline)?
    } else if let Some(len) = content_length {
        if len > MAX_RESPONSE_BYTES {
            return Err(HttpRejection::bad_gateway("upstream /configs too large"));
        }
        read_exact_body_from_upstream(upstream, initial_body, len, stop, deadline)?
    } else {
        read_eof_body(upstream, initial_body, stop, deadline)?
    };

    let mut parsed: Value = serde_json::from_slice(&body)
        .map_err(|_| HttpRejection::bad_gateway("upstream /configs is not valid JSON"))?;
    let obj = parsed
        .as_object_mut()
        .ok_or_else(|| HttpRejection::bad_gateway("upstream /configs is not a JSON object"))?;
    for sensitive in [
        "secret",
        "external-controller",
        "external-controller-unix",
        "external-controller-pipe",
        "external-controller-tls",
    ] {
        obj.remove(sensitive);
    }
    let clean = serde_json::to_vec(&parsed)
        .map_err(|_| HttpRejection::bad_gateway("failed to encode scrubbed /configs"))?;
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        clean.len()
    );
    let _ = write_poll(client, header.as_bytes(), stop, deadline)
        .and_then(|()| write_poll(client, &clean, stop, deadline));
    Ok(())
}

fn read_exact_body_from_upstream(
    upstream: &mut TcpStream,
    initial: &[u8],
    len: usize,
    stop: &AtomicBool,
    deadline: Instant,
) -> Result<Vec<u8>, HttpRejection> {
    if initial.len() > len {
        return Ok(initial[..len].to_vec());
    }
    let mut body = Vec::with_capacity(len);
    body.extend_from_slice(initial);
    let mut buf = [0u8; 4096];
    while body.len() < len {
        let want = (len - body.len()).min(buf.len());
        let n = read_upstream_poll(
            upstream,
            &mut buf[..want],
            stop,
            deadline,
            "upstream body read timed out",
            "incomplete upstream body",
        )?;
        if n == 0 {
            return Err(HttpRejection::bad_gateway("incomplete upstream body"));
        }
        body.extend_from_slice(&buf[..n]);
    }
    Ok(body)
}

fn read_eof_body(
    upstream: &mut TcpStream,
    initial: &[u8],
    stop: &AtomicBool,
    deadline: Instant,
) -> Result<Vec<u8>, HttpRejection> {
    let mut body = initial.to_vec();
    let mut buf = [0u8; 4096];
    loop {
        if body.len() > MAX_RESPONSE_BYTES {
            return Err(HttpRejection::bad_gateway("upstream response too large"));
        }
        let n = read_upstream_poll(
            upstream,
            &mut buf,
            stop,
            deadline,
            "upstream read timed out",
            "upstream read failed",
        )?;
        if n == 0 {
            return Ok(body);
        }
        body.extend_from_slice(&buf[..n]);
    }
}

fn read_chunked_body(
    upstream: &mut TcpStream,
    initial: &[u8],
    stop: &AtomicBool,
    deadline: Instant,
) -> Result<Vec<u8>, HttpRejection> {
    let mut raw = initial.to_vec();
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut buf = [0u8; 4096];

    loop {
        let line_end = loop {
            if let Some(rel) = raw[pos..].windows(2).position(|w| w == b"\r\n") {
                break pos + rel;
            }
            if raw.len() - pos > MAX_HEADER_BYTES {
                return Err(HttpRejection::bad_gateway("chunk header too large"));
            }
            let n = read_upstream_poll(
                upstream,
                &mut buf,
                stop,
                deadline,
                "chunk read timed out",
                "chunk read failed",
            )?;
            if n == 0 {
                return Err(HttpRejection::bad_gateway("truncated chunked response"));
            }
            raw.extend_from_slice(&buf[..n]);
        };
        let size_line = std::str::from_utf8(&raw[pos..line_end])
            .map_err(|_| HttpRejection::bad_gateway("invalid chunk size encoding"))?;
        let hex = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex, 16)
            .map_err(|_| HttpRejection::bad_gateway("invalid chunk hex length"))?;
        pos = line_end + 2;
        if chunk_len == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(chunk_len) > MAX_RESPONSE_BYTES {
            return Err(HttpRejection::bad_gateway("chunked response too large"));
        }
        let needed = pos
            .checked_add(chunk_len)
            .and_then(|n| n.checked_add(2))
            .ok_or_else(|| HttpRejection::bad_gateway("chunk length overflow"))?;
        while raw.len() < needed {
            if raw.len() > MAX_RESPONSE_BYTES + MAX_HEADER_BYTES {
                return Err(HttpRejection::bad_gateway("chunked buffer too large"));
            }
            let n = read_upstream_poll(
                upstream,
                &mut buf,
                stop,
                deadline,
                "chunk payload read timed out",
                "chunk payload read failed",
            )?;
            if n == 0 {
                return Err(HttpRejection::bad_gateway("truncated chunk payload"));
            }
            raw.extend_from_slice(&buf[..n]);
        }
        if &raw[pos + chunk_len..pos + chunk_len + 2] != b"\r\n" {
            return Err(HttpRejection::bad_gateway("malformed chunk terminator"));
        }
        out.extend_from_slice(&raw[pos..pos + chunk_len]);
        pos = needed;
        raw.drain(..pos);
        pos = 0;
    }
}

pub(super) fn forward_websocket(
    mut client: TcpStream,
    stop: &AtomicBool,
    upstream_addr: SocketAddr,
    upstream_secret: &str,
    target: &str,
    ws_key: &str,
) -> Result<(), HttpRejection> {
    let mut upstream = match TcpStream::connect_timeout(&upstream_addr, UPSTREAM_CONNECT_TIMEOUT) {
        Ok(stream) => stream,
        Err(_) => {
            let _ = write_simple_response(
                &mut client,
                502,
                "Bad Gateway",
                b"upstream websocket unreachable",
            );
            return Err(HttpRejection::bad_gateway("upstream websocket unreachable"));
        }
    };
    let _ = upstream.set_nodelay(true);
    let _ = upstream.set_read_timeout(Some(HEADER_TIMEOUT));

    let upgrade_req = format!(
        "GET {target} HTTP/1.1\r\nHost: {upstream_addr}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nAuthorization: Bearer {upstream_secret}\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {ws_key}\r\n\r\n"
    );
    if write_poll(
        &mut upstream,
        upgrade_req.as_bytes(),
        stop,
        Instant::now() + HEADER_TIMEOUT,
    )
    .is_err()
    {
        let _ = write_simple_response(&mut client, 502, "Bad Gateway", b"upstream write failed");
        return Err(HttpRejection::bad_gateway("upstream write failed"));
    }

    let (resp_head, trailing) = match read_http_head_with_stop(&mut upstream, stop) {
        Ok(res) => res,
        Err(_) => {
            let _ = write_simple_response(
                &mut client,
                502,
                "Bad Gateway",
                b"upstream handshake failed",
            );
            return Err(HttpRejection::bad_gateway("upstream handshake failed"));
        }
    };
    let status_line = resp_head
        .split(|&b| b == b'\r')
        .next()
        .and_then(|line| std::str::from_utf8(line).ok())
        .unwrap_or("");
    if !status_line.starts_with("HTTP/1.1 101") && !status_line.starts_with("HTTP/1.0 101") {
        let _ = write_simple_response(
            &mut client,
            502,
            "Bad Gateway",
            b"upstream rejected websocket upgrade",
        );
        return Err(HttpRejection::bad_gateway(
            "upstream rejected websocket upgrade",
        ));
    }

    let deadline = Instant::now() + HEADER_TIMEOUT;
    if write_poll(&mut client, &resp_head, stop, deadline)
        .and_then(|()| write_poll(&mut client, b"\r\n\r\n", stop, deadline))
        .and_then(|()| write_poll(&mut client, &trailing, stop, deadline))
        .is_err()
    {
        return Ok(());
    }

    let _ = client.set_read_timeout(Some(WS_POLL_TIMEOUT));
    let _ = upstream.set_read_timeout(Some(WS_POLL_TIMEOUT));

    let Ok(mut client_write) = client.try_clone() else {
        return Ok(());
    };
    let Ok(mut upstream_read) = upstream.try_clone() else {
        return Ok(());
    };

    let done = Arc::new(AtomicBool::new(false));
    let done_u2c = done.clone();
    let mut c2u_client = client;
    let mut c2u_upstream = upstream;
    let done_c2u = done;

    // Both halves borrow the stop signal and finish before the worker exits.
    thread::scope(|scope| {
        scope.spawn(move || {
            relay_half(&mut upstream_read, &mut client_write, stop, &done_u2c);
            done_u2c.store(true, Ordering::Release);
            let _ = client_write.shutdown(Shutdown::Both);
            let _ = upstream_read.shutdown(Shutdown::Both);
        });
        relay_half(&mut c2u_client, &mut c2u_upstream, stop, &done_c2u);
        done_c2u.store(true, Ordering::Release);
        let _ = c2u_client.shutdown(Shutdown::Both);
        let _ = c2u_upstream.shutdown(Shutdown::Both);
    });

    Ok(())
}

fn relay_half(
    reader: &mut TcpStream,
    writer: &mut TcpStream,
    stop: &AtomicBool,
    done: &AtomicBool,
) {
    let mut buf = [0u8; 8192];
    while !stop.load(Ordering::Acquire) && !done.load(Ordering::Acquire) {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if write_poll(writer, &buf[..n], stop, Instant::now() + HEADER_TIMEOUT).is_err() {
                    break;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(_) => break,
        }
    }
}

pub(super) fn write_simple_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    body: &[u8],
) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(body)?;
    }
    stream.flush()
}
