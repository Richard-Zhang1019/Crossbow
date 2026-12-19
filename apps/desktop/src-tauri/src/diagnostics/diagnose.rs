//! 网络诊断向导（M1.2）：按依赖顺序自检，每项给出结论与可执行的修复动作。
//!
//! 检查项：内核状态 → 控制器可达 → 配置可渲染 → 混合端口监听 →
//! 系统代理指向 → 代理连通性（经内核访问 204 端点）→ 直连 DNS。

use std::net::ToSocketAddrs;
use std::time::Duration;

use serde::Serialize;

use crate::AppState;

/// 直连 DNS 诊断预算：系统解析器自身没有超时参数。
const DIRECT_DNS_BUDGET: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, Serialize)]
pub struct CheckResult {
    /// 稳定 id，前端据此取本地化标题。
    pub id: String,
    pub ok: bool,
    /// Unsupported checks are excluded, never counted as passed.
    pub skipped: bool,
    /// 技术细节（直接展示的补充信息）。
    pub detail: String,
    /// 可执行修复动作 id：start_core / restart_core / enable_sysproxy / disable_sysproxy。
    pub fix: Option<String>,
}

fn ok(id: &str, detail: impl Into<String>) -> CheckResult {
    CheckResult {
        id: id.into(),
        ok: true,
        skipped: false,
        detail: detail.into(),
        fix: None,
    }
}

fn bad(id: &str, detail: impl Into<String>, fix: Option<&str>) -> CheckResult {
    CheckResult {
        id: id.into(),
        ok: false,
        skipped: false,
        detail: detail.into(),
        fix: fix.map(String::from),
    }
}

