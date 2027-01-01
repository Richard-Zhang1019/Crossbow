use std::path::Path;

use super::auth::*;
use super::routes::*;
use super::*;

/// #136：netstat -f inet6 解析——fe80/utun 噪音不算原生 v6；
/// 经物理口的 default（fe80 网关或全局网关）算；空表不算；
/// 残行（列数不足）不 panic 也不误判。
/// #154：接管漂移解析——分片/完整 default 经 utun 即捕获在位；
/// 只有 fe80/物理口路由 = 漂移；scutil 输出含 198.18.0.x = DNS 接管。
#[test]
fn capture_route_detection() {
    let captured = concat!(
        "Routing tables\n",
        "Destination Gateway Flags Netif Expire\n",
        "default 192.168.31.1 UGScg en0\n",
        "default link#24 UCSIg utun8\n",
        "0/1 198.18.0.1 UGScg utun4\n",
        "128.0/1 198.18.0.1 UGScg utun4\n",
    );
    let lost_with_ifscope = concat!(
        "Routing tables\n",
        "Destination Gateway Flags Netif Expire\n",
        "default 192.168.31.1 UGScg en0\n",
        "default link#24 UCSIg utun8\n",
    );
    assert!(capture_route_present_in(captured));
    assert!(!capture_route_present_in(lost_with_ifscope));
}

#[test]
fn native_v6_default_needs_physical_default_route() {
    let noise = concat!(
        "Internet6 Destination Gateway Flags Netif Expire\n",
        "default fe80::%utun0 UGcIg utun0\n",
        "default fe80::%utun1 UGcIg utun1\n",
        "::/1 fdfe:dcba:9876::1 UGScg utun4\n",
        "8000::/1 fdfe:dcba:9876::1 UGScg utun4\n",
    );
    assert!(!native_v6_default(noise));
    assert!(native_v6_default(&format!(
        "{noise}default fe80::1@en0 UGcI en0\n"
    )));
    assert!(native_v6_default(&format!(
        "{noise}default 2408:80f1:21:c07f::1 UGSc en0\n"
    )));
    assert!(!native_v6_default(""));
    assert!(!native_v6_default("default fe80::1@en0\n"));
}

#[test]
fn detects_mihomo_default_route_shards() {
    for route in [
        "0/1", "1", "2/7", "4/6", "8/5", "16/4", "32/3", "64/2", "128.0/1",
    ] {
        assert!(is_default_route(route), "missing {route}");
    }
}

#[test]
fn ignores_private_lan_routes() {
    assert!(!is_default_route("192.168.0/16"));
    assert!(!is_default_route("192.168.31"));
}

/// 回归（#738）：Tailscale 纯组网的 IFSCOPE(I) 路由不阻断 TUN 启动且不掩盖漂移，
/// 非 scoped 的外部全流量 utun 路由仍精准报错。
#[test]
fn ifscope_utun_default_route_does_not_block_tun_startup() {
    let tailscale_mesh = parse_ipv4_routes(concat!(
        "Destination        Gateway            Flags               Netif Expire\n",
        "default            192.168.2.1        UGScg                 en0\n",
        "default            link#24            UCSIg               utun8\n",
        "100.100.100.100/32 link#24            UCS                 utun8\n",
    ));
    let prev = ensure_route_available_in(&tailscale_mesh).expect("IFSCOPE utun8 must not block");
    assert!(prev.is_empty());

    let exit_node = parse_ipv4_routes(concat!(
        "default            192.168.2.1        UGScg                 en0\n",
        "default            100.64.0.1         UGScg               utun8\n",
    ));
    let err = ensure_route_available_in(&exit_node).unwrap_err();
    assert!(err.contains("utun8"), "{err}");

    let split_tunnel = parse_ipv4_routes("1 198.18.0.1 UGSc utun4\n");
    let err = ensure_route_available_in(&split_tunnel).unwrap_err();
    assert!(err.contains("utun4"), "{err}");
}

