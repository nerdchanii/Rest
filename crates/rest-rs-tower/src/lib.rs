//! Use [tower] layers as middleware, behind the `tower` feature.
//!
//! This opens up the `tower` and `tower-http` ecosystem: tracing,
//! decompression, authorization helpers, load shedding and more.
//!
//! ```ignore
//! use rest_rs_http::tower::layer;
//! use tower_http::set_header::SetResponseHeaderLayer;
//!
//! let app = Router::new()
//!     .middleware(layer(SetResponseHeaderLayer::overriding(
//!         http::header::SERVER,
//!         http::HeaderValue::from_static("rest-rs"),
//!     )))
//!     .get("/", index)
//!     .build()?;
//! ```
//!
//! The layer is applied once; the resulting service is cloned for each
//! request, so it must be `Clone` (nearly all are). An error returned by
//! the layer's service becomes a `500`.
//!
//! [tower]: https://docs.rs/tower

#![forbid(unsafe_code)]

use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use bytes::Bytes;
use futures_util::StreamExt;
use http_body::Body as HttpBody;
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::Frame;
use sync_wrapper::SyncWrapper;
use tower_layer::Layer;
use tower_service::Service;

use rest_rs_error::{Error, Result};
use rest_rs_http_types::BoxFuture;
use rest_rs_http_types::Response;
use rest_rs_http_types::{Carried, IntoResponse, Request};
use rest_rs_router::Next;

/// Why reading a [`Body`] failed.
#[derive(Debug)]
pub struct BodyError(String);

impl std::fmt::Display for BodyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BodyError {}

/// The body of requests entering the layer and of responses leaving the
/// rest of the application.
pub struct Body {
    // A body is only ever polled through `&mut`, so the wrapper can make it
    // `Sync` without it being shared.
    inner: SyncWrapper<UnsyncBoxBody<Bytes, BodyError>>,
    // Read once up front: the wrapper gives no shared access to ask later.
    size_hint: http_body::SizeHint,
}

impl Body {
    fn new<B>(body: B) -> Self
    where
        B: HttpBody<Data = Bytes> + Send + 'static,
        B::Error: std::fmt::Display,
    {
        let size_hint = body.size_hint();
        Self {
            inner: SyncWrapper::new(body.map_err(|e| BodyError(e.to_string())).boxed_unsync()),
            size_hint,
        }
    }
}

impl HttpBody for Body {
    type Data = Bytes;
    type Error = BodyError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<std::result::Result<Frame<Bytes>, BodyError>>> {
        Pin::new(self.inner.get_mut()).poll_frame(cx)
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.size_hint
    }
}

/// Bodies up to this size coming out of a layer are buffered, so later
/// middleware sees an ordinary response. Larger or unsized ones stream.
const BUFFER_LIMIT: u64 = 64 * 1024;

/// The rest of the application, as a tower service. Layers wrap this.
#[derive(Clone, Default)]
pub struct Inner {
    _private: (),
}

/// The `Next` of the current request, carried through the layer.
#[derive(Clone)]
struct Continuation(Arc<Mutex<Option<Next>>>);

impl<B> Service<http::Request<B>> for Inner
where
    B: HttpBody<Data = Bytes> + Send + Sync + 'static,
    B::Error: std::fmt::Display,
{
    type Response = http::Response<Body>;
    type Error = Infallible;
    type Future =
        Pin<Box<dyn Future<Output = std::result::Result<Self::Response, Infallible>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<std::result::Result<(), Infallible>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: http::Request<B>) -> Self::Future {
        Box::pin(async move {
            let (mut parts, body) = request.into_parts();
            let next = parts
                .extensions
                .remove::<Continuation>()
                .and_then(|continuation| continuation.0.lock().ok()?.take());
            let carried = parts.extensions.remove::<Carried>();
            let response = match (next, carried) {
                (Some(next), Some(carried)) => next.run(Request::from_parts(parts, body, carried)).await,
                // A layer called the inner service twice, or built its own request.
                _ => IntoResponse::into_response(Error::internal(
                    "a tower layer called the application more than once for one request (retries are not supported)",
                )),
            };
            Ok(into_http(response))
        })
    }
}

fn into_http(mut response: Response) -> http::Response<Body> {
    let body = match response.take_stream() {
        None => Body::new(Full::new(response.body)),
        Some(stream) => Body::new(StreamBody::new(stream.map(|chunk| {
            chunk
                .map(Frame::data)
                .map_err(|e| BodyError(format!("{e:?}")))
        }))),
    };
    let mut out = http::Response::new(body);
    *out.status_mut() = response.status;
    *out.headers_mut() = response.headers;
    out
}

async fn from_http<B>(response: http::Response<B>) -> Response
where
    B: HttpBody<Data = Bytes> + Send + 'static,
    B::Error: std::fmt::Display,
{
    let (parts, body) = response.into_parts();

    let small = body
        .size_hint()
        .exact()
        .is_some_and(|size| size <= BUFFER_LIMIT);
    let mut out = if small {
        match body.collect().await {
            Ok(collected) => Response::new(parts.status).with_body(collected.to_bytes()),
            Err(e) => {
                return IntoResponse::into_response(Error::internal(format!(
                    "response body failed: {e}"
                )));
            }
        }
    } else {
        let stream = body
            .into_data_stream()
            .map(|chunk| chunk.map_err(|e| Error::internal(format!("response body failed: {e}"))));
        Response::stream(stream).with_status(parts.status)
    };
    out.headers = parts.headers;
    out
}

/// Turn a tower [`Layer`] into a middleware.
pub fn layer<L, S, B>(
    layer: L,
) -> impl Fn(Request, Next) -> BoxFuture<'static, Result<Response>> + Send + Sync + 'static
where
    L: Layer<Inner, Service = S>,
    S: Service<http::Request<Body>, Response = http::Response<B>> + Clone + Send + Sync + 'static,
    S::Error: std::fmt::Display,
    S::Future: Send,
    B: HttpBody<Data = Bytes> + Send + 'static,
    B::Error: std::fmt::Display,
{
    let service = layer.layer(Inner::default());
    move |request, next| {
        let mut service = service.clone();
        Box::pin(async move {
            let (mut parts, body, carried) = request.into_parts();
            parts
                .extensions
                .insert(Continuation(Arc::new(Mutex::new(Some(next)))));
            parts.extensions.insert(carried);
            let request = http::Request::from_parts(parts, Body::new(body));

            std::future::poll_fn(|cx| service.poll_ready(cx))
                .await
                .map_err(layer_error)?;
            let response = service.call(request).await.map_err(layer_error)?;
            Ok(from_http(response).await)
        })
    }
}

fn layer_error(error: impl std::fmt::Display) -> Error {
    Error::internal(format!("tower layer failed: {error}"))
}
