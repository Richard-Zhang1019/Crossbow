//! 本地控制器传输层：统一 Tcp / Unix Domain Socket / Windows Named Pipe 流与轻量 HTTP/1.1 客户端。
//!
//! 仅用于回环控制面（无 TLS、无重定向、体量小），零新增依赖。

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use crossbow_core::ControllerEndpoint;

const MAX_HEADER_BYTES: usize = 64 * 1024;
const READ_CHUNK: usize = 8 * 1024;
pub(crate) const DEFAULT_MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug)]
pub(crate) struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

#[derive(Debug)]
pub(crate) enum HttpError {
    Timeout(String),
    Transport(String),
    PermissionDenied(String),
    ResponseTooLarge,
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout(msg) | Self::Transport(msg) | Self::PermissionDenied(msg) => {
                f.write_str(msg)
            }
            Self::ResponseTooLarge => f.write_str("response body exceeded limit"),
        }
    }
}

#[cfg(any(windows, test))]
pub(crate) fn require_pipe_expected_pid(expected_pid: Option<u32>) -> io::Result<u32> {
    expected_pid.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "named pipe connection requires expected server pid",
        )
    })
}

#[cfg(any(windows, test))]
pub(crate) fn verify_pipe_server_pid(actual_pid: Option<u32>, expected_pid: u32) -> io::Result<()> {
    match actual_pid {
        Some(pid) if pid == expected_pid => Ok(()),
        Some(pid) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("named pipe server pid mismatch: expected {expected_pid}, got {pid}"),
        )),
        None => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("unable to identify named pipe server pid (expected {expected_pid})"),
        )),
    }
}

pub(crate) struct StreamCancel(StreamCancelInner);

enum StreamCancelInner {
    Tcp(Option<TcpStream>),
    #[cfg(unix)]
    Unix(Option<std::os::unix::net::UnixStream>),
    #[cfg(windows)]
    Noop,
}

impl StreamCancel {
    pub(crate) fn cancel(&self) {
        match &self.0 {
            StreamCancelInner::Tcp(Some(s)) => {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
            #[cfg(unix)]
            StreamCancelInner::Unix(Some(s)) => {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
            _ => {}
        }
    }
}

#[cfg(any(unix, test))]
pub(crate) fn verify_unix_server_pid(actual_pid: Option<u32>, expected_pid: u32) -> io::Result<()> {
    match actual_pid {
        Some(pid) if pid == expected_pid => Ok(()),
        Some(pid) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("unix socket server pid mismatch: expected {expected_pid}, got {pid}"),
        )),
        None => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("unable to identify unix socket server pid (expected {expected_pid})"),
        )),
    }
}

#[cfg(unix)]
fn unix_peer_pid(stream: &std::os::unix::net::UnixStream) -> io::Result<u32> {
    use std::os::fd::AsRawFd;

    #[cfg(target_os = "linux")]
    {
        let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let rc = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut cred as *mut libc::ucred).cast(),
                &mut len,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        if cred.pid <= 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "invalid unix peer pid",
            ));
        }
        Ok(cred.pid as u32)
    }
    #[cfg(target_os = "macos")]
    {
        let mut pid: libc::pid_t = 0;
        let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
        let rc = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_LOCAL,
                libc::LOCAL_PEERPID,
                (&mut pid as *mut libc::pid_t).cast(),
                &mut len,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        if pid <= 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "invalid unix peer pid",
            ));
        }
        Ok(pid as u32)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = stream;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unix peer pid check unsupported on this platform",
        ))
    }
}

pub(crate) enum LocalStream {
    Tcp(TcpStream),
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixStream),
    #[cfg(windows)]
    Pipe(WindowsPipeStream),
}