#[derive(Clone, Serialize)]
pub struct Progress {
    pub run_id: String,
    pub id: String,
    pub result: Option<CheckResult>,
}
struct Report<'a> {
    rows: Vec<CheckResult>,
    run_id: &'a str,
    send: &'a dyn Fn(Progress),
}
impl Report<'_> {
    fn start(&self, id: &str) {
        (self.send)(Progress {
            run_id: self.run_id.into(),
            id: id.into(),
            result: None,
        });
    }
    fn push(&mut self, mut row: CheckResult) {
        row.detail = crate::notifications::redact(&row.detail);
        (self.send)(Progress {
            run_id: self.run_id.into(),
            id: row.id.clone(),
            result: Some(row.clone()),
        });
        self.rows.push(row);
    }
    fn skip(&mut self, id: &str) {
        self.push(CheckResult {
            id: id.into(),
            ok: false,
            skipped: true,
            detail: "Dependency is not ready".into(),
            fix: None,
        });
    }
}
pub fn run(state: &AppState, run_id: &str, send: impl Fn(Progress)) -> DiagnosticReport {
    let mut results = Report {
        rows: Vec::new(),
        run_id,
        send: &send,
    };
    let (mixed_port, tun_enabled, engine) = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        let settings = &store.data().engine;
        let engine = match settings.engine {
            crossbow_core::Engine::Mihomo => "mihomo",
            crossbow_core::Engine::SingBox => "sing-box",
        };
        (settings.mixed_port, settings.tun_enable, engine)
    };

    // 1. 内核状态
    results.start("core_running");
    let status = state.core().status();
    match &status {
        crate::engine::manager::CoreStatus::Running => {
            results.push(ok(
                "core_running",
                crate::tr_msg("内核进程运行中", "Core process is running"),
            ));
        }
        crate::engine::manager::CoreStatus::Starting => {
            results.push(bad(
                "core_running",
                crate::tr_msg("内核正在启动", "Core is starting"),
                Some("start_core"),
            ));
        }
        crate::engine::manager::CoreStatus::Crashed(msg) => {
            results.push(bad("core_running", msg.clone(), Some("restart_core")));
        }
        crate::engine::manager::CoreStatus::Stopped => {
            results.push(bad(
                "core_running",
                crate::tr_msg("内核未运行", "Core is not running"),
                Some("start_core"),
            ));
        }
    }

    // 2. 控制器 API
    results.start("controller");
    if let Some((port, secret)) = state.core().controller() {
        let c = crate::engine::api::Controller { port, secret };
        match c.version() {
            Ok(v) => results.push(ok("controller", v)),
            Err(e) => results.push(bad("controller", e, Some("restart_core"))),
        }
    } else if matches!(status, crate::engine::manager::CoreStatus::Running) {
        results.push(bad(
            "controller",
            crate::tr_msg(
                "运行中但控制器信息缺失",
                "Running, but controller info is missing",
            ),
            Some("restart_core"),
        ));
    }

    if !results.rows.iter().any(|r| r.id == "controller") {
        results.skip("controller");
    }

    // 3. 配置可渲染
    results.start("config_renders");
    let use_overrides = !state.safe_mode.load(std::sync::atomic::Ordering::Acquire);
    let snapshot = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.data().clone()
    };
    // 覆写脚本可能很慢：渲染必须在 store 锁外进行。
    match crossbow_core::render_config_with(&snapshot, use_overrides) {
        Ok(r) => results.push(ok("config_renders", format!("profile {}", r.profile_id))),
        Err(e) => results.push(bad("config_renders", e.to_string(), None)),
    }

    // 4. 混合端口监听
    results.start("listener");
    if !matches!(status, crate::engine::manager::CoreStatus::Running) {
        results.skip("listener");
    } else {
        match std::net::TcpStream::connect_timeout(
            &std::net::SocketAddr::from(([127, 0, 0, 1], mixed_port)),
            Duration::from_millis(1200),
        ) {
            Ok(_) => results.push(ok(
                "listener",
                crate::trf!(
                    "127.0.0.1:{mixed_port} 可连接",
                    "127.0.0.1:{mixed_port} reachable"
                ),
            )),
            Err(e) => results.push(bad("listener", format!("{e}"), Some("restart_core"))),
        }
    }
    // System proxy settings and TUN capture are independent of the explicit HTTP probe.
    results.start("sysproxy");
    let (proxy, mismatch, partial_own) = if crate::platform::capabilities().system_proxy {
        use crate::network::sysproxy::ProxyInspection;
        match state.sysproxy.inspect(mixed_port) {
            Ok(ProxyInspection::Configured) => ("configured", None, false),
            Ok(ProxyInspection::Off) => ("off", None, false),
            Ok(ProxyInspection::PartialOwn {
                owned,
                partial,
                missing,
            }) => (
                "mismatch",
                Some(format_partial_own_detail(
                    mixed_port, &owned, &partial, &missing,
                )),
                true,
            ),
            Ok(ProxyInspection::Mismatch {
                http,
                https,
                socks,
                auto_proxy_services,
                foreign_services,
            }) => (
                "mismatch",
                Some(format_mismatch_detail(
                    mixed_port,
                    http,
                    https,
                    socks,
                    &auto_proxy_services,
                    &foreign_services,
                )),
                false,
            ),
            Err(_) => ("unknown", None, false),
        }
    } else {
        ("unsupported", None, false)
    };
    let tun = inspect_tun(state, tun_enabled);
    results.push(takeover_result(
        proxy,
        tun,
        &status,
        mixed_port,
        mismatch,
        partial_own,
    ));

    // 6. 代理连通性（经混合端口访问 204 端点）
    results.start("proxied_traffic");
    if !matches!(status, crate::engine::manager::CoreStatus::Running) {
        results.skip("proxied_traffic");
    } else {
        match proxied_probe(mixed_port) {
            Ok(()) => results.push(ok(
                "proxied_traffic",
                crate::tr_msg(
                    "经混合端口显式 HTTP 代理访问测试站点成功（HTTP 204）",
                    "Test endpoint reached via explicit mixed HTTP proxy (HTTP 204)",
                ),
            )),
            Err(e) => results.push(bad("proxied_traffic", e, None)),
        }
    }
    // 7. 直连 DNS
    results.start("dns_direct");
    match resolve_direct_dns("www.gstatic.com", 80, DIRECT_DNS_BUDGET) {
        Ok(first) => results.push(ok(
            "dns_direct",
            crate::trf!("解析正常（{first}）", "Resolved ({first})"),
        )),
        Err(error) => results.push(bad("dns_direct", error, None)),
    }

    let core_version = results
        .rows
        .iter()
        .find(|row| row.id == "controller" && row.ok)
        .and_then(|row| {
            let version = row.detail.trim().trim_start_matches('v');
            (version.len() <= 40
                && !version.is_empty()
                && version
                    .bytes()
                    .all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'+')))
            .then(|| version.to_owned())
        });
    let os_version = os_info::get().version().to_string();
    let os_version = os_version
        .bytes()
        .all(|c| c.is_ascii_digit() || c == b'.')
        .then_some(os_version);
    DiagnosticReport {
        rows: results.rows,
        context: DiagnosticContext {
            os: std::env::consts::OS,
            os_version,
            engine,
            core_state: match status {
                crate::CoreStatus::Running => "running",
                crate::CoreStatus::Starting => "starting",
                crate::CoreStatus::Stopped => "stopped",
                crate::CoreStatus::Crashed(_) => "crashed",
            },
            core_version,
            proxy,
            tun,
            mixed_port,
        },
    }
}

