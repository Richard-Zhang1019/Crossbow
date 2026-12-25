//! Small, allowlisted probes through Crossbow's explicit loopback HTTP proxy.
use std::time::{Duration, Instant};

#[derive(Debug, Clone, serde::Serialize)]
pub struct SiteResult {
    pub id: String,
    pub status: String,
    pub http_status: Option<u16>,
    pub latency_ms: Option<u64>,
    pub error: Option<String>,
}

fn target(id: &str) -> Option<&'static str> {
    match id {
        "youtube" => Some("https://www.youtube.com/"),
        "x" => Some("https://x.com/"),
        "google" => Some("https://www.google.com/"),
        "github" => Some("https://github.com/"),
        _ => None,
    }
}

pub fn probe(id: &str, port: u16, running: bool) -> Result<SiteResult, String> {
    let url = target(id).ok_or("Unsupported connectivity test target")?;
    if !running {
        return Ok(SiteResult {
            id: id.into(),
            status: "error".into(),
            http_status: None,
            latency_ms: None,
            error: Some("core_stopped".into()),
        });
    }
    Ok(request(id, url, port))
}

fn request(id: &str, url: &str, port: u16) -> SiteResult {
    let started = Instant::now();
    let proxy_url = format!("http://127.0.0.1:{port}");
    let proxy = match ureq::Proxy::new(&proxy_url) {
        Ok(proxy) => proxy,
        Err(error) => {
            return SiteResult {
                id: id.into(),
                status: "error".into(),
                http_status: None,
                latency_ms: None,
                error: Some(format!("proxy_url: {error}")),
            };
        }
    };
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(Some(proxy))
        .timeout_connect(Some(Duration::from_secs(3)))
        .timeout_global(Some(Duration::from_secs(8)))
        .max_redirects(3)
        .build()
        .into();
    let response = agent.head(url).call();
    let elapsed = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    let (status, http_status, error) = match response {
        Ok(response) => ("ok", Some(response.status().as_u16()), None),
        Err(ureq::Error::StatusCode(code)) => (
            if matches!(code, 401 | 403 | 429) {
                "restricted"
            } else {
                "http_error"
            },
            Some(code),
            None,
        ),
        Err(error) => ("error", None, Some(classify_site_error(&error).into())),
    };
    SiteResult {
        id: id.into(),
        status: status.into(),
        http_status,
        latency_ms: if http_status.is_some() {
            Some(elapsed)
        } else {
            None
        },
        error,
    }
}

fn classify_site_error(error: &ureq::Error) -> &'static str {
    match error {
        ureq::Error::Timeout(_) => "timeout",
        ureq::Error::Io(io_err)
            if matches!(
                io_err.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) =>
        {
            "timeout"
        }
        ureq::Error::HostNotFound => "dns",
        ureq::Error::Io(io_err)
            if {
                let text = io_err.to_string().to_lowercase();
                io_err.raw_os_error() == Some(11001)
                    || text.contains("no such host")
                    || text.contains("name or service not known")
                    || text.contains("nodename nor servname")
                    || text.contains("failed to lookup")
                    || text.contains("temporary failure in name resolution")
            } =>
        {
            "dns"
        }
        ureq::Error::TooManyRedirects => "redirect",
        ureq::Error::ConnectProxyFailed(_) | ureq::Error::InvalidProxyUrl => "proxy",
        ureq::Error::ConnectionFailed => "connection",
        ureq::Error::Io(io_err)
            if matches!(
                io_err.kind(),
                std::io::ErrorKind::ConnectionRefused
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::NotConnected
            ) =>
        {
            "connection"
        }
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => "tls",
        _ => {
            let text = error.to_string().to_lowercase();
            if text.contains("timed out") || text.contains("timeout") || text.contains("deadline") {
                "timeout"
            } else if text.contains("tls") || text.contains("certificate") || text.contains("ssl") {
                "tls"
            } else {
                "network"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    #[test]
    fn targets_are_allowlisted_and_stopped_core_does_not_probe() {
        assert!(probe("http://localhost/private", 1, false).is_err());
        assert_eq!(
            probe("youtube", 1, false).unwrap().error.as_deref(),
            Some("core_stopped")
        );
    }
    #[test]
    fn request_uses_explicit_proxy_and_distinguishes_http_restrictions() {
        for (code, expected) in [(204, "ok"), (403, "restricted")] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                let drain_headers = |reader: &mut BufReader<std::net::TcpStream>| {
                    let mut line = String::new();
                    loop {
                        line.clear();
                        reader.read_line(&mut line).unwrap();
                        if line == "\r\n" {
                            break;
                        }
                    }
                };
                drain_headers(&mut reader);
                if first.starts_with("CONNECT site.invalid:") {
                    write!(stream, "HTTP/1.1 200 Connection Established\r\n\r\n").unwrap();
                    first.clear();
                    reader.read_line(&mut first).unwrap();
                    drain_headers(&mut reader);
                    assert!(first.starts_with("HEAD / HTTP/1.1"), "{first}");
                } else {
                    assert!(
                        first.starts_with("HEAD http://site.invalid/ HTTP/1.1"),
                        "{first}"
                    );
                }
                write!(
                    stream,
                    "HTTP/1.1 {code} Test\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            });
            let result = request("fixture", "http://site.invalid/", port);
            server.join().unwrap();
            assert_eq!(result.status, expected);
            assert_eq!(result.http_status, Some(code));
            assert!(result.latency_ms.is_some());
        }
    }

    #[test]
    fn classify_site_error_distinguishes_connection_timeout_and_dns_io() {
        assert_eq!(
            classify_site_error(&ureq::Error::Io(std::io::Error::from(
                std::io::ErrorKind::TimedOut
            ))),
            "timeout"
        );
        assert_eq!(
            classify_site_error(&ureq::Error::Io(std::io::Error::from(
                std::io::ErrorKind::WouldBlock
            ))),
            "timeout"
        );
        assert_eq!(
            classify_site_error(&ureq::Error::Io(std::io::Error::from(
                std::io::ErrorKind::ConnectionRefused
            ))),
            "connection"
        );
        assert_eq!(
            classify_site_error(&ureq::Error::Io(std::io::Error::from(
                std::io::ErrorKind::ConnectionReset
            ))),
            "connection"
        );
        assert_eq!(
            classify_site_error(&ureq::Error::Io(std::io::Error::other(
                "temporary failure in name resolution"
            ))),
            "dns"
        );
        assert_eq!(
            classify_site_error(&ureq::Error::ConnectProxyFailed("proxy denied".into())),
            "proxy"
        );
    }
}