impl LocalStream {
    pub(crate) fn connect_verified(
        endpoint: &ControllerEndpoint,
        expected_server_pid: Option<u32>,
        timeout: Duration,
    ) -> io::Result<Self> {
        let _ = expected_server_pid;
        let deadline = Instant::now() + timeout;
        match endpoint {
            ControllerEndpoint::Tcp { port } => {
                let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), *port);
                let stream = TcpStream::connect_timeout(&addr, timeout)?;
                let _ = stream.set_nodelay(true);
                Ok(Self::Tcp(stream))
            }
            #[cfg(unix)]
            ControllerEndpoint::Unix { path } => loop {
                match std::os::unix::net::UnixStream::connect(path) {
                    Ok(stream) => {
                        if let Some(expected_pid) = expected_server_pid {
                            verify_unix_server_pid(unix_peer_pid(&stream).ok(), expected_pid)?;
                        }
                        return Ok(Self::Unix(stream));
                    }
                    Err(err)
                        if matches!(
                            err.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) && Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(err) => return Err(err),
                }
            },
            #[cfg(not(unix))]
            ControllerEndpoint::Unix { .. } => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Unix domain sockets are not supported on this platform",
            )),
            #[cfg(windows)]
            ControllerEndpoint::NamedPipe { name } => {
                WindowsPipeStream::connect(name, expected_server_pid, deadline).map(Self::Pipe)
            }
            #[cfg(not(windows))]
            ControllerEndpoint::NamedPipe { .. } => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Windows named pipes are not supported on this platform",
            )),
        }
    }

    pub(crate) fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Self::Tcp(s) => s.set_read_timeout(timeout),
            #[cfg(unix)]
            Self::Unix(s) => s.set_read_timeout(timeout),
            #[cfg(windows)]
            Self::Pipe(s) => {
                s.set_read_timeout(timeout);
                Ok(())
            }
        }
    }

    pub(crate) fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Self::Tcp(s) => s.set_write_timeout(timeout),
            #[cfg(unix)]
            Self::Unix(s) => s.set_write_timeout(timeout),
            #[cfg(windows)]
            Self::Pipe(s) => {
                s.set_write_timeout(timeout);
                Ok(())
            }
        }
    }

    pub(crate) fn cancel_handle(&self) -> StreamCancel {
        match self {
            Self::Tcp(s) => StreamCancel(StreamCancelInner::Tcp(s.try_clone().ok())),
            #[cfg(unix)]
            Self::Unix(s) => StreamCancel(StreamCancelInner::Unix(s.try_clone().ok())),
            #[cfg(windows)]
            Self::Pipe(_) => StreamCancel(StreamCancelInner::Noop),
        }
    }
}

impl Read for LocalStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Tcp(s) => s.read(buf),
            #[cfg(unix)]
            Self::Unix(s) => s.read(buf),
            #[cfg(windows)]
            Self::Pipe(s) => s.read(buf),
        }
    }
}

impl Write for LocalStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Tcp(s) => s.write(buf),
            #[cfg(unix)]
            Self::Unix(s) => s.write(buf),
            #[cfg(windows)]
            Self::Pipe(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Tcp(s) => s.flush(),
            #[cfg(unix)]
            Self::Unix(s) => s.flush(),
            #[cfg(windows)]
            Self::Pipe(s) => s.flush(),
        }
    }
}

#[cfg(windows)]
pub(crate) struct WindowsPipeStream {
    handle: windows_sys::Win32::Foundation::HANDLE,
    read_timeout: std::sync::Mutex<Option<Duration>>,
    write_timeout: std::sync::Mutex<Option<Duration>>,
}

#[cfg(windows)]
unsafe impl Send for WindowsPipeStream {}

#[cfg(windows)]
impl Drop for WindowsPipeStream {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

#[cfg(windows)]
impl WindowsPipeStream {
    fn server_pid(&self) -> io::Result<u32> {
        let mut pid: u32 = 0;
        let ok = unsafe {
            windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId(self.handle, &mut pid)
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(pid)
        }
    }

    fn connect(
        name: &str,
        expected_server_pid: Option<u32>,
        deadline: Instant,
    ) -> io::Result<Self> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{
            ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE,
        };
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, SECURITY_ANONYMOUS,
            SECURITY_SQOS_PRESENT,
        };
        use windows_sys::Win32::System::Pipes::WaitNamedPipeW;

