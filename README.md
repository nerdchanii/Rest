# Rest.rs

Rust 백엔드를 위한 두 계층 스택입니다.

| 크레이트 | 역할 | 비유 |
|---|---|---|
| `rest-rs-http` | 라우터, 요청/응답, 미들웨어, 서버 | express / fastify |
| `rest-rs` | 모듈, 의존성 주입, 컨트롤러, 가드 | NestJS |
| `rest-rs-macros` | `rest-rs`가 쓰는 매크로 (직접 의존하지 않음) | |

목표는 네 가지입니다: **런타임 에러가 적을 것, 에이전트가 쓰기 쉬울 것, 사람이 읽기 쉬울 것, 빠를 것.**

## 빠르게 보기

```rust
use std::sync::Arc;
use rest_rs::prelude::*;

// 서비스: 리포지토리 트레이트에만 의존
#[injectable]
pub struct TodoService {
    todos: Arc<dyn TodoRepository>,
}

impl TodoService {
    #[around(Traced)]                       // AOP: 메서드를 애스펙트로 감쌈
    pub async fn create(&self, input: CreateTodo, owner: String) -> Result<Todo> {
        self.todos.insert(input.title, owner).await
    }
}

// 컨트롤러: HTTP 입출력만
#[injectable]
pub struct TodoController {
    todos: Arc<TodoService>,
}

#[controller("/todos", intercept(ResponseTime))]
impl TodoController {
    #[get("/{id}")]
    async fn find(&self, #[param] id: u64) -> Result<Json<Todo>> {
        Ok(Json(self.todos.find(id).await?))
    }

    #[post]
    #[guard(AuthGuard)]
    async fn create(
        &self,
        #[ext] user: CurrentUser,
        #[body(validate)] input: CreateTodo,
    ) -> Result<(StatusCode, Json<Todo>)> {
        Ok((StatusCode::CREATED, Json(self.todos.create(input, user.name).await?)))
    }
}

// 모듈: 무엇을 제공하고, 가져오고, 내보내는지
#[module(
    imports(CommonModule::{AuthGuard, ResponseTime}),
    providers(TodoService),
    binds(dyn TodoRepository => InMemoryTodoRepository),
    controllers(TodoController),
    exports(TodoService),
)]
pub struct TodoModule;

#[tokio::main]
async fn main() -> Result<()> {
    Application::create::<AppModule>().await?.listen("127.0.0.1:3000").await
}
```

예제:

| 예제 | 내용 |
|---|---|
| `examples/hello` | 코어만 사용 |
| `examples/todo` | 모듈·DI·가드·인터셉터 구조 |
| `examples/blog` | 회원가입·로그인(Argon2, JWT), SQLite, 트랜잭션, 임시 DB로 하는 테스트 |

```bash
cargo run -p todo
```

```bash
cargo test --workspace
```

## 문서

- **[가이드](docs/README.md)**: 시작하기, 아키텍처, DI, 컨트롤러, AOP, 검증, 에러, 설정, 테스트, 코어, 스트리밍, 동시성, 쿠키·파일·보안, 업로드, 운영, WebSocket·HTTPS, 인증, 데이터베이스, OpenAPI, HTTP 클라이언트, 분산 추적, 캐시
- **[AGENTS.md](AGENTS.md)**: 에이전트(와 사람)가 코드를 쓸 때 지킬 규칙

## 기능

| 영역 | 내용 |
|---|---|
| DI | 컴파일 타임 검사, 싱글턴 provider, `async` 생성자, 시작/종료 훅 |
| 모듈 | `imports` / `exports`로 경계 명시, 트레이트 바인딩(`binds`) |
| 컨트롤러 | 경로·쿼리·본문·헤더·요청 데이터를 타입으로 받음 |
| AOP | 미들웨어, 가드, 인터셉터, 애스펙트(`#[around]`), 재시도(`#[retry]`) |
| 검증 | `#[derive(Validate)]`, 실패 시 필드별 `422` |
| 설정 | 타입이 있는 환경 변수, 부팅 때 검증 |
| 테스트 | 소켓 없이 앱 호출, provider 교체 |
| 미들웨어 | 로거, 요청 ID, 타임아웃, CORS, gzip 압축, 동시 요청 제한, 요청 수 제한, 보안 헤더 |
| 웹 기본 | 쿠키, Bearer 토큰, 리다이렉트, 정적 파일, 404 fallback |
| 스트리밍 | 청크 응답, SSE, 클라이언트 끊김 감지 |
| 서버 | `SIGTERM` 정상 종료, 헤더 타임아웃, 본문 크기 한도, 최대 연결 수, panic 격리, HTTPS |
| 업로드 | multipart 파일 업로드, 요청 본문 스트리밍 |
| 정적 파일 | 스트리밍 전송, `etag` 캐시 검증, 범위 요청 |
| 실시간 | SSE, WebSocket |
| 운영 | 헬스 체크, Prometheus 메트릭, 예약 작업 |
| 인증 | JWT, 세션, 요청별 값 주입(`#[from]`, `#[extract]`) |
| 데이터 | sqlx, SeaORM, Diesel 연결 풀, `#[transactional]` 트랜잭션 |
| API 문서 | 컨트롤러에서 OpenAPI 3.1 자동 생성 |
| 호환 | tower 레이어를 미들웨어로 사용 |

