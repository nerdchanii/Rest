# rest-rs-client

An HTTP client for [Rest.rs](https://github.com/nerdchanii/rest) services.

- Timeouts by default (5s to connect, 30s per call)
- The request's trace (`traceparent`) is passed on to the service called
- No answer is a `504` (timeout) or `502` (anything else) you can return with `?`
- Response bodies are limited (10 MiB)
- `RemoteJwks` (feature `jwks`) downloads and refreshes an identity provider's keys

```rust
#[injectable]
pub struct Rates {
    http: Arc<HttpClient>,
}

impl Rates {
    pub async fn usd(&self) -> Result<Rate> {
        self.http.get("https://rates.example.com/usd").send_json().await
    }
}
```

See [docs/21-http-client.md](https://github.com/nerdchanii/rest/blob/main/docs/21-http-client.md).
