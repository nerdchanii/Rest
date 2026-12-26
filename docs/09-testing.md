# 테스트

## 소켓 없이 앱 전체를 호출

`build()`로 만든 `App`에 요청을 직접 넘깁니다.

```rust
use rest_rs::prelude::*;
use serde_json::json;

#[tokio::test]
async fn creates_a_todo() {
    let app = Application::create::<AppModule>().await.unwrap().build().unwrap();

    let res = app
        .handle(
            Request::post("/todos")
                .with_header("authorization", "Bearer ada")
                .with_json(&json!({ "title": "write docs" })),
        )
        .await;

    assert_eq!(res.status, StatusCode::CREATED);
    let todo: Todo = res.body_json().unwrap();
    assert_eq!(todo.title, "write docs");
}
```

- 미들웨어, 가드, 인터셉터, 검증이 실제와 똑같이 실행됩니다.
- 포트를 열지 않으므로 테스트를 병렬로 돌려도 충돌하지 않습니다.

## 요청 만들기

| 메서드 | 용도 |
|---|---|
| `Request::get(uri)`, `post`, `put`, `patch`, `delete` | 메서드별 생성 |
| `Request::new(Method::X, uri)` | 그 외 메서드 |
| `.with_header(name, value)` | 헤더 (이름은 소문자) |
| `.with_json(&value)` | JSON 본문 |
| `.with_body(bytes)` | 임의 본문 |

## 응답 확인

| 필드/메서드 | 내용 |
|---|---|
| `res.status` | 상태 코드 |
| `res.headers` | 헤더 |
| `res.body_text()` | 본문 문자열 |
| `res.body_json::<T>()` | 본문을 JSON으로 파싱 |

## provider 교체

실제 의존성 대신 가짜를 넣습니다.

- 트레이트 바인딩을 바꿀 때는 타입을 적습니다: `override_with::<dyn TodoRepository>(..)`.
- 아무도 주입받지 않는 타입을 교체하면 `create()`가 에러를 냅니다. `::<dyn Trait>`를 빠뜨려 테스트가 실제 구현으로 도는 실수를 막기 위해서입니다.

```rust
struct BrokenRepository;

#[async_trait]
impl TodoRepository for BrokenRepository {
    async fn list(&self) -> Result<Vec<Todo>> {
        Err(Error::internal("connection refused"))
    }
    // ...
}

#[tokio::test]
async fn store_failure_is_a_500() {
    let app = Application::builder::<AppModule>()
        .override_with::<dyn TodoRepository>(Arc::new(BrokenRepository))
        .create()
        .await
        .unwrap()
        .build()
        .unwrap();

    let res = app.handle(Request::get("/todos")).await;
    assert_eq!(res.status, StatusCode::INTERNAL_SERVER_ERROR);
}
```

- 타입 인자는 **주입되는 타입**입니다: `dyn TodoRepository` 또는 `AppConfig` 같은 구체 타입.
- 그 타입을 주입받는 모든 모듈에 적용됩니다.
- 교체된 타입의 원래 생성자는 실행되지 않습니다.

## 서비스를 직접 테스트

HTTP를 거치지 않고, 앱이 조립한 그대로의 provider를 꺼내 호출할 수 있습니다.

```rust
let mut app = Application::create::<AppModule>().await?;
let posts = app.provider::<PostModule, PostService>().await?;
posts.create(&author, input).await?;
```

- 첫 번째 타입은 그 provider를 가진 모듈입니다. 없는 모듈을 적으면 컴파일 에러입니다.
- 트랜잭션 롤백처럼 HTTP 응답만으로 확인하기 어려운 규칙을 테스트할 때 씁니다(`examples/blog/tests/transactions.rs`).

## 종료 훅까지 테스트

`build()`로 만든 앱은 `on_shutdown` 훅을 실행하지 않습니다. 백그라운드 작업이나 연결을 정리하는지 확인하려면:

```rust
let (app, shutdown) = Application::create::<AppModule>().await?.build_with_shutdown()?;
// ... app.handle(..) ...
shutdown.run().await;   // on_shutdown 훅을 등록 역순으로 실행
```

## 권장 테스트

- **부팅 테스트 하나**: `Application::create::<AppModule>()`가 성공하는지. 의존성 순환과 생성자 실패를 잡습니다.
- **기능별 API 테스트**: 정상 흐름과 4xx 흐름.
- **서비스 단위 테스트**: 리포지토리 트레이트를 가짜로 구현해 서비스만 직접 생성합니다.

## `main`과 테스트가 같은 설정을 쓰게 하기

미들웨어와 OpenAPI 설정을 `main.rs`에만 두면 테스트는 그것 없이 돕니다. 함수 하나로 빼서 양쪽에서 씁니다. `rest new`가 만드는 프로젝트는 이 형태입니다.

```rust
// lib.rs
pub fn configure(app: Application) -> Application {
    app.middleware(request_id)
        .middleware(logger)
        .openapi("/openapi.json", Info::new("My API", "1.0.0"))
}

// main.rs
configure(Application::create::<AppModule>().await?).listen(("0.0.0.0", 3000)).await

// tests
let app = configure(Application::create::<AppModule>().await.unwrap()).build().unwrap();
```

- 라우트 충돌, 의존성 순환, 실패한 생성자, 쓰이지 않는 교체는 모두 `create()`에서 에러가 됩니다. 앱을 띄우기만 하는 테스트 하나가 이것들을 잡습니다.
