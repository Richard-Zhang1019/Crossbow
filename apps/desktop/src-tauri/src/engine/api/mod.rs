//! mihomo External Controller 客户端（127.0.0.1 TCP + Bearer secret）。
//!
//! REST：模式切换、代理组快照、节点选择、组/单节点延迟测速。
//! WS：traffic/logs/connections 在 ws_bridge（Rust 侧节流聚合）。

use std::time::Duration;

use serde::Serialize;

pub const MODES: [&str; 3] = ["direct", "rule", "global"];
/// 测速目标 URL（204 无正文，机场/内核通用基准）。
const BENCHMARK_URL: &str = "http://www.gstatic.com/generate_204";
/// #491：主目标超时后的复核目标——与主目标不同运营方（Google vs Cloudflare），
/// 保留独立目标结果，避免把单目标异常泛化为节点故障。
const BENCHMARK_URL_REVIEW: &str = "https://cp.cloudflare.com/generate_204";
const BENCHMARK_URL_HTTPS: &str = "https://www.gstatic.com/generate_204";
pub(crate) const NODE_DELAY_REQUEST_BUDGET: Duration = Duration::from_secs(7);

/// 轻量探测 Clash API `/version` 是否返回 200（禁用代理与重定向）。
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) fn probe_controller_version(port: u16, secret: &str, timeout: Duration) -> bool {
    ureq::AgentBuilder::new()
        .try_proxy_from_env(false)
        .redirects(0)
        .timeout(timeout)
        .build()
        .get(&format!("http://127.0.0.1:{port}/version"))
        .set("Authorization", &format!("Bearer {secret}"))
        .call()
        .is_ok_and(|response| response.status() == 200)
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
    pub port: u16,
    pub secret: String,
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
    fn from_request(node: &str, error: ureq::Error) -> Self {
        let details = format!("node delay {node}: {error}");
        match error {
            // 目标探测预算耗尽；与控制器传输错误分开。
            ureq::Error::Status(504, _) => Self::Timeout(details),
            // 连不上控制器 API：控制器/本地链路故障，不是节点故障。
            ureq::Error::Transport(_) => Self::Controller(details),
            ureq::Error::Status(503, _) => Self::Failed(details),
            ureq::Error::Status(404, _) => Self::Skipped(details),
            _ => Self::Controller(details),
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
    /// 共享 agent = 共享连接池（仅用于幂等无体 GET/DELETE）；每次请求新建 agent
    /// 会为每个调用重新建连、反复握手。匹配测速 10 并发把每主机空闲连接上限调到 12。
    fn agent() -> &'static ureq::Agent {
        static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        AGENT.get_or_init(|| {
            ureq::AgentBuilder::new()
                .try_proxy_from_env(false)
                .max_idle_connections_per_host(12)
                .timeout(Duration::from_secs(5))
                .build()
        })
    }

    /// 测速用的长超时 agent（组测速可能到 5s+）。
    fn slow_agent() -> &'static ureq::Agent {
        static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        AGENT.get_or_init(|| {
            ureq::AgentBuilder::new()
                .try_proxy_from_env(false)
                .max_idle_connections_per_host(4)
                .timeout(Duration::from_secs(30))
                .build()
        })
    }

    /// 单节点测速不跟随重定向：请求级 timeout 覆盖每个探测的剩余预算。
    fn no_redirect_agent() -> &'static ureq::Agent {
        static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        AGENT.get_or_init(|| {
            ureq::AgentBuilder::new()
                .try_proxy_from_env(false)
                .redirects(0)
                .max_idle_connections_per_host(12)
                .timeout(Duration::from_secs(30))
                .build()
        })
    }

    /// 带非空 body 的 PATCH/PUT 写请求不被 ureq 2.12 视作可自动重试；禁用
    /// 空闲池复用，避免命中半关闭/重启后陈旧连接导致切换偶发失败。
    fn write_agent() -> &'static ureq::Agent {
        static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        AGENT.get_or_init(|| {
            ureq::AgentBuilder::new()
                .try_proxy_from_env(false)
                .max_idle_connections(0)
                .timeout(Duration::from_secs(5))
                .build()
        })
    }

    fn req_on(
        agent: &ureq::Agent,
        port: u16,
        secret: &str,
        method: &str,
        path: &str,
    ) -> ureq::Request {
        agent
            .request(method, &format!("http://127.0.0.1:{port}{path}"))
            .set("Authorization", &format!("Bearer {secret}"))
    }

    fn req(&self, method: &str, path: &str) -> ureq::Request {
        Self::req_on(Self::agent(), self.port, &self.secret, method, path)
    }

    fn write_req(&self, method: &str, path: &str) -> ureq::Request {
        Self::req_on(Self::write_agent(), self.port, &self.secret, method, path)
            .set("Connection", "close")
    }

    fn get_json(&self, path: &str) -> Result<serde_json::Value, String> {
        let resp = self
            .req("GET", path)
            .call()
            .map_err(|e| format!("GET {path}: {e}"))?;
        if resp.status() >= 400 {
            return Err(format!("GET {path}: HTTP {}", resp.status()));
        }
        let text = resp
            .into_string()
            .map_err(|e| format!("read {path}: {e}"))?;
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
