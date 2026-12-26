# rest-rs-redis

Redis for [Rest.rs](https://github.com/nerdchanii/rest): what an application needs once it runs as more than one instance.

```toml
[dependencies]
rest-rs = { version = "0.1", features = ["auth"] }
rest-rs-redis = "0.1"
```

| Type | Solves |
|---|---|
| `RedisSessionStore` | Sessions shared by every instance, surviving restarts |
| `rate_limit` | One request budget per client across instances |
| `RedisLock` | A scheduled job that must run on one instance only |

```rust
use rest_rs::auth::{SessionStore, Sessions};
use rest_rs::prelude::*;
use rest_rs_redis::{Redis, RedisSessionStore, RedisSettings};

impl RedisSettings for AppConfig {
    fn url(&self) -> String {
        self.redis_url.clone()
    }
}

#[module(
    providers(Redis, Sessions),
    binds(dyn RedisSettings => AppConfig, dyn SessionStore => RedisSessionStore),
)]
pub struct AuthModule;
```

Limits worth knowing:

- The rate limiter lets requests through when Redis cannot be reached (and logs it).
- `RedisLock` is a single-Redis lock with an expiry. It avoids duplicate work; it is not a basis for correctness.
- TLS (`rediss://`) needs one of the `redis` crate's TLS features enabled in your own `Cargo.toml`.
