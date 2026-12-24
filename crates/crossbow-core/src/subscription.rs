//! 订阅获取与基础解析（MVP：URL 拉取 + 内容落库 + 流量头解析）。

use std::time::{SystemTime, UNIX_EPOCH};

use crate::model::TrafficInfo;
use crate::{Error, Result};

/// 一次订阅拉取的结果。
pub struct SubscriptionFetch {
    /// 完整配置保留原文；分享链接订阅已在本地归一化为 mihomo YAML。
    pub content: String,
    /// `subscription-userinfo` 响应头解析出的流量信息；无则 None。
    pub traffic: Option<TrafficInfo>,
}

pub const MAX_SUBSCRIPTION_BYTES: usize = 8 * 1024 * 1024;

/// 拉取订阅原文与流量头。带超时与 UA（部分机场对非浏览器 UA 返回压缩/报错内容）。
pub fn fetch_subscription(url: &str, timeout_secs: u64) -> Result<SubscriptionFetch> {
    fetch_subscription_with_policy(url, timeout_secs, crate::safe_http::HostPolicy::PublicOnly)
}

/// 在 Crossbow 自身 TUN Fake-IP 接管生效时按显式策略拉取订阅。
pub fn fetch_subscription_with_tun_fake_ip(
    url: &str,
    timeout_secs: u64,
    allow_tun_fake_ip: bool,
) -> Result<SubscriptionFetch> {
    let policy = if allow_tun_fake_ip {
        crate::safe_http::HostPolicy::PublicOrTunFakeIp
    } else {
        crate::safe_http::HostPolicy::PublicOnly
    };
    fetch_subscription_with_policy(url, timeout_secs, policy)
}