## 설계 결정

### 1. 런타임 에러를 줄이는 방법

문제를 가능한 한 이른 단계에서 잡습니다.

| 문제 | 잡히는 시점 |
|---|---|
| 모듈에 없는 provider를 주입 | 컴파일 |
| export 하지 않은 provider를 import | 컴파일 |
| `#[param] id`인데 경로에 `{id}`가 없음 (또는 그 반대) | 컴파일 |
| 인자의 출처(`#[param]` 등)를 안 적음 | 컴파일 |
| 가드·인터셉터가 모듈에 없음 | 컴파일 |
| 의존성 순환, 생성자 실패, 라우트 충돌, 환경 변수 누락 | 부팅 (요청을 받기 전) |
| 잘못된 JSON / 쿼리 / 경로 값 | 요청 시 `400` 응답 |
| 검증 규칙 위반 | 요청 시 `422` 응답 |
| 핸들러 panic | 요청 시 `500` 응답 (서버는 계속 동작) |

DI 누락 시 컴파일러가 내는 메시지입니다.

```text
error[E0277]: `Db` is not available in module `UserModule`
  |
  | #[module(imports(DbModule::{Secret}), providers(UserService), ...)]
  |                                                 ^^^^^^^^^^^ this needs `Db`, which `UserModule` neither provides nor imports
  = note: add `Db` to `providers(...)` of `UserModule`, or import it from the module that exports it: `imports(ThatModule::{Db})`
```

- DI는 트레이트로 검사합니다. `#[module]`이 `Has<T>`를, `#[injectable]`이 `Has<의존성>` 바운드를 생성합니다.
- 컨테이너는 부팅 때만 쓰입니다. 부팅이 끝나면 모든 의존성은 평범한 `Arc<T>` 필드입니다.
- 에러 타입은 `rest_rs::Error` 하나입니다. 어떤 에러든 `?`로 `500`이 되고, 내부 내용은 로그에만 남습니다.

### 2. 에이전트와 사람이 쓰기 쉽게

- **한 가지 일에는 한 가지 방법만** 둡니다.
  - 핸들러: `async fn(Request) -> impl IntoResponse`
  - 미들웨어: `async fn(Request, Next) -> impl IntoResponse`
  - provider: `#[injectable]` (struct 또는 `new`가 있는 `impl`)
- **출처를 코드에 적습니다.** 핸들러 인자는 `#[param]`, `#[query]`, `#[body]`, `#[header]`, `#[ext]` 중 하나를 붙입니다. 타입 추론으로 정해지는 숨은 규칙이 없습니다.
- **import도 명시적입니다.** `imports(AuthModule::{AuthGuard})`처럼 무엇을 가져오는지 적습니다. `use` 문과 같은 모양입니다.
- **에러 메시지가 고치는 법을 알려줍니다.** `#[diagnostic::on_unimplemented]`와 매크로 span으로 원인 위치를 가리킵니다.
- **타입이 단순합니다.** `Request`와 `Response`는 제네릭이 없는 구조체이고, `Response`는 필드가 공개되어 있습니다.
- **테스트에 소켓이 필요 없습니다.** `app.handle(Request::get("/todos")).await`로 전체 앱을 호출합니다.

### 3. 성능

- `hyper` 1.x + `tokio` 위에서 HTTP/1.1과 HTTP/2를 처리합니다.
- 라우팅은 `matchit`(radix tree)을 씁니다.
- 요청 경로에는 DI 조회, 리플렉션, 락이 없습니다.
- 요청당 추가 비용은 핸들러 future 박싱 1회와, 미들웨어·인터셉터마다 박싱 1회입니다.
- 애스펙트는 컴파일 타임에 엮이므로 박싱이 없습니다.
- 같은 일을 하는 axum 서버와 처리량이 비슷합니다. 아래는 서버를 코어 1개에 고정하고 `wrk`(연결 64개, 10초)로 3회 측정한 중앙값입니다.