/// 回归（#738）：wait_tun_listener 等待期间 Tailscale 动态生成主机路由或 IFSCOPE 路由，
/// 不得误判 Crossbow TUN 已就绪；只有出现全局 utun 默认/分片路由才算就绪。
#[test]
fn tailscale_dynamic_host_route_does_not_satisfy_wait_tun_listener() {
    let before = parse_ipv4_routes(concat!(
        "Destination        Gateway            Flags               Netif Expire\n",
        "default            192.168.2.1        UGScg                 en0\n",
        "default            link#24            UCSIg               utun8\n",
    ));
    let previous = ensure_route_available_in(&before).unwrap();
    assert!(previous.is_empty());

    let tailscale_dynamic = parse_ipv4_routes(concat!(
        "Destination        Gateway            Flags               Netif Expire\n",
        "default            192.168.2.1        UGScg                 en0\n",
        "default            link#24            UCSIg               utun8\n",
        "100.100.100.100    link#24            UHWIi               utun8\n",
        "100.117.232.50/32  link#24            UCS                 utun8\n",
    ));
    assert!(global_tunnel_default_routes_in(&tailscale_dynamic)
        .difference(&previous)
        .next()
        .is_none());

    let mut with_crossbow_capture = tailscale_dynamic;
    with_crossbow_capture.extend(parse_ipv4_routes(
        "0/1 198.18.0.1 UGSc utun7\n1 198.18.0.1 UGSc utun7\n",
    ));
    let added: Vec<_> = global_tunnel_default_routes_in(&with_crossbow_capture)
        .difference(&previous)
        .cloned()
        .collect();
    assert!(!added.is_empty());
    assert!(added.iter().all(|(_, iface)| iface == "utun7"));
}

#[test]
#[ignore = "依赖宿主机实时 netstat 路由表验证 Tailscale IFSCOPE 不阻塞 TUN 且不掩盖漂移"]
fn host_ifscope_utun_allows_tun_startup_and_does_not_mask_drift() {
    let output = std::process::Command::new("/usr/sbin/netstat")
        .args(["-rn", "-f", "inet"])
        .output()
        .expect("netstat -rn -f inet");
    assert!(output.status.success());
    let table = String::from_utf8_lossy(&output.stdout);
    let routes = parse_ipv4_routes(&table);
    let ifscope_count = routes
        .iter()
        .filter(|r| {
            is_default_route(&r.destination)
                && r.flags.contains('I')
                && r.interface.starts_with("utun")
        })
        .count();
    assert!(
        ifscope_count > 0,
        "expected at least one IFSCOPE(I) utun default route sample on host"
    );
    let own_utun = routes
        .iter()
        .find(|r| r.destination == "1" && r.interface.starts_with("utun"))
        .map(|r| r.interface.clone());
    let without_own: Vec<_> = routes
        .iter()
        .filter(|r| Some(&r.interface) != own_utun.as_ref())
        .cloned()
        .collect();
    let prev = ensure_route_available_in(&without_own)
        .expect("Tailscale IFSCOPE routes must allow TUN startup/re-establish");
    assert!(prev.is_empty());
    assert!(!without_own.iter().any(is_global_tunnel_default));
    if own_utun.is_some() {
        assert!(capture_route_present_in(&table));
    }
    println!(
        "[HOST #738 tun] own_utun={own_utun:?}, ifscope_utun_count={ifscope_count}, capture_routes_without_own={}",
        prev.len()
    );
}

/// 回归（实测踩坑）：en0 上的正常网关默认路由不是"其他隧道"，
/// 小写 i（RTF_IFREF）不同于大写 I（RTF_IFSCOPE）。
#[test]
fn physical_default_route_is_not_a_conflict() {
    let ok = parse_ipv4_routes(concat!(
        "default 192.168.31.1 UGScg en0\n",
        "128.0/1 192.168.31.1 UGSc en0\n",
        "default link#24 UCSIg utun8\n",
    ));
    assert!(ensure_route_available_in(&ok).is_ok());

    for line in [
        "default 198.18.0.1 UGSc utun7\n",
        "128.0/1 198.18.0.1 UGSc utun1024\n",
        "default 100.64.0.1 UGScig utun8\n",
    ] {
        let routes = parse_ipv4_routes(line);
        assert!(ensure_route_available_in(&routes).is_err(), "{line}");
    }
}

