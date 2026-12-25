# 검증

## 사용법

DTO에 규칙을 적고, 컨트롤러에서 `validate`를 켭니다.

```rust
#[derive(Deserialize, Validate)]
pub struct CreateUser {
    #[validate(length(min = 2, max = 30))]
    pub name: String,
    #[validate(email)]
    pub email: String,
    #[validate(range(min = 0, max = 150))]
    pub age: Option<u8>,
    #[validate(nested)]
    pub address: Address,
}

#[post]
async fn create(&self, #[body(validate)] input: CreateUser) -> Result<Json<User>> { /* ... */ }
```

- 검증에 실패하면 핸들러는 호출되지 않습니다.
- `#[query(validate)]`도 같은 방식입니다.
- `#[body]`만 쓰면 검증하지 않습니다.

## 규칙

| 규칙 | 대상 | 의미 |
|---|---|---|
| `length(min = a, max = b)` | `String`, `Vec<T>` | 글자 수 / 원소 수 |
| `range(min = a, max = b)` | 숫자 | 양 끝 포함 범위 |
| `not_blank` | `String` | 공백이 아닌 글자가 있음 |
| `email` | `String` | 이메일 형태 |
| `nested` | `Validate`인 타입, 그 `Vec` | 안쪽도 검증 |
| `custom = path` | 무엇이든 | `fn(&T) -> Result<(), String>` |

- `min`과 `max`는 하나만 적어도 됩니다.
- `Option<T>` 필드는 값이 있을 때만 검사합니다.
- 한 필드에 규칙을 여러 개 적을 수 있습니다: `#[validate(not_blank, length(max = 100))]`
- `email`은 `이름@도메인.최상위` 형태만 확인하는 단순한 검사입니다.

## 직접 만든 규칙

```rust
fn even(value: &u32) -> Result<(), String> {
    if value % 2 == 0 { Ok(()) } else { Err("must be even".into()) }
}

#[derive(Deserialize, Validate)]
pub struct Pick {
    #[validate(custom = even)]
    pub number: u32,
}
```

## 실패 응답

`422`와 함께 실패한 필드 전부가 `details`에 담깁니다.

```json
{
  "status": 422,
  "error": "Unprocessable Entity",
  "message": "validation failed",
  "details": [
    { "field": "name", "message": "must have at least 2 item(s) or character(s)" },
    { "field": "address.city", "message": "must not be blank" },
    { "field": "previous.1.city", "message": "must not be blank" }
  ]
}
```

## 여러 필드에 걸친 규칙

`Validate`를 직접 구현합니다.

```rust
impl Validate for DateRange {
    fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errors = ValidationErrors::new();
        if self.start > self.end {
            errors.add("end", "must not be before start");
        }
        errors.into_result()
    }
}
```

## 어디에 둘 것인가

- **형태 검사**(길이, 범위, 형식)는 DTO의 `Validate`에 둡니다.
- **비즈니스 규칙**(중복 이메일, 한도 초과)은 서비스에 두고 `Error::conflict(..)` 등을 반환합니다.
