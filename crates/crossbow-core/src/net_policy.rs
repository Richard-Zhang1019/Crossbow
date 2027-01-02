//! Single-source public IP, domain, and HTTP(S) URL SSRF validation policy.
//!
//! Intentionally depends only on `std::net` and `url` so both `crossbow-core`
//! and the privileged `crossbow-service` daemon compile the exact same checks
//! without pulling desktop/runtime dependencies into the service binary.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use url::{Host, Url};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum PublicUrlError {
    InvalidUrl,
    UnsupportedSchemeOrCredentials,
    RestrictedHost,
}

pub fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        // 0.0.0.0/8 ("this host"), 100.64.0.0/10 (CGNAT / cloud internal),
        // 192.0.0.0/24 (IETF assignments), 192.88.99.0/24 (deprecated 6to4 relay),
        // 198.18.0.0/15 (benchmark / Fake-IP), 240.0.0.0/4 (reserved / future use).
        || a == 0
        || (a == 100 && (b & 0b1100_0000) == 64)
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 88 && c == 99)
        || (a == 198 && (b == 18 || b == 19))
        || a >= 240)
}

pub fn is_public_v6(ip: Ipv6Addr) -> bool {
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() {
        return false;
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    let segs = ip.segments();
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
        return is_public_v4(embedded);
    }
    // Local-use NAT64 (64:ff9b:1::/48), 6to4 (2002::/16), Teredo (2001::/32),
    // IPv6 documentation (2001:db8::/32), discard-only (0100::/64),
    // fc00::/7 (ULA / IPv6 IMDS fd00:ec2::254), fe80::/10 (link-local),
    // fec0::/10 (deprecated site-local), and deprecated IPv4-compatible IPv6 (::/96).
    !((segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2] == 0x0001)
        || segs[0] == 0x2002
        || (segs[0] == 0x2001 && segs[1] == 0x0000)
        || (segs[0] == 0x2001 && segs[1] == 0x0db8)
        || segs[..4] == [0x0100, 0, 0, 0]
        || (segs[0] & 0xfe00) == 0xfc00
        || (segs[0] & 0xffc0) == 0xfe80
        || (segs[0] & 0xffc0) == 0xfec0
        || segs[..6] == [0, 0, 0, 0, 0, 0])
}

#[allow(dead_code)]
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

pub fn is_public_domain(domain: &str) -> bool {
    let lower = domain.trim_end_matches('.').to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if let Ok(ip) = lower.parse::<IpAddr>() {
        return is_public_ip(ip);
    }
    lower.contains('.')
        && lower != "localhost"
        && lower != "metadata.google.internal"
        && lower != "metadata.goog"
        && ![
            ".localhost",
            ".local",
            ".internal",
            ".lan",
            ".localdomain",
            ".home.arpa",
            ".metadata.goog",
        ]
        .iter()
        .any(|suffix| lower.ends_with(suffix))
}

#[allow(dead_code)]
pub fn validate_public_url(value: &str, allow_http: bool) -> Result<Url, PublicUrlError> {
    if value.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(PublicUrlError::InvalidUrl);
    }
    let url = Url::parse(value).map_err(|_| PublicUrlError::InvalidUrl)?;
    let scheme_ok = matches!(url.scheme(), "https") || (allow_http && url.scheme() == "http");
    if !scheme_ok || url.host().is_none() || !url.username().is_empty() || url.password().is_some()
    {
        return Err(PublicUrlError::UnsupportedSchemeOrCredentials);
    }
    let public_host = match url.host() {
        Some(Host::Domain(domain)) => is_public_domain(domain),
        Some(Host::Ipv4(ip)) => is_public_v4(ip),
        Some(Host::Ipv6(ip)) => is_public_v6(ip),
        None => false,
    };
    if !public_host {
        return Err(PublicUrlError::RestrictedHost);
    }
    Ok(url)
}