#[test]
fn managed_tun_config_requires_gvisor_auto_route_and_sniffer() {
    let valid = "mixed-port: 7897\ntun:\n  enable: true\n  stack: gvisor\n  auto-route: true\n  dns-mode: native\ndns:\n  enable: true\n  enhanced-mode: fake-ip\nsniffer:\n  enable: true\n";
    assert!(has_managed_tun_config(valid));

    let no_sniffer =
        "mixed-port: 7897\ntun:\n  enable: true\n  stack: gvisor\n  auto-route: true\n  dns-mode: native\ndns:\n  enable: true\n  enhanced-mode: fake-ip\n";
    assert!(!has_managed_tun_config(no_sniffer));

    let disabled_sniffer = "mixed-port: 7897\ntun:\n  enable: true\n  stack: gvisor\n  auto-route: true\n  dns-mode: native\ndns:\n  enable: true\n  enhanced-mode: fake-ip\nsniffer:\n  enable: false\n";
    assert!(!has_managed_tun_config(disabled_sniffer));

    let missing_dns_mode = "mixed-port: 7897\ntun:\n  enable: true\n  stack: gvisor\n  auto-route: true\ndns:\n  enable: true\n  enhanced-mode: fake-ip\nsniffer:\n  enable: true\n";
    assert!(!has_managed_tun_config(missing_dns_mode));

    let wrong_enhanced_mode = "mixed-port: 7897\ntun:\n  enable: true\n  stack: gvisor\n  auto-route: true\n  dns-mode: native\ndns:\n  enable: true\n  enhanced-mode: redir-host\nsniffer:\n  enable: true\n";
    assert!(!has_managed_tun_config(wrong_enhanced_mode));

    let wrong_stack = "mixed-port: 7897\ntun:\n  enable: true\n  stack: system\n  auto-route: true\n  dns-mode: native\ndns:\n  enable: true\n  enhanced-mode: fake-ip\nsniffer:\n  enable: true\n";
    assert!(!has_managed_tun_config(wrong_stack));
}

#[test]
fn set_yaml_tun_enable_flips_flag_and_preserves_managed_fields() {
    let initial = "mixed-port: 7897\ntun:\n  enable: true\n  stack: gvisor\n  auto-route: true\n  dns-mode: native\ndns:\n  enable: true\n  enhanced-mode: fake-ip\nsniffer:\n  enable: true\n";
    let disabled = set_yaml_tun_enable(initial, false).unwrap();
    assert!(has_managed_tun_config(&disabled));
    let parsed_disabled: serde_yaml::Value = serde_yaml::from_str(&disabled).unwrap();
    assert_eq!(parsed_disabled["tun"]["enable"].as_bool(), Some(false));

    let re_enabled = set_yaml_tun_enable(&disabled, true).unwrap();
    assert!(has_managed_tun_config(&re_enabled));
    let parsed_enabled: serde_yaml::Value = serde_yaml::from_str(&re_enabled).unwrap();
    assert_eq!(parsed_enabled["tun"]["enable"].as_bool(), Some(true));
}

#[test]
fn tun_hot_toggle_does_not_leave_privileged_core_running_with_tun_disabled() {
    assert!(!may_hot_toggle_tun(false, true, true));
    assert!(!may_hot_toggle_tun(false, true, false));
    assert!(may_hot_toggle_tun(false, false, false));
    assert!(!may_hot_toggle_tun(true, true, false));
    assert!(may_hot_toggle_tun(true, true, true));
}

