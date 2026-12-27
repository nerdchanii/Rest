# Changelog

All notable changes are listed here. Versions follow [semantic versioning](https://semver.org); before 1.0 a minor version may contain breaking changes.

## Unreleased

### One crate, one job

- Changed: `rest-rs-http` and `rest-rs` are split into crates with a single purpose (`rest-rs-error`, `-http-types`, `-router`, `-server`, `-middleware`, `-trace`, `-metrics`, `-files`, `-sse`, `-ws`, `-tower`; `-di`, `-aop`, `-validation`, `-openapi`, `-auth`, `-cache`, `-db`, `-schedule`). Both re-export everything under the paths it had, so applications do not change.
- Changed: log targets follow the crate that writes the line, e.g. `rest_rs_server` instead of `rest_rs_http::server`. A filter on `rest_rs_http` or `rest_rs::..` needs the new names.
- Changed: `rest-rs-client`, `rest-rs-redis` and `rest-rs-otel` depend only on the parts they use, not on the whole framework.
- Added: `Error::details()`.

### Ecosystem

- Added: `rest-rs-seaorm`, a SeaORM 2 adapter: an injectable `Db` that SeaORM accepts as a connection and that takes part in `#[transactional]`.
- Added: `rest-rs-diesel`, a Diesel adapter through `diesel-async`: an injectable `Db` and `#[transactional]`. A transaction that is cancelled closes its connection, so it cannot sit in the pool holding locks.
- Added: `rest-rs-tx`, the transaction scope and `DbSettings` shared by database adapters. `rest_rs::db` is built on it and does not change.
- Changed: `#[transactional]` is available without the `sqlx` feature, for use with other adapters.
- Added: `rest-rs-crypto`, the rustls provider every TLS connection now uses: *ring* plus the post-quantum hybrid key exchange X25519MLKEM768, preferred when the peer supports it. No C toolchain is needed. ML-KEM comes from the RustCrypto `ml-kem` crate, which has not been independently audited; interoperability is tested against AWS-LC.
- Added: `HttpClientBuilder::trust_certificate_pem`, for services signed by a private certificate authority.
- Added: `rest-rs-client`, an HTTP client for calling other services: timeouts by default, the request's trace passed on, no answer mapped to `502`/`504`, response bodies limited. `RemoteJwks` (feature `jwks`) downloads an identity provider's keys and keeps them fresh.
- Added: `rest-rs-otel`: one OpenTelemetry span per request, exported over OTLP/HTTP.
- Added: `rest_rs::cache` (`Cache`, `CacheStore`, `MemoryCache`) and `RedisCache` in `rest-rs-redis`. Concurrent misses of one key load once; a failing store does not fail the request.
- Added: `middleware::trace_context` and `rest_rs::trace`: W3C `traceparent` in, a `trace_id` on every log line of the request, and the context to pass on.
- Added: `Request::watch_route()`, so middleware outside this repository can label by route pattern.
- Docs: guides for the HTTP client, tracing and caching; the ecosystem guide says what to use for each kind of integration and how to write one.

### Shipping readiness

- Changed: sqlx 0.9 (was 0.8) and a minimum Rust version of 1.94 (was 1.85). This also clears the two dependency advisories that were on record; none remain.

Found by sending hostile traffic to a running server (malformed HTTP/1 and HTTP/2, slow clients, floods, traversal, shutdown under load):

- Fixed: a WebSocket client that sent pings without reading made the server queue replies without limit. Outgoing data is bounded (`Options::max_send_bytes`).
- Fixed: an HTTP/2 client that never opened its window kept buffered responses in memory for as long as it liked. Such a connection is closed after `write_timeout`.
- Fixed: an HTTP/2 connection that asked for nothing stayed open for ever. `Server::idle_timeout` (60s).
- Fixed: a handler's panic skipped every middleware, so it was missing from metrics and logs and had no request id. It is now a `500` where it happens.
- Fixed: idle WebSockets were never checked and held 128 KiB each. `Options::keep_alive` (30s) pings and closes silent sockets; buffers are 16 KiB.
- Fixed: `HEAD` did not match `GET` under compression; a closing WebSocket client got no close reply; a stalled multipart upload was a `400`, not `408`; a link to a hidden file inside the served directory was served; `x-forwarded-for` entries with a port counted as separate clients; a redirect to a non-ASCII address was a `500`; a compressed request body got a confusing `400` (now `415`); a file that could not be opened for lack of descriptors was a `404` (now `503`).
- Held up: request smuggling shapes, header and body limits, slow-client timeouts, path traversal, rapid reset and other HTTP/2 floods, multipart and JSON bombs, graceful shutdown, a 150 s soak without growth.

- Added: guards and interceptors with arguments, written in place: `#[guard(AuthGuard, Roles(&["admin"]))]`.
- Added: `Page<T>` and `PageQuery` for paged lists.
- Added: OpenAPI documents the expected failures per route (`400`, `401`, `403`, `422`), `tag = ".."` on a controller, and `#[hidden]` routes. The default tag drops the `Controller` suffix.
- Every crate packages and builds from its published form; licence files are included in each.
- CI: each feature on its own, packaging, macOS and Windows, and `cargo deny` (vulnerabilities, licences, sources).

### Latest round

- Fixed: `binds(dyn Trait => Impl)` built a second instance of `Impl` when the module imported it. The imported instance is now used.
- Fixed: an HTTP/2 stream whose client stopped reading was never given up on; `write_timeout` now applies per stream.
- Fixed: `override_with(..)` for a type nothing injects (usually a missing `::<dyn Trait>`) was silently ignored; `create()` now fails.
- Fixed: conflicting routes are reported by `Application::create`, not only by `build`/`listen`.
- Fixed: validation errors name fields as the client sent them (`#[serde(rename..)]`).
- Fixed: a bound implementation can be listed in `lifecycle(..)`; `#[cfg]` on a handler; `new` returning a `Result` alias; `imports(::krate::Module)`.
- Added: validation rules `url` and `each(..)`; `Validate`/`length` for `Box`, maps and sets; a stricter `email`.
- Added: `Metrics::histogram` and `histogram_with_buckets`.
- Added: `Router::check`; `blocking`, `try_blocking`, `transactional`, `Traced`, `Method`, `ValidationErrors` in the prelude.
- CLI: generated code is formatted and lint-clean, uses a repository trait, and shares `configure` between `main` and tests.
- Clearer compile errors for `#[transactional]`, `#[body]` types and controller mistakes.

Nothing has been published to crates.io yet; this is what 0.1.0 will contain.

### Framework (`rest-rs`)

- Modules with compile-time checked dependency injection: `#[module]`, `#[injectable]`, trait bindings, lifecycle hooks, provider overrides for tests
- Controllers: `#[controller]`, route attributes, typed arguments (`#[param]`, `#[query]`, `#[body]`, `#[header]`, `#[cookie]`, `#[ext]`, `#[extract]`, `#[from]`), `#[status]`
- AOP: guards, interceptors, `#[around]` aspects, `#[retry]`, `#[transactional]`
- Validation: `#[derive(Validate)]`
- OpenAPI 3.1 generated from controllers, `#[derive(Schema)]`, Swagger UI page
- Scheduler: intervals and cron expressions
- `auth`: JWT (HS256), sessions; `jwks`: RS256/ES256 verification against a JWKS
- `sqlx`: connection pool injection and transactions

### HTTP core (`rest-rs-http`)

- Router, request/response types, middleware, HTTP/1.1 and HTTP/2 server with graceful shutdown
- Middleware: logger, request id, timeout, CORS, gzip, concurrency limit, rate limit, security headers
- Cookies, static files (caching, ranges), multipart uploads, body streaming, streaming responses, SSE
- Health reports, Prometheus metrics (request metrics, custom counters and gauges)
- `ws`: WebSocket; `tls`: HTTPS; `tower`: tower layers as middleware

### Examples

- `examples/blog`: accounts (Argon2, JWT), SQLite, transactions, tests on a temporary database

### Ecosystem

- `rest-rs-redis`: shared sessions, rate limiting across instances, locks
- `rest-rs-cli`: `rest new`, `rest generate resource|module`

### Safety defaults worth knowing

- JSON bodies need a `content-type: application/json` header (`415` otherwise)
- WebSockets accept browser pages from the same site only, unless `allow_origins` or `allow_any_origin` is set
- Sessions end after `max_lifetime` (30 days) however often they are updated
- A client that stops reading a response is disconnected after `write_timeout` (60s)
- A transaction whose connection escaped its scope is not committed