pub fn is_public_url(value: &str, allow_http: bool) -> bool {
    validate_public_url(value, allow_http).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_v4_rejects_all_reserved_ranges_and_allows_public() {
        for blocked in [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "100.64.0.1",
            "100.100.100.200",
            "100.127.255.254",
            "127.0.0.1",
            "127.255.255.254",
            "169.254.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.254",
            "192.0.0.1",
            "192.0.2.1",
            "192.88.99.1",
            "192.168.0.1",
            "198.18.0.1",
            "198.19.255.254",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
        ] {
            let ip: Ipv4Addr = blocked.parse().unwrap();
            assert!(!is_public_v4(ip), "expected blocked IPv4: {blocked}");
        }

        for allowed in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "100.63.255.255",
            "100.128.0.0",
            "192.88.98.1",
            "198.17.255.255",
            "198.20.0.0",
            "223.5.5.5",
        ] {
            let ip: Ipv4Addr = allowed.parse().unwrap();
            assert!(is_public_v4(ip), "expected allowed IPv4: {allowed}");
        }
    }

    #[test]
    fn public_v6_rejects_all_reserved_and_transition_ranges_and_allows_public() {
        for blocked in [
            "::",
            "::1",
            "::127.0.0.1",
            "::93.184.216.34",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:198.18.0.2",
            "64:ff9b::127.0.0.1",
            "64:ff9b::10.0.0.1",
            "64:ff9b::169.254.169.254",
            "64:ff9b::100.64.0.1",
            "64:ff9b::198.18.0.2",
            "64:ff9b:1::1",
            "100::1",
            "2001::1",
            "2001:db8::1",
            "2002:7f00:0001::1",
            "2002:a9fe:a9fe::1",
            "fc00::1",
            "fd00:ec2::254",
            "fe80::1",
            "fec0::1",
            "ff02::1",
        ] {
            let ip: Ipv6Addr = blocked.parse().unwrap();
            assert!(!is_public_v6(ip), "expected blocked IPv6: {blocked}");
        }

        for allowed in [
            "2606:4700:4700::1111",
            "2001:4860:4860::8888",
            "64:ff9b::93.184.216.34",
            "::ffff:93.184.216.34",
        ] {
            let ip: Ipv6Addr = allowed.parse().unwrap();
            assert!(is_public_v6(ip), "expected allowed IPv6: {allowed}");
        }
    }

    #[test]
    fn public_domain_and_url_enforce_scheme_credentials_and_host_policy() {
        for bad in [
            "",
            "localhost",
            "LOCALHOST.",
            "foo.localhost",
            "printer.local",
            "intranet",
            "service.internal",
            "box.lan",
            "host.localdomain",
            "router.home.arpa",
            "metadata.google.internal",
            "metadata.goog",
            "sub.metadata.goog",
            "127.0.0.1",
            "64:ff9b::127.0.0.1",
        ] {
            assert!(!is_public_domain(bad), "expected blocked domain: {bad}");
        }

        assert!(is_public_domain("example.com"));
        assert!(is_public_domain("sub.example.org."));

        for bad in [
            "https://user:pass@example.com/sub",
            "https://user@example.com/sub",
            "https://:pass@example.com/sub",
            "ftp://example.com/sub",
            "file:///etc/passwd",
            "https://127.0.0.1/a",
            "https://127.1/a",
            "https://2130706433/a",
            "https://0x7f000001/a",
            "https://169.254.169.254/latest",
            "https://[64:ff9b::127.0.0.1]/a",
            "https://[64:ff9b::169.254.169.254]/a",
            "https://[64:ff9b:1::1]/a",
            "https://[2002:7f00:0001::1]/a",
            "https://[2001::1]/a",
            "https://[::127.0.0.1]/a",
            "https://[100::1]/a",
            "https://[fec0::1]/a",
            "https://metadata.goog/a",
            "https://exa mple.com/a",
            "https://example.com/a\n",
            " https://example.com/a ",
        ] {
            assert!(!is_public_url(bad, true), "expected rejected URL: {bad}");
        }
        assert_eq!(
            validate_public_url("https://user:pass@example.com/sub", true),
            Err(PublicUrlError::UnsupportedSchemeOrCredentials)
        );
        assert_eq!(
            validate_public_url("https://[64:ff9b::169.254.169.254]/latest", true),
            Err(PublicUrlError::RestrictedHost)
        );
        assert_eq!(
            validate_public_url("http://example.com/a", false),
            Err(PublicUrlError::UnsupportedSchemeOrCredentials)
        );
        assert!(is_public_url("http://example.com/a", true));
        assert!(is_public_url("https://example.com/a?token=1", false));
        assert!(is_public_url("https://[64:ff9b::93.184.216.34]/a", false));
        assert!(is_public_url("https://[2606:4700:4700::1111]/dns", false));
    }
}
