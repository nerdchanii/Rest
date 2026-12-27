use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_util::Stream;
use rest_rs_error::{Error, Result};
use rest_rs_http_types::BodyStream;
use tokio::time::{sleep, Instant};

/// A response stream that is given up on when nobody takes its chunks.
///
/// [`WriteTimeout`](crate::write_timeout::WriteTimeout) sees a full socket. HTTP/2 can stall one stream with
/// its own flow control while the socket stays writable, so each stream
/// is watched as well: once a chunk has been handed over, the next one
/// must be asked for within `timeout`. Time spent waiting for the
/// producer (an idle event stream) does not count.
pub(crate) struct Watched {
    shared: Arc<Mutex<WatchedState>>,
    watchdog: tokio::task::JoinHandle<()>,
}

struct WatchedState {
    stream: Option<BodyStream>,
    /// When the last chunk was handed over, until the next one is asked for.
    handed_over: Option<Instant>,
}

impl Watched {
    pub(crate) fn new(stream: BodyStream, timeout: Duration) -> Self {
        let shared = Arc::new(Mutex::new(WatchedState {
            stream: Some(stream),
            handed_over: None,
        }));
        let state = Arc::downgrade(&shared);
        let watchdog = tokio::spawn(async move {
            let tick = (timeout / 4).max(Duration::from_millis(10));
            loop {
                sleep(tick).await;
                let Some(state) = state.upgrade() else { return };
                let mut state = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if state.stream.is_none() {
                    return;
                }
                if state.handed_over.is_some_and(|at| at.elapsed() >= timeout) {
                    tracing::debug!(
                        "the client stopped reading a response stream; giving up on it"
                    );
                    // Dropping the stream tells its producer to stop.
                    state.stream = None;
                    return;
                }
            }
        });
        Self { shared, watchdog }
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.watchdog.abort();
    }
}

impl Stream for Watched {
    type Item = Result<Bytes>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let mut state = self
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.handed_over = None;
        let Some(stream) = state.stream.as_mut() else {
            return Poll::Ready(Some(Err(Error::unavailable("the client stopped reading"))));
        };
        let next = stream.as_mut().poll_next(cx);
        match &next {
            Poll::Ready(Some(Ok(_))) => state.handed_over = Some(Instant::now()),
            Poll::Ready(_) => state.stream = None,
            Poll::Pending => {}
        }
        next
    }
}
