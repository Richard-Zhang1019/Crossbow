//! Outbound HTTP(S) URL validation, SSRF IP/domain blocking, DNS-resolution
//! rebinding checks (including RFC 8484 DoH verification for TUN Fake-IP answers),
//! host allowlists, and manual redirect verification (including HTTPS downgrade checks).

use std::io::{self, Read};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use url::Host;

pub const MAX_REDIRECTS: usize = 5;

const DOH_ENDPOINTS: &[&str] = &[
    "https://1.1.1.1/dns-query",
    "https://8.8.8.8/dns-query",
    "https://223.5.5.5/dns-query",
];
const DOH_PER_REQUEST_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_DOH_RESPONSE_BYTES: usize = 64 * 1024;
const DNS_TYPE_A: u16 = 1;
const DNS_TYPE_AAAA: u16 = 28;
const DNS_CLASS_IN: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPolicy {
    PublicOnly,
    /// Allows non-gateway TUN Fake-IP DNS answers (`198.18.0.0/15` excluding
    /// `.0.0/.0.1/.19.255.255`, and `fc00::/18` excluding `fc00::/fc00::1`)
    /// only after bypassing Fake-IP via RFC 8484 DoH to verify the domain's
    /// real A/AAAA records are all public. Literal Fake-IP URLs remain blocked.
    PublicOrTunFakeIp,
    #[cfg(any(test, feature = "test-io-inject"))]
    AllowLoopbackForTests,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchOptions<'a> {
    pub policy: HostPolicy,
    pub require_https: bool,
    pub allowed_hosts: Option<&'a [&'a str]>,
}

impl<'a> FetchOptions<'a> {
    pub const fn public_https_allowlisted(allowed_hosts: &'a [&'a str]) -> Self {
        Self {
            policy: HostPolicy::PublicOnly,
            require_https: true,
            allowed_hosts: Some(allowed_hosts),
        }
    }

    pub const fn tun_aware_https_allowlisted(allowed_hosts: &'a [&'a str]) -> Self {
        Self {
            policy: HostPolicy::PublicOrTunFakeIp,
            require_https: true,
            allowed_hosts: Some(allowed_hosts),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportFailure {
    Timeout,
    Dns,
    Tls,
    Connect,
    Io,
    Other,
}

#[derive(Debug)]
pub enum FetchError {
    Policy(String),
    HttpStatus(u16),
    Transport(TransportFailure),
}

pub type HttpResponse = ureq::http::Response<ureq::Body>;

pub fn response_header<'a>(resp: &'a HttpResponse, name: &str) -> Option<&'a str> {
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

fn normalize_uri_host(uri: &ureq::http::Uri) -> String {
    uri.host()
        .unwrap_or_default()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

// Note: `ureq::unversioned` is semver-exempt across `ureq` minor releases;
// re-verify the `Resolver` and `Transport` trait signatures when bumping `ureq`.
#[derive(Debug)]
struct CheckedResolver {
    policy: HostPolicy,
    blocked_dns: Arc<AtomicBool>,
    deadline: Instant,
}

impl ureq::unversioned::resolver::Resolver for CheckedResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let mut addrs = ureq::unversioned::resolver::DefaultResolver::default()
            .resolve(uri, config, timeout)?;
        let resolved: Vec<SocketAddr> = addrs.iter().copied().collect();
        let host = normalize_uri_host(uri);
        let port = resolved.first().map(|sa| sa.port()).unwrap_or_else(|| {
            uri.port_u16()
                .or_else(|| match uri.scheme_str() {
                    Some("https") => Some(443),
                    Some("http") => Some(80),
                    _ => None,
                })
                .unwrap_or(80)
        });
        let verified = resolve_with_fake_ip_check(
            &host,
            port,
            &resolved,
            self.policy,
            uri_host_is_literal_ip(uri),
            |domain| resolve_domain_via_doh(domain, self.deadline),
        )
        .map_err(|err| {
            if err.kind() == io::ErrorKind::PermissionDenied {
                self.blocked_dns.store(true, Ordering::Relaxed);
            }
            if err.kind() == io::ErrorKind::AddrNotAvailable {
                return ureq::Error::HostNotFound;
            }
            ureq::Error::Io(err)
        })?;
        addrs.truncate(0);
        for sa in verified {
            if addrs.try_push(sa).is_err() {
                break;
            }
        }
        Ok(addrs)
    }
}

