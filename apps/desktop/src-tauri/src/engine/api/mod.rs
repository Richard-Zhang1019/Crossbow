//! mihomo / sing-box External Controller 客户端（Unix Socket / Named Pipe / loopback TCP）。
//!
//! REST：模式切换、代理组快照、节点选择、组/单节点延迟测速。
//! WS：traffic/logs/connections 在 bridge（Rust 侧节流聚合）。

use std::io::Read;
use std::time::Duration;

use crossbow_core::ControllerEndpoint;
use serde::Serialize;

pub mod transport;

pub const MODES: [&str; 3] = ["direct", "rule", "global"];
/// 测速目标 URL（204 无正文，机场/内核通用基准）。
const BENCHMARK_URL: &str = "http://www.gstatic.com/generate_204";
/// #491：主目标超时后的复核目标——与主目标不同运营方（Google vs Cloudflare），
/// 保留独立目标结果，避免把单目标异常泛化为节点故障。
const BENCHMARK_URL_REVIEW: &str = "https://cp.cloudflare.com/generate_204";
const BENCHMARK_URL_HTTPS: &str = "https://www.gstatic.com/generate_204";
pub(crate) const NODE_DELAY_REQUEST_BUDGET: Duration = Duration::from_secs(7);

/// 运行中控制器会话句柄；`generation` 单调递增，用于隔离重启前后的迟到操作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControllerHandle {
    pub endpoint: ControllerEndpoint,
    pub secret: String,
    pub generation: u64,
    /// Windows Named Pipe 期望的服务端 PID；建连时校验管道归属防顶替。
    pub expected_pid: Option<u32>,
}

impl ControllerHandle {
    #[cfg(test)]
    pub(crate) fn tcp(port: u16, secret: impl Into<String>, generation: u64) -> Self {
        Self {
            endpoint: ControllerEndpoint::Tcp { port },
            secret: secret.into(),
            generation,
            expected_pid: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VersionProbeStatus {
    Ready,
    Retry,
    Rejected,
}

/// 轻量探测 Clash API `/version` 是否返回 200，并区分管道归属被拒绝（立即中止重试）。
pub(crate) fn probe_controller_version_status(
    endpoint: &ControllerEndpoint,
    secret: &str,
    expected_pid: Option<u32>,
    timeout: Duration,
) -> VersionProbeStatus {
    match endpoint {
        ControllerEndpoint::Tcp { port } => {
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .proxy(None)
                .max_redirects(0)
                .timeout_global(Some(timeout))
                .build()
                .into();
            if agent
                .get(&format!("http://127.0.0.1:{port}/version"))
                .header("Authorization", &format!("Bearer {secret}"))
                .call()
                .is_ok_and(|response| response.status() == 200)
            {
                VersionProbeStatus::Ready
            } else {
                VersionProbeStatus::Retry
            }
        }
        ControllerEndpoint::Unix { .. } | ControllerEndpoint::NamedPipe { .. } => {
            match transport::http_request_verified(
                endpoint,
                "",
                "GET",
                "/version",
                None,
                timeout,
                64 * 1024,
                expected_pid,
            ) {
                Ok(response) if response.status == 200 => VersionProbeStatus::Ready,
                Err(transport::HttpError::PermissionDenied(_)) => VersionProbeStatus::Rejected,
                _ => VersionProbeStatus::Retry,
            }
        }
    }
}

/// 轻量探测 Clash API `/version` 是否返回 200（禁用代理与重定向）。
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) fn probe_controller_version(
    endpoint: &ControllerEndpoint,
    secret: &str,
    expected_pid: Option<u32>,
    timeout: Duration,
) -> bool {
    probe_controller_version_status(endpoint, secret, expected_pid, timeout)
        == VersionProbeStatus::Ready
}

#[derive(Debug, Clone, Serialize)]
pub struct NodeView {
    pub name: String,
    pub kind: String,
    pub alive: bool,
    /// 最近一次测速延迟（ms）；未测/失败为 None。
    pub delay_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupView {
    pub name: String,
    pub kind: String,
    /// 当前选中节点（Selector/URLTest 等）。
    pub now: Option<String>,
    /// URLTest 手动固定节点；空值表示由内核自动选择。
    pub fixed: Option<String>,
    pub nodes: Vec<NodeView>,
}

pub struct Controller {
    pub endpoint: ControllerEndpoint,
    pub secret: String,
    pub expected_pid: Option<u32>,
}

impl Controller {
    pub fn from_handle(handle: &ControllerHandle) -> Self {
        Self {
            endpoint: handle.endpoint.clone(),
            secret: handle.secret.clone(),
            expected_pid: handle.expected_pid,
        }
    }

    #[cfg(test)]
    pub fn tcp(port: u16, secret: impl Into<String>) -> Self {
        Self {
            endpoint: ControllerEndpoint::Tcp { port },
            secret: secret.into(),
            expected_pid: None,
        }
    }
}

pub(super) enum HttpCallError {
    Status(u16),
    Timeout(String),
    Transport(String),
    TooLarge,
}

impl std::fmt::Display for HttpCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Status(code) => write!(f, "HTTP {code}"),
            Self::Timeout(msg) | Self::Transport(msg) => f.write_str(msg),
            Self::TooLarge => f.write_str("response body too large"),
        }
    }
}

