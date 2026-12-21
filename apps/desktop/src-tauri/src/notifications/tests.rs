use super::*;
use std::time::{Duration, Instant};

#[test]
fn retry_system_proxy_action_uses_frontend_contract_name() {
    assert_eq!(
        serde_json::to_string(&Action::RetrySystemProxy).unwrap(),
        "\"retrySystemProxy\""
    );
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn pending_tun_restore_preserves_retry_source_and_replaces_progress() {
    for source in ["tun-switch", "tray-tun", "tun-health"] {
        let mut queue = visible_queue();
        queue.push(Notice::new(Kind::Progress, "tray.tun", source));
        queue.push(tun_restore_pending_notice(source));
        let pending: Vec<_> = queue.entries.iter().filter(|n| n.is_pending()).collect();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].kind, Kind::Error);
        assert_eq!(pending[0].source, source);
        assert_eq!(proxy_restore_after_tun(source), Ok(true));
        assert!(pending[0]
            .actions
            .iter()
            .any(|a| matches!(a, Action::RetrySystemProxy)));
        queue.resolve(source);
        assert!(!queue.entries.iter().any(|n| n.is_pending()));
    }
    assert_eq!(proxy_restore_after_tun("sysproxy-core-recovery"), Ok(false));
    assert!(proxy_restore_after_tun("tun-restore").is_err());
}

fn visible_queue() -> Queue {
    let mut queue = Queue::default();
    queue.ready.insert("main".into());
    queue.target = "main".into();
    queue
}
#[test]
fn secrets_are_removed_before_snapshot_and_history() {
    let mut queue = visible_queue();
    let mut notice = Notice::new(Kind::Error, "failure", "subscription");
    notice.title = "https://user:password@example.com/private-key?token=token-value".into();
    notice.details = "Authorization: Bearer bearer-value; secret=controller-value\n{\"password\":\"password with spaces\",\"token\":\"json-token\"}".into();
    queue.push(notice);
    let serialized = serde_json::to_string(&queue.snapshot()).unwrap();
    for secret in [
        "private-key",
        "token-value",
        "bearer-value",
        "controller-value",
        "password with spaces",
        "json-token",
        "user:password",
    ] {
        assert!(
            !serialized.contains(secret),
            "leaked {secret}: {serialized}"
        );
    }
    assert!(serialized.contains("redacted"));
}
#[test]
fn node_uris_are_redacted_even_if_the_scheme_has_no_userinfo() {
    let output = redact(
        "tuic://id:secret@node.test:443 ssr://credential-in-host https://subscription.test/private",
    );
    assert_eq!(
        output,
        "[redacted URL] [redacted URL] https://subscription.test/[redacted]"
    );
}

#[test]
fn redact_strips_two_part_auth_headers_cookies_uuid_and_private_keys() {
    let input = concat!(
        "Authorization: Basic dXNlcjpwYXNz\n",
        "Proxy-Authorization: Digest username=\"alice\", response=\"deadbeef\"\n",
        "Cookie: session=sess_secret_1; csrf=csrf_secret_2\n",
        "Set-Cookie: sid=sid_secret_3; Path=/; HttpOnly\n",
        "uuid=00000000-0000-4000-8000-000000000001\n",
        "private-key=priv_dash_secret\n",
        "{\"private_key\":\"priv_json_secret\",\"cookie\":\"json_cookie_secret\"}"
    );
    let output = redact(input);
    for secret in [
        "dXNlcjpwYXNz",
        "deadbeef",
        "sess_secret_1",
        "csrf_secret_2",
        "sid_secret_3",
        "00000000-0000-4000-8000-000000000001",
        "priv_dash_secret",
        "priv_json_secret",
        "json_cookie_secret",
    ] {
        assert!(!output.contains(secret), "leaked {secret}: {output}");
    }
    assert!(output.contains("Authorization: [redacted]"));
    assert!(output.contains("Proxy-Authorization: [redacted]"));
    assert!(output.contains("Cookie: [redacted]"));
    assert!(output.contains("Set-Cookie: [redacted]"));
    assert!(output.contains("uuid=[redacted]"));
    assert!(output.contains("private-key=[redacted]"));
    assert!(output.contains("\"private_key\":[redacted]"));
}

