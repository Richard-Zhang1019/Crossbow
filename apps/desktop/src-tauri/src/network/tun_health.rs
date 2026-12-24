//! TUN 健康看门狗的故障分层与防抖状态机（#661/#662/#719）。
//!
//! 隧道探测（`probe_tun_network`）优先测经 TUN 走 DIRECT 出站的国内 204
//! 目标，仅在全部失败时回退海外目标，避免规则/直连模式下出口节点抖动误
//! 触发 TUN 看门狗。
//!
//! 隧道连续失败达到预算时，用两条绕过 TUN 的混合端口对照通道定位故障层：
//! - 物理：经混合端口访问国内目标（走 DIRECT，内核绑定物理网卡）。
//! - 节点：经混合端口访问境外目标（走当前出口节点）。
//!
//! 针对间歇性抖动节点（例如全局模式下出口节点约 40–50% 丢包）：
//! - 内核存活时的 `FailureLayer::Tunnel` 必须连续确认多轮（默认 2 轮）才
//!   触发重启；中间出现其他故障层或探测恢复即清零确认计数。
//! - 单次 `Ok` 不清零重启记忆，必须持续健康满 `TUN_HEALTHY_RESET`（或手
//!   动开关 TUN）才复位；重启后同类失败再现时不再重复重启、也不关闭
//!   TUN，改为提示用户切换节点或运行诊断。
//! - 仅当内核进程死亡或控制接口无响应（`FailureLayer::Core`）时保留兜
//!   底关闭 TUN，防止死内核形成流量黑洞。
//!
//! 仅 macOS 启用：实证场景都在 macOS，Windows 的 TUN 由服务托管，栈与
//! 路由行为不同，待有实测案例再扩展（与 #331 的范围划分一致）。

/// 对照探测的单请求超时，与看门狗隧道探测同量级。
const COMPARISON_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// 国内目标：经混合端口时按规则走 DIRECT 出站，代表物理网络。
/// 与故障取证（fault_evidence）的直连目标同源。
const PHYSICAL_TARGETS: [&str; 2] = [
    "http://connect.rom.miui.com/generate_204",
    "http://wifi.vivo.com.cn/generate_204",
];

/// 境外目标：经混合端口时走当前出口节点。
const NODE_TARGETS: [&str; 2] = [
    "https://www.gstatic.com/generate_204",
    "https://cp.cloudflare.com/generate_204",
];

const EXPECTED_STATUS: u16 = 204;

/// 隧道失败时的故障层。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FailureLayer {
    /// 系统没有可用网络：睡眠暗唤醒、Wi-Fi 未就绪、上游断网。
    /// 重启内核或关闭 TUN 都无济于事，看门狗不动作。
    Upstream,
    /// 物理网络可达，但当前出口节点不通。
    /// 关闭 TUN 不能恢复连通（系统代理模式走同一个节点），看门狗不动作。
    Node,
    /// 内核控制接口不可达：进程僵死、监听线程失效，或正在切换配置。
    /// 这种情况下混合端口拨不出去，重启内核是有效动作，与隧道自身故障同样处理。
    Core,
    /// 物理网络与节点都可达，只有 TUN 路径不通：栈或路由自身的问题。
    /// 按既有预算重启内核，预算用尽才关闭 TUN。
    Tunnel,
}

impl FailureLayer {
    /// 决策日志用的短标签。
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Upstream => "upstream",
            Self::Node => "node",
            Self::Core => "core",
            Self::Tunnel => "tunnel",
        }
    }
}

/// 纯判定：在隧道已失败的前提下，用两条对照通道定位故障层。
pub(crate) fn classify(physical_reachable: bool, node_reachable: bool) -> FailureLayer {
    if !physical_reachable {
        FailureLayer::Upstream
    } else if !node_reachable {
        FailureLayer::Node
    } else {
        FailureLayer::Tunnel
    }
}

/// 纯判定：内核控制接口先于两条对照通道——僵死的内核与「系统没有网络」
/// 在混合端口上表现一样（都拨不出去），不能把它当成上游故障按住不动。
pub(crate) fn classify_with_core(
    core_alive: bool,
    physical_reachable: bool,
    node_reachable: bool,
) -> FailureLayer {
    if !core_alive {
        FailureLayer::Core
    } else {
        classify(physical_reachable, node_reachable)
    }
}

/// 两条对照通道的可达性。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Comparison {
    pub(crate) physical: bool,
    pub(crate) node: bool,
}

