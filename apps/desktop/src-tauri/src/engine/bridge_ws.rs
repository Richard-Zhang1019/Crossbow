//! 内核 WS 建连、可中断等待与带超时读循环（支持 Tcp / Unix Socket / Named Pipe）。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crossbow_core::ControllerEndpoint;
use tungstenite::Message;

use super::super::api::transport::{LocalStream, StreamCancel};
use super::LOG_FLUSH_INTERVAL;

/// WS 建连上限：内核假死时建连不能无限等待。
const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// WS 握手上限：内核假死时握手 read/write 不能无限等待。
const WS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
/// 可中断等待的轮询粒度：停核/退订/换代后最迟 50ms 退出。
const WS_CANCEL_POLL: Duration = Duration::from_millis(50);

/// WS 半开重连阈值：读超时≠断线，静默超过该窗口才判定半开并重连。
pub(super) const WS_STALE_RECONNECT: Duration = Duration::from_secs(5);

pub(super) fn ws_target(endpoint: &ControllerEndpoint, secret: &str, path: &str) -> String {
    // path 可能自带查询串（如 /logs?level=info）——token 必须用 & 续接，
    // 否则 token 被吞进上一个参数值，内核 401，日志通道无限重连。
    let sep = if path.contains('?') { "&" } else { "?" };
    match endpoint {
        ControllerEndpoint::Tcp { port } => {
            format!("ws://127.0.0.1:{port}{path}{sep}token={secret}")
        }
        ControllerEndpoint::Unix { .. } | ControllerEndpoint::NamedPipe { .. } => {
            format!("ws://localhost{path}{sep}token={secret}")
        }
    }
}

#[cfg(test)]
pub(super) fn ws_url(port: u16, secret: &str, path: &str) -> String {
    ws_target(&ControllerEndpoint::Tcp { port }, secret, path)
}

/// 单个订阅读循环的即时取消信号：同时打断等待退避与阻塞中的 TCP/Unix 读写。
pub(super) struct StopSignal {
    active: AtomicBool,
    wake_lock: Mutex<()>,
    wake_cv: Condvar,
    stream_cancel: Mutex<Option<StreamCancel>>,
}

impl StopSignal {
    pub(super) fn new() -> Self {
        Self {
            active: AtomicBool::new(true),
            wake_lock: Mutex::new(()),
            wake_cv: Condvar::new(),
            stream_cancel: Mutex::new(None),
        }
    }

    pub(super) fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    pub(super) fn cancel(&self) {
        let handle = {
            let _wake = self.wake_lock.lock().unwrap_or_else(|e| e.into_inner());
            self.active.store(false, Ordering::SeqCst);
            self.stream_cancel
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
        };
        self.wake_cv.notify_all();
        if let Some(handle) = handle {
            handle.cancel();
        }
    }

    pub(super) fn notify_wake(&self) {
        let _wake = self.wake_lock.lock().unwrap_or_else(|e| e.into_inner());
        drop(_wake);
        self.wake_cv.notify_all();
    }

    fn set_stream_cancel(&self, cancel: StreamCancel) -> bool {
        let _wake = self.wake_lock.lock().unwrap_or_else(|e| e.into_inner());
        if !self.active.load(Ordering::SeqCst) {
            drop(_wake);
            cancel.cancel();
            return false;
        }
        *self.stream_cancel.lock().unwrap_or_else(|e| e.into_inner()) = Some(cancel);
        true
    }

    fn clear_stream_cancel(&self) {
        *self.stream_cancel.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn wait_timeout(&self, timeout: Duration) {
        let guard = self.wake_lock.lock().unwrap_or_else(|e| e.into_inner());
        if !self.active.load(Ordering::SeqCst) {
            return;
        }
        let _ = self
            .wake_cv
            .wait_timeout(guard, timeout)
            .unwrap_or_else(|e| e.into_inner());
    }
}

struct StreamCancelGuard<'a>(&'a StopSignal);

impl Drop for StreamCancelGuard<'_> {
    fn drop(&mut self) {
        self.0.clear_stream_cancel();
    }
}

fn is_active(stop: &StopSignal, expected_gen: u64, current_gen: &AtomicU64) -> bool {
    stop.is_active() && current_gen.load(Ordering::Acquire) == expected_gen
}

/// 可中断等待：退订通过 Condvar 立刻唤醒，代次外部变更最多延迟 [`WS_CANCEL_POLL`]。
pub(super) fn sleep_while_stop_active(
    stop: &StopSignal,
    expected_gen: u64,
    current_gen: &AtomicU64,
    total: Duration,
) -> bool {
    let deadline = Instant::now() + total;
    loop {
        if !is_active(stop, expected_gen, current_gen) {
            return false;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return true;
        }
        stop.wait_timeout(remaining.min(WS_CANCEL_POLL));
    }
}

#[cfg(test)]
pub(super) fn sleep_while_active(
    flag: &AtomicBool,
    expected_gen: u64,
    current_gen: &AtomicU64,
    total: Duration,
) -> bool {
    let deadline = Instant::now() + total;
    loop {
        if !flag.load(Ordering::SeqCst) || current_gen.load(Ordering::Acquire) != expected_gen {
            return false;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return true;
        }
        std::thread::sleep(remaining.min(WS_CANCEL_POLL));
    }
}