#[test]
fn root_setuid_mode_requires_root_regular_non_world_executable_file() {
    assert!(is_root_setuid_mode(false, true, 0, 20, 20, 0o104750));
    assert!(is_root_setuid_mode(false, true, 0, 20, 20, 0o104550));
    for (is_symlink, is_file, uid, gid, expected_gid, mode) in [
        (false, true, 501, 20, 20, 0o104750),
        (false, true, 0, 0, 20, 0o104750),
        (true, false, 0, 20, 20, 0o124750),
        (false, false, 0, 20, 20, 0o044750),
        (false, true, 0, 20, 20, 0o104755),
        (false, true, 0, 20, 20, 0o104770),
        (false, true, 0, 20, 20, 0o104775),
        (false, true, 0, 20, 20, 0o104711),
        (false, true, 0, 20, 20, 0o100750),
        (false, true, 0, 20, 20, 0o104640),
        (false, true, 0, 20, 20, 0o106750),
        (false, true, 0, 20, 20, 0o105750),
    ] {
        assert!(
            !is_root_setuid_mode(is_symlink, is_file, uid, gid, expected_gid, mode),
            "unexpectedly accepted symlink={is_symlink} file={is_file} uid={uid} gid={gid} expected_gid={expected_gid} mode={mode:#o}"
        );
    }
}

#[test]
fn is_setuid_rejects_non_root_setuid_symlinks_and_world_executable_system_binaries() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let own_setuid = dir.path().join("mihomo");
    std::fs::write(&own_setuid, b"fixture").unwrap();
    std::fs::set_permissions(&own_setuid, std::fs::Permissions::from_mode(0o4750)).unwrap();
    assert!(!is_setuid(&own_setuid));

    let sudo_path = Path::new("/usr/bin/sudo");
    assert!(!is_setuid(sudo_path));

    let link = dir.path().join("mihomo-link");
    std::os::unix::fs::symlink(sudo_path, &link).unwrap();
    assert!(!is_setuid(&link));
}

#[test]
fn authorized_copy_exists_rejects_symlinks_loose_dirs_and_non_root_copies() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let app_root = dir.path().join("Crossbow");
    let core_dir = app_root.join("core");
    let user_dir = core_dir.join(current_uid().to_string());
    let version_dir = user_dir.join("v1");
    std::fs::create_dir_all(&version_dir).unwrap();
    std::fs::set_permissions(&app_root, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&core_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&user_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(&version_dir, std::fs::Permissions::from_mode(0o750)).unwrap();
    let copy = version_dir.join("mihomo");
    std::fs::write(&copy, b"core").unwrap();
    std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o4750)).unwrap();

    // Non-root owner fails root check (expected_uid = 0) even with valid 04750 mode.
    assert!(!authorized_copy_exists_in(
        &app_root,
        &core_dir,
        0,
        current_gid(),
        "mihomo"
    ));

    // Symlink inside version dir -> /usr/bin/sudo is rejected.
    std::fs::remove_file(&copy).unwrap();
    std::os::unix::fs::symlink("/usr/bin/sudo", &copy).unwrap();
    assert!(!authorized_copy_exists_in(
        &app_root,
        &core_dir,
        current_uid(),
        current_gid(),
        "mihomo"
    ));

    // Loose per-account permissions are rejected.
    std::fs::set_permissions(&user_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!authorized_copy_exists_in(
        &app_root,
        &core_dir,
        current_uid(),
        current_gid(),
        "mihomo"
    ));

    // Symlinked core_dir is rejected.
    std::fs::remove_dir_all(&core_dir).unwrap();
    let real_outside = dir.path().join("outside");
    std::fs::create_dir(&real_outside).unwrap();
    std::os::unix::fs::symlink(&real_outside, &core_dir).unwrap();
    assert!(!authorized_copy_exists_in(
        &app_root,
        &core_dir,
        current_uid(),
        current_gid(),
        "mihomo"
    ));
}

#[test]
fn sha256_file_nofollow_hashes_regular_file_and_rejects_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let regular = dir.path().join("mihomo");
    std::fs::write(&regular, b"crossbow-core-bytes").unwrap();
    let digest = sha256_file_nofollow(&regular).unwrap();
    assert_eq!(digest.len(), 64);
    assert!(validate_sha256_hex(&digest).is_ok());

    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&regular, &link).unwrap();
    assert!(sha256_file_nofollow(&link).is_err());

    let empty = dir.path().join("empty");
    std::fs::write(&empty, b"").unwrap();
    assert!(sha256_file_nofollow(&empty).is_err());
}

