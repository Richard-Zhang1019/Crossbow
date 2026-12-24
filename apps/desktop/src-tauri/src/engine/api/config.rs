//! 控制器配置、模式、TUN、版本、DNS 查询与连接关闭接口。

use super::*;

impl Controller {
    #[cfg(any(target_os = "macos", target_os = "windows", test))]
    pub fn tun_enabled(&self) -> Result<Option<bool>, String> {
        Ok(self.get_json("/configs")?["tun"]["enable"].as_bool())
    }

    /// The live device may differ from the configured auto-assigned name.
    /// Never infer ownership from the saved TUN switch or a shared IP range.
    #[cfg(any(target_os = "macos", target_os = "windows", test))]
    pub fn active_tun_device(&self) -> Result<Option<String>, String> {
        let config = self.get_json("/configs")?;
        let tun = &config["tun"];
        if tun["enable"].as_bool() != Some(true) {
            return Ok(None);
        }
        Ok(tun["device"]
            .as_str()
            .filter(|name| {
                if cfg!(target_os = "windows") {
                    *name == "Crossbow"
                } else {
                    name.strip_prefix("utun").is_some_and(|suffix| {
                        !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
                    })
                }
            })
            .map(str::to_owned))
    }

    /// 查询内核实时运行模式（GET /configs），统一转 ASCII 小写。
    /// 未知取值（旧内核/异常响应）不作为有效模式返回，调用方回退 rule。
    pub fn live_mode(&self) -> Result<Option<String>, String> {
        let configs = self.get_json("/configs")?;
        Ok(configs
            .get("mode")
            .and_then(|mode| mode.as_str())
            .map(str::to_ascii_lowercase)
            .filter(|mode| MODES.contains(&mode.as_str())))
    }

    /// 切换运行模式（direct / rule / global）。运行时生效，不落盘。
    /// 热切换 TUN（PATCH /configs）：内核不重启，mihomo 运行时重建
    /// tun 栈。关 TUN 由此绕开「杀 root 内核 → 端口交接 → 重启探测」
    /// 整条链路（实测该链路 30s+ 且 root 内核杀不死时 bind 必失败）。
    /// 仅 mihomo 支持 tun 热更新；sing-box 的 clash_api 不支持。
    #[cfg(target_os = "macos")]
    pub fn patch_tun_enable(&self, enable: bool) -> Result<(), String> {
        let body = serde_json::to_vec(&serde_json::json!({
            "tun": { "enable": enable }
        }))
        .map_err(|e| e.to_string())?;
        let resp = self
            .call_raw(
                Self::write_agent(),
                "PATCH",
                "/configs",
                Some(&body),
                None,
                transport::DEFAULT_MAX_RESPONSE_BYTES,
            )
            .map_err(|e| format!("patch tun: {e}"))?;
        if resp.status < 300 {
            Ok(())
        } else {
            Err(format!("patch tun: HTTP {}", resp.status))
        }
    }

    /// 重载已经写好的配置文件，不杀进程。
    ///
    /// mihomo：`PUT /configs?force=true`。路径必须是本次 `-f` 用的 config.yaml，
    /// 它在工作目录内，不需要额外的 SAFE_PATHS。sing-box 的 clash_api 不走这里。
    pub fn reload_config(&self, path: &std::path::Path) -> Result<(), String> {
        let body = serde_json::to_vec(&serde_json::json!({
            "path": path.to_string_lossy(),
            "payload": ""
        }))
        .map_err(|e| e.to_string())?;
        let resp = self
            .call_raw(
                Self::reload_agent(),
                "PUT",
                "/configs?force=true",
                Some(&body),
                Some(Duration::from_secs(60)),
                transport::DEFAULT_MAX_RESPONSE_BYTES,
            )
            .map_err(|e| format!("reload config: {e}"))?;
        if resp.status < 300 {
            Ok(())
        } else {
            Err(format!("reload config: HTTP {}", resp.status))
        }
    }

    fn reload_agent() -> &'static ureq::Agent {
        static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        AGENT.get_or_init(|| {
            ureq::Agent::config_builder()
                .proxy(None)
                .max_idle_connections(0)
                .timeout_global(Some(Duration::from_secs(60)))
                .build()
                .into()
        })
    }

    pub fn patch_mode(&self, mode: &str) -> Result<(), String> {
        if !MODES.contains(&mode) {
            return Err(format!("unknown mode: {mode}"));
        }
        let body =
            serde_json::to_vec(&serde_json::json!({ "mode": mode })).map_err(|e| e.to_string())?;
        let resp = self
            .call_raw(
                Self::write_agent(),
                "PATCH",
                "/configs",
                Some(&body),
                None,
                transport::DEFAULT_MAX_RESPONSE_BYTES,
            )
            .map_err(|e| format!("patch mode: {e}"))?;
        if resp.status < 300 {
            Ok(())
        } else {
            Err(format!("patch mode: HTTP {}", resp.status))
        }
    }

    /// 控制器版本信息（就绪/诊断用）。
    pub fn version(&self) -> Result<String, String> {
        let v = self.get_json("/version")?;
        Ok(v.get("version")
            .and_then(|x| x.as_str())
            .unwrap_or("unknown")
            .to_string())
    }

    /// #603：经内核自己的解析器查询 DNS（Clash 兼容 `GET /dns/query`）。
    ///
    /// 返回 DNS 报文 JSON（Status/Answer），不含上游与缓存字段——调用方不得
    /// 从 TTL 反推缓存命中。
    pub fn dns_query(&self, name: &str, record_type: &str) -> Result<serde_json::Value, String> {
        const LIMIT: usize = 256 * 1024;
        let resp = self
            .call_raw(
                Self::agent(),
                "GET",
                &dns_query_path(name, record_type),
                None,
                Some(Duration::from_secs(5)),
                LIMIT,
            )
            .map_err(|error| match error {
                HttpCallError::Timeout(_) => {
                    "DNS query timeout: controller round trip exceeded its budget".to_string()
                }
                HttpCallError::TooLarge => "DNS query response too large".to_string(),
                _ => "DNS query failed: controller request failed".to_string(),
            })?;
        serde_json::from_slice(&resp.body)
            .map_err(|_| "DNS query response is not valid JSON".into())
    }

    /// 断开单条连接。
    pub fn close_connection(&self, id: &str) -> Result<(), String> {
        let path = connection_delete_path(id)?;
        let resp = self
            .call_raw(
                Self::agent(),
                "DELETE",
                &path,
                None,
                None,
                transport::DEFAULT_MAX_RESPONSE_BYTES,
            )
            .map_err(|e| format!("close connection: {e}"))?;
        if resp.status < 300 {
            Ok(())
        } else {
            Err(format!("close connection: HTTP {}", resp.status))
        }
    }
}

/// `/dns/query` 的查询串：域名已由调用方校验，仍做一次百分号编码防御。
pub(crate) fn dns_query_path(name: &str, record_type: &str) -> String {
    let encoded: String = url::form_urlencoded::byte_serialize(name.as_bytes()).collect();
    format!("/dns/query?name={encoded}&type={record_type}")
}

/// 校验并编码 `/connections/{id}` 单段路径，防止空 ID、路径穿越及查询/片段注入。
fn connection_delete_path(id: &str) -> Result<String, String> {
    if id.is_empty()
        || id.len() > 256
        || id == "."
        || id.contains("..")
        || id
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7f || matches!(b, b'/' | b'\\' | b'?' | b'#' | b'%'))
    {
        return Err("invalid connection id".into());
    }
    Ok(build_path(&["/connections", id]))
}
