use super::*;

/// 开启位为 Yes 的无效端点不能被误认为已经关闭。
#[test]
fn enabled_invalid_endpoint_does_not_match_disabled_slot() {
    let invalid = "Enabled: Yes\nServer: \nPort: 0\n";
    assert!(parse_proxy_enabled(invalid));
    assert!(!NetworkSetup::slot_matches(invalid, &None));
    assert!(NetworkSetup::slot_matches(
        "Enabled: No\nServer: \nPort: 0\n",
        &None
    ));
}

/// 真实系统工具把部分错误写在 stdout，通知必须保留该原因。
#[test]
fn networksetup_stdout_error_is_preserved() {
    let error = NetworkSetup::run(&["-getwebproxy", "__crossbow_nonexistent_service__"])
        .expect_err("虚构服务应失败");
    assert!(error.contains("** Error:"), "{error}");
}

/// 引号、换行与 shell 元字符必须原样作为 argv 传递，不经由 shell 解析。
#[test]
fn networksetup_arguments_cannot_inject_shell_commands() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("injected");
    let injection = format!(
        "USB LAN's \"bridge\"\n$(touch '{}'); `touch '{}'`",
        marker.display(),
        marker.display()
    );
    let commands = NetworkSetup::enable_commands(&injection, 7897, &["*.local".into()]);
    assert_eq!(commands[0][1], injection);
    assert!(commands.last().unwrap().iter().any(|arg| arg == "*.local"));

    let echo_args = vec![injection.clone()];
    NetworkSetup::run_commands_until(
        &[("/bin/echo", echo_args.as_slice())],
        false,
        std::time::Duration::from_secs(5),
    )
    .unwrap();
    assert!(
        !marker.exists(),
        "arguments must never be evaluated by shell"
    );
}

/// 开启失败立即停止，恢复失败继续；两条路径都保留原退出码和原因。
#[test]
fn batch_stops_enable_but_continues_recovery_after_failure() {
    let first_args = vec![
        "-c".to_string(),
        "printf 'Command requires admin privileges'; exit 14".to_string(),
    ];
    let second_args = vec!["next-service".to_string()];
    let commands = [
        ("/bin/sh", first_args.as_slice()),
        ("/usr/bin/printf", second_args.as_slice()),
    ];
    for restoring in [false, true] {
        let error = NetworkSetup::run_commands_until(
            &commands,
            restoring,
            std::time::Duration::from_secs(5),
        )
        .expect_err("first command should fail");
        assert!(error.contains("14"), "{error}");
        assert!(
            error.contains("Command requires admin privileges"),
            "{error}"
        );
        assert_eq!(error.contains("next-service"), restoring, "{error}");
    }
}

/// 相同状态的回滚不应再次请求管理员权限或修改系统。
#[test]
fn restoring_unchanged_state_needs_no_authorization() {
    let services = NetworkSetup.list_services().unwrap();
    let snapshots = services
        .iter()
        .map(|service| {
            (
                service.clone(),
                NetworkSetup.service_snapshot(service).unwrap(),
            )
        })
        .collect();
    NetworkSetup.restore_services(&snapshots).unwrap();
}

