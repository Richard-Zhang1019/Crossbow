use super::*;

#[test]
fn explicit_https_history_does_not_become_primary_http_delay() {
    let node = serde_json::json!({"history":[{"delay":99}],"extra":{BENCHMARK_URL_HTTPS:{"history":[{"delay":99}]}}});
    assert_eq!(comparable_delay(&node), None);
    let mut both = node;
    both["extra"][BENCHMARK_URL] = serde_json::json!({"history":[{"delay":42}]});
    assert_eq!(comparable_delay(&both), Some(42));
}

#[test]
fn node_delay_distinguishes_controller_timeout_from_other_failures() {
    let node = "Node 504 timeout";
    let path = format!(
        "{}?url={BENCHMARK_URL}&timeout=5000",
        build_path(&["/proxies", node, "delay"])
    );
    let (controller, server) = scripted_controller(vec![
        ("GET", path.clone(), 504, "{}".into()),
        ("GET", path.clone(), 503, "{}".into()),
        ("GET", path, 200, "{\"delay\":42}".into()),
    ]);
    assert!(matches!(
        controller.measure_node_delay(node),
        Err(NodeDelayError::Timeout(_))
    ));
    assert!(matches!(
        controller.measure_node_delay(node),
        Err(NodeDelayError::Failed(_))
    ));
    assert_eq!(controller.test_node_delay(node).unwrap(), 42);
    server.join().unwrap();
    // 控制器不可达 = Controller（不是节点故障，#491）。
    assert!(matches!(
        controller.measure_node_delay(node),
        Err(NodeDelayError::Controller(_))
    ));
}

/// #491：主目标超时 → 不同运营方的复核目标再测一次；复核成功单独
/// 标记（不与主目标混排），两目标超时分别归为目标探测超时。控制层错误不复核。
#[test]
fn timeout_review_uses_independent_target_and_marks_the_sample() {
    let node = "Node 504";
    let primary = format!(
        "{}?url={BENCHMARK_URL}&timeout=5000",
        build_path(&["/proxies", node, "delay"])
    );
    let review = format!(
        "{}?url={BENCHMARK_URL_REVIEW}&timeout=5000",
        build_path(&["/proxies", node, "delay"])
    );
    let (controller, server) = scripted_controller(vec![
        ("GET", primary.clone(), 504, "{}".into()),
        ("GET", review.clone(), 200, "{\"delay\":88}".into()),
    ]);
    let sample = controller
        .measure_node_delay_with_review(
            node,
            &|| true,
            std::time::Instant::now() + Duration::from_secs(20),
            true,
        )
        .unwrap();
    assert_eq!(sample.delay_ms, 88);
    assert!(sample.reviewed);
    server.join().unwrap();
}

#[test]
fn review_failure_is_a_node_timeout_and_controller_errors_skip_review() {
    let node = "Node both";
    let primary = format!(
        "{}?url={BENCHMARK_URL}&timeout=5000",
        build_path(&["/proxies", node, "delay"])
    );
    let review = format!(
        "{}?url={BENCHMARK_URL_REVIEW}&timeout=5000",
        build_path(&["/proxies", node, "delay"])
    );
    // 两轮都超时 = Timeout（不等同于控制器错误），且请求顺序 = 主 → 复核。
    let (controller, server) = scripted_controller(vec![
        ("GET", primary.clone(), 504, "{}".into()),
        ("GET", review.clone(), 504, "{}".into()),
    ]);
    assert!(matches!(
        controller.measure_node_delay_with_review(
            node,
            &|| true,
            std::time::Instant::now() + Duration::from_secs(20),
            true,
        ),
        Err(NodeDelayError::Timeout(_))
    ));
    server.join().unwrap();

    // 控制器传输失败（服务器已关）：直接 Controller，不发复核请求。
    let (controller, dead_server) = scripted_controller(vec![]);
    dead_server.join().unwrap();
    assert!(matches!(
        controller.measure_node_delay_with_review(
            node,
            &|| true,
            std::time::Instant::now() + Duration::from_secs(20),
            true,
        ),
        Err(NodeDelayError::Controller(_))
    ));
    let _ = controller;
}

#[test]
fn healthy_primary_has_one_sample_and_cancelled_or_expired_tests_make_no_requests() {
    let node = "one";
    let primary = format!(
        "{}?url={BENCHMARK_URL}&timeout=5000",
        build_path(&["/proxies", node, "delay"])
    );
    let (controller, server) =
        scripted_controller(vec![("GET", primary, 200, "{\"delay\":33}".into())]);
    let sample = controller
        .measure_node_delay_with_review(
            node,
            &|| true,
            std::time::Instant::now() + Duration::from_secs(5),
            true,
        )
        .unwrap();
    assert_eq!(sample.target, BENCHMARK_URL);
    assert_eq!(sample.sample_count, 1);
    assert!(!sample.reviewed);
    assert!(sample.tested_at_ms > 0);
    server.join().unwrap();
    assert!(matches!(
        controller.measure_node_delay_with_review(
            node,
            &|| false,
            std::time::Instant::now() + Duration::from_secs(5),
            true
        ),
        Err(NodeDelayError::Cancelled(_))
    ));
    assert!(matches!(
        controller.measure_node_delay_with_review(node, &|| true, std::time::Instant::now(), true),
        Err(NodeDelayError::Skipped(_))
    ));
}

