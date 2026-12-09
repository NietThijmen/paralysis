//! The bridge between GPUI and the tokio runtime that the HTTP layer needs.
//!
//! GPUI runs its own executors and knows nothing about tokio, while reqwest only works
//! inside a tokio runtime. The UI owns one small multi-threaded runtime, stored as a
//! global, and spawns network work on it. A tokio `JoinHandle` is an ordinary future,
//! so a GPUI task can await it and update entities with the result; the UI thread
//! never blocks on the network.

use std::future::Future;

use gpui::{App, Global};
use paralysis_http::HttpClient;
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;

pub struct Network {
    runtime: Runtime,
    client: HttpClient,
}

impl Global for Network {}

impl Network {
    pub fn get(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    /// The shared client. Clones share connection pools.
    pub fn client(&self) -> HttpClient {
        self.client.clone()
    }

    /// Run `future` on the tokio runtime. Abort the handle to cancel it.
    pub fn spawn<F>(&self, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.runtime.spawn(future)
    }
}

pub(crate) fn init(cx: &mut App) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("paralysis-net")
        .enable_all()
        .build()
        .expect("failed to start the tokio runtime");
    // reqwest builds its TLS and DNS state at construction time; doing it inside the
    // runtime keeps any spawned background work on the right executor.
    let client = runtime
        .block_on(async { HttpClient::new() })
        .expect("failed to build the HTTP client");
    cx.set_global(Network { runtime, client });
}