        let expected_pid = require_pipe_expected_pid(expected_server_pid)?;
        let wide: Vec<u16> = std::ffi::OsStr::new(name)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        loop {
            let handle = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
                    std::ptr::null_mut(),
                )
            };
            if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
                let stream = Self {
                    handle,
                    read_timeout: std::sync::Mutex::new(None),
                    write_timeout: std::sync::Mutex::new(None),
                };
                verify_pipe_server_pid(stream.server_pid().ok(), expected_pid)?;
                return Ok(stream);
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "timed out waiting for busy named pipe",
                    ));
                }
                let wait_ms = remaining.as_millis().clamp(1, u32::MAX as u128) as u32;
                let ok = unsafe { WaitNamedPipeW(wide.as_ptr(), wait_ms) };
                if ok == 0 {
                    let wait_err = io::Error::last_os_error();
                    if wait_err.kind() == io::ErrorKind::TimedOut {
                        return Err(wait_err);
                    }
                    if Instant::now() >= deadline {
                        return Err(wait_err);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                continue;
            }
            return Err(err);
        }
    }

    fn set_read_timeout(&self, timeout: Option<Duration>) {
        *self.read_timeout.lock().unwrap_or_else(|e| e.into_inner()) = timeout;
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) {
        *self.write_timeout.lock().unwrap_or_else(|e| e.into_inner()) = timeout;
    }

    fn timeout_ms(slot: &std::sync::Mutex<Option<Duration>>) -> u32 {
        match *slot.lock().unwrap_or_else(|e| e.into_inner()) {
            Some(d) => d.as_millis().clamp(1, (u32::MAX - 1) as u128) as u32,
            None => windows_sys::Win32::System::Threading::INFINITE,
        }
    }

    fn finish_overlapped(
        &self,
        event: windows_sys::Win32::Foundation::HANDLE,
        overlapped: &mut windows_sys::Win32::System::IO::OVERLAPPED,
        timeout_ms: u32,
        eof_on_broken_pipe: bool,
    ) -> io::Result<usize> {
        use windows_sys::Win32::Foundation::{
            ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED, WAIT_OBJECT_0, WAIT_TIMEOUT,
        };
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult};

        let wait = unsafe { WaitForSingleObject(event, timeout_ms) };
        let mut transferred: u32 = 0;
        if wait == WAIT_OBJECT_0 {
            let ok = unsafe { GetOverlappedResult(self.handle, overlapped, &mut transferred, 0) };
            if ok != 0 {
                return Ok(transferred as usize);
            }
            let err = io::Error::last_os_error();
            if eof_on_broken_pipe
                && matches!(
                    err.raw_os_error(),
                    Some(x) if x == ERROR_BROKEN_PIPE as i32 || x == ERROR_PIPE_NOT_CONNECTED as i32
                )
            {
                return Ok(0);
            }
            return Err(err);
        }
        unsafe {
            CancelIoEx(self.handle, overlapped);
            let _ = GetOverlappedResult(self.handle, overlapped, &mut transferred, 1);
        }
        if wait == WAIT_TIMEOUT {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "named pipe I/O timed out",
            ))
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(windows)]
impl Read for WindowsPipeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        use windows_sys::Win32::Foundation::{
            CloseHandle, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_PIPE_NOT_CONNECTED,
        };
        use windows_sys::Win32::Storage::FileSystem::ReadFile;
        use windows_sys::Win32::System::Threading::CreateEventW;
        use windows_sys::Win32::System::IO::OVERLAPPED;

        if buf.is_empty() {
            return Ok(0);
        }
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = event;
        let len = buf.len().min(u32::MAX as usize) as u32;
        let mut read_bytes: u32 = 0;
        let ok = unsafe {
            ReadFile(
                self.handle,
                buf.as_mut_ptr(),
                len,
                &mut read_bytes,
                &mut overlapped,
            )
        };
        let result = if ok != 0 {
            Ok(read_bytes as usize)
        } else {
            let err = io::Error::last_os_error();
            match err.raw_os_error() {
                Some(x) if x == ERROR_IO_PENDING as i32 => self.finish_overlapped(
                    event,
                    &mut overlapped,
                    Self::timeout_ms(&self.read_timeout),
                    true,
                ),
                Some(x)
                    if x == ERROR_BROKEN_PIPE as i32 || x == ERROR_PIPE_NOT_CONNECTED as i32 =>
                {
                    Ok(0)
                }
                _ => Err(err),
            }
        };
        unsafe {
            CloseHandle(event);
        }
        result
    }
}

#[cfg(windows)]
impl Write for WindowsPipeStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        use windows_sys::Win32::Foundation::{CloseHandle, ERROR_IO_PENDING};
        use windows_sys::Win32::Storage::FileSystem::WriteFile;
        use windows_sys::Win32::System::Threading::CreateEventW;
        use windows_sys::Win32::System::IO::OVERLAPPED;

        if buf.is_empty() {
            return Ok(0);
        }
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = event;
        let len = buf.len().min(u32::MAX as usize) as u32;
        let mut written: u32 = 0;
        let ok = unsafe {
            WriteFile(
                self.handle,
                buf.as_ptr(),
                len,
                &mut written,
                &mut overlapped,
            )
        };
        let result = if ok != 0 {
            Ok(written as usize)
        } else {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(ERROR_IO_PENDING as i32) {
                self.finish_overlapped(
                    event,
                    &mut overlapped,
                    Self::timeout_ms(&self.write_timeout),
                    false,
                )
            } else {
                Err(err)
            }
        };
        unsafe {
            CloseHandle(event);
        }
        result
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn remaining_budget(deadline: Instant) -> Result<Duration, HttpError> {
    let rem = deadline.saturating_duration_since(Instant::now());
    if rem.is_zero() {
        Err(HttpError::Timeout("timed out".into()))
    } else {
        Ok(rem)
    }
}

