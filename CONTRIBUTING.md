# Contributing

Thanks for helping. This page is all you need to get a change merged.

## Setup

```bash
git clone https://github.com/nerdchanii/rest
```

```bash
cargo test --workspace --all-features
```

- Rust 1.94 or newer.
- The `rest-rs-redis` tests need Redis: set `REDIS_URL`, or have `redis-server` installed. Without either they skip themselves.
- The PostgreSQL tests of `rest-rs-diesel` need `POSTGRES_URL` (a server where they may create databases named `rest_rs_diesel_*`). Without it they skip themselves.

## Layout

| Crate | What it is |
|---|---|
| `crates/rest-rs-http` | The HTTP core: puts the crates below together. No macros, no DI |
| `crates/rest-rs-error` | The error type, nothing else |
| `crates/rest-rs-http-types` | Request, response, cookies, multipart, body streams |
| `crates/rest-rs-router` | Router, `App`, `Next` |
| `crates/rest-rs-server` | Connections, timeouts, TLS, graceful shutdown |
| `crates/rest-rs-middleware` | Ready-made middleware, one module each |
| `crates/rest-rs-trace` | W3C trace context |
| `crates/rest-rs-metrics` | Prometheus metrics |
| `crates/rest-rs-files` | Static files |
| `crates/rest-rs-sse` | Server-sent events |
| `crates/rest-rs-ws` | WebSockets |
| `crates/rest-rs-tower` | tower layers as middleware |
| `crates/rest-rs-macros` | The attribute and derive macros |
| `crates/rest-rs` | The framework: modules, controllers, guards, `Application`; puts the crates below together |
| `crates/rest-rs-di` | Dependency injection: container, wiring traits, lifecycle |
| `crates/rest-rs-aop` | Aspects and retries |
| `crates/rest-rs-validation` | Validation rules and errors |
| `crates/rest-rs-openapi` | Schemas and the OpenAPI document |
| `crates/rest-rs-auth` | JWT, sessions, JWKS verification |
| `crates/rest-rs-cache` | Cache and its store trait |
| `crates/rest-rs-tx` | What database adapters share: settings, transaction scope |
| `crates/rest-rs-db` | sqlx pool and transactions |
| `crates/rest-rs-schedule` | Interval and cron jobs |
| `crates/rest-rs-redis` | Redis: sessions, rate limiting, locks, cache |
| `crates/rest-rs-seaorm` | SeaORM pool and transactions |
| `crates/rest-rs-diesel` | Diesel (diesel-async) pool and transactions |
| `crates/rest-rs-client` | HTTP client for calling other services; JWKS download |
| `crates/rest-rs-otel` | OpenTelemetry trace export |
| `crates/rest-rs-crypto` | The rustls provider: ring plus post-quantum hybrid key exchange |
| `crates/rest-rs-cli` | The `rest` command |
| `examples/` | Applications that double as tests |
| `docs/` | The guide (Korean) |

Where does a change go?

- Each crate has one job, stated in its `description`. If the change does not fit it, it belongs elsewhere.
- Dependencies point one way: a crate never depends on `rest-rs-http` or `rest-rs`, which only assemble and re-export. (Documentation examples may use them, as a dev-dependency with a path and no version.)
- What only sibling crates need across a crate boundary is `#[doc(hidden)]`; it is not public API.
- A new crate goes into `[workspace.dependencies]`, `ci.yml` and, after everything it depends on, the list in `release.yml`.
- A helper too small to deserve a crate (`health`, `env`, `page`) stays a module of the crate that assembles.

## Before you open a pull request

```bash
cargo fmt --all
```

```bash
cargo clippy --workspace --all-targets --all-features -- -D warnings
```

```bash
cargo test --workspace --all-features
```

```bash
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features
```

CI also builds every feature on its own, builds each crate from its
packaged form (`cargo package`), runs the tests on macOS and Windows, and
checks dependencies for known vulnerabilities and licences:

```bash
cargo deny check
```

## What we look for

1. **A test for every behaviour.** A bug fix comes with a test that fails without the fix.
2. **Errors at compile time where possible**, at startup otherwise, at request time last.
3. **Error messages that say what to do.** Macro errors name the attribute to add.
4. **No `unwrap`/`expect` on request paths.**
5. **Optional things behind a feature**, so the default install stays small.
6. **Limits documented.** If something is not handled, the doc comment and the guide say so.
7. User-visible changes get a line in `CHANGELOG.md`.

## Reporting a security problem

See [SECURITY.md](SECURITY.md). Please do not open a public issue.
