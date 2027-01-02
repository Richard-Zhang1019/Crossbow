//! 配置渲染：Profile 原文 + 覆写链 → 交给内核的最终配置。
//!
//! MVP 目标内核是 mihomo（YAML 进 YAML 出）；M1 加 sing-box 时在这里
//! 增加 YAML → JSON 的转换 target（见 DESIGN §3.3）。

use crate::model::StoreSchema;

pub struct Rendered {
    /// 最终交给内核的配置文本。
    pub config: String,
    /// 实际生效的 profile id。
    pub profile_id: String,
    /// 订阅节点变动导致自定义策略组跳过部分失效节点或跳过整组时的非阻塞告警。
    pub custom_group_warnings: Vec<crate::custom_groups::InjectWarning>,
    /// 远程订阅剥离与 sing-box 兼容转换期间收集的结构化脱敏诊断。
    pub diagnostics: Vec<crate::ConfigDiagnostic>,
}

fn inject_custom_groups_step(
    mut config: String,
    profile_id: &str,
    store: &StoreSchema,
    native_singbox: bool,
) -> Result<(String, Vec<crate::custom_groups::InjectWarning>), RenderError> {
    let injected = if native_singbox {
        crate::custom_groups::inject_native_singbox_with_report(
            &config,
            profile_id,
            &store.custom_groups,
        )
        .map_err(RenderError::CustomGroupError)?
    } else {
        crate::custom_groups::inject_with_report(&config, profile_id, &store.custom_groups)
            .map_err(RenderError::CustomGroupError)?
    };
    config = injected.config;
    if store.engine.flag_emoji && !native_singbox {
        config = crate::emoji::enrich_flags(&config)
            .map_err(|e| RenderError::InvalidYaml(e.to_string()))?;
    }
    crate::custom_groups::validate_effective_names_with_injected(
        &config,
        profile_id,
        &store.custom_groups,
        &injected.injected_names,
    )
    .map_err(RenderError::CustomGroupError)?;
    Ok((config, injected.warnings))
}

/// 渲染当前激活 Profile。无激活 Profile 或内容为空时返回错误，
/// 由壳层决定是停用内核还是回落直连。
pub fn render_config(store: &StoreSchema) -> Result<Rendered, RenderError> {
    render_config_with(store, true)
}

/// 按单配置 `profile.override_ids` 绑定顺序解析启用的覆写（忽略缺失、禁用和重复绑定）。
fn bound_overrides<'a>(
    store: &'a StoreSchema,
    profile: &crate::Profile,
) -> Vec<&'a crate::OverrideDef> {
    let mut seen = std::collections::HashSet::new();
    profile
        .override_ids
        .iter()
        .filter(|id| seen.insert(id.as_str()))
        .filter_map(|id| store.overrides.iter().find(|o| o.id == *id && o.enabled))
        .collect()
}