#[derive(Serialize)]
pub struct DiagnosticReport {
    rows: Vec<CheckResult>,
    context: DiagnosticContext,
}

#[derive(Serialize)]
struct DiagnosticContext {
    os: &'static str,
    os_version: Option<String>,
    engine: &'static str,
    core_state: &'static str,
    core_version: Option<String>,
    proxy: &'static str,
    tun: &'static str,
    mixed_port: u16,
}

fn format_partial_own_detail(
    mixed_port: u16,
    owned: &[String],
    partial: &[String],
    missing: &[String],
) -> String {
    let mut parts = Vec::new();
    if !owned.is_empty() {
        parts.push(crate::trf!(
            "已配置：{}",
            "configured: {}",
            owned.join(", ")
        ));
    }
    if !partial.is_empty() {
        parts.push(crate::trf!(
            "部分开启：{}",
            "partial: {}",
            partial.join(", ")
        ));
    }
    if !missing.is_empty() {
        parts.push(crate::trf!("未配置：{}", "off: {}", missing.join(", ")));
    }
    let sep = crate::tr_msg("；", "; ");
    if parts.is_empty() {
        crate::trf!(
            "仅部分网络服务指向本应用 :{mixed_port}",
            "Only some network services point to Crossbow :{mixed_port}"
        )
    } else {
        crate::trf!(
            "仅部分网络服务指向本应用 :{mixed_port}（{}）",
            "Only some network services point to Crossbow :{mixed_port} ({})",
            parts.join(sep)
        )
    }
}

fn format_mismatch_detail(
    mixed_port: u16,
    http: bool,
    https: bool,
    socks: bool,
    auto_proxy_services: &[String],
    foreign_services: &[String],
) -> String {
    let protocols = [("HTTP", http), ("HTTPS", https), ("SOCKS", socks)]
        .into_iter()
        .filter_map(|(protocol, matches)| (!matches).then_some(protocol))
        .collect::<Vec<_>>();
    let mut affected = Vec::new();
    for service in foreign_services.iter().chain(auto_proxy_services.iter()) {
        if !affected.contains(service) {
            affected.push(service.clone());
        }
    }
    if (!auto_proxy_services.is_empty() && foreign_services.is_empty()) || protocols.is_empty() {
        if auto_proxy_services.is_empty() {
            crate::tr_msg(
                "检测到自动代理设置，无法确认流量经过本应用",
                "Automatic proxy configuration detected; cannot confirm traffic routes through Crossbow",
            )
            .into()
        } else {
            crate::trf!(
                "检测到自动代理设置（{}），无法确认流量经过本应用",
                "Automatic proxy configuration detected ({}); cannot confirm traffic routes through Crossbow",
                auto_proxy_services.join(", ")
            )
        }
    } else if affected.is_empty() {
        crate::trf!(
            "{} 未全部指向本应用 :{mixed_port}",
            "{} not all pointing to Crossbow :{mixed_port}",
            protocols.join(" / ")
        )
    } else {
        crate::trf!(
            "{} 未全部指向本应用 :{mixed_port}（异常服务：{}）",
            "{} not all pointing to Crossbow :{mixed_port} (affected: {})",
            protocols.join(" / "),
            affected.join(", ")
        )
    }
}

