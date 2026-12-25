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

#[injectable]
pub struct TodoController {
    todos: Arc<TodoService>,
}

#[controller("/todos")]
impl TodoController {
    #[get("/{id}")]
    async fn find(&self, #[param] id: u64) -> Result<Json<Todo>> {
        Ok(Json(self.todos.find(id)?))
    }

    #[post]
    #[guard(AuthGuard)]
    async fn create(&self, #[ext] user: CurrentUser, #[body] input: CreateTodo) -> Result<(StatusCode, Json<Todo>)> {
        Ok((StatusCode::CREATED, Json(self.todos.create(input, user.name)?)))
    }
}

#[module(
    imports(AuthModule::{AuthGuard}),
    providers(TodoService),
    controllers(TodoController),
    exports(TodoService),
)]
pub struct TodoModule;

#[tokio::main]
async fn main() -> Result<()> {
    Application::create::<AppModule>().await?.listen("127.0.0.1:3000").await
}
```

전체 예제는 `examples/todo`(프레임워크)와 `examples/hello`(코어만)에 있습니다.

```bash
cargo run -p todo
```

```bash
cargo test --workspace
```

## 설계 결정

### 1. 런타임 에러를 줄이는 방법

문제를 가능한 한 이른 단계에서 잡습니다.

| 문제 | 잡히는 시점 |
|---|---|
| 모듈에 없는 provider를 주입 | 컴파일 |
| export 하지 않은 provider를 import | 컴파일 |
| `#[param] id`인데 경로에 `{id}`가 없음 (또는 그 반대) | 컴파일 |
| 인자의 출처(`#[param]` 등)를 안 적음 | 컴파일 |
| 가드가 모듈에 없음 | 컴파일 |
| 의존성 순환, 생성자 실패, 라우트 충돌 | 부팅 (요청을 받기 전) |
| 잘못된 JSON / 쿼리 / 경로 값 | 요청 시 `400` 응답 |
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
- **출처를 코드에 적습니다.** 핸들러 인자는 `#[param]`, `#[query]`, `#[body]`, `#[ext]` 중 하나를 붙입니다. 타입 추론으로 정해지는 숨은 규칙이 없습니다.
- **import도 명시적입니다.** `imports(AuthModule::{AuthGuard})`처럼 무엇을 가져오는지 적습니다. `use` 문과 같은 모양입니다.
- **에러 메시지가 고치는 법을 알려줍니다.** `#[diagnostic::on_unimplemented]`와 매크로 span으로 원인 위치를 가리킵니다.
- **타입이 단순합니다.** `Request`와 `Response`는 제네릭이 없는 구조체이고, `Response`는 필드가 공개되어 있습니다.
- **테스트에 소켓이 필요 없습니다.** `app.handle(Request::get("/todos")).await`로 전체 앱을 호출합니다.

### 3. 성능

- `hyper` 1.x + `tokio` 위에서 HTTP/1.1과 HTTP/2를 처리합니다.
- 라우팅은 `matchit`(radix tree)을 씁니다.
- 요청 경로에는 DI 조회, 리플렉션, 락이 없습니다.
- 요청당 추가 비용은 핸들러 future 박싱 1회와, 미들웨어마다 박싱 1회입니다.
- 같은 일을 하는 axum 서버와 처리량이 비슷합니다. 아래는 서버를 코어 1개에 고정하고 `wrk`(연결 64개, 10초)로 3회 측정한 중앙값입니다.

| 시나리오 | axum 0.8 | `rest-rs-http` | `rest-rs` |
|---|---|---|---|
| 평문 응답 | 117k req/s | 124k req/s | 126k req/s |
| 경로 파라미터 + JSON 응답 | 110k req/s | 123k req/s | 120k req/s |
| JSON 본문 파싱 + JSON 응답 | 104k req/s | 134k req/s | 133k req/s |

- 공유 VM(4 vCPU)에서 부하 도구와 같은 머신으로 잰 값이라 회차 간 편차가 ±15% 정도 있습니다. "axum과 같은 급"으로만 읽어 주세요.
- DI와 컨트롤러 계층(`rest-rs`)은 코어(`rest-rs-http`) 대비 측정 가능한 비용이 없습니다.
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

## 코드 작성 규칙 (사람과 에이전트 공통)

- 기능 하나에 폴더 하나: `todos/{mod.rs, controller.rs, service.rs, dto.rs}`. `mod.rs`에 `#[module]`을 둡니다.
- 컨트롤러는 얇게, 로직은 서비스에 둡니다.
- provider의 의존성은 항상 `Arc<T>`입니다.
- 자체 상태가 있는 provider는 `#[injectable] impl X { fn new(..) -> Self }` 형태를 씁니다. `new`는 `async`일 수 있고 `Result<Self>`를 반환할 수 있습니다.
- 클라이언트에 보여줄 에러는 `Error::not_found(..)`, `Error::bad_request(..)` 등으로 만듭니다. 그 외에는 `?`만 씁니다.
- `unwrap`/`expect`는 요청 경로에서 쓰지 않습니다.
- 새 provider를 만들면 모듈의 `providers(...)`에 추가합니다. 빠뜨리면 컴파일러가 알려줍니다.
- 다른 모듈의 provider가 필요하면 그 모듈의 `exports(...)`와 내 모듈의 `imports(Module::{T})`에 추가합니다.

## 아직 없는 것

- 스트리밍 응답, WebSocket, SSE
- 입력 검증(validation) 계층
- 테스트용 provider 교체(mock)
- trait 객체(`Arc<dyn Trait>`) 주입
- 요청 범위(request-scoped) provider
- OpenAPI 생성, CORS/압축 미들웨어, TLS
- `tower` 미들웨어 어댑터
