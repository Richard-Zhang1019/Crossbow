//! Outbound HTTP(S) URL validation, SSRF IP/domain blocking, DNS-resolution
//! rebinding checks, and manual redirect verification (including HTTPS downgrade checks).

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use url::Host;

pub(crate) const MAX_REDIRECTS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostPolicy {
    PublicOnly,
    #[cfg(test)]
    AllowLoopbackForTests,
}

#[derive(Debug)]
pub(crate) enum FetchError {
    Policy(String),
    HttpStatus(u16),
    Transport(ureq::ErrorKind),
}

fn allow_loopback(policy: HostPolicy) -> bool {
    match policy {
        HostPolicy::PublicOnly => false,
        #[cfg(test)]
        HostPolicy::AllowLoopbackForTests => true,
    }
}

fn blocked_host_error() -> String {
    crate::i18n::tr(
        "目标地址属于受限本地或内网地址",
        "Target host is a restricted local, private, or metadata address",
    )
    .into()
}

pub(crate) fn is_blocked_ip(ip: IpAddr, policy: HostPolicy) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_v4(v4, policy),
        IpAddr::V6(v6) => is_blocked_v6(v6, policy),
    }
}

fn is_blocked_v4(v4: Ipv4Addr, policy: HostPolicy) -> bool {
    if v4.is_loopback() {
        return !allow_loopback(policy);
    }
    if v4.is_private()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_documentation()
        || v4.is_multicast()
        || v4.is_unspecified()
    {
        return true;
    }
    let o = v4.octets();
    // 0.0.0.0/8 ("this host"), 100.64.0.0/10 (CGNAT / cloud internal),
    // 192.0.0.0/24 (IETF assignments), 198.18.0.0/15 (benchmark / Fake-IP),
    // 240.0.0.0/4 (reserved / future use).
    o[0] == 0
        || (o[0] == 100 && (o[1] & 0b1100_0000) == 64)
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
        || o[0] >= 240
}

fn is_blocked_v6(v6: Ipv6Addr, policy: HostPolicy) -> bool {
    if v6.is_unspecified() || v6.is_multicast() {
        return true;
    }
    if v6.is_loopback() {
        return !allow_loopback(policy);
    }
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return is_blocked_v4(mapped, policy);
    }
    let segs = v6.segments();
    // fc00::/7 (ULA / IPv6 IMDS fd00:ec2::254), fe80::/10 (link-local),
    // fec0::/10 (deprecated site-local), and deprecated IPv4-compatible IPv6.
    (segs[0] & 0xfe00) == 0xfc00
        || (segs[0] & 0xffc0) == 0xfe80
        || (segs[0] & 0xffc0) == 0xfec0
        || segs[..6] == [0, 0, 0, 0, 0, 0]
}

fn is_blocked_domain(host: &str, policy: HostPolicy) -> bool {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }
    if let Ok(ip) = lower.parse::<IpAddr>() {
        return is_blocked_ip(ip, policy);
    }
    if lower == "localhost" || lower.ends_with(".localhost") {
        return !allow_loopback(policy);
    }
    lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower == "metadata.google.internal"
        || lower == "metadata.goog"
}

pub(crate) fn validate_url(raw: &str, policy: HostPolicy) -> Result<url::Url, String> {
    let mut url = url::Url::parse(raw.trim())
        .map_err(|_| crate::i18n::tr("URL 格式无效", "Invalid HTTP(S) URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(crate::i18n::tr(
            "仅支持不含用户凭据的 HTTP(S) URL",
            "Requires an HTTP(S) URL without embedded credentials",
        )
        .into());
    }
    let blocked = match url.host() {
        Some(Host::Ipv4(v4)) => is_blocked_ip(IpAddr::V4(v4), policy),
        Some(Host::Ipv6(v6)) => is_blocked_ip(IpAddr::V6(v6), policy),
        Some(Host::Domain(domain)) => is_blocked_domain(domain, policy),
        None => true,
    };
    if blocked {
        return Err(blocked_host_error());
    }
    url.set_fragment(None);
    Ok(url)
}

pub(crate) fn validate_redirect(
    current: &url::Url,
    location: &str,
    policy: HostPolicy,
) -> Result<url::Url, String> {
    let next = current
        .join(location.trim())
        .map_err(|_| crate::i18n::tr("重定向目标 URL 无效", "Invalid redirect target URL"))?;
    if current.scheme() == "https" && next.scheme() != "https" {
        return Err(crate::i18n::tr(
            "拒绝从 HTTPS 重定向降级到不安全协议",
            "Refused redirect downgrade from HTTPS to an insecure scheme",
        )
        .into());
    }
    validate_url(next.as_str(), policy)
}

