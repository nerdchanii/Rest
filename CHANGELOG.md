# Changelog

All notable changes are listed here. Versions follow [semantic versioning](https://semver.org); before 1.0 a minor version may contain breaking changes.

## Unreleased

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
