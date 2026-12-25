//! Outbound HTTP(S) URL validation, SSRF IP/domain blocking, DNS-resolution
//! rebinding checks, and manual redirect verification (including HTTPS downgrade checks).

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use url::Host;

pub(crate) const MAX_REDIRECTS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostPolicy {
    PublicOnly,
    /// Allows non-gateway TUN Fake-IP DNS answers (`198.18.0.0/15` excluding
    /// `.0.0/.0.1/.19.255.255`, and `fc00::/18` excluding `fc00::/fc00::1`)
    /// for validated domain targets when Crossbow TUN is active.
    /// Literal Fake-IP URLs and redirects remain blocked.
    PublicOrTunFakeIp,
    #[cfg(test)]
    AllowLoopbackForTests,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransportFailure {
    Timeout,
    Dns,
    Tls,
    Connect,
    Io,
    Other,
}

#[derive(Debug)]
pub(crate) enum FetchError {
    Policy(String),
    HttpStatus(u16),
    Transport(TransportFailure),
}

pub(crate) type HttpResponse = ureq::http::Response<ureq::Body>;

pub(crate) fn response_header<'a>(resp: &'a HttpResponse, name: &str) -> Option<&'a str> {
    resp.headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
}

fn is_dns_io_error(error: &io::Error) -> bool {
    // Windows WSAHOST_NOT_FOUND; Unix getaddrinfo failures often arrive as Io.
    if error.raw_os_error() == Some(11001) {
        return true;
    }
    let text = error.to_string().to_lowercase();
    text.contains("no such host")
        || text.contains("name or service not known")
        || text.contains("nodename nor servname")
        || text.contains("failed to lookup")
        || text.contains("temporary failure in name resolution")
}

fn classify_transport(error: &ureq::Error) -> TransportFailure {
    match error {
        ureq::Error::Timeout(_) => TransportFailure::Timeout,
        ureq::Error::Io(io_err)
            if matches!(
                io_err.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ) =>
        {
            TransportFailure::Timeout
        }
        ureq::Error::HostNotFound => TransportFailure::Dns,
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => TransportFailure::Tls,
        ureq::Error::ConnectionFailed | ureq::Error::ConnectProxyFailed(_) => {
            TransportFailure::Connect
        }
        ureq::Error::Io(io_err) if is_dns_io_error(io_err) => TransportFailure::Dns,
        ureq::Error::Io(io_err)
            if matches!(
                io_err.kind(),
                io::ErrorKind::ConnectionRefused
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::NotConnected
            ) =>
        {
            TransportFailure::Connect
        }
        ureq::Error::Io(_) => TransportFailure::Io,
        _ => TransportFailure::Other,
    }
}

fn uri_host_is_literal_ip(uri: &ureq::http::Uri) -> bool {
    uri.host().is_some_and(|host| {
        host.trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok()
    })
}

// Note: `ureq::unversioned` is semver-exempt across `ureq` minor releases;
// re-verify the `Resolver` and `Transport` trait signatures when bumping `ureq`.
#[derive(Debug)]
struct CheckedResolver {
    policy: HostPolicy,
    blocked_dns: Arc<AtomicBool>,
}

impl ureq::unversioned::resolver::Resolver for CheckedResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let addrs = ureq::unversioned::resolver::DefaultResolver::default()
            .resolve(uri, config, timeout)?;
        let effective_policy =
            if self.policy == HostPolicy::PublicOrTunFakeIp && uri_host_is_literal_ip(uri) {
                HostPolicy::PublicOnly
            } else {
                self.policy
            };
        let resolved: Vec<SocketAddr> = addrs.iter().copied().collect();
        check_resolved_addrs(&resolved, effective_policy).map_err(|err| {
            if err.kind() == io::ErrorKind::PermissionDenied {
                self.blocked_dns.store(true, Ordering::Relaxed);
            }
            if err.kind() == io::ErrorKind::AddrNotAvailable {
                return ureq::Error::HostNotFound;
            }
            ureq::Error::Io(err)
        })?;
        Ok(addrs)
    }
}