fn allow_loopback(policy: HostPolicy) -> bool {
    match policy {
        HostPolicy::PublicOnly | HostPolicy::PublicOrTunFakeIp => false,
        #[cfg(any(test, feature = "test-io-inject"))]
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
    if ip.is_loopback() {
        return !allow_loopback(policy);
    }
    !crate::net_policy::is_public_ip(ip)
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

fn is_tun_fake_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_tun_fake_ip_v4(v4),
        IpAddr::V6(v6) => is_tun_fake_ip_v6(v6),
    }
}

fn is_blocked_domain(host: &str, policy: HostPolicy) -> bool {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }
    if lower == "localhost" || lower.ends_with(".localhost") {
        return !allow_loopback(policy);
    }
    if let Ok(ip) = lower.parse::<IpAddr>() {
        return is_blocked_ip(ip, policy);
    }
    !crate::net_policy::is_public_domain(&lower)
}

pub fn host_matches_allowlist(host: &str, allowed_hosts: &[&str]) -> bool {
    let normalized = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    allowed_hosts.iter().any(|entry| {
        let pattern = entry.trim_end_matches('.').to_ascii_lowercase();
        if pattern.starts_with('.') {
            normalized.ends_with(pattern.as_str()) && normalized.len() > pattern.len()
        } else {
            normalized == pattern
        }
    })
}

pub fn validate_url(raw: &str, policy: HostPolicy) -> Result<url::Url, String> {
    let trimmed = raw.trim();
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(crate::i18n::tr("URL 格式无效", "Invalid HTTP(S) URL").into());
    }
    let mut url = url::Url::parse(trimmed)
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

pub fn validate_url_with_options(raw: &str, opts: &FetchOptions<'_>) -> Result<url::Url, String> {
    let url = validate_url(raw, opts.policy)?;
    if opts.require_https && url.scheme() != "https" {
        return Err(
            crate::i18n::tr("仅允许使用 HTTPS 协议访问", "Only HTTPS URLs are permitted").into(),
        );
    }
    if let Some(allowed) = opts.allowed_hosts {
        let host = url.host_str().unwrap_or_default();
        if !host_matches_allowlist(host, allowed) {
            return Err(crate::i18n::tr(
                "目标域名不在允许列表中",
                "Target host is not in the allowlist",
            )
            .into());
        }
    }
    Ok(url)
}

#[cfg(test)]
pub(crate) fn validate_redirect(
    current: &url::Url,
    location: &str,
    policy: HostPolicy,
) -> Result<url::Url, String> {
    validate_redirect_with_options(
        current,
        location,
        &FetchOptions {
            policy,
            require_https: false,
            allowed_hosts: None,
        },
    )
}