#[test]
fn authorize_script_escapes_special_paths_and_compiles_with_osacompile() {
    let dir = tempfile::tempdir().unwrap();
    let weird_dir = dir.path().join("u's\"e\\r $(touch pwned) `id` ; 中文");
    let src = weird_dir.join("bin/mihomo");
    let app_root = weird_dir.join("Crossbow");
    let core_dir = app_root.join("core");
    let ver_dir = core_dir.join(current_uid().to_string()).join("v1_19_32");
    let target = ver_dir.join("mihomo");
    let digest = "a".repeat(64);

    let shell_script = build_authorize_script(
        &src,
        &app_root,
        &core_dir,
        &ver_dir,
        &target,
        &digest,
        current_gid(),
    )
    .unwrap();
    let applescript = crate::engine::manager::privileged_shell_script(&shell_script);

    let compiled = dir.path().join("auth.scpt");
    let compile_out = std::process::Command::new("/usr/bin/osacompile")
        .args(["-e", &applescript, "-o"])
        .arg(&compiled)
        .output()
        .unwrap();
    assert!(
        compile_out.status.success(),
        "osacompile failed: {}",
        String::from_utf8_lossy(&compile_out.stderr)
    );

    let eval_expr = format!(
        "return \"{}\"",
        crate::engine::manager::escape_applescript_string(&shell_script)
    );
    let eval_out = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", &eval_expr])
        .output()
        .unwrap();
    assert!(
        eval_out.status.success(),
        "osascript eval failed: {}",
        String::from_utf8_lossy(&eval_out.stderr)
    );
    let returned = String::from_utf8_lossy(&eval_out.stdout);
    assert_eq!(returned.trim_end_matches('\n'), shell_script);

    let revoke_script = build_revoke_script(&app_root, &core_dir).unwrap();
    let revoke_applescript = crate::engine::manager::privileged_shell_script(&revoke_script);
    let revoke_out = std::process::Command::new("/usr/bin/osacompile")
        .args(["-e", &revoke_applescript, "-o"])
        .arg(dir.path().join("revoke.scpt"))
        .output()
        .unwrap();
    assert!(revoke_out.status.success());

    assert!(build_authorize_script(
        Path::new("/tmp/bad\nline"),
        &app_root,
        &core_dir,
        &ver_dir,
        &target,
        &digest,
        20
    )
    .is_err());
    assert!(build_authorize_script(
        Path::new("relative/mihomo"),
        &app_root,
        &core_dir,
        &ver_dir,
        &target,
        &digest,
        20
    )
    .is_err());
    assert!(
        build_authorize_script(&src, &app_root, &core_dir, &ver_dir, &target, "not-hex", 20)
            .is_err()
    );
    assert!(build_authorize_script(
        &src,
        &app_root,
        Path::new("/tmp/wrong-core"),
        &ver_dir,
        &target,
        &digest,
        20
    )
    .is_err());
}

