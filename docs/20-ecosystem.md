# 생태계

프레임워크 본체 밖에서 같이 쓰는 도구입니다.

| 크레이트 | 내용 |
|---|---|
| `rest-rs-cli` | `rest` 명령. 프로젝트 생성, 기능(모듈·컨트롤러·서비스) 생성 |
| `rest-rs-redis` | 여러 인스턴스가 공유하는 세션, 요청 수 제한, 락, 캐시 |
| `rest-rs-seaorm` | SeaORM 연결 풀 주입과 `#[transactional]` → [문서](18-database.md#seaorm) |
| `rest-rs-diesel` | Diesel(`diesel-async`) 연결 풀 주입과 `#[transactional]` → [문서](18-database.md#diesel) |
| `rest-rs-client` | 다른 서비스를 부르는 HTTP 클라이언트, 인증 서버 키 자동 갱신 → [문서](21-http-client.md) |
| `rest-rs-otel` | OpenTelemetry 추적 내보내기 → [문서](22-opentelemetry.md) |
| `rest-rs-crypto` | TLS 암호 provider: 양자내성 하이브리드 키 교환 → [문서](16-websocket-tls.md) |

### 무엇을 붙일 때 무엇을 쓰나

| 붙일 것 | 방법 |
|---|---|
| PostgreSQL, MySQL, SQLite | SQL을 직접 쓰면 `sqlx` 기능, ORM을 쓰면 `rest-rs-seaorm`이나 `rest-rs-diesel` → [데이터베이스](18-database.md) |
| Redis | `rest-rs-redis` (아래) |
| 다른 HTTP API | `rest-rs-client` |
| Auth0, Cognito, Keycloak, Google 로그인 | `jwks` 기능 + `RemoteJwks` → [인증](17-auth.md) |
| Jaeger, Tempo, Datadog, Honeycomb | `rest-rs-otel` |
| Prometheus, Grafana | 내장 `/metrics` → [운영](15-operations.md) |
| tower 미들웨어 | `tower` 기능 → [OpenAPI와 tower](19-openapi-tower.md) |
| 그 외(S3, Kafka, 메일 등) | 해당 크레이트의 클라이언트를 provider로 감쌉니다 (아래 "직접 연동 만들기") |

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

### 캐시 공유

```rust
#[module(
    imports(RedisModule::{Redis}),
    providers(Cache),
    binds(dyn CacheStore => RedisCache),
    exports(Cache),
)]
pub struct CacheModule;
```

- 사용법은 [캐시](23-caching.md)와 같습니다. 저장소만 Redis로 바뀝니다.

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

## 직접 연동 만들기

외부 서비스의 클라이언트는 provider 하나로 감싸면 됩니다. 패턴은 항상 같습니다.

```rust
// 1. 설정이 어디서 오는지: 트레이트
pub trait MailSettings: Send + Sync + 'static {
    fn api_key(&self) -> String;
}

// 2. 클라이언트를 감싼 provider
pub struct Mailer {
    client: some_mail_crate::Client,
}

impl<M: Has<dyn MailSettings>> Injectable<M> for Mailer {
    async fn build(container: &mut Container) -> Result<Self> {
        let settings = M::resolve(container).await?;
        Ok(Self { client: some_mail_crate::Client::new(&settings.api_key()) })
    }
}

// 3. 쓰는 쪽
#[module(
    imports(ConfigModule::{AppConfig}),
    providers(Mailer),
    binds(dyn MailSettings => AppConfig),
    exports(Mailer),
)]
pub struct MailModule;
```

- **부팅 때 연결을 확인합니다.** `build`가 `Err`를 돌려주면 앱이 시작되지 않습니다.
- **에러는 `Error::internal(..)`로 바꿉니다.** 원인은 로그에만 남고 클라이언트에는 `500`만 갑니다. 연결 주소에는 비밀번호가 들어 있을 수 있으니 에러 메시지에 넣지 않습니다.
- **정리가 필요하면 `Lifecycle`을 구현합니다.** `on_shutdown`에서 연결을 닫습니다([의존성 주입](03-dependency-injection.md)).
- **서비스는 트레이트에 의존하게 합니다.** 테스트에서 `override_with`로 가짜를 넣을 수 있습니다.
- **프레임워크가 정의한 확장점**을 구현하면 내장 기능에 바로 꽂힙니다.

| 트레이트 | 구현하면 |
|---|---|
| `auth::SessionStore` | 세션을 다른 저장소에 |
| `cache::CacheStore` | 캐시를 다른 저장소에 (Memcached, DynamoDB 등) |
| `Aspect` | 메서드 앞뒤에 끼어드는 공통 동작 |
| `Guard`, `Interceptor` | 라우트 단위 검사·가공 |

- 미들웨어에서 라우트 패턴이 필요하면 `req.watch_route()`를 씁니다(메트릭·추적용).
