//! Prepare and execute requests from a workspace against a tiny server on localhost:
//! scripts, extract, asserts, OAuth 2 and Digest auth.

use std::fs;

use paralysis_http::HttpClient;
use paralysis_resolve::{execute, prepare, Context, PendingAuth};
use paralysis_workspace::{TreeNode, Workspace, DIR_NAME};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn serve(route: fn(&str) -> String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut buf = vec![0; 16384];
                let n = socket.read(&mut buf).await.unwrap();
                let request = String::from_utf8_lossy(&buf[..n]).into_owned();
                let _ = socket.write_all(route(&request).as_bytes()).await;
            });
        }
    });
    format!("http://{addr}")
}

fn reply(status: &str, headers: &str, body: &str) -> String {
    format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

fn workspace(base: &str, files: &[(&str, &str)]) -> (tempfile::TempDir, Workspace) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join(DIR_NAME);
    fs::create_dir_all(root.join("requests")).unwrap();
    fs::write(root.join("config.yaml"), format!("defaults:\n  base_url: {base}\n")).unwrap();
    for (path, text) in files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let ws = Workspace::load(&root).unwrap();
    assert!(ws.problems.is_empty(), "{:?}", ws.problems);
    (temp, ws)
}

fn request<'a>(ws: &'a Workspace, id: &str) -> &'a paralysis_workspace::Request {
    match TreeNode::find(&ws.tree, id) {
        Some(TreeNode::Request(request)) => request,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn scripts_extract_and_asserts() {
    let base = serve(|req| {
        let signed = req.to_ascii_lowercase().contains("x-signature: ");
        let body = format!(r#"{{"data":{{"token":"t-1","signed":{signed}}}}}"#);
        reply("201 Created", "Content-Type: application/json\r\nSet-Cookie: sid=9; Path=/\r\n", &body)
    })
    .await;
    let (_t, ws) = workspace(
        &base,
        &[
            ("requests/_folder.yaml", "scripts:\n  pre: |\n    request.headers[\"X-Signature\"] = sha256(request.url);\n"),
            (
                "requests/login.yaml",
                r#"method: POST
url: /login
variables:
  expected: '201'
extract:
  token: body.data.token
  sid: cookies.sid
  missing: body.nope
assert:
  - status == {{ expected }}
  - body.data.signed == true
  - body.data.token == wrong
scripts:
  post: |
    test("has token", response.json.data.token == vars.get("token"));
    vars.set("seen", response.status);
"#,
            ),
        ],
    );
    let prepared = prepare(&Context::new(&ws, request(&ws, "login"))).unwrap();
    assert_eq!(prepared.pre_scripts.len(), 1);
    let executed = execute(&HttpClient::new().unwrap(), &prepared, None).await;
    let response = executed.result.as_ref().unwrap();
    assert_eq!(response.status, 201);
    assert!(executed.sent.headers.iter().any(|(n, _)| n == "X-Signature"));

    let asserts: Vec<(&str, bool)> = executed.asserts.iter().map(|a| (a.name.as_str(), a.passed)).collect();
    assert_eq!(
        asserts,
        [("status == {{ expected }}", true), ("body.data.signed == true", true), ("body.data.token == wrong", false)]
    );
    assert_eq!(executed.report.tests.len(), 1);
    assert!(executed.report.tests[0].passed, "{:?}", executed.report);
    assert_eq!(executed.report.vars["token"], "t-1");
    assert_eq!(executed.report.vars["sid"], "9");
    assert_eq!(executed.report.vars["seen"], "201");
    assert!(executed.report.logs.iter().any(|l| l.contains("missing")), "{:?}", executed.report.logs);
    assert_eq!(executed.failed_checks(), 1);
}

#[tokio::test]
async fn a_failing_pre_script_does_not_send() {
    let (_t, ws) = workspace("http://127.0.0.1:9", &[("requests/r.yaml", "url: /\nscripts:\n  pre: throw \"stop\";\n")]);
    let prepared = prepare(&Context::new(&ws, request(&ws, "r"))).unwrap();
    let executed = execute(&HttpClient::new().unwrap(), &prepared, None).await;
    let err = executed.result.unwrap_err();
    assert!(err.starts_with("Pre-request script requests/r.yaml:1"), "{err}");
}

#[tokio::test]
async fn oauth2_fetches_then_reuses_a_token() {
    let base = serve(|req| {
        if req.starts_with("POST /token") {
            assert!(req.contains("grant_type=client_credentials&client_id=app&client_secret=s"), "{req}");
            reply("200 OK", "Content-Type: application/json\r\n", r#"{"access_token":"tok","expires_in":3600}"#)
        } else if req.contains("authorization: Bearer tok") || req.contains("Authorization: Bearer tok") {
            reply("200 OK", "", "in")
        } else {
            reply("401 Unauthorized", "", "")
        }
    })
    .await;
    let (_t, ws) = workspace(
        &base,
        &[(
            "requests/me.yaml",
            &format!("url: /me\nauth:\n  type: oauth2\n  token_url: {base}/token\n  client_id: app\n  client_secret: s\n"),
        )],
    );
    let prepared = prepare(&Context::new(&ws, request(&ws, "me"))).unwrap();
    let PendingAuth::OAuth2(plan) = &prepared.auth else { panic!() };
    let client = HttpClient::new().unwrap();
    let first = execute(&client, &prepared, None).await;
    assert_eq!(first.result.as_ref().unwrap().text(), "in");
    let (key, token) = first.new_token.clone().unwrap();
    assert_eq!(key, plan.cache_key());
    assert!(first.masked.headers.iter().any(|(n, v)| n == "Authorization" && v == paralysis_resolve::MASK));

    let second = execute(&client, &prepared, Some(token)).await;
    assert_eq!(second.result.unwrap().text(), "in");
    assert!(second.new_token.is_none());
}

#[tokio::test]
async fn digest_answers_the_challenge() {
    let base = serve(|req| {
        if req.to_ascii_lowercase().contains("authorization: digest username=\"u\"") {
            reply("200 OK", "", "welcome")
        } else {
            reply("401 Unauthorized", "WWW-Authenticate: Digest realm=\"r\", nonce=\"n1\", qop=\"auth\"\r\n", "")
        }
    })
    .await;
    let (_t, ws) =
        workspace(&base, &[("requests/d.yaml", "url: /secure?x=1\nauth:\n  type: digest\n  username: u\n  password: p\n")]);
    let prepared = prepare(&Context::new(&ws, request(&ws, "d"))).unwrap();
    let executed = execute(&HttpClient::new().unwrap(), &prepared, None).await;
    assert_eq!(executed.result.unwrap().text(), "welcome");
    let auth = executed.sent.headers.iter().find(|(n, _)| n == "Authorization").unwrap();
    assert!(auth.1.contains("uri=\"/secure?x=1\""), "{}", auth.1);
}