pub(crate) fn fetch_subscription_with_policy(
    url: &str,
    timeout_secs: u64,
    policy: crate::safe_http::HostPolicy,
) -> Result<SubscriptionFetch> {
    use std::io::Read;

    let resp = crate::safe_http::get_checked(
        url,
        std::time::Duration::from_secs(timeout_secs),
        Some("Crossbow/0.1 (clash-verge-compatible)"),
        policy,
    )
    .map_err(|e| match e {
        // Subscription URLs often contain credentials. Keep both URL and the
        // transport's free-form error text out of notifications and history.
        crate::safe_http::FetchError::Policy(msg) => Error::Network(msg),
        crate::safe_http::FetchError::HttpStatus(code) => Error::Network(crate::trf!(
            "订阅获取失败：HTTP {code}",
            "Subscription fetch failed: HTTP {code}"
        )),
        crate::safe_http::FetchError::Transport(kind) => Error::Network(crate::trf!(
            "订阅获取失败：{kind:?}",
            "Subscription fetch failed: {kind:?}"
        )),
    })?;
    let traffic =
        crate::safe_http::response_header(&resp, "subscription-userinfo").and_then(parse_userinfo);
    let mut bytes = Vec::new();
    resp.into_body()
        .into_reader()
        .take((MAX_SUBSCRIPTION_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| {
            Error::Network(crate::i18n::tr("订阅读取失败", "Failed to read subscription").into())
        })?;
    if bytes.len() > MAX_SUBSCRIPTION_BYTES {
        return Err(Error::Network(
            crate::i18n::tr(
                "订阅内容超过 8 MiB 上限",
                "Subscription payload exceeds 8 MiB limit",
            )
            .into(),
        ));
    }
    let raw = String::from_utf8(bytes).map_err(|_| {
        Error::Network(
            crate::i18n::tr(
                "订阅响应不是有效的 UTF-8 文本",
                "Subscription response is not valid UTF-8",
            )
            .into(),
        )
    })?;
    let content = normalize_profile_content(&raw)?;
    Ok(SubscriptionFetch { content, traffic })
}

/// 解析 `subscription-userinfo` 头，如
/// `upload=123; download=4567; total=10737418240; expire=1758988800`。
pub fn parse_userinfo(header: &str) -> Option<TrafficInfo> {
    let mut info = TrafficInfo::default();
    let mut seen = false;
    for part in header.split(';') {
        let Some((k, v)) = part.trim().split_once('=') else {
            continue;
        };
        let Ok(v) = v.trim().parse::<u64>() else {
            continue;
        };
        match k.trim().to_ascii_lowercase().as_str() {
            "upload" => {
                info.upload = v;
                seen = true;
            }
            "download" => {
                info.download = v;
                seen = true;
            }
            "total" => {
                info.total = v;
                seen = true;
            }
            "expire" => {
                info.expire = v;
                seen = true;
            }
            _ => {}
        }
    }
    seen.then_some(info)
}

/// 当前 Unix 秒。
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Normalize URI/Base64 lists locally; no external conversion service is used.
pub fn normalize_profile_content(content: &str) -> Result<String> {
    let normalized = crate::share_links::normalize(content)?;
    validate_profile_content(&normalized)?;
    Ok(normalized)
}

/// 导入/更新前的基础校验：必须是能解析的 YAML 且包含 `proxies` 段。
pub fn validate_profile_content(content: &str) -> Result<()> {
    parse_proxy_names(content)?;
    Ok(())
}

/// 从 Clash/mihomo YAML 中提取节点名列表（仅用于 UI 展示与校验，
/// 内核启动仍直接消费原文，避免重复实现内核语义）。
pub fn parse_proxy_names(clash_yaml: &str) -> Result<Vec<String>> {
    let doc: serde_yaml::Value = crate::yaml_util::parse_yaml(clash_yaml).map_err(|_| {
        Error::Network(
            crate::i18n::tr(
                "Clash YAML/JSON 配置语法无效；支持 Clash YAML、sing-box JSON、Base64 与分享链接列表",
                "Invalid Clash YAML/JSON syntax; supports Clash YAML, sing-box JSON, Base64, and share-link lists",
            )
            .into(),
        )
    })?;
    if let Some(outbounds) = doc.get("outbounds").and_then(|v| v.as_sequence()) {
        return Ok(outbounds
            .iter()
            .filter_map(|p| p.get("tag").and_then(|v| v.as_str()).map(String::from))
            .collect());
    }
    let proxies = doc
        .get("proxies")
        .and_then(|v| v.as_sequence())
        .ok_or_else(|| {
            Error::Network(
                crate::i18n::tr(
                    "Clash YAML/未知配置：缺少 proxies 列表；支持 Clash YAML、sing-box JSON、Base64 与分享链接列表",
                    "Unknown config or Clash YAML missing `proxies` list; supports Clash YAML, sing-box JSON, Base64, and share-link lists",
                )
                .into(),
            )
        })?;
    Ok(proxies
        .iter()
        .filter_map(|p| p.get("name").and_then(|n| n.as_str()).map(String::from))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
port: 7890
proxies:
  - name: "HK-01"
    type: ss
    server: a.example.com
    port: 8388
    cipher: aes-128-gcm
    password: x
  - name: "US-01"
    type: trojan
    server: b.example.com
    port: 443
    password: y
"#;

    #[test]
    fn parses_proxy_names() {
        let names = parse_proxy_names(SAMPLE).unwrap();
        assert_eq!(names, vec!["HK-01".to_string(), "US-01".to_string()]);
    }

    #[test]
    fn rejects_config_without_proxies() {
        assert!(parse_proxy_names("port: 7890").is_err());
    }

    #[test]
    fn parses_userinfo_header() {
        let t = parse_userinfo("upload=123; download=4567; total=10737418240; expire=1758988800")
            .unwrap();
        assert_eq!(t.upload, 123);
        assert_eq!(t.download, 4567);
        assert_eq!(t.total, 10737418240);
        assert_eq!(t.expire, 1758988800);
    }

    #[test]
    fn userinfo_without_known_keys_is_none() {
        assert!(parse_userinfo("foo=1").is_none());
        // 部分键缺失仍可解析。
        let t = parse_userinfo("upload=5; total=9").unwrap();
        assert_eq!(t.upload, 5);
        assert_eq!(t.expire, 0);
    }

    #[test]
    fn validate_accepts_sample_rejects_garbage() {
        assert!(validate_profile_content(SAMPLE).is_ok());
        assert!(validate_profile_content("not: []").is_err());
    }

    #[test]
    fn fetch_subscription_blocks_private_and_credentialed_urls() {
        for bad in [
            "http://127.0.0.1:8080/sub",
            "http://localhost:8080/sub",
            "http://169.254.169.254/latest/meta-data/",
            "http://10.0.0.1/sub",
            "https://user:pass@example.com/sub",
        ] {
            assert!(
                fetch_subscription(bad, 2).is_err(),
                "expected SSRF rejection for {bad}"
            );
        }
    }

    #[test]
    fn fetch_subscription_rejects_oversized_payload() {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req = [0u8; 2048];
            let _ = stream.read(&mut req);
            let total = MAX_SUBSCRIPTION_BYTES + 64;
            let header =
                format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n");
            let _ = stream.write_all(header.as_bytes());
            let chunk = vec![b'a'; 64 * 1024];
            let mut remaining = total;
            while remaining > 0 {
                let n = remaining.min(chunk.len());
                if stream.write_all(&chunk[..n]).is_err() {
                    break;
                }
                remaining -= n;
            }
        });
        let err = fetch_subscription_with_policy(
            &format!("http://{addr}/sub"),
            5,
            crate::safe_http::HostPolicy::AllowLoopbackForTests,
        )
        .err()
        .expect("oversized subscription must fail")
        .to_string();
        server.join().unwrap();
        assert!(
            err.contains("8 MiB"),
            "expected 8 MiB limit error, got: {err}"
        );
    }
}