#[test]
fn authorize_and_revoke_scripts_enforce_root_dir_staging_sha256_and_symlinks_under_real_sh() {
    use std::os::unix::fs::PermissionsExt;
    let base = tempfile::tempdir().unwrap();
    let pwned = base.path().join("pwned");
    let weird_name = format!(
        "dir'\"\\ space $(touch {}) `echo pwn` ; end",
        pwned.display()
    );
    let root_space = base.path().join(weird_name);
    std::fs::create_dir_all(root_space.join("src")).unwrap();
    let src = root_space.join("src/mihomo");
    std::fs::write(&src, b"real-mihomo-payload").unwrap();
    let digest = sha256_file_nofollow(&src).unwrap();

    let app_root = root_space.join("Crossbow");
    let core_dir = app_root.join("core");
    let user_dir = core_dir.join(current_uid().to_string());
    let version_dir = user_dir.join("v1_19_32");
    let target = version_dir.join("mihomo");

    let uid = current_uid();
    let gid = current_gid();

    // Production script strictly uses root uid 0 and 4750 setuid.
    let prod_script = build_authorize_script(
        &src,
        &app_root,
        &core_dir,
        &version_dir,
        &target,
        &digest,
        gid,
    )
    .unwrap();
    assert!(prod_script.contains("root_uid=0"));
    assert!(prod_script.contains("/usr/bin/mktemp -d \"$user_dir/.stage.XXXXXX\""));
    assert!(prod_script.contains("/bin/chmod -N \"$stage/core\""));
    assert!(prod_script.contains("/usr/sbin/chown -- \"0:$owner_gid\" \"$stage/core\""));
    assert!(prod_script.contains("/bin/chmod -- 4750 \"$stage/core\""));

    let valid_script = build_authorize_script_for_uid(
        &src,
        &app_root,
        &core_dir,
        &version_dir,
        &target,
        &digest,
        uid,
        gid,
    )
    .unwrap();

    // A root-owned parent is insufficient if group members can change entries.
    std::fs::set_permissions(&root_space, std::fs::Permissions::from_mode(0o775)).unwrap();
    assert!(!std::process::Command::new("/bin/sh")
        .args(["-c", &valid_script])
        .output()
        .unwrap()
        .status
        .success());
    assert!(!app_root.exists());
    std::fs::set_permissions(&root_space, std::fs::Permissions::from_mode(0o755)).unwrap();

    // 1. Fresh install creates root hierarchy, stages inside core_dir, checks SHA-256, and writes binary.
    let res = std::process::Command::new("/bin/sh")
        .env("PERL5OPT", "-e'die \"poisoned\"'")
        .args(["-c", &valid_script])
        .output()
        .unwrap();
    assert!(
        res.status.success(),
        "staging sh failed: {}",
        String::from_utf8_lossy(&res.stderr)
    );
    assert!(!pwned.exists(), "shell injection executed!");
    assert_eq!(std::fs::read(&target).unwrap(), b"real-mihomo-payload");
    assert!(is_owned_dir_mode(&app_root, uid, None, 0o755));
    assert!(is_owned_dir_mode(&core_dir, uid, None, 0o755));
    assert!(is_owned_dir_mode(&user_dir, uid, None, 0o700));
    let acl = std::process::Command::new("/bin/ls")
        .arg("-lde")
        .arg(&user_dir)
        .output()
        .unwrap();
    let acl_text = String::from_utf8_lossy(&acl.stdout);
    let entries: Vec<_> = acl_text.lines().skip(1).collect();
    assert_eq!(entries.len(), 1, "{acl_text}");
    assert!(
        entries[0].contains("user:") && entries[0].ends_with("allow list,search"),
        "{acl_text}"
    );
    assert!(is_owned_dir_mode(&version_dir, uid, None, 0o750));
    assert_eq!(
        std::fs::symlink_metadata(&target)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o750
    );

    // 2. Upgrading to v2 removes older stale version dir while preserving v2.
    let other_account = core_dir.join((uid + 1).to_string());
    std::fs::create_dir(&other_account).unwrap();
    let other_marker = other_account.join("keep");
    std::fs::write(&other_marker, b"other account").unwrap();
    let v2_dir = user_dir.join("v1_20_0");
    let v2_target = v2_dir.join("mihomo");
    let upgrade_script = build_authorize_script_for_uid(
        &src, &app_root, &core_dir, &v2_dir, &v2_target, &digest, uid, gid,
    )
    .unwrap();
    let up_res = std::process::Command::new("/bin/sh")
        .args(["-c", &upgrade_script])
        .output()
        .unwrap();
    assert!(up_res.status.success());
    assert!(v2_target.exists());
    assert!(!version_dir.exists(), "stale version dir should be removed");
    assert!(other_marker.exists());

    // 3. Loose 0777 version_dir fails non-zero and is never chmodded.
    std::fs::set_permissions(&v2_dir, std::fs::Permissions::from_mode(0o777)).unwrap();
    let loose_res = std::process::Command::new("/bin/sh")
        .args(["-c", &upgrade_script])
        .output()
        .unwrap();
    assert!(!loose_res.status.success());
    assert_eq!(
        std::fs::symlink_metadata(&v2_dir)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o777
    );
    std::fs::set_permissions(&v2_dir, std::fs::Permissions::from_mode(0o750)).unwrap();

    // 4. Mismatched SHA-256 leaves the previous binary and removes staging.
    let wrong_digest = "0".repeat(64);
    let bad_hash_script = build_authorize_script_for_uid(
        &src,
        &app_root,
        &core_dir,
        &v2_dir,
        &v2_target,
        &wrong_digest,
        uid,
        gid,
    )
    .unwrap();
    assert!(!std::process::Command::new("/bin/sh")
        .args(["-c", &bad_hash_script])
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(std::fs::read(&v2_target).unwrap(), b"real-mihomo-payload");
    assert!(!std::fs::read_dir(&user_dir)
        .unwrap()
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().starts_with(".stage.")));

    // 5. Symlink at target fails and leaves decoy untouched.
    let decoy = base.path().join("decoy");
    std::fs::write(&decoy, b"untouched").unwrap();
    std::fs::remove_file(&v2_target).unwrap();
    std::os::unix::fs::symlink(&decoy, &v2_target).unwrap();
    assert!(!std::process::Command::new("/bin/sh")
        .args(["-c", &upgrade_script])
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(std::fs::read(&decoy).unwrap(), b"untouched");
    std::fs::remove_file(&v2_target).unwrap();

    // 6. Symlink at source fails before copy.
    let link_src = root_space.join("src/mihomo-link");
    std::os::unix::fs::symlink(&src, &link_src).unwrap();
    let bad_src_script = build_authorize_script_for_uid(
        &link_src, &app_root, &core_dir, &v2_dir, &v2_target, &digest, uid, gid,
    )
    .unwrap();
    assert!(!std::process::Command::new("/bin/sh")
        .args(["-c", &bad_src_script])
        .output()
        .unwrap()
        .status
        .success());
    assert!(!v2_target.exists());

    // 7. Revocation removes only this account's directory.
    let revoke_script = build_revoke_script_for_uid(&app_root, &core_dir, uid).unwrap();
    let rev_res = std::process::Command::new("/bin/sh")
        .args(["-c", &revoke_script])
        .output()
        .unwrap();
    assert!(rev_res.status.success());
    assert!(!user_dir.exists());
    assert!(other_marker.exists());

    let outside = base.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep"), b"safe").unwrap();
    std::fs::rename(&core_dir, app_root.join("retained-core")).unwrap();
    std::os::unix::fs::symlink(&outside, &core_dir).unwrap();
    assert!(!std::process::Command::new("/bin/sh")
        .args(["-c", &revoke_script])
        .output()
        .unwrap()
        .status
        .success());
    assert!(outside.join("keep").exists());
}

#[test]
fn is_private_owned_dir_requires_exact_0700_mode() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("private");
    std::fs::create_dir(&target).unwrap();

    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(is_private_owned_dir(&target));

    for mode in [0o755, 0o500, 0o2700, 0o1700, 0o000] {
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode)).unwrap();
        assert!(
            !is_private_owned_dir(&target),
            "unexpectedly accepted dir mode {mode:#o}"
        );
    }
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();

    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert!(!is_private_owned_dir(&link));
}