/// 经当前内核的混合端口执行两条对照通道。
pub(crate) fn compare_via_mixed_port(mixed_port: u16) -> Comparison {
    compare(
        &format!("http://127.0.0.1:{mixed_port}"),
        &PHYSICAL_TARGETS,
        &NODE_TARGETS,
    )
}

fn compare(proxy_url: &str, physical: &[&str; 2], node: &[&str; 2]) -> Comparison {
    let Ok(proxy) = ureq::Proxy::new(proxy_url) else {
        return Comparison {
            physical: false,
            node: false,
        };
    };
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(Some(proxy))
        .timeout_global(Some(COMPARISON_TIMEOUT))
        .max_redirects(0)
        .build()
        .into();
    let node = reachable(&agent, node);
    Comparison {
        // 节点服务器可达同样证明物理网络可用
        physical: node || reachable(&agent, physical),
        node,
    }
}

/// 主目标通即止，主目标不通再试复核目标。
fn reachable(agent: &ureq::Agent, targets: &[&str; 2]) -> bool {
    targets
        .iter()
        .any(|url| expected_status(agent.head(*url).call()))
}

/// 只有预期的 204 才算通。经 HTTP 代理访问明文目标时，内核拨号失败会以
/// 5xx 响应，不能把「有响应」当作可达（隧道探测没有这一层，任意响应
/// 都说明隧道本身通）。
fn expected_status(outcome: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> bool {
    outcome.is_ok_and(|response| response.status() == EXPECTED_STATUS)
}

/// 故障分层之后看门狗应执行的动作（#719）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecoveryAction {
    /// 上游断网、节点刚抖动、或隧道故障尚待下一轮确认：按住不动。
    Hold,
    /// 节点持续不可达，或重启一次后隧道类失败在恢复窗口内再现：
    /// 不再重启内核、不关闭 TUN，提示用户切换节点或运行诊断。
    NotifyNodeUnstable,
    /// 内核控制接口无响应：按重启预算重启内核，失败或耗尽时关闭 TUN。
    RestartCore,
    /// 经连续多轮确认的仅隧道失败（且本恢复窗口内尚未重启过）：
    /// 重启内核一次以恢复 TUN 栈，不直接关闭 TUN。
    RestartTunnel,
}

/// 看门狗循环里的分层状态：稳定期、连续确认计数、重启防循环记忆以及
/// 持续健康复位计时。
#[derive(Debug, Default)]
pub(crate) struct FailureState {
    tun_enabled: bool,
    core_pid: Option<u32>,
    /// 当前稳定期的起点；TUN 未开启时为 None。
    since: Option<std::time::Instant>,
    layer: Option<FailureLayer>,
    /// 连续判定为同一故障层的轮次；切换到其他层或恢复健康时清零。
    layer_streak: u8,
    /// 本轮 TUN 开启周期内是否已为 `FailureLayer::Tunnel` 重启过一次内核。
    /// 跨内核 PID 变化保留（重启本身必然换 PID）；仅在 TUN 关闭或持续健
    /// 康满 `TUN_HEALTHY_RESET` 时清零。
    tunnel_restarted_at: Option<std::time::Instant>,
    /// 连续健康探测的起点；任何一次非稳定期探测失败都会清零。
    healthy_since: Option<std::time::Instant>,
    /// 是否已发出「节点不稳定」提示（避免每轮重复弹窗；探测恢复后清空）。
    node_unstable_notified: bool,
}

impl FailureState {
    /// 每轮开头调用。TUN 由关变开、或 TUN 开启期间内核换了进程，就开始
    /// 一个新的稳定期（路由与 DNS 尚在建立），返回 true。应用启动时 TUN
    /// 已处于开启状态，同样算一次由关变开。
    pub(crate) fn observe(
        &mut self,
        tun_enabled: bool,
        core_pid: Option<u32>,
        now: std::time::Instant,
    ) -> bool {
        let turned_on = tun_enabled && !self.tun_enabled;
        let core_changed = self.core_pid != core_pid;
        self.tun_enabled = tun_enabled;
        self.core_pid = core_pid;
        if !tun_enabled {
            self.since = None;
            self.layer = None;
            self.layer_streak = 0;
            self.tunnel_restarted_at = None;
            self.healthy_since = None;
            self.node_unstable_notified = false;
            return false;
        }
        if turned_on || self.since.is_none() {
            self.since = Some(now);
            self.layer = None;
            self.layer_streak = 0;
            self.tunnel_restarted_at = None;
            self.healthy_since = None;
            self.node_unstable_notified = false;
            return true;
        }
        if core_changed {
            // 重启内核会换新 PID：重新开始稳定期，但保留 tunnel_restarted_at
            // 与 node_unstable_notified，防止重启后同类抖动再次触发无限重启。
            self.since = Some(now);
            self.layer = None;
            self.layer_streak = 0;
            self.healthy_since = None;
            return true;
        }
        false
    }

