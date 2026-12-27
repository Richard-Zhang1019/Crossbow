use super::*;

#[test]
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn probe_tun_targets_requires_204_and_falls_back_on_failure() {
    use std::io::{Read, Write};

    let spawn_status = |status_line: &'static str| {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/generate_204", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        (url, handle)
    };

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .timeout_global(Some(Duration::from_secs(2)))
        .max_redirects(0)
        .build()
        .into();

    // 200 / 302 门户劫持均不算通过，直到命中真正的 204 回退目标
    let (u200, h1) = spawn_status("200 OK");
    let (u302, h2) = spawn_status("302 Found\r\nLocation: http://127.0.0.1:1/");
    let (u204, h3) = spawn_status("204 No Content");
    assert!(probe_tun_targets(&agent, &[&u200, &u302, &u204]).is_ok());
    h1.join().unwrap();
    h2.join().unwrap();
    h3.join().unwrap();

    // 全部非 204 时必须判失败，防 captive portal 假绿
    let (u200b, h4) = spawn_status("200 OK");
    let (u502, h5) = spawn_status("502 Bad Gateway");
    let err = probe_tun_targets(&agent, &[&u200b, &u502]).unwrap_err();
    assert!(err.contains("502"), "got: {err}");
    h4.join().unwrap();
    h5.join().unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn tun_notices_distinguish_node_unstable_and_core_unresponsive() {
    let node = node_unstable_notice();
    assert_eq!(node.kind, notifications::Kind::Warning);
    assert_eq!(node.code, "tun.nodeUnstable");
    assert_eq!(node.source, "tun-health");
    assert_eq!(node.duration, Some(0));
    assert!(node
        .actions
        .iter()
        .any(|a| matches!(a, notifications::Action::Nodes)));
    assert!(node
        .actions
        .iter()
        .any(|a| matches!(a, notifications::Action::Diagnostics)));

    let core = tun_restart_notice(true);
    assert_eq!(core.code, "tun.coreUnresponsive");
    let tunnel = tun_restart_notice(false);
    assert_eq!(tunnel.code, "tun.wedgeRestart");
}

#[test]
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn probe_failures_are_classified_for_the_decision_log() {
    assert_eq!(probe_failure_class("Network Error: timed out"), "timeout");
    assert_eq!(
        probe_failure_class("Connection refused (os error 61)"),
        "refused"
    );
    assert_eq!(probe_failure_class("failed to resolve dns name"), "dns");
    assert_eq!(probe_failure_class("unexpected"), "other");
}

#[test]
fn batch_budget_covers_two_requests_but_stays_inside_visible_lifetime() {
    assert_eq!(speed_test_timeout(40), Duration::from_secs(76));
    assert_eq!(speed_test_timeout(70), Duration::from_secs(118));
    assert_eq!(speed_test_timeout(10000), Duration::from_secs(120));
}

/// 主测速循环结束（sender drop）或显式 send 时，看门狗必须在 200ms 内
/// 退出，而不是继续睡满整个 120s 预算。
#[test]
fn watchdog_exits_within_200ms_when_the_speed_test_finishes() {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let start = std::time::Instant::now();
    drop(tx);
    assert!(!wait_for_speed_test_completion(
        &rx,
        Duration::from_secs(120)
    ));
    assert!(
        start.elapsed() < Duration::from_millis(200),
        "sender drop 后看门狗应立即退出，实际 {:?}",
        start.elapsed()
    );

    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let sender = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        let _ = tx.send(());
    });
    let start = std::time::Instant::now();
    assert!(!wait_for_speed_test_completion(
        &rx,
        Duration::from_secs(120)
    ));
    assert!(
        start.elapsed() < Duration::from_millis(200),
        "显式信号后看门狗应立即退出，实际 {:?}",
        start.elapsed()
    );
    sender.join().unwrap();
}

/// 没有结束时看门狗仍按预算超时，恢复可点态的既有语义不变。
#[test]
fn watchdog_times_out_when_the_speed_test_is_still_running() {
    let (_tx, rx) = std::sync::mpsc::channel::<()>();
    let start = std::time::Instant::now();
    assert!(wait_for_speed_test_completion(
        &rx,
        Duration::from_millis(40)
    ));
    assert!(start.elapsed() >= Duration::from_millis(40));
}

