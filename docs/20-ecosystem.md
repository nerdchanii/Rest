# 생태계: CLI와 Redis 연동

프레임워크 본체 밖에서 같이 쓰는 도구입니다.

| 크레이트 | 내용 |
|---|---|
| `rest-rs-cli` | `rest` 명령. 프로젝트 생성, 기능(모듈·컨트롤러·서비스) 생성 |
| `rest-rs-redis` | 여러 인스턴스가 공유하는 세션, 요청 수 제한, 락 |

## CLI: `rest`

### 설치

crates.io 게시 전에는 저장소에서 설치합니다.

```bash
cargo install --git https://github.com/nerdchanii/rest rest-rs-cli
```

### 프로젝트 만들기

```bash
rest new shop --rest-rs-git https://github.com/nerdchanii/rest
```

```bash
cd shop
```

```bash
cargo run
```

- crates.io 게시 후에는 `--rest-rs-git` 없이 `rest new shop`만 쓰면 됩니다.
- 만들어지는 것:

| 파일 | 내용 |
|---|---|
| `src/main.rs` | 서버 시작. 미들웨어, 포트, OpenAPI |
| `src/lib.rs` | `AppModule`. 기능 모듈 목록 |
| `src/config.rs` | 환경 변수 설정 |
| `src/health.rs` | `GET /health` |
| `tests/api.rs` | 소켓 없이 앱 전체를 호출하는 테스트 |
| `AGENTS.md` | 코딩 에이전트가 읽는 프로젝트 규칙 |

- 실행하면 `/docs`에서 Swagger UI, `/openapi.json`에서 문서를 볼 수 있습니다.

### 기능 추가하기

```bash
rest generate resource product
```

| 만들어지는 파일 | 내용 |
|---|---|
| `src/product/mod.rs` | `ProductModule` |
| `src/product/dto.rs` | `Product`, `CreateProduct`, `UpdateProduct` (검증 규칙, 스키마 포함) |
| `src/product/service.rs` | `ProductService` (메모리 저장. 실제 저장소로 교체) |
| `src/product/controller.rs` | `/products` CRUD 5개 라우트 |
| `tests/product.rs` | 성공·실패 테스트 |

- `src/lib.rs`에 `pub mod product;`와 `AppModule`의 `imports(..)`가 자동으로 추가됩니다.
- 생성 직후 `cargo test`가 통과합니다. 여기서부터 고쳐 나가면 됩니다.
- 이름은 `order-item`, `order_item`, `OrderItem` 어떤 형식이든 됩니다. 경로는 복수형(`/order-items`)이 됩니다.

| 명령 | 내용 |
|---|---|
| `rest new <이름>` | 프로젝트 생성 |
| `rest generate resource <이름>` | 기능 폴더 전체 생성 + 연결 |
| `rest generate module <이름>` | 빈 모듈 생성 + 연결 |
| `rest g ..` | `generate`의 줄임 |

### 한계

- 이미 있는 파일은 절대 덮어쓰지 않습니다. 같은 이름이 있으면 에러로 끝납니다.
- `src/lib.rs`를 직접 다른 구조로 바꿨으면 자동 연결을 하지 않고, 추가할 줄을 알려 줍니다.
- 복수형은 단순 규칙(`s`, `es`, `ies`)입니다. 틀리면 컨트롤러의 경로를 직접 고칩니다.
- 가드, 미들웨어, DB 리포지토리 생성기는 아직 없습니다.

## Redis 연동: `rest-rs-redis`

```toml
rest-rs = { git = "https://github.com/nerdchanii/Rest", features = ["auth"] }
rest-rs-redis = { git = "https://github.com/nerdchanii/Rest" }
```

### 연결

```rust
use rest_rs_redis::{Redis, RedisSettings};

impl RedisSettings for AppConfig {
    fn url(&self) -> String {
        self.redis_url.clone()   // 예: redis://:password@host:6379/0
    }
}

#[module(
    imports(ConfigModule::{AppConfig}),            // 가져온 인스턴스를 그대로 바인딩
    providers(Redis),
    binds(dyn RedisSettings => AppConfig),
    exports(Redis),
)]
pub struct RedisModule;
```

- 연결이 끊기면 자동으로 다시 연결합니다.
- 부팅 때 연결에 실패하면 앱이 시작되지 않습니다.
- 헬스 체크: `Report::new().check("redis", redis.ping().await)`
- 직접 명령을 보내려면 `redis.connection()`을 `redis` 크레이트와 함께 씁니다.

### 세션 공유

```rust
#[module(
    imports(RedisModule::{Redis}),
    providers(Sessions),
    binds(dyn SessionStore => RedisSessionStore),
)]
pub struct AuthModule;
```

- 모든 인스턴스가 같은 세션을 봅니다. 재시작해도 로그인이 유지됩니다.
- 만료된 세션은 Redis가 지웁니다.

### 요청 수 제한 공유

```rust
let limit = RateLimit::new(100, Duration::from_secs(60)).behind_proxy();
app.middleware(rest_rs_redis::rate_limit(redis, "api", limit))
```

- 인스턴스가 몇 개든 클라이언트별 한도는 하나입니다.
- 설정(`RateLimit`)은 내장 `rate_limit`과 같습니다.
- 요청마다 Redis 왕복이 한 번 생깁니다.
- **Redis에 연결할 수 없으면 요청을 통과시키고** 에러 로그를 남깁니다. 제한기 장애가 서비스 장애가 되지 않게 하기 위해서입니다.

### 한 인스턴스에서만 실행: 락

```rust
// 모든 인스턴스가 실행하는 예약 작업 안에서
let Some(lock) = self.locks.try_acquire("nightly-report", Duration::from_secs(300)).await? else {
    return Ok(());   // 다른 인스턴스가 실행 중
};
// ... 작업 ...
lock.release().await;
```

- `RedisLock`을 `providers(..)`에 넣으면 주입받을 수 있습니다.
- 락은 `ttl`이 지나면 스스로 풀립니다. 프로세스가 죽어도 영원히 잠기지 않습니다.
- `ttl`은 작업 시간보다 넉넉하게 잡습니다. 작업이 `ttl`보다 오래 걸리면 다른 인스턴스도 시작할 수 있습니다.
- 중복 실행을 줄이는 용도입니다. 정확성이 걸린 일(결제 등)의 유일한 보호 수단으로 쓰지 않습니다.

### 한계

- 테스트는 Redis 단일 서버로 했습니다. 클러스터와 Sentinel은 확인하지 않았습니다.
- TLS(`rediss://`)는 여러분의 `Cargo.toml`에서 `redis` 크레이트의 TLS 기능을 켜야 합니다.
- 캐시 추상화와 pub/sub 헬퍼는 없습니다. `redis.connection()`으로 직접 씁니다.
