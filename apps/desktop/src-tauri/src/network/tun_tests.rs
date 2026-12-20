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
    let data = dir.path();

    // Non-root 04750 inside private 0700 dirs is rejected because uid != 0.
    let version_dir = data.join("tun-binaries/v1");
    std::fs::create_dir_all(&version_dir).unwrap();
    std::fs::set_permissions(
        data.join("tun-binaries"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    std::fs::set_permissions(&version_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let copy = version_dir.join("mihomo");
    std::fs::write(&copy, b"core").unwrap();
    std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o4750)).unwrap();
    assert!(!authorized_copy_exists(data, "mihomo"));

    // Symlink inside version dir -> /usr/bin/sudo is rejected.
    std::fs::remove_file(&copy).unwrap();
    std::os::unix::fs::symlink("/usr/bin/sudo", &copy).unwrap();
    assert!(!authorized_copy_exists(data, "mihomo"));

    // Symlinked version dir or loose 0755 tun-binaries is rejected.
    std::fs::set_permissions(
        data.join("tun-binaries"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert!(!authorized_copy_exists(data, "mihomo"));

    std::fs::remove_dir_all(data.join("tun-binaries")).unwrap();
    let real_outside = dir.path().join("outside");
    std::fs::create_dir(&real_outside).unwrap();
    std::os::unix::fs::symlink(&real_outside, data.join("tun-binaries")).unwrap();
    assert!(!authorized_copy_exists(data, "mihomo"));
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
    let root_dir = weird_dir.join("tun-binaries");
    let ver_dir = root_dir.join("v1_19_32");
    let target = ver_dir.join("mihomo");
    let digest = "a".repeat(64);

    let shell_script = build_authorize_script(
        &src,
        &root_dir,
        &ver_dir,
        &target,
        &digest,
        current_uid(),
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

    assert!(build_authorize_script(
        Path::new("/tmp/bad\nline"),
        &root_dir,
        &ver_dir,
        &target,
        &digest,
        501,
        20
    )
    .is_err());
    assert!(build_authorize_script(
        Path::new("relative/mihomo"),
        &root_dir,
        &ver_dir,
        &target,
        &digest,
        501,
        20
    )
    .is_err());
    assert!(
        build_authorize_script(&src, &root_dir, &ver_dir, &target, "not-hex", 501, 20).is_err()
    );
}

#[test]
fn authorize_script_staging_checks_sha256_and_rejects_symlinks_under_real_sh() {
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

    let tun_binaries_dir = root_space.join("tun-binaries");
    let version_dir = tun_binaries_dir.join("v1_19_32");
    let target = version_dir.join("mihomo");

    let uid = current_uid();
    let gid = current_gid();
    let unprivileged_variant = |script: String| -> String {
        assert!(!script.contains("chown -- \"$owner_uid"));
        assert!(!script.contains("/bin/mkdir"));
        assert!(script.contains(
            "/usr/sbin/chown -- \"0:$owner_gid\" \"$stage/core\"\n/bin/chmod -- 4750 \"$stage/core\""
        ));
        script.replace(
            "/usr/sbin/chown -- \"0:$owner_gid\" \"$stage/core\"\n/bin/chmod -- 4750 \"$stage/core\"",
            "/bin/chmod -- 0750 \"$stage/core\"",
        )
    };

    // 1. Missing tun_binaries_dir/version_dir fails and root script never mkdirs them.
    let valid_script = unprivileged_variant(
        build_authorize_script(
            &src,
            &tun_binaries_dir,
            &version_dir,
            &target,
            &digest,
            uid,
            gid,
        )
        .unwrap(),
    );
    let missing_dir_res = std::process::Command::new("/bin/sh")
        .args(["-c", &valid_script])
        .output()
        .unwrap();
    assert!(!missing_dir_res.status.success());
    assert!(!tun_binaries_dir.exists());
    assert!(!version_dir.exists());

    // Pre-create private 0700 directories as non-privileged ensure_root_binary does.
    crossbow_core::secure_write::ensure_private_dir(&tun_binaries_dir).unwrap();
    crossbow_core::secure_write::ensure_private_dir(&version_dir).unwrap();

    // 2. Loose 0755 version_dir fails non-zero and mode remains 0755 (never chmodded by root).
    std::fs::set_permissions(&version_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let loose_res = std::process::Command::new("/bin/sh")
        .args(["-c", &valid_script])
        .output()
        .unwrap();
    assert!(!loose_res.status.success());
    assert_eq!(
        std::fs::symlink_metadata(&version_dir)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o755
    );
    assert!(!target.exists());
    std::fs::set_permissions(&version_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

    // 3. Matching SHA-256 succeeds even with poisoned PERL5OPT, installing 0750 without injection.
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
    assert!(is_private_owned_dir(&tun_binaries_dir));
    assert!(is_private_owned_dir(&version_dir));
    assert_eq!(
        std::fs::symlink_metadata(&target)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o750
    );

    // 4. Mismatched SHA-256 fails and removes/never creates new target.
    std::fs::remove_file(&target).unwrap();
    let wrong_digest = "0".repeat(64);
    let bad_hash_script = unprivileged_variant(
        build_authorize_script(
            &src,
            &tun_binaries_dir,
            &version_dir,
            &target,
            &wrong_digest,
            uid,
            gid,
        )
        .unwrap(),
    );
    let bad_res = std::process::Command::new("/bin/sh")
        .args(["-c", &bad_hash_script])
        .output()
        .unwrap();
    assert!(!bad_res.status.success());
    assert!(!target.exists());

    // 5. Symlink at target fails, preserves symlink, and leaves decoy untouched.
    let decoy = base.path().join("decoy");
    std::fs::write(&decoy, b"untouched").unwrap();
    std::os::unix::fs::symlink(&decoy, &target).unwrap();
    let link_target_res = std::process::Command::new("/bin/sh")
        .args(["-c", &valid_script])
        .output()
        .unwrap();
    assert!(!link_target_res.status.success());
    assert!(std::fs::symlink_metadata(&target)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(std::fs::read(&decoy).unwrap(), b"untouched");

    // 6. Symlink at source fails before copy.
    std::fs::remove_file(&target).unwrap();
    let link_src = root_space.join("src/mihomo-link");
    std::os::unix::fs::symlink(&src, &link_src).unwrap();
    let bad_src_script = unprivileged_variant(
        build_authorize_script(
            &link_src,
            &tun_binaries_dir,
            &version_dir,
            &target,
            &digest,
            uid,
            gid,
        )
        .unwrap(),
    );
    let link_src_res = std::process::Command::new("/bin/sh")
        .args(["-c", &bad_src_script])
        .output()
        .unwrap();
    assert!(!link_src_res.status.success());
    assert!(!target.exists());

    // 7. Directory at target fails non-zero and directory stays intact.
    std::fs::create_dir(&target).unwrap();
    let dir_target_res = std::process::Command::new("/bin/sh")
        .args(["-c", &valid_script])
        .output()
        .unwrap();
    assert!(!dir_target_res.status.success());
    assert!(std::fs::symlink_metadata(&target).unwrap().is_dir());
    std::fs::remove_dir(&target).unwrap();

    // 8. Symlink at version_dir fails non-zero and leaves outside dir untouched.
    std::fs::remove_dir(&version_dir).unwrap();
    let outside_dir = base.path().join("outside-dir");
    std::fs::create_dir(&outside_dir).unwrap();
    std::os::unix::fs::symlink(&outside_dir, &version_dir).unwrap();
    let link_ver_res = std::process::Command::new("/bin/sh")
        .args(["-c", &valid_script])
        .output()
        .unwrap();
    assert!(!link_ver_res.status.success());
    assert!(std::fs::symlink_metadata(&version_dir)
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(!outside_dir.join("mihomo").exists());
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
fn cleanup_stale_tun_binaries_preserves_current_and_skips_symlinks() {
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

    cleanup_stale_tun_binaries(data_dir, &current_bin);

    assert!(!stale_dir.exists());
    assert!(current_bin.exists());
    assert!(std::fs::symlink_metadata(&symlink_ver)
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(outside_marker.exists());

    std::fs::remove_dir_all(&tun_binaries).unwrap();
    let target_root = dir.path().join("target-root");
    std::fs::create_dir_all(target_root.join("v1")).unwrap();
    std::fs::write(target_root.join("v1/mihomo"), b"keep").unwrap();
    std::os::unix::fs::symlink(&target_root, &tun_binaries).unwrap();

    cleanup_stale_tun_binaries(data_dir, &target_root.join("v2/mihomo"));

    assert!(target_root.join("v1/mihomo").exists());
}
