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

### 인자를 받는 가드

타입 이름 대신 값을 적으면 주입받지 않고 그 자리에서 만든 가드를 씁니다. 역할 검사처럼 라우트마다 값이 다른 경우에 씁니다.

```rust
pub struct Roles(&'static [&'static str]);

impl Guard for Roles {
    async fn check(&self, req: &mut Request) -> Result<()> {
        let user = req.require::<CurrentUser>()?;     // 앞의 AuthGuard가 넣은 값
        if self.0.contains(&user.role.as_str()) { Ok(()) } else { Err(Error::forbidden("not allowed")) }
    }
}

#[delete("/{id}")]
#[guard(AuthGuard, Roles(&["admin", "editor"]))]
async fn remove(&self, #[param] id: u64) -> Result<()> { /* ... */ }
```

- `AuthGuard`처럼 타입만 적으면 모듈이 주입하는 provider, `Roles(..)`·`Roles::any(..)`처럼 호출 형태면 값입니다.
- 값 가드는 다른 provider를 주입받을 수 없습니다. 필요한 정보는 앞 가드가 요청에 넣어 둡니다.
- `#[intercept(..)]`도 같은 방식으로 값을 받습니다.
- 모든 라우트에 적용할 검사는 가드가 아니라 [미들웨어](05-aop.md)로 겁니다.

## 페이지 목록

```rust
#[get("/")]
async fn list(&self, #[query(validate)] page: PageQuery) -> Result<Json<Page<Todo>>> {
    let total = self.todos.count().await?;
    let items = self.todos.list(page.limit(), page.offset()).await?;
    Ok(Json(Page::new(items, &page, total)))
}
```

- 요청: `?page=2&per_page=20`. 둘 다 생략할 수 있고 기본값은 1쪽, 20개입니다.
- `(validate)`를 붙이면 `page=0`과 `per_page`가 100을 넘는 요청은 `422`입니다.
- 응답: `{ "items": [..], "page": 2, "per_page": 20, "total": 45, "total_pages": 3 }`
- `page.limit()`과 `page.offset()`은 SQL의 `LIMIT`, `OFFSET`에 그대로 씁니다. `Page::map`으로 행을 DTO로 바꿉니다.

## 요청 범위 데이터

가드가 넣고, 핸들러가 `#[ext]`로 받습니다. 뒤에 실행되는 가드나 인터셉터는 `req.extension::<T>()`(`Option<&T>`) 또는 `req.require::<T>()?`(없으면 `500`)로 읽습니다.

```rust
impl Guard for AdminGuard {
    async fn check(&self, req: &mut Request) -> Result<()> {
        // 앞의 AuthGuard가 넣어 둔 값
        let user = req.require::<CurrentUser>()?;
        if !user.is_admin {
            return Err(Error::forbidden("admins only"));
        }
        Ok(())
    }
}
// #[guard(AuthGuard, AdminGuard)]: 적은 순서대로 실행됩니다.
```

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

## 알아 둘 것

- 한 타입에 `#[controller]` 블록은 하나입니다. 라우트가 많으면 컨트롤러 타입을 나눕니다.
- 핸들러에 `#[cfg(...)]`를 붙이면 그 조건에서만 라우트가 등록됩니다.
- `req.method`, `req.headers`는 필드이고 `req.path()`, `req.query::<T>()`, `req.header("..")`는 메서드입니다. 전체 목록은 [HTTP 코어](10-http-core.md)에 있습니다.
- `use rest_rs::prelude::*;`에 들어 있는 것: 속성(`module`, `injectable`, `controller`, `around`, `retry`, `transactional`, `async_trait`), 트레이트(`Guard`, `Interceptor`, `Aspect`, `Lifecycle`, `Provide`, `FromRequest`, `Validate`, `Schema`), 타입(`Application`, `Request`, `Response`, `Json`, `Error`, `Result`, `StatusCode`, `Method`, `Next`, `JoinPoint`, `Traced`, `ValidationErrors`), 함수(`blocking`, `try_blocking`). `#[get]` 같은 라우트 속성과 `#[param]` 같은 인자 속성은 `#[controller]` 블록 안에서만 쓰이므로 가져올 필요가 없습니다.
- 그 밖의 것은 모듈에서 가져옵니다: `rest_rs::db::Db`, `rest_rs::schedule::Scheduler`, `rest_rs::middleware::*`, `rest_rs::auth::*`, `rest_rs::env`.