#[test]
fn cancellation_during_primary_prevents_late_success_and_review_requests() {
    for status in [200, 504] {
        let node = "cancel";
        let primary = format!(
            "{}?url={BENCHMARK_URL}&timeout=5000",
            build_path(&["/proxies", node, "delay"])
        );
        let (controller, server) =
            scripted_controller(vec![("GET", primary, status, "{\"delay\":30}".into())]);
        let checks = std::cell::Cell::new(0);
        let current = || {
            let old = checks.get();
            checks.set(old + 1);
            old == 0
        };
        assert!(matches!(
            controller.measure_node_delay_with_review(
                node,
                &current,
                std::time::Instant::now() + Duration::from_secs(5),
                true
            ),
            Err(NodeDelayError::Cancelled(_))
        ));
        server.join().unwrap();
    }
}

#[test]
fn controllers_with_shared_selection_history_do_not_get_an_alternate_target() {
    let node = "shared-history";
    let primary = format!(
        "{}?url={BENCHMARK_URL_HTTPS}&timeout=5000",
        build_path(&["/proxies", node, "delay"])
    );
    let (controller, server) = scripted_controller(vec![("GET", primary, 504, "{}".into())]);
    assert!(matches!(
        controller.measure_node_delay_with_review(
            node,
            &|| true,
            std::time::Instant::now() + Duration::from_secs(5),
            false
        ),
        Err(NodeDelayError::Timeout(_))
    ));
    server.join().unwrap();
}

#[test]
fn malformed_controller_reply_is_not_a_node_failure() {
    let node = "bad-json";
    let primary = format!(
        "{}?url={BENCHMARK_URL}&timeout=5000",
        build_path(&["/proxies", node, "delay"])
    );
    let (controller, server) =
        scripted_controller(vec![("GET", primary, 200, "invalid JSON".into())]);
    assert!(matches!(
        controller.measure_node_delay_with_review(
            node,
            &|| true,
            std::time::Instant::now() + Duration::from_secs(5),
            true
        ),
        Err(NodeDelayError::Controller(_))
    ));
    server.join().unwrap();
}

#[test]
fn controller_statuses_and_removed_nodes_are_not_node_failures() {
    for status in [302, 400, 401, 403, 404, 500] {
        let node = "status";
        let path = format!(
            "{}?url={BENCHMARK_URL}&timeout=5000",
            build_path(&["/proxies", node, "delay"])
        );
        let (controller, server) = scripted_controller(vec![("GET", path, status, "{}".into())]);
        let result = controller.measure_node_delay_with_review(
            node,
            &|| true,
            std::time::Instant::now() + Duration::from_secs(5),
            true,
        );
        if status == 404 {
            assert!(matches!(result, Err(NodeDelayError::Skipped(_))));
        } else {
            assert!(matches!(result, Err(NodeDelayError::Controller(_))));
        }
        server.join().unwrap();
    }
}

#[test]
fn groups_do_not_reuse_review_latency_as_a_primary_measurement() {
    let raw = serde_json::json!({"proxies": {
        "Group": {"type": "Selector", "all": ["A", "B", "C", "Legacy"]},
        "A": {"type":"Direct", "history":[{"delay":88}], "extra": {
            BENCHMARK_URL: {"history":[{"delay":31}]}, BENCHMARK_URL_REVIEW: {"history":[{"delay":88}]}}},
        "B": {"type":"Direct", "history":[{"delay":88}], "extra": {
            BENCHMARK_URL: {"history":[{"delay":0}]}, BENCHMARK_URL_REVIEW: {"history":[{"delay":88}]}}},
        "C": {"type":"Direct", "history":[{"delay":88}], "extra": {BENCHMARK_URL_REVIEW: {"history":[{"delay":88}]}}},
        "Legacy": {"type":"Direct", "history":[{"delay":42}]}
    }});
    let (controller, server) =
        scripted_controller(vec![("GET", "/proxies".into(), 200, raw.to_string())]);
    let groups = controller.groups().unwrap();
    let values: Vec<_> = groups[0].nodes.iter().map(|node| node.delay_ms).collect();
    assert_eq!(values, vec![Some(31), None, None, Some(42)]);
    server.join().unwrap();
}