/// 一次节点延迟采样：目标主/复核由 `reviewed` 标记。
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub(crate) struct DelaySample {
    pub delay_ms: u64,
    pub reviewed: bool,
    pub target: String,
    pub tested_at_ms: u64,
    pub sample_count: u8,
}

#[derive(Debug)]
pub(crate) enum NodeDelayError {
    /// 内核对该目标的测速预算耗尽；本身不能证明节点故障。
    Timeout(String),
    /// 内核完成节点探测但失败（503 或零延迟）。
    Failed(String),
    /// 控制器传输失败（连不上内核 API）——不是节点故障，徽标需与
    /// 节点超时区分（#491）。
    Controller(String),
    Cancelled(String),
    Skipped(String),
}

impl NodeDelayError {
    fn from_call(node: &str, error: HttpCallError) -> Self {
        let details = format!("node delay {node}: {error}");
        match error {
            // 目标探测预算耗尽；与控制器传输错误分开。
            HttpCallError::Status(504) => Self::Timeout(details),
            // 连不上控制器 API：控制器/本地链路故障，不是节点故障。
            HttpCallError::Timeout(_) | HttpCallError::Transport(_) | HttpCallError::TooLarge => {
                Self::Controller(details)
            }
            HttpCallError::Status(503) => Self::Failed(details),
            HttpCallError::Status(404) => Self::Skipped(details),
            HttpCallError::Status(_) => Self::Controller(details),
        }
    }
}