fn map_io_error(err: io::Error) -> HttpError {
    if matches!(
        err.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    ) {
        HttpError::Timeout(err.to_string())
    } else if err.kind() == io::ErrorKind::PermissionDenied {
        HttpError::PermissionDenied(err.to_string())
    } else {
        HttpError::Transport(err.to_string())
    }
}

/// Refresh a read timeout after the peer may have closed. macOS returns
/// EINVAL for SO_RCVTIMEO on such a Unix socket; the pending response bytes are
/// still readable, so proceed to read (and let EOF/timeout decide the result).
fn set_read_timeout_best_effort(stream: &LocalStream, timeout: Duration) -> Result<(), HttpError> {
    match stream.set_read_timeout(Some(timeout)) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::InvalidInput => Ok(()),
        Err(err) => Err(map_io_error(err)),
    }
}

#[cfg(test)]
pub(crate) fn http_request(
    endpoint: &ControllerEndpoint,
    secret: &str,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    timeout: Duration,
    max_bytes: usize,
) -> Result<HttpResponse, HttpError> {
    http_request_verified(
        endpoint, secret, method, path, body, timeout, max_bytes, None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn http_request_verified(
    endpoint: &ControllerEndpoint,
    secret: &str,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    timeout: Duration,
    max_bytes: usize,
    expected_server_pid: Option<u32>,
) -> Result<HttpResponse, HttpError> {
    let deadline = Instant::now() + timeout;
    let connect_timeout = remaining_budget(deadline)?;
    let mut stream = LocalStream::connect_verified(endpoint, expected_server_pid, connect_timeout)
        .map_err(map_io_error)?;
    let write_timeout = remaining_budget(deadline)?;
    stream
        .set_write_timeout(Some(write_timeout))
        .map_err(map_io_error)?;
    // macOS refuses SO_RCVTIMEO with EINVAL on a Unix socket whose peer has
    // already closed. A fast server can reply and close after our last write,
    // before the header loop arms its read timeout. Arm it now while the peer
    // is known open; later refresh remains best-effort for the same race.
    stream
        .set_read_timeout(Some(write_timeout))
        .map_err(map_io_error)?;

    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    if !secret.is_empty() {
        req.push_str(&format!("Authorization: Bearer {secret}\r\n"));
    }
    if let Some(payload) = body {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        ));
    }
    req.push_str("\r\n");

    stream.write_all(req.as_bytes()).map_err(map_io_error)?;
    if let Some(payload) = body {
        let write_timeout = remaining_budget(deadline)?;
        stream
            .set_write_timeout(Some(write_timeout))
            .map_err(map_io_error)?;
        stream.write_all(payload).map_err(map_io_error)?;
    }
    stream.flush().map_err(map_io_error)?;

    let mut buf = Vec::with_capacity(2048);
    let mut scratch = [0u8; READ_CHUNK];
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() >= MAX_HEADER_BYTES {
            return Err(HttpError::Transport(
                "HTTP response headers too large".into(),
            ));
        }
        let read_timeout = remaining_budget(deadline)?;
        set_read_timeout_best_effort(&stream, read_timeout)?;
        let n = stream.read(&mut scratch).map_err(map_io_error)?;
        if n == 0 {
            return Err(HttpError::Transport(
                "unexpected EOF reading HTTP headers".into(),
            ));
        }
        buf.extend_from_slice(&scratch[..n]);
    };

    let header_bytes = &buf[..header_end];
    let header_str = std::str::from_utf8(header_bytes)
        .map_err(|_| HttpError::Transport("invalid UTF-8 in HTTP headers".into()))?;
    let mut lines = header_str.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| HttpError::Transport("missing HTTP status line".into()))?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| HttpError::Transport(format!("malformed HTTP status line: {status_line}")))?
        .parse()
        .map_err(|_| HttpError::Transport(format!("invalid HTTP status code: {status_line}")))?;

    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim();
            let value = value.trim();
            if name.eq_ignore_ascii_case("content-length") {
                content_length =
                    Some(value.parse::<usize>().map_err(|_| {
                        HttpError::Transport("invalid Content-Length header".into())
                    })?);
            } else if name.eq_ignore_ascii_case("transfer-encoding")
                && value.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            }
        }
    }

    if method.eq_ignore_ascii_case("HEAD")
        || status == 204
        || status == 304
        || (100..200).contains(&status)
    {
        return Ok(HttpResponse {
            status,
            body: Vec::new(),
        });
    }

    let initial = buf.split_off(header_end + 4);
    let body = if chunked {
        read_chunked(&mut stream, initial, deadline, max_bytes)?
    } else if let Some(expected) = content_length {
        if expected > max_bytes {
            return Err(HttpError::ResponseTooLarge);
        }
        read_exact_len(&mut stream, initial, expected, deadline)?
    } else {
        read_to_eof_capped(&mut stream, initial, deadline, max_bytes)?
    };

    Ok(HttpResponse { status, body })
}

