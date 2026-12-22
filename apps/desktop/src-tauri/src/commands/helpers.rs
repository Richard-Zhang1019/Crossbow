// command 共享 helper（#423 Stage B 从 lib.rs 提取）。
use crate::*;
pub(crate) fn make_profile(
    id: String,
    name: String,
    kind: ProfileKind,
    url: Option<String>,
) -> Profile {
    Profile {
        id,
        name,
        kind,
        url,
        content: String::new(),
        update_interval_min: 0,
        override_ids: Vec::new(),
        last_updated: None,
        traffic: None,
        last_update: None,
        trust_inbounds: false,
    }
}

pub(crate) fn gen_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

// ---------- Profile 命令 ----------

pub(crate) fn tun_fake_ip_active(state: &AppState) -> bool {
    if state.core().status() != CoreStatus::Running {
        return false;
    }
    state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .engine
        .tun_enable
}

pub(crate) fn validate_profile_content_size(content: &str) -> Result<(), String> {
    if content.len() > crossbow_core::subscription::MAX_SUBSCRIPTION_BYTES {
        return Err(tr_msg(
            "配置内容超过 8 MiB 上限",
            "Profile content exceeds 8 MiB limit",
        )
        .into());
    }
    Ok(())
}

/// 导入 URL 订阅的共享实现（命令与深链接共用）。
pub(crate) fn import_url_blocking(
    state: &AppState,
    url: &str,
    name: Option<&str>,
) -> Result<Profile, String> {
    import_url_blocking_with_auto_activate(state, url, name, true)
}

pub(crate) fn import_url_blocking_with_auto_activate(
    state: &AppState,
    url: &str,
    name: Option<&str>,
    allow_auto_activate: bool,
) -> Result<Profile, String> {
    // Share links pasted into the URL entry are local content, not HTTP requests.
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return import_content_blocking_with_auto_activate(
            state,
            name.unwrap_or(tr_msg("分享节点", "Shared nodes"))
                .to_owned(),
            url.to_owned(),
            allow_auto_activate,
        );
    }
    let fetched = crossbow_core::subscription::fetch_subscription_with_tun_fake_ip(
        url,
        30,
        tun_fake_ip_active(state),
    )
    .map_err(|e| e.to_string())?;
    validate_profile_content(&fetched.content).map_err(|e| e.to_string())?;
    let fallback_name = tr_msg("订阅", "Subscription");
    let fallback = url
        .split('/')
        .next_back()
        .unwrap_or(fallback_name)
        .split('?')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_name)
        .to_string();
    let mut profile = make_profile(
        gen_id(),
        name.unwrap_or(&fallback).to_string(),
        ProfileKind::Remote,
        Some(url.to_string()),
    );
    profile.content = fetched.content;
    profile.traffic = fetched.traffic;
    profile.last_updated = Some(now_secs());

    let use_overrides = !state.safe_mode.load(std::sync::atomic::Ordering::Acquire);
    let _session = state
        .package_session
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
    persist_imported_profile_with(&mut store, &profile, use_overrides, allow_auto_activate)?;
    Ok(profile)
}

/// 从文件名推断 Profile 名称（取去扩展名的文件名）。
pub(crate) fn profile_name_from_path(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| tr_msg("本地配置", "Local profile").into())
}

/// 本地内容导入的共享实现。
pub(crate) fn import_content_blocking(
    state: &AppState,
    name: String,
    content: String,
) -> Result<Profile, String> {
    import_content_blocking_with_auto_activate(state, name, content, true)
}

fn import_content_blocking_with_auto_activate(
    state: &AppState,
    name: String,
    content: String,
    allow_auto_activate: bool,
) -> Result<Profile, String> {
    validate_profile_content_size(&content)?;
    let content = crossbow_core::subscription::normalize_profile_content(&content)
        .map_err(|e| e.to_string())?;
    let mut profile = make_profile(gen_id(), name, ProfileKind::Local, None);
    profile.content = content;
    profile.last_updated = Some(now_secs());

    let use_overrides = !state.safe_mode.load(std::sync::atomic::Ordering::Acquire);
    let _session = state
        .package_session
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
    persist_imported_profile_with(&mut store, &profile, use_overrides, allow_auto_activate)?;
    Ok(profile)
}