#[test]
fn redact_preserves_full_redaction_across_apostrophes_semicolons_and_escaped_quotes() {
    let input = concat!(
        "Cookie: note=it's; session=apostrophe_cookie_secret\n",
        "Authorization: Custom a=1; sig=semicolon_auth_secret\n",
        "Authorization: Digest realm='app', response=singlequote_auth_secret\n",
        "{\"cookie\":\"a\\\"escaped_cookie_secret\",\"other\":\"keep_me\"}\n",
        "{'cookie':'single_quoted_cookie_secret','other':'keep_single'}"
    );
    let output = redact(input);
    for secret in [
        "apostrophe_cookie_secret",
        "semicolon_auth_secret",
        "singlequote_auth_secret",
        "escaped_cookie_secret",
        "single_quoted_cookie_secret",
    ] {
        assert!(!output.contains(secret), "leaked {secret}: {output}");
    }
    assert!(output.contains("Cookie: [redacted]"));
    assert!(output.contains("Authorization: [redacted]"));
    assert!(output.contains("keep_me"));
    assert!(output.contains("keep_single"));
}

#[test]
fn displayed_time_pauses_without_a_renderer_and_while_interacting() {
    let mut queue = visible_queue();
    let id = queue.push(Notice::new(Kind::Success, "done", "save"));
    queue.tick(1000);
    queue.entries[0].paused = true;
    queue.tick(9000);
    assert_eq!(queue.entries[0].remaining, Some(2000));
    queue.entries[0].paused = false;
    queue.ready.clear(); // Destroyed webview: do not consume time.
    queue.tick(9000);
    queue.ready.insert("notifications".into());
    queue.target = "notifications".into();
    queue.tick(1999);
    assert_eq!(queue.active()[0].id, id);
    queue.tick(1);
    assert!(queue.active().is_empty());
    assert_eq!(queue.snapshot().history.len(), 1);
}
#[test]
fn closing_overlay_keeps_unresolved_history_and_allows_new_notices() {
    let mut queue = visible_queue();
    queue.push(Notice::new(Kind::Error, "failed", "download-a"));
    queue.push(Notice::new(Kind::Error, "failed", "download-b"));
    let revision = queue.revision;
    queue.dismiss_active();
    queue.tick(250);
    assert!(queue.revision > revision);
    assert!(queue.active().is_empty());
    let history = queue.snapshot().history;
    assert_eq!(history.len(), 2);
    assert!(history
        .iter()
        .all(|notice| notice.dismissed && notice.is_pending()));
    assert!(history.iter().all(|notice| notice.read_at.is_none()));

    let mut repeated = Notice::new(Kind::Error, "failed", "download-a");
    repeated.details = "new diagnostic details".into();
    queue.push(repeated);
    assert!(queue.active().is_empty());
    let next = queue.push(Notice::new(Kind::Error, "new failure", "download-c"));
    assert_eq!(queue.active().len(), 1);
    assert_eq!(queue.active()[0].id, next);
    assert_eq!(queue.snapshot().history.len(), 3);
}
#[test]
fn native_reminder_dismisses_its_batch_without_losing_unread_problems() {
    let mut queue = Queue::default(); // No renderer while running in the tray.
    let first = queue.push(Notice::new(Kind::Warning, "failed", "first"));
    let displayed = queue
        .active()
        .into_iter()
        .map(|n| (n.id, n.generation))
        .collect::<Vec<_>>();
    let second = queue.push(Notice::new(Kind::Error, "failed", "second"));
    queue.tick(60_000); // A missing/expired system reminder does not expire cards.
    assert_eq!(
        queue
            .entries
            .iter()
            .find(|n| n.id == first)
            .unwrap()
            .remaining,
        Some(8000)
    );
    queue.dismiss_batch(&displayed);
    assert_eq!(queue.active()[0].id, second);
    assert!(queue
        .entries
        .iter()
        .all(|n| n.is_pending() && n.read_at.is_none()));
    assert_eq!(queue.snapshot().history.len(), 2);
    queue.ready.insert("main".into());
    queue.target = "main".into();
    assert_eq!(queue.snapshot().active[0].id, second);
}
#[test]
fn late_native_dismissal_cannot_hide_a_new_attempt_with_the_same_id() {
    let mut queue = Queue::default();
    let id = queue.push(Notice::new(Kind::Progress, "download", "op"));
    let displayed = vec![(id.clone(), queue.entries[0].generation)];
    queue.push(Notice::new(Kind::Error, "download", "op"));
    queue.dismiss_batch(&displayed);
    assert_eq!(queue.active()[0].id, id);
    assert_eq!(queue.active()[0].kind, Kind::Error);
    let generation = queue.entries[0].generation;
    queue.push(Notice::new(Kind::Error, "download", "op"));
    assert_eq!(queue.entries[0].generation, generation); // Repeats do not re-alert.
}
#[cfg(target_os = "linux")]
#[test]
fn repeated_faults_reordering_cards_do_not_repeat_the_native_reminder() {
    let mut queue = Queue::default();
    queue.push(Notice::new(Kind::Error, "failed", "first"));
    queue.push(Notice::new(Kind::Error, "failed", "second"));
    let before = native_reminder(&queue.active(), false);
    queue.push(Notice::new(Kind::Error, "failed", "first"));
    assert!(before == native_reminder(&queue.active(), false));
}
#[test]
fn errors_preempt_progress_without_consuming_queued_lifetimes() {
    let mut queue = visible_queue();
    for source in ["download-a", "download-b", "download-c"] {
        queue.push(Notice::new(Kind::Progress, "download", source));
    }
    let queued = queue.push(Notice::new(Kind::Success, "saved", "save"));
    let error = queue.push(Notice::new(Kind::Error, "failed", "tun"));
    assert_eq!(queue.active()[0].id, error);
    queue.tick(5000);
    assert_eq!(
        queue
            .entries
            .iter()
            .find(|n| n.id == queued)
            .unwrap()
            .remaining,
        Some(3000)
    );
    assert!(
        !queue
            .entries
            .iter()
            .find(|n| n.id == error)
            .unwrap()
            .dismissed
    );
}
#[test]
fn progress_and_results_share_a_card_and_dismissal_does_not_hide_failure() {
    let mut queue = visible_queue();
    let id = queue.push(Notice::new(Kind::Progress, "download", "op"));
    queue.entries[0].dismissed = true;
    let mut progress = Notice::new(Kind::Progress, "download", "op");
    progress.progress = Some(50.0);
    queue.push(progress);
    assert!(queue.active().is_empty());
    queue.push(Notice::new(Kind::Error, "failed", "op"));
    assert_eq!(queue.entries.len(), 1);
    assert_eq!(queue.active()[0].id, id);
    queue.push(Notice::new(Kind::Error, "failed", "op"));
    assert_eq!(queue.active()[0].count, 2);
    queue.entries[0].dismissed = true;
    queue.push(Notice::new(Kind::Error, "failed", "op"));
    assert!(queue.active().is_empty()); // Background repeats stay dismissed.
    queue.push(Notice::new(Kind::Progress, "retry", "op"));
    assert!(!queue.active().is_empty()); // An explicit retry is visible.
    queue.push(Notice::new(Kind::Success, "done", "op"));
    assert_eq!(queue.active()[0].duration, Some(3000));
}
#[test]
fn unrelated_success_cannot_erase_error_and_queue_is_bounded() {
    let mut queue = visible_queue();
    let id = queue.push(Notice::new(Kind::Error, "failed", "tun"));
    for index in 0..200 {
        queue.push(Notice::new(
            Kind::Success,
            "saved",
            &format!("save-{index}"),
        ));
    }
    assert!(queue.entries.len() <= MAX_HISTORY);
    assert!(queue.entries.iter().filter(|n| !n.dismissed).count() <= MAX_PENDING);
    assert_eq!(queue.active().len(), 2);
    assert_eq!(queue.active()[0].id, id);
}
#[test]
fn reading_and_dismissing_do_not_resolve_a_problem() {
    let mut q = visible_queue();
    let id = q.push(Notice::new(Kind::Error, "failed", "settings-theme"));
    q.entries[0].dismissed = true;
    q.mark_read(None);
    assert!(q.entries[0].read_at.is_some());
    assert!(q.entries[0].is_pending());
    assert_eq!(q.clear_completed(), 0);
    q.resolve("settings-theme");
    assert!(!q.entries[0].is_pending());
    assert_eq!(q.entries[0].id, id);
    assert!(q.active().is_empty());
}
#[test]
fn clearing_protects_pending_and_running_tasks_and_undo_does_not_replay() {
    let mut q = visible_queue();
    q.push(Notice::new(Kind::Error, "failed", "tun"));
    q.push(Notice::new(Kind::Warning, "warning", "subscription"));
    q.push(Notice::new(Kind::Progress, "download", "download"));
    q.push(Notice::new(Kind::Success, "done", "import"));
    assert_eq!(q.clear_completed(), 1);
    assert_eq!(q.entries.len(), 3);
    assert_eq!(q.restore_completed(), 1);
    assert!(
        q.entries
            .iter()
            .find(|n| n.source == "import")
            .unwrap()
            .dismissed
    );
    assert_eq!(q.restore_completed(), 0);
    q.clear_completed();
    q.push(Notice::new(Kind::Error, "failed", "import"));
    assert_eq!(q.restore_completed(), 0); // A newer failure wins over undo.
    assert!(q
        .entries
        .iter()
        .find(|n| n.source == "import")
        .unwrap()
        .is_pending());
    q.push(Notice::new(Kind::Success, "done", "save"));
    q.clear_completed();
    q.cleared.as_mut().unwrap().1 = Instant::now() - Duration::from_secs(11);
    assert_eq!(q.restore_completed(), 0);
}
#[test]
fn background_repeats_merge_but_explicit_retry_can_reappear() {
    let mut q = visible_queue();
    let mut n = Notice::new(Kind::Error, "failed", "save");
    n.dedupe_key = "save".into();
    let id = q.push(n.clone());
    q.mark_read(None);
    q.entries[0].dismissed = true;
    n.details = "another transient port".into();
    q.push(n.clone());
    assert_eq!(q.entries.len(), 1);
    assert_eq!(q.entries[0].count, 2);
    assert!(q.entries[0].read_at.is_some());
    assert!(q.active().is_empty());
    n.operation_id = "save-attempt-2".into();
    q.push(n);
    assert_eq!(q.active()[0].id, id);
    assert!(q.entries[0].read_at.is_none());
    assert_eq!(q.entries[0].count, 3);
}
#[test]
fn visible_controls_are_quiet_on_success_but_keep_and_resolve_failures() {
    let mut q = visible_queue();
    for code in ["tray.proxy", "tray.tun", "core.mode", "tray.profile"] {
        q.push(Notice::new(Kind::Progress, code, code));
        q.push(Notice::new(Kind::Success, code, code));
    }
    assert!(q.entries.is_empty());
    q.push(Notice::new(Kind::Error, "tray.tun", "tun-switch"));
    q.entries[0].dismissed = true;
    q.push(Notice::new(Kind::Progress, "tray.tun", "tun-switch"));
    q.push(Notice::new(Kind::Error, "tray.tun", "tun-switch"));
    assert!(!q.active().is_empty());
    q.push(Notice::new(Kind::Success, "tray.tun", "tun-switch"));
    assert_eq!(q.entries.len(), 1);
    assert!(q.entries[0].resolved_at.is_some());
    assert!(q.active().is_empty());
}
#[test]
fn even_unresolved_history_is_bounded_and_task_results_preserve_details() {
    let mut q = visible_queue();
    for i in 0..100 {
        q.push(Notice::new(Kind::Error, "failed", &format!("error-{i}")));
    }
    assert_eq!(q.entries.len(), MAX_HISTORY);
    assert_eq!(q.active().len(), 2);
    let mut n = Notice::new(Kind::Error, "failed", "recovery");
    n.details = "original sanitized diagnostic".into();
    let id = q.push(n);
    q.push(Notice::new(Kind::Success, "core.recovered", "recovery"));
    assert_eq!(q.entries[0].id, id);
    assert_eq!(q.entries[0].details, "original sanitized diagnostic");
    assert!(q.entries[0].resolved_at.is_some());
}