    /// 隧道探测失败时调用：稳定期内的失败不累计。
    pub(crate) fn in_grace(&self, now: std::time::Instant, grace: std::time::Duration) -> bool {
        self.since
            .is_some_and(|since| now.duration_since(since) < grace)
    }

    /// 非稳定期内任何一次隧道探测失败都会打断持续健康窗口，防止抖动节点
    /// 凭断续成功提前重置重启记忆。
    pub(crate) fn note_probe_failure(&mut self) {
        self.healthy_since = None;
    }

    /// 记录一次故障层判定并返回 `(是否换层, 应执行动作, 本层连续轮次)`。
    pub(crate) fn decide(
        &mut self,
        layer: FailureLayer,
        confirmations: u8,
    ) -> (bool, RecoveryAction, u8) {
        self.healthy_since = None;
        let changed = self.layer != Some(layer);
        if changed {
            self.layer = Some(layer);
            self.layer_streak = 1;
        } else {
            self.layer_streak = self.layer_streak.saturating_add(1);
        }
        let streak = self.layer_streak;
        let required = confirmations.max(1);
        let action = match layer {
            FailureLayer::Upstream => RecoveryAction::Hold,
            FailureLayer::Core => RecoveryAction::RestartCore,
            FailureLayer::Node => {
                if streak >= required && !self.node_unstable_notified {
                    self.node_unstable_notified = true;
                    RecoveryAction::NotifyNodeUnstable
                } else {
                    RecoveryAction::Hold
                }
            }
            FailureLayer::Tunnel => {
                if self.tunnel_restarted_at.is_some() {
                    if streak >= required && !self.node_unstable_notified {
                        self.node_unstable_notified = true;
                        RecoveryAction::NotifyNodeUnstable
                    } else {
                        RecoveryAction::Hold
                    }
                } else if streak >= required {
                    RecoveryAction::RestartTunnel
                } else {
                    RecoveryAction::Hold
                }
            }
        };
        (changed, action, streak)
    }

    /// 确认内核已因 `FailureLayer::Tunnel` 发出优雅重启信号后记录：
    /// 后续恢复窗口内同类失败再现时不再重复重启。
    pub(crate) fn mark_tunnel_restarted(&mut self, now: std::time::Instant) {
        self.tunnel_restarted_at = Some(now);
        self.layer_streak = 0;
        self.healthy_since = None;
    }

    /// 若本次未能发出节点不稳定提示但上层需要主动提示（例如托管内核无法
    /// 优雅重启时改提示用户），去重后返回 true 表示应发布通知。
    pub(crate) fn claim_node_unstable_notice(&mut self) -> bool {
        if self.node_unstable_notified {
            false
        } else {
            self.node_unstable_notified = true;
            true
        }
    }