| 시나리오 | axum 0.8 | `rest-rs-http` | `rest-rs` |
|---|---|---|---|
| 평문 응답 | 94k req/s | 105k req/s | 111k req/s |
| 경로 파라미터 + JSON 응답 | 94k req/s | 99k req/s | 92k req/s |
| JSON 본문 파싱 + JSON 응답 | 86k req/s | 103k req/s | 92k req/s |

- 공유 VM(4 vCPU)에서 부하 도구와 같은 머신으로 잰 값이라 회차 간 편차가 ±15% 정도 있습니다. "axum과 같은 급"으로만 읽어 주세요.
- 절대값은 측정한 날의 머신 상태에 따라 달라집니다. 같은 날 잰 서버끼리만 비교해 주세요.
- DI와 컨트롤러 계층(`rest-rs`)과 코어(`rest-rs-http`)의 차이는 편차 범위 안입니다.
- 다시 재려면 `benchmarks/run.sh`를 실행합니다.

### 기술 스택

| 영역 | 선택 | 이유 |
|---|---|---|
| 런타임 | `tokio` | 사실상 표준, 생태계 호환 |
| HTTP | `hyper` + `hyper-util` | 검증된 구현, HTTP/2, graceful shutdown |
| 라우터 | `matchit` | 빠르고, 충돌을 등록 시점에 알려줌 |
| 직렬화 | `serde`, `serde_json`, `serde_urlencoded` | 표준 |
| 로깅 | `tracing` | 구조화 로그 |
| 매크로 | `syn`, `quote` | 표준 |

## 생태계

| 크레이트 | 내용 |
|---|---|
| `rest-rs-http` | HTTP 코어. 단독으로도 쓸 수 있음 |
| `rest-rs` | 프레임워크 본체 |
| 그 외 `crates/*` | 위 둘을 이루는, 한 가지 일만 하는 크레이트들. [목록과 의존 방향](docs/02-architecture.md) |
| `rest-rs-cli` | `rest new`, `rest generate resource` — 프로젝트와 기능 코드 생성 |
| `rest-rs-redis` | Redis: 인스턴스 간 세션 공유, 요청 수 제한, 락, 캐시 |
| `rest-rs-seaorm` | SeaORM: 연결 풀 주입, `#[transactional]` |
| `rest-rs-diesel` | Diesel(`diesel-async`): 연결 풀 주입, `#[transactional]` |
| `rest-rs-client` | 다른 서비스를 부르는 HTTP 클라이언트: 기본 제한 시간, 추적 전달, 인증 서버 키(JWKS) 자동 갱신 |
| `rest-rs-otel` | OpenTelemetry: 요청별 스팬을 Jaeger·Tempo·Datadog 등으로 전송 |
| `rest-rs-crypto` | TLS 암호 provider: 양자내성 하이브리드 키 교환(X25519MLKEM768), C 툴체인 불필요 |

```bash
cargo install --git https://github.com/nerdchanii/rest rest-rs-cli
```

```bash
rest new shop --rest-rs-git https://github.com/nerdchanii/rest
```

- 자세한 내용: [생태계 문서](docs/20-ecosystem.md)
- 기여 방법: [CONTRIBUTING.md](CONTRIBUTING.md), 변경 내역: [CHANGELOG.md](CHANGELOG.md), 보안 제보: [SECURITY.md](SECURITY.md)

## 선택 기능 (feature)

기본 설치에는 들어가지 않습니다. 필요한 것만 켭니다.

```toml
rest-rs = { git = "https://github.com/nerdchanii/Rest", features = ["auth", "sqlx", "ws"] }
```

| feature | 내용 | 문서 |
|---|---|---|
| `auth` | JWT(HS256), 서버 측 세션 | [인증](docs/17-auth.md) |
| `jwks` | 외부 인증 서버 토큰 검증(RS256, ES256) | [인증](docs/17-auth.md) |
| `sqlx` | sqlx 연결 풀 주입 | [데이터베이스](docs/18-database.md) |
| `ws` | WebSocket | [WebSocket과 HTTPS](docs/16-websocket-tls.md) |
| `tls` | HTTPS 직접 처리 | [WebSocket과 HTTPS](docs/16-websocket-tls.md) |
| `tower` | tower 레이어를 미들웨어로 사용 | [OpenAPI와 tower](docs/19-openapi-tower.md) |

## 아직 없는 것

- 요청마다 새 인스턴스가 만들어지는 provider (요청별 값은 `#[from]`, `#[extract]`로 받습니다)
- 비대칭 키 토큰 발급
- 메트릭·로그의 OTLP 전송, `#[cached]` 애트리뷰트, 메시지 큐 연동
- CLI의 가드·리포지토리 생성기, 문서 사이트
- 인증서 자동 갱신, mTLS
- 모든 라우트에 적용되는 전역 가드 (미들웨어로 대신합니다)
- crates.io 게시