pub(crate) fn check_resolved_addrs(
    addrs: &[SocketAddr],
    policy: HostPolicy,
) -> io::Result<Vec<SocketAddr>> {
    if addrs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            "no resolved addresses",
        ));
    }
    if addrs.iter().any(|addr| is_blocked_ip(addr.ip(), policy)) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "blocked target address",
        ));
    }
    Ok(addrs.to_vec())
}

/// A proxy from the environment resolves the target remotely; a local DNS check
/// would be meaningless (and would break `HTTP_PROXY=http://127.0.0.1:port`).
fn env_proxy_configured() -> bool {
    [
        "ALL_PROXY",
        "all_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
    ]
    .iter()
    .any(|key| {
        std::env::var(key)
            .ok()
            .and_then(|value| ureq::Proxy::new(value).ok())
            .is_some()
    })
}

pub(crate) fn get_checked(
    raw_url: &str,
    timeout: Duration,
    user_agent: Option<&str>,
    policy: HostPolicy,
) -> Result<ureq::Response, FetchError> {
    let mut current = validate_url(raw_url, policy).map_err(FetchError::Policy)?;
    let blocked_dns = Arc::new(AtomicBool::new(false));
    let mut builder = ureq::AgentBuilder::new().timeout(timeout).redirects(0);
    if let Some(ua) = user_agent {
        builder = builder.user_agent(ua);
    }
    #[cfg(test)]
    let attach_resolver = match policy {
        HostPolicy::AllowLoopbackForTests => {
            builder = builder.try_proxy_from_env(false);
            true
        }
        HostPolicy::PublicOnly => !env_proxy_configured(),
    };
    #[cfg(not(test))]
    let attach_resolver = !env_proxy_configured();

    if attach_resolver {
        let blocked_flag = Arc::clone(&blocked_dns);
        builder = builder.resolver(move |netloc: &str| {
            let addrs: Vec<SocketAddr> = netloc.to_socket_addrs()?.collect();
            check_resolved_addrs(&addrs, policy).inspect_err(|err| {
                if err.kind() == io::ErrorKind::PermissionDenied {
                    blocked_flag.store(true, Ordering::Relaxed);
                }
            })
        });
    }
    let agent = builder.build();

    let mut hops = 0;
    loop {
        blocked_dns.store(false, Ordering::Relaxed);
        let resp = agent.get(current.as_str()).call().map_err(|e| match e {
            ureq::Error::Status(code, _) => FetchError::HttpStatus(code),
            ureq::Error::Transport(err) => {
                if blocked_dns.load(Ordering::Relaxed) {
                    FetchError::Policy(blocked_host_error())
                } else {
                    FetchError::Transport(err.kind())
                }
            }
        })?;
        let status = resp.status();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hops >= MAX_REDIRECTS {
                return Err(FetchError::Policy(
                    crate::i18n::tr("重定向次数过多", "Too many redirects").into(),
                ));
            }
            let Some(location) = resp.header("location") else {
                return Err(FetchError::HttpStatus(status));
            };
            current = validate_redirect(&current, location, policy).map_err(FetchError::Policy)?;
            hops += 1;
            continue;
        }
        if status >= 400 {
            return Err(FetchError::HttpStatus(status));
        }
        return Ok(resp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn validate_url_blocks_loopback_private_metadata_and_credentials_in_public_mode() {
        for bad in [
            "file:///etc/passwd",
            "ftp://example.com/a.yaml",
            "https://user:pass@example.com/sub",
            "https://user@example.com/sub",
            "http://127.0.0.1:8080/sub",
            "http://localhost:9090/configs",
            "http://sub.localhost./sub",
            "http://[::1]:8080/sub",
            "http://[::ffff:127.0.0.1]/sub",
            "http://[::ffff:169.254.169.254]/latest",
            "http://169.254.169.254/latest/meta-data/",
            "http://[fd00:ec2::254]/latest",
            "http://[fe80::1]/",
            "http://10.0.0.1/internal",
            "http://172.16.0.1/internal",
            "http://192.168.1.1/internal",
            "http://100.100.100.200/latest",
            "http://198.18.0.1/",
            "http://0.0.0.0:7890/",
            "http://metadata.google.internal/computeMetadata/v1/",
            "http://printer.local/config",
        ] {
            assert!(
                validate_url(bad, HostPolicy::PublicOnly).is_err(),
                "expected PublicOnly to reject {bad}"
            );
        }
        let ok = validate_url(
            " https://example.com:443/list#frag ",
            HostPolicy::PublicOnly,
        )
        .unwrap();
        assert_eq!(ok.as_str(), "https://example.com/list");
    }

    #[test]
    fn validate_redirect_blocks_https_downgrade_and_internal_targets() {
        let https_url = url::Url::parse("https://example.com/sub").unwrap();
        assert!(
            validate_redirect(&https_url, "http://example.com/sub", HostPolicy::PublicOnly)
                .is_err()
        );
        assert!(validate_redirect(
            &https_url,
            "http://127.0.0.1:9090/configs",
            HostPolicy::PublicOnly
        )
        .is_err());
        assert!(validate_redirect(
            &https_url,
            "https://169.254.169.254/latest",
            HostPolicy::PublicOnly
        )
        .is_err());
        assert!(
            validate_redirect(&https_url, "file:///etc/passwd", HostPolicy::PublicOnly).is_err()
        );
        assert!(validate_redirect(
            &https_url,
            "https://u:p@example.com/sub",
            HostPolicy::PublicOnly
        )
        .is_err());
        assert!(validate_redirect(&https_url, "/next", HostPolicy::PublicOnly).is_ok());

        let http_url = url::Url::parse("http://example.com/sub").unwrap();
        assert!(
            validate_redirect(&http_url, "https://example.com/sub", HostPolicy::PublicOnly).is_ok()
        );
    }

    #[test]
    fn check_resolved_addrs_rejects_mixed_or_empty_blocked_ips() {
        let public: SocketAddr = "93.184.216.34:443".parse().unwrap();
        let meta: SocketAddr = "169.254.169.254:80".parse().unwrap();
        let loopback: SocketAddr = "127.0.0.1:80".parse().unwrap();
        assert!(check_resolved_addrs(&[], HostPolicy::PublicOnly).is_err());
        assert!(check_resolved_addrs(&[public], HostPolicy::PublicOnly).is_ok());
        assert!(check_resolved_addrs(&[public, meta], HostPolicy::PublicOnly).is_err());
        assert!(check_resolved_addrs(&[loopback], HostPolicy::PublicOnly).is_err());
        assert!(check_resolved_addrs(&[loopback], HostPolicy::AllowLoopbackForTests).is_ok());
    }

    #[test]
    fn get_checked_blocks_unsafe_redirects_caps_hops_and_allows_safe_redirect() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for i in 0..11 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let resp = if req.starts_with("GET /to-meta ") {
                    "HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest\r\nConnection: close\r\n\r\n".to_string()
                } else if req.starts_with("GET /to-lan ") {
                    "HTTP/1.1 302 Found\r\nLocation: http://10.0.0.1/admin\r\nConnection: close\r\n\r\n".to_string()
                } else if req.starts_with("GET /to-file ") {
                    "HTTP/1.1 302 Found\r\nLocation: file:///etc/passwd\r\nConnection: close\r\n\r\n".to_string()
                } else if req.starts_with("GET /hop-") {
                    let hop: usize = req
                        .split_whitespace()
                        .nth(1)
                        .and_then(|p| p.strip_prefix("/hop-"))
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(i);
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: /hop-{}\r\nConnection: close\r\n\r\n",
                        hop + 1
                    )
                } else if req.starts_with("GET /ok-start ") {
                    "HTTP/1.1 302 Found\r\nLocation: /ok-final\r\nConnection: close\r\n\r\n"
                        .to_string()
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                        .to_string()
                };
                stream.write_all(resp.as_bytes()).unwrap();
            }
        });

        for path in ["/to-meta", "/to-lan", "/to-file", "/hop-0"] {
            let err = get_checked(
                &format!("http://{addr}{path}"),
                Duration::from_secs(2),
                None,
                HostPolicy::AllowLoopbackForTests,
            )
            .unwrap_err();
            assert!(matches!(err, FetchError::Policy(_)), "{path}: {err:?}");
        }

        let resp = get_checked(
            &format!("http://{addr}/ok-start"),
            Duration::from_secs(2),
            None,
            HostPolicy::AllowLoopbackForTests,
        )
        .unwrap();
        let mut body = String::new();
        resp.into_reader().read_to_string(&mut body).unwrap();
        assert_eq!(body, "ok");
        server.join().unwrap();
    }
}
