use super::*;

mod delay_tests;
mod outbound_and_proxy_tests;
mod real_core_tests;

/// A scripted controller checks the actual HTTP contract and request order.
pub(super) fn scripted_controller(
    steps: Vec<(&str, String, u16, String)>,
) -> (Controller, std::thread::JoinHandle<()>) {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let steps: Vec<_> = steps
        .into_iter()
        .map(|(m, p, s, b)| (m.to_owned(), p, s, b))
        .collect();
    let server = std::thread::spawn(move || {
        for (method, path, status, body) in steps {
            let deadline = std::time::Instant::now() + Duration::from_secs(8);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(e) => panic!("missing {method} {path}: {e}"),
                }
            };
            // macOS/BSD 的 accept 会让连接继承 listener 的 O_NONBLOCK，
            // 不清掉的话数据未到达时 read 立即返回 WouldBlock（Linux 会清）。
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            let mut buf = [0; 1024];
            loop {
                let n = stream.read(&mut buf).unwrap();
                assert!(n > 0);
                request.extend_from_slice(&buf[..n]);
                if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                    let length = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length: "))
                        .and_then(|s| s.parse::<usize>().ok())
                        .unwrap_or(0);
                    if request.len() >= end + 4 + length {
                        break;
                    }
                }
            }
            let request = String::from_utf8(request).unwrap();
            assert!(
                request.starts_with(&format!("{method} {path} HTTP/1.1")),
                "{request}"
            );
            assert!(request
                .to_ascii_lowercase()
                .contains("authorization: bearer test-secret"));
            if method == "PUT" {
                assert!(serde_json::from_str::<serde_json::Value>(
                    request.split("\r\n\r\n").nth(1).unwrap()
                )
                .unwrap()["name"]
                    .is_string());
            }
            write!(stream, "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    (Controller::tcp(port, "test-secret"), server)
}

#[test]
fn tcp_controller_requires_matching_bearer_secret() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    const EXPECTED: &str = "expected-controller-secret-123456";
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let expected_header = format!("authorization: bearer {EXPECTED}");

    // Serve 5 requests: wrong probe, empty probe, wrong version(), ok probe, ok version().
    let server = std::thread::spawn(move || {
        for _ in 0..5 {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            loop {
                let n = stream.read(&mut buf).unwrap();
                assert!(n > 0);
                request.extend_from_slice(&buf[..n]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let lower = String::from_utf8_lossy(&request).to_ascii_lowercase();
            let authorized = lower.lines().any(|line| line == expected_header);
            let (status, reason, body) = if authorized {
                (200, "OK", r#"{"version":"1.14.2"}"#)
            } else {
                (401, "Unauthorized", r#"{"message":"unauthorized"}"#)
            };
            write!(
                stream,
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });

    let endpoint = ControllerEndpoint::Tcp { port };
    assert!(!probe_controller_version(
        &endpoint,
        "wrong-secret",
        None,
        Duration::from_secs(2)
    ));
    assert!(!probe_controller_version(
        &endpoint,
        "",
        None,
        Duration::from_secs(2)
    ));
    let err = Controller::tcp(port, "wrong-secret").version().unwrap_err();
    assert!(err.contains("401"), "expected 401 error, got: {err}");
    assert!(probe_controller_version(
        &endpoint,
        EXPECTED,
        None,
        Duration::from_secs(2)
    ));
    assert_eq!(Controller::tcp(port, EXPECTED).version().unwrap(), "1.14.2");
    server.join().unwrap();
}