pub fn validate_redirect_with_options(
    current: &url::Url,
    location: &str,
    opts: &FetchOptions<'_>,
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
    validate_url_with_options(next.as_str(), opts)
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

fn resolve_with_fake_ip_check<F>(
    host: &str,
    port: u16,
    resolved: &[SocketAddr],
    policy: HostPolicy,
    is_literal_ip: bool,
    mut verify_upstream: F,
) -> io::Result<Vec<SocketAddr>>
where
    F: FnMut(&str) -> io::Result<Vec<IpAddr>>,
{
    if resolved.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            "no resolved addresses",
        ));
    }
    let effective_policy = if policy == HostPolicy::PublicOrTunFakeIp && is_literal_ip {
        HostPolicy::PublicOnly
    } else {
        policy
    };
    if effective_policy != HostPolicy::PublicOrTunFakeIp {
        return check_resolved_addrs(resolved, effective_policy);
    }

    let mut saw_fake_ip = false;
    for addr in resolved {
        let ip = addr.ip();
        if is_tun_fake_ip(ip) {
            saw_fake_ip = true;
        } else if is_blocked_ip(ip, HostPolicy::PublicOnly) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "blocked target address",
            ));
        }
    }
    if !saw_fake_ip {
        return Ok(resolved.to_vec());
    }

    let real_ips = verify_upstream(host).map_err(|_| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "upstream DoH verification failed",
        )
    })?;
    if real_ips.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "upstream DoH returned no records",
        ));
    }
    if real_ips
        .iter()
        .any(|&ip| !crate::net_policy::is_public_ip(ip))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "upstream DoH resolved to restricted address",
        ));
    }
    let mut v4 = Vec::new();
    let mut v6 = Vec::new();
    for ip in real_ips {
        match ip {
            IpAddr::V4(_) => v4.push(SocketAddr::new(ip, port)),
            IpAddr::V6(_) => v6.push(SocketAddr::new(ip, port)),
        }
    }
    v4.extend(v6);
    Ok(v4)
}

fn encode_dns_query(domain: &str, qtype: u16) -> io::Result<Vec<u8>> {
    let trimmed = domain.trim_end_matches('.');
    if trimmed.is_empty() || trimmed.len() > 253 || !trimmed.is_ascii() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid domain for DNS query",
        ));
    }
    let mut packet = Vec::with_capacity(12 + trimmed.len() + 2 + 4);
    // Transaction ID = 0 per RFC 8484 §4.1, RD = 1, QDCOUNT = 1.
    packet.extend_from_slice(&[
        0x00, 0x00, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ]);
    for label in trimmed.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid DNS label length",
            ));
        }
        packet.push(label.len() as u8);
        packet.extend_from_slice(label.as_bytes());
    }
    packet.push(0x00);
    packet.extend_from_slice(&qtype.to_be_bytes());
    packet.extend_from_slice(&DNS_CLASS_IN.to_be_bytes());
    Ok(packet)
}

fn skip_dns_name(packet: &[u8], mut offset: usize) -> io::Result<usize> {
    let mut jumped = false;
    let mut end_offset = 0usize;
    for _ in 0..128 {
        let len = *packet
            .get(offset)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "truncated DNS name"))?;
        if len == 0 {
            return Ok(if jumped { end_offset } else { offset + 1 });
        }
        if (len & 0xc0) == 0xc0 {
            let lo = *packet.get(offset + 1).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "truncated DNS pointer")
            })?;
            let ptr = (((len & 0x3f) as usize) << 8) | (lo as usize);
            if ptr >= packet.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid DNS compression pointer",
                ));
            }
            if !jumped {
                end_offset = offset + 2;
                jumped = true;
            }
            offset = ptr;
        } else if (len & 0xc0) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported DNS label type",
            ));
        } else {
            let next = offset
                .checked_add(1 + len as usize)
                .filter(|&n| n <= packet.len())
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "DNS label out of bounds")
                })?;
            offset = next;
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "DNS compression pointer loop",
    ))
}