fn takeover_result(
    proxy: &str,
    tun: &str,
    status: &crate::CoreStatus,
    port: u16,
    mismatch: Option<String>,
    partial_own: bool,
) -> CheckResult {
    let result = match proxy {
        "configured" => ok(
            "sysproxy",
            crate::trf!(
                "系统代理端点指向本应用 :{port}；未验证浏览器是否使用该设置",
                "System proxy points to Crossbow :{port}; browser usage not verified"
            ),
        ),
        "off" if tun == "ready" => ok(
            "sysproxy",
            crate::tr_msg(
                "系统代理已关闭，Crossbow 的 TUN 接管已就绪",
                "System proxy is off; Crossbow TUN capture is ready",
            ),
        ),
        "off" if tun == "off" => bad(
            "sysproxy",
            crate::tr_msg(
                "系统代理未开启；仍可通过混合端口使用显式代理",
                "System proxy is off; explicit proxy is still available on the mixed port",
            ),
            (*status == crate::CoreStatus::Running).then_some("enable_sysproxy"),
        ),
        "off" | "unsupported" => CheckResult {
            id: "sysproxy".into(),
            ok: false,
            skipped: true,
            detail: crate::tr_msg("系统代理未使用", "System proxy not in use").into(),
            fix: None,
        },
        "mismatch" => {
            let fix = if partial_own {
                if tun == "ready" || (*status != crate::CoreStatus::Running && tun == "off") {
                    Some("disable_sysproxy")
                } else if tun == "off" && *status == crate::CoreStatus::Running {
                    Some("enable_sysproxy")
                } else {
                    None
                }
            } else {
                None
            };
            bad(
                "sysproxy",
                mismatch.unwrap_or_else(|| {
                    crate::tr_msg("系统代理端点不匹配", "System proxy endpoint mismatch").into()
                }),
                fix,
            )
        }
        _ => bad(
            "sysproxy",
            crate::tr_msg(
                "系统代理读取失败，无法验证端点",
                "Failed to inspect system proxy settings",
            ),
            None,
        ),
    };
    let tun_detail = match tun {
        "ready" if proxy != "off" => Some((
            crate::tr_msg(
                "Crossbow 的 TUN 接管已就绪",
                "Crossbow TUN capture is ready",
            ),
            false,
        )),
        "inactive" => Some((
            crate::tr_msg(
                "TUN 已开启，但 Crossbow 的捕获路由或适配器未就绪",
                "TUN is enabled, but Crossbow's capture route or adapter is not ready",
            ),
            true,
        )),
        "unknown" => Some((
            crate::tr_msg(
                "无法验证 Crossbow 的 TUN 接管状态",
                "Unable to verify Crossbow TUN capture state",
            ),
            true,
        )),
        _ => None,
    };
    let sep = crate::tr_msg("；", "; ");
    match tun_detail {
        Some((detail, failed)) if failed => {
            bad("sysproxy", format!("{}{sep}{detail}", result.detail), None)
        }
        Some((detail, _)) => CheckResult {
            ok: result.ok || result.skipped,
            skipped: false,
            detail: format!("{}{sep}{detail}", result.detail),
            ..result
        },
        None => result,
    }
}

pub(crate) fn inspect_tun(state: &AppState, enabled: bool) -> &'static str {
    if !enabled {
        return "off";
    }
    if state.core().status() != crate::CoreStatus::Running {
        return "inactive";
    }
    #[cfg(any(target_os = "macos", windows))]
    let ready =
        state.core().controller().and_then(
            |(port, secret)| match (crate::engine::api::Controller { port, secret })
                .active_tun_device()
            {
                Ok(Some(device)) => {
                    #[cfg(target_os = "macos")]
                    return crate::network::tun::diagnostic_capture_route(&device);
                    #[cfg(windows)]
                    return crate::network::tun_windows::diagnostic_adapter_ready(&device);
                }
                Ok(None) => Some(false),
                Err(_) => None,
            },
        );
    #[cfg(target_os = "linux")]
    let ready = crate::network::linux_service::status()
        .ok()
        .map(|status| status.is_some_and(|status| status.active));
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    let ready = None;
    match ready {
        Some(true) => "ready",
        Some(false) => "inactive",
        None => "unknown",
    }
}

