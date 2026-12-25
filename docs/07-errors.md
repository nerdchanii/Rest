# 에러 처리

## 원칙

- 에러 타입은 `rest_rs::Error` 하나입니다.
- 실패는 `Result`로 반환하고 `?`로 전파합니다. panic하지 않습니다.

## 클라이언트에게 보여줄 에러

```rust
Err(Error::not_found(format!("todo {id} not found")))
```

| 생성자 | 상태 |
|---|---|
| `Error::bad_request(msg)` | 400 |
| `Error::unauthorized(msg)` | 401 |
| `Error::forbidden(msg)` | 403 |
| `Error::not_found(msg)` | 404 |
| `Error::conflict(msg)` | 409 |
| `Error::unprocessable(msg)` | 422 |
| `Error::too_many_requests(msg)` | 429 |
| `Error::unavailable(msg)` | 503 |
| `Error::new(StatusCode::X, msg)` | 임의 |

응답 형태는 항상 같습니다.

```json
{ "status": 404, "error": "Not Found", "message": "todo 7 not found" }
```

- `.with_details(값)`을 붙이면 `"details"` 필드가 추가됩니다.

## 내부 에러

`std::error::Error`를 구현한 모든 에러는 `?`만 쓰면 `500`이 됩니다.

```rust
let rows = sqlx::query("...").fetch_all(&self.pool).await?;
```

- 클라이언트는 `Internal Server Error`만 봅니다.
- 원래 에러 내용은 `tracing::error!`로 로그에만 남습니다.
- 직접 만들 때는 `Error::internal("설명")`을 씁니다.
- `Error::bad_request("..").with_detail(원인)`처럼 로그용 원인을 덧붙일 수 있습니다. (`with_detail`은 로그용, `with_details`는 응답용입니다.)

## 도메인 에러

도메인 에러 enum을 만들고, HTTP로의 변환을 한 곳에 둡니다.

```rust
#[derive(Debug)]
pub enum BillingError {
    CardDeclined,
    PlanNotFound(String),
}

impl From<BillingError> for Error {
    fn from(error: BillingError) -> Self {
        match error {
            BillingError::CardDeclined => Error::new(StatusCode::PAYMENT_REQUIRED, "card declined"),
            BillingError::PlanNotFound(plan) => Error::not_found(format!("plan `{plan}` not found")),
        }
    }
}
```

이후 핸들러와 서비스에서는 `?`만 쓰면 됩니다.

- **주의**: 이 enum에 `std::error::Error`를 구현하면(예: `thiserror`) 위 `From` 구현이 컴파일되지 않습니다. 모든 `std::error::Error`가 이미 `500`으로 변환되기 때문입니다.
- `thiserror`를 쓰고 싶다면 대신 `IntoResponse`를 구현하고, 핸들러가 `Result<T, BillingError>`를 반환하게 합니다.

## panic

- 핸들러에서 panic이 나면 그 요청만 `500`이 되고 서버는 계속 동작합니다.
- 그래도 요청 경로에서는 `unwrap`/`expect`를 쓰지 않습니다.
