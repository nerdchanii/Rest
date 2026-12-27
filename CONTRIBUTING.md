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

## Layout

| Crate | What it is |
|---|---|
| `crates/rest-rs-http` | The HTTP core: router, request/response, middleware, server. No macros, no DI |
| `crates/rest-rs-macros` | The attribute and derive macros |
| `crates/rest-rs` | The framework: modules, DI, controllers, AOP, validation, OpenAPI |
| `crates/rest-rs-redis` | Redis: sessions, rate limiting, locks, cache |
| `crates/rest-rs-client` | HTTP client for calling other services; JWKS download |
| `crates/rest-rs-otel` | OpenTelemetry trace export |
| `crates/rest-rs-crypto` | The rustls provider: ring plus post-quantum hybrid key exchange |
| `crates/rest-rs-cli` | The `rest` command |
| `examples/` | Applications that double as tests |
| `docs/` | The guide (Korean) |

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
