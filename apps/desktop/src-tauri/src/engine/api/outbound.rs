//! 当前出口解析与配置切换期出口连通性探活。

use super::*;

impl Controller {
    /// 当前出口：规则模式取最后一条 MATCH 规则的目标组并解析其当前节点；
    /// 全局模式取 GLOBAL.now。`final_fallback` 用于 /rules 里没有 MATCH
    /// 规则的内核（sing-box clash api 不合成 MATCH）：读配置的 route.final。
    pub fn current_outbound(&self, final_fallback: Option<&str>) -> Result<OutboundInfo, String> {
        self.outbound_snapshot(final_fallback)
            .map(|(outbound, _, _)| outbound)
    }

    pub(super) fn outbound_snapshot(
        &self,
        final_fallback: Option<&str>,
    ) -> Result<(OutboundInfo, Option<String>, Option<String>), String> {
        let configs = self.get_json("/configs")?;
        let mode = configs
            .get("mode")
            .and_then(|m| m.as_str())
            .unwrap_or("rule")
            .to_ascii_lowercase();
        // Direct 模式没有规则/节点决策：出口恒为 DIRECT。提前返回也避免
        // 在直连模式下白等 /proxies 或 /rules。
        if mode == "direct" {
            return Ok((
                OutboundInfo {
                    mode,
                    node: "DIRECT".into(),
                    delay_ms: None,
                    chain: vec!["DIRECT".into()],
                },
                Some("Direct".into()),
                None,
            ));
        }
        let proxies_v = self.get_json("/proxies")?;
        let all = proxies_v
            .get("proxies")
            .and_then(|p| p.as_object())
            .ok_or("malformed /proxies")?;

        // 沿 now 链下钻到具体节点，附带其最新延迟；同时记录路径上未手动固定的自动组（URLTest/Fallback）。
        // now 为空串（如测速未完成的 urltest）时停在当前层，不能把链路截断成空名。
        let resolve = |start: &str| -> (String, Option<u64>, Option<String>) {
            let mut cur = start.to_string();
            let mut auto_group = None;
            for _ in 0..6 {
                let Some(node) = all.get(&cur) else { break };
                let kind = node.get("type").and_then(|t| t.as_str()).unwrap_or("");
                let fixed = node
                    .get("fixed")
                    .and_then(|n| n.as_str())
                    .filter(|n| !n.is_empty());
                if matches!(kind, "URLTest" | "Fallback") && fixed.is_none() {
                    auto_group = Some(cur.clone());
                }
                match node.get("now").and_then(|n| n.as_str()) {
                    Some(next) if !next.is_empty() => cur = next.to_string(),
                    Some(_) => break,
                    None => {
                        let delay = comparable_delay(node);
                        return (cur, delay, auto_group);
                    }
                }
            }
            (cur, None, auto_group)
        };

        let (node, delay_ms, chain, auto_group) = if mode == "global" {
            let (n, d, ag) = resolve("GLOBAL");
            (n, d, vec!["GLOBAL".to_string()], ag)
        } else {
            let rules = self.get_json("/rules")?;
            let match_target = rules
                .get("rules")
                .and_then(|r| r.as_array())
                .and_then(|arr| {
                    arr.iter().rev().find(|r| {
                        r.get("type")
                            .and_then(|t| t.as_str())
                            .map(|t| t.eq_ignore_ascii_case("Match"))
                            .unwrap_or(false)
                    })
                })
                .and_then(|r| r.get("proxy"))
                .and_then(|p| p.as_str())
                .map(String::from);
            let target = match_target
                .or_else(|| final_fallback.map(String::from))
                .unwrap_or_else(|| "DIRECT".to_string());
            if target == "DIRECT" || target == "REJECT" {
                (target.clone(), None, vec![target], None)
            } else {
                let (n, d, ag) = resolve(&target);
                (n, d, vec![target], ag)
            }
        };
        let kind = all.get(&node).and_then(|proxy| {
            // A group with no resolved member does not identify a concrete exit.
            if proxy["all"].is_array() {
                return None;
            }
            proxy["type"].as_str().map(str::to_owned)
        });
        Ok((
            OutboundInfo {
                mode,
                node,
                delay_ms,
                chain,
            },
            kind,
            auto_group,
        ))
    }