#[test]
fn navigation_page_maps_navigable_actions_and_ignores_retries() {
    // #561：导航动作逐一映射；Retry 动作返回 None 而非 panic
    // 原先的穷尽检查仍保留；遗漏新变体会在编译期报错。
    assert_eq!(navigation_page(&Action::Settings), Some("settings"));
    assert_eq!(navigation_page(&Action::Diagnostics), Some("diagnostics"));
    assert_eq!(navigation_page(&Action::Logs), Some("logs"));
    assert_eq!(navigation_page(&Action::Profiles), Some("profiles"));
    assert_eq!(navigation_page(&Action::Nodes), Some("proxies"));
    assert_eq!(navigation_page(&Action::ContinueSetup), Some("home"));
    assert_eq!(navigation_page(&Action::RetryDownload), None);
    assert_eq!(navigation_page(&Action::RetrySystemProxy), None);
}

#[test]
fn route_tick_expiry_delivers_updated_empty_snapshot_and_syncs_revision() {
    let mut queue = visible_queue();
    queue.push(Notice::new(Kind::Success, "done", "save"));

    let first = queue.advance_route("main", 0, false);
    assert!(first.needs_delivery);
    assert_eq!(first.snapshot.active.len(), 1);
    assert_eq!(first.snapshot.revision, queue.delivered_revision);

    let mid = queue.advance_route("main", 1000, false);
    assert!(!mid.needs_delivery);

    let expired = queue.advance_route("main", 2000, false);
    assert!(expired.needs_delivery);
    assert!(expired.snapshot.active.is_empty());
    assert_eq!(expired.snapshot.history.len(), 1);
    assert_eq!(expired.snapshot.revision, queue.revision);
    assert_eq!(expired.snapshot.revision, queue.delivered_revision);

    let idle = queue.advance_route("main", 250, false);
    assert!(!idle.needs_delivery);
}