impl std::fmt::Display for NodeDelayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout(details)
            | Self::Failed(details)
            | Self::Controller(details)
            | Self::Cancelled(details)
            | Self::Skipped(details) => f.write_str(details),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct OutboundInfo {
    pub mode: String,
    /// 最终出口节点名（组会解析到具体节点；DIRECT/REJECT 原样）。
    pub node: String,
    /// 出口节点最近一次测速延迟。
    pub delay_ms: Option<u64>,
    /// 决策链（规则目标组 → 出口）。
    pub chain: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OutboundProbeOutcome {
    pub reachable: Option<bool>,
    pub target_group: Option<String>,
    pub auto_group: Option<String>,
    pub node: Option<String>,
    pub last_error: Option<String>,
}

/// mihomo 的通用 history 混合所有测试 URL；复核值不能回流为主目标延迟。
fn comparable_delay(node: &serde_json::Value) -> Option<u64> {
    let extra = node.get("extra");
    let history = if let Some(primary) = extra.and_then(|extra| extra.get(BENCHMARK_URL)) {
        primary.get("history")
    } else if extra.is_some_and(|extra| {
        extra.get(BENCHMARK_URL_REVIEW).is_some() || extra.get(BENCHMARK_URL_HTTPS).is_some()
    }) {
        None
    } else {
        node.get("history") // sing-box/旧控制器没有按 URL 分组时保留兼容。
    };
    history
        .and_then(|h| h.as_array())
        .and_then(|a| a.last())
        .and_then(|entry| entry.get("delay"))
        .and_then(|d| d.as_u64())
        .filter(|d| *d > 0)
}

impl Controller {
    /// TCP 控制器不复用空闲连接。ureq 3 不再自动重试 GET/HEAD/DELETE，
    /// 内核重启、热重载或空闲回收后，池内半关闭 socket 会让下一次请求直接失败。
    /// 回环建连成本很低，读写与测速共用这一约定。
    fn agent() -> &'static ureq::Agent {
        static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        AGENT.get_or_init(|| {
            ureq::Agent::config_builder()
                .proxy(None)
                .max_idle_connections(0)
                .timeout_global(Some(Duration::from_secs(5)))
                .build()
                .into()
        })
    }

    /// 测速用的长超时 agent（组测速可能到 5s+）。
    fn slow_agent() -> &'static ureq::Agent {
        static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        AGENT.get_or_init(|| {
            ureq::Agent::config_builder()
                .proxy(None)
                .max_idle_connections(0)
                .timeout_global(Some(Duration::from_secs(30)))
                .build()
                .into()
        })
    }

    /// 单节点测速不跟随重定向：请求级 timeout 覆盖每个探测的剩余预算。
    fn no_redirect_agent() -> &'static ureq::Agent {
        static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        AGENT.get_or_init(|| {
            ureq::Agent::config_builder()
                .proxy(None)
                .max_redirects(0)
                .max_idle_connections(0)
                .timeout_global(Some(Duration::from_secs(30)))
                .build()
                .into()
        })
    }

    /// 带非空 body 的 PATCH/PUT 写请求同样禁用空闲池复用。
    fn write_agent() -> &'static ureq::Agent {
        static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        AGENT.get_or_init(|| {
            ureq::Agent::config_builder()
                .proxy(None)
                .max_idle_connections(0)
                .timeout_global(Some(Duration::from_secs(5)))
                .build()
                .into()
        })
    }

    fn apply_call_options<B>(
        mut request: ureq::RequestBuilder<B>,
        timeout: Option<Duration>,
        close: bool,
    ) -> ureq::RequestBuilder<B> {
        if let Some(timeout) = timeout {
            request = request.config().timeout_global(Some(timeout)).build();
        }
        if close {
            request = request.header("Connection", "close");
        }
        request
    }

    pub(super) fn call_raw(
        &self,
        agent: &ureq::Agent,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        timeout: Option<Duration>,
        max_bytes: usize,
    ) -> Result<transport::HttpResponse, HttpCallError> {
        match &self.endpoint {
            ControllerEndpoint::Tcp { port } => {
                let url = format!("http://127.0.0.1:{port}{path}");
                let auth = format!("Bearer {}", self.secret);
                let close = body.is_some();
                let result = match (method, body) {
                    ("GET", None) => Self::apply_call_options(
                        agent.get(&url).header("Authorization", &auth),
                        timeout,
                        close,
                    )
                    .call(),
                    ("DELETE", None) => Self::apply_call_options(
                        agent.delete(&url).header("Authorization", &auth),
                        timeout,
                        close,
                    )
                    .call(),
                    ("PUT", Some(bytes)) => Self::apply_call_options(
                        agent.put(&url).header("Authorization", &auth),
                        timeout,
                        true,
                    )
                    .send(bytes),
                    ("PUT", None) => Self::apply_call_options(
                        agent.put(&url).header("Authorization", &auth),
                        timeout,
                        true,
                    )
                    .send_empty(),
                    ("PATCH", Some(bytes)) => Self::apply_call_options(
                        agent.patch(&url).header("Authorization", &auth),
                        timeout,
                        true,
                    )
                    .send(bytes),
                    ("PATCH", None) => Self::apply_call_options(
                        agent.patch(&url).header("Authorization", &auth),
                        timeout,
                        true,
                    )
                    .send_empty(),
                    ("POST", Some(bytes)) => Self::apply_call_options(
                        agent.post(&url).header("Authorization", &auth),
                        timeout,
                        true,
                    )
                    .send(bytes),
                    ("POST", None) => Self::apply_call_options(
                        agent.post(&url).header("Authorization", &auth),
                        timeout,
                        true,
                    )
                    .send_empty(),
                    _ => {
                        return Err(HttpCallError::Transport(format!(
                            "unsupported controller method {method}"
                        )));
                    }
                };
                let resp = match result {
                    Ok(resp) => resp,
                    Err(ureq::Error::StatusCode(code)) => {
                        return Err(HttpCallError::Status(code));
                    }
                    Err(ureq::Error::Timeout(timeout)) => {
                        return Err(HttpCallError::Timeout(timeout.to_string()));
                    }
                    Err(error) => {
                        return Err(HttpCallError::Transport(error.to_string()));
                    }
                };
                let status = resp.status().as_u16();
                let mut bytes = Vec::new();
                resp.into_body()
                    .into_reader()
                    .take((max_bytes as u64).saturating_add(1))
                    .read_to_end(&mut bytes)
                    .map_err(|e| HttpCallError::Transport(e.to_string()))?;
                if bytes.len() > max_bytes {
                    return Err(HttpCallError::TooLarge);
                }
                Ok(transport::HttpResponse {
                    status,
                    body: bytes,
                })
            }
            ControllerEndpoint::Unix { .. } | ControllerEndpoint::NamedPipe { .. } => {
                let budget = timeout.unwrap_or(Duration::from_secs(5));
                let resp = transport::http_request_verified(
                    &self.endpoint,
                    "",
                    method,
                    path,
                    body,
                    budget,
                    max_bytes,
                    self.expected_pid,
                )
                .map_err(|err| match err {
                    transport::HttpError::Timeout(m) => HttpCallError::Timeout(m),
                    transport::HttpError::Transport(m)
                    | transport::HttpError::PermissionDenied(m) => HttpCallError::Transport(m),
                    transport::HttpError::ResponseTooLarge => HttpCallError::TooLarge,
                })?;
                if resp.status >= 400 {
                    return Err(HttpCallError::Status(resp.status));
                }
                Ok(resp)
            }
        }
    }

    fn get_json(&self, path: &str) -> Result<serde_json::Value, String> {
        let resp = self
            .call_raw(
                Self::agent(),
                "GET",
                path,
                None,
                None,
                transport::DEFAULT_MAX_RESPONSE_BYTES,
            )
            .map_err(|e| format!("GET {path}: {e}"))?;
        let text = String::from_utf8(resp.body).map_err(|e| format!("read {path}: {e}"))?;
        serde_json::from_str(&text).map_err(|e| format!("decode {path}: {e}"))
    }
}

/// 拼接并编码路径段（组名常含中文/空格/emoji）。
fn build_path(segments: &[&str]) -> String {
    let mut out = String::new();
    for seg in segments {
        out.push('/');
        for b in seg.trim_start_matches('/').bytes() {
            let c = b as char;
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
                out.push(c);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    out
}

mod config;
mod delay;
mod outbound;
mod proxies;

#[allow(unused_imports)]
pub(crate) use config::dns_query_path;

#[cfg(test)]
pub(crate) mod tests;