#[cfg(test)]
pub(super) fn sleep_while_running(flag: &AtomicBool, total: Duration) -> bool {
    let gen = AtomicU64::new(0);
    sleep_while_active(flag, 0, &gen, total)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ConnectError {
    Retryable,
    PermissionDenied,
}

/// 有界建连 + 握手：`tungstenite::connect` 没有超时，内核假死时读写线程
/// 会永久卡在 connect/握手。这里先按超时建本地流，再把读写超时压到握手预算内。
/// 注意：握手成功后读循环会重新设置自己的读超时。
#[cfg(test)]
pub(super) fn connect_bounded_with(
    endpoint: &ControllerEndpoint,
    expected_pid: Option<u32>,
    url: &str,
    connect_timeout: Duration,
    handshake_timeout: Duration,
) -> Result<tungstenite::WebSocket<LocalStream>, ConnectError> {
    connect_bounded_cancellable(
        endpoint,
        expected_pid,
        url,
        connect_timeout,
        handshake_timeout,
        None,
    )
}

fn connect_bounded_cancellable(
    endpoint: &ControllerEndpoint,
    expected_pid: Option<u32>,
    url: &str,
    connect_timeout: Duration,
    handshake_timeout: Duration,
    stop: Option<&StopSignal>,
) -> Result<tungstenite::WebSocket<LocalStream>, ConnectError> {
    let stream =
        LocalStream::connect_verified(endpoint, expected_pid, connect_timeout).map_err(|err| {
            if err.kind() == std::io::ErrorKind::PermissionDenied {
                ConnectError::PermissionDenied
            } else {
                ConnectError::Retryable
            }
        })?;
    stream
        .set_read_timeout(Some(handshake_timeout))
        .map_err(|_| ConnectError::Retryable)?;
    stream
        .set_write_timeout(Some(handshake_timeout))
        .map_err(|_| ConnectError::Retryable)?;
    if let Some(stop) = stop {
        if !stop.set_stream_cancel(stream.cancel_handle()) {
            return Err(ConnectError::Retryable);
        }
    }
    let result = tungstenite::client(url, stream)
        .map(|(ws, _)| ws)
        .map_err(|_| ConnectError::Retryable);
    if result.is_err() {
        if let Some(stop) = stop {
            stop.clear_stream_cancel();
        }
    }
    result
}

fn connect_bounded(
    endpoint: &ControllerEndpoint,
    expected_pid: Option<u32>,
    url: &str,
    stop: &StopSignal,
) -> Result<tungstenite::WebSocket<LocalStream>, ConnectError> {
    connect_bounded_cancellable(
        endpoint,
        expected_pid,
        url,
        WS_CONNECT_TIMEOUT,
        WS_HANDSHAKE_TIMEOUT,
        Some(stop),
    )
}

/// 阻塞式 WS 读循环：断线自动重连，退订或 `session_generation` 推进后立即退出。
#[allow(clippy::too_many_arguments)]
pub(super) fn read_loop(
    endpoint: &ControllerEndpoint,
    expected_pid: Option<u32>,
    url: &str,
    stop: Arc<StopSignal>,
    expected_gen: u64,
    current_gen: Arc<AtomicU64>,
    stale: Option<Duration>,
    last_seen: Option<Arc<Mutex<Instant>>>,
    mut on_status: Option<&mut dyn FnMut(bool)>,
    mut on_text: impl FnMut(Option<Message>),
) {
    const READ_TIMEOUT: Duration = Duration::from_millis(250);
    'outer: while is_active(&stop, expected_gen, &current_gen) {
        let mut ws = match connect_bounded(endpoint, expected_pid, url, &stop) {
            Ok(ws) => ws,
            Err(ConnectError::PermissionDenied) => {
                if is_active(&stop, expected_gen, &current_gen) {
                    if let Some(status) = on_status.as_mut() {
                        status(false);
                    }
                }
                break 'outer;
            }
            Err(ConnectError::Retryable) => {
                if is_active(&stop, expected_gen, &current_gen) {
                    if let Some(status) = on_status.as_mut() {
                        status(false);
                    }
                }
                if !sleep_while_stop_active(
                    &stop,
                    expected_gen,
                    &current_gen,
                    Duration::from_secs(1),
                ) {
                    break 'outer;
                }
                continue;
            }
        };
        let _cancel_guard = StreamCancelGuard(&stop);
        if !is_active(&stop, expected_gen, &current_gen) {
            break;
        }
        if let Some(status) = on_status.as_mut() {
            status(true);
        }
        let timeout = if stale.is_some() {
            READ_TIMEOUT
        } else {
            LOG_FLUSH_INTERVAL.min(READ_TIMEOUT)
        };
        let _ = ws.get_ref().set_read_timeout(Some(timeout));
        let mut last_msg = Instant::now();
        loop {
            if !is_active(&stop, expected_gen, &current_gen) {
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
        if is_active(&stop, expected_gen, &current_gen) {
            if let Some(status) = on_status.as_mut() {
                status(false);
            }
        }
        drop(ws);
        drop(_cancel_guard);
        if !sleep_while_stop_active(
            &stop,
            expected_gen,
            &current_gen,
            Duration::from_millis(500),
        ) {
            break;
        }
    }
}