#[test]
fn route_overlay_pre_tick_expiry_clears_overlay_without_double_tick() {
    let mut queue = Queue::default();
    queue.ready.insert(OVERLAY.into());
    queue.target = OVERLAY.into();
    let short = queue.push(Notice::new(Kind::Success, "done", "save"));
    let longer = queue.push(Notice::new(Kind::Info, "info", "hint"));

    let _ = queue.advance_route(OVERLAY, 0, true);
    queue.tick(3000);
    let partial = queue.advance_route(OVERLAY, 3000, true);
    assert!(partial.needs_delivery);
    assert_eq!(partial.snapshot.active.len(), 1);
    assert_eq!(partial.snapshot.active[0].id, longer);
    assert_ne!(partial.snapshot.active[0].id, short);
    assert_eq!(partial.snapshot.active[0].remaining, Some(2000));

    queue.tick(2000);
    let cleared = queue.advance_route("", 2000, true);
    assert_eq!(cleared.previous_target, OVERLAY);
    assert_eq!(cleared.target, "");
    assert!(cleared.needs_delivery);
    assert!(cleared.snapshot.active.is_empty());
}

#[test]
fn route_target_change_unpauses_and_delivers_updated_revision() {
    let mut queue = Queue::default();
    queue.ready.insert("main".into());
    queue.push(Notice::new(Kind::Success, "done", "save"));
    queue.entries[0].paused = true;

    let step = queue.advance_route("main", 0, false);
    assert!(step.needs_delivery);
    assert_eq!(step.target, "main");
    assert!(!queue.entries[0].paused);
    assert_eq!(step.snapshot.revision, queue.revision);
    assert_eq!(step.snapshot.revision, queue.delivered_revision);
}

