use super::*;
fn test_dir() -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "crossbow-service-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}
fn base() -> &'static str {
    "mixed-port: 19080\nexternal-controller: 127.0.0.1:19090\nsecret: abcdef0123456789abcdef\nrules: [MATCH,DIRECT]\n"
}
#[test]
fn privileged_config_replaces_network_controls_after_yaml_merge() {
    let input = format!("{}defaults: &d {{auto-route: true, auto-redirect: true, device: foreign}}\ntun: {{<<: *d}}\nlisteners: [{{type: tun, name: extra}}]\niptables: {{enable: true}}\nrouting-mark: 1\nallow-lan: true\ndns: {{enable: false, listen: '0.0.0.0:53', nameserver: ['https://example.invalid/dns']}}\n", base());
    let sanitized = controlled_config(input.as_bytes(), false).unwrap();
    let output = sanitized
        .into_yaml_with_controller(
            "127.0.0.1:29090".parse().unwrap(),
            "zyxwvutsrqponmlkjihgfedcba987654",
        )
        .unwrap();
    let value: serde_yaml::Value = serde_yaml::from_str(&output).unwrap();
    assert_eq!(value["tun"]["device"].as_str(), Some(DEVICE));
    assert_eq!(value["tun"]["auto-route"].as_bool(), Some(false));
    assert_eq!(value["tun"]["auto-redirect"].as_bool(), Some(false));
    assert!(value["tun"]["inet6-address"]
        .as_sequence()
        .unwrap()
        .is_empty());
    assert_eq!(value["routing-mark"].as_u64(), Some(MARK as u64));
    assert_eq!(value["allow-lan"].as_bool(), Some(false));
    assert_eq!(value["profile"]["store-selected"].as_bool(), Some(true));
    assert!(value["listeners"].is_null() && value["iptables"].is_null());
    assert!(value["dns"]["listen"].is_null());
    assert_eq!(
        value["dns"]["nameserver"][0].as_str(),
        Some("https://example.invalid/dns")
    );
    assert_eq!(
        value["external-controller"].as_str(),
        Some("127.0.0.1:29090")
    );
    assert_eq!(
        value["secret"].as_str(),
        Some("zyxwvutsrqponmlkjihgfedcba987654")
    );
}
#[test]
fn config_rejects_unsafe_provider_and_controller_inputs() {
    assert!(controlled_config(
        format!("{}rule-providers: {{bad: {{path: ../outside}}}}", base()).as_bytes(),
        false
    )
    .is_err());
    assert!(controlled_config(
        format!(
            "{}rule-providers: {{bad: {{path: rules/outside.yaml}}}}",
            base()
        )
        .as_bytes(),
        false
    )
    .is_err());
    assert!(controlled_config(
        format!(
            "{}rule-providers: {{bad: {{path: providers/evil.dll}}}}",
            base()
        )
        .as_bytes(),
        false
    )
    .is_err());
    let ok_provider = controlled_config(
        format!(
            "{}rule-providers: {{good: {{path: ./providers/safe.yaml}}}}",
            base()
        )
        .as_bytes(),
        false,
    )
    .unwrap();
    assert_eq!(ok_provider.provider_paths, ["providers/safe.yaml"]);
    let merged_escape = format!(
        "{}bad: &b\n  path: ../outside.yaml\nrule-providers:\n  x:\n    <<: *b\n",
        base()
    );
    assert!(controlled_config(merged_escape.as_bytes(), false).is_err());
    assert!(controlled_config(base().replace("127.0.0.1", "0.0.0.0").as_bytes(), false).is_err());
    assert!(controlled_config(base().replace("19080", "80").as_bytes(), false).is_err());
    assert!(controlled_config(
        base()
            .replace("abcdef0123456789abcdef", "bad secret with spaces")
            .as_bytes(),
        false
    )
    .is_err());
}
#[test]
fn sealed_config_memfd_is_immutable_and_readable_across_exec() {
    let memfd = create_sealed_config_memfd(b"mixed-port: 19080\n").unwrap();
    let raw_fd = memfd.as_raw_fd();
    let write_rc = unsafe { libc::write(raw_fd, b"x".as_ptr().cast(), 1) };
    assert!(write_rc < 0);
    assert!(unsafe { libc::ftruncate(raw_fd, 0) } < 0);
    assert!(unsafe { libc::fcntl(raw_fd, libc::F_ADD_SEALS, libc::F_SEAL_WRITE) } < 0);
    let fd_path = format!("/proc/self/fd/{raw_fd}");
    assert!(OpenOptions::new().write(true).open(&fd_path).is_err());

    let mut cmd = Command::new("/bin/cat");
    cmd.arg(&fd_path);
    unsafe {
        cmd.pre_exec(move || {
            let flags = libc::fcntl(raw_fd, libc::F_GETFD);
            if flags < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::fcntl(raw_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"mixed-port: 19080\n");
}
#[test]
fn network_check_without_a_core_returns_an_error_before_inspecting_routes() {
    // This unstarted fixture owns no resources. Skip Drop, which consults
    // the real runtime directory to clean up a production session.
    let session = std::mem::ManuallyDrop::new(Session::new());
    assert_eq!(
        session.verify_network().unwrap_err(),
        "TUN 会话缺少内核进程句柄"
    );
}

#[test]
fn verification_cadence_waits_for_the_full_interval() {
    let start = Instant::now();
    assert!(!verify_due(start, start, VERIFY_INTERVAL));
    assert!(!verify_due(
        start,
        start + Duration::from_millis(2999),
        VERIFY_INTERVAL
    ));
    assert!(verify_due(start, start + VERIFY_INTERVAL, VERIFY_INTERVAL));
    assert!(verify_due(
        start,
        start + Duration::from_secs(30),
        VERIFY_INTERVAL
    ));
    assert!(!verify_due(
        start + Duration::from_secs(2),
        start,
        VERIFY_INTERVAL
    ));
    assert!(verify_due(
        start,
        start + Duration::from_millis(100),
        Duration::from_millis(100)
    ));
}

fn snapshot_with_device() -> NetworkSnapshot {
    NetworkSnapshot {
        links: vec![json!({"ifname":DEVICE,"ifindex":7})],
        ..NetworkSnapshot::default()
    }
}

fn offline_session(ifindex: Option<u32>) -> std::mem::ManuallyDrop<Session> {
    let mut session = std::mem::ManuallyDrop::new(Session::new());
    session.ifindex = ifindex;
    session
}

#[test]
fn session_snapshot_requires_every_recorded_route_rule_and_device() {
    let mut session = offline_session(Some(7));
    session.resources = vec![Resource::Route(4, 0), Resource::Rule(4)];
    let mut snapshot = snapshot_with_device();
    assert_eq!(
        session.verify_session_with_snapshot(&snapshot).unwrap_err(),
        "TUN 路由已变化，正在退出本次接管"
    );
    snapshot.routes_v4 = vec![json!({"dst":"default","dev":DEVICE,"table":TABLE,
        "protocol":PROTOCOL,"flags":[]})];
    assert_eq!(
        session.verify_session_with_snapshot(&snapshot).unwrap_err(),
        "TUN 路由已变化，正在退出本次接管"
    );
    snapshot.rules_v4 = vec![json!({"priority":PRIORITY,"src":"all","table":TABLE,
        "not":null,"fwmark":format!("0x{MARK:x}"),"protocol":PROTOCOL})];
    assert!(session.verify_session_with_snapshot(&snapshot).is_ok());
    snapshot.links = vec![json!({"ifname":DEVICE,"ifindex":8})];
    assert_eq!(
        session.verify_session_with_snapshot(&snapshot).unwrap_err(),
        "TUN 接口已消失或身份发生变化"
    );
}

#[test]
fn session_snapshot_rejects_unregistered_resources_in_crossbow_tables() {
    let mut session = offline_session(Some(7));
    session.wireguard = Some(WireguardPlan {
        device: "wg-test".into(),
        ifindex: 12,
        prefixes: Vec::new(),
        endpoints: Vec::new(),
    });
    let mut snapshot = snapshot_with_device();
    assert!(session.verify_session_with_snapshot(&snapshot).is_ok());
    snapshot.rules_v4 = vec![json!({"priority":PRIORITY,"src":"all","table":TABLE,
        "not":null,"fwmark":format!("0x{MARK:x}"),"protocol":PROTOCOL})];
    assert_eq!(
        session.verify_session_with_snapshot(&snapshot).unwrap_err(),
        "Crossbow 路由表出现未登记的资源，正在退出本次接管"
    );
    snapshot.rules_v4.clear();
    snapshot.routes_v6 = vec![json!({"dst":"::/1","dev":"wg-test","table":WIREGUARD_TABLE,
        "protocol":PROTOCOL})];
    assert_eq!(
        session.verify_session_with_snapshot(&snapshot).unwrap_err(),
        "Crossbow 路由表出现未登记的资源，正在退出本次接管"
    );
}

#[test]
fn refuses_occupied_listener_ports_before_starting_core() {
    let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = occupied.local_addr().unwrap();
    assert!(ensure_ports_available(&[address]).is_err());
    drop(occupied);
    assert!(ensure_ports_available(&[address]).is_ok());
    assert!(ensure_ports_available(&[address, address]).is_err());
}
#[test]
fn copies_desktop_geo_filenames_on_case_sensitive_filesystems() {
    let base = test_dir();
    let session = test_dir();
    for name in ["geosite.dat", "geoip.metadb", "GeoSite.dat"] {
        fs::write(base.join(name), name.as_bytes()).unwrap();
    }
    copy_assets(&base, &session, Vec::new()).unwrap();
    for name in ["geosite.dat", "geoip.metadb", "GeoSite.dat"] {
        assert_eq!(fs::read(session.join(name)).unwrap(), name.as_bytes());
    }
    fs::remove_dir_all(base).unwrap();
    fs::remove_dir_all(session).unwrap();
}
#[test]
fn cache_writes_survive_session_removal_and_restarts() {
    let base = test_dir();
    let session = test_dir();
    let target = base.join("cache.db");
    fs::write(&target, b"existing selection").unwrap();
    let inode = fs::metadata(&target).unwrap().ino();
    link_cache(&base, &session).unwrap();
    verify_cache_link(&session).unwrap();
    let cached = session.join("cache.db");
    assert_eq!(fs::metadata(&cached).unwrap().ino(), inode);
    assert_eq!(fs::read(&cached).unwrap(), b"existing selection");
    fs::write(&cached, b"new selection").unwrap();
    fs::remove_dir_all(&session).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"new selection");
    fs::create_dir(&session).unwrap();
    link_cache(&base, &session).unwrap();
    assert_eq!(fs::read(&cached).unwrap(), b"new selection");
    assert_eq!(fs::metadata(&cached).unwrap().ino(), inode);
    fs::remove_dir_all(base).unwrap();
    fs::remove_dir_all(session).unwrap();
}
#[test]
fn cache_rejects_symlink_targets_locks_and_core_replacements() {
    let base = test_dir();
    let session = test_dir();
    let target = base.join("cache.db");
    let unrelated = base.join("unrelated");
    fs::write(&unrelated, b"untouched").unwrap();
    std::os::unix::fs::symlink(&unrelated, &target).unwrap();
    assert!(link_cache(&base, &session).is_err());
    assert_eq!(fs::read(&unrelated).unwrap(), b"untouched");
    fs::remove_file(&target).unwrap();
    let lock = File::create(&target).unwrap();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    assert!(link_cache(&base, &session).is_err());
    drop(lock);
    link_cache(&base, &session).unwrap();
    assert!(!cache_ready(&session).unwrap());
    let core_lock = File::open(&target).unwrap();
    assert_eq!(
        unsafe { libc::flock(core_lock.as_raw_fd(), libc::LOCK_EX) },
        0
    );
    assert!(cache_ready(&session).unwrap());
    drop(core_lock);
    assert!(!cache_ready(&session).unwrap());
    fs::remove_file(session.join("cache.db")).unwrap();
    fs::write(session.join("cache.db"), b"core rebuilt a corrupt DB").unwrap();
    assert!(verify_cache_link(&session).is_err());
    fs::remove_dir_all(base).unwrap();
    fs::remove_dir_all(session).unwrap();
}
#[test]
fn resource_ledger_cannot_request_arbitrary_routes_or_owners() {
    let valid = json!({"version":1,"uid":uid(),"ifindex":7,"resources":["4:route:0","4:rule"],"pending":null});
    assert!(Journal::decode(valid.to_string().as_bytes()).is_ok());
    let mut invalid = valid.clone();
    invalid["uid"] = json!(uid().wrapping_add(1));
    assert!(Journal::decode(invalid.to_string().as_bytes()).is_err());
    let mut invalid = valid.clone();
    invalid["resources"] = json!(["4:route:999"]);
    assert!(Journal::decode(invalid.to_string().as_bytes()).is_err());
    for resource in Resource::all() {
        let args = resource.args("del");
        assert!(!args.iter().any(|arg| arg == "flush"));
        assert!(args.contains(&TABLE.to_string()) && args.contains(&PROTOCOL.to_string()));
    }
    let own = json!({"src":"all","not":null,"fwmark":format!("0x{MARK:x}"),"priority":PRIORITY,"table":TABLE.to_string(),"protocol":PROTOCOL.to_string()});
    assert!(Resource::Rule(4).matches(&own));
    let mut foreign = own.clone();
    foreign["iif"] = json!("wg-work");
    assert!(!Resource::Rule(4).matches(&foreign));
    let mut foreign = own;
    foreign["table"] = json!(52);
    assert!(!Resource::Rule(4).matches(&foreign));
}
#[test]
fn wireguard_journal_keeps_guard_ahead_of_capture_and_rejects_unknown_resources() {
    let plan = WireguardPlan {
        device: "wg-test".into(),
        ifindex: 12,
        prefixes: vec!["198.51.100.2/32".into(), "2001:db8:4::2/128".into()],
        endpoints: vec!["198.18.0.2".parse().unwrap()],
    };
    let resources = Resource::for_session(Some(&plan));
    assert_eq!(resources.last(), Some(&Resource::WireguardCapture(6)),);
    let ids: Vec<_> = resources.iter().map(Resource::id).collect();
    let record = json!({"version":2, "uid":uid(), "ifindex":7, "resources":ids, "pending":null});
    assert_eq!(
        Journal::decode(record.to_string().as_bytes())
            .unwrap()
            .resources,
        resources
    );
    for bad in [
        "wg-route|../../eth0|12|198.51.100.2/32",
        "wg-route|wg-test|0|198.51.100.2/32",
        "wg-block|0.0.0.0/0",
        "wg-block|198.51.100.3/24",
        "wg-endpoint|127.0.0.1",
        "6:wg-capture|other-table",
    ] {
        assert!(Resource::parse(bad, 2).is_none(), "{bad}");
    }
    assert!(Resource::parse("4:wg-rule", 1).is_none());
    let sanitized = controlled_config(base().as_bytes(), true).unwrap();
    let yaml = sanitized
        .into_yaml_with_controller(
            "127.0.0.1:29090".parse().unwrap(),
            "zyxwvutsrqponmlkjihgfedcba987654",
        )
        .unwrap();
    let config: serde_yaml::Value = serde_yaml::from_str(&yaml).unwrap();
    assert!(config["tun"]["dns-hijack"]
        .as_sequence()
        .unwrap()
        .is_empty());
    assert_eq!(config["dns"]["enhanced-mode"].as_str(), Some("redir-host"));
}

#[test]
fn failed_add_never_records_another_owners_resource() {
    let old = Resource::Route(4, 0);
    let candidate = Resource::Rule(4);
    let mut journal = Journal {
        ifindex: 7,
        resources: vec![old.clone()],
        pending: None,
    };
    let mut saved = Vec::new();
    let result = journal.install_one(
        candidate.clone(),
        || Ok(false),
        || Err("EEXIST".into()),
        |state| {
            saved.push((state.resources.clone(), state.pending.clone()));
            Ok(())
        },
    );
    assert!(result.is_err());
    assert_eq!(journal.resources.as_slice(), std::slice::from_ref(&old));
    assert_eq!(journal.pending, None);
    assert_eq!(saved.last(), Some(&(vec![old], None)));
    let result = journal.install_one(
        candidate,
        || Ok(true),
        || panic!("must not add an existing resource"),
        |_| panic!("must not record an existing resource"),
    );
    assert!(result.is_err());
}
#[test]
fn exact_resource_presence_rejects_removed_replaced_or_duplicate_routes() {
    let route = Resource::Route(6, 0);
    let expected = json!({"dst":"default","dev":DEVICE,"table":TABLE,
        "protocol":PROTOCOL.to_string(),"metric":1024,"pref":"medium","flags":[]});
    assert!(route.exists_in(std::slice::from_ref(&expected)).unwrap());
    assert!(!route.exists_in(&[]).unwrap());
    let mut replaced = expected.clone();
    replaced["dev"] = json!("wg-work");
    assert!(!route.exists_in(&[replaced]).unwrap());
    let mut replaced = expected.clone();
    replaced["protocol"] = json!(99);
    assert!(!route.exists_in(&[replaced]).unwrap());
    let mut replaced = expected.clone();
    replaced["gateway"] = json!("2001:db8::1");
    assert!(!route.exists_in(&[replaced]).unwrap());
    assert!(route.exists_in(&[expected.clone(), expected]).is_err());
}
#[test]
fn matches_iproute2_host_and_ipv6_throw_output() {
    // Captured in an isolated user/network namespace with iproute2.
    let v4 = json!({"type":"throw","dst":"255.255.255.255","table":"20220",
        "protocol":"242","flags":[]});
    let v6 = json!({"type":"throw","dst":"::1","dev":"lo","table":"20220",
        "protocol":"242","metric":1024,"flags":[],"pref":"medium"});
    assert!(Resource::Route(4, 8).exists_in(&[v4]).unwrap());
    assert!(Resource::Route(6, 1)
        .exists_in(std::slice::from_ref(&v6))
        .unwrap());
    let mut foreign = v6;
    foreign["dev"] = json!("wg-work");
    assert!(!Resource::Route(6, 1).exists_in(&[foreign]).unwrap());
}
#[test]
fn socket_identity_and_partial_frames_are_checked_without_network_changes() {
    let (mut reader, mut writer) = UnixStream::pair().unwrap();
    reader
        .set_read_timeout(Some(Duration::from_millis(10)))
        .unwrap();
    assert_eq!(peer_credentials(&reader).unwrap().uid, uid());
    let mut buffer = Vec::new();
    writer.write_all(b"{\"cmd\":").unwrap();
    assert!(read_frame(&mut reader, &mut buffer).unwrap().is_none());
    writer.write_all(b"\"status\"}\n").unwrap();
    assert_eq!(
        read_frame(&mut reader, &mut buffer).unwrap().unwrap()["cmd"],
        "status"
    );
    writer.write_all(&vec![b'x'; FRAME_LIMIT + 1]).unwrap();
    assert!(read_frame(&mut reader, &mut buffer).is_err());
}

#[test]
fn journal_decode_rejects_unexpected_fields_and_duplicate_pending() {
    let extra = json!({
        "version": 1,
        "uid": uid(),
        "ifindex": 7,
        "resources": ["4:route:0"],
        "pending": null,
        "injected": "ip route flush table main"
    });
    assert!(Journal::decode(extra.to_string().as_bytes()).is_err());

    let dup_pending = json!({
        "version": 1,
        "uid": uid(),
        "ifindex": 7,
        "resources": ["4:route:0"],
        "pending": "4:route:0"
    });
    assert!(Journal::decode(dup_pending.to_string().as_bytes()).is_err());

    assert!(Journal::decode(b"[]").is_err());
}

#[test]
fn private_journal_reader_rejects_symlink_fifo_loose_mode_and_oversize() {
    let dir = test_dir();

    // Symlink target must never be followed.
    let target = dir.join("real.json");
    fs::write(&target, b"{}").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    let link = dir.join("symlink.json");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert!(read_private_journal(&link).is_err());

    // Loose permissions (group/world readable) must be rejected.
    let loose = dir.join("loose.json");
    fs::write(&loose, b"{}").unwrap();
    fs::set_permissions(&loose, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(read_private_journal(&loose).is_err());

    // Oversized file (> 64 KiB) must be rejected.
    let large = dir.join("large.json");
    fs::write(&large, vec![b' '; 65537]).unwrap();
    fs::set_permissions(&large, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(read_private_journal(&large).is_err());

    // FIFO replacement must fail immediately without blocking ExecStopPost.
    let fifo = dir.join("fifo.json");
    let c_fifo = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);
    assert!(read_private_journal(&fifo).is_err());

    // Valid private regular file succeeds.
    assert_eq!(read_private_journal(&target).unwrap(), b"{}");

    // write_private must also refuse symlinks, FIFOs (without blocking), and loose modes.
    assert!(write_private(&link, b"bad").is_err());
    assert!(write_private(&fifo, b"bad").is_err());
    assert!(write_private(&loose, b"bad").is_err());
    assert_eq!(fs::read(&loose).unwrap(), b"{}");
    let fresh = dir.join("fresh.json.tmp");
    write_private(&fresh, b"{}").unwrap();
    assert_eq!(read_private_journal(&fresh).unwrap(), b"{}");

    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cleanup_rejects_tampered_ifindex_and_foreign_wireguard_without_deleting() {
    let journal = json!({
        "version": 2,
        "uid": uid(),
        "ifindex": 7,
        "resources": ["wg-route|wg-work|12|198.51.100.2/32", "4:route:0"],
        "pending": null
    });
    let bytes = journal.to_string().into_bytes();

    // Tampered ifindex mismatch vs current Crossbow TUN device: must not delete anything.
    let mut deleted_resources = Vec::new();
    let mut deleted_device = false;
    let mut removed_journal = false;
    let err = cleanup_journal_with(
        || Ok(bytes.clone()),
        |_| Ok(()),
        || {
            removed_journal = true;
            Ok(())
        },
        || Ok(Some(99)),
        |_| Ok(Some(12)),
        |_| Ok(true),
        |r| {
            deleted_resources.push(r.id());
            Ok(())
        },
        || {
            deleted_device = true;
            Ok(())
        },
    )
    .unwrap_err();
    assert!(err.contains("接口身份已变化"), "{err}");
    assert!(deleted_resources.is_empty());
    assert!(!deleted_device);
    assert!(!removed_journal);

    // Tampered WireGuard route whose interface is missing or non-WireGuard: must abort.
    let wg_only = json!({
        "version": 2,
        "uid": uid(),
        "ifindex": 7,
        "resources": ["wg-route|eth0|2|198.51.100.2/32"],
        "pending": null
    })
    .to_string()
    .into_bytes();
    let mut deleted_resources = Vec::new();
    let mut removed_journal = false;
    let err = cleanup_journal_with(
        || Ok(wg_only),
        |_| Ok(()),
        || {
            removed_journal = true;
            Ok(())
        },
        || Ok(Some(7)),
        |_| Ok(None),
        |_| Ok(true),
        |r| {
            deleted_resources.push(r.id());
            Ok(())
        },
        || Ok(()),
    )
    .unwrap_err();
    assert!(err.contains("WireGuard 接口身份已变化"), "{err}");
    assert!(deleted_resources.is_empty());
    assert!(!removed_journal);
}

#[test]
fn cleanup_ignores_foreign_kernel_entries_and_blocks_on_existing_pending() {
    // Kernel only has a non-Crossbow route (wrong protocol/table): exists_in returns false,
    // so cleanup must never invoke delete_resource on it.
    let foreign_routes = vec![json!({
        "dst": "default",
        "dev": "eth0",
        "table": "main",
        "protocol": "dhcp"
    })];
    let journal = json!({
        "version": 1,
        "uid": uid(),
        "ifindex": 7,
        "resources": ["4:route:0"],
        "pending": null
    })
    .to_string()
    .into_bytes();
    let mut deleted = Vec::new();
    let mut removed_journal = false;
    cleanup_journal_with(
        || Ok(journal),
        |_| Ok(()),
        || {
            removed_journal = true;
            Ok(())
        },
        || Ok(None),
        |_| Ok(None),
        |resource| resource.exists_in(&foreign_routes),
        |resource| {
            deleted.push(resource.id());
            Ok(())
        },
        || panic!("must not delete device when TUN interface is absent"),
    )
    .unwrap();
    assert!(deleted.is_empty());
    assert!(removed_journal);

    // Tampered/crash-window pending entry that exists in kernel must fail closed.
    let with_pending = json!({
        "version": 1,
        "uid": uid(),
        "ifindex": 7,
        "resources": [],
        "pending": "4:rule"
    })
    .to_string()
    .into_bytes();
    let mut deleted = Vec::new();
    let mut removed_journal = false;
    let err = cleanup_journal_with(
        || Ok(with_pending),
        |_| Ok(()),
        || {
            removed_journal = true;
            Ok(())
        },
        || Ok(Some(7)),
        |_| Ok(None),
        |_| Ok(true),
        |resource| {
            deleted.push(resource.id());
            Ok(())
        },
        || Ok(()),
    )
    .unwrap_err();
    assert!(err.contains("未确认创建"), "{err}");
    assert!(deleted.is_empty());
    assert!(!removed_journal);
}

#[test]
fn cleanup_removes_only_verified_own_resources_in_reverse_order() {
    let journal = json!({
        "version": 1,
        "uid": uid(),
        "ifindex": 7,
        "resources": ["4:route:0", "4:rule"],
        "pending": null
    })
    .to_string()
    .into_bytes();
    let live = std::cell::RefCell::new(std::collections::HashSet::from([
        "4:route:0".to_string(),
        "4:rule".to_string(),
    ]));
    let mut deleted_order = Vec::new();
    let mut deleted_device = false;
    let mut removed_journal = false;

    cleanup_journal_with(
        || Ok(journal),
        |_| Ok(()),
        || {
            removed_journal = true;
            Ok(())
        },
        || Ok(Some(7)),
        |_| Ok(None),
        |resource| Ok(live.borrow().contains(&resource.id())),
        |resource| {
            let id = resource.id();
            live.borrow_mut().remove(&id);
            deleted_order.push(id);
            Ok(())
        },
        || {
            deleted_device = true;
            Ok(())
        },
    )
    .unwrap();

    assert_eq!(deleted_order, ["4:rule", "4:route:0"]);
    assert!(deleted_device);
    assert!(removed_journal);
}

#[test]
fn control_connection_rejects_same_uid_non_authorized_process_and_accepts_authorized_caller() {
    let self_pid = std::process::id();
    let (_, self_starttime) = read_proc_stat(self_pid).unwrap();
    let (self_dev, self_ino) = read_proc_exe_identity(self_pid).unwrap();
    let self_caller = AuthorizedCaller {
        uid: uid(),
        pid: self_pid,
        starttime: self_starttime,
        exe_dev: self_dev,
        exe_ino: self_ino,
    };

    let (server, _client) = UnixStream::pair().unwrap();
    assert!(verify_peer(&server, &self_caller).is_ok());

    let wrong_uid = AuthorizedCaller {
        uid: uid().wrapping_add(1),
        ..self_caller
    };
    assert_eq!(
        verify_peer(&server, &wrong_uid).unwrap_err(),
        crate::linux_peer::ERR_OTHER_USER
    );

    let wrong_starttime = AuthorizedCaller {
        starttime: self_starttime.wrapping_add(1),
        ..self_caller
    };
    assert_eq!(
        verify_peer(&server, &wrong_starttime).unwrap_err(),
        ERR_UNAUTHORIZED_CALLER
    );

    // Spawn a real same-UID child process to simulate a different authorized caller.
    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let other_proc = ChildGuard(Command::new("/bin/sleep").arg("10").spawn().unwrap());
    let other_pid = other_proc.0.id();
    let (_, other_starttime) = read_proc_stat(other_pid).unwrap();
    let (other_dev, other_ino) = read_proc_exe_identity(other_pid).unwrap();
    let other_caller = AuthorizedCaller {
        uid: uid(),
        pid: other_pid,
        starttime: other_starttime,
        exe_dev: other_dev,
        exe_ino: other_ino,
    };

    let (server, mut unauthorized_client) = UnixStream::pair().unwrap();
    unauthorized_client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    // Write a start request before rejection; connection() must reject before reading it.
    unauthorized_client
        .write_all(b"{\"cmd\":\"start\",\"config\":\"/nonexistent\",\"log\":\"/nonexistent\"}\n")
        .unwrap();
    assert_eq!(
        connection(server, &other_caller).unwrap(),
        ConnectionOutcome::Rejected
    );
    // Closing a Unix stream with unread receive bytes yields ECONNRESET on Linux when
    // reading past the reply frame to EOF, so read the single JSON line per protocol.
    use std::io::BufRead;
    let mut reply_line = String::new();
    let bytes_read = std::io::BufReader::new(&mut unauthorized_client)
        .read_line(&mut reply_line)
        .unwrap();
    assert!(bytes_read > 0 && reply_line.ends_with('\n'));
    let reply_json: Value = serde_json::from_str(&reply_line).unwrap();
    assert_eq!(reply_json["ok"], false);
    assert_eq!(reply_json["error"], ERR_UNAUTHORIZED_CALLER);
}

#[test]
fn invalid_json_returns_client_error_and_allows_subsequent_requests() {
    use std::io::BufRead;

    let my_pid = std::process::id();
    let (_, my_starttime) = read_proc_stat(my_pid).unwrap();
    let (my_dev, my_ino) = read_proc_exe_identity(my_pid).unwrap();
    let self_caller = AuthorizedCaller {
        uid: uid(),
        pid: my_pid,
        starttime: my_starttime,
        exe_dev: my_dev,
        exe_ino: my_ino,
    };

    let (server_bad, mut client_bad) = UnixStream::pair().unwrap();
    client_bad
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    client_bad.write_all(b"{invalid-json\n").unwrap();
    assert_eq!(
        connection(server_bad, &self_caller).unwrap(),
        ConnectionOutcome::ClientError
    );
    let mut bad_reply = String::new();
    std::io::BufReader::new(&mut client_bad)
        .read_line(&mut bad_reply)
        .unwrap();
    let bad_json: Value = serde_json::from_str(&bad_reply).unwrap();
    assert_eq!(bad_json["ok"], false);

    let (server_ok, mut client_ok) = UnixStream::pair().unwrap();
    client_ok
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    client_ok.write_all(b"{\"cmd\":\"status\"}\n").unwrap();
    assert_eq!(
        connection(server_ok, &self_caller).unwrap(),
        ConnectionOutcome::Idle
    );
    let mut ok_reply = String::new();
    std::io::BufReader::new(&mut client_ok)
        .read_line(&mut ok_reply)
        .unwrap();
    let ok_json: Value = serde_json::from_str(&ok_reply).unwrap();
    assert_eq!(ok_json["ok"], true);
}

#[test]
fn read_limited_rejects_symlink_and_fifo_without_blocking() {
    let dir = test_dir();
    let real = dir.path().join("real.yaml");
    fs::write(&real, b"mixed-port: 7897\n").unwrap();
    let link = dir.path().join("link.yaml");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert!(read_limited(&link, 1024).is_err());

    let fifo = dir.path().join("pipe.yaml");
    let c_path = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
    assert!(read_limited(&fifo, 1024).is_err());
}
