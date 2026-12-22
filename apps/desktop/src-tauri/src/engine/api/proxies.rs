//! 代理组列表、节点选择与自动选优恢复接口。

use super::*;

impl Controller {
    /// 代理组快照：过滤出含节点的组（Selector/URLTest/Fallback/LoadBalance），
    /// 组内成员映射为 NodeView（延迟取 history 最新一条）。
    pub fn groups(&self) -> Result<Vec<GroupView>, String> {
        let v = self.get_json("/proxies")?;
        let all = v
            .get("proxies")
            .and_then(|p| p.as_object())
            .ok_or("malformed /proxies")?;
        let mut groups = Vec::new();
        for (name, node) in all {
            let Some(members) = node.get("all").and_then(|a| a.as_array()) else {
                continue; // 普通节点
            };
            let kind = node
                .get("type")
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .to_string();
            if matches!(kind.as_str(), "Compatible" | "Direct" | "Reject" | "Pass") {
                continue;
            }
            let now = node.get("now").and_then(|n| n.as_str()).map(String::from);
            let fixed = node
                .get("fixed")
                .and_then(|n| n.as_str())
                .filter(|n| !n.is_empty())
                .map(String::from);
            let nodes = members
                .iter()
                .filter_map(|m| m.as_str())
                .map(|m| {
                    let child = all.get(m);
                    let delay = child.and_then(comparable_delay);
                    // 组嵌组时延迟取组内当前节点不可得，显示为未测即可
                    NodeView {
                        name: m.to_string(),
                        kind: child
                            .and_then(|c| c.get("type"))
                            .and_then(|t| t.as_str())
                            .unwrap_or("")
                            .to_string(),
                        alive: child
                            .and_then(|c| c.get("alive"))
                            .and_then(|a| a.as_bool())
                            .unwrap_or(true),
                        delay_ms: delay,
                    }
                })
                .collect();
            groups.push(GroupView {
                name: name.clone(),
                kind,
                now,
                fixed,
                nodes,
            });
        }
        // 稳定排序：GLOBAL 放最后，其余按名称
        groups.sort_by(|a, b| {
            let ga = (a.name == "GLOBAL") as u8;
            let gb = (b.name == "GLOBAL") as u8;
            ga.cmp(&gb).then(a.name.cmp(&b.name))
        });
        Ok(groups)
    }

    /// 所有页面/托盘选择共用此入口。切回 URLTest 子组时先解除旧固定，
    /// 在 URLTest 本身选择成员则保留内核的手动固定语义。
    pub fn select_proxy(&self, group: &str, name: &str) -> Result<(), String> {
        let source = self.get_json(&build_path(&["/proxies", group]))?;
        if !source["all"]
            .as_array()
            .is_some_and(|members| members.iter().any(|n| n.as_str() == Some(name)))
        {
            return Err("node is not a member of this group".into());
        }
        if source["type"].as_str() == Some("Selector") {
            let target = self.get_json(&build_path(&["/proxies", name]))?;
            if target["type"].as_str() == Some("URLTest")
                && target["fixed"].as_str().is_some_and(|n| !n.is_empty())
            {
                self.reset_proxy_selection(name)?;
            }
        }
        let path = build_path(&["/proxies", group]);
        let body =
            serde_json::to_vec(&serde_json::json!({ "name": name })).map_err(|e| e.to_string())?;
        let resp = self
            .call_raw(
                Self::write_agent(),
                "PUT",
                &path,
                Some(&body),
                None,
                transport::DEFAULT_MAX_RESPONSE_BYTES,
            )
            .map_err(|e| format!("select {group}: {e}"))?;
        if resp.status < 300 {
            Ok(())
        } else {
            Err(format!("select {group}: HTTP {}", resp.status))
        }
    }

    /// mihomo DELETE 清除固定（同时清理内核缓存）；不能用 PUT "" 代替。
    /// 非自动组、未提供 fixed 的兼容内核不发送 DELETE。
    pub fn reset_proxy_selection(&self, group: &str) -> Result<(), String> {
        let path = build_path(&["/proxies", group]);
        let current = self.get_json(&path)?;
        if current["type"].as_str() != Some("URLTest") || !current["fixed"].is_string() {
            return Err("this group does not support restoring automatic selection".into());
        }
        if current["fixed"].as_str() == Some("") {
            return Ok(());
        }
        self.call_raw(
            Self::agent(),
            "DELETE",
            &path,
            None,
            None,
            transport::DEFAULT_MAX_RESPONSE_BYTES,
        )
        .map_err(|e| format!("restore automatic selection: {e}"))?;
        Ok(())
    }
}