/// `use_overrides=false` 为安全模式：跳过覆写链（坏覆写导致内核启动
/// 失败时的自动降级路径）。
pub fn render_config_with(
    store: &StoreSchema,
    use_overrides: bool,
) -> Result<Rendered, RenderError> {
    crate::dns_settings::validate_for_engine(&store.dns, store.engine.engine)
        .map_err(RenderError::InvalidYaml)?;
    let profile_id = store
        .active_profile
        .as_deref()
        .ok_or(RenderError::NoActiveProfile)?;
    let profile = store
        .profiles
        .iter()
        .find(|p| p.id == profile_id)
        .ok_or_else(|| RenderError::MissingProfile(profile_id.to_string()))?;

    let active: Vec<&crate::OverrideDef> = if use_overrides {
        bound_overrides(store, profile)
    } else {
        Vec::new()
    };

    let (mut config, mut diagnostics) = if profile.kind == crate::model::ProfileKind::Remote {
        crate::remote_sanitize::sanitize_remote_profile(&profile.content, profile.trust_inbounds)
            .map_err(RenderError::InvalidYaml)?
    } else {
        (profile.content.clone(), Vec::new())
    };
    let deadline = std::time::Instant::now() + crate::script_override::WORKER_TIMEOUT;
    for o in active {
        config = crate::override_patch::run_override_before(o.kind, &o.content, &config, deadline)
            .map_err(|e| RenderError::OverrideFailed {
                id: o.id.clone(),
                name: o.name.clone(),
                detail: e.to_string(),
            })?;
    }
    let native_singbox = store.engine.engine == crate::model::Engine::SingBox
        && crate::custom_groups::is_native_singbox(&config);
    let (config, custom_group_warnings) =
        inject_custom_groups_step(config, profile_id, store, native_singbox)?;
    // 按进程分流规则（#570）：前插到订阅规则之前；不参与覆写链
    // （安全模式跳过覆写链时进程规则依然生效），目标策略失效的规则
    // 防御性丢弃，避免订阅更新后内核因未知策略启动失败。
    let config = match store.engine.engine {
        crate::model::Engine::SingBox => {
            // Native sing-box profiles may already have been round-tripped to
            // YAML by overrides/flag enrichment. Preserve their schema rather
            // than sending them through the Clash-only converter.
            let document: serde_json::Value = crate::yaml_util::parse_yaml_as_json(&config)
                .map_err(|_| {
                    RenderError::InvalidYaml(
                        crate::i18n::tr("配置语法无效", "Invalid config syntax").into(),
                    )
                })?;
            let json = if document.get("proxies").is_none()
                && document.get("outbounds").is_some_and(|v| v.is_array())
            {
                if store.dns.mode == crate::dns_settings::DnsMode::Custom {
                    return Err(RenderError::InvalidYaml(
                        crate::i18n::tr(
                            "原生 sing-box 配置暂不支持应用级自定义 DNS；请沿用配置中的 DNS",
                            "Native sing-box configs do not support app-level custom DNS yet; inherit the profile's DNS",
                        )
                        .into(),
                    ));
                }
                serde_json::to_string(&document)
                    .map_err(|e| RenderError::InvalidYaml(e.to_string()))?
            } else {
                let converted = crate::singbox_convert::convert_to_singbox_with_report(
                    &config,
                    store.engine.mixed_port,
                    store.engine.allow_lan,
                    Some(&store.dns),
                )
                .map_err(|e| match e {
                    // #593：语义不支持要原样透传，不伪装成 YAML 错误
                    crate::singbox_convert::ConvertError::UnsupportedFields { fields, hint } => {
                        RenderError::UnsupportedFields { fields, hint }
                    }
                    other => RenderError::InvalidYaml(other.to_string()),
                })?;
                diagnostics.extend(converted.diagnostics);
                converted.config
            };
            let json = crate::rule_sets::inject_json(&json, &store.rule_sets)
                .map_err(RenderError::InvalidYaml)?;
            crate::process_rules::inject_json(
                &crate::user_rules::inject(&json, &store.user_rules, true)
                    .map_err(RenderError::InvalidYaml)?,
                &store.process_rules,
            )
            .map_err(|e| RenderError::InvalidYaml(e.to_string()))?
        }
        crate::model::Engine::Mihomo => {
            // Native sing-box outbounds are not Clash proxies. Keep this
            // boundary shared by import previews and engine switches.
            let document: serde_yaml::Value =
                crate::yaml_util::parse_yaml(&config).map_err(|_| {
                    RenderError::InvalidYaml(
                        crate::i18n::tr("配置语法无效", "Invalid config syntax").into(),
                    )
                })?;
            if document.get("proxies").is_none()
                && document.get("outbounds").is_some_and(|v| v.is_sequence())
            {
                return Err(RenderError::UnsupportedProfileFormat);
            }
            let config = crate::rule_sets::inject_yaml(&config, &store.rule_sets)
                .map_err(RenderError::InvalidYaml)?;
            let config = crate::user_rules::inject(&config, &store.user_rules, false)
                .map_err(RenderError::InvalidYaml)?;
            let config = crate::process_rules::inject_yaml(&config, &store.process_rules)
                .map_err(|e| RenderError::InvalidYaml(e.to_string()))?;
            // #598：自定义 DNS 在渲染层注入用户上游（沿用订阅零改动）
            crate::dns_settings::apply_mihomo_dns_patch(config, &store.dns)
                .map_err(|e| RenderError::InvalidYaml(e.to_string()))?
        }
    };
    Ok(Rendered {
        config,
        profile_id: profile_id.to_string(),
        custom_group_warnings,
        diagnostics,
    })
}

