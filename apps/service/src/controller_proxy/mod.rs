//! Service-side loopback controller proxy for privileged mihomo cores.
//! Enforces client authentication and a strict HTTP/WebSocket endpoint allowlist
//! so callers cannot hot-reload unfiltered YAML via PUT/PATCH /configs or /upgrade.

use std::io;
#[cfg(all(unix, not(target_os = "linux")))]
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

const MAX_CONNECTIONS: usize = 128;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_PUT_PROXY_BYTES: usize = 4096;
const MAX_PATCH_CONFIG_BYTES: usize = 256;
const MAX_QUERY_BYTES: usize = 1024;
const HEADER_TIMEOUT: Duration = Duration::from_secs(5);
const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const UPSTREAM_HTTP_TIMEOUT: Duration = Duration::from_secs(35);
const WS_POLL_TIMEOUT: Duration = Duration::from_millis(200);

pub fn generate_secret() -> Result<String, String> {
    let mut buf = [0u8; 32];
    fill_os_random(&mut buf)?;
    let mut hex = String::with_capacity(64);
    for byte in buf {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

#[cfg(target_os = "linux")]
fn fill_os_random(buf: &mut [u8]) -> Result<(), String> {
    let mut filled = 0;
    while filled < buf.len() {
        let rc =
            unsafe { libc::getrandom(buf[filled..].as_mut_ptr().cast(), buf.len() - filled, 0) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(format!("getrandom failed: {err}"));
        }
        if rc == 0 {
            return Err("getrandom returned 0 bytes".into());
        }
        filled += rc as usize;
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "linux")))]
fn fill_os_random(buf: &mut [u8]) -> Result<(), String> {
    let mut file =
        std::fs::File::open("/dev/urandom").map_err(|e| format!("open /dev/urandom: {e}"))?;
    file.read_exact(buf)
        .map_err(|e| format!("read /dev/urandom: {e}"))
}

#[cfg(windows)]
fn fill_os_random(buf: &mut [u8]) -> Result<(), String> {
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(
            h_algorithm: *mut std::ffi::c_void,
            pb_buffer: *mut u8,
            cb_buffer: u32,
            dw_flags: u32,
        ) -> i32;
    }
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(format!("BCryptGenRandom failed: {status:#x}"))
    }
}

/// RAII guard that holds an allocated loopback TCP port bound until the caller
/// hands it directly to a listener or drops it immediately before spawning the core.
pub struct ReservedPort {
    _listener: TcpListener,
    addr: SocketAddr,
}

impl ReservedPort {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    #[cfg(test)]
    pub fn into_listener(self) -> TcpListener {
        self._listener
    }
}

pub fn reserve_internal_port(avoid_ports: &[u16]) -> Result<ReservedPort, String> {
    // Keep rejected listeners alive for the loop so the OS does not hand back
    // the same excluded port on the next iteration.
    let mut rejected = Vec::new();
    for _ in 0..32 {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .map_err(|e| format!("allocate internal controller port: {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("inspect internal controller port: {e}"))?;
        if addr.port() >= 1024 && !avoid_ports.contains(&addr.port()) {
            return Ok(ReservedPort {
                _listener: listener,
                addr,
            });
        }
        rejected.push(listener);
    }
    Err("could not allocate available internal controller port >= 1024".into())
}

fn validate_proxy_config(
    listen_addr: SocketAddr,
    client_secret: &str,
    upstream_addr: SocketAddr,
    upstream_secret: &str,
) -> Result<(), String> {
    if !listen_addr.ip().is_loopback() || !upstream_addr.ip().is_loopback() {
        return Err("controller proxy only permits loopback addresses".into());
    }
    if listen_addr.port() < 1024 || upstream_addr.port() < 1024 {
        return Err("controller proxy requires non-privileged ports >= 1024".into());
    }
    if listen_addr == upstream_addr {
        return Err("controller proxy listen and upstream addresses must differ".into());
    }
    crate::policy::validate_secret(client_secret)?;
    crate::policy::validate_secret(upstream_secret)?;
    if client_secret == upstream_secret {
        return Err("controller proxy client and upstream secrets must differ".into());
    }
    Ok(())
}

pub struct ControllerProxy {
    stop: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
}

impl ControllerProxy {
    pub fn start(
        listen_addr: SocketAddr,
        client_secret: String,
        upstream_addr: SocketAddr,
        upstream_secret: String,
    ) -> Result<Self, String> {
        validate_proxy_config(listen_addr, &client_secret, upstream_addr, &upstream_secret)?;
        let listener = TcpListener::bind(listen_addr)
            .map_err(|e| format!("controller port {listen_addr} unavailable: {e}"))?;
        Self::start_with_listener(listener, client_secret, upstream_addr, upstream_secret)
    }

    pub fn start_with_listener(
        listener: TcpListener,
        client_secret: String,
        upstream_addr: SocketAddr,
        upstream_secret: String,
    ) -> Result<Self, String> {
        let listen_addr = listener
            .local_addr()
            .map_err(|e| format!("inspect controller proxy listener: {e}"))?;
        validate_proxy_config(listen_addr, &client_secret, upstream_addr, &upstream_secret)?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("configure controller proxy listener: {e}"))?;

        let stop = Arc::new(AtomicBool::new(false));
        let active_connections = Arc::new(AtomicUsize::new(0));
        let stop_loop = stop.clone();
        let client_secret = Arc::new(client_secret);
        let upstream_secret = Arc::new(upstream_secret);

        let accept_thread = thread::Builder::new()
            .name("cb-ctrl-proxy".into())
            .spawn(move || {
                while !stop_loop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            if let Err(err) = stream.set_nonblocking(false) {
                                let message =
                                    format!("configure accepted controller socket: {err}");
                                let _ = write_simple_response(
                                    &mut stream,
                                    500,
                                    "Internal Server Error",
                                    message.as_bytes(),
                                );
                                continue;
                            }
                            let prev = active_connections.fetch_add(1, Ordering::AcqRel);
                            if prev >= MAX_CONNECTIONS {
                                active_connections.fetch_sub(1, Ordering::AcqRel);
                                let _ = write_simple_response(
                                    &mut stream,
                                    503,
                                    "Service Unavailable",
                                    b"too many active controller connections",
                                );
                                continue;
                            }
                            let counter = active_connections.clone();
                            let stop_conn = stop_loop.clone();
                            let c_secret = client_secret.clone();
                            let u_secret = upstream_secret.clone();
                            if thread::Builder::new()
                                .name("cb-ctrl-conn".into())
                                .spawn(move || {
                                    let _guard = ConnectionGuard(counter);
                                    handle_connection(
                                        stream,
                                        &stop_conn,
                                        &c_secret,
                                        upstream_addr,
                                        &u_secret,
                                    );
                                })
                                .is_err()
                            {
                                active_connections.fetch_sub(1, Ordering::AcqRel);
                            }
                        }
                        Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(20));
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| format!("spawn controller proxy thread: {e}"))?;

        Ok(Self {
            stop,
            accept_thread: Some(accept_thread),
        })
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ControllerProxy {
    fn drop(&mut self) {
        self.stop();
    }
}

struct ConnectionGuard(Arc<AtomicUsize>);
impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug)]
struct HttpRejection {
    status: u16,
    reason: &'static str,
    message: &'static str,
}