#[test]
fn code_specific_resolve_closes_restart_hints_without_touching_other_info_or_unrelated_errors() {
    let mut queue = visible_queue();
    queue.push(Notice::new(Kind::Info, RESTART_HINT_CODE, "proxy-select-a"));
    assert!(!queue.entries[0].is_pending());
    assert!(queue.entries[0].is_restart_hint());
    assert_eq!(queue.active().len(), 1);

    assert!(queue.resolve_matching("proxy-select-a", Some(RESTART_HINT_CODE)));
    assert!(queue.active().is_empty());
    assert!(queue.entries[0].resolved_at.is_some());
    assert!(queue.entries[0].read_at.is_some());
    assert!(queue.entries[0].dismissed);

    queue.push(Notice::new(Kind::Info, "tun.reestablished", "tun-health"));
    queue.resolve("tun-health");
    assert_eq!(queue.active().len(), 1);
    assert!(queue.entries[0].resolved_at.is_none());

    queue.push(Notice::new(Kind::Error, "failed", "proxy-select-b"));
    assert!(!queue.resolve_matching("proxy-select-b", Some(RESTART_HINT_CODE)));
    assert_eq!(queue.entries[0].source, "proxy-select-b");
    assert!(queue.entries[0].is_pending());

    queue.push(Notice::new(Kind::Info, RESTART_HINT_CODE, "proxy-select-c"));
    queue.resolve("proxy-select-c");
    assert!(queue
        .entries
        .iter()
        .find(|n| n.source == "proxy-select-c")
        .unwrap()
        .resolved_at
        .is_none());
    assert!(queue.resolve_matching("proxy-select-c", Some(RESTART_HINT_CODE)));
}