fn map_dns_recv<T>(
    result: Result<std::io::Result<T>, std::sync::mpsc::RecvTimeoutError>,
) -> Result<T, String> {
    match result {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(crate::trf!(
            "系统 DNS 解析失败：{error}",
            "System DNS lookup failed: {error}"
        )),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            Err(crate::tr_msg("系统 DNS 解析超时", "System DNS lookup timed out").to_string())
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(crate::tr_msg(
            "系统 DNS 解析线程异常中断",
            "System DNS lookup worker terminated unexpectedly",
        )
        .to_string()),
    }
}

/// 在独立线程执行可能永久阻塞的解析，调用方按预算放弃等待。
fn lookup_with_timeout<T, F>(budget: Duration, lookup: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> std::io::Result<T> + Send + 'static,
{
    let (sender, receiver) = std::sync::mpsc::channel();
    // 解析线程不可取消：超时后丢弃结果，不能阻塞诊断向导。
    std::thread::spawn(move || {
        let _ = sender.send(lookup());
    });
    map_dns_recv(receiver.recv_timeout(budget))
}

fn resolve_direct_dns(name: &'static str, port: u16, budget: Duration) -> Result<String, String> {
    let address = lookup_with_timeout(budget, move || {
        (name, port)
            .to_socket_addrs()
            .map(|mut addresses| addresses.next().map(|addr| addr.ip().to_string()))
    })?;
    address.ok_or_else(|| {
        crate::tr_msg("系统 DNS 没有返回地址", "System DNS returned no addresses").to_string()
    })
}

/// 经混合端口探测 204 端点。
fn proxied_probe(mixed_port: u16) -> Result<(), String> {
    let proxy = ureq::Proxy::new(format!("http://127.0.0.1:{mixed_port}"))
        .map_err(|e| crate::trf!("proxy 配置错误：{e}", "Invalid proxy settings: {e}"))?;
    let agent = ureq::AgentBuilder::new()
        .proxy(proxy)
        .timeout(Duration::from_secs(8))
        .build();
    match agent.get("http://www.gstatic.com/generate_204").call() {
        Ok(resp) if resp.status() == 204 => Ok(()),
        Ok(resp) => Err(crate::trf!(
            "探测返回 HTTP {}",
            "Probe returned HTTP {}",
            resp.status()
        )),
        Err(e) => Err(crate::trf!(
            "经内核访问外网失败：{e}",
            "Failed to reach endpoint through core: {e}"
        )),
    }
}

#[cfg(test)]
mod progress_tests {
    #[test]
    fn dns_lookup_times_out_instead_of_blocking_the_wizard() {
        let started = std::time::Instant::now();
        let error = super::lookup_with_timeout(std::time::Duration::from_millis(20), || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            Ok("late".to_string())
        })
        .unwrap_err();
        assert!(
            error.contains("超时") || error.contains("timed out"),
            "{error}"
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }

    #[test]
    fn dns_lookup_returns_the_injected_value() {
        let value =
            super::lookup_with_timeout(std::time::Duration::from_secs(1), || Ok(42u8)).unwrap();
        assert_eq!(value, 42);
    }

    #[test]
    fn dns_lookup_reports_disconnected_worker_distinct_from_timeout() {
        let disconnected: Result<std::io::Result<u8>, std::sync::mpsc::RecvTimeoutError> =
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected);
        let timeout: Result<std::io::Result<u8>, std::sync::mpsc::RecvTimeoutError> =
            Err(std::sync::mpsc::RecvTimeoutError::Timeout);
        let err_disc = super::map_dns_recv(disconnected).unwrap_err();
        let err_time = super::map_dns_recv(timeout).unwrap_err();
        assert_ne!(err_disc, err_time);
        assert!(
            err_disc.contains("异常中断") || err_disc.contains("terminated"),
            "{err_disc}"
        );
        assert!(
            err_time.contains("超时") || err_time.contains("timed out"),
            "{err_time}"
        );
    }

    #[test]
    fn a_live_tun_does_not_mask_bad_or_unknown_system_proxy_settings() {
        let running = crate::CoreStatus::Running;
        let tun_only = super::takeover_result("off", "ready", &running, 7898, None, false);
        assert!(tun_only.ok && tun_only.fix.is_none());
        for proxy in ["mismatch", "unknown"] {
            let row = super::takeover_result(proxy, "ready", &running, 7898, None, false);
            assert!(!row.ok && !row.skipped && row.fix.is_none());
        }
        let row = super::takeover_result("configured", "inactive", &running, 7898, None, false);
        assert!(!row.ok && row.fix.is_none());
    }

    #[test]
    fn partial_own_offers_disable_under_ready_tun_and_enable_under_running_non_tun() {
        let running = crate::CoreStatus::Running;
        let stopped = crate::CoreStatus::Stopped;

        let tun_ready = super::takeover_result(
            "mismatch",
            "ready",
            &running,
            7898,
            Some("partial".into()),
            true,
        );
        assert!(!tun_ready.ok && !tun_ready.skipped);
        assert_eq!(tun_ready.fix.as_deref(), Some("disable_sysproxy"));

        let core_stopped = super::takeover_result(
            "mismatch",
            "off",
            &stopped,
            7898,
            Some("partial".into()),
            true,
        );
        assert_eq!(core_stopped.fix.as_deref(), Some("disable_sysproxy"));

        let running_non_tun = super::takeover_result(
            "mismatch",
            "off",
            &running,
            7898,
            Some("partial".into()),
            true,
        );
        assert_eq!(running_non_tun.fix.as_deref(), Some("enable_sysproxy"));

        for tun in ["inactive", "unknown"] {
            let row = super::takeover_result(
                "mismatch",
                tun,
                &running,
                7898,
                Some("partial".into()),
                true,
            );
            assert!(!row.ok && row.fix.is_none(), "tun={tun}");
        }

        let foreign = super::takeover_result(
            "mismatch",
            "ready",
            &running,
            7898,
            Some("foreign".into()),
            false,
        );
        assert!(!foreign.ok && foreign.fix.is_none());
    }

    #[test]
    fn format_details_include_service_names_for_partial_own_and_foreign_mismatch() {
        crossbow_core::i18n::with_lang(crossbow_core::i18n::Lang::Zh, || {
            let partial = super::format_partial_own_detail(
                7898,
                &["Thunderbolt Bridge".into()],
                &[],
                &["Wi-Fi".into()],
            );
            assert!(partial.contains(":7898"), "{partial}");
            assert!(partial.contains("Thunderbolt Bridge"), "{partial}");
            assert!(partial.contains("Wi-Fi"), "{partial}");

            let manual =
                super::format_mismatch_detail(7898, false, false, false, &[], &["Wi-Fi".into()]);
            assert!(manual.contains("Wi-Fi"), "{manual}");

            let pac =
                super::format_mismatch_detail(7898, true, true, true, &["Tailscale".into()], &[]);
            assert!(pac.contains("Tailscale"), "{pac}");
        });

        let has_cjk = |s: &str| s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
        crossbow_core::i18n::with_lang(crossbow_core::i18n::Lang::En, || {
            let partial = super::format_partial_own_detail(
                7898,
                &["Thunderbolt Bridge".into()],
                &["Ethernet".into()],
                &["Wi-Fi".into()],
            );
            assert!(partial.contains("Thunderbolt Bridge"), "{partial}");
            assert!(partial.contains("Ethernet"), "{partial}");
            assert!(partial.contains("Wi-Fi"), "{partial}");
            assert!(!has_cjk(&partial), "{partial}");

            let pac =
                super::format_mismatch_detail(7898, true, true, true, &["Tailscale".into()], &[]);
            assert!(pac.contains("Tailscale"), "{pac}");
            assert!(!has_cjk(&pac), "{pac}");
        });
    }

    #[test]
    fn reports_start_and_skip_with_the_original_run_id() {
        let events = std::cell::RefCell::new(Vec::new());
        let send = |p| events.borrow_mut().push(p);
        let mut report = super::Report {
            rows: Vec::new(),
            run_id: "attempt-1",
            send: &send,
        };
        report.start("controller");
        report.skip("controller");
        let e = events.borrow();
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].run_id, "attempt-1");
        assert!(e[0].result.is_none());
        assert!(e[1].result.as_ref().unwrap().skipped);
    }
}