impl HttpRejection {
    fn bad_request(message: &'static str) -> Self {
        Self {
            status: 400,
            reason: "Bad Request",
            message,
        }
    }
    fn unauthorized(message: &'static str) -> Self {
        Self {
            status: 401,
            reason: "Unauthorized",
            message,
        }
    }
    fn forbidden(message: &'static str) -> Self {
        Self {
            status: 403,
            reason: "Forbidden",
            message,
        }
    }
    fn bad_gateway(message: &'static str) -> Self {
        Self {
            status: 502,
            reason: "Bad Gateway",
            message,
        }
    }
}

enum Action {
    Http {
        method: String,
        upstream_target: String,
        body: &'static [u8],
        dynamic_body: Option<Vec<u8>>,
        scrub_config: bool,
    },
    WebSocket {
        upstream_target: String,
        ws_key: String,
    },
}

fn handle_connection(
    mut client: TcpStream,
    stop: &AtomicBool,
    client_secret: &str,
    upstream_addr: SocketAddr,
    upstream_secret: &str,
) {
    let _ = client.set_nodelay(true);
    let _ = client.set_read_timeout(Some(HEADER_TIMEOUT));
    let _ = client.set_write_timeout(Some(HEADER_TIMEOUT));

    let action = match parse_and_authorize(&mut client, client_secret) {
        Ok(action) => action,
        Err(rejection) => {
            let _ = write_simple_response(
                &mut client,
                rejection.status,
                rejection.reason,
                rejection.message.as_bytes(),
            );
            return;
        }
    };

    match action {
        Action::Http {
            method,
            upstream_target,
            body,
            dynamic_body,
            scrub_config,
        } => {
            let payload = dynamic_body.as_deref().unwrap_or(body);
            if let Err(rejection) = forward_http(
                &mut client,
                upstream_addr,
                upstream_secret,
                &method,
                &upstream_target,
                payload,
                scrub_config,
            ) {
                let _ = write_simple_response(
                    &mut client,
                    rejection.status,
                    rejection.reason,
                    rejection.message.as_bytes(),
                );
            }
        }
        Action::WebSocket {
            upstream_target,
            ws_key,
        } => {
            if let Err(rejection) = forward_websocket(
                client,
                stop,
                upstream_addr,
                upstream_secret,
                &upstream_target,
                &ws_key,
            ) {
                // Only reached when upstream fails before the socket was handed to relay;
                // errors after moving `client` write directly inside `forward_websocket`.
                let _ = rejection;
            }
        }
    }
}

mod auth;
mod forward;

use auth::parse_and_authorize;
#[cfg(test)]
use auth::{find_double_crlf, is_allowed_loopback_host, read_exact_body, read_http_head};
use forward::{forward_http, forward_websocket, write_simple_response};

#[cfg(test)]
mod tests;
