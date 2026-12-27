//! Server-sent events: a long-lived response that pushes events to a browser
//! `EventSource` or any other SSE client.
//!
//! ```
//! use std::time::Duration;
//! use rest_rs_http::sse::{self, Event};
//! use rest_rs_http::{Request, Response};
//!
//! async fn ticks(_req: Request) -> Response {
//!     let (events, response) = sse::channel(16);
//!     tokio::spawn(async move {
//!         let mut count = 0u64;
//!         // `send` fails once the client has disconnected: stop the task.
//!         while events.send(Event::new(count.to_string()).event("tick")).await.is_ok() {
//!             count += 1;
//!             tokio::time::sleep(Duration::from_secs(1)).await;
//!         }
//!     });
//!     response
//! }
//! ```
//!
//! A comment line is sent every 15 seconds while no event is pending, so
//! proxies do not close the idle connection.

#![forbid(unsafe_code)]

use std::fmt::Write;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_util::Stream;
use http::{header, HeaderValue};
use serde::Serialize;
use tokio::sync::mpsc;
use tokio::time::{Instant, Sleep};

use rest_rs_error::Result;
use rest_rs_http_types::stream::Disconnected;
use rest_rs_http_types::Response;

const KEEP_ALIVE: Duration = Duration::from_secs(15);

/// One event. Only `data` is required.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Event {
    data: String,
    event: Option<String>,
    id: Option<String>,
    retry: Option<Duration>,
}

impl Event {
    /// An event carrying `data`. Line breaks in `data` are preserved.
    pub fn new(data: impl Into<String>) -> Self {
        Self {
            data: data.into(),
            ..Self::default()
        }
    }

    /// An event whose data is `value` as JSON.
    pub fn json<T: Serialize + ?Sized>(value: &T) -> Result<Self> {
        Ok(Self::new(serde_json::to_string(value)?))
    }

    /// The event type the client dispatches on (`addEventListener(name, ..)`).
    pub fn event(mut self, name: impl Into<String>) -> Self {
        self.event = Some(name.into());
        self
    }

    /// The id the client reports back as `last-event-id` when it reconnects.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// How long the client should wait before reconnecting.
    pub fn retry(mut self, delay: Duration) -> Self {
        self.retry = Some(delay);
        self
    }

    /// The wire format. Line breaks in single-line fields are removed so a
    /// value can never start a new field.
    fn encode(&self) -> Bytes {
        let single_line = |value: &str| value.replace(['\r', '\n'], " ");
        let mut out = String::new();
        if let Some(event) = &self.event {
            let _ = writeln!(out, "event: {}", single_line(event));
        }
        if let Some(id) = &self.id {
            let _ = writeln!(out, "id: {}", single_line(id));
        }
        if let Some(retry) = self.retry {
            let _ = writeln!(out, "retry: {}", retry.as_millis());
        }
        // A lone `\r` ends a line too: left in, it would start a new field.
        for line in self.data.replace("\r\n", "\n").split(['\n', '\r']) {
            let _ = writeln!(out, "data: {line}");
        }
        out.push('\n');
        out.into()
    }
}

/// A sender of events and the response that delivers them. `capacity` is how
/// many events may wait unsent before [`Sender::send`] starts waiting.
pub fn channel(capacity: usize) -> (Sender, Response) {
    let (sender, receiver) = mpsc::channel(capacity.max(1));
    let events = Events {
        receiver,
        keep_alive: Box::pin(tokio::time::sleep(KEEP_ALIVE)),
    };
    let response = Response::stream(events)
        .with_header(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/event-stream"),
        )
        .with_header(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    (Sender { sender }, response)
}

/// The producing half of [`channel`]. Dropping it ends the response.
#[derive(Clone)]
pub struct Sender {
    sender: mpsc::Sender<Event>,
}

impl Sender {
    /// Send one event, waiting if the client is behind. Fails once the client
    /// has disconnected, which is the signal to stop producing.
    pub async fn send(&self, event: Event) -> std::result::Result<(), Disconnected> {
        self.sender.send(event).await.map_err(|_| Disconnected)
    }

    /// Completes when the client has disconnected.
    pub async fn closed(&self) {
        self.sender.closed().await;
    }
}

struct Events {
    receiver: mpsc::Receiver<Event>,
    keep_alive: Pin<Box<Sleep>>,
}

impl Stream for Events {
    type Item = Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.receiver.poll_recv(cx) {
            Poll::Ready(Some(event)) => {
                self.keep_alive.as_mut().reset(Instant::now() + KEEP_ALIVE);
                Poll::Ready(Some(Ok(event.encode())))
            }
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => match self.keep_alive.as_mut().poll(cx) {
                Poll::Ready(()) => {
                    self.keep_alive.as_mut().reset(Instant::now() + KEEP_ALIVE);
                    Poll::Ready(Some(Ok(Bytes::from_static(b": keep-alive\n\n"))))
                }
                Poll::Pending => Poll::Pending,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_encoded_in_the_wire_format() {
        assert_eq!(Event::new("hi").encode(), "data: hi\n\n");
        assert_eq!(
            Event::new("a\nb")
                .event("note")
                .id("7")
                .retry(Duration::from_secs(2))
                .encode(),
            "event: note\nid: 7\nretry: 2000\ndata: a\ndata: b\n\n"
        );
    }

    #[test]
    fn field_values_cannot_inject_new_fields() {
        let encoded = Event::new("x").event("a\ndata: forged").encode();
        assert_eq!(encoded, "event: a data: forged\ndata: x\n\n");
    }
}