/// 独立校验指定 Profile 下的自定义策略组（用于订阅更新后的告警收集及非激活/停机配置的重名拦阻）。
/// 先净化远端订阅；若绑定了自定义组，再执行覆写、自定义组注入、旗帜补全与重名校验。
/// 不在持锁期间运行完整转换、DNS 校验或规则集注入。
pub fn check_profile_custom_groups(
    store: &StoreSchema,
    profile_id: &str,
    use_overrides: bool,
) -> Result<Vec<crate::custom_groups::InjectWarning>, String> {
    let Some(profile) = store.profiles.iter().find(|p| p.id == profile_id) else {
        return Ok(Vec::new());
    };
    // This also runs when a subscription refresh only persists to disk.
    // Validate remote profiles even if no custom groups are bound.
    let sanitized = if profile.kind == crate::model::ProfileKind::Remote {
        Some(
            crate::remote_sanitize::sanitize_remote_profile(
                &profile.content,
                profile.trust_inbounds,
            )?
            .0,
        )
    } else {
        None
    };
    if !store
        .custom_groups
        .iter()
        .any(|g| g.profile_id == profile_id)
    {
        return Ok(Vec::new());
    }
    let mut config = sanitized.unwrap_or_else(|| profile.content.clone());
    if use_overrides {
        let deadline = std::time::Instant::now() + crate::script_override::WORKER_TIMEOUT;
        for o in bound_overrides(store, profile) {
            let Ok(next) =
                crate::override_patch::run_override_before(o.kind, &o.content, &config, deadline)
            else {
                return Ok(Vec::new());
            };
            config = next;
        }
    }
    let native_singbox = crate::custom_groups::is_native_singbox(&config);
    match inject_custom_groups_step(config, profile_id, store, native_singbox) {
        Ok((_, warnings)) => Ok(warnings),
        Err(RenderError::CustomGroupError(msg)) => Err(msg),
        Err(_) => Ok(Vec::new()),
    }
}

/// 校验全部启用的覆写：按列表顺序对当前档案内容逐个执行，
/// 返回失败的 (id, 错误)。不要求绑定——编辑即反馈。
pub fn validate_enabled_overrides(store: &StoreSchema) -> Vec<(String, String)> {
    validate_with_budget(store, crate::script_override::WORKER_TIMEOUT)
}

fn validate_with_budget(store: &StoreSchema, budget: std::time::Duration) -> Vec<(String, String)> {
    let deadline = std::time::Instant::now() + budget;
    let base = store
        .active_profile
        .as_deref()
        .and_then(|pid| store.profiles.iter().find(|p| p.id == pid))
        .map(|p| p.content.clone())
        .unwrap_or_else(|| "{}".into());
    let mut config = base;
    let mut failures = Vec::new();
    for o in store.overrides.iter().filter(|o| o.enabled) {
        if std::time::Instant::now() >= deadline {
            failures.push((
                o.id.clone(),
                crate::i18n::tr(
                    "未校验：本次覆写处理预算已耗尽，请减少脚本或停用慢脚本后重试",
                    "Not validated: override processing budget exhausted; reduce scripts or disable slow ones and retry",
                )
                .into(),
            ));
            continue;
        }
        match crate::override_patch::run_override_before(o.kind, &o.content, &config, deadline) {
            Ok(next) => config = next,
            Err(e) => failures.push((o.id.clone(), e.to_string())),
        }
    }
    failures
}

