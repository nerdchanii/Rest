# Rest.rs로 코드를 작성하는 에이전트를 위한 규칙

사람에게도 같은 규칙입니다. 자세한 설명은 `docs/`에 있습니다.

## 명령

```bash
cargo build --workspace --all-targets
```

```bash
cargo test --workspace
```

```bash
cargo clippy --workspace --all-targets
```

```bash
cargo fmt --all
```

## 새 기능을 추가하는 순서

`rest` CLI가 있으면 한 줄로 끝납니다(설치: `cargo install --git https://github.com/nerdchanii/rest rest-rs-cli`).

```bash
rest generate resource product
```

- 모듈·컨트롤러·서비스·DTO·테스트가 생성되고 루트 모듈에 연결됩니다. 생성 직후 `cargo test`가 통과합니다.
- CLI 없이 직접 만들 때는 아래 순서를 따릅니다.

1. `src/<기능>/` 폴더를 만든다: `mod.rs`, `controller.rs`, `service.rs`, `repository.rs`, `dto.rs`
2. `dto.rs`: 요청/응답 타입. 입력 타입에는 `#[derive(Deserialize, Validate)]`와 규칙.
3. `repository.rs`: `#[async_trait] pub trait XRepository: Send + Sync` 와 구현.
4. `service.rs`: `#[injectable] struct XService { repo: Arc<dyn XRepository> }` 와 비즈니스 규칙.
5. `controller.rs`: `#[injectable] struct XController { service: Arc<XService> }` 와 `#[controller("/x")] impl`.
6. `mod.rs`: `#[module(providers(XService), binds(dyn XRepository => Impl), controllers(XController))]`
7. 루트 모듈의 `imports(...)`에 새 모듈을 추가한다.
8. `tests/`에 API 테스트를 추가한다.

## 반드시 지킬 것

- provider의 의존성은 항상 `Arc<T>` 필드다.
- 상태가 있는 provider는 `#[injectable] impl X { fn new(..) -> Self }` 형태로 만든다.
- 핸들러 인자마다 출처를 적는다: `#[param]`, `#[query]`, `#[body]`, `#[header("..")]`, `#[ext]`, 또는 `req: Request`.
- 외부 입력을 받는 `#[body]`와 `#[query]`에는 `(validate)`를 붙인다.
- 컨트롤러에 비즈니스 규칙을 두지 않는다. 서비스에 둔다.
- 서비스는 리포지토리 트레이트에 의존한다. 구체 타입에 의존하지 않는다.
- 실패는 `Result`로 반환한다. 요청 경로에서 `unwrap`, `expect`, `panic!`을 쓰지 않는다.
- 클라이언트에 보일 에러는 `Error::not_found(..)` 등으로 만든다. 그 외에는 `?`만 쓴다.
- 환경 변수는 설정 provider 안에서 `rest_rs::env`로만 읽는다.
- 연결 종료나 버퍼 비우기는 `Lifecycle::on_shutdown`에 두고, 모듈의 `lifecycle(...)`에 적는다.
- 핸들러와 서비스에서 블로킹 코드(동기 I/O, `std::fs`, `std::thread::sleep`, 해시·이미지 같은 무거운 계산)는 `rest_rs::blocking(|| ..).await?`로 감싼다.
- 락(`std::sync::Mutex`)을 잡은 채 `.await`하지 않는다.
- 쿠키는 `Cookie::new`의 기본값(`HttpOnly`, `Secure`, `SameSite=Lax`)을 유지한다. 끄려면 이유가 있어야 한다.
- 요청에서 받은 경로로 파일을 열지 않는다. `files::dir`를 쓴다. 요청에서 받은 주소로 리다이렉트하지 않는다.
- 스트리밍/SSE를 보내는 태스크는 `send`가 실패하면 즉시 멈춘다. 클라이언트가 끊긴 것이다.
- 로그인 사용자 같은 요청별 값은 provider에 저장하지 않는다. `req.insert`와 `#[ext]`를 쓴다.
- 다른 모듈의 provider는 `providers(...)`에 다시 적지 않는다(인스턴스가 하나 더 생긴다). `imports(Other::{X})`로 가져온다.
- 미들웨어·OpenAPI 설정은 `lib.rs`의 `configure(app)` 함수에 두고 `main`과 테스트가 같이 쓴다.

## 핸들러 인자

| 속성 | 출처 |
|---|---|
| `#[param] id: u64` / `#[param("id")] x: u64` | 경로 `/{id}` |
| `#[query] q: T` / `#[query(validate)]` | 쿼리 문자열 |
| `#[body] dto: T` / `#[body(validate)]` | JSON 본문 |
| `#[header("x-name")] v: String` | 헤더 (`Option<T>`이면 없어도 됨) |
| `#[cookie("name")] v: String` | 쿠키 |
| `#[ext] user: CurrentUser` | 가드가 `req.insert(..)`로 넣은 값 |
| `#[extract] page: Page` | `FromRequest`를 구현한 타입 |
| `#[from(self.tokens)] user: CurrentUser` | 주입된 provider(`Provide<T>`)가 만든 값 |
| `req: Request` | 요청 전체 |

- 역할처럼 인자가 필요한 가드는 값으로 적는다: `#[guard(AuthGuard, Roles(&["admin"]))]`.
- 목록은 `#[query(validate)] page: PageQuery`로 받고 `Json<Page<T>>`로 돌려준다.
- 가드 안에서 앞 가드가 넣은 값은 `req.extension::<T>()` 또는 `req.require::<T>()?`로 읽는다.