#[test]
fn proxy_recovery_failure_notice_offers_retry_with_error_details() {
    let notice = sysproxy_recovery_failure_notice("authorization was cancelled".into());

    assert_eq!(notice.kind, notifications::Kind::Error);
    assert_eq!(notice.code, "sysproxy.restoreFailed");
    assert_eq!(notice.source, SYS_PROXY_RECOVERY_SOURCE);
    assert_eq!(notice.details, "authorization was cancelled");
    assert!(notice
        .actions
        .iter()
        .any(|action| { matches!(action, notifications::Action::RetrySystemProxy) }));
}

#[cfg(target_os = "macos")]
#[test]
fn only_a_complete_batch_of_timeouts_triggers_a_probe() {
    assert!(all_nodes_timed_out(3, 3));
    assert!(!all_nodes_timed_out(3, 2));
    assert!(!all_nodes_timed_out(3, 0));
    assert!(!all_nodes_timed_out(0, 0));
}

#[cfg(target_os = "macos")]
#[test]
fn baseline_messages_describe_evidence_or_tun_skip() {
    for (reachable, expected_code) in [
        (Some(false), "tray.baselineUnreachable"),
        (Some(true), "tray.baselineReachable"),
        (None, "tray.baselineTunActive"),
    ] {
        let (code, kind) = baseline_verdict(reachable);
        assert_eq!(code, expected_code);
        assert_eq!(
            matches!(kind, notifications::Kind::Warning),
            reachable == Some(false)
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn baseline_accepts_a_response_without_following_redirects() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut request = [0; 1024];
        assert!(stream.read(&mut request).unwrap() > 0);
        stream
            .write_all(b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
    });
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .timeout_connect(Some(Duration::from_secs(2)))
        .timeout_global(Some(Duration::from_secs(2)))
        .max_redirects(0)
        .build()
        .into();
    assert!(baseline_probe_one(&agent, &url));
    server.join().unwrap();
    assert!(!baseline_probe_one(&agent, &url));
}

#[test]
fn terminal_proxy_command_uses_configured_mixed_port() {
    let cmd = terminal_proxy_command(7897);
    assert!(cmd.contains("127.0.0.1:7897"));
    assert!(cmd.contains("socks5://127.0.0.1:7897"));
}

// ---- 托盘一级菜单的行结构（#789）----

fn menu_spec() -> TrayMenuSpec {
    TrayMenuSpec {
        lang: "zh".into(),
        system_proxy_supported: true,
        system_proxy_on: true,
        tun: Some(TunMenuState::Off),
        mode: "rule".into(),
        profiles: vec![
            TrayMenuProfile {
                id: "local".into(),
                name: "本地配置".into(),
            },
            TrayMenuProfile {
                id: "sub".into(),
                name: "示例订阅 A".into(),
            },
        ],
        active_profile: Some("sub".into()),
        update_label: None,
    }
}

fn menu_nodes() -> TrayMenuNodes {
    TrayMenuNodes {
        title: "节点：🇯🇵 | 日本 01".into(),
        testing: false,
        rows: vec![
            TrayMenuNode {
                name: "🇯🇵 | 日本 01".into(),
                label: "🇯🇵 | 日本 01".into(),
                selected: true,
            },
            TrayMenuNode {
                name: "🇭🇰 | 香港 01".into(),
                label: "🇭🇰 | 香港 01".into(),
                selected: false,
            },
        ],
    }
}

/// 一级菜单的小结：分隔线记 `None`，其余记 `(是否可点, 是否勾选, 标题)`。
type Row = Option<(bool, Option<bool>, String)>;

fn outline(entries: &[crate::tray::menu::Entry]) -> Vec<Row> {
    use crate::tray::menu::Entry;
    entries
        .iter()
        .map(|entry| match entry {
            Entry::Separator => None,
            Entry::Action {
                title,
                enabled,
                checked,
                ..
            } => Some((*enabled, *checked, title.clone())),
            Entry::Alternate { title, .. } | Entry::Submenu(title, _) => {
                Some((true, None, title.clone()))
            }
        })
        .collect()
}

#[test]
fn menu_rows_follow_takeover_choose_act_quit_without_a_disabled_placeholder() {
    use crate::tray::menu::Entry;
    let entries = build_menu_entries(&menu_spec(), Some(&menu_nodes()));
    let rows = outline(&entries);
    assert_eq!(
        rows,
        vec![
            Some((true, Some(true), "系统代理".into())),
            Some((true, Some(false), "TUN 模式".into())),
            None,
            Some((true, None, "模式：规则".into())),
            Some((true, None, "节点：🇯🇵 | 日本 01".into())),
            Some((true, None, "配置：示例订阅 A".into())),
            None,
            Some((true, None, "复制终端代理命令".into())),
            Some((true, None, "打开主界面".into())),
            None,
            Some((true, None, "退出".into())),
            Some((true, None, "退出（保留代理运行）".into())),
        ]
    );
    // 不再用禁用的菜单项充当标签。
    assert!(rows.iter().flatten().all(|row| row.0));
    // 默认退出是普通命令行；「保留代理运行」是它的变体，不是并列的第二条退出命令。
    assert!(matches!(
        &entries[10],
        Entry::Action {
            id,
            enabled: true,
            ..
        } if id == "quit"
    ));
    assert!(matches!(&entries[11], Entry::Alternate { id, .. } if id == "quit-light"));
}

#[test]
fn rows_that_do_not_apply_are_left_out_instead_of_shown_disabled() {
    let mut spec = menu_spec();
    // 系统代理不支持的平台上没有这一行；Windows / Linux 的托盘没有 TUN 开关。
    spec.system_proxy_supported = false;
    spec.tun = None;
    // 没有导入配置、没有新版本，也没有节点可列。
    spec.profiles.clear();
    spec.active_profile = None;
    assert_eq!(
        outline(&build_menu_entries(&spec, None)),
        vec![
            Some((true, None, "模式：规则".into())),
            None,
            Some((true, None, "复制终端代理命令".into())),
            Some((true, None, "打开主界面".into())),
            None,
            Some((true, None, "退出".into())),
            Some((true, None, "退出（保留代理运行）".into())),
        ]
    );
}

#[test]
fn platform_features_match_update_and_tun_support_across_desktop_platforms() {
    let macos = tray_platform_features("macos");
    assert!(macos.update_row);
    assert!(macos.tun_row);
    let windows = tray_platform_features("windows");
    assert!(windows.update_row, "Windows tray must expose tray-update");
    assert!(windows.tun_row, "Windows tray must expose toggle-tun");
    let linux = tray_platform_features("linux");
    assert!(!linux.update_row, "linux");
    assert!(linux.tun_row, "Linux tray must expose toggle-tun");
    let freebsd = tray_platform_features("freebsd");
    assert!(!freebsd.update_row, "freebsd");
    assert!(!freebsd.tun_row, "freebsd");

    let host = tray_platform_features(std::env::consts::OS);
    let caps = platform::capabilities();
    assert_eq!(host.tun_row, caps.tun);
    assert_eq!(host.update_row, caps.app_update);

    // Windows 形态：同时提供系统代理、TUN 开关与更新行。
    let mut win_spec = menu_spec();
    win_spec.tun = Some(TunMenuState::On);
    win_spec.update_label = Some("发现新版本 v0.15.8".into());
    let win_rows = outline(&build_menu_entries(&win_spec, None));
    assert_eq!(win_rows[1], Some((true, Some(true), "TUN 模式".into())));
    assert_eq!(
        win_rows
            .iter()
            .flatten()
            .filter(|row| row.2.starts_with("发现新版本"))
            .count(),
        1
    );

    // Linux 形态：无系统代理与更新行，保留 TUN 开关并准确反映内核未运行。
    let mut linux_spec = menu_spec();
    linux_spec.system_proxy_supported = false;
    linux_spec.tun = Some(TunMenuState::OnCoreStopped);
    linux_spec.update_label = None;
    let linux_entries = build_menu_entries(&linux_spec, None);
    let linux_rows = outline(&linux_entries);
    assert_eq!(
        linux_rows[0],
        Some((true, Some(true), "TUN 模式（内核未运行）".into()))
    );
    assert!(!linux_rows.iter().flatten().any(|row| row.2 == "系统代理"));
    assert!(!linux_rows
        .iter()
        .flatten()
        .any(|row| row.2.starts_with("发现新版本")));
}

#[test]
fn tun_menu_state_reflects_enabled_flag_and_core_status() {
    assert_eq!(
        tun_menu_state(false, &CoreStatus::Running),
        TunMenuState::Off
    );
    assert_eq!(
        tun_menu_state(false, &CoreStatus::Stopped),
        TunMenuState::Off
    );
    assert_eq!(tun_menu_state(true, &CoreStatus::Running), TunMenuState::On);
    for status in [
        CoreStatus::Stopped,
        CoreStatus::Starting,
        CoreStatus::Crashed("boom".into()),
    ] {
        assert_eq!(tun_menu_state(true, &status), TunMenuState::OnCoreStopped);
    }
}

#[test]
fn tun_row_stays_checked_and_says_when_the_core_is_not_running() {
    for (state, title, checked) in [
        (TunMenuState::Off, "TUN 模式", false),
        (TunMenuState::On, "TUN 模式", true),
        (TunMenuState::OnCoreStopped, "TUN 模式（内核未运行）", true),
    ] {
        let mut spec = menu_spec();
        spec.tun = Some(state);
        let rows = outline(&build_menu_entries(&spec, None));
        assert_eq!(rows[1], Some((true, Some(checked), title.into())));
    }
}

#[test]
fn mode_submenu_marks_only_the_current_mode() {
    use crate::tray::menu::Entry;
    for (mode, title, marked) in [
        ("rule", "模式：规则", 1),
        ("global", "模式：全局", 2),
        ("direct", "模式：直连", 0),
    ] {
        let mut spec = menu_spec();
        spec.mode = mode.into();
        let entries = build_menu_entries(&spec, None);
        assert_eq!(outline(&entries)[3], Some((true, None, title.into())));
        let Entry::Submenu(_, rows) = &entries[3] else {
            panic!("模式行应为子菜单");
        };
        let checked: Vec<bool> = outline(rows)
            .iter()
            .flatten()
            .map(|row| row.1 == Some(true))
            .collect();
        assert_eq!(checked, [marked == 0, marked == 1, marked == 2]);
    }
}

#[test]
fn update_row_leads_the_action_group_and_the_node_submenu_keeps_its_test_row() {
    use crate::tray::menu::Entry;
    let mut spec = menu_spec();
    spec.update_label = Some("发现新版本 v0.15.8".into());
    let mut nodes = menu_nodes();
    nodes.testing = true;
    let entries = build_menu_entries(&spec, Some(&nodes));
    assert_eq!(
        &outline(&entries)[7..10],
        &[
            Some((true, None, "发现新版本 v0.15.8".into())),
            Some((true, None, "复制终端代理命令".into())),
            Some((true, None, "打开主界面".into())),
        ]
    );
    let Entry::Submenu(_, rows) = &entries[4] else {
        panic!("节点行应为子菜单");
    };
    assert_eq!(
        outline(rows),
        vec![
            Some((true, None, "取消测速".into())),
            None,
            Some((true, Some(true), "🇯🇵 | 日本 01".into())),
            Some((true, Some(false), "🇭🇰 | 香港 01".into())),
        ]
    );
}

#[test]
fn english_rows_use_title_case_and_an_ascii_colon() {
    let mut spec = menu_spec();
    spec.lang = "en".into();
    spec.mode = "global".into();
    spec.tun = Some(TunMenuState::OnCoreStopped);
    let titles = outline(&build_menu_entries(&spec, None))
        .into_iter()
        .flatten()
        .map(|row| row.2)
        .collect::<Vec<_>>();
    // 配置名是数据，不翻译。
    assert_eq!(
        titles,
        [
            "System Proxy",
            "TUN Mode (Core Stopped)",
            "Mode: Global",
            "Profile: 示例订阅 A",
            "Copy Terminal Proxy Command",
            "Open Main Window",
            "Quit",
            "Quit (Keep Proxy Running)",
        ]
    );
}

#[test]
fn long_profile_name_is_clipped_in_the_root_row_and_kept_in_the_submenu() {
    use crate::tray::menu::Entry;
    let mut spec = menu_spec();
    let long = "很长的订阅名称".repeat(8);
    spec.profiles[1].name = long.clone();
    let entries = build_menu_entries(&spec, None);
    assert_eq!(
        outline(&entries)[4],
        Some((true, None, "配置：很长的订阅名称很长的…".into()))
    );
    let Entry::Submenu(_, rows) = &entries[4] else {
        panic!("配置行应为子菜单");
    };
    assert_eq!(outline(rows)[1], Some((true, Some(true), long)));
    // 当前配置指向不存在的配置时，标题退回光杆「配置」。
    spec.active_profile = Some("missing".into());
    assert_eq!(
        outline(&build_menu_entries(&spec, None))[4],
        Some((true, None, "配置".into()))
    );
}
