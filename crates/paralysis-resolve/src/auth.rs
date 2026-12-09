//! The auth kinds that need a round trip: Digest (answer a 401 challenge) and
//! OAuth 2 (fetch a token first).

use std::time::{SystemTime, UNIX_EPOCH};

use md5::Md5;
use paralysis_http::{Body, HttpRequest, HttpResponse};
use paralysis_workspace::{CachedToken, OAuthGrant};
use sha2::{Digest as _, Sha256};

use crate::body::encode_form;

/// Credentials for HTTP Digest, resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DigestCredentials {
    pub username: String,
    pub password: String,
}

/// An OAuth 2 token request, resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OAuthPlan {
    pub grant: OAuthGrant,
    pub token_url: String,
    pub client_id: String,
    pub client_secret: String,
    pub scope: String,
    pub username: String,
    pub password: String,
}

impl OAuthPlan {
    /// The key a fetched token is cached under in `local/state.yaml`.
    pub fn cache_key(&self) -> String {
        format!("{} {} {} {}", self.token_url, self.client_id, self.scope, self.username)
    }

    /// The token request: a form POST to the token URL.
    pub fn token_request(&self) -> HttpRequest {
        let mut form = vec![("grant_type".to_string(), self.grant.as_str().to_string())];
        let mut push = |name: &str, value: &str| {
            if !value.is_empty() {
                form.push((name.to_string(), value.to_string()));
            }
        };
        push("client_id", &self.client_id);
        push("client_secret", &self.client_secret);
        push("scope", &self.scope);
        if self.grant == OAuthGrant::Password {
            push("username", &self.username);
            push("password", &self.password);
        }
        HttpRequest::new("POST", self.token_url.clone())
            .header("Accept", "application/json")
            .body(Body::with_type("application/x-www-form-urlencoded", encode_form(&form).into_bytes()))
    }
}

pub(crate) fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// Whether `token` can still be used for a while.
pub fn token_is_fresh(token: &CachedToken) -> bool {
    !token.access_token.is_empty() && token.expires_at.is_none_or(|at| at > now_secs() + 30)
}

/// Read the token endpoint's answer.
pub fn parse_token_response(response: &HttpResponse) -> Result<CachedToken, String> {
    let json: serde_json::Value = serde_json::from_slice(&response.body).map_err(|_| {
        format!("the token endpoint answered {} without JSON", response.status)
    })?;
    if let Some(error) = json.get("error").and_then(|e| e.as_str()) {
        let detail = json.get("error_description").and_then(|d| d.as_str()).unwrap_or("");
        return Err(format!("the token endpoint refused: {error} {detail}").trim().to_string());
    }
    if response.status >= 400 {
        return Err(format!("the token endpoint answered {}", response.status));
    }
    let access_token = json
        .get("access_token")
        .and_then(|t| t.as_str())
        .ok_or("the token endpoint's answer has no access_token")?
        .to_string();
    let expires_at = json.get("expires_in").and_then(|e| e.as_u64()).map(|secs| now_secs() + secs);
    Ok(CachedToken { access_token, expires_at })
}

/// The parameters of a `WWW-Authenticate: Digest ...` challenge.
fn digest_params(header: &str) -> Option<Vec<(String, String)>> {
    let rest = header.trim().strip_prefix("Digest").or_else(|| header.trim().strip_prefix("digest"))?;
    let mut params = Vec::new();
    let mut chars = rest.trim().chars().peekable();
    loop {
        while chars.peek().is_some_and(|c| *c == ',' || c.is_whitespace()) {
            chars.next();
        }
        let name: String = chars.by_ref().take_while(|c| *c != '=').collect::<String>().trim().to_ascii_lowercase();
        if name.is_empty() {
            break;
        }
        let value = if chars.peek() == Some(&'"') {
            chars.next();
            let mut value = String::new();
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    '\\' => value.extend(chars.next()),
                    c => value.push(c),
                }
            }
            value
        } else {
            chars.by_ref().take_while(|c| *c != ',').collect::<String>().trim().to_string()
        };
        params.push((name, value));
    }
    Some(params)
}