fn persist_imported_profile_with(
    store: &mut Store,
    profile: &Profile,
    use_overrides: bool,
    allow_auto_activate: bool,
) -> Result<(), String> {
    store.transaction(|data| {
        if !allow_auto_activate && data.active_profile.is_none() {
            return Err(tr_msg(
                "当前没有激活配置，未确认的深链导入不能自动激活配置；请重新打开链接确认导入",
                "No profile is currently active; an unconfirmed deep-link import cannot activate a profile automatically. Open the link again to confirm.",
            )
            .into());
        }
        validate_import_candidate_with(data, profile, use_overrides)?;
        data.add_profile(profile.clone())
    })
}

#[cfg(test)]
fn persist_imported_profile(store: &mut Store, profile: &Profile) -> Result<(), String> {
    persist_imported_profile_with(store, profile, true, true)
}

/// Validate against the engine inside the same Store transaction as publication.
/// Preview is advisory: import rechecks after any concurrent engine change.
#[cfg(test)]
pub(crate) fn validate_import_candidate(
    data: &crossbow_core::StoreSchema,
    profile: &Profile,
) -> Result<(), String> {
    validate_import_candidate_with(data, profile, true)
}

pub(crate) fn validate_import_candidate_with(
    data: &crossbow_core::StoreSchema,
    profile: &Profile,
    use_overrides: bool,
) -> Result<(), String> {
    validate_import_candidate_report_with(data, profile, use_overrides).map(|_| ())
}

pub(crate) fn validate_import_candidate_report(
    data: &crossbow_core::StoreSchema,
    profile: &Profile,
) -> Result<crossbow_core::Rendered, String> {
    validate_import_candidate_report_with(data, profile, true)
}

pub(crate) fn validate_import_candidate_report_with(
    data: &crossbow_core::StoreSchema,
    profile: &Profile,
    use_overrides: bool,
) -> Result<crossbow_core::Rendered, String> {
    let mut candidate = data.clone();
    candidate.profiles.push(profile.clone());
    candidate.active_profile = Some(profile.id.clone());
    crossbow_core::render_config_with(&candidate, use_overrides).map_err(|_| {
        match data.engine.engine {
            crossbow_core::Engine::SingBox => tr_msg(
                "当前 sing-box 转换能力无法保留此配置；请使用 mihomo 或移除不支持的功能",
                "Current sing-box converter cannot preserve this profile; switch to mihomo or remove unsupported features",
            ),
            crossbow_core::Engine::Mihomo => tr_msg(
                "配置与当前 mihomo 设置不兼容，未导入；请检查配置和 DNS 设置",
                "Profile is incompatible with current mihomo settings and was not imported; check the profile and DNS settings",
            ),
        }
        .to_string()
    })
}