fn decode_dns_response(packet: &[u8], expected_question: &[u8]) -> io::Result<Vec<IpAddr>> {
    if packet.len() < 12 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "DNS response too short",
        ));
    }
    let flags = u16::from_be_bytes([packet[2], packet[3]]);
    if (flags & 0x8000) == 0 || (flags & 0x7800) != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "DNS packet is not a standard query response",
        ));
    }
    if (flags & 0x0200) != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "DNS response truncated",
        ));
    }
    // This is the first name in the message, so there is no earlier name
    // for a compression pointer. Only QNAME is case-insensitive.
    let (expected_name, expected_type_class) = expected_question
        .split_last_chunk::<4>()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "incomplete DNS query"))?;
    let name_end = 12 + expected_name.len();
    let question_end = name_end + 4;
    if packet[4..6] != [0, 1]
        || !packet
            .get(12..name_end)
            .is_some_and(|name| name.eq_ignore_ascii_case(expected_name))
        || packet.get(name_end..question_end) != Some(expected_type_class.as_slice())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "DNS response question does not match query",
        ));
    }
    let rcode = flags & 0x000f;
    if rcode == 3 {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "DoH reports that the domain does not exist",
        ));
    }
    if rcode != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("DNS error rcode {rcode}"),
        ));
    }
    let ancount = u16::from_be_bytes([packet[6], packet[7]]) as usize;
    let expected_qtype = u16::from_be_bytes([expected_type_class[0], expected_type_class[1]]);
    let mut offset = question_end;
    let mut ips = Vec::new();
    for _ in 0..ancount {
        offset = skip_dns_name(packet, offset)?;
        let header_end = offset
            .checked_add(10)
            .filter(|&n| n <= packet.len())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "truncated DNS answer"))?;
        let rtype = u16::from_be_bytes([packet[offset], packet[offset + 1]]);
        let rclass = u16::from_be_bytes([packet[offset + 2], packet[offset + 3]]);
        let rdlength = u16::from_be_bytes([packet[offset + 8], packet[offset + 9]]) as usize;
        offset = header_end;
        let rdata_end = offset
            .checked_add(rdlength)
            .filter(|&n| n <= packet.len())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "truncated DNS rdata"))?;
        if rclass == DNS_CLASS_IN && rtype == expected_qtype {
            if expected_qtype == DNS_TYPE_A && rdlength == 4 {
                ips.push(IpAddr::V4(Ipv4Addr::new(
                    packet[offset],
                    packet[offset + 1],
                    packet[offset + 2],
                    packet[offset + 3],
                )));
            } else if expected_qtype == DNS_TYPE_AAAA && rdlength == 16 {
                let mut octets = [0u8; 16];
                octets.copy_from_slice(&packet[offset..rdata_end]);
                ips.push(IpAddr::V6(Ipv6Addr::from(octets)));
            } else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid DNS address rdata length",
                ));
            }
        }
        offset = rdata_end;
    }
    Ok(ips)
}

fn query_doh_record(
    agent: &ureq::Agent,
    endpoint: &str,
    domain: &str,
    qtype: u16,
    timeout: Duration,
) -> io::Result<Vec<IpAddr>> {
    let query = encode_dns_query(domain, qtype)?;
    let resp = agent
        .post(endpoint)
        .config()
        .timeout_global(Some(timeout))
        .build()
        .header("content-type", "application/dns-message")
        .header("accept", "application/dns-message")
        .send(&query)
        .map_err(|_| io::Error::other("DoH request failed"))?;
    if resp.status().as_u16() != 200 {
        return Err(io::Error::other("DoH returned non-200 status"));
    }
    let content_type = response_header(&resp, "content-type")
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !content_type.starts_with("application/dns-message") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected DoH content-type",
        ));
    }
    let mut body = Vec::new();
    resp.into_body()
        .into_reader()
        .take((MAX_DOH_RESPONSE_BYTES + 1) as u64)
        .read_to_end(&mut body)?;
    if body.len() > MAX_DOH_RESPONSE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "DoH response too large",
        ));
    }
    decode_dns_response(&body, &query[12..])
}

fn resolve_domain_via_doh(domain: &str, deadline: Instant) -> io::Result<Vec<IpAddr>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into();
    for endpoint in DOH_ENDPOINTS {
        let Some(remaining_a) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        if remaining_a.is_zero() {
            break;
        }
        let mut v4 = match query_doh_record(
            &agent,
            endpoint,
            domain,
            DNS_TYPE_A,
            remaining_a.min(DOH_PER_REQUEST_TIMEOUT),
        ) {
            Ok(ips) => ips,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Err(err),
            Err(_) => continue,
        };
        let Some(remaining_aaaa) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        if remaining_aaaa.is_zero() {
            break;
        }
        let v6 = match query_doh_record(
            &agent,
            endpoint,
            domain,
            DNS_TYPE_AAAA,
            remaining_aaaa.min(DOH_PER_REQUEST_TIMEOUT),
        ) {
            Ok(ips) => ips,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Err(err),
            Err(_) => continue,
        };
        v4.extend(v6);
        return Ok(v4);
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "upstream DoH verification failed",
    ))
}

