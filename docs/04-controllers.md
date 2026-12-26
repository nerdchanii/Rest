# 컨트롤러

## 기본 형태

컨트롤러는 `#[injectable]` struct와 `#[controller]` `impl` 한 쌍입니다.

```rust
#[injectable]
pub struct TodoController {
    todos: Arc<TodoService>,
}

#[controller("/todos")]
impl TodoController {
    #[get]
    async fn list(&self, #[query] query: ListQuery) -> Result<Json<Vec<Todo>>> {
        Ok(Json(self.todos.list(query.done).await?))
    }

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
```

## 라우트

- `#[get]`, `#[post]`, `#[put]`, `#[patch]`, `#[delete]`
- 경로는 생략할 수 있습니다. 생략하면 컨트롤러 접두사 그대로입니다.
- `{name}`은 한 구간, `{*name}`은 나머지 전체에 대응합니다.
- 라우트 속성이 없는 메서드는 일반 헬퍼 메서드입니다.
- 핸들러는 `async fn`이고 첫 인자는 `&self`입니다.

## 인자의 출처

모든 인자는 어디서 오는지 적어야 합니다. 적지 않으면 컴파일 에러입니다.

| 인자 | 출처 | 실패 시 |
|---|---|---|
| `#[param] id: T` | 경로의 `{id}` (`T: FromStr`) | `400` |
| `#[param("user_id")] id: T` | 이름이 다른 경로 구간 | `400` |
| `#[query] q: T` | 쿼리 문자열 (`T: Deserialize`) | `400` |
| `#[body] input: T` | JSON 본문 (`T: Deserialize`) | `400` |
| `#[header("x-tenant")] t: T` | 헤더 (`T: FromStr`) | `400` |
| `#[header("x-trace")] t: Option<T>` | 없어도 되는 헤더 | 값이 잘못됐을 때만 `400` |
| `#[cookie("session")] s: T` | 쿠키 (`T: FromStr`) | `400` |
| `#[cookie("theme")] t: Option<T>` | 없어도 되는 쿠키 | 값이 잘못됐을 때만 `400` |
| `#[extract] v: T` | `T: FromRequest`가 요청에서 만든 값 ([설명](17-auth.md)) | 구현이 반환한 에러 |
| `#[from(self.field)] v: T` | 주입된 provider가 요청마다 만든 값 ([설명](17-auth.md)) | 구현이 반환한 에러 |
| `#[ext] user: T` | 가드/미들웨어가 넣은 값 | `500` (가드를 안 붙인 경우) |
| `req: Request` | 요청 전체 | |

- `#[body(validate)]`, `#[query(validate)]`는 검증까지 실행합니다. 실패하면 `422`입니다. ([검증](06-validation.md))
- `#[param]`의 이름이 경로에 없거나, 경로의 `{name}`을 아무도 받지 않으면 컴파일 에러입니다.
- `#[body]`는 한 번만 쓸 수 있습니다.
- `#[body]`는 `content-type`이 JSON이 아니거나 없으면 `415`를 반환합니다. 테스트에서는 `with_json`이 헤더를 붙여 줍니다.

## 응답

핸들러는 `IntoResponse`를 구현한 값을 반환합니다.

| 반환 타입 | 응답 |
|---|---|
| `Json<T>` | `200`, JSON |
| `String`, `&'static str` | `200`, 텍스트 |
| `()` | `204` |
| `StatusCode` | 본문 없이 해당 상태 |
| `(StatusCode, T)` | `T`의 응답에 상태만 교체 |
| `Response` | 직접 구성 |
| `Result<T, E>` | 성공이면 `T`, 실패면 `E`의 응답 |

## 가드와 인터셉터 붙이기

```rust
// 컨트롤러 전체
#[controller("/admin", guard(AuthGuard, AdminGuard), intercept(AuditInterceptor))]
impl AdminController {
    // 이 라우트에만 추가
    #[delete("/users/{id}")]
    #[guard(SuperAdminGuard)]
    #[intercept(ConfirmInterceptor)]
    async fn remove(&self, #[param] id: u64) -> Result<()> { /* ... */ }
}
```

- 컨트롤러에 붙인 것이 먼저, 라우트에 붙인 것이 나중에 실행됩니다.
- 자세한 내용은 [AOP](05-aop.md)에 있습니다.

## 요청 범위 데이터

가드가 넣고, 핸들러가 `#[ext]`로 받습니다.

```rust
#[derive(Clone)]
pub struct CurrentUser {
    pub name: String,
}

impl Guard for AuthGuard {
    async fn check(&self, req: &mut Request) -> Result<()> {
        let name = /* 토큰 검증 */;
        req.insert(CurrentUser { name });
        Ok(())
    }
}
```