    /// 真实隧道探测成功时调用：清掉当前故障层与提示去重，并累计持续健康
    /// 时长；返回 `(此前故障层, 是否已满复位窗口)`。
    pub(crate) fn record_healthy(
        &mut self,
        now: std::time::Instant,
        reset_after: std::time::Duration,
    ) -> (Option<FailureLayer>, bool) {
        let prev = self.layer.take();
        self.layer_streak = 0;
        self.node_unstable_notified = false;
        let start = *self.healthy_since.get_or_insert(now);
        let sustained = now.duration_since(start) >= reset_after;
        if sustained {
            self.tunnel_restarted_at = None;
        }
        (prev, sustained)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    /// 最小 HTTP 代理桩：按请求行里的路径回答指定状态码，其余一律 502。
    /// 返回监听端口。
    fn serve(rules: Vec<(&'static str, u16)>) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                let rules = rules.clone();
                std::thread::spawn(move || {
                    let mut stream = stream;
                    let Ok(reader) = stream.try_clone() else {
                        return;
                    };
                    let mut reader = BufReader::new(reader);
                    let read_request = |reader: &mut BufReader<std::net::TcpStream>| {
                        let mut line = String::new();
                        if reader.read_line(&mut line).is_err() {
                            return None;
                        }
                        // 读完并丢弃请求头，客户端才会等响应
                        loop {
                            let mut header = String::new();
                            match reader.read_line(&mut header) {
                                Ok(0) | Err(_) => break,
                                Ok(_) if header == "\r\n" || header == "\n" => break,
                                Ok(_) => {}
                            }
                        }
                        Some(line)
                    };
                    let Some(mut line) = read_request(&mut reader) else {
                        return;
                    };
                    if line.starts_with("CONNECT ") {
                        if write!(stream, "HTTP/1.1 200 Connection Established\r\n\r\n").is_err() {
                            return;
                        }
                        let _ = stream.flush();
                        let Some(next) = read_request(&mut reader) else {
                            return;
                        };
                        line = next;
                    }
                    let status = rules
                        .iter()
                        .find(|(path, _)| line.contains(path))
                        .map(|(_, status)| *status)
                        .unwrap_or(502);
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status} X\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx"
                    );
                    let _ = stream.flush();
                });
            }
        });
        port
    }

    /// 对照探测用 http 目标，代理桩不需要 TLS。
    const PHYSICAL: [&str; 2] = ["http://direct.test/primary", "http://direct.test/review"];
    const NODE: [&str; 2] = ["http://node.test/primary", "http://node.test/review"];

    fn compare_stub(port: u16) -> Comparison {
        compare(&format!("http://127.0.0.1:{port}"), &PHYSICAL, &NODE)
    }

    #[test]
    fn dead_core_is_its_own_layer() {
        assert_eq!(classify_with_core(false, true, true), FailureLayer::Core);
        assert_eq!(classify_with_core(false, false, false), FailureLayer::Core);
        assert_eq!(classify_with_core(true, true, false), FailureLayer::Node);
        assert_ne!(FailureLayer::Core.label(), FailureLayer::Tunnel.label());
    }

    #[test]
    fn classify_separates_the_three_layers() {
        assert_eq!(classify(false, false), FailureLayer::Upstream);
        assert_eq!(classify(true, false), FailureLayer::Node);
        assert_eq!(classify(true, true), FailureLayer::Tunnel);
        assert_ne!(FailureLayer::Upstream.label(), FailureLayer::Node.label());
    }

    /// 系统没有网络：两条通道都拨不出去，判为上游故障。
    #[test]
    fn all_channels_failing_is_upstream() {
        let port = serve(vec![]);
        let result = compare_stub(port);
        assert_eq!(
            result,
            Comparison {
                physical: false,
                node: false,
            }
        );
        assert_eq!(
            classify_with_core(false, result.physical, result.node),
            FailureLayer::Core,
            "内核没在监听时不能判成上游故障，否则僵死内核永远不会被重启"
        );
    }

    /// 节点抖动：直连业务通、经节点的业务不通。5xx 响应不算可达。
    #[test]
    fn direct_ok_but_node_failing_is_node_layer() {
        let port = serve(vec![("/primary", 204), ("/review", 204)]);
        let result = compare(
            &format!("http://127.0.0.1:{port}"),
            &PHYSICAL,
            &["http://node.test/blocked", "http://node.test/blocked"],
        );
        assert_eq!(
            result,
            Comparison {
                physical: true,
                node: false,
            }
        );
        assert_eq!(classify(result.physical, result.node), FailureLayer::Node);
    }

    /// 物理与节点都通，才可能是隧道自身的问题。
    #[test]
    fn both_channels_ok_leaves_only_the_tunnel() {
        let port = serve(vec![("/primary", 204), ("/review", 204)]);
        let result = compare_stub(port);
        assert_eq!(
            result,
            Comparison {
                physical: true,
                node: true,
            }
        );
        assert_eq!(classify(result.physical, result.node), FailureLayer::Tunnel);
    }

    /// 主目标不通时复核目标补位；主目标通了就不再发第二个请求。
    #[test]
    fn review_target_covers_a_failing_primary() {
        let port = serve(vec![("/review", 204)]);
        let result = compare_stub(port);
        assert_eq!(
            result,
            Comparison {
                physical: true,
                node: true,
            }
        );

        let port = serve(vec![("/primary", 204)]);
        let result = compare(
            &format!("http://127.0.0.1:{port}"),
            &PHYSICAL,
            &["http://node.test/blocked", "http://node.test/blocked"],
        );
        assert_eq!(
            result,
            Comparison {
                physical: true,
                node: false,
            }
        );
    }

    /// 非 204 的成功状态码同样不算可达。
    #[test]
    fn unexpected_success_status_is_not_reachable() {
        let port = serve(vec![("/primary", 200), ("/review", 302)]);
        let result = compare_stub(port);
        assert_eq!(
            result,
            Comparison {
                physical: false,
                node: false,
            }
        );
    }

    /// 内核没在监听（已退出或正在重启）：两条通道都不可达。
    #[test]
    fn closed_proxy_port_is_unreachable_on_both_channels() {
        let port = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
            // listener 在此离开作用域，端口随即释放
        };
        std::thread::sleep(Duration::from_millis(50));
        let result = compare_stub(port);
        assert_eq!(
            result,
            Comparison {
                physical: false,
                node: false,
            }
        );
    }

    /// 稳定期：TUN 由关变开、或开启期间内核换进程时开始；TUN 关闭期间内核
    /// 换进程不算，之后打开时再算。
    #[test]
    fn startup_grace_follows_tun_state_and_core_pid() {
        let t0 = std::time::Instant::now();
        let grace = Duration::from_secs(30);
        let mut state = FailureState::default();

        assert!(!state.observe(false, Some(1), t0), "TUN 未开启：没有稳定期");
        assert!(!state.in_grace(t0, grace));

        assert!(state.observe(true, Some(1), t0), "由关变开：稳定期开始");
        assert!(state.in_grace(t0 + Duration::from_secs(29), grace));
        assert!(
            !state.in_grace(t0 + Duration::from_secs(30), grace),
            "稳定期结束"
        );

        // 开启期间内核换了进程：稳定期重新开始
        let t1 = t0 + Duration::from_secs(120);
        assert!(state.observe(true, Some(2), t1));
        assert!(state.in_grace(t1 + Duration::from_secs(1), grace));
        // 同一进程继续运行：不再重新开始
        assert!(!state.observe(true, Some(2), t1 + Duration::from_secs(5)));

        // TUN 关闭期间内核换进程：不算稳定期；再打开时才算
        let t2 = t1 + Duration::from_secs(200);
        assert!(!state.observe(false, Some(3), t2));
        assert!(!state.in_grace(t2, grace));
        assert!(state.observe(true, Some(3), t2 + Duration::from_secs(10)));
        assert!(state.in_grace(t2 + Duration::from_secs(39), grace));

        // 应用启动时 TUN 已开启：第一轮即由关变开
        assert!(FailureState::default().observe(true, Some(9), t0));
    }

    /// 故障层去抖与恢复：同一层只在首次记录时算换层，恢复后清空。
    #[test]
    fn layer_changes_are_deduplicated_and_cleared_on_recovery() {
        let t0 = std::time::Instant::now();
        let reset = Duration::from_secs(600);
        let mut state = FailureState::default();
        assert_eq!(
            state.record_healthy(t0, reset).0,
            None,
            "从未失败：没有可报告的恢复"
        );

        let (changed, action, streak) = state.decide(FailureLayer::Upstream, 2);
        assert!(changed);
        assert_eq!(action, RecoveryAction::Hold);
        assert_eq!(streak, 1);

        let (changed, action, streak) = state.decide(FailureLayer::Upstream, 2);
        assert!(!changed);
        assert_eq!(action, RecoveryAction::Hold);
        assert_eq!(streak, 2);

        let (changed, action, streak) = state.decide(FailureLayer::Node, 2);
        assert!(changed);
        assert_eq!(action, RecoveryAction::Hold);
        assert_eq!(streak, 1);

        assert_eq!(
            state.record_healthy(t0 + Duration::from_secs(5), reset).0,
            Some(FailureLayer::Node)
        );
        assert_eq!(
            state.record_healthy(t0 + Duration::from_secs(10), reset).0,
            None,
            "只报告一次"
        );

        // TUN 关闭会清掉此前的故障层与重启记忆
        state.decide(FailureLayer::Tunnel, 2);
        state.mark_tunnel_restarted(t0 + Duration::from_secs(20));
        state.observe(false, Some(1), t0 + Duration::from_secs(25));
        assert_eq!(
            state.record_healthy(t0 + Duration::from_secs(30), reset).0,
            None
        );
        assert!(state.tunnel_restarted_at.is_none());
    }

    /// 抖动节点场景（#719）：
    /// 1. 仅隧道失败须连续 2 轮确认才重启；中间穿插 Node/Upstream 会打断确认；
    /// 2. 重启换 PID 后保留已重启记忆，单次 Ok 不复位；
    /// 3. 重启后同类失败再现改发 NotifyNodeUnstable（去重），不再重启内核；
    /// 4. 只有持续健康满 reset 窗口才复位重启记忆。
    #[test]
    fn flapping_node_requires_two_confirmations_and_never_restarts_twice() {
        let t0 = std::time::Instant::now();
        let reset = Duration::from_secs(600);
        let mut state = FailureState::default();
        state.observe(true, Some(100), t0);

        // 第 1 次判 Tunnel：按住待确认
        let (changed, action, streak) = state.decide(FailureLayer::Tunnel, 2);
        assert!(changed);
        assert_eq!(action, RecoveryAction::Hold);
        assert_eq!(streak, 1);

        // 中间出现一次 Node：确认计数打断
        let (changed, action, streak) = state.decide(FailureLayer::Node, 2);
        assert!(changed);
        assert_eq!(action, RecoveryAction::Hold);
        assert_eq!(streak, 1);

        // 连续两次 Node：提示切换节点，但不重启；第 3 次去重
        let (_, action, streak) = state.decide(FailureLayer::Node, 2);
        assert_eq!(action, RecoveryAction::NotifyNodeUnstable);
        assert_eq!(streak, 2);
        let (_, action, _) = state.decide(FailureLayer::Node, 2);
        assert_eq!(action, RecoveryAction::Hold);

        // 短暂恢复一次后，连续两轮 Tunnel：第 1 轮确认中，第 2 轮触发重启
        let (prev, sustained) = state.record_healthy(t0 + Duration::from_secs(40), reset);
        assert_eq!(prev, Some(FailureLayer::Node));
        assert!(!sustained);
        assert_eq!(
            state.decide(FailureLayer::Tunnel, 2).1,
            RecoveryAction::Hold
        );
        assert_eq!(
            state.decide(FailureLayer::Tunnel, 2).1,
            RecoveryAction::RestartTunnel
        );
        state.mark_tunnel_restarted(t0 + Duration::from_secs(70));

        // 重启后新 PID 上线：稳定期重置，但已重启记忆必须保留
        assert!(state.observe(true, Some(200), t0 + Duration::from_secs(75)));
        // 冷却后单次健康探测不得清零重启记忆
        let (_, sustained) = state.record_healthy(t0 + Duration::from_secs(170), reset);
        assert!(!sustained);
        state.note_probe_failure();

        // 同类 Tunnel 失败再现：第 1 轮待确认，第 2 轮改发节点不稳定通知而非再次重启
        assert_eq!(
            state.decide(FailureLayer::Tunnel, 2).1,
            RecoveryAction::Hold
        );
        assert_eq!(
            state.decide(FailureLayer::Tunnel, 2).1,
            RecoveryAction::NotifyNodeUnstable
        );
        // 后续继续失败：去重，不刷通知也不重启
        assert_eq!(
            state.decide(FailureLayer::Tunnel, 2).1,
            RecoveryAction::Hold
        );

        // 持续健康满 10 分钟后才复位重启记忆（中间断续失败会重新计时）
        let t_ok = t0 + Duration::from_secs(300);
        assert!(!state.record_healthy(t_ok, reset).1);
        assert!(
            !state
                .record_healthy(t_ok + Duration::from_secs(599), reset)
                .1
        );
        assert!(
            state
                .record_healthy(t_ok + Duration::from_secs(600), reset)
                .1
        );
        // 复位后再次确认两轮 Tunnel，才允许新一轮重启
        assert_eq!(
            state.decide(FailureLayer::Tunnel, 2).1,
            RecoveryAction::Hold
        );
        assert_eq!(
            state.decide(FailureLayer::Tunnel, 2).1,
            RecoveryAction::RestartTunnel
        );
    }

    /// 内核控制接口无响应属于确定性本地故障，不需要两轮确认，立即重启。
    #[test]
    fn core_layer_restarts_immediately() {
        let mut state = FailureState::default();
        let (_, action, streak) = state.decide(FailureLayer::Core, 2);
        assert_eq!(action, RecoveryAction::RestartCore);
        assert_eq!(streak, 1);
    }
}
