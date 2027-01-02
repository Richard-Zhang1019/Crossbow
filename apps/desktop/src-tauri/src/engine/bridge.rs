//! 内核 WS 数据桥：traffic / connections / logs 三路订阅。
//!
//! 设计要点（DESIGN §5.2）：连接按页面订退；最近日志由独立常驻读线程缓存，
//! Rust 侧持有唯一 WS 读线程并做节流聚合后 emit 事件——避免大快照刷爆
//! webview。读线程阻塞式 read（内核每秒必推数据），退订后最迟约 1 秒退出；
//! 连接断开（内核重启中）自动重连。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::engine::api::ControllerHandle;
use crate::platform::process_resolve::ProcessLookup;
use tungstenite::Message;

#[path = "bridge_connections.rs"]
mod connections;
#[cfg(test)]
#[path = "bridge_tests.rs"]
mod tests;
#[path = "bridge_ws.rs"]
mod ws;

use connections::{parse_connections, FullConnectionsSnapshot};
pub use connections::{ConnPayload, ConnQuery};
use ws::{read_loop, ws_target, StopSignal, WS_STALE_RECONNECT};

pub const EV_TRAFFIC: &str = "traffic://data";
pub const EV_CONNECTIONS: &str = "connections://data";
pub const EV_LOGS: &str = "logs://data";
pub const EV_LOG_STATUS: &str = "logs://status";

type PendingReader = (
    Arc<StopSignal>,
    Arc<Mutex<Instant>>,
    Box<dyn FnOnce(Arc<StopSignal>, Arc<Mutex<Instant>>) + Send + 'static>,
);

struct ChannelEntry {
    stop: Arc<StopSignal>,
    last_seen: Arc<Mutex<Instant>>,
    running: bool,
    pending: Option<PendingReader>,
}

/// 每通道单工作线程状态表：重订时合并待启动任务，不叠加新线程。
type ChannelSubscriptions = Arc<Mutex<HashMap<&'static str, ChannelEntry>>>;

struct ChannelWorkerGuard {
    active: ChannelSubscriptions,
    name: &'static str,
    armed: bool,
}

impl Drop for ChannelWorkerGuard {
    fn drop(&mut self) {
        if self.armed {
            let mut map = self.active.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = map.get_mut(self.name) {
                entry.running = false;
            }
        }
    }
}

/// connections 快照推送间隔下限（mihomo 原生 1Hz）。
const CONN_MIN_INTERVAL: Duration = Duration::from_millis(1000);
/// 日志批量 flush：间隔或条数任一达到即发。
const LOG_FLUSH_INTERVAL: Duration = Duration::from_millis(300);
const LOG_FLUSH_COUNT: usize = 20;

#[derive(Default)]
struct ConnectionsState {
    query: ConnQuery,
    latest: Option<FullConnectionsSnapshot>,
    frozen: Option<FullConnectionsSnapshot>,
    paused: bool,
}

#[derive(Default)]
pub struct WsHub {
    /// channel 名 → 单工作线程槽 + 当前取消信号 + 最近消息时刻。
    /// 重订同通道时立即取消旧读线程并将新任务写入 pending 槽，严格保证每通道最多 1 线程。
    active: ChannelSubscriptions,
    /// 页面订阅意图：channel 名 → 订阅方集合。订阅方是页面实例标识
    /// （前端挂载时生成、卸载时移除）。多页面可共享同一通道（概览与
    /// 连接页都订 connections）——只有最后一个订阅方离开才移除意图并
    /// 停读线程；重复登记幂等（30s 自愈补订、StrictMode 重挂不膨胀）。
    /// 内核重启后据此重订——覆盖「页面在内核 Starting 期间挂载、订阅
    /// 命令失败」的窗口，保证 Running 后自动补上。#555
    wanted: Arc<Mutex<HashMap<&'static str, HashSet<String>>>>,
    /// Keep the lookup rate and in-flight scan across connection view subscriptions.
    connection_process_lookup: Arc<Mutex<ProcessLookup>>,
    /// Latest full parsed connections snapshot plus active query/pause freeze state.
    connections_state: Arc<Mutex<ConnectionsState>>,
    logs: Arc<Mutex<crate::diagnostics::log_cache::LogCache>>,
    log_source: Mutex<Option<ControllerHandle>>,
    log_view: Mutex<Option<String>>,
    /// 当前会话代次；内核启停/重启推进代次后，所有旧读线程在 <=50ms 内退场。
    generation: Arc<AtomicU64>,
}

