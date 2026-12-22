use super::*;

const SAMPLE: &str = r#"
mixed-port: 7897
proxies:
  - name: "HK-01"
    type: ss
    server: a.example.com
    port: 8388
    cipher: aes-128-gcm
    password: pw1
  - name: "JP-Trojan"
    type: trojan
    server: b.example.com
    port: 443
    password: pw2
    skip-cert-verify: true
proxy-groups:
  - name: 节点选择
    type: select
    proxies: [HK-01, JP-Trojan, DIRECT]
  - name: 自动
    type: url-test
    proxies: [HK-01]
    url: http://www.gstatic.com/generate_204
    interval: 300
    tolerance: 120
rules:
  - DOMAIN-SUFFIX,twitter.com,节点选择
  - GEOIP,CN,DIRECT
  - MATCH,节点选择
"#;

// ---- #593：DNS/hosts 语义门禁 ----

/// issue 场景夹具：内网 DNS、nameserver-policy、hosts——转换必须
/// 明确拒绝（不再"成功但丢配置"），且错误不回显具体地址。
const INTERNAL_DNS: &str = r#"
mixed-port: 7897
dns:
  nameserver: [10.11.12.13]
  nameserver-policy: {'+.internal.example': 10.11.12.13}
hosts:
  db.internal.example: 10.1.1.9
proxies:
  - name: "HK-01"
    type: ss
    server: a.example.com
    port: 8388
    cipher: aes-128-gcm
    password: pw1
rules:
  - MATCH,HK-01
"#;

#[test]
fn internal_dns_and_hosts_are_rejected_without_echoing_values() {
    let err = convert_to_singbox(INTERNAL_DNS, 7897, false, None).unwrap_err();
    let message = err.to_string();
    assert!(message.contains("dns"), "应点名 dns 字段：{message}");
    assert!(message.contains("hosts"), "应点名 hosts 字段：{message}");
    // 不回显敏感/内网值
    assert!(
        !message.contains("10.11.12.13"),
        "不得回显内网 DNS：{message}"
    );
    assert!(!message.contains("10.1.1.9"), "不得回显内网映射：{message}");
    assert!(message.contains("保持 mihomo"), "应给出处理建议：{message}");
}

#[test]
fn default_dns_without_custom_segments_still_converts() {
    // 无 dns/hosts/sniffer/tun 段：转换器固定 DNS 是当前等价兜底，
    // 行为不变（#593 验收「默认 DNS」）
    let out = convert_to_singbox(SAMPLE, 7897, false, None).unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    assert!(v["dns"]["servers"].is_array());
}

#[test]
fn empty_hosts_and_disabled_sniffer_pass() {
    let yaml = r#"
mixed-port: 7897
hosts: {}
sniffer:
  enable: false
tun:
  enable: false
proxies:
  - name: "HK-01"
    type: ss
    server: a.example.com
    port: 8388
    cipher: aes-128-gcm
    password: pw1
rules:
  - MATCH,HK-01
"#;
    convert_to_singbox(yaml, 7897, false, None).unwrap();
}

#[test]
fn enabled_sniffer_or_tun_are_rejected() {
    let sniffer = r#"
mixed-port: 7897
sniffer:
  enable: true
proxies:
  - name: "HK-01"
    type: ss
    server: a.example.com
    port: 8388
    cipher: aes-128-gcm
    password: pw1
rules:
  - MATCH,HK-01
"#;
    let err = convert_to_singbox(sniffer, 7897, false, None).unwrap_err();
    assert!(err.to_string().contains("sniffer"));

    let tun = r#"
mixed-port: 7897
tun:
  enable: true
proxies:
  - name: "HK-01"
type: ss
server: a.example.com
port: 8388
cipher: aes-128-gcm
password: pw1
rules:
  - MATCH,HK-01
"#;
    let err = convert_to_singbox(tun, 7897, false, None).unwrap_err();
    assert!(err.to_string().contains("tun"));
}

#[test]
fn disabled_dns_is_still_rejected_conservatively() {
    // dns.enable=false 时 mihomo 用系统解析——转换器固定公网 DNS 会
    // 改变出口语义（泄漏企业 DNS），保守拒绝。
    let yaml = r#"
mixed-port: 7897
dns:
  enable: false
proxies:
  - name: "HK-01"
    type: ss
    server: a.example.com
    port: 8388
    cipher: aes-128-gcm
    password: pw1
rules:
  - MATCH,HK-01
"#;
    let err = convert_to_singbox(yaml, 7897, false, None).unwrap_err();
    assert!(err.to_string().contains("dns"));
}

#[test]
fn invalid_dns_type_is_rejected_without_panic() {
    let yaml = r#"
mixed-port: 7897
dns: "broken-string-value"
proxies:
  - name: "HK-01"
    type: ss
    server: a.example.com
    port: 8388
    cipher: aes-128-gcm
    password: pw1
rules:
  - MATCH,HK-01
"#;
    let err = convert_to_singbox(yaml, 7897, false, None).unwrap_err();
    assert!(err.to_string().contains("dns"));
}

#[test]
fn renders_unsupported_fields_error_distinct_from_yaml_error() {
    // render 层透传：UnsupportedFields 不伪装成 InvalidYaml
    let mut store = crate::model::StoreSchema::default();
    store.engine.engine = crate::model::Engine::SingBox;
    store.profiles.push(crate::model::Profile {
        id: "p".into(),
        name: "p".into(),
        kind: crate::model::ProfileKind::Local,
        url: None,
        content: INTERNAL_DNS.into(),
        update_interval_min: 0,
        override_ids: Vec::new(),
        last_updated: None,
        traffic: None,
        last_update: None,
        trust_inbounds: false,
    });
    store.active_profile = Some("p".into());
    let err = match crate::render::render_config(&store) {
        Err(e) => e,
        Ok(_) => panic!("expected UnsupportedFields error"),
    };
    assert!(matches!(
        err,
        crate::render::RenderError::UnsupportedFields { .. }
    ));
}

#[test]
fn unsupported_or_malformed_sections_are_rejected_without_values() {
    for (key, value) in [
        ("dns", "{ipv6: true}"),
        ("dns", "{nameserver: ['2001:db8::53']}"),
        ("hosts", "[private.invalid]"),
        ("hosts", "'private.invalid'"),
        ("sniffer", "{enable: 'true'}"),
        ("sniffer", "{enable: 1}"),
        ("sniffer", "'private.invalid'"),
        ("tun", "{enable: 'false'}"),
        ("tun", "{enable: null}"),
        ("tun", "[private.invalid]"),
    ] {
        let input = format!("{SAMPLE}\n{key}: {value}\n");
        let error = convert_to_singbox(&input, 7897, false, None).unwrap_err();
        assert!(matches!(error, ConvertError::UnsupportedFields { .. }));
        assert!(error.to_string().contains(key));
        assert!(!error.to_string().contains("private.invalid"));
    }
}

#[test]
fn native_singbox_dns_and_hosts_bypass_clash_conversion_gate() {
    let mut store = crate::model::StoreSchema::default();
    store.engine.engine = crate::model::Engine::SingBox;
    store.active_profile = Some("native".into());
    store.profiles.push(crate::model::Profile {
        id: "native".into(),
        name: "native".into(),
        kind: crate::model::ProfileKind::Local,
        url: None,
        content: r#"{
                "outbounds": [{"type":"direct","tag":"DIRECT"}],
                "dns": {"servers":[{"type":"hosts","tag":"local","predefined":{
                    "internal.invalid":"10.0.0.1"
                }}]}
            }"#
        .into(),
        update_interval_min: 0,
        override_ids: Vec::new(),
        last_updated: None,
        traffic: None,
        last_update: None,
        trust_inbounds: false,
    });
    let rendered = crate::render::render_config(&store).unwrap();
    let document: Value = serde_json::from_str(&rendered.config).unwrap();
    assert_eq!(
        document["dns"]["servers"][0]["predefined"]["internal.invalid"],
        "10.0.0.1"
    );
}