#[test]
fn is_tun_binary_path_handles_symlinked_data_dir() {
    let dir = tempfile::tempdir().unwrap();
    let real_data = dir.path().join("real-data");
    let version_dir = real_data.join("tun-binaries/v1");
    std::fs::create_dir_all(&version_dir).unwrap();
    let tun_bin = version_dir.join("mihomo");
    std::fs::write(&tun_bin, b"tun-core").unwrap();

    let binaries_dir = real_data.join("binaries");
    std::fs::create_dir_all(&binaries_dir).unwrap();
    let normal_bin = binaries_dir.join("mihomo");
    std::fs::write(&normal_bin, b"normal-core").unwrap();

    let link_data = dir.path().join("link-data");
    std::os::unix::fs::symlink(&real_data, &link_data).unwrap();

    let canonical_tun_bin = std::fs::canonicalize(&tun_bin).unwrap();
    let canonical_normal_bin = std::fs::canonicalize(&normal_bin).unwrap();
    assert!(is_tun_binary_path(&link_data, &canonical_tun_bin));
    assert!(is_tun_binary_path(
        &link_data,
        &link_data.join("tun-binaries/v1/mihomo")
    ));
    assert!(!is_tun_binary_path(&link_data, &normal_bin));
    assert!(!is_tun_binary_path(&link_data, &canonical_normal_bin));
    assert!(is_tun_binary_path(
        &link_data,
        Path::new("/Library/Application Support/Crossbow/core/v1/mihomo")
    ));
}