fn allow_loopback(policy: HostPolicy) -> bool {
    match policy {
        HostPolicy::PublicOnly | HostPolicy::PublicOrTunFakeIp => false,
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
    // Well-known NAT64 prefix (64:ff9b::/96): inspect embedded IPv4 rather
    // than blocking all NAT64 traffic, so IPv6-only DNS64 networks still work
    // while stopping embedded private/loopback/IMDS IPv4 targets.
    if segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2..6] == [0, 0, 0, 0] {
        let embedded = Ipv4Addr::new(
            (segs[6] >> 8) as u8,
            segs[6] as u8,
            (segs[7] >> 8) as u8,
            segs[7] as u8,
        );
        return is_blocked_v4(embedded, policy);
    }
    // Local-use NAT64 (64:ff9b:1::/48), 6to4 (2002::/16), Teredo (2001::/32),
    // IPv6 documentation (2001:db8::/32), discard-only (0100::/64),
    // fc00::/7 (ULA / IPv6 IMDS fd00:ec2::254), fe80::/10 (link-local),
    // fec0::/10 (deprecated site-local), and deprecated IPv4-compatible IPv6.
    (segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2] == 0x0001)
        || segs[0] == 0x2002
        || (segs[0] == 0x2001 && segs[1] == 0x0000)
        || (segs[0] == 0x2001 && segs[1] == 0x0db8)
        || segs[..4] == [0x0100, 0, 0, 0]
        || (segs[0] & 0xfe00) == 0xfc00
        || (segs[0] & 0xffc0) == 0xfe80
        || (segs[0] & 0xffc0) == 0xfec0
        || segs[..6] == [0, 0, 0, 0, 0, 0]
}

fn is_tun_fake_ip_v4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    o[0] == 198
        && (o[1] == 18 || o[1] == 19)
        && !(o[1] == 18 && o[2] == 0 && o[3] <= 1)
        && !(o[1] == 19 && o[2] == 255 && o[3] == 255)
}

fn is_tun_fake_ip_v6(v6: Ipv6Addr) -> bool {
    let s = v6.segments();
    s[0] == 0xfc00 && (s[1] & 0xc000) == 0 && !(s[1..7] == [0, 0, 0, 0, 0, 0] && s[7] <= 1)
}

fn is_blocked_resolved_ip(ip: IpAddr, policy: HostPolicy) -> bool {
    if policy == HostPolicy::PublicOrTunFakeIp {
        match ip {
            IpAddr::V4(v4) if is_tun_fake_ip_v4(v4) => return false,
            IpAddr::V6(v6) if is_tun_fake_ip_v6(v6) => return false,
            _ => {}
        }
    }
    is_blocked_ip(ip, policy)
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
    if addrs
        .iter()
        .any(|addr| is_blocked_resolved_ip(addr.ip(), policy))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "blocked target address",
        ));
    }
    Ok(addrs.to_vec())
}