fn read_more(
    stream: &mut LocalStream,
    buf: &mut Vec<u8>,
    deadline: Instant,
) -> Result<usize, HttpError> {
    let mut scratch = [0u8; READ_CHUNK];
    let read_timeout = remaining_budget(deadline)?;
    set_read_timeout_best_effort(stream, read_timeout)?;
    let n = stream.read(&mut scratch).map_err(map_io_error)?;
    buf.extend_from_slice(&scratch[..n]);
    Ok(n)
}

fn read_exact_len(
    stream: &mut LocalStream,
    mut buf: Vec<u8>,
    expected: usize,
    deadline: Instant,
) -> Result<Vec<u8>, HttpError> {
    while buf.len() < expected {
        let n = read_more(stream, &mut buf, deadline)?;
        if n == 0 {
            return Err(HttpError::Transport(
                "unexpected EOF reading HTTP body".into(),
            ));
        }
    }
    buf.truncate(expected);
    Ok(buf)
}

fn read_to_eof_capped(
    stream: &mut LocalStream,
    mut buf: Vec<u8>,
    deadline: Instant,
    max_bytes: usize,
) -> Result<Vec<u8>, HttpError> {
    if buf.len() > max_bytes {
        return Err(HttpError::ResponseTooLarge);
    }
    loop {
        let n = read_more(stream, &mut buf, deadline)?;
        if buf.len() > max_bytes {
            return Err(HttpError::ResponseTooLarge);
        }
        if n == 0 {
            return Ok(buf);
        }
    }
}