#[test]
fn resolve_tun_target_rejects_tun_copy_without_authoritative_core_and_symlink_source() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path();

    let tun_ver = data_dir.join("tun-binaries/v1");
    std::fs::create_dir_all(&tun_ver).unwrap();
    let tun_copy = tun_ver.join("sing-box");
    std::fs::write(&tun_copy, b"rogue-sing-box").unwrap();
    assert!(resolve_tun_target(data_dir, &tun_copy).is_err());

    let src_dir = dir.path().join("src");
    let link_dir = dir.path().join("link-src");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::create_dir_all(&link_dir).unwrap();
    let regular = src_dir.join("mihomo");
    std::fs::write(&regular, b"fixture").unwrap();
    let link_src = link_dir.join("mihomo");
    std::os::unix::fs::symlink(&regular, &link_src).unwrap();
    assert!(resolve_tun_target(data_dir, &link_src).is_err());
}

#[test]
fn cleanup_legacy_user_tun_binaries_preserves_active_and_skips_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path();
    let tun_binaries = data_dir.join("tun-binaries");
    let stale_dir = tun_binaries.join("v1");
    let current_dir = tun_binaries.join("v2");
    std::fs::create_dir_all(&stale_dir).unwrap();
    std::fs::create_dir_all(&current_dir).unwrap();
    let current_bin = current_dir.join("mihomo");
    std::fs::write(stale_dir.join("mihomo"), b"old").unwrap();
    std::fs::write(&current_bin, b"current").unwrap();

    let outside_dir = dir.path().join("outside");
    std::fs::create_dir(&outside_dir).unwrap();
    let outside_marker = outside_dir.join("keep");
    std::fs::write(&outside_marker, b"untouched").unwrap();
    let symlink_ver = tun_binaries.join("v-link");
    std::os::unix::fs::symlink(&outside_dir, &symlink_ver).unwrap();

    // Preserving active adopted binary keeps only v2 and removes v1.
    let alias_dir = tempfile::tempdir().unwrap();
    let data_alias = alias_dir.path().join("data");
    std::os::unix::fs::symlink(data_dir, &data_alias).unwrap();
    cleanup_legacy_user_tun_binaries(
        &data_alias,
        Some(&std::fs::canonicalize(&current_bin).unwrap()),
    );
    assert!(!stale_dir.exists());
    assert!(current_bin.exists());
    assert!(std::fs::symlink_metadata(&symlink_ver)
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(outside_marker.exists());

    // Without an active legacy binary, the entire user-dir tun-binaries tree is removed.
    cleanup_legacy_user_tun_binaries(data_dir, None);
    assert!(!tun_binaries.exists());
    assert!(outside_marker.exists());

    // Symlinked root tun-binaries is skipped without deleting outside target.
    let target_root = dir.path().join("target-root");
    std::fs::create_dir_all(target_root.join("v1")).unwrap();
    std::fs::write(target_root.join("v1/mihomo"), b"keep").unwrap();
    std::os::unix::fs::symlink(&target_root, &tun_binaries).unwrap();

    cleanup_legacy_user_tun_binaries(data_dir, None);
    assert!(target_root.join("v1/mihomo").exists());
}
