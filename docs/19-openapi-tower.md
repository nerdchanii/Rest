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
| 그룹(tag) | 컨트롤러 타입 이름에서 `Controller`를 뗀 것. `#[controller("/x", tag = "Users")]`로 지정 | 항상 |
| 경로 파라미터, 헤더, 쿠키 | `#[param]`, `#[header]`, `#[cookie]` | 항상 |
| 쿼리 파라미터 | `#[query]` 구조체의 필드 | 타입이 `Schema`일 때 |
| 요청 본문 | `#[body]` 타입 | 타입이 `Schema`일 때 |
| 응답 본문 | 반환 타입 안의 `Json<T>` | `T`가 `Schema`일 때 |
| 성공 상태 코드 | `#[status(201)]` | 없으면 `200`. 반환값이 없는 핸들러(`()`, `Result<()>`)는 `204` |
| 에러 응답 | 공통 에러 형식. 입력이 있으면 `400`, 가드가 있으면 `401`·`403`, `(validate)`가 있으면 `422`, 나머지는 `default` | 항상 |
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
| `Option<T>` | `T` 또는 `null` (`"type": ["string", "null"]`). 쿼리·헤더 파라미터에서는 `null` 없이 표시 |
| 데이터 없는 enum | 문자열 `enum` |
| 기본 타입, `String`, `Vec<T>`, `Option<T>`, `HashMap<String, T>` | 내장 |
| 문서 주석 | `description` |
| `#[serde(rename)]`, `rename_all`, `skip`, `default` | 반영 |

- 데이터가 있는 enum, 튜플 구조체는 derive할 수 없습니다. `Schema`를 직접 구현합니다.

### 테스트에서 문서 확인

```rust
let app = Application::create::<AppModule>().await?;
let document = app.openapi_document(&Info::new("Todo API", "1.0.0"));
assert!(document["paths"]["/todos/{id}"]["get"].is_object());
```

- 문서를 파일로 저장해 두고 비교하면 API가 의도치 않게 바뀌는 것을 잡을 수 있습니다.

### 성공 상태 코드: `#[status]`

```rust
#[post]
#[status(201)]
async fn create(&self, #[body] dto: CreateTodo) -> Result<Json<Todo>> { /* ... */ }

#[delete("/{id}")]
#[status(204)]
async fn remove(&self, #[param] id: u64) -> Result<()> { /* ... */ }
```

- 실제 응답의 상태 코드가 바뀌고, 문서에도 그 코드로 적힙니다.
- 핸들러가 기본 상태(`200`, 반환값이 없으면 `204`)로 끝났을 때만 적용됩니다. 에러와, 핸들러가 직접 정한 다른 상태 코드는 그대로입니다. 핸들러가 직접 `200`을 반환한 경우는 기본 상태와 구별되지 않아 바뀝니다.
- `200`~`399`만 쓸 수 있습니다. 그 밖의 값은 컴파일 에러입니다.

### 스키마 공유와 검증 규칙

- `#[derive(Schema)]`한 타입은 `components.schemas`에 한 번만 정의되고, 쓰이는 곳에서는 `$ref`로 가리킵니다. 자기 자신을 포함하는 타입도 됩니다.
- 이름이 같은 타입이 둘이면 `User`, `User2`처럼 구분됩니다.
- `#[validate(..)]` 규칙이 스키마에 반영됩니다.

| 규칙 | 스키마 |
|---|---|
| `length(min, max)` (문자열) | `minLength`, `maxLength` |
| `length(min, max)` (`Vec`) | `minItems`, `maxItems` |
| `range(min, max)` | `minimum`, `maximum` |
| `not_blank` | `minLength: 1` |
| `email` | `format: email` |

### Swagger UI

```rust
.openapi("/openapi.json", Info::new("Todo API", "1.0.0"))
.swagger_ui("/docs", "/openapi.json")
```

- `/docs`에서 문서를 보고 요청을 보내 볼 수 있습니다.
- 화면 파일은 `unpkg.com` CDN에서 불러옵니다. 바이너리에 포함되지 않지만, 브라우저가 인터넷에 연결돼 있어야 합니다.
- `security_headers`에 엄격한 CSP를 직접 넣었다면 이 페이지가 막힐 수 있습니다.

### 한계

- 핸들러가 직접 반환하는 에러(`404`, `409` 등)는 상태 코드별로 적히지 않고 `default`에 포함됩니다.
- 문서에서 뺄 라우트에는 `#[hidden]`을 붙입니다. 라우트 자체는 그대로 동작합니다.
- `custom` 검증 규칙은 스키마에 나타나지 않습니다.
- `#[serde(flatten)]`이 있는 타입은 derive할 수 없습니다(컴파일 에러). `Schema`를 직접 구현합니다.
- `Schema`를 직접 구현할 때의 시그니처는 `fn schema(components: &mut Components) -> Value`입니다.
- `Router`에 직접 추가한 라우트(`configure`)는 문서에 나오지 않습니다.
- 문서와 Swagger UI는 인증 없이 열립니다. 숨겨야 하면 내부망에서만 노출하거나 운영에서는 호출하지 않습니다.

## tower 레이어 사용

`tower` 기능(feature)을 켜면 `tower`·`tower-http` 생태계의 레이어를 미들웨어로 쓸 수 있습니다.

```toml
rest-rs = { git = "https://github.com/nerdchanii/Rest", features = ["tower"] }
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
