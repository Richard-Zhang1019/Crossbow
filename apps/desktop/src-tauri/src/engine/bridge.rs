//! 内核 WS 数据桥：traffic / connections / logs 三路订阅。
//!
//! 设计要点（DESIGN §5.2）：连接按页面订退；最近日志由独立常驻读线程缓存，
//! Rust 侧持有唯一 WS 读线程并做节流聚合后 emit 事件——避免大快照刷爆
//! webview。读线程阻塞式 read（内核每秒必推数据），退订后最迟约 1 秒退出；
//! 连接断开（内核重启中）自动重连。

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::platform::process_resolve::{
    socket_address, ConnectionSocket, ProcessLookup, SocketKey,
};
use serde::Serialize;
use tungstenite::Message;

pub const EV_TRAFFIC: &str = "traffic://data";
pub const EV_CONNECTIONS: &str = "connections://data";
pub const EV_LOGS: &str = "logs://data";
pub const EV_LOG_STATUS: &str = "logs://status";

/// 每通道订阅态：活跃标志 + 最近活动时间（冻结判定用，#111）。
type ChannelSubscriptions = HashMap<&'static str, (Arc<AtomicBool>, Arc<Mutex<Instant>>)>;

/// WS 建连上限：内核假死时 TCP connect 不能无限等待。
const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// WS 握手上限：内核假死时握手 read/write 不能无限等待。
const WS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
/// 可中断等待的轮询粒度：停核/退订后最迟 50ms 退出。
const WS_CANCEL_POLL: Duration = Duration::from_millis(50);

/// connections 快照推送间隔下限（mihomo 原生 1Hz）。
const CONN_MIN_INTERVAL: Duration = Duration::from_millis(1000);
/// 单次快照推送的最大行数：系统代理全开时连接可达数千上万，
/// 超限部分截断（前端按 totals 展示全量），避免巨型 IPC 载荷。
const CONN_MAX_ROWS: usize = 1000;
/// 日志批量 flush：间隔或条数任一达到即发。
const LOG_FLUSH_INTERVAL: Duration = Duration::from_millis(300);
/// WS 半开重连阈值：读超时≠断线，静默超过该窗口才判定半开并重连。
const WS_STALE_RECONNECT: Duration = Duration::from_secs(5);
const LOG_FLUSH_COUNT: usize = 20;

#[derive(Default)]
pub struct WsHub {
    /// channel 名 → (活跃标志, 最近一条消息时刻)。false = 已请求退订，读线程自行退出。
    /// 重订同Channel时旧标志被置 false（读线程最迟约 2 秒退出），新读线程顶替——
    /// 「订阅还在但已死/连着旧端口」的冻结形态由此自愈。
    active: Mutex<ChannelSubscriptions>,
    /// 页面订阅意图：channel 名 → 订阅方集合。订阅方是页面实例标识
    /// （前端挂载时生成、卸载时移除）。多页面可共享同一通道（概览与
    /// 连接页都订 connections）——只有最后一个订阅方离开才移除意图并
    /// 停读线程；重复登记幂等（30s 自愈补订、StrictMode 重挂不膨胀）。
    /// 内核重启后据此重订——覆盖「页面在内核 Starting 期间挂载、订阅
    /// 命令失败」的窗口，保证 Running 后自动补上。#555
    wanted: Arc<Mutex<HashMap<&'static str, HashSet<String>>>>,
    /// Keep the lookup rate and in-flight scan across connection view subscriptions.
    connection_process_lookup: Arc<Mutex<ProcessLookup>>,
    logs: Arc<Mutex<crate::diagnostics::log_cache::LogCache>>,
    log_source: Mutex<Option<(u16, String)>>,
    log_view: Mutex<Option<String>>,
}

impl WsHub {
    pub fn begin_log_view(&self, subscriber: String) {
        let mut view = self.log_view.lock().unwrap_or_else(|e| e.into_inner());
        *view = Some(subscriber.clone());
        self.want_channel("logs", &subscriber);
    }

    pub fn end_log_view(&self, subscriber: &str) {
        let mut view = self.log_view.lock().unwrap_or_else(|e| e.into_inner());
        if view.as_deref() == Some(subscriber) {
            *view = None;
            self.unsubscribe("logs");
        }
    }