pub(crate) fn get_checked(
    raw_url: &str,
    timeout: Duration,
    user_agent: Option<&str>,
    policy: HostPolicy,
) -> Result<HttpResponse, FetchError> {
    let mut current = validate_url(raw_url, policy).map_err(FetchError::Policy)?;
    let blocked_dns = Arc::new(AtomicBool::new(false));
    let mut builder = ureq::Agent::config_builder()
        .proxy(None)
        .timeout_global(Some(timeout))
        .max_redirects(0)
        .http_status_as_error(false);
    if let Some(ua) = user_agent {
        builder = builder.user_agent(ua);
    }
    let agent = ureq::Agent::with_parts(
        builder.build(),
        ureq::unversioned::transport::DefaultConnector::new(),
        CheckedResolver {
            policy,
            blocked_dns: Arc::clone(&blocked_dns),
        },
    );

    let deadline = Instant::now() + timeout;
    let mut hops = 0;
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err(FetchError::Transport(TransportFailure::Timeout));
        };
        if remaining.is_zero() {
            return Err(FetchError::Transport(TransportFailure::Timeout));
        }
        blocked_dns.store(false, Ordering::Relaxed);
        let resp = agent
            .get(current.as_str())
            .config()
            .timeout_global(Some(remaining))
            .build()
            .call()
            .map_err(|error| {
                if blocked_dns.load(Ordering::Relaxed) {
                    FetchError::Policy(blocked_host_error())
                } else if let ureq::Error::StatusCode(code) = error {
                    FetchError::HttpStatus(code)
                } else {
                    FetchError::Transport(classify_transport(&error))
                }
            })?;
        let status = resp.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hops >= MAX_REDIRECTS {
                return Err(FetchError::Policy(
                    crate::i18n::tr("重定向次数过多", "Too many redirects").into(),
                ));
            }
            let Some(location) = response_header(&resp, "location") else {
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
        resp.into_body()
            .into_reader()
            .read_to_string(&mut body)
            .unwrap();
        assert_eq!(body, "ok");
        server.join().unwrap();
    }

    #[test]
    fn get_checked_rejects_private_literal_invalid_url_and_unresolved_host() {
        let private = get_checked(
            "http://127.0.0.1:9/secret",
            Duration::from_secs(1),
            None,
            HostPolicy::PublicOnly,
        )
        .unwrap_err();
        assert!(matches!(private, FetchError::Policy(_)), "{private:?}");

        let invalid = get_checked(
            "not a url",
            Duration::from_secs(1),
            None,
            HostPolicy::PublicOnly,
        )
        .unwrap_err();
        assert!(matches!(invalid, FetchError::Policy(_)), "{invalid:?}");

        let unresolved = get_checked(
            "http://crossbow-ureq-migration-missing.invalid/",
            Duration::from_secs(2),
            None,
            HostPolicy::PublicOnly,
        )
        .unwrap_err();
        assert!(
            matches!(
                unresolved,
                FetchError::Transport(
                    TransportFailure::Dns
                        | TransportFailure::Io
                        | TransportFailure::Timeout
                        | TransportFailure::Connect
                ) | FetchError::Policy(_)
            ),
            "{unresolved:?}"
        );
    }

    #[test]
    fn transport_classification_maps_dns_timeout_and_tls() {
        assert_eq!(
            classify_transport(&ureq::Error::HostNotFound),
            TransportFailure::Dns
        );
        assert_eq!(
            classify_transport(&ureq::Error::Timeout(ureq::Timeout::Global)),
            TransportFailure::Timeout
        );
        assert_eq!(
            classify_transport(&ureq::Error::ConnectionFailed),
            TransportFailure::Connect
        );
        assert_eq!(
            classify_transport(&ureq::Error::Io(io::Error::from(io::ErrorKind::TimedOut))),
            TransportFailure::Timeout
        );
        assert_eq!(
            classify_transport(&ureq::Error::Io(io::Error::from(
                io::ErrorKind::ConnectionRefused
            ))),
            TransportFailure::Connect
        );
        assert_eq!(
            classify_transport(&ureq::Error::Io(io::Error::new(
                io::ErrorKind::AddrNotAvailable,
                "cannot assign requested address",
            ))),
            TransportFailure::Io
        );
        assert_eq!(
            classify_transport(&ureq::Error::Io(io::Error::from_raw_os_error(11001))),
            TransportFailure::Dns
        );
    }

    #[test]
    fn checked_resolver_rejects_missing_host_or_blocked_dns_answer() {
        use ureq::unversioned::resolver::Resolver;

        let blocked_dns = Arc::new(AtomicBool::new(false));
        let resolver = CheckedResolver {
            policy: HostPolicy::PublicOnly,
            blocked_dns: Arc::clone(&blocked_dns),
        };
        let config = ureq::Agent::config_builder().proxy(None).build();
        let uri: ureq::http::Uri = "http://crossbow-ureq-migration-missing.invalid/"
            .parse()
            .unwrap();
        let err = resolver
            .resolve(
                &uri,
                &config,
                ureq::unversioned::transport::NextTimeout::default(),
            )
            .unwrap_err();
        match err {
            ureq::Error::HostNotFound => {}
            ureq::Error::Io(io_err) if io_err.kind() == io::ErrorKind::PermissionDenied => {
                assert!(blocked_dns.load(Ordering::Relaxed));
            }
            ureq::Error::Io(io_err) if is_dns_io_error(&io_err) => {}
            other => panic!("unexpected resolver error: {other:?}"),
        }
    }

    #[test]
    fn validate_url_blocks_ipv6_transition_and_reserved_ranges() {
        for bad in [
            "http://[64:ff9b::169.254.169.254]/latest/meta-data/",
            "http://[64:ff9b::127.0.0.1]/sub",
            "http://[64:ff9b:1::1]/sub",
            "http://[2002:7f00:0001::1]/sub",
            "http://[2001::1]/sub",
            "http://[2001:db8::1]/sub",
            "http://[100::1]/sub",
        ] {
            assert!(
                validate_url(bad, HostPolicy::PublicOnly).is_err(),
                "expected PublicOnly to reject {bad}"
            );
        }
        assert!(validate_url(
            "https://[64:ff9b::93.184.216.34]/sub",
            HostPolicy::PublicOnly
        )
        .is_ok());
    }

    #[test]
    fn tun_fake_ip_policy_blocks_literal_urls_and_allows_only_non_gateway_dns_answers() {
        for bad in [
            "http://198.18.0.1/",
            "http://198.18.0.2/",
            "http://[fc00::2]/",
            "http://[fd00:ec2::254]/",
        ] {
            assert!(
                validate_url(bad, HostPolicy::PublicOrTunFakeIp).is_err(),
                "literal Fake-IP URL must remain rejected: {bad}"
            );
        }

        let fake_v4_a: SocketAddr = "198.18.0.2:443".parse().unwrap();
        let fake_v4_b: SocketAddr = "198.19.0.10:443".parse().unwrap();
        let fake_v6_a: SocketAddr = "[fc00::2]:443".parse().unwrap();
        let fake_v6_b: SocketAddr = "[fc00:3fff::1]:443".parse().unwrap();
        let loopback: SocketAddr = "127.0.0.1:443".parse().unwrap();

        assert!(check_resolved_addrs(&[fake_v4_a], HostPolicy::PublicOnly).is_err());
        assert!(check_resolved_addrs(&[fake_v6_a], HostPolicy::PublicOnly).is_err());

        for allowed in [fake_v4_a, fake_v4_b, fake_v6_a, fake_v6_b] {
            assert!(
                check_resolved_addrs(&[allowed], HostPolicy::PublicOrTunFakeIp).is_ok(),
                "expected PublicOrTunFakeIp to allow {allowed}"
            );
        }

        for rejected in [
            "198.18.0.0:443",
            "198.18.0.1:443",
            "198.19.255.255:443",
            "[fc00::]:443",
            "[fc00::1]:443",
            "[fc00:4000::1]:443",
            "[fd00:ec2::254]:443",
            "127.0.0.1:80",
        ] {
            let addr: SocketAddr = rejected.parse().unwrap();
            assert!(
                check_resolved_addrs(&[addr], HostPolicy::PublicOrTunFakeIp).is_err(),
                "expected PublicOrTunFakeIp to reject {rejected}"
            );
        }
        assert!(
            check_resolved_addrs(&[fake_v4_a, loopback], HostPolicy::PublicOrTunFakeIp).is_err()
        );
    }

    #[test]
    fn get_checked_enforces_cumulative_timeout_across_redirects() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let accept_deadline = Instant::now() + Duration::from_secs(2);
            for hop in 0..2 {
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            if Instant::now() >= accept_deadline {
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => return,
                    }
                };
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                std::thread::sleep(Duration::from_millis(120));
                let location = format!("/next-{}", hop + 1);
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {location}\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let err = get_checked(
            &format!("http://{addr}/start"),
            Duration::from_millis(220),
            None,
            HostPolicy::AllowLoopbackForTests,
        )
        .unwrap_err();
        server.join().unwrap();
        assert!(
            matches!(
                err,
                FetchError::Transport(TransportFailure::Timeout | TransportFailure::Io)
            ),
            "expected cumulative deadline timeout, got {err:?}"
        );
    }
}
