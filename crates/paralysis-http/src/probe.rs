//! Measures the connection phases reqwest does not report: DNS lookup, TCP connect
//! and TLS handshake.
//!
//! Three hooks feed one [`Probe`] per request:
//!
//! - a DNS resolver ([`TimedResolver`]) times the lookup and keeps the addresses;
//! - a connector layer ([`ConnectLayer`]) marks when a new connection was asked for and
//!   when it was ready (TCP, plus TLS for https);
//! - a rustls session store ([`HandshakeClock`]) marks when the TLS handshake started.
//!   rustls asks the store for a resumption ticket while building the ClientHello,
//!   which happens the moment the TCP connection is up, so that is also when TCP ended.
//!
//! The client is shared, so the hooks find the probe of the request they work for
//! through a tokio task-local that [`HttpClient::send`](crate::HttpClient::send) sets.
//! hyper polls the connect future inside the request's own task. The one exception is
//! a connect that loses the race to an idle pooled connection: hyper finishes it in the
//! background, outside the task-local, and it records nothing.

use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Instant;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use rustls::client::{ClientSessionMemoryCache, ClientSessionStore, Tls12ClientSessionValue, Tls13ClientSessionValue};
use rustls::pki_types::ServerName;
use rustls::NamedGroup;

use crate::response::{Span, Timing};

tokio::task_local! {
    static CURRENT: Arc<Mutex<Probe>>;
}

/// Run `future` with `probe` as the probe the hooks record into.
pub(crate) async fn scope<F: Future>(probe: Arc<Mutex<Probe>>, future: F) -> F::Output {
    CURRENT.scope(probe, future).await
}

fn record(f: impl FnOnce(&mut Probe)) {
    // Outside a request's task (a background connect) there is nothing to record into.
    let _ = CURRENT.try_with(|probe| f(&mut probe.lock().unwrap_or_else(|e| e.into_inner())));
}

/// What happened while one hop got its connection. Reset before every hop.
#[derive(Debug, Default)]
pub(crate) struct Probe {
    /// The connector was asked for a new connection.
    connect_start: Option<Instant>,
    dns: Option<(Instant, Instant)>,
    resolved: Vec<IpAddr>,
    tls_start: Option<Instant>,
    /// The connection (TLS included) was ready.
    connect_end: Option<Instant>,
}

/// One hop's connection phases, as offsets from the request's start.
pub(crate) struct Phases {
    pub resolved: Vec<IpAddr>,
    pub reused: bool,
    pub dns: Option<Span>,
    pub connect: Option<Span>,
    pub tls: Option<Span>,
}

impl Probe {
    pub fn reset(&mut self) {
        *self = Probe::default();
    }

    /// The phases of the hop that just got its response headers. `https` says whether a
    /// TLS handshake belongs in the connection time.
    pub fn phases(&mut self, origin: Instant, https: bool) -> Phases {
        let probe = std::mem::take(self);
        let span = |start: Instant, end: Instant| Span {
            start: start.saturating_duration_since(origin),
            end: end.saturating_duration_since(origin),
        };
        let (Some(start), Some(end)) = (probe.connect_start, probe.connect_end) else {
            // No new connection finished for this hop: it went over a pooled one.
            return Phases { resolved: Vec::new(), reused: true, dns: None, connect: None, tls: None };
        };
        // An IP literal skips the resolver, so TCP starts when the connector does.
        let tcp_start = probe.dns.map_or(start, |(_, done)| done);
        let (tcp_end, tls) = match probe.tls_start {
            Some(tls_start) if https => (tls_start, Some(span(tls_start, end))),
            _ => (end, None),
        };
        Phases {
            resolved: probe.resolved,
            reused: false,
            dns: probe.dns.map(|(a, b)| span(a, b)),
            connect: Some(span(tcp_start, tcp_end)),
            tls,
        }
    }
}

impl Phases {
    pub fn timing(&self, start: std::time::Duration, headers: std::time::Duration) -> Timing {
        Timing {
            start,
            dns: self.dns,
            connect: self.connect,
            tls: self.tls,
            reused_connection: self.reused,
            headers,
            total: headers,
        }
    }
}

/// Resolves names with the system resolver (as reqwest's default does) and times it.
pub(crate) struct TimedResolver;

impl Resolve for TimedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let start = Instant::now();
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            let end = Instant::now();
            record(|probe| {
                probe.dns = Some((start, end));
                probe.resolved = addrs.iter().map(SocketAddr::ip).collect();
            });
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

/// Wraps reqwest's connector to mark when a connection was asked for and was ready.
#[derive(Clone)]
pub(crate) struct ConnectLayer;

impl<S> tower_layer::Layer<S> for ConnectLayer {
    type Service = TimedConnect<S>;

    fn layer(&self, inner: S) -> Self::Service {
        TimedConnect(inner)
    }
}

#[derive(Clone)]
pub(crate) struct TimedConnect<S>(S);

impl<S, R> tower_service::Service<R> for TimedConnect<S>
where
    S: tower_service::Service<R>,
    S::Future: Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<S::Response, S::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.0.poll_ready(cx)
    }

    fn call(&mut self, request: R) -> Self::Future {
        // A retry on a fresh connection starts over, so the phases describe the
        // connection that was used.
        record(|probe| {
            probe.reset();
            probe.connect_start = Some(Instant::now());
        });
        let connecting = self.0.call(request);
        Box::pin(async move {
            let result = connecting.await;
            if result.is_ok() {
                record(|probe| probe.connect_end = Some(Instant::now()));
            }
            result
        })
    }
}

/// rustls' default session cache, plus a mark when a handshake starts.
#[derive(Debug)]
pub(crate) struct HandshakeClock(ClientSessionMemoryCache);

impl HandshakeClock {
    pub fn new() -> Self {
        // The size rustls uses for its own default.
        Self(ClientSessionMemoryCache::new(256))
    }

    fn mark() {
        record(|probe| {
            probe.tls_start.get_or_insert_with(Instant::now);
        });
    }
}

impl ClientSessionStore for HandshakeClock {
    fn set_kx_hint(&self, server_name: ServerName<'static>, group: NamedGroup) {
        self.0.set_kx_hint(server_name, group);
    }

    fn kx_hint(&self, server_name: &ServerName<'_>) -> Option<NamedGroup> {
        Self::mark();
        self.0.kx_hint(server_name)
    }

    fn set_tls12_session(&self, server_name: ServerName<'static>, value: Tls12ClientSessionValue) {
        self.0.set_tls12_session(server_name, value);
    }

    fn tls12_session(&self, server_name: &ServerName<'_>) -> Option<Tls12ClientSessionValue> {
        Self::mark();
        self.0.tls12_session(server_name)
    }

    fn remove_tls12_session(&self, server_name: &ServerName<'static>) {
        self.0.remove_tls12_session(server_name);
    }

    fn insert_tls13_ticket(&self, server_name: ServerName<'static>, value: Tls13ClientSessionValue) {
        self.0.insert_tls13_ticket(server_name, value);
    }

    fn take_tls13_ticket(&self, server_name: &ServerName<'static>) -> Option<Tls13ClientSessionValue> {
        Self::mark();
        self.0.take_tls13_ticket(server_name)
    }
}
