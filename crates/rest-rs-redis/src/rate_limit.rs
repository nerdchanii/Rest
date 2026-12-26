use std::future::Future;
use std::pin::Pin;

use rest_rs::http::{header, HeaderValue};
use rest_rs::middleware::RateLimit;
use rest_rs::{Error, IntoResponse, Next, Request, Response, StatusCode};

use crate::Redis;

/// Counts the request and returns the count and the milliseconds left in
/// the window, in one step on the server.
const COUNT: &str = r#"
local count = redis.call('INCR', KEYS[1])
if count == 1 then
  redis.call('PEXPIRE', KEYS[1], ARGV[1])
end
local left = redis.call('PTTL', KEYS[1])
if left < 0 then
  redis.call('PEXPIRE', KEYS[1], ARGV[1])
  left = tonumber(ARGV[1])
end
return {count, left}
"#;

/// Like [`rest_rs::middleware::rate_limit`], with the counts in Redis: all
/// instances share one budget per client.
///
/// ```no_run
/// # async fn demo(redis: rest_rs_redis::Redis) -> rest_rs::Result<()> {
/// use std::time::Duration;
/// use rest_rs::middleware::RateLimit;
/// use rest_rs::Router;
///
/// let limit = RateLimit::new(100, Duration::from_secs(60)).behind_proxy();
/// let router = Router::new().middleware(rest_rs_redis::rate_limit(redis, "api", limit));
/// # Ok(())
/// # }
/// ```
///
/// * `name` separates limits that share one Redis (it is part of the key)
/// * every request costs one round trip to Redis
/// * **if Redis cannot be reached, requests are let through** and the
///   failure is logged: an outage of the limiter must not become an outage
///   of the application
pub fn rate_limit(
    redis: Redis,
    name: &str,
    limit: RateLimit,
) -> impl Fn(Request, Next) -> Pin<Box<dyn Future<Output = Response> + Send>> + Send + Sync + 'static
{
    let (max, window, key) = limit.into_parts();
    let window_ms = u64::try_from(window.as_millis()).unwrap_or(u64::MAX).max(1);
    let prefix = format!("ratelimit:{name}:");
    let script = redis::Script::new(COUNT);

    move |req, next| {
        let key = format!("{prefix}{}", key(&req).unwrap_or_default());
        let mut connection = redis.connection();
        let script = script.clone();
        Box::pin(async move {
            let counted: redis::RedisResult<(u64, u64)> = script
                .key(key)
                .arg(window_ms)
                .invoke_async(&mut connection)
                .await;
            let (count, left_ms) = match counted {
                Ok(counted) => counted,
                Err(error) => {
                    tracing::error!(error = %error.category(), "rate limit store unavailable; letting the request through");
                    return next.run(req).await;
                }
            };

            let mut response = if count > u64::from(max) {
                Error::new(StatusCode::TOO_MANY_REQUESTS, "too many requests")
                    .into_response()
                    .with_header(
                        header::RETRY_AFTER,
                        HeaderValue::from(left_ms.div_ceil(1000).max(1)),
                    )
            } else {
                next.run(req).await
            };
            response
                .headers
                .insert("x-ratelimit-limit", HeaderValue::from(max));
            let remaining = u64::from(max).saturating_sub(count);
            response
                .headers
                .insert("x-ratelimit-remaining", HeaderValue::from(remaining));
            response
        })
    }
}