fn read_chunked(
    stream: &mut LocalStream,
    mut pending: Vec<u8>,
    deadline: Instant,
    max_bytes: usize,
) -> Result<Vec<u8>, HttpError> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    loop {
        let line_end = loop {
            if let Some(rel) = pending[cursor..].windows(2).position(|w| w == b"\r\n") {
                break cursor + rel;
            }
            if pending.len() - cursor > 1024 {
                return Err(HttpError::Transport("HTTP chunk header too long".into()));
            }
            let n = read_more(stream, &mut pending, deadline)?;
            if n == 0 {
                return Err(HttpError::Transport(
                    "unexpected EOF in HTTP chunk header".into(),
                ));
            }
        };
        let size_line = std::str::from_utf8(&pending[cursor..line_end])
            .map_err(|_| HttpError::Transport("invalid UTF-8 in HTTP chunk size".into()))?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(size_hex, 16)
            .map_err(|_| HttpError::Transport(format!("invalid HTTP chunk size: {size_hex}")))?;
        cursor = line_end + 2;
        if chunk_len == 0 {
            // Drain trailing CRLF/trailers minimally if available; connection is closed anyway.
            return Ok(out);
        }
        if out.len().saturating_add(chunk_len) > max_bytes {
            return Err(HttpError::ResponseTooLarge);
        }
        let needed = cursor.saturating_add(chunk_len).saturating_add(2);
        while pending.len() < needed {
            let n = read_more(stream, &mut pending, deadline)?;
            if n == 0 {
                return Err(HttpError::Transport(
                    "unexpected EOF in HTTP chunk body".into(),
                ));
            }
        }
        out.extend_from_slice(&pending[cursor..cursor + chunk_len]);
        if &pending[cursor + chunk_len..cursor + chunk_len + 2] != b"\r\n" {
            return Err(HttpError::Transport(
                "missing CRLF after HTTP chunk body".into(),
            ));
        }
        cursor = needed;
        if cursor > 64 * 1024 {
            pending.drain(..cursor);
            cursor = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn short_unix_dir() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("cb")
            .tempdir_in("/tmp")
            .unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn closed_peer_timeout_einval_is_not_fatal() {
        let (peer, client) = std::os::unix::net::UnixStream::pair().unwrap();
        drop(peer);
        let stream = LocalStream::Unix(client);
        assert!(
            set_read_timeout_best_effort(&stream, Duration::from_millis(50)).is_ok(),
            "a peer that already replied and closed must not turn timeout arming into a transport error"
        );
    }

    #[cfg(unix)]
    #[test]
    fn unix_http_supports_get_put_patch_delete_chunked_and_204() {
        use std::os::unix::net::UnixListener;

        let dir = short_unix_dir();
        let sock = dir.path().join("ctrl.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            for idx in 0..5 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req = Vec::new();
                let mut buf = [0u8; 2048];
                loop {
                    let n = stream.read(&mut buf).unwrap();
                    if n == 0 {
                        break;
                    }
                    req.extend_from_slice(&buf[..n]);
                    if let Some(end) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&req[..end]).to_ascii_lowercase();
                        let len = headers
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length: "))
                            .and_then(|s| s.parse::<usize>().ok())
                            .unwrap_or(0);
                        if req.len() >= end + 4 + len {
                            break;
                        }
                    }
                }
                let text = String::from_utf8(req).unwrap();
                match idx {
                    0 => {
                        assert!(text.starts_with("GET /version HTTP/1.1"));
                        let body = r#"{"version":"v1.19.32"}"#;
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                            body.len()
                        )
                        .unwrap();
                    }
                    1 => {
                        assert!(text.starts_with("PUT /proxies/A HTTP/1.1"));
                        assert!(text.contains(r#"{"name":"node1"}"#));
                        write!(stream, "HTTP/1.1 204 No Content\r\n\r\n").unwrap();
                    }
                    2 => {
                        assert!(text.starts_with("PATCH /configs HTTP/1.1"));
                        assert!(text.contains(r#"{"mode":"global"}"#));
                        write!(stream, "HTTP/1.1 204 No Content\r\n\r\n").unwrap();
                    }
                    3 => {
                        assert!(text.starts_with("DELETE /connections/1 HTTP/1.1"));
                        write!(stream, "HTTP/1.1 204 No Content\r\n\r\n").unwrap();
                    }
                    _ => {
                        assert!(text.starts_with("GET /proxies HTTP/1.1"));
                        let resp = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n7\r\n{\"ok\":t\r\n4\r\nrue}\r\n0\r\n\r\n";
                        stream.write_all(resp.as_bytes()).unwrap();
                    }
                }
            }
        });

        let endpoint = ControllerEndpoint::Unix {
            path: sock.to_string_lossy().into_owned(),
        };
        let r0 = http_request(
            &endpoint,
            "",
            "GET",
            "/version",
            None,
            Duration::from_secs(2),
            4096,
        )
        .unwrap();
        assert_eq!(r0.status, 200);
        assert_eq!(
            String::from_utf8(r0.body).unwrap(),
            r#"{"version":"v1.19.32"}"#
        );

        let r1 = http_request(
            &endpoint,
            "",
            "PUT",
            "/proxies/A",
            Some(br#"{"name":"node1"}"#),
            Duration::from_secs(2),
            4096,
        )
        .unwrap();
        assert_eq!(r1.status, 204);
        assert!(r1.body.is_empty());

        let r2 = http_request(
            &endpoint,
            "",
            "PATCH",
            "/configs",
            Some(br#"{"mode":"global"}"#),
            Duration::from_secs(2),
            4096,
        )
        .unwrap();
        assert_eq!(r2.status, 204);

        let r3 = http_request(
            &endpoint,
            "",
            "DELETE",
            "/connections/1",
            None,
            Duration::from_secs(2),
            4096,
        )
        .unwrap();
        assert_eq!(r3.status, 204);

        let r4 = http_request(
            &endpoint,
            "",
            "GET",
            "/proxies",
            None,
            Duration::from_secs(2),
            4096,
        )
        .unwrap();
        assert_eq!(r4.status, 200);
        assert_eq!(String::from_utf8(r4.body).unwrap(), r#"{"ok":true}"#);

        server.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn unix_http_enforces_timeout_and_size_limit() {
        use std::os::unix::net::UnixListener;

        let dir = short_unix_dir();
        let sock = dir.path().join("slow.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            let (_s1, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_millis(300));
            let (mut s2, _) = listener.accept().unwrap();
            let _ = write!(
                s2,
                "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{}",
                "x".repeat(100)
            );
        });

        let endpoint = ControllerEndpoint::Unix {
            path: sock.to_string_lossy().into_owned(),
        };
        let timeout_err = http_request(
            &endpoint,
            "",
            "GET",
            "/version",
            None,
            Duration::from_millis(80),
            4096,
        )
        .unwrap_err();
        assert!(
            matches!(timeout_err, HttpError::Timeout(_)),
            "{timeout_err:?}"
        );

        let size_err = http_request(
            &endpoint,
            "",
            "GET",
            "/big",
            None,
            Duration::from_secs(2),
            16,
        )
        .unwrap_err();
        assert!(
            matches!(size_err, HttpError::ResponseTooLarge),
            "{size_err:?}"
        );

        server.join().unwrap();
    }

    #[test]
    fn tcp_http_roundtrip_and_chunked_decoding() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req = [0u8; 512];
            let n = stream.read(&mut req).unwrap();
            let text = String::from_utf8_lossy(&req[..n]);
            assert!(text
                .to_ascii_lowercase()
                .contains("authorization: bearer sec"));
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;ext=1\r\nhello\r\n6\r\n world\r\n0\r\n\r\n")
                .unwrap();
        });
        let ep = ControllerEndpoint::Tcp { port };
        let resp = http_request(
            &ep,
            "sec",
            "GET",
            "/version",
            None,
            Duration::from_secs(2),
            1024,
        )
        .unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"hello world");
        server.join().unwrap();
    }

    #[test]
    fn verify_pipe_server_pid_accepts_match_and_rejects_mismatch_or_missing() {
        assert_eq!(require_pipe_expected_pid(Some(4242)).unwrap(), 4242);
        let no_expected = require_pipe_expected_pid(None).unwrap_err();
        assert_eq!(no_expected.kind(), io::ErrorKind::PermissionDenied);

        assert!(verify_pipe_server_pid(Some(4242), 4242).is_ok());
        let mismatch = verify_pipe_server_pid(Some(9999), 4242).unwrap_err();
        assert_eq!(mismatch.kind(), io::ErrorKind::PermissionDenied);
        assert!(mismatch.to_string().contains("expected 4242"));
        assert!(mismatch.to_string().contains("got 9999"));
        let missing = verify_pipe_server_pid(None, 4242).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::PermissionDenied);
        assert!(missing.to_string().contains("expected 4242"));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn unix_socket_accepts_matching_server_pid() {
        use std::os::unix::net::UnixListener;

        let dir = short_unix_dir();
        let sock = dir.path().join("pid-ok.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf).unwrap();
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
        });

        let endpoint = ControllerEndpoint::Unix {
            path: sock.to_string_lossy().into_owned(),
        };
        let resp = http_request_verified(
            &endpoint,
            "",
            "GET",
            "/version",
            None,
            Duration::from_secs(2),
            4096,
            Some(std::process::id()),
        )
        .unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"{}");
        server.join().unwrap();
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn unix_socket_rejects_mismatched_server_pid_without_sending_request() {
        use std::os::unix::net::UnixListener;

        let dir = short_unix_dir();
        let sock = dir.path().join("pid-bad.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut buf = [0u8; 512];
            let n = stream.read(&mut buf).unwrap();
            assert_eq!(n, 0, "client must not send HTTP bytes on peer PID mismatch");
        });

        let endpoint = ControllerEndpoint::Unix {
            path: sock.to_string_lossy().into_owned(),
        };
        let wrong_pid = std::process::id().wrapping_add(1).max(2);
        let err = http_request_verified(
            &endpoint,
            "",
            "GET",
            "/version",
            None,
            Duration::from_secs(2),
            4096,
            Some(wrong_pid),
        )
        .unwrap_err();
        assert!(matches!(err, HttpError::PermissionDenied(_)), "{err:?}");
        server.join().unwrap();
    }

    #[cfg(windows)]
    fn spawn_single_shot_pipe_server(
        name: &str,
        reply: &'static [u8],
    ) -> (
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        std::thread::JoinHandle<()>,
    ) {
        use std::os::windows::ffi::OsStrExt;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use windows_sys::Win32::Foundation::{
            CloseHandle, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE,
        };
        use windows_sys::Win32::Storage::FileSystem::{
            FlushFileBuffers, ReadFile, WriteFile, PIPE_ACCESS_DUPLEX,
        };
        use windows_sys::Win32::System::Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
            PIPE_TYPE_BYTE, PIPE_WAIT,
        };

        let wide: Vec<u16> = std::ffi::OsStr::new(name)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let bytes_read = Arc::new(AtomicUsize::new(0));
        let recorded = bytes_read.clone();
        let pipe = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                4096,
                4096,
                0,
                std::ptr::null(),
            )
        };
        assert!(pipe != INVALID_HANDLE_VALUE && !pipe.is_null());
        let pipe_addr = pipe as usize;
        let handle = std::thread::spawn(move || {
            let pipe = pipe_addr as windows_sys::Win32::Foundation::HANDLE;
            let connected = unsafe { ConnectNamedPipe(pipe, std::ptr::null_mut()) };
            if connected != 0
                || io::Error::last_os_error().raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32)
            {
                let mut buf = [0u8; 512];
                let mut n: u32 = 0;
                let ok = unsafe {
                    ReadFile(
                        pipe,
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                        &mut n,
                        std::ptr::null_mut(),
                    )
                };
                if ok != 0 && n > 0 {
                    recorded.fetch_add(n as usize, Ordering::SeqCst);
                    let mut written: u32 = 0;
                    unsafe {
                        let _ = WriteFile(
                            pipe,
                            reply.as_ptr(),
                            reply.len() as u32,
                            &mut written,
                            std::ptr::null_mut(),
                        );
                        // DisconnectNamedPipe drops unread bytes; wait until the client
                        // has consumed the reply, matching lifecycle_handoff_tests.
                        let _ = FlushFileBuffers(pipe);
                    }
                }
                unsafe {
                    let _ = DisconnectNamedPipe(pipe);
                }
            }
            unsafe {
                let _ = CloseHandle(pipe);
            }
        });
        (bytes_read, handle)
    }

    #[cfg(windows)]
    #[test]
    fn windows_named_pipe_accepts_matching_server_pid() {
        let name = format!(r"\\.\pipe\crossbow-test-{}", uuid::Uuid::new_v4().simple());
        let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
        let (bytes_read, server) = spawn_single_shot_pipe_server(&name, reply);
        let ep = ControllerEndpoint::NamedPipe { name };
        let resp = http_request_verified(
            &ep,
            "",
            "GET",
            "/version",
            None,
            Duration::from_secs(2),
            1024,
            Some(std::process::id()),
        )
        .unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"{}");
        assert!(bytes_read.load(std::sync::atomic::Ordering::SeqCst) > 0);
        server.join().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_named_pipe_rejects_mismatched_server_pid_without_sending_request() {
        let name = format!(r"\\.\pipe\crossbow-test-{}", uuid::Uuid::new_v4().simple());
        let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
        let (bytes_read, server) = spawn_single_shot_pipe_server(&name, reply);
        let ep = ControllerEndpoint::NamedPipe { name };
        let wrong_pid = std::process::id().wrapping_add(1);
        let err = http_request_verified(
            &ep,
            "",
            "GET",
            "/version",
            None,
            Duration::from_secs(2),
            1024,
            Some(wrong_pid),
        )
        .unwrap_err();
        assert!(matches!(err, HttpError::PermissionDenied(_)), "{err:?}");
        server.join().unwrap();
        assert_eq!(
            bytes_read.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "mismatched pipe server must never receive HTTP request bytes"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_named_pipe_rejects_missing_expected_pid_before_connecting() {
        let ep = ControllerEndpoint::NamedPipe {
            name: format!(
                r"\\.\pipe\crossbow-no-expected-pid-{}",
                uuid::Uuid::new_v4().simple()
            ),
        };
        let err = http_request_verified(
            &ep,
            "",
            "GET",
            "/version",
            None,
            Duration::from_secs(1),
            1024,
            None,
        )
        .unwrap_err();
        assert!(matches!(err, HttpError::PermissionDenied(_)), "{err:?}");
    }

    #[cfg(windows)]
    #[test]
    fn windows_named_pipe_missing_returns_transport_error() {
        let name = format!(
            r"\\.\pipe\crossbow-missing-{}",
            uuid::Uuid::new_v4().simple()
        );
        let ep = ControllerEndpoint::NamedPipe { name };
        let err = http_request_verified(
            &ep,
            "",
            "GET",
            "/version",
            None,
            Duration::from_secs(1),
            1024,
            Some(std::process::id()),
        )
        .unwrap_err();
        assert!(matches!(err, HttpError::Transport(_)), "{err:?}");
    }
}
