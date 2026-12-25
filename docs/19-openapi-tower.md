# OpenAPI 문서와 tower 연동

## OpenAPI 문서 생성

컨트롤러에서 OpenAPI 3.1 문서를 자동으로 만듭니다. 별도 기능(feature) 없이 쓸 수 있습니다.

```rust
use rest_rs::openapi::Info;

Application::create::<AppModule>()
    .await?
    .openapi("/openapi.json", Info::new("Todo API", "1.0.0").bearer_auth())
    .listen("0.0.0.0:3000")
    .await
```

- `GET /openapi.json`이 문서를 반환합니다.
- Swagger UI, Redoc, Postman, 클라이언트 코드 생성기에 그대로 넣을 수 있습니다.

### 무엇이 문서화되는가

| 항목 | 출처 | 조건 |
|---|---|---|
| 경로, 메서드 | `#[get("/..")]` 등 | 항상 |
| 요약, 설명 | 핸들러의 문서 주석(`///`). 첫 문단이 요약 | 항상 |
| 그룹(tag) | 컨트롤러 타입 이름 | 항상 |
| 경로 파라미터, 헤더, 쿠키 | `#[param]`, `#[header]`, `#[cookie]` | 항상 |
| 쿼리 파라미터 | `#[query]` 구조체의 필드 | 타입이 `Schema`일 때 |
| 요청 본문 | `#[body]` 타입 | 타입이 `Schema`일 때 |
| 응답 본문 | 반환 타입 안의 `Json<T>` | `T`가 `Schema`일 때 |
| 에러 응답 | 공통 에러 형식 | 항상 |
| 인증 필요 표시 | 가드가 있는 라우트 | `Info::bearer_auth()`를 켰을 때 |

- `Schema`가 없는 타입을 써도 컴파일 에러가 아닙니다. 그 부분의 스키마만 빠집니다.

### DTO에 `Schema` 붙이기

```rust
use rest_rs::Schema;

/// 할 일 하나.
#[derive(Serialize, Deserialize, Schema)]
#[serde(rename_all = "camelCase")]
pub struct Todo {
    pub id: u64,
    /// 화면에 보이는 제목.
    pub title: String,
    pub due_date: Option<String>,   // Option이면 필수가 아님
    pub status: Status,
}

#[derive(Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Open,
    InProgress,
    Done,
}
```

| 지원 | 내용 |
|---|---|
| 구조체 (이름 있는 필드) | `object`. `Option`과 `#[serde(default)]` 필드는 필수에서 제외 |
| 데이터 없는 enum | 문자열 `enum` |
| 기본 타입, `String`, `Vec<T>`, `Option<T>`, `HashMap<String, T>` | 내장 |
| 문서 주석 | `description` |
| `#[serde(rename)]`, `rename_all`, `skip`, `default` | 반영 |

- 데이터가 있는 enum, 튜플 구조체는 derive할 수 없습니다. `Schema`를 직접 구현합니다.
- `#[serde(flatten)]`, `#[serde(tag = ..)]`는 반영되지 않습니다.

### 테스트에서 문서 확인

```rust
let app = Application::create::<AppModule>().await?;
let document = app.openapi_document(&Info::new("Todo API", "1.0.0"));
assert!(document["paths"]["/todos/{id}"]["get"].is_object());
```

- 문서를 파일로 저장해 두고 비교하면 API가 의도치 않게 바뀌는 것을 잡을 수 있습니다.

### 한계

- 성공 응답은 항상 `200`으로 적힙니다. 실제로 `201`이나 `204`를 반환해도 구분하지 못합니다.
- 스키마는 `$ref`로 공유되지 않고 쓰이는 곳마다 그대로 들어갑니다. 문서가 커질 수 있습니다.
- 검증 규칙(`#[validate(length(max = 100))]`)은 스키마에 반영되지 않습니다.
- `Router`에 직접 추가한 라우트(`configure`)는 문서에 나오지 않습니다.
- Swagger UI 화면은 내장하지 않았습니다. 문서 URL을 외부 도구에 넣어 봅니다.
- 문서는 인증 없이 열립니다. 숨겨야 하면 내부망에서만 노출하거나 운영에서는 `openapi(..)`를 호출하지 않습니다.

## tower 레이어 사용

`tower` 기능(feature)을 켜면 `tower`·`tower-http` 생태계의 레이어를 미들웨어로 쓸 수 있습니다.

```toml
rest-rs = { version = "0.1", features = ["tower"] }
tower-http = { version = "0.6", features = ["set-header", "trace"] }
```

```rust
use rest_rs::tower::layer;
use tower_http::set_header::SetResponseHeaderLayer;

Application::create::<AppModule>()
    .await?
    .middleware(layer(SetResponseHeaderLayer::overriding(
        rest_rs::http::header::SERVER,
        rest_rs::http::HeaderValue::from_static("rest-rs"),
    )))
```

- 요청·응답 헤더, 본문 변환(압축 등), 타임아웃, 동시성 제한 레이어가 동작합니다.
- 레이어는 한 번만 만들어지고, 요청마다 서비스를 복제해서 씁니다. 그래서 레이어의 상태(예: 동시성 제한의 허용 수)는 모든 요청이 공유합니다.
- 레이어가 반환한 에러는 `500`이 됩니다. 내용은 로그에만 남습니다.
- 작은 응답(64 KiB 이하)은 일반 응답으로, 큰 응답이나 크기를 모르는 응답은 스트리밍 응답으로 돌아옵니다.

### 한계

- 레이어의 서비스는 `Clone`이어야 합니다. `tower::limit::RateLimitLayer`, `tower::buffer`처럼 `Clone`이 아닌 서비스는 쓸 수 없습니다.
- 같은 요청으로 안쪽을 여러 번 호출하는 레이어(`tower::retry`)는 쓸 수 없습니다. `500`이 됩니다. 재시도는 `#[retry]`를 씁니다.
- 내장 미들웨어로 되는 일은 내장 미들웨어가 더 가볍습니다. tower 레이어는 요청마다 본문을 한 번 더 감쌉니다.
- `axum` 전용 레이어(추출기에 의존하는 것)는 쓸 수 없습니다.
