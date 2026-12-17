use super::*;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Instant;
use Reply::*;

enum Reply {
    Stall,
    StallBody,
    Nonce(char),
    Status(u16),
    Invalid,
}

// Only these loopback fixtures allow HTTP. No OS keychain, real account or OSS.
fn exercise(script: Vec<Reply>, method: Method) -> (Result<(), String>, Vec<String>, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let server = thread::spawn(move || {
        let mut requests = Vec::new();
        let mut stalled = Vec::new();
        for reply in script {
            let start = Instant::now();
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(start.elapsed() < Duration::from_secs(5), "missing request");
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(e) => panic!("{e}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut headers = String::new();
            let mut reader = BufReader::new(&socket);
            while !headers.ends_with("\r\n\r\n") {
                assert!(reader.read_line(&mut headers).unwrap() > 0);
            }
            requests.push(headers.to_ascii_lowercase());
            let (status, body) = match reply {
                Stall | StallBody => {
                    if matches!(reply, StallBody) {
                        socket
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 80\r\n\r\n{")
                            .unwrap();
                    }
                    stalled.push(socket);
                    continue;
                }
                Nonce(c) => (
                    200,
                    serde_json::json!({"nonce":c.to_string().repeat(64)}).to_string(),
                ),
                Status(s) => (s, String::new()),
                Invalid => (200, r#"{"nonce":"invalid"}"#.into()),
            };
            write!(
                socket,
                "HTTP/1.1 {status} Test\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
        // Keep the final unresponsive socket open until the client times out.
        if !stalled.is_empty() {
            thread::sleep(Duration::from_millis(350));
        }
        requests
    });
    let root = tempfile::tempdir().unwrap();
    let result = tauri::async_runtime::block_on(diagnostics::operation(
        Some(root.path().to_owned()),
        "cloudcli",
        "install",
        async {
            let transport = Transport {
                client: Client::builder().no_proxy().build().unwrap(),
                origin,
                timeout: Duration::from_millis(250),
                backoff: Duration::from_millis(1),
            };
            let key = Ed25519KeyPair::from_seed_unchecked(&[42; 32]).unwrap();
            let path = if method == Method::POST {
                "/activations"
            } else {
                "/me"
            };
            transport
                .signed(
                    "private-test-token",
                    &key,
                    method,
                    &format!("{BASE}{path}"),
                    vec![],
                )
                .await
                .map(|_| ())
        },
    ));
    let requests = server.join().unwrap();
    let log = diagnostics::read_range(root.path(), Some("cloudcli"), "hour")
        .unwrap()
        .text;
    assert!(
        !log.contains("private-test-token")
            && !log.contains(&"a".repeat(64))
            && !log.contains("127.0.0.1")
    );
    (result, requests, log)
}

#[test]
fn timeout_and_stalled_body_recover_without_poisoning_outcome() {
    assert_eq!(TIMEOUT, Duration::from_secs(30));
    let (result, requests, log) =
        exercise(vec![Stall, StallBody, Nonce('a'), Status(200)], Method::GET);
    result.unwrap();
    assert_eq!(requests.len(), 4);
    assert_eq!(log.matches("http-retry").count(), 2);
    assert!(log.contains("outcome=completed"));
}

#[test]
fn timeout_stops_after_three_retries_and_never_becomes_authorization() {
    let (result, _, log) = exercise(vec![Stall, Stall, Stall, Stall], Method::GET);
    assert!(result.unwrap_err().contains("超时"));
    assert_eq!(log.matches("http-retry").count(), 3);
    assert!(log.contains("outcome=ETIMEDOUT") && !log.contains("AUTHORIZATION"));
}

#[test]
fn denied_and_malformed_responses_are_terminal() {
    for script in [
        vec![Status(401)],
        vec![Status(403)],
        vec![Nonce('a'), Status(403)],
    ] {
        let (result, _, log) = exercise(script, Method::GET);
        assert!(!temporary(&result.unwrap_err()));
        assert!(log.contains("outcome=AUTHORIZATION") && !log.contains("http-retry"));
    }
    let (result, _, log) = exercise(vec![Invalid], Method::GET);
    assert_eq!(result.unwrap_err(), INVALID);
    assert!(!log.contains("http-retry"));
}

#[test]
fn signed_get_renews_proof_and_activation_is_never_replayed() {
    let (result, req, log) = exercise(
        vec![
            Status(502),
            Nonce('a'),
            Status(503),
            Nonce('b'),
            Status(200),
        ],
        Method::GET,
    );
    result.unwrap();
    assert!(req[2].contains(&format!("x-distribution-nonce: {}", "a".repeat(64))));
    assert!(req[4].contains(&format!("x-distribution-nonce: {}", "b".repeat(64))));
    assert_eq!(log.matches("http-retry").count(), 2);
    let (result, _, log) = exercise(vec![Nonce('a'), Status(503)], Method::POST);
    assert!(temporary(&result.unwrap_err()));
    assert!(log.contains("outcome=SERVICE_UNAVAILABLE") && !log.contains("http-retry"));
}
