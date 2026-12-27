//! Streaming response bodies.
//!
//! ```
//! use rest_rs_http::{stream, Request, Response};
//!
//! async fn export(_req: Request) -> Response {
//!     let (sender, body) = stream::channel(16);
//!     tokio::spawn(async move {
//!         for row in 0..1000 {
//!             // `send` fails once the client has gone away: stop working.
//!             if sender.send(format!("row {row}\n")).await.is_err() {
//!                 break;
//!             }
//!         }
//!     });
//!     Response::stream(body)
//! }
//! ```
//!
//! The channel is bounded: `send` waits while the client is slower than the
//! producer, so memory use stays flat however large the response is.

use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use futures_util::Stream;
use tokio::sync::mpsc;

use rest_rs_error::{Error, Result};

/// A sender and the body stream it feeds. `capacity` is how many chunks may
/// wait unsent before [`Sender::send`] starts waiting.
pub fn channel(capacity: usize) -> (Sender, Body) {
    let (sender, receiver) = mpsc::channel(capacity.max(1));
    (Sender { sender }, Body { receiver })
}

/// The producing half of [`channel`]. Dropping it ends the response body.
#[derive(Clone)]
pub struct Sender {
    sender: mpsc::Sender<Result<Bytes>>,
}

/// The client is no longer reading the response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disconnected;

impl Sender {
    /// Send one chunk, waiting if the client is behind.
    pub async fn send(&self, chunk: impl Into<Bytes>) -> std::result::Result<(), Disconnected> {
        self.sender
            .send(Ok(chunk.into()))
            .await
            .map_err(|_| Disconnected)
    }

    /// Abort the response: the connection is closed so the client can tell
    /// the body is incomplete. `error` is logged, not sent.
    pub async fn fail(self, error: impl Into<Error>) {
        let _ = self.sender.send(Err(error.into())).await;
    }

    /// Completes when the client has gone away.
    pub async fn closed(&self) {
        self.sender.closed().await;
    }
}

/// The consuming half of [`channel`]: pass it to [`crate::Response::stream`].
pub struct Body {
    receiver: mpsc::Receiver<Result<Bytes>>,
}

impl Stream for Body {
    type Item = Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.receiver.poll_recv(cx)
    }
}