impl WsHub {
    fn wake_all_readers(&self) {
        let stops: Vec<Arc<StopSignal>> = self
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|entry| entry.stop.clone())
            .collect();
        for stop in stops {
            stop.notify_wake();
        }
    }

    pub fn set_generation(&self, generation: u64) {
        let prev = self.generation.fetch_max(generation, Ordering::Release);
        if generation > prev {
            self.wake_all_readers();
        }
    }

    /// 推进会话代次并校验传入句柄未过期；仅严格落后于当前代次时拒绝。
    /// 若句柄代次更新（例如 `start()` 刚完成、`sync_tray_traffic` 尚未同步），
    /// 原子推进 `WsHub` 代次，使旧读线程自动退场。
    fn accept_generation(&self, generation: u64) -> bool {
        let mut current = self.generation.load(Ordering::Acquire);
        loop {
            if generation < current {
                return false;
            }
            if generation == current {
                return true;
            }
            match self.generation.compare_exchange_weak(
                current,
                generation,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    self.wake_all_readers();
                    return true;
                }
                Err(actual) => current = actual,
            }
        }
    }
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

    fn subscribe<F>(&self, name: &'static str, run_reader: F) -> Result<(), String>
    where
        F: FnOnce(Arc<StopSignal>, Arc<Mutex<Instant>>) + Send + 'static,
    {
        let mut map = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let stop = Arc::new(StopSignal::new());
        let last_seen = Arc::new(Mutex::new(Instant::now()));
        let task: PendingReader = (stop.clone(), last_seen.clone(), Box::new(run_reader));
        let should_spawn = if let Some(entry) = map.get_mut(name) {
            entry.stop.cancel();
            entry.stop = stop;
            entry.last_seen = last_seen;
            entry.pending = Some(task);
            if entry.running {
                false
            } else {
                entry.running = true;
                true
            }
        } else {
            map.insert(
                name,
                ChannelEntry {
                    stop,
                    last_seen,
                    running: true,
                    pending: Some(task),
                },
            );
            true
        };
        drop(map);
        if !should_spawn {
            return Ok(());
        }
        let active = self.active.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("ws-{name}"))
            .spawn(move || {
                let mut guard = ChannelWorkerGuard {
                    active: active.clone(),
                    name,
                    armed: true,
                };
                loop {
                    let next = {
                        let mut map = active.lock().unwrap_or_else(|e| e.into_inner());
                        let Some(entry) = map.get_mut(name) else {
                            guard.armed = false;
                            return;
                        };
                        match entry.pending.take() {
                            Some(task) => Some(task),
                            None => {
                                entry.running = false;
                                guard.armed = false;
                                None
                            }
                        }
                    };
                    let Some((task_stop, task_last_seen, task_fn)) = next else {
                        break;
                    };
                    if !task_stop.is_active() {
                        continue;
                    }
                    task_fn(task_stop, task_last_seen);
                }
            });
        if spawned.is_err() {
            let mut map = self.active.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = map.get_mut(name) {
                entry.running = false;
                entry.pending = None;
            }
            return Err(format!("failed to spawn ws worker for {name}"));
        }
        Ok(())
    }

    /// Serialize page reader installation with the final release. A watchdog
    /// or controller lookup may finish after the page has already left; it must
    /// neither resurrect an unwanted channel nor race a release stopping it.
    fn subscribe_page<F>(&self, name: &'static str, run_reader: F) -> Result<(), String>
    where
        F: FnOnce(Arc<StopSignal>, Arc<Mutex<Instant>>) + Send + 'static,
    {
        let wanted = self.wanted.lock().unwrap_or_else(|e| e.into_inner());
        if !wanted.contains_key(name) {
            return Ok(());
        }
        // Lock order is always wanted -> active, including release/staleness.
        let result = self.subscribe(name, run_reader);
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
            .map(|entry| {
                entry
                    .last_seen
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .elapsed()
            })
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
            if name == "connections" {
                let clear_view = if let Some(proc_subs) = wanted.get_mut("connection-processes") {
                    proc_subs.remove(subscriber);
                    if proc_subs.is_empty() {
                        wanted.remove("connection-processes");
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if clear_view {
                    let mut state = self
                        .connections_state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    state.query = ConnQuery::default();
                    state.frozen = None;
                    state.paused = false;
                }
            }
            return;
        }
        wanted.remove(name);
        if name == "connections" {
            wanted.remove("connection-processes");
            let mut state = self
                .connections_state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            state.query = ConnQuery::default();
            state.latest = None;
            state.frozen = None;
            state.paused = false;
        }
        // Keep wanted locked until the old reader is stopped. Otherwise a new
        // subscriber can install its reader here and have this release kill it.
        self.stop_reader(name);
    }

    pub fn query_connections(&self, query: ConnQuery, paused: bool) -> Option<ConnPayload> {
        let mut state = self
            .connections_state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if paused {
            state.paused = true;
            if state.frozen.is_none() {
                state.frozen = state.latest.clone();
            }
        } else if state.paused {
            state.frozen = None;
            state.paused = false;
        }
        state.query = query.clone();
        let source = if paused {
            state.frozen.as_ref()
        } else {
            state.latest.as_ref()
        };
        source.map(|snapshot| snapshot.project(&query))
    }

    pub fn prune_connection(&self, id: &str) {
        let mut state = self
            .connections_state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(latest) = state.latest.as_mut() {
            latest.prune(id);
        }
        if let Some(frozen) = state.frozen.as_mut() {
            frozen.prune(id);
        }
    }

    /// 停掉指定通道的读线程（若有）。
    fn stop_reader(&self, name: &str) {
        if let Some(entry) = self
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(name)
        {
            entry.pending = None;
            entry.stop.cancel();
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
        for entry in self
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values_mut()
        {
            entry.pending = None;
            entry.stop.cancel();
        }
        let mut state = self
            .connections_state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.query = ConnQuery::default();
        state.latest = None;
        state.frozen = None;
        state.paused = false;
    }

    /// 托盘实时速率专用订阅：独立 channel（与前端 traffic 互不干扰），
    /// 每次 tick 回调 (up, down) 字节/秒。菜单栏常驻，不受页面挂载影响。
    /// 带心跳追踪，供看门狗发现「订阅在但不再更新」的冻结并强制重订。
    pub fn subscribe_traffic_tray(
        &self,
        handle: &ControllerHandle,
        on_tick: impl Fn(u64, u64) + Send + 'static,
    ) -> Result<(), String> {
        if !self.accept_generation(handle.generation) {
            return Ok(());
        }
        let endpoint = handle.endpoint.clone();
        let expected_pid = handle.expected_pid;
        let url = ws_target(&handle.endpoint, &handle.secret, "/traffic");
        let expected_gen = handle.generation;
        let current_gen = self.generation.clone();
        self.subscribe("traffic-tray", move |stop, last_seen| {
            read_loop(
                &endpoint,
                expected_pid,
                &url,
                stop,
                expected_gen,
                current_gen,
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
        })
    }

    pub fn unsubscribe_tray_traffic(&self) {
        self.unsubscribe("traffic-tray");
    }

    /// #567：常驻低频 /connections 采样（统计聚合用，独立于页面订阅）。
    /// 每个可见快照均参与聚合；跳过中间帧会遗漏短连接，不能按累计值推断无损。
    pub fn subscribe_stats_connections(
        &self,
        handle: &ControllerHandle,
        on_frame: impl Fn(&str) + Send + 'static,
    ) -> Result<(), String> {
        if !self.accept_generation(handle.generation) {
            return Ok(());
        }
        let endpoint = handle.endpoint.clone();
        let expected_pid = handle.expected_pid;
        let url = ws_target(&handle.endpoint, &handle.secret, "/connections");
        let expected_gen = handle.generation;
        let current_gen = self.generation.clone();
        self.subscribe("stats-connections", move |stop, last_seen| {
            read_loop(
                &endpoint,
                expected_pid,
                &url,
                stop,
                expected_gen,
                current_gen,
                Some(WS_STALE_RECONNECT),
                Some(last_seen),
                None,
                |msg| {
                    if let Some(Message::Text(txt)) = msg {
                        on_frame(&txt);
                    }
                },
            );
        })
    }

    pub fn unsubscribe_stats(&self) {
        self.unsubscribe("stats-connections");
    }

    pub fn subscribe_traffic(
        &self,
        handle: &ControllerHandle,
        emit: impl Fn(&'static str, serde_json::Value) + Send + 'static,
    ) -> Result<(), String> {
        if !self.accept_generation(handle.generation) {
            return Ok(());
        }
        let endpoint = handle.endpoint.clone();
        let expected_pid = handle.expected_pid;
        let url = ws_target(&handle.endpoint, &handle.secret, "/traffic");
        let expected_gen = handle.generation;
        let current_gen = self.generation.clone();
        self.subscribe_page("traffic", move |stop, last_seen| {
            read_loop(
                &endpoint,
                expected_pid,
                &url,
                stop,
                expected_gen,
                current_gen,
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
        })
    }

    pub fn subscribe_connections(
        &self,
        handle: &ControllerHandle,
        emit: impl Fn(&'static str, serde_json::Value) + Send + 'static,
    ) -> Result<(), String> {
        if !self.accept_generation(handle.generation) {
            return Ok(());
        }
        let endpoint = handle.endpoint.clone();
        let expected_pid = handle.expected_pid;
        let url = ws_target(&handle.endpoint, &handle.secret, "/connections");
        let expected_gen = handle.generation;
        let current_gen = self.generation.clone();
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
        let conn_state = self.connections_state.clone();
        let result = self.subscribe("connections", move |stop, last_seen| {
            let mut last_emit = Instant::now() - CONN_MIN_INTERVAL;
            read_loop(
                &endpoint,
                expected_pid,
                &url,
                stop.clone(),
                expected_gen,
                current_gen,
                Some(WS_STALE_RECONNECT),
                Some(last_seen),
                None,
                |msg| {
                    if let Some(Message::Text(txt)) = msg {
                        if last_emit.elapsed() < CONN_MIN_INTERVAL {
                            return;
                        }
                        let snapshot = {
                            let mut lookup = process_lookup.as_ref().map(|lookup| {
                                lookup.lock().unwrap_or_else(|error| error.into_inner())
                            });
                            if !stop.is_active() {
                                return;
                            }
                            parse_connections(&txt, lookup.as_deref_mut())
                        };
                        if let Some(snapshot) = snapshot {
                            let payload = {
                                let mut state =
                                    conn_state.lock().unwrap_or_else(|e| e.into_inner());
                                if !stop.is_active() {
                                    return;
                                }
                                state.latest = Some(snapshot);
                                state.latest.as_ref().and_then(|latest| {
                                    serde_json::to_value(latest.project(&state.query)).ok()
                                })
                            };
                            if let Some(payload) = payload {
                                last_emit = Instant::now();
                                emit(EV_CONNECTIONS, payload);
                            }
                        }
                    }
                },
            );
        });
        drop(wanted);
        result
    }

    pub fn subscribe_logs(
        &self,
        handle: &ControllerHandle,
        emit: impl Fn(&'static str, serde_json::Value) + Send + 'static,
    ) -> Result<(), String> {
        if !self.accept_generation(handle.generation) {
            return Ok(());
        }
        // A single process-lifetime reader serves page history and live events.
        // Page navigation must not restart it or lose logs generated off-page.
        let mut source = self.log_source.lock().unwrap_or_else(|e| e.into_inner());
        if source.as_ref() == Some(handle)
            && self
                .active
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get("logs-cache")
                .is_some_and(|entry| entry.stop.is_active())
        {
            return Ok(());
        }
        *source = Some(handle.clone());
        let cache = self.logs.clone();
        let wanted = self.wanted.clone();
        let log_gen = cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .begin_stream();
        let endpoint = handle.endpoint.clone();
        let expected_pid = handle.expected_pid;
        let url = ws_target(&handle.endpoint, &handle.secret, "/logs?level=info");
        let expected_gen = handle.generation;
        let current_gen = self.generation.clone();
        self.subscribe("logs-cache", move |stop, _last_seen| {
            let mut batch: Vec<crate::diagnostics::log_cache::Entry> = Vec::new();
            let mut last_flush = Instant::now();
            let mut on_status = |connected| {
                let status = cache.lock().unwrap_or_else(|e| e.into_inner()).set_connected(log_gen, connected);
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
            read_loop(&endpoint, expected_pid, &url, stop, expected_gen, current_gen, None, None, Some(&mut on_status), |msg| {
                if let Some(Message::Text(txt)) = msg {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
                        if let Some(entry) = cache.lock().unwrap_or_else(|e| e.into_inner()).append(log_gen, &v) {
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
        handle: &ControllerHandle,
        mut sink: impl FnMut(&str, &str) + Send + 'static,
    ) -> Result<(), String> {
        if !self.accept_generation(handle.generation) {
            return Ok(());
        }
        let endpoint = handle.endpoint.clone();
        let expected_pid = handle.expected_pid;
        let url = ws_target(&handle.endpoint, &handle.secret, "/logs?level=info");
        let expected_gen = handle.generation;
        let current_gen = self.generation.clone();
        self.subscribe("logs-file", move |stop, _last_seen| {
            read_loop(
                &endpoint,
                expected_pid,
                &url,
                stop,
                expected_gen,
                current_gen,
                None,
                None,
                None,
                |msg| {
                    if let Some(Message::Text(txt)) = msg {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
                            let level = v.get("type").and_then(|x| x.as_str()).unwrap_or("info");
                            let payload = v.get("payload").and_then(|x| x.as_str()).unwrap_or("");
                            if !payload.is_empty() {
                                sink(level, payload);
                            }
                        }
                    }
                },
            );
        })
    }
}