/// 真实切换一次系统代理并还原（改动本机 networksetup 设置，测试结束即还原）。
/// 防护：若当前已有任何服务开启了代理（用户可能在用别的客户端），直接跳过。
#[test]
#[ignore = "touches real system proxy settings"]
fn live_networksetup_toggle_and_restore() {
    let services = NetworkSetup.list_services().unwrap();
    assert!(!services.is_empty(), "no network services found");
    let already_on = services.iter().any(|svc| {
        NetworkSetup::run(&["-getwebproxy", svc])
            .map(|out| parse_proxy_enabled(&out))
            .unwrap_or(false)
    });
    if already_on {
        eprintln!("skip: system proxy already in use by another client");
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let mgr = SysProxyManager::new(NetworkSetup, dir.path().join("journal.json"));
    mgr.enable(17899).unwrap();
    assert!(mgr.status().enabled);
    let out = NetworkSetup::run(&["-getwebproxy", &services[0]]).unwrap();
    assert!(parse_proxy_enabled(&out), "proxy should be enabled");

    mgr.disable().unwrap();
    let out = NetworkSetup::run(&["-getwebproxy", &services[0]]).unwrap();
    assert!(!parse_proxy_enabled(&out), "proxy should be restored");
}

/// 开启位为 Yes 的无效端点（Port: 0）在快速冲突检测里也必须视为活跃代理。
#[test]
fn invalid_enabled_endpoint_counts_as_active_slot_for_conflict_detection() {
    let invalid = "Enabled: Yes\nServer: \nPort: 0\n";
    assert!(NetworkSetup::parse_slot_active(invalid));
    assert_eq!(parse_endpoint(invalid), None);
    assert!(!NetworkSetup::parse_slot_active(
        "Enabled: No\nServer: \nPort: 0\n"
    ));
}

/// 回归（#739）：在真实 macOS NetworkSetup 下验证仅 PAC / 仅 WPAD 均可触发
/// `external_proxy_conflict_for_tun()` 并阻断后台无交互重建立，仅触碰非活跃
/// Thunderbolt Bridge 并在退出时恢复原状。
#[test]
#[ignore = "macOS 真实 NetworkSetup 非活跃服务实测 TUN PAC/WPAD 冲突检测"]
fn host_tun_external_proxy_conflict_detects_real_pac_and_wpad() {
    let target = "Thunderbolt Bridge";
    let bridge = std::process::Command::new("/sbin/ifconfig")
        .arg("bridge0")
        .output()
        .expect("ifconfig bridge0");
    assert!(bridge.status.success());
    assert!(
        String::from_utf8_lossy(&bridge.stdout).contains("status: inactive"),
        "safety abort: bridge0 is not inactive"
    );
    let default_route = std::process::Command::new("/sbin/route")
        .args(["-n", "get", "default"])
        .output()
        .expect("route get default");
    assert!(
        !String::from_utf8_lossy(&default_route.stdout).contains("interface: bridge0"),
        "safety abort: default route uses bridge0"
    );

    let services = NetworkSetup.list_services().unwrap();
    assert!(
        services.iter().any(|s| s == target),
        "Thunderbolt Bridge not found in {services:?}"
    );
    for svc in &services {
        if svc == target {
            continue;
        }
        assert!(
                !NetworkSetup.service_has_active_proxy(svc).unwrap(),
                "precondition failed: service {svc} already has active proxy settings; cannot isolate host test"
            );
    }

    let pre_wifi = NetworkSetup.service_snapshot("Wi-Fi").ok();
    let pre_scutil = std::process::Command::new("/usr/sbin/scutil")
        .arg("--proxy")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap();

    struct RestoreGuard {
        service: &'static str,
        snapshot: ServiceSnapshot,
        auto_proxy_raw: String,
        auto_discovery_raw: String,
    }
    impl Drop for RestoreGuard {
        fn drop(&mut self) {
            let _ = std::process::Command::new("/usr/sbin/networksetup")
                .args(["-setautoproxystate", self.service, "off"])
                .output();
            let _ = std::process::Command::new("/usr/sbin/networksetup")
                .args(["-setproxyautodiscovery", self.service, "off"])
                .output();
            let _ = NetworkSetup.restore_service_unattended(self.service, &self.snapshot);
            if let Some(url) = self
                .auto_proxy_raw
                .lines()
                .find_map(|l| l.trim().strip_prefix("URL:"))
                .map(str::trim)
                .filter(|u| !u.is_empty() && *u != "(null)")
            {
                let _ = std::process::Command::new("/usr/sbin/networksetup")
                    .args(["-setautoproxyurl", self.service, url])
                    .output();
                let state = if parse_proxy_enabled(&self.auto_proxy_raw) {
                    "on"
                } else {
                    "off"
                };
                let _ = std::process::Command::new("/usr/sbin/networksetup")
                    .args(["-setautoproxystate", self.service, state])
                    .output();
            } else {
                let _ = std::process::Command::new("/usr/sbin/networksetup")
                    .args(["-setautoproxyurl", self.service, " "])
                    .output();
                let _ = std::process::Command::new("/usr/sbin/networksetup")
                    .args(["-setautoproxystate", self.service, "off"])
                    .output();
            }
            if self
                .auto_discovery_raw
                .lines()
                .any(|l| l.trim() == "Auto Proxy Discovery: On")
            {
                let _ = std::process::Command::new("/usr/sbin/networksetup")
                    .args(["-setproxyautodiscovery", self.service, "on"])
                    .output();
            }
        }
    }

    let pre_target = NetworkSetup.service_snapshot(target).unwrap();
    let pre_auto_raw = NetworkSetup::run(&["-getautoproxyurl", target]).unwrap();
    let pre_disc_raw = NetworkSetup::run(&["-getproxyautodiscovery", target]).unwrap();
    let guard = RestoreGuard {
        service: target,
        snapshot: pre_target.clone(),
        auto_proxy_raw: pre_auto_raw.clone(),
        auto_discovery_raw: pre_disc_raw.clone(),
    };

    let dir = tempfile::tempdir().unwrap();
    let mgr = SysProxyManager::new(NetworkSetup, dir.path().join("journal.json"));

    // 暂时关闭 Thunderbolt Bridge 手动槽位及可能存在的 PAC/WPAD 以测纯 PAC / 纯 WPAD
    NetworkSetup.disable_service_unattended(target).unwrap();
    assert!(std::process::Command::new("/usr/sbin/networksetup")
        .args(["-setautoproxystate", target, "off"])
        .status()
        .unwrap()
        .success());
    assert!(std::process::Command::new("/usr/sbin/networksetup")
        .args(["-setproxyautodiscovery", target, "off"])
        .status()
        .unwrap()
        .success());
    assert!(!mgr.external_proxy_conflict_for_tun());
    assert!(mgr.ensure_unattended_tun_rebuild().is_ok());

    // 1) 仅 PAC
    let out = std::process::Command::new("/usr/sbin/networksetup")
        .args([
            "-setautoproxyurl",
            target,
            "http://127.0.0.1:18080/proxy.pac",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(mgr.external_proxy_conflict_for_tun());
    assert!(mgr.ensure_unattended_tun_rebuild().is_err());

    let out = std::process::Command::new("/usr/sbin/networksetup")
        .args(["-setautoproxystate", target, "off"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(!mgr.external_proxy_conflict_for_tun());

    // 2) 仅 WPAD
    let out = std::process::Command::new("/usr/sbin/networksetup")
        .args(["-setproxyautodiscovery", target, "on"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(mgr.external_proxy_conflict_for_tun());
    assert!(mgr.ensure_unattended_tun_rebuild().is_err());

    let out = std::process::Command::new("/usr/sbin/networksetup")
        .args(["-setproxyautodiscovery", target, "off"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(!mgr.external_proxy_conflict_for_tun());

    drop(guard);
    if let Some(pre_wifi) = pre_wifi {
        assert_eq!(NetworkSetup.service_snapshot("Wi-Fi").unwrap(), pre_wifi);
    }
    let post_scutil = std::process::Command::new("/usr/sbin/scutil")
        .arg("--proxy")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap();
    assert_eq!(post_scutil, pre_scutil);
    let post_target = NetworkSetup.service_snapshot(target).unwrap();
    assert_eq!(post_target, pre_target);
    assert_eq!(
        NetworkSetup::run(&["-getproxyautodiscovery", target]).unwrap(),
        pre_disc_raw
    );
    let post_auto_raw = NetworkSetup::run(&["-getautoproxyurl", target]).unwrap();
    assert_eq!(
        parse_proxy_enabled(&post_auto_raw),
        parse_proxy_enabled(&pre_auto_raw)
    );
    assert_eq!(
        NetworkSetup
            .uses_automatic_proxy(target, &post_target)
            .unwrap(),
        NetworkSetup
            .uses_automatic_proxy(target, &pre_target)
            .unwrap()
    );
    println!("[HOST #739 sysproxy] PAC & WPAD conflict detection verified on real NetworkSetup; host state unchanged");
}