#[test]
fn converts_core_structure() {
    let out = convert_to_singbox(SAMPLE, 7897, false, None).unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();

    // inbound
    assert_eq!(v["inbounds"][0]["type"], "mixed");
    assert_eq!(v["inbounds"][0]["listen_port"], 7897);
    assert_eq!(v["inbounds"][0]["listen"], "127.0.0.1");

    // outbounds：2 节点 + 2 组 + DIRECT
    let obs = v["outbounds"].as_array().unwrap();
    assert_eq!(obs.len(), 5);
    assert!(obs
        .iter()
        .any(|o| o["type"] == "shadowsocks" && o["tag"] == "HK-01"));
    assert!(obs
        .iter()
        .any(|o| o["type"] == "trojan" && o["tag"] == "JP-Trojan"));
    assert!(obs
        .iter()
        .any(|o| o["type"] == "selector" && o["tag"] == "节点选择"));
    assert!(obs
        .iter()
        .any(|o| o["type"] == "urltest" && o["tag"] == "自动"));
    assert!(obs.iter().any(|o| o["type"] == "direct"));

    // 组引用：显式 DIRECT 保留为成员，顺序与源一致
    let sel = obs.iter().find(|o| o["tag"] == "节点选择").unwrap();
    assert_eq!(sel["outbounds"], json!(["HK-01", "JP-Trojan", "DIRECT"]));
    // 自动组：纯代理成员，转换不得追加直连候选（#489）
    let auto = obs.iter().find(|o| o["tag"] == "自动").unwrap();
    assert_eq!(auto["outbounds"], json!(["HK-01"]));
    assert_eq!(auto["tolerance"], 120);

    // route
    let rules = v["route"]["rules"].as_array().unwrap();
    assert!(rules.iter().any(|r| r["domain_suffix"]
        .as_array()
        .map(|a| a[0] == "twitter.com")
        .unwrap_or(false)));
    assert!(rules.iter().any(|r| r["rule_set"]
        .as_array()
        .map(|a| a[0] == "geoip-cn")
        .unwrap_or(false)));
    // MATCH,节点选择（两段）→ route.final = 节点选择
    assert_eq!(v["route"]["final"], "节点选择");
}

#[test]
fn allow_lan_binds_wildcard() {
    let out = convert_to_singbox(SAMPLE, 7897, true, None).unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["inbounds"][0]["listen"], "::");
}

#[test]
fn unsupported_proxy_fails_loudly() {
    let yaml = "proxies:\n  - name: x\n    type: snell\n    server: s\n    port: 1\n";
    let err = convert_to_singbox(yaml, 7897, false, None).unwrap_err();
    assert!(matches!(err, ConvertError::UnsupportedProxy(ref t) if t == "snell"));
}

#[test]
fn match_rule_becomes_final() {
    let out = convert_to_singbox(SAMPLE, 7897, false, None).unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    let rules = v["route"]["rules"].as_array().unwrap();
    // MATCH 不产生规则条目（用 final），这里应有 2 条
    assert_eq!(rules.len(), 2);
}

// sing-box 1.14 移除了 DNS 规则的 outbound 匹配项，域名解析出口改用
// route.default_domain_resolver；此回归锁住该迁移（内核会 FATAL 拒启）。
/// #544 联调发现：真实订阅规则引用 mihomo 内置 REJECT 出站（反广告
/// 规则），转换时自动补 block 出站而不是报「目标出站未定义」。
#[test]
fn reject_rules_use_action_reject_without_legacy_block_outbound() {
    let cfg = r#"mixed-port: 7898
proxies:
  - name: HK-01
    type: ss
    server: 1.2.3.4
    port: 5
    cipher: aes-128-gcm
    password: p
rules:
  - DOMAIN,s1.example.com,DIRECT
  - DOMAIN,api.ip.sb,REJECT
  - DOMAIN,api.ipapi.co,REJECT
  - MATCH,HK-01"#;
    let out = convert_to_singbox(cfg, 7898, false, None).unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    let obs = v["outbounds"].as_array().unwrap();
    assert!(
        obs.iter()
            .all(|o| o["type"] != "block" && o["tag"] != "REJECT"),
        "sing-box 1.14 不得再生成 legacy block 出站"
    );
    let route = v["route"]["rules"].as_array().unwrap();
    let reject_rules: Vec<_> = route.iter().filter(|r| r["action"] == "reject").collect();
    assert_eq!(
        reject_rules.len(),
        2,
        "两条 REJECT 规则都应映射为 action=reject"
    );
    assert!(reject_rules.iter().all(|r| r.get("outbound").is_none()));
}

#[test]
fn reject_match_rule_uses_tail_action_and_safe_detour() {
    let without_groups = r#"proxies:
  - name: HK-01
    type: ss
    server: 1.2.3.4
    port: 5
    cipher: aes-128-gcm
    password: p
rules:
  - GEOSITE,cn,DIRECT
  - MATCH,REJECT"#;
    let v: Value =
        serde_json::from_str(&convert_to_singbox(without_groups, 7898, false, None).unwrap())
            .unwrap();
    assert!(v["outbounds"]
        .as_array()
        .unwrap()
        .iter()
        .all(|o| o["type"] != "block" && o["tag"] != "REJECT"));
    assert_eq!(v["route"]["final"], "DIRECT");
    assert_eq!(
        v["route"]["rules"].as_array().unwrap().last().unwrap(),
        &json!({"action": "reject"})
    );
    assert!(v["dns"]["servers"][0].get("detour").is_none());
    assert!(v["route"]["rule_set"][0].get("download_detour").is_none());

    let with_group = r#"proxies:
  - name: HK-01
    type: ss
    server: 1.2.3.4
    port: 5
    cipher: aes-128-gcm
    password: p
proxy-groups:
  - name: Proxy
    type: select
    proxies: [HK-01]
rules:
  - GEOSITE,cn,DIRECT
  - MATCH,REJECT"#;
    let v2: Value =
        serde_json::from_str(&convert_to_singbox(with_group, 7898, false, None).unwrap()).unwrap();
    assert_eq!(v2["dns"]["servers"][0]["detour"], "Proxy");
    assert_eq!(v2["route"]["rule_set"][0]["download_detour"], "Proxy");
    assert_eq!(
        v2["route"]["rules"].as_array().unwrap().last().unwrap(),
        &json!({"action": "reject"})
    );
}

#[test]
fn no_deprecated_outbound_dns_rule() {
    let out = convert_to_singbox(SAMPLE, 7897, false, None).unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        v["dns"]["rules"],
        Value::Null,
        "不应生成 outbound:any DNS 规则"
    );
    assert_eq!(v["route"]["default_domain_resolver"], "local-dns");
}

// GEOIP/GEOSITE 规则引用的规则集必须带定义；默认 remote（sing-box 自下载），
// URL 走 gh-proxy 镜像；MATCH 主出站非 DIRECT 时作为 download_detour。
#[test]
fn rule_set_refs_get_remote_defs() {
    let out = convert_to_singbox(SAMPLE, 7897, false, None).unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    let defs = v["route"]["rule_set"]
        .as_array()
        .expect("应有 rule_set 定义");
    assert!(defs.iter().any(|d| d["tag"] == "geoip-cn"
        && d["type"] == "remote"
        && d["format"] == "binary"
        && d["url"]
            .as_str()
            .map(|u| u.contains("gh-proxy.com") && u.ends_with("/geo/geoip/cn.srs"))
            .unwrap_or(false)));
    // SAMPLE 的 MATCH → 节点选择（非 DIRECT）→ download_detour 跟随
    assert!(defs[0]
        .get("download_detour")
        .map(|d| d == "节点选择")
        .unwrap_or(false));
    assert_eq!(defs.len(), 1, "SAMPLE 只引用 geoip-cn");
}

// MATCH → DIRECT 时：DNS 不带 detour（空 direct 出站会被 sing-box 拒绝），
// 规则集 download_detour 也省略。
#[test]
fn direct_final_omits_detours() {
    let yaml = "proxies:\n  - name: a\n    type: ss\n    server: s\n    port: 1\n    cipher: aes-128-gcm\n    password: p\nrules:\n  - GEOIP,CN,DIRECT\n  - MATCH,DIRECT\n";
    let out = convert_to_singbox(yaml, 7897, false, None).unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    assert!(v["dns"]["servers"][0].get("detour").is_none());
    assert!(v["route"]["rule_set"][0].get("download_detour").is_none());
}
// ===== #489：策略组成员与选路语义 =====

fn url_test_config(tolerance: &str) -> String {
    format!(
        "proxies:\n  - name: a\n    type: ss\n    server: s\n    port: 1\n    cipher: aes-128-gcm\n    password: p\nproxy-groups:\n  - name: auto\n    type: url-test\n    proxies: [a]\n{tolerance}rules:\n  - MATCH,auto\n"
    )
}