/// The `Authorization` header that answers a Digest challenge, or `None` when the
/// header is not a Digest challenge this supports.
pub fn digest_authorization(
    challenge: &str,
    credentials: &DigestCredentials,
    method: &str,
    uri: &str,
    cnonce: &str,
) -> Option<String> {
    let params = digest_params(challenge)?;
    let get = |name: &str| params.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
    let realm = get("realm").unwrap_or("");
    let nonce = get("nonce")?;
    let algorithm = get("algorithm").unwrap_or("MD5");
    let hash = |text: &str| -> String {
        match algorithm.to_ascii_uppercase().trim_end_matches("-SESS") {
            "SHA-256" => hex(&Sha256::digest(text.as_bytes())),
            _ => hex(&Md5::digest(text.as_bytes())),
        }
    };
    if !matches!(algorithm.to_ascii_uppercase().as_str(), "MD5" | "MD5-SESS" | "SHA-256" | "SHA-256-SESS") {
        return None;
    }
    let qop = get("qop").and_then(|qop| qop.split(',').map(str::trim).find(|q| *q == "auth"));
    let nc = "00000001";

    let mut ha1 = hash(&format!("{}:{realm}:{}", credentials.username, credentials.password));
    if algorithm.to_ascii_uppercase().ends_with("-SESS") {
        ha1 = hash(&format!("{ha1}:{nonce}:{cnonce}"));
    }
    let ha2 = hash(&format!("{method}:{uri}"));
    let response = match qop {
        Some(qop) => hash(&format!("{ha1}:{nonce}:{nc}:{cnonce}:{qop}:{ha2}")),
        None => hash(&format!("{ha1}:{nonce}:{ha2}")),
    };

    let mut header = format!(
        "Digest username=\"{}\", realm=\"{realm}\", nonce=\"{nonce}\", uri=\"{uri}\", algorithm={algorithm}, response=\"{response}\"",
        credentials.username
    );
    if let Some(qop) = qop {
        header.push_str(&format!(", qop={qop}, nc={nc}, cnonce=\"{cnonce}\""));
    }
    if let Some(opaque) = get("opaque") {
        header.push_str(&format!(", opaque=\"{opaque}\""));
    }
    Some(header)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_matches_rfc_2617() {
        let challenge = r#"Digest realm="testrealm@host.com", qop="auth,auth-int", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", opaque="5ccc069c403ebaf9f0171e9517f40e41""#;
        let credentials = DigestCredentials { username: "Mufasa".into(), password: "Circle Of Life".into() };
        let header = digest_authorization(challenge, &credentials, "GET", "/dir/index.html", "0a4f113b").unwrap();
        assert!(header.contains("response=\"6629fae49393a05397450978507c4ef1\""), "{header}");
        assert!(header.contains("qop=auth, nc=00000001, cnonce=\"0a4f113b\""), "{header}");
        assert!(header.contains("opaque=\"5ccc069c403ebaf9f0171e9517f40e41\""), "{header}");
        assert!(digest_authorization("Basic realm=\"x\"", &credentials, "GET", "/", "c").is_none());
        assert!(digest_authorization("Digest realm=\"x\", nonce=\"n\", algorithm=SHA-512", &credentials, "GET", "/", "c").is_none());
    }

    #[test]
    fn token_requests_and_answers() {
        let plan = OAuthPlan {
            grant: OAuthGrant::Password,
            token_url: "https://auth.test/token".into(),
            client_id: "app".into(),
            client_secret: String::new(),
            scope: "read write".into(),
            username: "me".into(),
            password: "p w".into(),
        };
        let request = plan.token_request();
        let Body::Bytes { data, .. } = &request.body else { panic!() };
        assert_eq!(
            String::from_utf8_lossy(data),
            "grant_type=password&client_id=app&scope=read+write&username=me&password=p+w"
        );

        let answer = |status: u16, body: &str| HttpResponse { status, body: body.as_bytes().to_vec(), ..test_response() };
        let token = parse_token_response(&answer(200, r#"{"access_token":"t","expires_in":3600}"#)).unwrap();
        assert_eq!(token.access_token, "t");
        assert!(token_is_fresh(&token));
        assert!(!token_is_fresh(&CachedToken { access_token: "t".into(), expires_at: Some(now_secs()) }));
        assert!(parse_token_response(&answer(400, r#"{"error":"invalid_grant"}"#)).unwrap_err().contains("invalid_grant"));
        assert!(parse_token_response(&answer(500, "oops")).is_err());
    }

    fn test_response() -> HttpResponse {
        HttpResponse {
            status: 200,
            reason: None,
            version: String::new(),
            url: String::new(),
            method: "POST".into(),
            headers: Vec::new(),
            body: Vec::new(),
            remote_addr: None,
            resolved: Vec::new(),
            redirects: Vec::new(),
            timing: Default::default(),
        }
    }
}