    /// `None` means the controller did not identify a testable proxy or could
    /// not complete the test. Only two explicit outbound failures mean offline.
    pub(crate) fn probe_config_outbound(&self, targets: [&str; 2]) -> Option<bool> {
        self.probe_config_outbound_detailed(targets).reachable
    }

    pub(crate) fn probe_config_outbound_detailed(
        &self,
        targets: [&str; 2],
    ) -> OutboundProbeOutcome {
        let first = self.probe_config_outbound_once(targets[0]);
        if first.reachable != Some(false) {
            return first;
        }
        // mihomo 的 url-test/fallback 组默认 lazy: true，单测叶子节点不会触发组内其他成员测速；
        // 首轮失败且经过未固定自动组时，先触发一次组测速，再复测解析后的新出口。
        if let Some(group) = first.auto_group.as_deref() {
            self.trigger_group_delay(group, targets[1]);
        }
        self.probe_config_outbound_once(targets[1])
    }

    fn trigger_group_delay(&self, group: &str, target: &str) {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("url", target)
            .append_pair("timeout", "3000")
            .finish();
        let path = format!("{}?{query}", build_path(&["/group", group, "delay"]));
        let _ = self.call_raw(
            Self::slow_agent(),
            "GET",
            &path,
            None,
            Some(Duration::from_secs(6)),
            transport::DEFAULT_MAX_RESPONSE_BYTES,
        );
    }

    fn probe_config_outbound_once(&self, target: &str) -> OutboundProbeOutcome {
        let Ok((outbound, kind, auto_group)) = self.outbound_snapshot(None) else {
            return OutboundProbeOutcome {
                reachable: None,
                target_group: None,
                auto_group: None,
                node: None,
                last_error: None,
            };
        };
        let target_group = outbound.chain.first().cloned();
        if !matches!(outbound.mode.as_str(), "rule" | "global")
            || kind.as_deref().is_none_or(|k| {
                matches!(
                    k,
                    "Direct" | "Reject" | "RejectDrop" | "Compatible" | "Pass" | "Dns" | "DNS"
                )
            })
        {
            return OutboundProbeOutcome {
                reachable: None,
                target_group,
                auto_group,
                node: Some(outbound.node),
                last_error: None,
            };
        }
        // A request to the mixed port can hit a DIRECT rule for the probe host.
        // Ask mihomo to issue an HTTPS request through the selected node itself.
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("url", target)
            .append_pair("timeout", "3000")
            .finish();
        let path = format!(
            "{}?{query}",
            build_path(&["/proxies", &outbound.node, "delay"])
        );
        let (reachable, last_error) = match self.call_raw(
            Self::agent(),
            "GET",
            &path,
            None,
            None,
            transport::DEFAULT_MAX_RESPONSE_BYTES,
        ) {
            Ok(response) => {
                let body: Option<serde_json::Value> = serde_json::from_slice(&response.body).ok();
                let ok = body
                    .and_then(|v| v["delay"].as_u64())
                    .filter(|delay| *delay > 0)
                    .map(|_| true);
                (ok, None)
            }
            Err(HttpCallError::Status(status @ (503 | 504))) => {
                (Some(false), Some(format!("HTTP {status}")))
            }
            Err(HttpCallError::Status(status)) => (None, Some(format!("HTTP {status}"))),
            Err(HttpCallError::Timeout(_)) => (None, Some("Timeout".into())),
            Err(HttpCallError::Transport(_)) => (None, Some("Transport".into())),
            Err(HttpCallError::TooLarge) => (None, Some("ResponseTooLarge".into())),
        };
        OutboundProbeOutcome {
            reachable,
            target_group,
            auto_group,
            node: Some(outbound.node),
            last_error,
        }
    }
}