    fn subscribe<F>(&self, name: &'static str, spawn_reader: F) -> Result<(), String>
    where
        F: FnOnce(Arc<AtomicBool>, Arc<Mutex<Instant>>) + Send + 'static,
    {
        let mut map = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((flag, _)) = map.get(name) {
            if flag.load(Ordering::SeqCst) {
                // 旧读线程仍在：请它退场（重订永远以最新 URL/回调为准）
                flag.store(false, Ordering::SeqCst);
            }
        }
        let flag = Arc::new(AtomicBool::new(true));
        let last_seen = Arc::new(Mutex::new(Instant::now()));
        map.insert(name, (flag.clone(), last_seen.clone()));
        drop(map);
        spawn_reader(flag, last_seen);
        Ok(())
    }

    /// Serialize page reader installation with the final release. A watchdog
    /// or controller lookup may finish after the page has already left; it must
    /// neither resurrect an unwanted channel nor race a release stopping it.
    fn subscribe_page<F>(&self, name: &'static str, spawn_reader: F) -> Result<(), String>
    where
        F: FnOnce(Arc<AtomicBool>, Arc<Mutex<Instant>>) + Send + 'static,
    {
        let wanted = self.wanted.lock().unwrap_or_else(|e| e.into_inner());
        if !wanted.contains_key(name) {
            return Ok(());
        }
        // Lock order is always wanted -> active, including release/staleness.
        let result = self.subscribe(name, spawn_reader);
        drop(wanted);
        result
    }

    /// 页面订阅意图登记：必须在订阅命令的最入口调用（require_controller
    /// 之前）——内核 Starting 期间挂载的页面订阅命令会失败，意图集是
    /// Running 后补订的唯一依据。同一订阅方重复登记幂等。
    pub fn want_channel(&self, name: &'static str, subscriber: &str) {
        self.wanted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(name)
            .or_default()
            .insert(subscriber.to_owned());
    }

    pub fn want_connections(&self, subscriber: &str, include_processes: bool) {
        let mut wanted = self.wanted.lock().unwrap_or_else(|e| e.into_inner());
        wanted
            .entry("connections")
            .or_default()
            .insert(subscriber.to_owned());
        // include_processes 只做粘性登记、不做清除：任一订阅方要过进程
        // 解析，通道 reader 就带（payload 多余字段对不要的页面无影响）；
        // 进程意图随 connections 集合归零在 release 里一起清。
        if include_processes {
            wanted
                .entry("connection-processes")
                .or_default()
                .insert(subscriber.to_owned());
        }
    }

    /// 是否还有页面通道需要数据（有则内核 Running 后应重订）。
    pub fn any_page_channel_wanted(&self) -> bool {
        !self
            .wanted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    /// 页面 1Hz 通道（traffic/connections）是否有「订阅在但消息停更」的
    /// 冻结——内核重启换 port/secret 后，旧读线程会在死端口上无限重连，
    /// 心跳停更即暴露。以 wanted 意图集为准（退订后 active 表项仍在，
    /// 不看意图会给没人要的通道反复重订）；logs 事件驱动、静默属正常，
    /// 不参与判定；心跳缺位（None）不判冻结：兼容 Starting 窗口的未订上状态。
    pub fn any_page_channel_stale(&self, threshold: Duration) -> bool {
        let wanted = self.wanted.lock().unwrap_or_else(|e| e.into_inner());
        ["traffic", "connections"].into_iter().any(|name| {
            wanted.contains_key(name)
                && self
                    .last_message_ago(name)
                    .is_some_and(|ago| ago >= threshold)
        })
    }

    /// 指定 channel 距最近一条消息的时长；从未订阅返回 None。
    pub fn last_message_ago(&self, name: &str) -> Option<Duration> {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .map(|(_, t)| t.lock().unwrap_or_else(|e| e.into_inner()).elapsed())
    }

    /// 页面通道退订：移除订阅方自己的意图。最后一个订阅方离开才移除
    /// 通道意图并停读线程——先到的页面退订不能杀死后到页面的数据流
    /// （#555：概览卸载的延迟退订曾把连接页刚建立的订阅直接删掉）。
    pub fn release(&self, name: &str, subscriber: &str) {
        let mut wanted = self.wanted.lock().unwrap_or_else(|e| e.into_inner());
        let Some(subscribers) = wanted.get_mut(name) else {
            return;
        };
        subscribers.remove(subscriber);
        if !subscribers.is_empty() {
            return;
        }
        wanted.remove(name);
        if name == "connections" {
            wanted.remove("connection-processes");
        }
        // Keep wanted locked until the old reader is stopped. Otherwise a new
        // subscriber can install its reader here and have this release kill it.
        self.stop_reader(name);
    }

    /// 停掉指定通道的读线程（若有）。
    fn stop_reader(&self, name: &str) {
        if let Some((flag, _)) = self
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
        {
            flag.store(false, Ordering::SeqCst);
        }
    }

    /// 单方通道退订（logs / logs-cache / traffic-tray / logs-file）：
    /// 无订阅方概念，整条移除意图并停线程。页面通道（traffic /
    /// connections）用 [`Self::release`]。
    pub fn unsubscribe(&self, name: &str) {
        self.wanted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
        self.stop_reader(name);
    }

    pub fn unsubscribe_all(&self) {
        for (flag, _) in self
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
        {
            flag.store(false, Ordering::SeqCst);
        }
    }

    /// 托盘实时速率专用订阅：独立 channel（与前端 traffic 互不干扰），
    /// 每次 tick 回调 (up, down) 字节/秒。菜单栏常驻，不受页面挂载影响。
    /// 带心跳追踪，供看门狗发现「订阅在但不再更新」的冻结并强制重订。
    pub fn subscribe_traffic_tray(
        &self,
        port: u16,
        secret: &str,
        on_tick: impl Fn(u64, u64) + Send + 'static,
    ) -> Result<(), String> {
        let url = ws_url(port, secret, "/traffic");
        self.subscribe("traffic-tray", move |flag, last_seen| {
            std::thread::spawn(move || {
                read_loop(
                    &url,
                    flag,
                    Some(WS_STALE_RECONNECT),
                    Some(last_seen),
                    None,
                    |msg| {
                        if let Some(Message::Text(txt)) = msg {
                            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
                                let up = v.get("up").and_then(|x| x.as_u64()).unwrap_or(0);
                                let down = v.get("down").and_then(|x| x.as_u64()).unwrap_or(0);
                                on_tick(up, down);
                            }
                        }
                    },
                );
            });
        })
    }

    pub fn unsubscribe_tray_traffic(&self) {
        self.unsubscribe("traffic-tray");
    }

    /// #567：常驻低频 /connections 采样（统计聚合用，独立于页面订阅）。
    /// 每个可见快照均参与聚合；跳过中间帧会遗漏短连接，不能按累计值推断无损。
    pub fn subscribe_stats_connections(
        &self,
        port: u16,
        secret: &str,
        on_frame: impl Fn(&str) + Send + 'static,
    ) -> Result<(), String> {
        let url = ws_url(port, secret, "/connections");
        self.subscribe("stats-connections", move |flag, last_seen| {
            std::thread::spawn(move || {
                read_loop(
                    &url,
                    flag,
                    Some(WS_STALE_RECONNECT),
                    Some(last_seen),
                    None,
                    |msg| {
                        if let Some(Message::Text(txt)) = msg {
                            on_frame(&txt);
                        }
                    },
                );
            });
        })
    }

    pub fn unsubscribe_stats(&self) {
        self.unsubscribe("stats-connections");
    }

    pub fn subscribe_traffic(
        &self,
        port: u16,
        secret: &str,
        emit: impl Fn(&'static str, serde_json::Value) + Send + 'static,
    ) -> Result<(), String> {
        let url = ws_url(port, secret, "/traffic");
        self.subscribe_page("traffic", move |flag, last_seen| {
            std::thread::spawn(move || {
                read_loop(
                    &url,
                    flag,
                    Some(WS_STALE_RECONNECT),
                    Some(last_seen),
                    None,
                    |msg| {
                        if let Some(Message::Text(txt)) = msg {
                            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
                                emit(EV_TRAFFIC, v);
                            }
                        }
                    },
                );
            });
        })
    }

    pub fn subscribe_connections(
        &self,
        port: u16,
        secret: &str,
        emit: impl Fn(&'static str, serde_json::Value) + Send + 'static,
    ) -> Result<(), String> {
        let url = ws_url(port, secret, "/connections");
        // Snapshot the processing mode and install the reader under the same
        // intent lock. A delayed overview/watchdog subscription must not replace
        // a process-aware reader with an earlier include_processes=false choice.
        let wanted = self.wanted.lock().unwrap_or_else(|e| e.into_inner());
        if !wanted.contains_key("connections") {
            return Ok(());
        }
        let process_lookup = wanted
            .contains_key("connection-processes")
            .then(|| self.connection_process_lookup.clone());
        let result = self.subscribe("connections", move |flag, last_seen| {
            std::thread::spawn(move || {
                let mut last_emit = Instant::now() - CONN_MIN_INTERVAL;
                read_loop(
                    &url,
                    flag.clone(),
                    Some(WS_STALE_RECONNECT),
                    Some(last_seen),
                    None,
                    |msg| {
                        if let Some(Message::Text(txt)) = msg {
                            if last_emit.elapsed() < CONN_MIN_INTERVAL {
                                return;
                            }
                            let payload = {
                                let mut lookup = process_lookup.as_ref().map(|lookup| {
                                    lookup.lock().unwrap_or_else(|error| error.into_inner())
                                });
                                if !flag.load(Ordering::SeqCst) {
                                    return;
                                }
                                compact_connections(&txt, lookup.as_deref_mut())
                            };
                            if let Some(payload) = payload {
                                last_emit = Instant::now();
                                emit(EV_CONNECTIONS, payload);
                            }
                        }
                    },
                );
            });
        });
        drop(wanted);
        result
    }

    pub fn subscribe_logs(
        &self,
        port: u16,
        secret: &str,
        emit: impl Fn(&'static str, serde_json::Value) + Send + 'static,
    ) -> Result<(), String> {
        // A single process-lifetime reader serves page history and live events.
        // Page navigation must not restart it or lose logs generated off-page.
        let mut source = self.log_source.lock().unwrap_or_else(|e| e.into_inner());
        if source
            .as_ref()
            .is_some_and(|(p, s)| *p == port && s == secret)
            && self
                .active
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get("logs-cache")
                .is_some_and(|(flag, _)| flag.load(Ordering::SeqCst))
        {
            return Ok(());
        }
        *source = Some((port, secret.to_owned()));
        let cache = self.logs.clone();
        let wanted = self.wanted.clone();
        let generation = cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .begin_stream();
        let url = ws_url(port, secret, "/logs?level=info");
        self.subscribe("logs-cache", move |flag, _last_seen| {
            std::thread::spawn(move || {
                let mut batch: Vec<crate::diagnostics::log_cache::Entry> = Vec::new();
                let mut last_flush = Instant::now();
                let mut on_status = |connected| {
                    let status = cache.lock().unwrap_or_else(|e| e.into_inner()).set_connected(generation, connected);
                    if let Some(status) = status {
                        if wanted.lock().unwrap_or_else(|e| e.into_inner()).contains_key("logs") {
                            emit(EV_LOG_STATUS, serde_json::json!({ "connected": status.connected, "generation": status.generation }));
                            // Drain cached entries missed just before reconnect;
                            // client sequence IDs remove any overlap with live batches.
                            if connected {
                                let snapshot = cache.lock().unwrap_or_else(|e| e.into_inner()).snapshot();
                                if !snapshot.entries.is_empty() { emit(EV_LOGS, serde_json::json!(snapshot.entries)); }
                            }
                        }
                    }
                };
                read_loop(&url, flag, None, None, Some(&mut on_status), |msg| {
                    if let Some(Message::Text(txt)) = msg {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
                            if let Some(entry) = cache.lock().unwrap_or_else(|e| e.into_inner()).append(generation, &v) {
                                batch.push(entry);
                            }
                        }
                    }
                    // Flush even when the core sends just one line, then goes
                    // quiet. Previously the next message was required to flush.
                    if !batch.is_empty()
                        && (last_flush.elapsed() >= LOG_FLUSH_INTERVAL
                            || batch.len() >= LOG_FLUSH_COUNT)
                    {
                        let entries = std::mem::take(&mut batch);
                        if wanted.lock().unwrap_or_else(|e| e.into_inner()).contains_key("logs") {
                            emit(EV_LOGS, serde_json::json!(entries));
                        }
                        last_flush = Instant::now();
                    }
                });
                if !batch.is_empty() && wanted.lock().unwrap_or_else(|e| e.into_inner()).contains_key("logs") {
                    emit(EV_LOGS, serde_json::json!(batch));
                }
            });
        })
    }

    pub fn logs_snapshot(&self) -> crate::diagnostics::log_cache::Snapshot {
        self.logs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot()
    }

    pub fn clear_logs(&self) -> crate::diagnostics::log_cache::Snapshot {
        self.logs.lock().unwrap_or_else(|e| e.into_inner()).clear()
    }

    pub fn stop_logs(&self) {
        let mut source = self.log_source.lock().unwrap_or_else(|e| e.into_inner());
        *source = None;
        self.unsubscribe("logs-cache");
        // Invalidate callbacks still draining the old socket, retaining history.
        self.logs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .begin_stream();
    }

    /// 日志落盘专用订阅（#29）：独立常驻通道，不随日志页挂载/卸载——
    /// 只要内核在跑就持续把 info 级日志交给落盘端（level/type/payload）。
    /// sink 持有 DailyWriter，内部自缓冲。
    pub fn subscribe_logs_file(
        &self,
        port: u16,
        secret: &str,
        mut sink: impl FnMut(&str, &str) + Send + 'static,
    ) -> Result<(), String> {
        let url = ws_url(port, secret, "/logs?level=info");
        self.subscribe("logs-file", move |flag, _last_seen| {
            std::thread::spawn(move || {
                read_loop(&url, flag, None, None, None, |msg| {
                    if let Some(Message::Text(txt)) = msg {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
                            let level = v.get("type").and_then(|x| x.as_str()).unwrap_or("info");
                            let payload = v.get("payload").and_then(|x| x.as_str()).unwrap_or("");
                            if !payload.is_empty() {
                                sink(level, payload);
                            }
                        }
                    }
                });
            });
        })
    }
}

fn ws_url(port: u16, secret: &str, path: &str) -> String {
    // path 可能自带查询串（如 /logs?level=info）——token 必须用 & 续接，
    // 否则 token 被吞进上一个参数值，内核 401，日志通道无限重连。
    let sep = if path.contains('?') { "&" } else { "?" };
    format!("ws://127.0.0.1:{port}{path}{sep}token={secret}")
}

/// 可中断等待：每 [`WS_CANCEL_POLL`] 检查一次运行标志。返回 `false` 表示
/// 等待期间已停核/退订，调用方应立即退出而不是继续重连。
fn sleep_while_running(flag: &AtomicBool, total: Duration) -> bool {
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

fn resolve_ws_addr(url: &str) -> Result<SocketAddr, ()> {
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
fn connect_bounded_with(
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

fn connect_bounded(url: &str) -> Result<tungstenite::WebSocket<TcpStream>, ()> {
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
fn read_loop(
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

#[derive(Serialize)]
struct ConnRow {
    id: String,
    host: String,
    rule: String,
    chains: String,
    up: u64,
    down: u64,
    network: String,
    kind: String,
    process: String,
    process_path: String,
    elapsed_ms: Option<u64>,
}

#[derive(Serialize)]
struct ConnPayload {
    rows: Vec<ConnRow>,
    upload_total: Option<u64>,
    download_total: Option<u64>,
    memory: Option<u64>,
    /// 超过 CONN_MAX_ROWS 被截断时的原始总行数。
    #[serde(skip_serializing_if = "Option::is_none")]
    truncated: Option<usize>,
}

fn local_proxy_socket(id: &str, metadata: &serde_json::Value) -> Option<ConnectionSocket> {
    if id.is_empty() {
        return None;
    }
    let text = |key: &str| {
        metadata
            .get(key)
            .and_then(|value| value.as_str())
            .unwrap_or("")
    };
    // Limit OS lookups to a verified local proxy ingress. TUN and LAN client
    // metadata may describe a flow that has no corresponding local socket.
    let source = text("sourceIP").parse::<IpAddr>().ok()?.to_canonical();
    let inbound = text("inboundIP").parse::<IpAddr>().ok()?.to_canonical();
    if !source.is_loopback() || !inbound.is_loopback() {
        return None;
    }
    let port = |key: &str| {
        let value = metadata.get(key)?;
        let number = value
            .as_str()
            .and_then(|s| s.parse::<u16>().ok())
            .or_else(|| value.as_u64().and_then(|n| u16::try_from(n).ok()))?;
        (number != 0).then_some(number)
    };
    let local = socket_address(source, port("sourcePort")?);
    let peer = socket_address(inbound, port("inboundPort")?);
    let socket = match (text("network"), text("type")) {
        ("tcp", "HTTP" | "HTTPS" | "Socks4" | "Socks5")
            if cfg!(any(target_os = "macos", windows)) =>
        {
            SocketKey::Tcp { local, peer }
        }
        ("udp", "Socks5") if cfg!(windows) => SocketKey::Udp(local),
        _ => return None,
    };
    Some(ConnectionSocket {
        id: id.to_owned(),
        socket,
    })
}

/// Compact the core snapshot before sending it to the webview.
fn compact_connections(
    raw: &str,
    process_lookup: Option<&mut ProcessLookup>,
) -> Option<serde_json::Value> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    let now_ms = now_unix_ms();
    let mut rows = Vec::new();
    let mut requests = HashSet::new();
    let mut positions = Vec::new();
    let conns = v.get("connections").and_then(|c| c.as_array());
    let total_rows = conns.map_or(0, Vec::len);
    if let Some(conns) = conns {
        for c in conns.iter().take(CONN_MAX_ROWS) {
            let md = &c["metadata"];
            let str_at = |k: &str| md.get(k).and_then(|x| x.as_str()).unwrap_or("");
            let host = {
                let h = str_at("host");
                let port = str_at("destinationPort");
                let target = if h.is_empty() {
                    str_at("destinationIP")
                } else {
                    h
                };
                if port.is_empty() {
                    target.to_owned()
                } else if target.contains(':') && !target.starts_with('[') {
                    format!("[{target}]:{port}")
                } else {
                    format!("{target}:{port}")
                }
            };
            let id = c["id"].as_str().unwrap_or("");
            let process_path = str_at("processPath");
            let process = if str_at("process").is_empty() {
                process_path.rsplit(['/', '\\']).next().unwrap_or("")
            } else {
                str_at("process")
            };
            if process_lookup.is_some() && process.is_empty() && process_path.is_empty() {
                if let Some(request) = local_proxy_socket(id, md) {
                    requests.insert(request);
                    positions.push(rows.len());
                }
            }
            rows.push(ConnRow {
                id: id.to_owned(),
                host,
                rule: format!(
                    "{}{}",
                    c.get("rule").and_then(|x| x.as_str()).unwrap_or(""),
                    c.get("rulePayload")
                        .and_then(|x| x.as_str())
                        .map(|p| format!(" {p}"))
                        .unwrap_or_default()
                ),
                chains: c
                    .get("chains")
                    .and_then(|x| x.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|s| s.as_str())
                            .collect::<Vec<_>>()
                            .join(" → ")
                    })
                    .unwrap_or_default(),
                up: c.get("upload").and_then(|x| x.as_u64()).unwrap_or(0),
                down: c.get("download").and_then(|x| x.as_u64()).unwrap_or(0),
                network: str_at("network").to_string(),
                kind: str_at("type").to_string(),
                process: process.to_owned(),
                process_path: process_path.to_owned(),
                elapsed_ms: c
                    .get("start")
                    .and_then(|x| x.as_str())
                    .and_then(parse_rfc3339_ms)
                    .and_then(|start| now_ms.checked_sub(start)),
            });
        }
    }
    if let (Some(lookup), Some(conns)) = (process_lookup, conns) {
        let resolved = lookup.update(requests);
        for index in positions {
            let row = &mut rows[index];
            let Some(request) = local_proxy_socket(&row.id, &conns[index]["metadata"]) else {
                continue;
            };
            if let Some(process) = resolved.get(&request) {
                row.process.clone_from(&process.name);
                row.process_path.clone_from(&process.path);
            }
        }
    }
    let payload = ConnPayload {
        upload_total: v.get("uploadTotal").and_then(|x| x.as_u64()),
        download_total: v.get("downloadTotal").and_then(|x| x.as_u64()),
        memory: v.get("memory").and_then(|x| x.as_u64()),
        truncated: if total_rows > CONN_MAX_ROWS {
            Some(total_rows)
        } else {
            None
        },
        rows,
    };
    serde_json::to_value(&payload).ok()
}

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Parse RFC3339 without dropping the timezone after fractional seconds.
fn parse_rfc3339_ms(s: &str) -> Option<u64> {
    if !s.is_ascii() || s.len() < 20 {
        return None;
    }
    if &s[4..5] != "-"
        || &s[7..8] != "-"
        || !matches!(&s[10..11], "T" | "t")
        || &s[13..14] != ":"
        || &s[16..17] != ":"
    {
        return None;
    }
    let number = |a: usize, b: usize| -> Option<i64> {
        let part = s.get(a..b)?;
        if !part.bytes().all(|v| v.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let year = number(0, 4)?;
    let mo = number(5, 7)?;
    let day = number(8, 10)?;
    let hour = number(11, 13)?;
    let minute = number(14, 16)?;
    let second = number(17, 19)?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match mo {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => return None,
    };
    if !(1..=days_in_month).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let mut suffix = &s[19..];
    let mut millis = 0i64;
    if let Some(fraction) = suffix.strip_prefix('.') {
        let digits = fraction.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        let first = &fraction[..digits.min(3)];
        millis = first.parse::<i64>().ok()? * 10i64.pow(3 - first.len() as u32);
        suffix = &fraction[digits..];
    }
    let offset = if suffix == "Z" || suffix == "z" {
        0
    } else {
        if suffix.len() != 6 || !matches!(&suffix[..1], "+" | "-") || &suffix[3..4] != ":" {
            return None;
        }
        if !suffix[1..3]
            .bytes()
            .chain(suffix[4..6].bytes())
            .all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let h = suffix[1..3].parse::<i64>().ok()?;
        let m = suffix[4..6].parse::<i64>().ok()?;
        if h > 23 || m > 59 {
            return None;
        }
        (h * 60 + m) * if suffix.starts_with('-') { -1 } else { 1 }
    };
    let y = year - if mo <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = mo + if mo > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    let timestamp =
        (days * 86400 + hour * 3600 + minute * 60 + second - offset * 60) * 1000 + millis;
    u64::try_from(timestamp).ok()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn sleep_while_running_returns_immediately_after_stop() {
        let flag = AtomicBool::new(false);
        let start = Instant::now();
        assert!(!sleep_while_running(&flag, Duration::from_secs(5)));
        assert!(
            start.elapsed() < Duration::from_millis(200),
            "停核标记为 false 时必须立即返回，实际 {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn sleep_while_running_completes_and_is_interruptible() {
        let flag = AtomicBool::new(true);
        let start = Instant::now();
        assert!(sleep_while_running(&flag, Duration::from_millis(120)));
        assert!(start.elapsed() >= Duration::from_millis(100));

        let flag = Arc::new(AtomicBool::new(true));
        let stopper = flag.clone();
        let stopper_thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            stopper.store(false, Ordering::SeqCst);
        });
        let start = Instant::now();
        assert!(!sleep_while_running(&flag, Duration::from_secs(10)));
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "退订后重连等待必须可中断，实际 {:?}",
            start.elapsed()
        );
        stopper_thread.join().unwrap();
    }

    #[test]
    fn handshake_timeout_bounds_a_silent_ws_server() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            // Accept but never answer the HTTP upgrade.
            let (_stream, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_millis(400));
        });
        let url = format!("ws://{addr}/traffic");
        let start = Instant::now();
        assert!(
            connect_bounded_with(&url, Duration::from_millis(200), Duration::from_millis(120))
                .is_err()
        );
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "握手必须有界，实际 {:?}",
            start.elapsed()
        );
        server.join().unwrap();
    }

