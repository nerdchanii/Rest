use std::time::Instant;

use rest_rs::prelude::*;

/// Adds an `x-response-time` header (in microseconds) to the routes it wraps.
#[injectable]
pub struct ResponseTime;

impl Interceptor for ResponseTime {
    async fn intercept(&self, req: Request, next: Next) -> Response {
        let started = Instant::now();
        let mut response = next.run(req).await;
        if let Ok(value) = started.elapsed().as_micros().to_string().parse() {
            response.headers.insert("x-response-time", value);
        }
        response
    }
}
