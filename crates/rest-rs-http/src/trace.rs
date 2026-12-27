//! Trace context: the ids that tie together the log lines and spans of one
//! request as it passes through several services
//! ([W3C Trace Context](https://www.w3.org/TR/trace-context/), the
//! `traceparent` header).
//!
//! ```
//! use rest_rs_http::middleware::{logger, trace_context};
//! use rest_rs_http::{trace, Request, Router};
//!
//! async fn handler(_req: Request) -> String {
//!     // The same id in every service this request touches.
//!     trace::current().map(|trace| trace.trace_id()).unwrap_or_default()
//! }
//!
//! let app = Router::new()
//!     .middleware(trace_context)   // before the logger, so log lines carry the id
//!     .middleware(logger)
//!     .get("/", handler);
//! ```
//!
//! To pass the trace on, send [`TraceContext::header`] as `traceparent`
//! with each outgoing request. (The `rest-rs-client` crate does it for
//! you.)

use std::collections::hash_map::RandomState;
use std::future::Future;
use std::hash::{BuildHasher, Hasher};

tokio::task_local! {
    static CURRENT: TraceContext;
}

/// Where the running code is in a trace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TraceContext {
    trace: u128,
    span: u64,
    sampled: bool,
}

impl TraceContext {
    /// From its parts, as another tracing library reports them. `None` when
    /// either id is zero, which the standard reserves for "no trace".
    pub fn from_ids(trace: u128, span: u64, sampled: bool) -> Option<Self> {
        (trace != 0 && span != 0).then_some(Self {
            trace,
            span,
            sampled,
        })
    }

    /// Start a new trace.
    pub fn new_root() -> Self {
        Self {
            trace: (u128::from(random()) << 64 | u128::from(random())).max(1),
            span: random(),
            sampled: true,
        }
    }

    /// Read a `traceparent` header: `00-<32 hex>-<16 hex>-<2 hex>`.
    /// Anything malformed is `None`: the request then starts a new trace.
    pub fn parse(traceparent: &str) -> Option<Self> {
        let mut parts = traceparent.trim().split('-');
        let (version, trace, span, flags) =
            (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
        let hex = |text: &str, length: usize| {
            text.len() == length
                && text
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        };
        if !hex(version, 2)
            || version == "ff"
            || !hex(trace, 32)
            || !hex(span, 16)
            || !hex(flags, 2)
        {
            return None;
        }
        // Version 00 has exactly four parts; later versions may add more.
        if version == "00" && parts.next().is_some() {
            return None;
        }
        Self::from_ids(
            u128::from_str_radix(trace, 16).ok()?,
            u64::from_str_radix(span, 16).ok()?,
            u8::from_str_radix(flags, 16).ok()? & 1 == 1,
        )
    }

    /// A new span in the same trace: this service's part of the work.
    pub fn child(&self) -> Self {
        Self {
            span: random(),
            ..*self
        }
    }

    /// The value of the `traceparent` header that hands this context on.
    pub fn header(&self) -> String {
        format!(
            "00-{:032x}-{:016x}-{:02x}",
            self.trace,
            self.span,
            u8::from(self.sampled)
        )
    }

    /// The trace id, 32 hex digits: the same in every service.
    pub fn trace_id(&self) -> String {
        format!("{:032x}", self.trace)
    }

    /// The id of the current span, 16 hex digits.
    pub fn span_id(&self) -> String {
        format!("{:016x}", self.span)
    }

    pub fn trace_id_value(&self) -> u128 {
        self.trace
    }

    pub fn span_id_value(&self) -> u64 {
        self.span
    }

    /// Whether whoever started the trace asked for it to be recorded.
    pub fn sampled(&self) -> bool {
        self.sampled
    }
}

/// The trace context of the request being handled, if the
/// [`trace_context`](crate::middleware::trace_context) middleware is in
/// use. It follows the request through `.await`s, but not into a task
/// started with `tokio::spawn`: wrap that task's future in [`scope`].
pub fn current() -> Option<TraceContext> {
    CURRENT.try_with(|context| *context).ok()
}

/// Run `future` with `context` as the [`current`] one.
pub async fn scope<F: Future>(context: TraceContext, future: F) -> F::Output {
    CURRENT.scope(context, future).await
}

/// A non-zero number that differs between calls and between processes.
/// Ids need to be unique, not secret.
fn random() -> u64 {
    thread_local! {
        static SEED: RandomState = RandomState::new();
        static COUNTER: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }
    let count = COUNTER.with(|counter| {
        counter.set(counter.get().wrapping_add(1));
        counter.get()
    });
    let mut hasher = SEED.with(|seed| seed.build_hasher());
    hasher.write_u64(count);
    hasher.finish().max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_round_trip_and_bad_ones_are_refused() {
        let header = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
        let context = TraceContext::parse(header).unwrap();
        assert_eq!(context.header(), header);
        assert_eq!(context.trace_id(), "4bf92f3577b34da6a3ce929d0e0e4736");
        assert!(context.sampled());
        let child = context.child();
        assert_eq!(child.trace_id(), context.trace_id());
        assert_ne!(child.span_id(), context.span_id());

        for bad in [
            "",
            "00",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7",
            "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01",
            "00-4BF92F3577B34DA6A3CE929D0E0E4736-00f067aa0ba902b7-01",
            "ff-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01-extra",
            "00-4bf92f3577b34da6a3ce929d0e0e473-00f067aa0ba902b7-01",
            "00-+bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        ] {
            assert_eq!(TraceContext::parse(bad), None, "{bad}");
        }
        // A later version may carry more; the known part is still read.
        assert!(TraceContext::parse(
            "01-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-00-more"
        )
        .is_some_and(|context| !context.sampled()));
    }

    #[test]
    fn new_ids_differ() {
        let ids: std::collections::HashSet<_> =
            (0..1000).map(|_| TraceContext::new_root()).collect();
        assert_eq!(ids.len(), 1000);
    }
}