## 가져오기

- `use rest_rs::prelude::*;` 하나로 속성(`module`, `injectable`, `controller`, `around`, `retry`, `transactional`, `async_trait`), 트레이트(`Guard`, `Interceptor`, `Aspect`, `Lifecycle`, `Provide`, `FromRequest`, `Validate`, `Schema`), 타입(`Application`, `Request`, `Response`, `Json`, `Error`, `Result`, `StatusCode`, `Method`, `Next`, `JoinPoint`, `Traced`, `ValidationErrors`), `blocking`, `try_blocking`이 들어온다.
- 따로 가져오는 것: `rest_rs::db::Db`, `rest_rs::schedule::Scheduler`, `rest_rs::middleware::{..}`, `rest_rs::auth::{..}`, `rest_rs::openapi::Info`, `rest_rs::env`.

## 컴파일 에러 대응

| 메시지 | 고치는 법 |
|---|---|
| `X is not available in module M` | `M`의 `providers(...)`에 `X` 추가, 또는 `imports(Other::{X})` |
| `dyn T is not available in module M` | `M`에 `binds(dyn T => Impl)` 추가, 또는 `imports(Other::{dyn T})` |
| `X is not exported by module M` | `M`의 `exports(...)`에 `X` 추가 |
| `X cannot be injected` | `X`에 `#[injectable]` 추가 |
| `route ... has no path parameter {x}` | 경로의 이름과 `#[param]` 인자 이름을 맞춤 |
| `say where this argument comes from` | 인자에 출처 속성 추가 |
| `every field of an #[injectable] struct must be Arc<T>` | `impl` + `new` 형태로 바꿈 |
| `#[transactional] needs a method that returns Result` | 반환 타입을 `Result<T>`로 바꿈 |
| (부팅) `the override for X is never injected` | `override_with::<dyn Trait>(..)`처럼 주입되는 타입을 적음 |
| (부팅) `invalid route ... conflict` | 같은 메서드·경로의 핸들러가 둘. 하나를 바꿈 |
| `type annotations needed` (스케줄러 작업) | 작업 끝을 `Ok::<(), Error>(())`로 적음 |

## 횡단 관심사를 어디에 둘 것인가

| 하려는 일 | 도구 |
|---|---|
| 모든 요청에 적용 (로깅, CORS, 타임아웃) | 미들웨어 |
| 요청을 통과시킬지 결정 (인증, 권한) | 가드 |
| 특정 라우트의 요청/응답을 감쌈 | 인터셉터 |
| 서비스 메서드를 감쌈 (추적, 감사) | 애스펙트 `#[around(..)]` |
| 일시적 오류에 다시 시도 | `#[retry(times = N, when = f)]` |

## 외부 서비스를 붙일 때

| 붙일 것 | 쓸 것 |
|---|---|
| 다른 HTTP API 호출 | `rest-rs-client`의 `HttpClient`를 주입받는다. `reqwest`를 직접 만들지 않는다(제한 시간·추적 전달이 빠진다) |
| 느린 조회 결과 보관 | `Arc<Cache>`의 `get_or_load`. 키에 사용자·리소스 id를 넣는다 |
| 데이터베이스 | SQL은 `sqlx` 기능의 `rest_rs::db::Db`, SeaORM은 `rest_rs_seaorm::Db`, Diesel은 `rest_rs_diesel::Db`. 쿼리에 `pool()`을 넘기지 않는다(트랜잭션에서 빠진다) |
| Redis | `rest-rs-redis` (세션, 요청 수 제한, 락, 캐시) |
| 외부 인증 서버 토큰 | `JwtVerifier` + `RemoteJwks` |
| 추적 | `telemetry.middleware()` 또는 `trace_context` 중 하나만. 작업 구간은 `rest_rs_otel::span(..)` |
| 그 외 | 클라이언트를 provider로 감싸고 트레이트 뒤에 둔다(`docs/20-ecosystem.md`의 "직접 연동 만들기") |

- 외부 호출의 실패는 `?`로 올린다. `502`/`504`로 바뀌고 원인은 로그에만 남는다.
- 상대 서비스의 에러 본문을 클라이언트에게 그대로 돌려주지 않는다.

## 이 저장소 자체를 수정할 때

- 공개 API를 바꾸면 `docs/`와 해당 rustdoc을 함께 고친다.
- 크레이트 하나는 한 가지 일만 한다. 어디에 둘지는 `docs/02-architecture.md`의 표를 본다. `rest-rs-http`와 `rest-rs`는 조립하고 다시 내보내기만 한다.
- 작은 크레이트는 `rest-rs-http`나 `rest-rs`에 의존하지 않는다(문서 예제용 dev-dependency는 버전 없이 경로만 적는다).
- 매크로가 생성하는 코드는 `::rest_rs::` 절대 경로를 쓴다.
- 새 기능에는 `crates/rest-rs/tests/` 또는 `crates/rest-rs-http/tests/`에 테스트를 추가한다. 공개 경로로 검사하기 위해서다.
- 에러 메시지는 "무엇이 문제인지"와 "어떻게 고치는지"를 함께 적는다.
- 버그를 고칠 때는 고치기 전에 실패하는 테스트를 먼저 추가한다(`tests/regressions.rs` 참고).
- 사용자에게 보이는 변경은 `CHANGELOG.md`에 한 줄 적는다.
- `crates/rest-rs-cli`의 템플릿을 바꾸면 `tests/generated_project.rs`가 생성된 프로젝트를 실제로 빌드·테스트한다.