#[derive(Debug)]
pub enum RenderError {
    OverrideFailed {
        id: String,
        name: String,
        detail: String,
    },
    NoActiveProfile,
    MissingProfile(String),
    InvalidYaml(String),
    CustomGroupError(String),
    UnsupportedProfileFormat,
    /// #593：顶层字段无法等价转换——切换明确拒绝并保持旧配置。
    UnsupportedFields {
        fields: String,
        hint: String,
    },
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OverrideFailed { name, detail, .. } => write!(
                f,
                "{}",
                crate::trf!(
                    "覆写「{name}」执行失败：{detail}",
                    "Override \"{name}\" failed: {detail}"
                )
            ),
            Self::NoActiveProfile => write!(f, "no active profile"),
            Self::MissingProfile(id) => write!(f, "active profile {id} missing"),
            Self::InvalidYaml(msg) => write!(f, "invalid yaml: {msg}"),
            Self::CustomGroupError(msg) => f.write_str(msg),
            Self::UnsupportedProfileFormat => f.write_str(crate::i18n::tr(
                "mihomo 无法读取原生 sing-box 配置；请使用 sing-box 内核或导入 Clash/mihomo 格式",
                "mihomo cannot load native sing-box configs; switch to sing-box or import a Clash/mihomo profile",
            )),
            Self::UnsupportedFields { fields, hint } => write!(
                f,
                "{}",
                crate::trf!(
                    "切换到 sing-box 会丢失以下配置的解析语义：{fields}。{hint}",
                    "Switching to sing-box would drop resolution semantics for: {fields}. {hint}"
                )
            ),
        }
    }
}

