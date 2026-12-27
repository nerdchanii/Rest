//! The waiting between the attempts of `#[retry]`.

/// Always retry. The default `when` of `#[retry]`.
pub fn retry_always<E>(_error: &E) -> bool {
    true
}

/// Log a failed attempt and wait before the next one. The wait doubles
/// with every attempt and is capped at 30 seconds.
pub async fn before_retry<E: std::fmt::Debug>(
    method: &'static str,
    attempt: u32,
    delay_ms: u64,
    error: &E,
) {
    let delay = delay_ms
        .saturating_mul(1u64 << (attempt - 1).min(16))
        .min(30_000);
    tracing::warn!(method, attempt, delay_ms = delay, error = ?error, "attempt failed; retrying");
    if delay > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
    }
}