pub(crate) fn format_render_warning_details(
    diagnostics: &[crossbow_core::ConfigDiagnostic],
    prefix: &str,
) -> String {
    diagnostics
        .iter()
        .filter(|d| {
            d.severity == crossbow_core::DiagnosticSeverity::Warning && d.code.starts_with(prefix)
        })
        .map(|d| {
            if d.count > 1 {
                format!("{} ×{}", d.subject, d.count)
            } else {
                d.subject.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Publish or resolve unified notifications for applied render diagnostics.
/// Info-level entries never raise toast notifications.
pub(crate) fn publish_render_diagnostics(
    app: &AppHandle,
    diagnostics: &[crossbow_core::ConfigDiagnostic],
) {
    for (prefix, code, source) in [
        (
            "remote.",
            "profile.remoteSanitized",
            "profile-remote-sanitized",
        ),
        (
            "singbox.",
            "singbox.partialCompatibility",
            "singbox-partial-compat",
        ),
    ] {
        let details = format_render_warning_details(diagnostics, prefix);
        if details.is_empty() {
            crate::notifications::resolve(app, source);
        } else {
            let mut notice = crate::notifications::Notice::new(
                crate::notifications::Kind::Warning,
                code,
                source,
            );
            notice.details = details;
            notice.actions = vec![crate::notifications::Action::Profiles];
            crate::notifications::publish(app, notice);
        }
    }
}

pub(crate) const PROFILE_REFRESH_SUPERSEDED: &str =
    "The configuration changed while the subscription was updating";

fn format_missing_nodes(missing: &[String]) -> String {
    let sep = if crossbow_core::i18n::is_en() {
        ", "
    } else {
        "、"
    };
    let shown = missing
        .iter()
        .take(5)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(sep);
    let rest = missing.len().saturating_sub(5);
    if rest > 0 {
        let total = missing.len();
        trf!("{shown} 等共 {total} 个", "{shown} and {rest} more")
    } else {
        shown
    }
}

pub(crate) fn format_custom_group_warnings(
    warnings: &[crossbow_core::custom_groups::InjectWarning],
) -> String {
    warnings
        .iter()
        .map(|w| {
            let name = &w.group_name;
            if w.skipped && w.missing.is_empty() {
                trf!(
                    "「{name}」：名称过滤未匹配到节点，已暂时跳过该组",
                    "\"{name}\": name filter matched no nodes; skipped this group"
                )
            } else if w.skipped {
                let nodes = format_missing_nodes(&w.missing);
                trf!(
                    "「{name}」：全部指定节点已失效（{nodes}），已暂时跳过该组",
                    "\"{name}\": all selected nodes are missing ({nodes}); skipped this group"
                )
            } else {
                let count = w.missing.len();
                let nodes = format_missing_nodes(&w.missing);
                trf!(
                    "「{name}」：已跳过 {count} 个失效节点（{nodes}），保留其余可用节点",
                    "\"{name}\": skipped {count} missing node(s) ({nodes}); kept remaining available nodes"
                )
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 刷新一次订阅（命令与调度器共用）：拉取 → 校验 → 当前档案走配置切换
/// （能热重载就热重载，失败退回旧内容）→ 记录结果。网络请求不持有 store 锁。
pub(crate) fn refresh_profile_blocking(state: &AppState, id: &str) -> Result<Profile, String> {
    let (generation, url, tun_active) = {
        let session = state
            .package_session
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        let url = store
            .data()
            .profile(id)
            .and_then(|p| p.url.clone())
            .ok_or("profile not found or has no url")?;
        let tun_active =
            state.core().status() == CoreStatus::Running && store.data().engine.tun_enable;
        (session.generation, url, tun_active)
    };
    let fetched =
        crossbow_core::subscription::fetch_subscription_with_tun_fake_ip(&url, 30, tun_active);
    let session = state
        .package_session
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if session.generation != generation {
        return Err(PROFILE_REFRESH_SUPERSEDED.into());
    }
    let fetched = match fetched {
        Ok(f) => f,
        Err(e) => {
            let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
            let _ = store.transaction(|data| {
                data.set_profile_outcome(
                    id,
                    crossbow_core::UpdateOutcome {
                        ok: false,
                        changes: None,
                        detail: Some(e.to_string()),
                        at: now_secs(),
                    },
                )
            });
            return Err(e.to_string());
        }
    };
    if let Err(e) = validate_profile_content(&fetched.content) {
        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        let _ = store.transaction(|data| {
            data.set_profile_outcome(
                id,
                crossbow_core::UpdateOutcome {
                    ok: false,
                    changes: None,
                    detail: Some(e.to_string()),
                    at: now_secs(),
                },
            )
        });
        return Err(e.to_string());
    }

    let previous_content = state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .profile(id)
        .map(|p| p.content.clone())
        .unwrap_or_default();
    let changes = workflow::node_changes(&previous_content, &fetched.content);
    let content = fetched.content.clone();
    let traffic = fetched.traffic;
    let updated_at = now_secs();
    let safe = state.safe_mode.load(std::sync::atomic::Ordering::SeqCst);
    // 当前档案才需要让内核跟上。其它档案只落盘，避免把正在用的网拆掉。
    // 是不是当前档案在 core_op 里判断：判断与写入之间当前配置不会被换掉。
    let apply = commit_config_edit(
        state,
        |data| data.active_profile.as_deref() == Some(id),
        |data| {
            data.update_profile_content(id, content.clone(), updated_at, traffic)?;
            // Validate here as well as in the renderer: if the core stops between
            // the transaction decision and PersistOnly, no render will run.
            crossbow_core::check_profile_custom_groups(data, id, !safe)?;
            Ok(())
        },
    );
    if let Err(error) = apply {
        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        let _ = store.transaction(|data| {
            data.set_profile_outcome(
                id,
                crossbow_core::UpdateOutcome {
                    ok: false,
                    changes: None,
                    detail: Some(error.clone()),
                    at: now_secs(),
                },
            )
        });
        return Err(error);
    }
    let (profile, group_warnings) = {
        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        let _ = store.transaction(|data| {
            data.set_profile_outcome(
                id,
                crossbow_core::UpdateOutcome {
                    ok: true,
                    changes,
                    detail: None,
                    at: now_secs(),
                },
            )
        });
        let warnings = crossbow_core::check_profile_custom_groups(store.data(), id, !safe);
        let profile = store
            .data()
            .profile(id)
            .cloned()
            .ok_or("profile not found")?;
        (profile, warnings)
    };
    let source_key = format!("custom-groups-degraded-{id}");
    match group_warnings {
        Ok(warnings) if !warnings.is_empty() => {
            let mut notice = crate::notifications::Notice::new(
                crate::notifications::Kind::Warning,
                "customGroups.degraded",
                &source_key,
            );
            notice.details = format_custom_group_warnings(&warnings);
            notice.actions = vec![crate::notifications::Action::Nodes];
            crate::notifications::publish(&state.app, notice);
        }
        Ok(_) => {
            crate::notifications::resolve(&state.app, &source_key);
        }
        Err(_) => {}
    }
    Ok(profile)
}

/// 这条覆写是否挂在 `data` 的当前档案上。没挂上的修改不该碰正在跑的内核。
pub(crate) fn override_affects_active(
    data: &crossbow_core::StoreSchema,
    override_id: &str,
) -> bool {
    data.active_profile
        .as_deref()
        .and_then(|pid| data.profile(pid))
        .is_some_and(|profile| profile.override_ids.iter().any(|id| id == override_id))
}

#[cfg(test)]
mod import_persistence_tests {
    use super::*;

    #[test]
    fn unconfirmed_import_refuses_auto_activation_when_no_active_profile() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        store.save().unwrap();
        let before = std::fs::read(dir.path().join("store.json")).unwrap();

        let make_valid = |id: &str| {
            let mut profile = make_profile(id.into(), id.into(), ProfileKind::Remote, None);
            profile.content = "proxies: []\nrules: ['MATCH,DIRECT']".into();
            profile
        };

        let first = make_valid("first");
        assert!(persist_imported_profile_with(&mut store, &first, true, false).is_err());
        assert!(store.data().profiles.is_empty());
        assert!(store.data().active_profile.is_none());
        assert_eq!(
            std::fs::read(dir.path().join("store.json")).unwrap(),
            before
        );

        let old = make_valid("old");
        persist_imported_profile_with(&mut store, &old, true, true).unwrap();
        assert_eq!(store.data().active_profile.as_deref(), Some("old"));

        let second = make_valid("second");
        persist_imported_profile_with(&mut store, &second, true, false).unwrap();
        assert_eq!(store.data().profiles.len(), 2);
        assert_eq!(store.data().active_profile.as_deref(), Some("old"));

        store
            .transaction(|data| {
                data.remove_profile("old")?;
                data.remove_profile("second")
            })
            .unwrap();
        assert!(store.data().active_profile.is_none());

        let third = make_valid("third");
        assert!(persist_imported_profile_with(&mut store, &third, true, false).is_err());
        assert!(store.data().profiles.is_empty());
        assert!(store.data().active_profile.is_none());
    }

    #[test]
    fn incompatible_import_preserves_active_profile_and_disk() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let mut old = make_profile("old".into(), "old".into(), ProfileKind::Local, None);
        old.content = "proxies: []\nrules: ['MATCH,DIRECT']".into();
        persist_imported_profile(&mut store, &old).unwrap();
        let mut unsupported = make_profile(
            "unsupported".into(),
            "unsupported".into(),
            ProfileKind::Local,
            None,
        );
        unsupported.content = crossbow_core::subscription::normalize_profile_content(
            "vless://00000000-0000-4000-8000-000000000001@host:443?security=reality&pbk=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        )
        .unwrap();
        // A successful advisory preview cannot bypass a later engine change.
        validate_import_candidate(store.data(), &unsupported).unwrap();
        store
            .transaction(|data| {
                data.engine.engine = crossbow_core::Engine::SingBox;
                Ok(())
            })
            .unwrap();
        let before = std::fs::read(dir.path().join("store.json")).unwrap();
        let state = serde_json::to_value(store.data()).unwrap();
        assert!(persist_imported_profile(&mut store, &unsupported).is_err());
        assert_eq!(serde_json::to_value(store.data()).unwrap(), state);
        assert_eq!(
            std::fs::read(dir.path().join("store.json")).unwrap(),
            before
        );
    }
    #[test]
    fn native_singbox_import_rejects_wrong_engine_without_publication() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let mut old = make_profile("old".into(), "old".into(), ProfileKind::Local, None);
        old.content = "proxies: []\nrules: ['MATCH,DIRECT']".into();
        persist_imported_profile(&mut store, &old).unwrap();
        let mut native = make_profile("native".into(), "native".into(), ProfileKind::Local, None);
        native.content = r#"{"outbounds":[{"type":"direct","tag":"direct"}]}"#.into();
        let before = std::fs::read(dir.path().join("store.json")).unwrap();
        let memory = serde_json::to_value(store.data()).unwrap();
        assert!(persist_imported_profile(&mut store, &native).is_err());
        assert_eq!(serde_json::to_value(store.data()).unwrap(), memory);
        assert_eq!(
            std::fs::read(dir.path().join("store.json")).unwrap(),
            before
        );
        store
            .transaction(|data| {
                data.engine.engine = crossbow_core::Engine::SingBox;
                Ok(())
            })
            .unwrap();
        persist_imported_profile(&mut store, &native).unwrap();
        assert_eq!(store.data().profiles.len(), 2);
        assert_eq!(store.data().active_profile.as_deref(), Some("old"));
    }
    #[test]
    fn remote_and_local_import_retry_only_publishes_one_profile() {
        for kind in [ProfileKind::Remote, ProfileKind::Local] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("store.json");
            let mut store = Store::open(dir.path()).unwrap();
            store.save().unwrap();
            let mut first = make_profile("failed".into(), "test".into(), kind, None);
            first.content = "proxies: []\nrules: ['MATCH,DIRECT']".into();
            let injection = crossbow_core::secure_write::inject_path_at(&path, 4);
            assert!(persist_imported_profile(&mut store, &first).is_err());
            drop(injection);
            assert!(store.data().profiles.is_empty());
            assert!(store.data().active_profile.is_none());
            let mut retry = make_profile("retry".into(), "test".into(), kind, None);
            retry.content = first.content.clone();
            persist_imported_profile(&mut store, &retry).unwrap();
            assert_eq!(store.data().profiles.len(), 1);
            assert_eq!(store.data().active_profile.as_deref(), Some("retry"));
            let reopened = Store::open(dir.path()).unwrap();
            assert_eq!(
                serde_json::to_value(reopened.data()).unwrap(),
                serde_json::to_value(store.data()).unwrap(),
            );
        }
    }
    #[test]
    fn custom_group_warning_formatting_and_inactive_conflict_rejection() {
        let warnings = vec![
            crossbow_core::custom_groups::InjectWarning {
                group_id: "g1".into(),
                group_name: "AI".into(),
                missing: vec![
                    "n1".into(),
                    "n2".into(),
                    "n3".into(),
                    "n4".into(),
                    "n5".into(),
                    "n6".into(),
                ],
                skipped: false,
            },
            crossbow_core::custom_groups::InjectWarning {
                group_id: "g2".into(),
                group_name: "AllGone".into(),
                missing: vec!["x1".into()],
                skipped: true,
            },
            crossbow_core::custom_groups::InjectWarning {
                group_id: "g3".into(),
                group_name: "EmptyFilter".into(),
                missing: vec![],
                skipped: true,
            },
        ];
        let text = format_custom_group_warnings(&warnings);
        assert!(text.contains("AI"));
        assert!(text.contains("n5"));
        assert!(!text.contains("n6"));
        assert!(text.contains("6"));
        assert!(text.contains("AllGone"));
        assert!(text.contains("EmptyFilter"));

        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let mut profile = make_profile("p1".into(), "Sub".into(), ProfileKind::Remote, None);
        profile.content = "proxies:\n  - {name: N1, type: http, server: 127.0.0.1, port: 80}\nproxy-groups:\n  - {name: Auto, type: select, proxies: [N1]}\nrules: ['MATCH,Auto']\n".into();
        store
            .transaction(|data| {
                data.profiles.push(profile.clone());
                data.custom_groups
                    .push(crossbow_core::custom_groups::Group {
                        id: "cg1".into(),
                        profile_id: "p1".into(),
                        name: "AI".into(),
                        kind: crossbow_core::custom_groups::Kind::Select,
                        membership: crossbow_core::custom_groups::Membership::Explicit,
                        members: vec!["N1".into()],
                        filter: String::new(),
                        url: "https://www.gstatic.com/generate_204".into(),
                        interval: 300,
                        tolerance: 50,
                    });
                Ok(())
            })
            .unwrap();
        let before_disk = std::fs::read(dir.path().join("store.json")).unwrap();
        let colliding = "proxies:\n  - {name: N1, type: http, server: 127.0.0.1, port: 80}\nproxy-groups:\n  - {name: AI, type: select, proxies: [N1]}\nrules: ['MATCH,AI']\n".to_string();
        let err = store
            .transaction(|data| {
                data.update_profile_content("p1", colliding, 123, None)?;
                crossbow_core::check_profile_custom_groups(data, "p1", true)?;
                Ok(())
            })
            .unwrap_err();
        assert!(err.contains("AI"));
        assert_eq!(
            std::fs::read(dir.path().join("store.json")).unwrap(),
            before_disk
        );
    }

    #[test]
    fn safe_mode_import_validation_skips_broken_overrides() {
        let mut schema = crossbow_core::StoreSchema::default();
        schema.overrides.push(crossbow_core::OverrideDef {
            id: "bad-ov".into(),
            name: "Bad".into(),
            kind: crossbow_core::OverrideKind::Script,
            enabled: true,
            content: "not valid javascript ((((".into(),
            last_error: None,
        });
        let mut profile = make_profile("new".into(), "new".into(), ProfileKind::Local, None);
        profile.content = "proxies: []\nrules: ['MATCH,DIRECT']".into();
        profile.override_ids = vec!["bad-ov".into()];

        assert!(validate_import_candidate_with(&schema, &profile, true).is_err());
        assert!(validate_import_candidate_with(&schema, &profile, false).is_ok());
    }

    #[test]
    fn render_warning_details_filters_info_and_prefixes() {
        let diags = vec![
            crossbow_core::ConfigDiagnostic {
                severity: crossbow_core::DiagnosticSeverity::Warning,
                code: "remote.stripped_system_key".into(),
                subject: "external-controller-unix".into(),
                count: 1,
            },
            crossbow_core::ConfigDiagnostic {
                severity: crossbow_core::DiagnosticSeverity::Info,
                code: "remote.stripped_inbound_key".into(),
                subject: "port".into(),
                count: 1,
            },
            crossbow_core::ConfigDiagnostic {
                severity: crossbow_core::DiagnosticSeverity::Warning,
                code: "singbox.proxy_skipped".into(),
                subject: "snell".into(),
                count: 2,
            },
        ];
        assert_eq!(
            format_render_warning_details(&diags, "remote."),
            "external-controller-unix"
        );
        assert_eq!(
            format_render_warning_details(&diags, "singbox."),
            "snell ×2"
        );
    }
}