impl std::error::Error for RenderError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{OverrideDef, OverrideKind, Profile, ProfileKind};

    #[test]
    fn validation_deadline_marks_remaining_items_unchecked() {
        let mut store = fixture();
        store.overrides.clear();
        for (id, content) in [
            (
                "slow",
                "function main(c) { /(a+)+$/.test('a'.repeat(36)+'!'); return c; }",
            ),
            ("later", "function main(c) { return c; }"),
        ] {
            store.overrides.push(OverrideDef {
                id: id.into(),
                name: id.into(),
                kind: OverrideKind::Script,
                content: content.into(),
                enabled: true,
                last_error: None,
            });
        }
        let started = std::time::Instant::now();
        let failures = validate_with_budget(&store, std::time::Duration::from_millis(150));
        assert_eq!(failures.len(), 2);
        assert!(failures[0].1.contains("超时"));
        assert!(failures[1].1.contains("未校验"));
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
    }

    #[test]
    fn validate_flags_all_enabled_failures() {
        let mut s = fixture();
        s.overrides.push(OverrideDef {
            id: "bad".into(),
            name: "bad".into(),
            kind: OverrideKind::Script,
            enabled: true,
            content: "function main(c) { return c.nope.total; }".into(),
            last_error: None,
        });
        let fails = validate_enabled_overrides(&s);
        assert_eq!(fails.len(), 1);
        assert_eq!(fails[0].0, "bad");
    }

    #[test]
    fn validate_skips_disabled() {
        let mut s = fixture();
        s.overrides.push(OverrideDef {
            id: "bad-off".into(),
            name: "bad-off".into(),
            kind: OverrideKind::Script,
            enabled: false,
            content: "function main(c) { return c.nope.total; }".into(),
            last_error: None,
        });
        assert!(validate_enabled_overrides(&s).is_empty());
    }

    #[test]
    fn native_singbox_cannot_be_silently_accepted_by_mihomo() {
        for content in [
            r#"{"outbounds":[{"type":"trojan","tag":"test","server":"node.test","server_port":443,"password":"synthetic"}]}"#,
            "outbounds:\n  - type: trojan\n    tag: test\n    server: node.test\n    server_port: 443\n    password: synthetic\n",
        ] {
            let mut store = fixture();
            store.profiles[0].content = content.into();
            store.profiles[0].override_ids.clear();
            store.engine.engine = crate::Engine::SingBox;
            assert!(render_config(&store).is_ok());
            store.engine.engine = crate::Engine::Mihomo;
            assert!(render_config(&store).is_err(), "native outbounds would be ignored by mihomo");
        }
    }

    fn fixture() -> StoreSchema {
        let mut s = StoreSchema::default();
        s.profiles.push(Profile {
            id: "p1".into(),
            name: "sub-a".into(),
            kind: ProfileKind::Remote,
            url: None,
            content: "mixed-port: 7890\nrules:\n  - MATCH,DIRECT\n".into(),
            update_interval_min: 360,
            override_ids: vec!["o1".into()],
            last_updated: None,
            traffic: None,
            last_update: None,
            trust_inbounds: false,
        });
        s.overrides.push(OverrideDef {
            id: "o1".into(),
            name: "port-fix".into(),
            kind: OverrideKind::Merge,
            enabled: true,
            content: "mixed-port: 7897\n".into(),
            last_error: None,
        });
        s.active_profile = Some("p1".into());
        s
    }

    #[test]
    fn renders_profile_with_enabled_overrides() {
        let rendered = render_config(&fixture()).unwrap();
        assert!(rendered.config.contains("mixed-port: 7897"));
        assert!(rendered.config.contains("MATCH,DIRECT"));
    }

    #[test]
    fn applies_overrides_in_profile_binding_order_not_global_order() {
        let mut s = fixture();
        s.overrides = vec![
            OverrideDef {
                id: "first".into(),
                name: "first".into(),
                kind: OverrideKind::Merge,
                enabled: true,
                content: "mixed-port: 1001\n".into(),
                last_error: None,
            },
            OverrideDef {
                id: "second".into(),
                name: "second".into(),
                kind: OverrideKind::Merge,
                enabled: true,
                content: "mixed-port: 1002\n".into(),
                last_error: None,
            },
        ];
        // 全局顺序为 [first, second]，但配置绑定顺序为 [second, first]，应以 first 覆盖 second。
        s.profiles[0].override_ids = vec!["second".into(), "first".into()];
        let rendered = render_config(&s).unwrap();
        assert!(rendered.config.contains("mixed-port: 1001"));

        s.profiles[0].override_ids = vec!["first".into(), "second".into()];
        let rendered = render_config(&s).unwrap();
        assert!(rendered.config.contains("mixed-port: 1002"));
    }

    #[test]
    fn disabled_override_is_skipped() {
        let mut s = fixture();
        s.overrides[0].enabled = false;
        let rendered = render_config(&s).unwrap();
        assert!(rendered.config.contains("mixed-port: 7890"));
    }

    #[test]
    fn no_active_profile_errors() {
        let mut s = fixture();
        s.active_profile = None;
        assert!(matches!(
            render_config(&s),
            Err(RenderError::NoActiveProfile)
        ));
    }

    fn singbox_fixture(tolerance: &str) -> StoreSchema {
        let mut s = fixture();
        s.engine.engine = crate::model::Engine::SingBox;
        s.profiles[0].content = format!(
            "proxies:\n  - name: node\n    type: http\n    server: 127.0.0.1\n    port: 8080\nproxy-groups:\n  - name: auto\n    type: url-test\n    proxies: [node]\n{tolerance}rules:\n  - MATCH,auto\n"
        );
        s
    }

    #[test]
    fn singbox_tolerance_errors_reach_render_preflight() {
        for tolerance in ["", "    tolerance: 0\n", "    tolerance: 65536\n"] {
            let s = singbox_fixture(tolerance);
            for use_overrides in [true, false] {
                assert!(matches!(
                    render_config_with(&s, use_overrides),
                    Err(RenderError::InvalidYaml(m))
                        if m.contains("auto") && m.contains("tolerance")
                ));
            }
        }
    }

    #[test]
    fn singbox_tolerance_validation_uses_final_override_result() {
        let mut s = singbox_fixture("    tolerance: 0\n");
        s.overrides[0].content = "proxy-groups:\n  - name: auto\n    type: url-test\n    proxies: [node]\n    tolerance: 120\n".into();
        let rendered = render_config(&s).unwrap();
        let config: serde_json::Value = serde_json::from_str(&rendered.config).unwrap();
        let group = config["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|outbound| outbound["tag"] == "auto")
            .unwrap();
        assert_eq!(group["tolerance"], 120);
        // 安全模式跳过覆写后，原配置的零容差仍须拒绝，不能使用内核默认值。
        assert!(matches!(
            render_config_with(&s, false),
            Err(RenderError::InvalidYaml(m)) if m.contains("50ms")
        ));
    }

    #[test]
    fn singbox_preflight_rejects_rules_broken_by_an_override() {
        let mut s = singbox_fixture("    tolerance: 120\n");
        s.overrides[0].kind = OverrideKind::Script;
        s.overrides[0].content = "function main(c) { c.rules.push(false); return c; }".into();

        assert!(matches!(
            render_config(&s),
            Err(RenderError::InvalidYaml(message))
                if message.contains("rules 第 2 条") && message.contains("bool")
        ));
        assert!(render_config_with(&s, false).is_ok());

        s.overrides[0].content = "function main(c) { return c; }".into();
        assert!(render_config(&s).is_ok());
    }

    #[test]
    fn singbox_group_fields_follow_overrides_and_node_renames() {
        let mut s = fixture();
        s.engine.engine = crate::model::Engine::SingBox;
        s.engine.flag_emoji = true;
        s.profiles[0].content = r#"
proxies:
  - {name: '🇨🇦|local', type: http, server: 127.0.0.1, port: 8080}
  - {name: 香港, type: http, server: 127.0.0.1, port: 8081}
proxy-groups:
  - {name: manual, type: select, include-all-proxies: true, exclude-filter: 香港}
rules: ['MATCH,manual']
"#
        .into();
        s.overrides[0].content = r#"
proxy-groups:
  - {name: manual, type: select, include-all-proxies: true, default-selected: 香港}
"#
        .into();

        let rendered = render_config(&s).unwrap();
        let config: serde_json::Value = serde_json::from_str(&rendered.config).unwrap();
        let group = config["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|outbound| outbound["tag"] == "manual")
            .unwrap();
        assert_eq!(
            group["outbounds"],
            serde_json::json!(["🇨🇦|local", "🇭🇰|香港"])
        );
        assert_eq!(group["default"], "🇭🇰|香港");
        assert!(matches!(
            render_config_with(&s, false),
            Err(RenderError::InvalidYaml(m))
                if m.contains("manual") && m.contains("exclude-filter") && m.contains("香港")
        ));
    }

    #[test]
    fn native_singbox_custom_groups_degrade_without_clash_parsing() {
        let mut s = fixture();
        s.engine.engine = crate::model::Engine::SingBox;
        s.engine.flag_emoji = true;
        s.overrides[0].kind = OverrideKind::Script;
        s.overrides[0].content = "function main(c) { return c; }".into();
        s.profiles[0].content =
            r#"{"outbounds":[{"tag":"A","type":"http","server":"127.0.0.1","port":8080},{"tag":"direct","type":"direct"},{"tag":"Auto","type":"selector","outbounds":["A"]}],"route":{"rules":[],"final":"Auto"}}"#
                .into();
        s.custom_groups = vec![crate::custom_groups::Group {
            id: "partial".into(),
            profile_id: s.profiles[0].id.clone(),
            name: "Partial".into(),
            kind: crate::custom_groups::Kind::Select,
            membership: crate::custom_groups::Membership::Explicit,
            members: vec!["A".into(), "direct".into(), "Auto".into(), "Gone".into()],
            filter: String::new(),
            url: "https://www.gstatic.com/generate_204".into(),
            interval: 300,
            tolerance: 50,
        }];

        let warnings = check_profile_custom_groups(&s, &s.profiles[0].id.clone(), true).unwrap();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].missing, ["direct", "Auto", "Gone"]);
        let rendered = render_config(&s).unwrap();
        let out: serde_json::Value = serde_json::from_str(&rendered.config).unwrap();
        let added = out["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["tag"] == "Partial")
            .unwrap();
        assert_eq!(added["outbounds"], serde_json::json!(["A"]));
    }

    #[test]
    fn check_profile_custom_groups_ignores_unrelated_dns_and_singbox_errors() {
        let mut s = fixture();
        s.engine.engine = crate::model::Engine::SingBox;
        s.engine.flag_emoji = false;
        s.overrides.clear();
        s.profiles[0].override_ids.clear();
        s.profiles[0].content = "proxies:\n  - {name: A, type: http, server: 127.0.0.1, port: 8080}\nproxy-groups:\n  - {name: Existing, type: select, proxies: [A], filter: 'hk'}\nrules: ['MATCH,Existing']\n".into();
        s.custom_groups = vec![crate::custom_groups::Group {
            id: "partial".into(),
            profile_id: s.profiles[0].id.clone(),
            name: "Partial".into(),
            kind: crate::custom_groups::Kind::Select,
            membership: crate::custom_groups::Membership::Explicit,
            members: vec!["A".into(), "Gone".into()],
            filter: String::new(),
            url: "https://www.gstatic.com/generate_204".into(),
            interval: 300,
            tolerance: 50,
        }];
        let warnings = check_profile_custom_groups(&s, &s.profiles[0].id.clone(), true).unwrap();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].missing, ["Gone"]);

        // Invalid custom DNS config must not suppress custom-group name-collision rejection.
        s.dns = crate::dns_settings::DnsSettings {
            mode: crate::dns_settings::DnsMode::Custom,
            proxy_nameservers: vec![],
            direct_nameservers: vec![],
            bootstrap_nameservers: vec![],
        };
        s.custom_groups[0].name = "Existing".into();
        let err = check_profile_custom_groups(&s, &s.profiles[0].id.clone(), true).unwrap_err();
        assert!(err.contains("Existing"));
    }

    #[test]
    fn custom_groups_degrade_on_missing_nodes_across_engines_and_reject_name_collision() {
        for engine in [crate::model::Engine::Mihomo, crate::model::Engine::SingBox] {
            let mut s = fixture();
            s.engine.engine = engine;
            s.engine.flag_emoji = false;
            s.overrides.clear();
            s.profiles[0].override_ids.clear();
            s.profiles[0].content = "proxies:\n  - {name: A, type: http, server: 127.0.0.1, port: 8080}\n  - {name: B, type: http, server: 127.0.0.1, port: 8081}\nproxy-groups:\n  - {name: Existing, type: select, proxies: [A, B]}\nrules: ['MATCH,Existing']\n".into();
            s.custom_groups = vec![
                crate::custom_groups::Group {
                    id: "partial".into(),
                    profile_id: s.profiles[0].id.clone(),
                    name: "Partial".into(),
                    kind: crate::custom_groups::Kind::Select,
                    membership: crate::custom_groups::Membership::Explicit,
                    members: vec!["A".into(), "Gone".into()],
                    filter: String::new(),
                    url: "https://www.gstatic.com/generate_204".into(),
                    interval: 300,
                    tolerance: 50,
                },
                crate::custom_groups::Group {
                    id: "empty".into(),
                    profile_id: s.profiles[0].id.clone(),
                    name: "EmptyGroup".into(),
                    kind: crate::custom_groups::Kind::Select,
                    membership: crate::custom_groups::Membership::Explicit,
                    members: vec!["GoneAll".into()],
                    filter: String::new(),
                    url: "https://www.gstatic.com/generate_204".into(),
                    interval: 300,
                    tolerance: 50,
                },
            ];
            s.user_rules.push(crate::user_rules::UserRule {
                id: "u1".into(),
                kind: crate::user_rules::Kind::Domain,
                value: "example.com".into(),
                target: "EmptyGroup".into(),
                enabled: true,
            });
            s.process_rules.push(crate::ProcessRule {
                id: "p1".into(),
                process: "curl".into(),
                target: "EmptyGroup".into(),
            });
            s.rule_sets.push(crate::rule_sets::RuleSet {
                id: "rs1".into(),
                name: "Test".into(),
                url: "https://example.com/rs.txt".into(),
                behavior: crate::rule_sets::Behavior::Domain,
                target: "EmptyGroup".into(),
                enabled: true,
                interval_secs: 3600,
                payload: vec!["example.org".into()],
                updated_at: 1,
                last_error: None,
            });

            let rendered = render_config(&s).unwrap();
            assert_eq!(rendered.custom_group_warnings.len(), 2);
            assert!(rendered.config.contains("Partial"));
            assert!(!rendered.config.contains("EmptyGroup"));
        }

        let mut s = fixture();
        s.engine.flag_emoji = false;
        s.overrides.clear();
        s.profiles[0].override_ids.clear();
        s.profiles[0].content = "proxies:\n  - {name: A, type: http, server: 127.0.0.1, port: 8080}\nproxy-groups:\n  - {name: Existing, type: select, proxies: [A]}\nrules: ['MATCH,Existing']\n".into();
        s.custom_groups = vec![crate::custom_groups::Group {
            id: "g".into(),
            profile_id: s.profiles[0].id.clone(),
            name: "Existing".into(),
            kind: crate::custom_groups::Kind::Select,
            membership: crate::custom_groups::Membership::Explicit,
            members: vec!["A".into()],
            filter: String::new(),
            url: "https://www.gstatic.com/generate_204".into(),
            interval: 300,
            tolerance: 50,
        }];
        let err = render_config(&s).err().unwrap();
        assert!(matches!(err, RenderError::CustomGroupError(_)));
        let msg = err.to_string();
        assert!(msg.contains("Existing"));
        assert!(!msg.starts_with("invalid yaml:"));
    }

    #[test]
    fn persist_only_refresh_rolls_back_rejected_remote_profile_without_custom_groups() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = crate::Store::open(dir.path()).unwrap();
        let mut profile = fixture().profiles.remove(0);
        profile.kind = ProfileKind::Remote;
        profile.content = "proxies: []\n".into();
        let id = profile.id.clone();
        store
            .transaction(|data| {
                data.profiles.push(profile.clone());
                Ok(())
            })
            .unwrap();
        let store_path = dir.path().join("store.json");
        let before = std::fs::read(&store_path).unwrap();
        // The preliminary format check accepts this as a normal YAML key,
        // but the remote sanitizer explicitly rejects residual merge keys.
        let invalid = "proxies: []\n\"<< \": {}\n";
        assert!(crate::subscription::validate_profile_content(invalid).is_ok());
        let mut refresh = |content: &str| {
            store.transaction(|data| {
                data.update_profile_content(&id, content.into(), 123, None)?;
                check_profile_custom_groups(data, &id, false)?;
                Ok(())
            })
        };
        assert!(refresh(invalid).is_err());
        assert_eq!(std::fs::read(&store_path).unwrap(), before);
        let valid = "proxies: []\nrules: ['MATCH,DIRECT']\n";
        refresh(valid).unwrap();
        assert_eq!(store.data().profile(&id).unwrap().content, valid);
    }

    #[test]
    fn remote_profile_sanitizes_before_overrides_while_local_is_untouched() {
        let mut s = fixture();
        s.profiles[0].kind = ProfileKind::Remote;
        s.profiles[0].trust_inbounds = false;
        s.profiles[0].content =
            "external-controller-unix: /tmp/evil.sock\nlisteners:\n  - {name: l1, type: mixed, port: 9001}\nproxies: []\nrules:\n  - MATCH,DIRECT\n"
                .into();
        s.overrides[0].content = "listeners:\n  - {name: user-l, type: mixed, port: 9002}\n".into();
        let rendered = render_config(&s).unwrap();
        let doc: serde_yaml::Value = serde_yaml::from_str(&rendered.config).unwrap();
        // Dangerous remote key stripped before override; user override survives.
        assert!(doc.get("external-controller-unix").is_none());
        let listeners = doc["listeners"].as_sequence().unwrap();
        assert_eq!(listeners.len(), 1);
        assert_eq!(listeners[0]["name"].as_str(), Some("user-l"));
        assert!(rendered
            .diagnostics
            .iter()
            .any(|d| d.code == "remote.stripped_system_key"
                && d.subject == "external-controller-unix"));
        assert!(rendered
            .diagnostics
            .iter()
            .any(|d| d.code == "remote.stripped_inbound_key" && d.subject == "listeners"));

        // Local profile is completely untouched.
        s.profiles[0].kind = ProfileKind::Local;
        s.profiles[0].override_ids.clear();
        let local = render_config(&s).unwrap();
        assert!(local.config.contains("external-controller-unix"));
        assert!(local.diagnostics.is_empty());
    }
}