    #[test]
    fn resolve_ws_addr_handles_ipv4_and_ipv6_literals() {
        assert_eq!(
            resolve_ws_addr("ws://127.0.0.1:9090/traffic").unwrap(),
            SocketAddr::from(([127, 0, 0, 1], 9090))
        );
        assert_eq!(
            resolve_ws_addr("ws://[::1]:9091/logs?token=abc").unwrap(),
            SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], 9091))
        );
        assert!(resolve_ws_addr("not-a-url").is_err());
    }

    #[test]
    fn connection_times_keep_fractional_timezone_and_reject_invalid_dates() {
        let utc = parse_rfc3339_ms("2026-11-03T04:00:00.123Z").unwrap();
        assert_eq!(
            parse_rfc3339_ms("2026-11-03T12:00:00.123456+08:00"),
            Some(utc)
        );
        assert_eq!(parse_rfc3339_ms("2026-11-02T23:00:00.123-05:00"), Some(utc));
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_ms("2024-02-29T00:00:00Z"),
            Some(1709164800000)
        );
        for bad in [
            "",
            "broken",
            "2025-02-29T00:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-11-03T25:00:00Z",
            "2026-11-03T00:00:00",
            "2026-11-03T00:00:00.Z",
        ] {
            assert_eq!(parse_rfc3339_ms(bad), None, "{bad}");
        }
    }

    #[test]
    fn missing_connection_metrics_stay_null_and_zero_stays_zero() {
        let data = compact_connections(
            r#"{"connections":[{"id":"missing"},{"id":"future","start":"9999-01-01T00:00:00Z"}],"memory":0}"#,
            None,
        )
        .unwrap();
        assert_eq!(data["memory"], 0);
        assert!(data["upload_total"].is_null());
        assert!(data["rows"][0]["elapsed_ms"].is_null());
        assert!(data["rows"][1]["elapsed_ms"].is_null());
        assert!(compact_connections(r#"{"connections":[]}"#, None).unwrap()["memory"].is_null());
    }

    #[test]
    fn stats_reader_delivers_short_lived_connections_between_five_second_boundaries() {
        use std::net::TcpListener;
        use std::sync::mpsc;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (finish, wait_finish) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut ws = tungstenite::accept(stream).unwrap();
            for frame in [
                r#"{"connections":[]}"#,
                r#"{"connections":[{"id":"short","upload":1,"download":2}]}"#,
                r#"{"connections":[]}"#,
            ] {
                ws.send(Message::Text(frame.into())).unwrap();
            }
            let _ = wait_finish.recv_timeout(Duration::from_secs(5));
        });
        let hub = WsHub::default();
        let (send, frames) = mpsc::channel();
        hub.subscribe_stats_connections(port, "", move |frame| {
            let _ = send.send(frame.to_string());
        })
        .unwrap();
        let received: Vec<_> = (0..3)
            .filter_map(|_| frames.recv_timeout(Duration::from_secs(2)).ok())
            .collect();
        hub.unsubscribe_stats();
        let _ = finish.send(());
        server.join().unwrap();
        assert_eq!(
            received.len(),
            3,
            "dropping intermediate frames loses short connections"
        );
        assert!(received[1].contains("short"));
    }

    #[test]
    fn single_log_is_flushed_while_stream_is_quiet_and_unsubscribes() {
        use std::net::TcpListener;
        use std::sync::mpsc;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            socket
                .send(Message::Text(
                    r#"{"type":"info","payload":"single log"}"#.into(),
                ))
                .unwrap();
            // No second frame: delivery must be driven by the idle timeout.
            let _ = socket.read();
        });
        let hub = WsHub::default();
        let (send, receive) = mpsc::channel();
        hub.begin_log_view("test-page".into());
        hub.subscribe_logs(port, "test-secret", move |event, payload| {
            let _ = send.send((event, payload));
        })
        .unwrap();
        let connected = receive.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(connected.0, EV_LOG_STATUS);
        assert_eq!(connected.1["connected"], true);
        let log = receive.recv_timeout(Duration::from_secs(2));
        hub.end_log_view("test-page");
        assert!(!hub.logs_snapshot().entries.is_empty());
        hub.stop_logs();
        server.join().unwrap();
        let (event, payload) = log.expect("a single log must not wait for the next message");
        assert_eq!(event, EV_LOGS);
        assert_eq!(payload[0]["payload"], "single log");
    }

    #[test]
    fn background_logs_survive_page_navigation_without_reconnecting() {
        use std::net::TcpListener;
        use std::sync::mpsc;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (send_log, log_commands) = mpsc::channel::<&str>();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            while let Ok(payload) = log_commands.recv_timeout(Duration::from_secs(5)) {
                socket
                    .send(Message::Text(
                        serde_json::json!({"type":"info","payload":payload})
                            .to_string()
                            .into(),
                    ))
                    .unwrap();
            }
        });
        let hub = WsHub::default();
        let (events, receive) = mpsc::channel();
        hub.subscribe_logs(port, "test-secret", move |event, data| {
            let _ = events.send((event, data));
        })
        .unwrap();
        send_log.send("off-page").unwrap();
        let wait_for_logs = |count| {
            let deadline = Instant::now() + Duration::from_secs(3);
            while hub.logs_snapshot().entries.len() < count {
                assert!(Instant::now() < deadline, "cache did not receive log");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        wait_for_logs(1);
        assert_eq!(hub.logs_snapshot().entries[0].payload, "off-page");
        assert!(
            receive.try_recv().is_err(),
            "background collection must not emit to absent page"
        );
        let reader = hub
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get("logs-cache")
            .unwrap()
            .0
            .clone();
        hub.begin_log_view("old".into());
        hub.begin_log_view("new".into());
        hub.end_log_view("old"); // A late cleanup must not unsubscribe the new view.
        assert!(hub.any_page_channel_wanted());
        hub.subscribe_logs(port, "test-secret", |_, _| {
            panic!("must retain original reader")
        })
        .unwrap();
        assert!(Arc::ptr_eq(
            &reader,
            &hub.active
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get("logs-cache")
                .unwrap()
                .0
        ));
        send_log.send("on-page").unwrap();
        wait_for_logs(2);
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let (event, entries) = receive
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            if event == EV_LOGS
                && entries
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| entry["payload"] == "on-page")
            {
                break;
            }
        }
        hub.end_log_view("new");
        send_log.send("after-leaving").unwrap();
        wait_for_logs(3);
        assert_eq!(hub.logs_snapshot().entries[2].payload, "after-leaving");
        hub.stop_logs();
        assert!(!hub.logs_snapshot().connected);
        assert_eq!(hub.logs_snapshot().entries.len(), 3);
        drop(send_log);
        server.join().unwrap();
    }

    #[test]
    fn ws_url_includes_token() {
        assert_eq!(
            ws_url(19090, "abc", "/traffic"),
            "ws://127.0.0.1:19090/traffic?token=abc"
        );
        // 自带查询串的 path 用 & 续接 token（日志通道 401 死循环回归测试）
        assert_eq!(
            ws_url(19090, "abc", "/logs?level=info"),
            "ws://127.0.0.1:19090/logs?level=info&token=abc"
        );
    }

    #[test]
    fn compact_connections_trims_and_maps() {
        let raw = r#"{
          "downloadTotal": 100, "uploadTotal": 7, "memory": 2048,
          "connections": [{
            "id": "c1", "upload": 1, "download": 2,
            "start": "2026-10-04T12:00:00.123456+08:00",
            "chains": ["香港自动", "HK-01"], "rule": "DomainSuffix", "rulePayload": "example.com",
            "metadata": { "network": "tcp", "type": "HTTPS", "host": "example.com",
                          "destinationPort": "443", "processPath": "/Applications/Curl.app/x/curl" }
          }]
        }"#;
        let v: serde_json::Value = compact_connections(raw, None).unwrap();
        let row = &v["rows"][0];
        assert_eq!(row["host"], "example.com:443");
        assert_eq!(row["rule"], "DomainSuffix example.com");
        assert_eq!(row["chains"], "香港自动 → HK-01");
        assert_eq!(row["process"], "curl");
        assert_eq!(row["up"], 1);
        assert_eq!(v["upload_total"], 7);
        assert_eq!(v["memory"], 2048);
    }

    #[test]
    fn compact_connections_preserves_kernel_process_name_without_path() {
        let raw = r#"{"connections":[{"id":"a","metadata":{"process":"Firefox"}}]}"#;
        let v = compact_connections(raw, None).unwrap();
        assert_eq!(v["rows"][0]["process"], "Firefox");
        assert_eq!(v["rows"][0]["process_path"], "");
    }

    #[test]
    fn compact_connections_brackets_ipv6_and_omits_empty_port() {
        let raw = r#"{"connections":[
          {"id":"v6","metadata":{"host":"","destinationIP":"2001:db8::1","destinationPort":"443"}},
          {"id":"v6z","metadata":{"host":"","destinationIP":"2001:db8::","destinationPort":"443"}},
          {"id":"v6np","metadata":{"host":"","destinationIP":"2001:db8::1","destinationPort":""}},
          {"id":"v4","metadata":{"host":"","destinationIP":"192.0.2.1","destinationPort":"443"}}
        ]}"#;
        let v = compact_connections(raw, None).unwrap();
        assert_eq!(v["rows"][0]["host"], "[2001:db8::1]:443");
        assert_eq!(v["rows"][1]["host"], "[2001:db8::]:443");
        assert_eq!(v["rows"][2]["host"], "2001:db8::1");
        assert_eq!(v["rows"][3]["host"], "192.0.2.1:443");
    }

    #[test]
    #[cfg(any(target_os = "macos", windows))]
    fn process_lookup_requires_a_local_proxy_socket() {
        let mut metadata = serde_json::json!({
            "network": "tcp", "type": "HTTPS",
            "sourceIP": "::ffff:127.0.0.1", "sourcePort": "59478",
            "inboundIP": "127.0.0.1", "inboundPort": "7898"
        });
        let socket = local_proxy_socket("connection", &metadata).unwrap();
        assert_eq!(
            socket.socket,
            SocketKey::Tcp {
                local: "127.0.0.1:59478".parse().unwrap(),
                peer: "127.0.0.1:7898".parse().unwrap(),
            }
        );
        metadata["sourceIP"] = "192.168.0.2".into();
        assert!(local_proxy_socket("lan", &metadata).is_none());
        metadata["sourceIP"] = "127.0.0.1".into();
        metadata["type"] = "Tun".into();
        assert!(local_proxy_socket("tun", &metadata).is_none());
        metadata["type"] = "HTTPS".into();
        metadata["sourcePort"] = "0".into();
        assert!(local_proxy_socket("zero-port", &metadata).is_none());
    }

    #[test]
    fn compact_connections_handles_empty() {
        let v: serde_json::Value = compact_connections(
            r#"{"downloadTotal":0,"uploadTotal":0,"connections":null}"#,
            None,
        )
        .unwrap();
        assert_eq!(v["rows"].as_array().unwrap().len(), 0);
    }

    /// 页面通道心跳与冻结判定：订阅即有心跳；阈值内不算冻结、归零即冻结；
    /// logs 不参与判定（事件驱动，静默属正常）；退订（wanted 移除）后
    /// 不再参与判定。#111
    #[test]
    fn page_channel_heartbeat_and_staleness() {
        let hub = WsHub::default();
        // 心跳缺位（未订阅）不判冻结
        assert!(!hub.any_page_channel_stale(Duration::from_secs(15)));
        // 生产入口（lib.rs 订阅命令）先登记意图，再走桥订阅；连不上的
        // 死端口也要注册心跳（active 表项同步插入）
        hub.want_channel("traffic", "home");
        hub.subscribe_traffic(1, "s", |_, _| {}).unwrap();
        assert!(hub.last_message_ago("traffic").is_some());
        assert!(!hub.any_page_channel_stale(Duration::from_secs(15)));
        assert!(hub.any_page_channel_stale(Duration::from_secs(0)));
        // logs 不参与 1Hz 冻结判定：仅 traffic 冻结仍判冻结
        hub.subscribe_logs(1, "s", |_, _| {}).unwrap();
        assert!(hub.any_page_channel_stale(Duration::from_secs(0)));
        // traffic 退订（wanted 移除）后只剩不参与判定的 logs：不判冻结
        hub.release("traffic", "home");
        assert!(!hub.any_page_channel_stale(Duration::from_secs(0)));
    }

    /// #555 核心场景：多页面共享 connections 通道时，先到订阅方的退订
    /// 不得杀死后到订阅方的数据流；最后一个订阅方离开才真正停流。
    #[test]
    fn shared_channel_release_only_stops_when_last_subscriber_leaves() {
        let hub = WsHub::default();
        // 连接页（要进程解析）先订阅，概览页（不要）后订阅
        hub.want_connections("conn-page", true);
        hub.want_connections("home", false);
        assert!(hub.any_page_channel_wanted());
        // 进程解析意图是粘性登记：概览页 include=false 不清除连接页的意图
        assert!(hub
            .wanted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key("connection-processes"));
        // 概览页卸载的延迟退订：连接页仍在——意图保留
        hub.release("connections", "home");
        assert!(hub.any_page_channel_wanted());
        assert!(hub
            .wanted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key("connection-processes"));
        // 最后一个订阅方离开：意图整体清除（含进程解析），线程停掉
        hub.want_channel("traffic", "home"); // traffic 由概览页持有，不应被波及
        let conn_flag = {
            hub.subscribe_connections(1, "s", |_, _| {}).unwrap();
            hub.active
                .lock()
                .unwrap()
                .get("connections")
                .unwrap()
                .0
                .clone()
        };
        hub.release("connections", "conn-page");
        let wanted = hub.wanted.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!wanted.contains_key("connections"));
        assert!(!wanted.contains_key("connection-processes"));
        assert!(wanted.contains_key("traffic"));
        drop(wanted);
        assert!(
            !conn_flag.load(Ordering::SeqCst),
            "last release must stop the reader"
        );
        // 未登记过的订阅方退订是安全的 no-op（不误伤别人）
        hub.release("connections", "ghost");
        assert!(hub.any_page_channel_wanted());
        // traffic 意图仍在：概览页自己退订后整体清空
        hub.release("traffic", "home");
        assert!(!hub.any_page_channel_wanted());
    }

    /// 幂等登记：30s 自愈补订与 StrictMode 重挂重复登记不膨胀，
    /// 一次退订即可完全移除。
    #[test]
    fn repeated_wants_stay_idempotent() {
        let hub = WsHub::default();
        for _ in 0..3 {
            hub.want_channel("traffic", "home");
            hub.want_connections("home", false);
        }
        let wanted = hub.wanted.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(wanted.get("traffic").map(|s| s.len()), Some(1));
        assert_eq!(wanted.get("connections").map(|s| s.len()), Some(1));
        drop(wanted);
        hub.release("traffic", "home");
        hub.release("connections", "home");
        assert!(!hub.any_page_channel_wanted());
    }

    #[test]
    fn late_resubscribe_does_not_resurrect_released_page_channels() {
        let hub = WsHub::default();
        hub.want_channel("traffic", "home");
        hub.want_connections("home", false);
        // Controller lookup/watchdog obtained its arguments before unmount.
        hub.release("traffic", "home");
        hub.release("connections", "home");
        // A log page may still be present, so the watchdog's coarse check can
        // be true. Each page channel must check its own intent when installing.
        hub.begin_log_view("logs-page".into());
        hub.subscribe_traffic(1, "s", |_, _| {}).unwrap();
        hub.subscribe_connections(1, "s", |_, _| {}).unwrap();
        assert!(hub.active.lock().unwrap().is_empty());
        hub.end_log_view("logs-page");
    }

    #[test]
    fn page_reader_remains_live_through_concurrent_owner_handoff() {
        let hub = Arc::new(WsHub::default());
        // No sockets or scheduling-dependent sleeps: the reader flag is the
        // lifetime contract shared with the actual WebSocket loop.
        for _ in 0..256 {
            hub.want_channel("traffic", "old");
            hub.subscribe_page("traffic", |_, _| {}).unwrap();
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let worker = hub.clone();
            let ready = barrier.clone();
            let release = std::thread::spawn(move || {
                ready.wait();
                worker.release("traffic", "old");
            });
            barrier.wait();
            hub.want_channel("traffic", "new");
            hub.subscribe_page("traffic", |_, _| {}).unwrap();
            release.join().unwrap();
            let flag = hub.active.lock().unwrap().get("traffic").unwrap().0.clone();
            assert!(flag.load(Ordering::SeqCst), "old owner stopped new reader");
            hub.release("traffic", "new");
            assert!(!flag.load(Ordering::SeqCst));
        }
    }

    /// 已知锚点：2024-01-01T00:00:00Z = 1704067200。
    #[test]
    fn rfc3339_known_epoch() {
        assert_eq!(
            parse_rfc3339_ms("2024-01-01T00:00:00.000000+00:00"),
            Some(1_704_067_200_000)
        );
        assert_eq!(
            parse_rfc3339_ms("2024-01-01T08:00:00+08:00"),
            Some(1_704_067_200_000)
        );
    }

    #[test]
    fn rfc3339_one_second_apart_differs_by_1000ms() {
        let a = parse_rfc3339_ms("2026-10-04T04:00:00.000000+00:00").unwrap();
        let b = parse_rfc3339_ms("2026-10-04T04:00:01.000000+00:00").unwrap();
        assert_eq!(b - a, 1000);
    }

    /// 真实内核 WS 冒烟：traffic 桥 5 秒内应收到数据。
    #[test]
    fn real_core_traffic_ws_roundtrip() {
        let _serial = crate::engine::manager::tests::REAL_CORE_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Ok(bin) = std::env::var("CROSSBOW_CORE_BIN") else {
            eprintln!("skip: CROSSBOW_CORE_BIN not set");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mgr = crate::engine::manager::CoreManager::new(
            std::path::PathBuf::from(bin),
            dir.path().to_path_buf(),
        );
        // 关掉 geo 下载：全新临时目录会先拉 8MB geoip.metadb，慢网下拖垮就绪窗口
        mgr.set_options(crate::engine::manager::CoreOptions {
            ensure_geo_files: false,
            ..crate::engine::manager::CoreOptions::default()
        });
        mgr.start(
            "proxies: []\nrules:\n  - MATCH,DIRECT\n",
            &crossbow_core::RuntimeConfig {
                mixed_port: crate::engine::manager::tests::tests_free_port(),
                ..crossbow_core::RuntimeConfig::default()
            },
        )
        .unwrap();
        let mut running = false;
        for _ in 0..100 {
            if mgr.status() == crate::engine::manager::CoreStatus::Running {
                running = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(running);

        let (port, secret) = mgr.controller().unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<serde_json::Value>();
        let hub = WsHub::default();
        hub.want_channel("traffic", "roundtrip");
        hub.subscribe_traffic(port, &secret, move |_, payload| {
            let _ = tx.send(payload);
        })
        .unwrap();

        let got = rx.recv_timeout(Duration::from_secs(8));
        assert!(got.is_ok(), "no traffic event within 8s");
        let v = got.unwrap();
        assert!(v.get("up").is_some() && v.get("down").is_some());

        hub.unsubscribe_all();
        mgr.stop();
    }
}
