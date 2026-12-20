//! 内核 WS 建连、可中断等待与带超时读循环。

use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::LOG_FLUSH_INTERVAL;
use tungstenite::Message;

/// WS 建连上限：内核假死时 TCP connect 不能无限等待。
pub(super) const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// WS 握手上限：内核假死时握手 read/write 不能无限等待。
pub(super) const WS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
/// 可中断等待的轮询粒度：停核/退订后最迟 50ms 退出。
pub(super) const WS_CANCEL_POLL: Duration = Duration::from_millis(50);

/// WS 半开重连阈值：读超时≠断线，静默超过该窗口才判定半开并重连。
pub(super) const WS_STALE_RECONNECT: Duration = Duration::from_secs(5);

pub(super) fn ws_url(port: u16, secret: &str, path: &str) -> String {
    // path 可能自带查询串（如 /logs?level=info）——token 必须用 & 续接，
    // 否则 token 被吞进上一个参数值，内核 401，日志通道无限重连。
    let sep = if path.contains('?') { "&" } else { "?" };
    format!("ws://127.0.0.1:{port}{path}{sep}token={secret}")
}

/// 可中断等待：每 [`WS_CANCEL_POLL`] 检查一次运行标志。返回 `false` 表示
/// 等待期间已停核/退订，调用方应立即退出而不是继续重连。
pub(super) fn sleep_while_running(flag: &AtomicBool, total: Duration) -> bool {
    let deadline = Instant::now() + total;
    loop {
        if !flag.load(Ordering::SeqCst) {
            return false;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return true;
        }
        std::thread::sleep(remaining.min(WS_CANCEL_POLL));
    }
}

pub(super) fn resolve_ws_addr(url: &str) -> Result<SocketAddr, ()> {
    let parsed = url::Url::parse(url).map_err(|_| ())?;
    let host = parsed.host().ok_or(())?;
    let port = parsed.port_or_known_default().ok_or(())?;
    match host {
        url::Host::Ipv4(ip) => Ok(SocketAddr::new(IpAddr::V4(ip), port)),
        url::Host::Ipv6(ip) => Ok(SocketAddr::new(IpAddr::V6(ip), port)),
        url::Host::Domain(domain) => (domain, port)
            .to_socket_addrs()
            .map_err(|_| ())?
            .next()
            .ok_or(()),
    }
}

/// 有界建连 + 握手：`tungstenite::connect` 没有超时，内核假死时读写线程
/// 会永久卡在 connect/握手。这里先按超时建 TCP，再把读写超时压到握手预算内。
/// 注意：握手成功后读循环会重新设置自己的读超时。
pub(super) fn connect_bounded_with(
    url: &str,
    connect_timeout: Duration,
    handshake_timeout: Duration,
) -> Result<tungstenite::WebSocket<TcpStream>, ()> {
    let addr = resolve_ws_addr(url)?;
    let tcp = TcpStream::connect_timeout(&addr, connect_timeout).map_err(|_| ())?;
    let _ = tcp.set_nodelay(true);
    tcp.set_read_timeout(Some(handshake_timeout))
        .map_err(|_| ())?;
    tcp.set_write_timeout(Some(handshake_timeout))
        .map_err(|_| ())?;
    tungstenite::client(url, tcp)
        .map(|(ws, _)| ws)
        .map_err(|_| ())
}

pub(super) fn connect_bounded(url: &str) -> Result<tungstenite::WebSocket<TcpStream>, ()> {
    connect_bounded_with(url, WS_CONNECT_TIMEOUT, WS_HANDSHAKE_TIMEOUT)
}

/// 阻塞式 WS 读循环：断线自动重连，退订后于下一条消息前退出。
/// WS 读循环（自动重连）。
///
/// `stale`：静默判定窗口。给到值时给底层 TCP 设读超时，超过 `stale`
/// 未收到任何帧即断开重连——修复 TCP 半开（睡眠唤醒/网络切换/内核假死）
/// 导致 read 永久阻塞、托盘速率冻结在旧值的问题。None = 保持旧行为
/// （适合长期无推送也属正常的通道，如日志）。
///
/// `last_seen`：每收到一条文本帧即刷新，供上层看门狗判断通道活性
/// （读线程意外死亡时心跳停走，看门狗据此强制重订）。
pub(super) fn read_loop(
    url: &str,
    flag: Arc<AtomicBool>,
    stale: Option<Duration>,
    last_seen: Option<Arc<Mutex<Instant>>>,
    mut on_status: Option<&mut dyn FnMut(bool)>,
    mut on_text: impl FnMut(Option<Message>),
) {
    const READ_TIMEOUT: Duration = Duration::from_secs(2);
    'outer: while flag.load(Ordering::SeqCst) {
        let mut ws = match connect_bounded(url) {
            Ok(ws) => ws,
            Err(()) => {
                if flag.load(Ordering::SeqCst) {
                    if let Some(status) = on_status.as_mut() {
                        status(false);
                    }
                }
                if !sleep_while_running(&flag, Duration::from_secs(1)) {
                    break 'outer;
                }
                continue;
            }
        };
        if !flag.load(Ordering::SeqCst) {
            break;
        }
        if let Some(status) = on_status.as_mut() {
            status(true);
        }
        let timeout = if stale.is_some() {
            READ_TIMEOUT
        } else {
            LOG_FLUSH_INTERVAL
        };
        let _ = ws.get_ref().set_read_timeout(Some(timeout));
        let mut last_msg = Instant::now();
        loop {
            if !flag.load(Ordering::SeqCst) {
                break 'outer;
            }
            match ws.read() {
                Ok(Message::Ping(_) | Message::Pong(_)) => {}
                Ok(msg @ Message::Text(_)) => {
                    last_msg = Instant::now();
                    if let Some(t) = &last_seen {
                        *t.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
                    }
                    on_text(Some(msg));
                }
                Ok(Message::Close(_)) => break, // 内核重启中，走重连
                Ok(_) => {}
                Err(tungstenite::Error::Io(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    // 读超时≠断线：仅在静默超过 stale 窗口时才判定半开重连
                    on_text(None);
                    if stale.is_some_and(|limit| last_msg.elapsed() > limit) {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        if flag.load(Ordering::SeqCst) {
            if let Some(status) = on_status.as_mut() {
                status(false);
            }
        }
        drop(ws);
        if !sleep_while_running(&flag, Duration::from_millis(500)) {
            break;
        }
    }
}
