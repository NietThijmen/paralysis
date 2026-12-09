//! Sends requests to a tiny HTTP/1.1 server on localhost.

use std::time::Duration;

use paralysis_http::{Body, Error, HttpClient, HttpRequest, RequestOptions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Serve one canned response per connection, chosen by the request line.
/// Every response closes the connection, so each request is a new accept.
async fn serve(route: fn(&str) -> String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut buf = vec![0; 8192];
                let n = socket.read(&mut buf).await.unwrap();
                let request = String::from_utf8_lossy(&buf[..n]).into_owned();
                let response = route(&request);
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    format!("http://{addr}")
}

fn reply(status: &str, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[tokio::test]
async fn sends_and_reads_a_response() {
    let base = serve(|req| {
        let echo = req.lines().next().unwrap_or_default().to_string();
        let has_header = req.to_ascii_lowercase().contains("x-test: yes");
        let has_body = req.ends_with("{\"a\":1}");
        reply("201 Created", "Content-Type: text/plain\r\n", &format!("{echo}|{has_header}|{has_body}"))
    })
    .await;

    let request = HttpRequest::new("POST", format!("{base}/users"))
        .query("notify", "true")
        .header("X-Test", "yes")
        .body(Body::json("{\"a\":1}"));
    let response = HttpClient::new().unwrap().send(&request).await.unwrap();

    assert_eq!(response.status, 201);
    assert_eq!(response.reason, Some("Created"));
    assert_eq!(response.header("content-type"), Some("text/plain"));
    assert_eq!(response.text(), "POST /users?notify=true HTTP/1.1|true|true");
    assert!(response.redirects.is_empty());
    assert!(response.timing.total >= response.timing.headers);
}

#[tokio::test]
async fn follows_and_records_redirects() {
    let base = serve(|req| {
        if req.starts_with("POST /old") {
            reply("303 See Other", "Location: /new\r\n", "")
        } else if req.starts_with("GET /new") {
            reply("200 OK", "", "arrived")
        } else {
            reply("400 Bad Request", "", req)
        }
    })
    .await;

    let request = HttpRequest::new("POST", format!("{base}/old")).body(Body::text("x"));
    let response = HttpClient::new().unwrap().send(&request).await.unwrap();

    assert_eq!(response.status, 200);
    assert_eq!(response.text(), "arrived");
    assert_eq!(response.method, "GET");
    assert!(response.url.ends_with("/new"));
    assert_eq!(response.redirects.len(), 1);
    assert_eq!(response.redirects[0].status, 303);
    assert_eq!(response.redirects[0].method, "POST");

    // Both hops sit on one time axis, each on its own connection (the server closes).
    let (first, last) = (response.redirects[0].timing, response.timing);
    assert!(first.start < first.connect.unwrap().start);
    assert!(last.start >= first.headers);
    assert!(last.connect.unwrap().start >= last.start);
    assert!(response.redirects[0].remote_addr.is_some());
}

#[tokio::test]
async fn can_leave_redirects_alone() {
    let base = serve(|_| reply("302 Found", "Location: /elsewhere\r\n", "")).await;
    let request = HttpRequest::new("GET", base).options(RequestOptions {
        follow_redirects: false,
        ..Default::default()
    });
    let response = HttpClient::new().unwrap().send(&request).await.unwrap();
    assert_eq!(response.status, 302);
    assert_eq!(response.header("location"), Some("/elsewhere"));
}

#[tokio::test]
async fn stops_redirect_loops() {
    let base = serve(|_| reply("302 Found", "Location: /\r\n", "")).await;
    let request = HttpRequest::new("GET", base).options(RequestOptions {
        max_redirects: 3,
        ..Default::default()
    });
    let err = HttpClient::new().unwrap().send(&request).await.unwrap_err();
    assert!(matches!(err, Error::TooManyRedirects { max: 3 }), "{err}");
}

#[tokio::test]
async fn times_out() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    // Accept and never answer.
    tokio::spawn(async move {
        let _held = listener.accept().await;
        tokio::time::sleep(Duration::from_secs(60)).await;
    });
    let request = HttpRequest::new("GET", format!("http://{addr}/")).options(RequestOptions {
        timeout: Some(Duration::from_millis(200)),
        ..Default::default()
    });
    let err = HttpClient::new().unwrap().send(&request).await.unwrap_err();
    assert!(matches!(err, Error::Timeout), "{err}");
}

#[tokio::test]
async fn rejects_bad_input() {
    let client = HttpClient::new().unwrap();
    let err = client.send(&HttpRequest::new("GET", "/relative")).await.unwrap_err();
    assert!(matches!(err, Error::InvalidUrl { .. }));
    let err = client.send(&HttpRequest::new("GET", "ftp://x")).await.unwrap_err();
    assert!(matches!(err, Error::InvalidUrl { .. }));
    let err = client.send(&HttpRequest::new("BAD VERB", "http://x")).await.unwrap_err();
    assert!(matches!(err, Error::InvalidMethod(_)));
}

#[tokio::test]
async fn times_the_connection_phases() {
    let base = serve(|_| reply("200 OK", "", "ok")).await;
    let client = HttpClient::new().unwrap();

    // An IP address needs no lookup; plain http has no TLS.
    let response = client.send(&HttpRequest::new("GET", &base)).await.unwrap();
    let timing = response.timing;
    assert!(!timing.reused_connection);
    assert_eq!(timing.dns, None);
    assert_eq!(timing.tls, None);
    assert!(response.resolved.is_empty());
    let connect = timing.connect.expect("a new connection was opened");
    assert!(connect.start <= connect.end && connect.end <= timing.headers);
    assert_eq!(timing.connected(), connect.end);
    assert!(timing.headers <= timing.total);

    // A name is looked up first, and the TCP connect starts when the lookup ends.
    let by_name = base.replace("127.0.0.1", "localhost");
    let response = client.send(&HttpRequest::new("GET", by_name)).await.unwrap();
    let dns = response.timing.dns.expect("localhost was looked up");
    assert!(response.resolved.iter().any(|ip| ip.is_loopback()), "{:?}", response.resolved);
    assert_eq!(response.timing.connect.unwrap().start, dns.end);
}

#[tokio::test]
async fn notices_a_reused_connection() {
    // A keep-alive server: answers every request on a connection until it closes.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut buf = vec![0; 8192];
                while let Ok(n) = socket.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let reply = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
                    if socket.write_all(reply.as_bytes()).await.is_err() {
                        break;
                    }
                }
            });
        }
    });

    let client = HttpClient::new().unwrap();
    let request = HttpRequest::new("GET", format!("http://{addr}/"));
    let first = client.send(&request).await.unwrap();
    assert!(!first.timing.reused_connection);
    let second = client.send(&request).await.unwrap();
    assert!(second.timing.reused_connection, "{:?}", second.timing);
    assert_eq!(second.timing.connect, None);
    assert_eq!(second.timing.connected(), second.timing.start);
}

/// Real TLS against the internet: `cargo test -p paralysis-http -- --ignored`.
#[tokio::test]
#[ignore = "needs the network"]
async fn times_a_tls_handshake() {
    let response = HttpClient::new().unwrap().send(&HttpRequest::new("GET", "https://example.com/")).await.unwrap();
    let timing = response.timing;
    let (dns, connect, tls) = (timing.dns.unwrap(), timing.connect.unwrap(), timing.tls.unwrap());
    assert!(dns.end <= connect.start && connect.end <= tls.start && tls.end <= timing.headers, "{timing:?}");
    assert!(tls.duration() > Duration::ZERO);
}
