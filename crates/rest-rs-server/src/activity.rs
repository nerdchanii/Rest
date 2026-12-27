use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_util::Stream;
use rest_rs_error::Result;
use tokio::time::Instant;

/// What one connection is doing, so that it can be closed when it does
/// nothing: HTTP/2 multiplexes requests, so the socket-level timeouts
/// cannot see one stalled response or a connection that never asks for
/// anything.
pub(crate) struct Activity {
    started: Instant,
    /// Requests being handled plus response bodies not yet sent in full.
    open: AtomicUsize,
    /// When `open` last changed, in milliseconds after `started`.
    changed: AtomicU64,
    /// Buffered HTTP/2 bodies in flight: for each, when it last made
    /// progress (milliseconds after `started`), or `u64::MAX` once done.
    bodies: Mutex<Vec<Arc<AtomicU64>>>,
    /// An HTTP/1 request was seen. Between such requests the connection is
    /// timed by `header_read_timeout`, and while one is answered by
    /// `write_timeout`, so the idle rule is left to HTTP/2.
    http1: AtomicBool,
}

impl Activity {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            started: Instant::now(),
            open: Default::default(),
            changed: Default::default(),
            bodies: Default::default(),
            http1: Default::default(),
        })
    }

    /// The connection speaks HTTP/1.
    pub(crate) fn seen_http1(&self) {
        self.http1.store(true, Relaxed);
    }

    fn now(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    /// Counts as open until the returned value is dropped.
    pub(crate) fn open(self: &Arc<Self>) -> Open {
        self.open.fetch_add(1, Relaxed);
        self.changed.store(self.now(), Relaxed);
        Open(self.clone())
    }

    /// Why the connection should be closed, if it should.
    pub(crate) fn verdict(
        &self,
        write_timeout: Duration,
        idle_timeout: Duration,
    ) -> Option<&'static str> {
        let now = self.now();
        let mut bodies = self
            .bodies
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        bodies.retain(|body| body.load(Relaxed) != u64::MAX);
        let limit = write_timeout.as_millis() as u64;
        if bodies
            .iter()
            .any(|body| now.saturating_sub(body.load(Relaxed)) >= limit)
        {
            return Some("the client stopped reading a response");
        }
        let idle = now.saturating_sub(self.changed.load(Relaxed));
        if !self.http1.load(Relaxed)
            && self.open.load(Relaxed) == 0
            && idle >= idle_timeout.as_millis() as u64
        {
            return Some("the connection was idle");
        }
        None
    }
}

/// Counts as one open request or body for as long as it lives.
pub(crate) struct Open(Arc<Activity>);

impl Drop for Open {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, Relaxed);
        self.0.changed.store(self.0.now(), Relaxed);
    }
}

/// A buffered HTTP/2 response, handed over in pieces so that it shows
/// whether the client is taking it: with flow control a client can leave
/// a whole response waiting in memory without the socket ever filling up.
pub(crate) struct Chunks {
    bytes: Bytes,
    activity: Arc<Activity>,
    progress: Arc<AtomicU64>,
    _open: Open,
}

impl Chunks {
    const SIZE: usize = 64 * 1024;

    pub(crate) fn new(bytes: Bytes, activity: &Arc<Activity>) -> Self {
        let progress = Arc::new(AtomicU64::new(activity.now()));
        activity
            .bodies
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(progress.clone());
        Self {
            bytes,
            activity: activity.clone(),
            progress,
            _open: activity.open(),
        }
    }
}

impl Drop for Chunks {
    fn drop(&mut self) {
        self.progress.store(u64::MAX, Relaxed);
    }
}

impl Stream for Chunks {
    type Item = Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.bytes.is_empty() {
            self.progress.store(u64::MAX, Relaxed);
            return Poll::Ready(None);
        }
        self.progress.store(self.activity.now(), Relaxed);
        let size = self.bytes.len().min(Self::SIZE);
        Poll::Ready(Some(Ok(self.bytes.split_to(size))))
    }
}
