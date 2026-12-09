use std::sync::{Arc, Mutex};
use std::time::Instant;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION, CONTENT_TYPE, COOKIE, LOCATION};
use reqwest::{redirect, Method, StatusCode, Url};

use crate::probe::{self, ConnectLayer, Probe, TimedResolver};
use crate::{tls, Body, Error, Headers, HttpRequest, HttpResponse, RedirectHop};

const USER_AGENT: &str = concat!("paralysis/", env!("CARGO_PKG_VERSION"));

/// Sends [`HttpRequest`]s. Cheap to clone; clones share connection pools.
///
/// Redirects are followed here rather than by reqwest, so every hop is recorded and
/// `follow_redirects`/`max_redirects` can differ per request. The DNS lookup, TCP
/// connect and TLS handshake of every hop are timed through hooks in the resolver,
/// connector and TLS session store (see the `probe` module).
#[derive(Clone)]
pub struct HttpClient {
    verified: reqwest::Client,
    /// Used for requests with `verify_tls: false`.
    unverified: reqwest::Client,
}

impl HttpClient {
    pub fn new() -> Result<Self, Error> {
        Ok(Self { verified: build(true)?, unverified: build(false)? })
    }

    /// Send the request and read the whole response.
    pub async fn send(&self, request: &HttpRequest) -> Result<HttpResponse, Error> {
        let probe = Arc::new(Mutex::new(Probe::default()));
        let send = probe::scope(probe.clone(), self.send_inner(request, &probe));
        match request.options.timeout {
            Some(limit) => tokio::time::timeout(limit, send).await.unwrap_or(Err(Error::Timeout)),
            None => send.await,
        }
    }

    async fn send_inner(&self, request: &HttpRequest, probe: &Mutex<Probe>) -> Result<HttpResponse, Error> {
        let lock = || probe.lock().unwrap_or_else(|e| e.into_inner());
        let client = if request.options.verify_tls { &self.verified } else { &self.unverified };
        let mut method = parse_method(&request.method)?;
        let mut url = parse_url(&request.url, &request.query)?;
        let mut headers = header_map(&request.headers)?;
        let mut body = request.body.clone();
        if let Body::Bytes { content_type: Some(content_type), .. } = &body {
            if !headers.contains_key(CONTENT_TYPE) {
                let value = HeaderValue::from_str(content_type).map_err(|err| Error::InvalidHeader {
                    name: CONTENT_TYPE.to_string(),
                    reason: err.to_string(),
                })?;
                headers.insert(CONTENT_TYPE, value);
            }
        }

        let start = Instant::now();
        let mut redirects = Vec::new();
        loop {
            let mut builder = client.request(method.clone(), url.clone()).headers(headers.clone());
            if let Body::Bytes { data, .. } = &body {
                builder = builder.body(data.clone());
            }
            let hop_start = start.elapsed();
            lock().reset();
            let response = builder.send().await?;
            let headers_at = start.elapsed();
            let phases = lock().phases(start, url.scheme() == "https");
            let timing = phases.timing(hop_start, headers_at);
            let status = response.status();

            if request.options.follow_redirects && is_followed_redirect(status) {
                if redirects.len() >= request.options.max_redirects {
                    return Err(Error::TooManyRedirects { max: request.options.max_redirects });
                }
                let next = redirect_target(&url, response.headers())?;
                redirects.push(RedirectHop {
                    method: method.to_string(),
                    url: url.to_string(),
                    status: status.as_u16(),
                    headers: header_pairs(response.headers()),
                    remote_addr: response.remote_addr(),
                    resolved: phases.resolved,
                    timing,
                });

                // 303 always becomes GET; 301/302 turn a POST into GET as browsers do.
                // 307/308 repeat the request unchanged.
                let to_get = (status == StatusCode::SEE_OTHER && method != Method::HEAD)
                    || (matches!(status, StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND)
                        && method == Method::POST);
                if to_get {
                    method = Method::GET;
                    body = Body::None;
                    headers.remove(CONTENT_TYPE);
                    headers.remove(reqwest::header::CONTENT_LENGTH);
                }
                if url.origin() != next.origin() {
                    headers.remove(AUTHORIZATION);
                    headers.remove(COOKIE);
                }
                url = next;
                continue;
            }

            let version = format!("{:?}", response.version());
            let remote_addr = response.remote_addr();
            let response_headers = header_pairs(response.headers());
            let body = response.bytes().await?.to_vec();
            return Ok(HttpResponse {
                status: status.as_u16(),
                reason: status.canonical_reason(),
                version,
                url: url.to_string(),
                method: method.to_string(),
                headers: response_headers,
                body,
                remote_addr,
                resolved: phases.resolved,
                redirects,
                timing: crate::Timing { total: start.elapsed(), ..timing },
            });
        }
    }
}

fn build(verify_tls: bool) -> Result<reqwest::Client, Error> {
    let tls = tls::config(verify_tls).map_err(|err| Error::Setup(format!("TLS: {err}")))?;
    reqwest::Client::builder()
        .redirect(redirect::Policy::none())
        .user_agent(USER_AGENT)
        .tls_backend_preconfigured(tls)
        .dns_resolver(Arc::new(TimedResolver))
        .connector_layer(ConnectLayer)
        .build()
        .map_err(Error::Transport)
}

fn parse_method(method: &str) -> Result<Method, Error> {
    Method::from_bytes(method.trim().as_bytes()).map_err(|_| Error::InvalidMethod(method.to_string()))
}

fn parse_url(raw: &str, query: &[(String, String)]) -> Result<Url, Error> {
    let invalid = |reason: String| Error::InvalidUrl { url: raw.to_string(), reason };
    let mut url = Url::parse(raw.trim()).map_err(|err| invalid(err.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid(format!("unsupported scheme `{}`", url.scheme())));
    }
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    Ok(url)
}

fn header_map(headers: &Headers) -> Result<HeaderMap, Error> {
    let mut map = HeaderMap::with_capacity(headers.len());
    for (name, value) in headers {
        let invalid = |reason: String| Error::InvalidHeader { name: name.clone(), reason };
        let name = HeaderName::from_bytes(name.trim().as_bytes()).map_err(|err| invalid(err.to_string()))?;
        let value = HeaderValue::from_str(value).map_err(|err| invalid(err.to_string()))?;
        map.append(name, value);
    }
    Ok(map)
}

fn header_pairs(headers: &HeaderMap) -> Headers {
    headers
        .iter()
        .map(|(name, value)| (name.to_string(), String::from_utf8_lossy(value.as_bytes()).into_owned()))
        .collect()
}

fn is_followed_redirect(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
    )
}

fn redirect_target(current: &Url, headers: &HeaderMap) -> Result<Url, Error> {
    let location = headers.get(LOCATION).and_then(|value| value.to_str().ok());
    let invalid = || Error::InvalidRedirect {
        from: current.to_string(),
        location: location.map(str::to_string),
    };
    let next = current.join(location.ok_or_else(invalid)?).map_err(|_| invalid())?;
    if !matches!(next.scheme(), "http" | "https") {
        return Err(invalid());
    }
    Ok(next)
}
