//! 单节点延迟测速与超时独立目标复核。

use super::*;

impl Controller {
    /// 单节点测速：仅测试消费（#564 命令删后）；生产走
    /// `measure_node_delay_with_review`（结构化结果）。
    #[cfg(test)]
    pub fn test_node_delay(&self, node: &str) -> Result<u64, String> {
        self.measure_node_delay(node)
            .map_err(|error| error.to_string())
    }

    /// A gateway timeout from the controller is a completed node test.
    /// A transport failure talking to the controller is a different failure.
    #[cfg(test)]
    pub(crate) fn measure_node_delay(&self, node: &str) -> Result<u64, NodeDelayError> {
        self.measure_via(node, BENCHMARK_URL)
    }

    #[cfg(test)]
    fn measure_via(&self, node: &str, url: &str) -> Result<u64, NodeDelayError> {
        self.measure_via_with_timeout(node, url, Duration::from_secs(30))
    }

    fn measure_via_with_timeout(
        &self,
        node: &str,
        url: &str,
        timeout: Duration,
    ) -> Result<u64, NodeDelayError> {
        let path = format!(
            "{}?url={url}&timeout=5000",
            build_path(&["/proxies", node, "delay"])
        );
        // 复用共享 Agent 配置（禁用空闲连接池）；请求级 timeout 覆盖 agent 默认值。
        let resp = self
            .call_raw(
                Self::no_redirect_agent(),
                "GET",
                &path,
                None,
                Some(timeout),
                transport::DEFAULT_MAX_RESPONSE_BYTES,
            )
            .map_err(|error| NodeDelayError::from_call(node, error))?;
        if resp.status != 200 {
            return Err(NodeDelayError::Controller(format!(
                "node delay {node}: HTTP {}",
                resp.status
            )));
        }
        let text = String::from_utf8(resp.body)
            .map_err(|error| NodeDelayError::Controller(error.to_string()))?;
        let v: serde_json::Value = serde_json::from_str(&text)
            .map_err(|error| NodeDelayError::Controller(error.to_string()))?;
        let delay = v.get("delay").and_then(|d| d.as_u64()).ok_or_else(|| {
            NodeDelayError::Controller(format!("node delay {node}: no delay field"))
        })?;
        if delay == 0 {
            Err(NodeDelayError::Failed(format!(
                "node delay {node}: zero delay"
            )))
        } else {
            Ok(delay)
        }
    }

    /// 主目标固定；仅节点超时复核 HTTPS。每次新请求前及发布结果前均检查取消。
    pub(crate) fn measure_node_delay_with_review(
        &self,
        node: &str,
        current: &impl Fn() -> bool,
        deadline: std::time::Instant,
        url_scoped_history: bool,
    ) -> Result<DelaySample, NodeDelayError> {
        let check = || {
            if !current() {
                Err(NodeDelayError::Cancelled(
                    crate::tr_msg(
                        "测速已取消或配置已变化",
                        "Delay test canceled or configuration changed",
                    )
                    .into(),
                ))
            } else if std::time::Instant::now() >= deadline {
                Err(NodeDelayError::Skipped(
                    crate::tr_msg("批次总预算已耗尽", "Batch time budget exhausted").into(),
                ))
            } else {
                Ok(())
            }
        };
        let probe = |url| {
            check()?;
            let timeout = deadline
                .saturating_duration_since(std::time::Instant::now())
                .min(NODE_DELAY_REQUEST_BUDGET);
            if timeout.is_zero() {
                return Err(NodeDelayError::Skipped(
                    crate::tr_msg("批次总预算已耗尽", "Batch time budget exhausted").into(),
                ));
            }
            let result = self.measure_via_with_timeout(node, url, timeout);
            check()?;
            result
        };
        let primary = if url_scoped_history {
            BENCHMARK_URL
        } else {
            BENCHMARK_URL_HTTPS
        };
        let (delay_ms, reviewed, target, sample_count) = match probe(primary) {
            Ok(ms) => (ms, false, primary, 1),
            Err(NodeDelayError::Timeout(_)) if url_scoped_history => {
                (probe(BENCHMARK_URL_REVIEW)?, true, BENCHMARK_URL_REVIEW, 2)
            }
            Err(other) => return Err(other),
        };
        Ok(DelaySample {
            delay_ms,
            reviewed,
            target: target.into(),
            sample_count,
            tested_at_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
        })
    }
}