pub fn get_checked(
    raw_url: &str,
    timeout: Duration,
    user_agent: Option<&str>,
    policy: HostPolicy,
) -> Result<HttpResponse, FetchError> {
    get_checked_with_options(
        raw_url,
        timeout,
        user_agent,
        FetchOptions {
            policy,
            require_https: false,
            allowed_hosts: None,
        },
    )
}

pub fn get_checked_https_allowlisted(
    raw_url: &str,
    timeout: Duration,
    user_agent: Option<&str>,
    allowed_hosts: &[&str],
    policy: HostPolicy,
) -> Result<HttpResponse, FetchError> {
    get_checked_with_options(
        raw_url,
        timeout,
        user_agent,
        FetchOptions {
            policy,
            require_https: true,
            allowed_hosts: Some(allowed_hosts),
        },
    )
}

pub fn get_checked_with_options(
    raw_url: &str,
    timeout: Duration,
    user_agent: Option<&str>,
    opts: FetchOptions<'_>,
) -> Result<HttpResponse, FetchError> {
    let mut current = validate_url_with_options(raw_url, &opts).map_err(FetchError::Policy)?;
    let blocked_dns = Arc::new(AtomicBool::new(false));
    let deadline = Instant::now() + timeout;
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
            policy: opts.policy,
            blocked_dns: Arc::clone(&blocked_dns),
            deadline,
        },
    );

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
            current = validate_redirect_with_options(&current, location, &opts)
                .map_err(FetchError::Policy)?;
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
            "http://metadata.goog/computeMetadata/v1/",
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
    fn allowlist_and_https_options_enforce_exact_and_dot_boundary_hosts() {
        let allowed = ["gh-proxy.com", "github.com", ".githubusercontent.com"];
        assert!(host_matches_allowlist("gh-proxy.com", &allowed));
        assert!(host_matches_allowlist("GITHUB.COM.", &allowed));
        assert!(host_matches_allowlist(
            "raw.githubusercontent.com",
            &allowed
        ));
        assert!(host_matches_allowlist(
            "objects.githubusercontent.com",
            &allowed
        ));
        assert!(!host_matches_allowlist(
            "evilgithubusercontent.com",
            &allowed
        ));
        assert!(!host_matches_allowlist(".githubusercontent.com", &allowed));
        assert!(!host_matches_allowlist("sub.github.com", &allowed));
        assert!(!host_matches_allowlist("example.com", &allowed));

        let opts = FetchOptions::public_https_allowlisted(&allowed);
        assert!(validate_url_with_options("https://raw.githubusercontent.com/a/b", &opts).is_ok());
        assert!(validate_url_with_options("http://github.com/a/b", &opts).is_err());
        assert!(validate_url_with_options("https://evil.example/a/b", &opts).is_err());

        let start = url::Url::parse("https://gh-proxy.com/https://github.com/a.gz").unwrap();
        assert!(validate_redirect_with_options(
            &start,
            "https://objects.githubusercontent.com/release/a.gz",
            &opts
        )
        .is_ok());
        assert!(
            validate_redirect_with_options(&start, "https://evil.example/a.gz", &opts).is_err()
        );
        assert!(validate_redirect_with_options(&start, "http://github.com/a.gz", &opts).is_err());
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
    fn dns_wire_codec_parses_a_aaaa_and_cname() {
        let query = encode_dns_query("sub.example.com", DNS_TYPE_A).unwrap();
        assert_eq!(&query[0..2], &[0, 0]);
        assert_eq!(&query[2..4], &[0x01, 0x00]);
        assert_eq!(&query[4..6], &[0x00, 0x01]);
        assert_eq!(&query[query.len() - 4..], &[0x00, 0x01, 0x00, 0x01]);

        // Build response with CNAME compression pointer + A record (93.184.216.34).
        let mut resp_a = vec![
            0x00, 0x00, 0x81, 0x80, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00,
        ];
        resp_a.extend_from_slice(&[
            3, b's', b'u', b'b', 7, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 3, b'c', b'o', b'm',
            0, 0, 1, 0, 1,
        ]);
        // Answer 1: sub.example.com CNAME x.example.com.
        resp_a.extend_from_slice(&[
            0xc0, 0x0c, 0x00, 0x05, 0x00, 0x01, 0x00, 0x00, 0x00, 0x3c, 0x00, 0x04, 1, b'x', 0xc0,
            0x10,
        ]);
        // Answer 2: x.example.com A 93.184.216.34, pointing to the CNAME's RDATA.
        resp_a.extend_from_slice(&[
            0xc0, 0x2d, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x3c, 0x00, 0x04, 93, 184, 216,
            34,
        ]);
        assert_eq!(
            decode_dns_response(&resp_a, &query[12..]).unwrap(),
            vec!["93.184.216.34".parse::<IpAddr>().unwrap()]
        );

        // AAAA response.
        let mut resp_aaaa = vec![
            0x00, 0x00, 0x81, 0x80, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
        ];
        let query_aaaa = encode_dns_query("Example.COM", DNS_TYPE_AAAA).unwrap();
        let question_aaaa = &query_aaaa[12..];
        resp_aaaa.extend_from_slice(&encode_dns_query("example.com", DNS_TYPE_AAAA).unwrap()[12..]);
        let ipv6: Ipv6Addr = "2606:4700:4700::1111".parse().unwrap();
        resp_aaaa.extend_from_slice(&[
            0xc0, 0x0c, 0x00, 0x1c, 0x00, 0x01, 0x00, 0x00, 0x00, 0x3c, 0x00, 0x10,
        ]);
        resp_aaaa.extend_from_slice(&ipv6.octets());
        assert_eq!(
            decode_dns_response(&resp_aaaa, question_aaaa).unwrap(),
            vec![IpAddr::V6(ipv6)]
        );
    }

    #[test]
    fn dns_response_requires_matching_question_and_distinguishes_negative_answers() {
        let query = encode_dns_query("example.com", DNS_TYPE_A).unwrap();
        let question = &query[12..];
        let mut no_data = vec![0, 0, 0x81, 0x80, 0, 1, 0, 0, 0, 0, 0, 0];
        no_data.extend_from_slice(question);
        let decode = |packet: &[u8]| decode_dns_response(packet, question);
        assert!(decode(&no_data).unwrap().is_empty());

        let mut nxdomain = no_data.clone();
        nxdomain[3] = 0x83;
        assert_eq!(
            decode(&nxdomain).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );

        for (domain, qtype) in [("example.org", DNS_TYPE_A), ("example.com", DNS_TYPE_AAAA)] {
            let mut other_question = no_data[..12].to_vec();
            other_question.extend_from_slice(&encode_dns_query(domain, qtype).unwrap()[12..]);
            assert!(decode(&other_question).is_err());
        }
        let mut other_class = no_data.clone();
        *other_class.last_mut().unwrap() = 3;
        assert!(decode(&other_class).is_err());
        let mut missing_question = nxdomain;
        missing_question[5] = 0;
        assert_eq!(
            decode(&missing_question).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        // SERVFAIL, TC=1, QR=0, non-QUERY opcode, and truncated packets.
        for (hi, lo) in [(0x81, 0x82), (0x83, 0x80), (0x01, 0), (0x89, 0x80)] {
            let mut invalid = no_data.clone();
            invalid[2..4].copy_from_slice(&[hi, lo]);
            assert!(decode(&invalid).is_err());
        }
        assert!(decode(&no_data[..3]).is_err());
        assert!(decode(&no_data[..no_data.len() - 1]).is_err());
    }

    #[test]
    fn tun_fake_ip_policy_verifies_real_ips_via_upstream_and_fails_closed() {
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

        let fake_v4: SocketAddr = "198.18.0.2:443".parse().unwrap();
        let fake_v6: SocketAddr = "[fc00::2]:443".parse().unwrap();
        let public_v4: SocketAddr = "93.184.216.34:443".parse().unwrap();
        let public_v6: SocketAddr = "[2606:4700::1]:443".parse().unwrap();

        // PublicOnly still rejects Fake-IPs unconditionally.
        assert!(check_resolved_addrs(&[fake_v4], HostPolicy::PublicOnly).is_err());
        assert!(check_resolved_addrs(&[fake_v6], HostPolicy::PublicOnly).is_err());

        // Real public DNS answer skips DoH fast path.
        let mut called = false;
        let fast = resolve_with_fake_ip_check(
            "example.com",
            443,
            &[public_v4],
            HostPolicy::PublicOrTunFakeIp,
            false,
            |_| {
                called = true;
                Ok(vec![])
            },
        )
        .unwrap();
        assert!(!called);
        assert_eq!(fast, vec![public_v4]);

        // Valid Fake-IP + public upstream returns real verified IPs (IPv4 first), never Fake-IP.
        let verified = resolve_with_fake_ip_check(
            "example.com",
            443,
            &[fake_v4],
            HostPolicy::PublicOrTunFakeIp,
            false,
            |domain| {
                assert_eq!(domain, "example.com");
                Ok(vec![public_v6.ip(), public_v4.ip()])
            },
        )
        .unwrap();
        assert_eq!(verified, vec![public_v4, public_v6]);

        // Fake-IP + restricted upstream answer (rebind to loopback/IMDS/private/NAT64/Fake-IP) rejected.
        for bad_upstream in [
            vec!["127.0.0.1".parse().unwrap()],
            vec!["169.254.169.254".parse().unwrap()],
            vec!["::1".parse().unwrap()],
            vec!["64:ff9b::127.0.0.1".parse().unwrap()],
            vec![
                "93.184.216.34".parse().unwrap(),
                "10.0.0.1".parse().unwrap(),
            ],
            vec!["198.18.0.9".parse().unwrap()],
            vec![],
        ] {
            let err = resolve_with_fake_ip_check(
                "evil.example",
                443,
                &[fake_v4],
                HostPolicy::PublicOrTunFakeIp,
                false,
                |_| Ok(bad_upstream.clone()),
            )
            .unwrap_err();
            assert_eq!(
                err.kind(),
                io::ErrorKind::PermissionDenied,
                "expected PermissionDenied for {bad_upstream:?}"
            );
        }

        // DoH failure fails closed.
        let err = resolve_with_fake_ip_check(
            "example.com",
            443,
            &[fake_v6],
            HostPolicy::PublicOrTunFakeIp,
            false,
            |_| Err(io::Error::other("timeout")),
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        // Gateway/out-of-range Fake-IPs and mixed blocked answers fail without calling upstream.
        for rejected in [
            vec!["198.18.0.0:443".parse().unwrap()],
            vec!["198.18.0.1:443".parse().unwrap()],
            vec!["198.19.255.255:443".parse().unwrap()],
            vec!["[fc00::]:443".parse().unwrap()],
            vec!["[fc00::1]:443".parse().unwrap()],
            vec!["[fc00:4000::1]:443".parse().unwrap()],
            vec!["[fd00:ec2::254]:443".parse().unwrap()],
            vec!["127.0.0.1:80".parse().unwrap()],
            vec![fake_v4, "127.0.0.1:443".parse().unwrap()],
        ] {
            let mut called = false;
            let err = resolve_with_fake_ip_check(
                "example.com",
                443,
                &rejected,
                HostPolicy::PublicOrTunFakeIp,
                false,
                |_| {
                    called = true;
                    Ok(vec![public_v4.ip()])
                },
            )
            .unwrap_err();
            assert!(!called, "must reject {rejected:?} before calling upstream");
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        }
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
            deadline: Instant::now() + Duration::from_secs(2),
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
            "http://[fec0::1]/sub",
            "http://[::127.0.0.1]/sub",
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