mod workflow_navigation_tests {
    #[test]
    fn notification_target_uses_resource_and_known_settings_anchor() {
        let profile: serde_json::Value = serde_json::from_str(&super::navigation_target(
            "profiles",
            "profile-auto-update-test-profile",
        ))
        .unwrap();
        assert_eq!(profile["profileId"], "test-profile");
        assert_eq!(profile["control"], "cb-profile-detail");
        let settings: serde_json::Value =
            serde_json::from_str(&super::navigation_target("settings", "setting-port")).unwrap();
        assert_eq!(settings["control"], "mixed-port");
        assert_eq!(settings["settingSection"], "network");
        let dns: serde_json::Value =
            serde_json::from_str(&super::navigation_target("settings", "dns-settings")).unwrap();
        assert_eq!(dns["settingSection"], "network");
        let bypass: serde_json::Value =
            serde_json::from_str(&super::navigation_target("settings", "proxy-bypass")).unwrap();
        assert_eq!(bypass["settingSection"], "network");
        assert_eq!(bypass["control"], "cb-proxy-bypass");
        for source in ["core-download", "system-proxy", "tray-proxy"] {
            let target: serde_json::Value =
                serde_json::from_str(&super::navigation_target("settings", source)).unwrap();
            assert_eq!(target["settingSection"], "network");
            assert_eq!(target["control"], "cb-core-download");
        }
        let setup: serde_json::Value =
            serde_json::from_str(&super::navigation_target("home", "core-download")).unwrap();
        assert_eq!(setup["page"], "home");
        assert_eq!(setup["control"], "cb-first-connection");
        let unknown: serde_json::Value =
            serde_json::from_str(&super::navigation_target("profiles", "unrelated")).unwrap();
        assert!(unknown.get("profileId").is_none());
        let logs: serde_json::Value =
            serde_json::from_str(&super::navigation_target("settings", "logs-settings")).unwrap();
        assert_eq!(logs["settingSection"], "app");
        let tun_home: serde_json::Value =
            serde_json::from_str(&super::navigation_target("home", "tun-health")).unwrap();
        assert_eq!(tun_home["page"], "home");
        assert_eq!(tun_home["control"], "cb-setup-tun");
    }
}