// 合法边界按值透传，自动组不得被追加直连候选。
#[test]
fn url_test_keeps_proxy_only_members_and_valid_tolerance() {
    for tolerance in [1, 120, 65535] {
        let yaml = url_test_config(&format!("    tolerance: {tolerance}\n"));
        let out = convert_to_singbox(&yaml, 7897, false, None).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let auto = v["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["tag"] == "auto")
            .unwrap();
        assert_eq!(auto["type"], "urltest");
        assert_eq!(auto["outbounds"], json!(["a"]));
        assert_eq!(auto["tolerance"], tolerance);
    }
}

#[test]
fn zero_and_default_tolerance_reject_semantic_change() {
    for tolerance in ["", "    tolerance: 0\n", "    tolerance: null\n"] {
        let err = convert_to_singbox(&url_test_config(tolerance), 7897, false, None).unwrap_err();
        assert!(
            matches!(err, ConvertError::UnsupportedGroup(ref m)
                if m.contains("auto") && m.contains("tolerance")
                    && m.contains("0") && m.contains("50ms")
                    && m.contains("mihomo") && m.contains("1..65535")),
            "unexpected: {err}"
        );
    }
}

#[test]
fn invalid_tolerance_reports_group_field_and_value() {
    for tolerance in [
        "-1",
        "65536",
        "18446744073709551615",
        "1.5",
        "\"50\"",
        "true",
    ] {
        let yaml = url_test_config(&format!("    tolerance: {tolerance}\n"));
        let err = convert_to_singbox(&yaml, 7897, false, None).unwrap_err();
        assert!(
            matches!(err, ConvertError::InvalidGroup(ref m)
                if m.contains("auto") && m.contains("tolerance")
                    && m.contains(tolerance) && m.contains("0..65535")),
            "unexpected: {err}"
        );
    }
}

// 显式引用 DIRECT 的组保留直连成员；规则里的 DIRECT 不受影响。
#[test]
fn explicit_direct_member_survives() {
    let yaml = "proxies:\n  - name: a\n    type: ss\n    server: s\n    port: 1\n    cipher: aes-128-gcm\n    password: p\nproxy-groups:\n  - name: manual\n    type: select\n    proxies: [a, DIRECT]\nrules:\n  - MATCH,manual\n";
    let out = convert_to_singbox(yaml, 7897, false, None).unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    let manual = v["outbounds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["tag"] == "manual")
        .unwrap();
    assert_eq!(manual["outbounds"], json!(["a", "DIRECT"]));
    assert_eq!(v["route"]["final"], "manual");
}

// fallback / load-balance 无 sing-box 等价类型：拒绝转换并点名策略组，
// 不再静默降级成 selector 丢失自动选路语义。
#[test]
fn fallback_and_load_balance_fail_with_group_name() {
    for kind in ["fallback", "load-balance"] {
        let yaml = format!(
            "proxies:\n  - name: a\n    type: ss\n    server: s\n    port: 1\n    cipher: aes-128-gcm\n    password: p\nproxy-groups:\n  - name: 分流组\n    type: {kind}\n    proxies: [a]\nrules:\n  - MATCH,分流组\n"
        );
        let err = convert_to_singbox(&yaml, 7897, false, None).unwrap_err();
        assert!(
            matches!(err, ConvertError::UnsupportedGroup(ref m) if m.contains("分流组") && m.contains(kind)),
            "unexpected: {err}"
        );
    }
}

// 空组与未知成员引用：可定位到策略组名，而不是静默并入 DIRECT 兜底。
#[test]
fn empty_group_and_unknown_member_fail_locatably() {
    let empty = "proxies:\n  - name: a\n    type: ss\n    server: s\n    port: 1\n    cipher: aes-128-gcm\n    password: p\nproxy-groups:\n  - name: 空组\n    type: select\n    proxies: []\nrules:\n  - MATCH,空组\n";
    let err = convert_to_singbox(empty, 7897, false, None).unwrap_err();
    assert!(
        matches!(err, ConvertError::InvalidGroup(ref m) if m.contains("空组") && m.contains("没有成员")),
        "unexpected: {err}"
    );

    let unknown = "proxies:\n  - name: a\n    type: ss\n    server: s\n    port: 1\n    cipher: aes-128-gcm\n    password: p\nproxy-groups:\n  - name: 组\n    type: select\n    proxies: [ghost]\nrules:\n  - MATCH,组\n";
    let err = convert_to_singbox(unknown, 7897, false, None).unwrap_err();
    assert!(
        matches!(err, ConvertError::InvalidGroup(ref m) if m.contains("组」") && m.contains("ghost")),
        "unexpected: {err}"
    );
}

// 整段 proxy-groups 解析失败必须报错，不得静默丢组（旧 unwrap_or_default）。
#[test]
fn malformed_proxy_groups_fail_loudly() {
    let yaml = "proxies:\n  - name: a\n    type: ss\n    server: s\n    port: 1\n    cipher: aes-128-gcm\n    password: p\nproxy-groups:\n  - name: 组\n    type: select\n    proxies: invalid\nrules:\n  - MATCH,组\n";
    let err = convert_to_singbox(yaml, 7897, false, None).unwrap_err();
    assert!(
        matches!(err, ConvertError::Parse(ref m) if m.contains("proxy-groups")),
        "unexpected: {err}"
    );
}

// ===== #500：策略组行为字段等价映射或可定位拒绝 =====

/// issue 夹具：include-all-proxies 可展开，disable-udp 必须拒绝。
#[test]
fn issue_fixture_disable_udp_fails_locatably() {
    let yaml = "proxies:\n  - name: node-a\n    type: ss\n    server: s\n    port: 1\n    cipher: aes-128-gcm\n    password: p\n  - name: node-b\n    type: ss\n    server: s\n    port: 2\n    cipher: aes-128-gcm\n    password: p\nproxy-groups:\n  - {name: selected, type: select, proxies: [node-a], include-all-proxies: true, disable-udp: true}\n  - {name: auto, type: url-test, proxies: [node-a, node-b], tolerance: 120, interval: 10, expected-status: 204}\nrules:\n  - MATCH,selected\n";
    let err = convert_to_singbox(yaml, 7897, false, None).unwrap_err();
    assert!(
        matches!(err, ConvertError::UnsupportedGroup(ref m)
            if m.contains("selected") && m.contains("disable-udp")
                && m.contains("true") && m.contains("UDP")),
        "unexpected: {err}"
    );
}

#[test]
fn selectors_keep_mihomo_membership_order_and_default() {
    let yaml = r#"
proxies:
  - {name: z, type: http, server: 127.0.0.1, port: 8001}
  - {name: a, type: http, server: 127.0.0.1, port: 8002}
proxy-groups:
  - {name: all, type: select, include-all-proxies: true}
  - {name: explicit, type: select, proxies: [z, DIRECT], include-all-proxies: true, default-selected: a}
  - {name: stale, type: select, proxies: [z, a], default-selected: missing}
rules: ['MATCH,all']
"#;
    let out = convert_to_singbox(yaml, 7897, false, None).unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    for (tag, members, default) in [
        ("all", json!(["a", "z"]), "a"),
        ("explicit", json!(["z", "DIRECT", "a", "z"]), "a"),
        ("stale", json!(["z", "a"]), "z"),
    ] {
        let group = v["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["tag"] == tag)
            .unwrap();
        assert_eq!(group["outbounds"], members, "{tag}");
        assert_eq!(group["default"], default, "{tag}");
    }
}

#[test]
fn include_all_without_nodes_rejects_implicit_fallback() {
    let yaml = "proxies: []\nproxy-groups:\n  - {name: all, type: select, include-all-proxies: true}\nrules: ['MATCH,all']\n";
    let err = convert_to_singbox(yaml, 7897, false, None).unwrap_err();
    assert!(
        matches!(err, ConvertError::UnsupportedGroup(ref m)
        if m.contains("all」") && m.contains("include-all-proxies = true")),
        "{err}"
    );
}

/// 成员来源与过滤字段：提供者不在转换模型内，一律可定位拒绝。
#[test]
fn membership_source_fields_fail_locatably() {
    let base = "proxies:\n  - name: a\n    type: ss\n    server: s\n    port: 1\n    cipher: aes-128-gcm\n    password: p\nproxy-groups:\n  - name: 组\n    type: select\n    proxies: [a]\n{extra}rules:\n  - MATCH,组\n";
    for (extra, field, value) in [
        ("    include-all: true\n", "include-all", "true"),
        (
            "    include-all-providers: true\n",
            "include-all-providers",
            "true",
        ),
        ("    use: [provider-a]\n", "use", "provider-a"),
        (
            "    include-all-proxies: true\n    filter: \".*HK\"\n",
            "filter",
            ".*HK",
        ),
        ("    exclude-filter: HK\n", "exclude-filter", "HK"),
        ("    exclude-type: ss\n", "exclude-type", "ss"),
        ("    empty-fallback: DIRECT\n", "empty-fallback", "DIRECT"),
    ] {
        let yaml = base.replace("{extra}", extra);
        let err = convert_to_singbox(&yaml, 7897, false, None).unwrap_err();
        assert!(
            matches!(err, ConvertError::UnsupportedGroup(ref m)
                if m.contains("组」") && m.contains(field) && m.contains(value)),
            "{field}: unexpected: {err}"
        );
    }
}

#[test]
fn health_and_udp_fields_fail_with_value() {
    let base = "proxies:\n  - name: a\n    type: ss\n    server: s\n    port: 1\n    cipher: aes-128-gcm\n    password: p\nproxy-groups:\n  - name: auto\n    type: url-test\n    proxies: [a]\n{extra}rules:\n  - MATCH,auto\n";
    for (extra, field, value) in [
        ("    expected-status: 204\n", "expected-status", "204"),
        ("    disable-udp: true\n", "disable-udp", "true"),
        ("    lazy: false\n", "lazy", "false"),
        ("    timeout: 6000\n", "timeout", "6000"),
        ("    max-failed-times: 1\n", "max-failed-times", "1"),
    ] {
        let yaml = base.replace("{extra}", extra);
        let err = convert_to_singbox(&yaml, 7897, false, None).unwrap_err();
        assert!(
            matches!(err, ConvertError::UnsupportedGroup(ref m)
                if m.contains("auto」") && m.contains(field) && m.contains(value)),
            "{field}: unexpected: {err}"
        );
    }
}

#[test]
fn urltest_interval_passthrough_and_mihomo_defaults() {
    let base = "proxies:\n  - name: a\n    type: ss\n    server: s\n    port: 1\n    cipher: aes-128-gcm\n    password: p\nproxy-groups:\n  - name: auto\n    type: url-test\n    proxies: [a]\n    tolerance: 120\n{extra}rules:\n  - MATCH,auto\n";

    for (extra, interval, idle_timeout) in [
        ("    interval: 10\n", "10s", Value::Null),
        ("", "300s", Value::Null),
        ("    interval: 0\n    url: ''\n    expected-status: '*'\n    disable-udp: false\n    lazy: true\n    filter: ''\n    include-all-providers: false\n    exclude-type: ''\n    timeout: 0\n", "300s", Value::Null),
        ("    interval: 3600\n", "3600s", json!("3600s")),
    ] {
        let yaml = base.replace("{extra}", extra);
        let out = convert_to_singbox(&yaml, 7897, false, None).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let auto = v["outbounds"].as_array().unwrap().iter().find(|o| o["tag"] == "auto").unwrap();
        assert_eq!(auto["interval"], interval);
        assert_eq!(auto["idle_timeout"], idle_timeout);
        assert_eq!(auto["url"], "https://www.gstatic.com/generate_204");
    }

    for bad_interval in ["-1", "1.5", "9223372037"] {
        let yaml = base.replace("{extra}", &format!("    interval: {bad_interval}\n"));
        let err = convert_to_singbox(&yaml, 7897, false, None).unwrap_err();
        assert!(
            matches!(err, ConvertError::InvalidGroup(ref m)
            if m.contains("auto」") && m.contains(&format!("interval={bad_interval}"))),
            "{err}"
        );
    }
}

/// select 上的 url/interval（健康检查配置）：selector 无对应字段，拒绝。
#[test]
fn select_health_fields_fail_locatably() {
    let base = "proxies:\n  - name: a\n    type: ss\n    server: s\n    port: 1\n    cipher: aes-128-gcm\n    password: p\nproxy-groups:\n  - name: manual\n    type: select\n    proxies: [a]\n{extra}rules:\n  - MATCH,manual\n";
    for (extra, field) in [
        ("    url: http://www.gstatic.com/generate_204\n", "url"),
        ("    interval: 300\n", "interval"),
    ] {
        let yaml = base.replace("{extra}", extra);
        let err = convert_to_singbox(&yaml, 7897, false, None).unwrap_err();
        assert!(
            matches!(err, ConvertError::UnsupportedGroup(ref m)
                if m.contains("manual」") && m.contains(field)),
            "{field}: unexpected: {err}"
        );
    }
}

/// #508：规则段混入非字符串（如覆写脚本误写 false）必须报错并给出
/// 序号——不得静默清空规则后回退 DIRECT 直连。
#[test]
fn non_string_rule_fails_with_index() {
    let base = r#"
proxies:
  - {name: node, type: http, server: 127.0.0.1, port: 9001}
rules:
  - MATCH,node
  - false
"#;
    let err = convert_to_singbox(base, 7897, false, None).unwrap_err();
    assert!(
        err.to_string().contains("第 2 条") && err.to_string().contains("bool"),
        "错误应指明第 2 条规则与实际类型：{err}"
    );
}

/// #508：规则段整体类型错误（字符串而非列表）也明确报错。
#[test]
fn rules_section_wrong_type_fails() {
    let base = "rules: MATCH,node\nproxies: []\n";
    let err = convert_to_singbox(base, 7897, false, None).unwrap_err();
    assert!(err.to_string().contains("rules 段类型错误"), "{err}");
}

/// #508：合法形态不回归——缺省、空列表、显式 MATCH,DIRECT 都正常。
#[test]
fn legal_rules_forms_still_convert() {
    // 缺省
    let no_rules = "proxies:\n  - {name: n, type: http, server: 127.0.0.1, port: 1}\n";
    let out: serde_json::Value =
        serde_json::from_str(&convert_to_singbox(no_rules, 7897, false, None).unwrap()).unwrap();
    assert_eq!(out["route"]["final"], "DIRECT");
    // 空列表
    let empty = "rules: []\nproxies:\n  - {name: n, type: http, server: 127.0.0.1, port: 1}\n";
    let out: serde_json::Value =
        serde_json::from_str(&convert_to_singbox(empty, 7897, false, None).unwrap()).unwrap();
    assert_eq!(out["route"]["final"], "DIRECT");
    // 显式 MATCH,DIRECT
    let explicit = "rules:\n  - MATCH,DIRECT\nproxies:\n  - {name: n, type: http, server: 127.0.0.1, port: 1}\n";
    let out: serde_json::Value =
        serde_json::from_str(&convert_to_singbox(explicit, 7897, false, None).unwrap()).unwrap();
    assert_eq!(out["route"]["final"], "DIRECT");
}

#[test]
fn invalid_rule_syntax_never_falls_back_to_direct() {
    for (rules, expected) in [
        ("[MATCH]", "缺少目标出站"),
        ("['MATCH,']", "缺少目标出站"),
        ("['MATCH,unknown']", "目标出站未定义"),
        ("['DOMAIN,example.test,unknown']", "目标出站未定义"),
        ("['MATCH,node', 'MATCH,DIRECT']", "MATCH 必须位于最后"),
        (
            "['MATCH,node', 'DOMAIN,example.test,DIRECT']",
            "MATCH 必须位于最后",
        ),
        ("['IP-CIDR,127.0.0.0/8,node,no-resolve']", "额外参数"),
        ("['MATCH,node,DIRECT']", "额外参数"),
    ] {
        let yaml = format!(
            "proxies: [{{name: node, type: http, server: 127.0.0.1, port: 9001}}]\nrules: {rules}"
        );
        let err = convert_to_singbox(&yaml, 7897, false, None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("第 1 条") && err.contains(expected), "{err}");
    }
}

/// #509：VLESS + network: ws → transport 等价转换（path + Host 头）。
#[test]
fn vless_ws_transport_is_converted() {
    let base = r#"
proxies:
  - name: node
    type: vless
    server: 127.0.0.1
    port: 9001
    uuid: b06ca1c3-3493-4f4d-a011-1198d90f10f5
    network: ws
    ws-opts:
      path: /proxy
      headers:
        Host: example.test
rules: ['MATCH,node']
"#;
    let out: serde_json::Value =
        serde_json::from_str(&convert_to_singbox(base, 7897, false, None).unwrap()).unwrap();
    let proxy = &out["outbounds"][0];
    assert_eq!(proxy["type"], "vless");
    assert_eq!(proxy["transport"]["type"], "ws");
    assert_eq!(proxy["transport"]["path"], "/proxy");
    assert_eq!(proxy["transport"]["headers"]["Host"], "example.test");
}

/// mihomo 允许省略 ws-opts，默认 WebSocket 路径为 /。
#[test]
fn ws_without_path_uses_root() {
    let base = r#"
proxies:
  - name: node
    type: vless
    server: 127.0.0.1
    port: 9001
    uuid: b06ca1c3-3493-4f4d-a011-1198d90f10f5
    network: ws
rules: ['MATCH,node']
"#;
    let config: Value =
        serde_json::from_str(&convert_to_singbox(base, 7897, false, None).unwrap()).unwrap();
    assert_eq!(config["outbounds"][0]["transport"]["path"], "/");
}

/// #509：不支持的传输（grpc 等）预检拒绝并报协议与字段。
#[test]
fn unsupported_network_is_rejected() {
    let base = r#"
proxies:
  - name: node
    type: vless
    server: 127.0.0.1
    port: 9001
    uuid: b06ca1c3-3493-4f4d-a011-1198d90f10f5
    network: grpc
    grpc-opts:
      grpc-service-name: x
rules: ['MATCH,node']
"#;
    let err = convert_to_singbox(base, 7897, false, None).unwrap_err();
    assert!(
        err.to_string().contains("network")
            && err.to_string().contains("vless")
            && err.to_string().contains("node"),
        "{err}"
    );
}

#[test]
fn websocket_preserves_headers_and_tls_name_precedence() {
    let yaml = r#"
proxies:
  - name: node
    type: vmess
    server: 127.0.0.1
    port: 443
    uuid: b06ca1c3-3493-4f4d-a011-1198d90f10f5
    alterId: 4
    network: ws
    tls: true
    servername: sni.example.test
    ws-opts:
      path: /proxy
      headers: {hOsT: ws.example.test, X-Route: blue}
rules: ['MATCH,node']
"#;
    for (input, expected_sni) in [
        (yaml.to_string(), "sni.example.test"),
        (
            yaml.replace("    servername: sni.example.test\n", ""),
            "ws.example.test",
        ),
    ] {
        let config: Value =
            serde_json::from_str(&convert_to_singbox(&input, 7897, false, None).unwrap()).unwrap();
        let node = &config["outbounds"][0];
        assert_eq!(node["alter_id"], 4);
        assert_eq!(node["transport"]["headers"]["Host"], "ws.example.test");
        assert_eq!(node["transport"]["headers"]["x-route"], "blue");
        assert_eq!(node["transport"]["path"], "/proxy");
        assert_eq!(node["tls"]["server_name"], expected_sni);
    }

    let cleartext = yaml.replace("tls: true", "tls: false");
    let config: Value =
        serde_json::from_str(&convert_to_singbox(&cleartext, 7897, false, None).unwrap()).unwrap();
    assert!(config["outbounds"][0].get("tls").is_none());
}

#[test]
fn websocket_rejects_unsupported_options_without_echoing_values() {
    for (fields, expected) in [
        ("type: trojan, network: ws", "network"),
        ("type: vless, network: ws, flow: xtls-rprx-vision", "flow"),
        (
            "type: vmess, network: ws, global-padding: true",
            "global-padding",
        ),
        (
            "type: vless, network: ws, ws-opts: {path: '/proxy?ed=123&key=secret-marker'}",
            "ws-opts.path",
        ),
        (
            "type: vless, network: ws, ws-opts: {path: '/proxy?token=secret-marker'}",
            "ws-opts.path",
        ),
        (
            "type: vless, network: ws, ws-opts: {max-early-data: 128}",
            "ws-opts.max-early-data",
        ),
        (
            "type: vless, network: ws, ws-opts: {v2ray-http-upgrade: true}",
            "ws-opts.v2ray-http-upgrade",
        ),
        (
            "type: vless, network: ws, ws-opts: {headers: {Authorization: [secret-marker]}}",
            "ws-opts.headers",
        ),
        (
            "type: vless, network: ws, tls: true, name-cert-verify: secret-marker",
            "name-cert-verify",
        ),
    ] {
        let yaml = format!(
            "proxies: [{{name: node, server: 127.0.0.1, port: 9001, {fields}}}]\nrules: ['MATCH,node']"
        );
        let err = convert_to_singbox(&yaml, 7897, false, None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("node") && err.contains(expected), "{err}");
        assert!(!err.contains("secret-marker"), "{err}");
    }
}

/// #509：普通 TCP VLESS（无 network）不产生 transport——零回归。
#[test]
fn plain_vless_has_no_transport() {
    let base = r#"
proxies:
  - name: node
    type: vless
    server: 127.0.0.1
    port: 9001
    uuid: b06ca1c3-3493-4f4d-a011-1198d90f10f5
rules: ['MATCH,node']
"#;
    for input in [
        base.to_string(),
        base.replace("    type: vless", "    type: vless\n    network: tcp"),
    ] {
        let out: Value =
            serde_json::from_str(&convert_to_singbox(&input, 7897, false, None).unwrap()).unwrap();
        assert!(out["outbounds"][0].get("transport").is_none());
    }
}

#[test]
fn tcp_and_ws_vmess_vless_preserve_sni_and_servername() {
    let yaml = r#"
proxies:
  - name: tcp-vmess-servername
    type: vmess
    server: 1.2.3.4
    port: 8443
    uuid: b06ca1c3-3493-4f4d-a011-1198d90f10f5
    tls: true
    servername: sni-vm.example.test
  - name: tcp-vless-sni
    type: vless
    server: 1.2.3.5
    port: 443
    uuid: b06ca1c3-3493-4f4d-a011-1198d90f10f5
    tls: true
    sni: sni-vl.example.test
  - name: ws-vless-sni
    type: vless
    server: 1.2.3.6
    port: 443
    uuid: b06ca1c3-3493-4f4d-a011-1198d90f10f5
    network: ws
    tls: true
    sni: sni-ws.example.test
rules: ['MATCH,tcp-vmess-servername']
"#;
    let out: Value =
        serde_json::from_str(&convert_to_singbox(yaml, 7897, false, None).unwrap()).unwrap();
    assert_eq!(
        out["outbounds"][0]["tls"]["server_name"],
        "sni-vm.example.test"
    );
    assert_eq!(
        out["outbounds"][1]["tls"]["server_name"],
        "sni-vl.example.test"
    );
    assert_eq!(
        out["outbounds"][2]["tls"]["server_name"],
        "sni-ws.example.test"
    );

    use base64::{engine::general_purpose::STANDARD, Engine};
    let encoded = STANDARD.encode(
        json!({
            "add": "1.2.3.4",
            "port": 443,
            "id": "b06ca1c3-3493-4f4d-a011-1198d90f10f5",
            "ps": "SharedVMess",
            "tls": "tls",
            "sni": "shared-sni.example.test"
        })
        .to_string(),
    );
    let shared_yaml =
        crate::subscription::normalize_profile_content(&format!("vmess://{encoded}")).unwrap();
    let shared_out: Value =
        serde_json::from_str(&convert_to_singbox(&shared_yaml, 7897, false, None).unwrap())
            .unwrap();
    assert_eq!(
        shared_out["outbounds"][0]["tls"]["server_name"],
        "shared-sni.example.test"
    );
}

#[test]
fn tuic_outbound_converts_and_validates_required_fields() {
    let yaml = r#"
proxies:
  - name: tuic-node
    type: tuic
    server: tuic.example.test
    port: 443
    uuid: 00000000-0000-4000-8000-000000000001
    password: pw
    sni: sni.tuic.example.test
    alpn: [h3, hq]
    congestion-controller: bbr
    udp-relay-mode: native
    reduce-rtt: true
    heartbeat-interval: 10000
    skip-cert-verify: false
rules: ['MATCH,tuic-node']
"#;
    let out: Value =
        serde_json::from_str(&convert_to_singbox(yaml, 7897, false, None).unwrap()).unwrap();
    let tuic = &out["outbounds"][0];
    assert_eq!(tuic["type"], "tuic");
    assert_eq!(tuic["uuid"], "00000000-0000-4000-8000-000000000001");
    assert_eq!(tuic["password"], "pw");
    assert_eq!(tuic["congestion_control"], "bbr");
    assert_eq!(tuic["udp_relay_mode"], "native");
    assert_eq!(tuic["zero_rtt_handshake"], true);
    assert_eq!(tuic["heartbeat"], "10000ms");
    assert_eq!(tuic["tls"]["server_name"], "sni.tuic.example.test");
    assert_eq!(tuic["tls"]["alpn"], json!(["h3", "hq"]));

    let missing_uuid =
        "proxies: [{name: bad-tuic, type: tuic, server: a.test, port: 443, password: pw}]\n";
    assert!(convert_to_singbox(missing_uuid, 7897, false, None)
        .unwrap_err()
        .to_string()
        .contains("uuid"));
}

#[test]
fn protocol_fields_convert_or_reject_without_silent_drops() {
    let supported = r#"
proxies:
  - name: ss-uot
    type: ss
    server: 1.2.3.4
    port: 8388
    cipher: aes-128-gcm
    password: pw
    udp-over-tcp: true
    udp: false
    smux: { enabled: false }
  - name: hy2-bw
    type: hysteria2
    server: 1.2.3.5
    port: 443
    password: pw
    up: "100 Mbps"
    down: 200
    alpn: [h3]
    udp: false
  - name: trojan-alpn
    type: trojan
    server: 1.2.3.6
    port: 443
    password: pw
    alpn: [h2, http/1.1]
  - name: http-443-plain
    type: http
    server: 1.2.3.7
    port: 443
    udp: false
rules: ['MATCH,ss-uot']
"#;
    let out: Value =
        serde_json::from_str(&convert_to_singbox(supported, 7897, false, None).unwrap()).unwrap();
    assert_eq!(out["outbounds"][0]["udp_over_tcp"], true);
    assert_eq!(out["outbounds"][0]["network"], "tcp");
    assert_eq!(out["outbounds"][1]["up_mbps"], 100);
    assert_eq!(out["outbounds"][1]["down_mbps"], 200);
    assert_eq!(out["outbounds"][1]["tls"]["alpn"], json!(["h3"]));
    assert_eq!(out["outbounds"][1]["network"], "tcp");
    assert_eq!(
        out["outbounds"][2]["tls"]["alpn"],
        json!(["h2", "http/1.1"])
    );
    assert!(out["outbounds"][3].get("tls").is_none());
    assert!(out["outbounds"][3].get("network").is_none());

    for (snippet, expected) in [
        ("name: x, type: ss, server: a.test, port: 8388, cipher: aes-128-gcm, password: p, plugin: obfs", "plugin"),
        ("name: x, type: ss, server: a.test, port: 8388, cipher: aes-128-gcm, password: p, dialer-proxy: hop", "dialer-proxy"),
        ("name: x, type: ss, server: a.test, port: 8388, cipher: aes-128-gcm, password: p, smux: {enabled: true}", "smux"),
        ("name: x, type: trojan, server: a.test, port: 443, password: p, client-fingerprint: chrome", "client-fingerprint"),
        ("name: x, type: trojan, server: a.test, port: 443, password: p, ech-opts: {enable: true}", "ech-opts"),
        ("name: x, type: trojan, server: a.test, port: 443, password: p, ss-opts: {enabled: true}", "ss-opts"),
        ("name: x, type: hysteria2, server: a.test, port: 443, password: p, ports: 20000-30000", "ports"),
        ("name: x, type: hysteria2, server: a.test, port: 443, password: p, hop-interval: 30", "hop-interval"),
        ("name: x, type: hysteria2, server: a.test, port: 443, password: p, up: fast", "up"),
        ("name: x, type: vless, server: a.test, port: 443, uuid: 00000000-0000-4000-8000-000000000001, encryption: custom", "encryption"),
        ("name: x, type: vmess, server: a.test, port: 443, uuid: 00000000-0000-4000-8000-000000000001, encryption: custom", "encryption"),
        ("name: x, type: vmess, server: a.test, port: 443, uuid: 00000000-0000-4000-8000-000000000001, tls: true, fingerprint: abc", "fingerprint"),
        ("name: x, type: trojan, server: a.test, port: 443, password: p, encryption: custom", "encryption"),
        ("name: x, type: trojan, server: a.test, port: 443, password: p, flow: xtls-rprx-vision", "flow"),
        ("name: x, type: socks5, server: a.test, port: 1080, tls: true", "tls"),
    ] {
        let yaml = format!("proxies: [{{{snippet}}}]\nrules: ['MATCH,x']");
        let err = convert_to_singbox(&yaml, 7897, false, None).unwrap_err().to_string();
        assert!(err.contains(expected), "{snippet} -> {err}");
    }
}

#[test]
fn duplicate_and_reserved_proxy_names_are_rejected() {
    let dup_proxy = "proxies:\n  - {name: node-a, type: http, server: 127.0.0.1, port: 8001}\n  - {name: node-a, type: http, server: 127.0.0.1, port: 8002}\n";
    assert!(convert_to_singbox(dup_proxy, 7897, false, None).is_err());

    for reserved in ["DIRECT", "REJECT", ""] {
        let yaml = format!(
            "proxies: [{{name: '{reserved}', type: http, server: 127.0.0.1, port: 8001}}]\n"
        );
        assert!(convert_to_singbox(&yaml, 7897, false, None).is_err());
    }
}

#[test]
fn geoip_and_geosite_payloads_reject_injection_and_allow_valid_names() {
    let valid = r#"
proxies: [{name: n, type: http, server: 127.0.0.1, port: 8080}]
rules:
  - GEOIP,CN,DIRECT
  - GEOSITE,geolocation-!cn,n
  - GEOSITE,google@cn,DIRECT
  - MATCH,n
"#;
    let out: Value =
        serde_json::from_str(&convert_to_singbox(valid, 7897, false, None).unwrap()).unwrap();
    assert_eq!(out["route"]["rule_set"].as_array().unwrap().len(), 3);

    for bad in [
        "GEOIP,../evil,DIRECT",
        "GEOSITE,cn?foo=bar,DIRECT",
        "GEOSITE,cn#frag,DIRECT",
        "GEOSITE,cn/sub,DIRECT",
        "GEOSITE,a..b,DIRECT",
        "GEOIP,cn!,DIRECT",
    ] {
        let yaml = format!(
            "proxies: [{{name: n, type: http, server: 127.0.0.1, port: 8080}}]\nrules:\n  - {bad}\n  - MATCH,n\n"
        );
        let err = convert_to_singbox(&yaml, 7897, false, None)
            .unwrap_err()
            .to_string();
        assert!(!err.contains("evil") && !err.contains("foo=bar"), "{err}");
    }
}

fn singbox_114_validation_fixtures() -> Vec<(String, String)> {
    let clash_yaml = r#"
proxies:
  - name: ss-uot
    type: ss
    server: 127.0.0.1
    port: 8388
    cipher: aes-128-gcm
    password: pw
    udp-over-tcp: true
    udp: false
  - name: vmess-tcp
    type: vmess
    server: 127.0.0.1
    port: 8443
    uuid: 00000000-0000-4000-8000-000000000001
    tls: true
    servername: vm.example.test
  - name: vless-ws
    type: vless
    server: 127.0.0.1
    port: 8444
    uuid: 00000000-0000-4000-8000-000000000001
    network: ws
    tls: true
    sni: vl.example.test
  - name: trojan-node
    type: trojan
    server: 127.0.0.1
    port: 8445
    password: pw
    alpn: [h2, http/1.1]
  - name: hy2-node
    type: hysteria2
    server: 127.0.0.1
    port: 8446
    password: pw
    up: "50 Mbps"
    down: "100 Mbps"
    alpn: [h3]
  - name: tuic-node
    type: tuic
    server: 127.0.0.1
    port: 8447
    uuid: 00000000-0000-4000-8000-000000000001
    password: pw
    congestion-controller: bbr
    udp-relay-mode: native
    reduce-rtt: true
    heartbeat-interval: 10000
    alpn: [h3]
  - name: http-443
    type: http
    server: 127.0.0.1
    port: 8448
    udp: false
proxy-groups:
  - name: Proxy
    type: select
    include-all-proxies: true
rules:
  - DOMAIN,ads.example.test,REJECT
  - GEOSITE,cn,DIRECT
  - MATCH,Proxy
"#;
    let converted = convert_to_singbox(clash_yaml, 7897, false, None).unwrap();
    let mut fixtures = vec![("converted-all-protocols".to_string(), converted.clone())];

    let tun_rt = |native_ipv6| crate::RuntimeConfig {
        engine: crate::Engine::SingBox,
        tun_enable: true,
        native_ipv6,
        ..crate::RuntimeConfig::default()
    };
    for native_ipv6 in [true, false] {
        let rt_cfg = crate::runtime::apply_runtime(&converted, &tun_rt(native_ipv6)).unwrap();
        let rt_again = crate::runtime::apply_runtime(&rt_cfg, &tun_rt(native_ipv6)).unwrap();
        fixtures.push((format!("converted-tun-v6-{native_ipv6}"), rt_again));
    }

    let rt_v4 = crate::runtime::apply_runtime(&converted, &tun_rt(false)).unwrap();
    let rt_v4_to_v6 = crate::runtime::apply_runtime(&rt_v4, &tun_rt(true)).unwrap();
    fixtures.push(("converted-tun-v4-to-v6".to_string(), rt_v4_to_v6));

    let match_reject = convert_to_singbox(
        "proxies: [{name: n, type: http, server: 127.0.0.1, port: 8080}]\nrules: ['GEOSITE,cn,DIRECT', 'MATCH,REJECT']",
        7897,
        false,
        None,
    )
    .unwrap();
    fixtures.push(("converted-match-reject".to_string(), match_reject));

    let native_base = r#"{"inbounds":[{"type":"mixed","tag":"mixed-in","listen":"127.0.0.1","listen_port":7897}],"outbounds":[{"type":"direct","tag":"direct"}],"route":{"rules":[],"final":"direct"}}"#;
    let with_sets = crate::rule_sets::inject_json(
        native_base,
        &[
            crate::rule_sets::RuleSet {
                id: "blk".into(),
                name: "Block".into(),
                url: "https://example.test/blk.txt".into(),
                behavior: crate::rule_sets::Behavior::Domain,
                target: "REJECT".into(),
                enabled: true,
                interval_secs: 3600,
                payload: vec!["ads.example.test".into()],
                updated_at: 1,
                last_error: None,
            },
            crate::rule_sets::RuleSet {
                id: "dir".into(),
                name: "Direct".into(),
                url: "https://example.test/dir.txt".into(),
                behavior: crate::rule_sets::Behavior::Domain,
                target: "DIRECT".into(),
                enabled: true,
                interval_secs: 3600,
                payload: vec!["local.example.test".into()],
                updated_at: 1,
                last_error: None,
            },
        ],
    )
    .unwrap();
    let with_user = crate::user_rules::inject(
        &with_sets,
        &[crate::user_rules::UserRule {
            id: "u1".into(),
            kind: crate::user_rules::Kind::Domain,
            value: "u.example.test".into(),
            target: "REJECT".into(),
            enabled: true,
        }],
        true,
    )
    .unwrap();
    let with_proc = crate::process_rules::inject_json(
        &with_user,
        &[
            crate::ProcessRule {
                id: "p1".into(),
                process: "curl".into(),
                target: "DIRECT".into(),
            },
            crate::ProcessRule {
                id: "p2".into(),
                process: "badapp".into(),
                target: "REJECT".into(),
            },
        ],
    )
    .unwrap();
    fixtures.push(("native-rules-direct-and-reject".to_string(), with_proc));
    fixtures
}

#[test]
fn converted_and_native_configs_satisfy_singbox_114_schema_invariants() {
    use std::collections::HashSet;

    fn check_rule_entry(
        name: &str,
        rule: &Value,
        outbound_tags: &HashSet<&str>,
        rule_set_tags: &HashSet<&str>,
    ) {
        let action = rule.get("action").and_then(Value::as_str);
        if action == Some("reject") {
            assert!(
                rule.get("outbound").is_none(),
                "{name}: reject rule must not set outbound: {rule}"
            );
        }
        if let Some(out) = rule.get("outbound").and_then(Value::as_str) {
            assert_ne!(out, "REJECT", "{name}: legacy REJECT outbound in {rule}");
            assert!(
                outbound_tags.contains(out),
                "{name}: unknown outbound {out} in {rule}"
            );
            assert!(
                action.is_none(),
                "{name}: outbound rule must not also set action: {rule}"
            );
        }
        if let Some(sets) = rule.get("rule_set").and_then(Value::as_array) {
            for tag in sets {
                let tag = tag.as_str().expect("rule_set tag must be string");
                assert!(
                    rule_set_tags.contains(tag),
                    "{name}: missing rule_set {tag}"
                );
            }
        }
        if let Some(subrules) = rule.get("rules").and_then(Value::as_array) {
            for sub in subrules {
                check_rule_entry(name, sub, outbound_tags, rule_set_tags);
            }
        }
    }

    let fixtures = singbox_114_validation_fixtures();
    assert_eq!(fixtures.len(), 6);
    for (name, json_str) in fixtures {
        let doc: Value = serde_json::from_str(&json_str).expect("fixture must be valid JSON");
        assert!(doc.is_object(), "{name}: root must be object");

        let outbounds = doc["outbounds"].as_array().expect("outbounds array");
        assert!(!outbounds.is_empty(), "{name}: outbounds non-empty");
        let mut outbound_tags = HashSet::new();
        for o in outbounds {
            let kind = o["type"].as_str().expect("outbound type");
            assert!(
                kind != "block" && kind != "dns",
                "{name}: legacy outbound type {kind}"
            );
            let tag = o["tag"].as_str().expect("outbound tag");
            assert!(!tag.is_empty(), "{name}: empty outbound tag");
            assert!(
                outbound_tags.insert(tag),
                "{name}: duplicate outbound tag {tag}"
            );

            match kind {
                "http" => {
                    assert!(
                        o.get("network").is_none(),
                        "{name}: http outbound must omit network"
                    );
                }
                "tuic" => {
                    assert!(o["uuid"].as_str().is_some_and(|s| !s.is_empty()));
                    assert!(o["password"].as_str().is_some_and(|s| !s.is_empty()));
                    assert_eq!(o["tls"]["enabled"], true);
                    if let Some(hb) = o.get("heartbeat").and_then(Value::as_str) {
                        assert!(hb.ends_with("ms"), "{name}: bad tuic heartbeat {hb}");
                    }
                    for forbidden in [
                        "congestion-controller",
                        "udp-relay-mode",
                        "heartbeat-interval",
                        "reduce-rtt",
                    ] {
                        assert!(
                            o.get(forbidden).is_none(),
                            "{name}: raw mihomo key {forbidden} leaked into tuic"
                        );
                    }
                }
                "hysteria2" => {
                    assert_eq!(o["tls"]["enabled"], true);
                    for bw in ["up_mbps", "down_mbps"] {
                        if let Some(val) = o.get(bw) {
                            assert!(val.as_u64().is_some(), "{name}: non-integer {bw}: {val}");
                        }
                    }
                }
                _ => {}
            }
        }

        if let Some(fin) = doc["route"].get("final").and_then(Value::as_str) {
            assert_ne!(fin, "REJECT", "{name}: route.final must never be REJECT");
            assert!(
                outbound_tags.contains(fin),
                "{name}: unknown route.final {fin}"
            );
        }

        let mut rule_set_tags = HashSet::new();
        if let Some(rule_sets) = doc["route"].get("rule_set").and_then(Value::as_array) {
            for rs in rule_sets {
                let tag = rs["tag"].as_str().expect("rule_set tag");
                assert!(
                    rule_set_tags.insert(tag),
                    "{name}: duplicate rule_set tag {tag}"
                );
                if rs["type"] == "remote" {
                    assert_eq!(rs["format"], "binary");
                    let url = rs["url"].as_str().expect("remote rule_set url");
                    assert!(url.starts_with("https://"), "{name}: bad url {url}");
                    assert!(
                        !url.contains("..")
                            && !url.contains('?')
                            && !url.contains('#')
                            && !url.chars().any(char::is_whitespace),
                        "{name}: unsafe url {url}"
                    );
                }
                if let Some(detour) = rs.get("download_detour").and_then(Value::as_str) {
                    assert!(
                        detour != "REJECT" && detour != "DIRECT",
                        "{name}: invalid download_detour {detour}"
                    );
                    assert!(
                        outbound_tags.contains(detour),
                        "{name}: missing download_detour {detour}"
                    );
                }
            }
        }

        if let Some(servers) = doc
            .get("dns")
            .and_then(|d| d.get("servers"))
            .and_then(Value::as_array)
        {
            for srv in servers {
                if let Some(detour) = srv.get("detour").and_then(Value::as_str) {
                    assert!(
                        detour != "REJECT" && detour != "DIRECT",
                        "{name}: invalid dns detour {detour}"
                    );
                    assert!(
                        outbound_tags.contains(detour),
                        "{name}: missing dns detour {detour}"
                    );
                }
            }
        }

        let rules = doc["route"]["rules"].as_array().expect("route.rules array");
        for rule in rules {
            check_rule_entry(&name, rule, &outbound_tags, &rule_set_tags);
        }

        if name.starts_with("converted-tun-") {
            let inbounds = doc["inbounds"].as_array().expect("inbounds array");
            let tun_inbounds: Vec<_> = inbounds.iter().filter(|i| i["type"] == "tun").collect();
            assert_eq!(tun_inbounds.len(), 1, "{name}: expected 1 tun inbound");
            let tun = tun_inbounds[0];
            assert_eq!(tun["auto_route"], true);
            assert_eq!(tun["strict_route"], true);
            assert_eq!(rules[0], json!({"action": "sniff"}));
            let addresses = tun["address"].as_array().unwrap();
            let excludes = tun["route_exclude_address"].as_array().unwrap();
            if name == "converted-tun-v6-false" {
                assert_eq!(addresses.len(), 1);
                assert!(!excludes.contains(&json!("fe80::/10")));
                assert_eq!(doc["dns"]["strategy"], "ipv4_only");
            } else {
                assert_eq!(addresses.len(), 2);
                for cidr in ["fe80::/10", "fc00::/7", "ff00::/8"] {
                    assert!(excludes.contains(&json!(cidr)), "{name}: missing {cidr}");
                }
                assert_ne!(
                    doc["dns"].get("strategy").and_then(Value::as_str),
                    Some("ipv4_only"),
                    "{name}: stale ipv4_only dns.strategy"
                );
            }
        }

        if name == "native-rules-direct-and-reject" {
            assert!(outbound_tags.contains("DIRECT"));
            assert!(!rules.is_empty());
            for rule in rules {
                assert_eq!(rule["type"], "logical", "{name}: {rule}");
                assert_eq!(rule["mode"], "and", "{name}: {rule}");
                let sub = rule["rules"].as_array().unwrap();
                assert!(sub.contains(&json!({"clash_mode": "direct", "invert": true})));
                assert!(sub.contains(&json!({"clash_mode": "global", "invert": true})));
            }
        }
    }
}

#[test]
#[ignore = "requires CROSSBOW_SINGBOX_BIN"]
fn real_singbox_validates_converted_and_native_configs() {
    let binary = std::env::var("CROSSBOW_SINGBOX_BIN").expect("set CROSSBOW_SINGBOX_BIN");
    let dir = tempfile::tempdir().unwrap();
    for (name, json_str) in singbox_114_validation_fixtures() {
        let mut doc: Value = serde_json::from_str(&json_str).unwrap();
        if let Some(exp) = doc.get_mut("experimental").and_then(Value::as_object_mut) {
            if let Some(cache) = exp.get_mut("cache_file").and_then(Value::as_object_mut) {
                cache.insert("enabled".into(), json!(false));
            }
        }
        let path = dir.path().join(format!("{name}.json"));
        std::fs::write(&path, serde_json::to_string_pretty(&doc).unwrap()).unwrap();
        let out = std::process::Command::new(&binary)
            .args(["check", "-D"])
            .arg(dir.path())
            .arg("-c")
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{name} failed sing-box check:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn srs_mirror_urls_provide_ordered_fallback_chain_with_official_upstream() {
    assert_eq!(SRS_MIRRORS.len(), 3);
    assert!(!SRS_MIRRORS[0].is_official);
    assert!(!SRS_MIRRORS[1].is_official);
    assert!(SRS_MIRRORS[2].is_official);

    let sources = srs_mirror_urls("geoip-cn").unwrap().unwrap();
    assert_eq!(sources.len(), 3);
    assert!(sources[0].1.contains("gh-proxy.com") && sources[0].1.ends_with("/geo/geoip/cn.srs"));
    assert!(
        sources[1].1.contains("cdn.jsdelivr.net") && sources[1].1.ends_with("/geo/geoip/cn.srs")
    );
    assert!(
        sources[2].1.contains("raw.githubusercontent.com")
            && sources[2].1.ends_with("/geo/geoip/cn.srs")
    );
    assert!(sources[2].0.is_official);
}

#[test]
fn extract_and_localize_managed_srs_rule_sets_preserve_custom_entries() {
    let out = convert_to_singbox(SAMPLE, 7897, false, None).unwrap();
    let mut doc: Value = serde_json::from_str(&out).unwrap();
    // 混入自定义第三方远程规则集、local 规则集和 inline 规则集，验证只接管 Crossbow 托管条目
    doc["route"]["rule_set"].as_array_mut().unwrap().extend([
        json!({
            "tag": "custom-remote",
            "type": "remote",
            "format": "binary",
            "url": "https://example.test/custom.srs",
            "update_interval": "1d"
        }),
        json!({
            "tag": "geoip-custom-url",
            "type": "remote",
            "format": "binary",
            "url": "https://evil.example.test/geo/geoip/cn.srs"
        }),
        json!({
            "tag": "already-local",
            "type": "local",
            "format": "binary",
            "path": "/tmp/already.srs"
        }),
        json!({
            "tag": "inline-set",
            "type": "inline",
            "rules": [{"domain": ["example.test"]}]
        }),
    ]);
    let mixed = serde_json::to_string(&doc).unwrap();

    let managed = extract_managed_srs_rule_sets(&mixed).unwrap();
    assert_eq!(managed.len(), 1);
    assert_eq!(managed[0].tag, "geoip-cn");
    assert_eq!(managed[0].relative_path, "geo/geoip/cn.srs");
    assert_eq!(managed[0].sources.len(), 3);

    let mut local_paths = std::collections::BTreeMap::new();
    local_paths.insert(
        "geoip-cn".to_string(),
        "/var/lib/crossbow/rule-sets/geoip-cn.srs".to_string(),
    );
    let localized = localize_srs_rule_sets(&mixed, &local_paths).unwrap();
    let v: Value = serde_json::from_str(&localized).unwrap();
    let sets = v["route"]["rule_set"].as_array().unwrap();

    let geoip = sets.iter().find(|s| s["tag"] == "geoip-cn").unwrap();
    assert_eq!(geoip["type"], "local");
    assert_eq!(geoip["format"], "binary");
    assert_eq!(geoip["path"], "/var/lib/crossbow/rule-sets/geoip-cn.srs");
    assert!(geoip.get("url").is_none());
    assert!(geoip.get("update_interval").is_none());
    assert!(geoip.get("download_detour").is_none());

    // 未托管条目保持原样
    let custom = sets.iter().find(|s| s["tag"] == "custom-remote").unwrap();
    assert_eq!(custom["type"], "remote");
    assert_eq!(custom["url"], "https://example.test/custom.srs");

    let evil = sets
        .iter()
        .find(|s| s["tag"] == "geoip-custom-url")
        .unwrap();
    assert_eq!(evil["type"], "remote");
    assert_eq!(evil["url"], "https://evil.example.test/geo/geoip/cn.srs");

    let already = sets.iter().find(|s| s["tag"] == "already-local").unwrap();
    assert_eq!(already["type"], "local");
    assert_eq!(already["path"], "/tmp/already.srs");
}

#[test]
fn mixed_subscription_isolates_unsupported_nodes_and_redacts_diagnostics() {
    let yaml = r#"
mode: rule
log-level: debug
proxies:
  - { name: "US-SS-KEEP", type: ss, server: keep.secret.test, port: 8388, cipher: aes-128-gcm, password: SECRET_KEEP }
  - { name: "HK-SNELL-DROP", type: snell, server: drop1.secret.test, port: 443, psk: SECRET_DROP1 }
  - name: "JP-REALITY-DROP"
    type: vless
    server: drop2.secret.test
    port: 443
    uuid: 00000000-0000-4000-8000-000000000001
    tls: true
    reality-opts:
      public-key: AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA
proxy-groups:
  - name: Main
    type: select
    proxies: [US-SS-KEEP, HK-SNELL-DROP, JP-REALITY-DROP]
  - name: OnlyDropped
    type: select
    proxies: [HK-SNELL-DROP]
rules:
  - MATCH,Main
"#;
    let report = convert_to_singbox_with_report(yaml, 7897, false, None).unwrap();
    assert_eq!(report.skipped_proxies, 2);
    let doc: Value = serde_json::from_str(&report.config).unwrap();
    let tags: Vec<&str> = doc["outbounds"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|o| o["tag"].as_str())
        .collect();
    assert!(tags.contains(&"US-SS-KEEP"));
    assert!(!tags.contains(&"HK-SNELL-DROP"));
    assert!(!tags.contains(&"JP-REALITY-DROP"));
    assert!(!tags.contains(&"OnlyDropped"));

    let main_group = doc["outbounds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["tag"] == "Main")
        .unwrap();
    assert_eq!(main_group["outbounds"], json!(["US-SS-KEEP"]));

    assert!(report.diagnostics.iter().any(|d| {
        d.severity == DiagnosticSeverity::Warning
            && d.code == "singbox.proxy_skipped"
            && d.subject == "snell"
    }));
    assert!(report.diagnostics.iter().any(|d| {
        d.severity == DiagnosticSeverity::Warning
            && d.code == "singbox.proxy_skipped"
            && d.subject == "reality-opts"
    }));
    assert!(report.diagnostics.iter().any(|d| {
        d.severity == DiagnosticSeverity::Warning && d.code == "singbox.group_pruned"
    }));
    assert!(report.diagnostics.iter().any(|d| {
        d.severity == DiagnosticSeverity::Warning && d.code == "singbox.group_emptied"
    }));
    assert!(report.diagnostics.iter().any(|d| {
        d.severity == DiagnosticSeverity::Info
            && d.code == "singbox.benign_field_ignored"
            && d.subject == "mode"
    }));

    // Strict redaction check.
    let serialized = serde_json::to_string(&report.diagnostics).unwrap();
    for leak in [
        "HK-SNELL-DROP",
        "JP-REALITY-DROP",
        "US-SS-KEEP",
        "OnlyDropped",
        "drop1.secret.test",
        "drop2.secret.test",
        "SECRET_DROP1",
        "SECRET_KEEP",
    ] {
        assert!(
            !serialized.contains(leak),
            "diagnostic leaked {leak}: {serialized}"
        );
    }
}

#[test]
fn cascading_empty_group_fails_hard_when_targeted_by_rule() {
    let yaml = r#"
proxies:
  - { name: "Keep", type: ss, server: a.example.com, port: 8388, cipher: aes-128-gcm, password: pw }
  - { name: "Bad", type: snell, server: b.example.com, port: 443 }
proxy-groups:
  - name: LeafEmpty
    type: select
    proxies: [Bad]
  - name: WrapperEmpty
    type: select
    proxies: [LeafEmpty]
rules:
  - DOMAIN-SUFFIX,example.com,WrapperEmpty
  - MATCH,Keep
"#;
    let err = convert_to_singbox_with_report(yaml, 7897, false, None);
    assert!(
        err.is_err(),
        "rule targeting cascaded empty group must fail hard"
    );
}
