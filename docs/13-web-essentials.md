# 쿠키, 인증 토큰, 파일, 보안

웹 서비스에 거의 항상 필요한 기능을 모았습니다. 모두 코어(`rest-rs-http`)에 있고 `rest_rs`에서 그대로 쓸 수 있습니다.

## 쿠키

### 읽기

```rust
#[get("/me")]
async fn me(&self, #[cookie("session")] session: String) -> Result<Json<User>> { /* ... */ }

// 없어도 되는 쿠키
#[get("/")]
async fn home(&self, #[cookie("theme")] theme: Option<String>) -> Response { /* ... */ }
```

- 타입은 `FromStr`이면 됩니다(`String`, `u64` 등).
- 필수 쿠키가 없거나 변환에 실패하면 `400`입니다.
- 코어에서는 `req.cookie("session")`이 `Option<String>`을 반환합니다.

### 쓰기

```rust
use std::time::Duration;
use rest_rs::Cookie;

Response::redirect("/me")
    .with_cookie(Cookie::new("session", session_id).max_age(Duration::from_secs(3600)))

// 삭제
Response::no_content().with_cookie(Cookie::removal("session"))
```

기본값이 안전한 쪽으로 잡혀 있습니다.

| 속성 | 기본값 | 바꾸는 법 | 의미 |
|---|---|---|---|
| `HttpOnly` | 켜짐 | `.http_only(false)` | 페이지 스크립트가 읽지 못함 |
| `Secure` | 켜짐 | `.secure(false)` | HTTPS로만 전송 |
| `SameSite` | `Lax` | `.same_site(SameSite::Strict)` | 다른 사이트 요청에 실리는 범위 |
| `Path` | `/` | `.path("/admin")` | 전송되는 경로 |
| `Max-Age` | 없음 (브라우저 종료 시 삭제) | `.max_age(duration)` | 유지 시간 |
| `Domain` | 없음 | `.domain("example.com")` | 하위 도메인까지 전송 |

- 로컬에서 HTTP로 개발할 때는 `.secure(false)`가 필요합니다. 운영에서는 켜 둡니다.
- 값은 자동으로 퍼센트 인코딩되고, 읽을 때 디코딩됩니다. 어떤 문자열이든 값으로 쓸 수 있습니다.
- 쿠키 값은 서명되거나 암호화되지 않습니다. 추측할 수 없는 세션 ID를 넣고, 실제 데이터는 서버에 둡니다.
- 쿠키로 로그인 상태를 유지하면 CSRF를 막아야 합니다. `SameSite=Lax`(기본값)가 대부분을 막고, JSON `content-type` 검사가 HTML 폼 공격을 막습니다.

## Bearer 토큰

```rust
impl Guard for AuthGuard {
    async fn check(&self, req: &mut Request) -> Result<()> {
        let token = req.bearer_token().ok_or_else(|| Error::unauthorized("missing token"))?;
        let user = self.tokens.verify(token).await?;
        req.insert(user);
        Ok(())
    }
}
```

- `authorization: Bearer <token>` 헤더의 토큰을 돌려줍니다. 다른 방식이거나 비어 있으면 `None`입니다.
- 토큰 검증(JWT 등)은 내장하지 않았습니다. 원하는 라이브러리를 provider로 감싸 주입합니다.

## 응답 헬퍼

| 헬퍼 | 상태 | 용도 |
|---|---|---|
| `Response::html(body)` | `200` | HTML |
| `Response::created(location, &body)` | `201` | 생성 결과 + `location` 헤더 |
| `Response::no_content()` | `204` | 본문 없는 성공 |
| `Response::redirect(location)` | `303` | 폼 제출·로그인 뒤 이동 |
| `Response::redirect_permanent(location)` | `308` | 영구 이동 (메서드 유지) |

- 요청에서 받은 주소로 그대로 리다이렉트하지 않습니다. 허용 목록과 비교합니다(오픈 리다이렉트).
- 줄바꿈이 든 주소는 헤더를 쪼갤 수 있으므로 `500`으로 거절합니다.

## 정적 파일

```rust
use rest_rs::files;

Application::create::<AppModule>()
    .await?
    .configure(|router| router.get("/assets/{*path}", files::dir("public")))
```

- `GET /assets/css/site.css` → `public/css/site.css`
- 디렉터리를 요청하면 그 안의 `index.html`을 보냅니다.
- 파일은 스트리밍으로 보냅니다. 큰 파일도 메모리에 올리지 않습니다.
- `content-type`은 확장자로 정합니다. 모르는 확장자는 `application/octet-stream`입니다.

다음은 모두 `404`입니다.

- `..`이 들어간 경로 (인코딩된 `%2e%2e` 포함)
- `.`으로 시작하는 파일 (`.env`, `.git`)
- 디렉터리 밖을 가리키는 심볼릭 링크

파일 하나만 보낼 때:

```rust
#[get("/report")]
async fn report(&self, req: Request) -> Result<Response> {
    files::send(&req, "reports/latest.pdf").await
}
```

- 경로는 코드에서 정한 값이어야 합니다. 요청에서 받은 경로는 `files::dir`로 처리합니다.
- 요청 없이 파일 전체를 보내려면 `files::file(path)`를 씁니다.

### 캐시 검증과 범위 요청

`files::dir`와 `files::send`가 자동으로 처리합니다.

| 요청 헤더 | 응답 |
|---|---|
| `if-none-match`, `if-modified-since` (클라이언트 사본이 최신) | `304`, 본문 없음 |
| `range: bytes=0-99` | `206`, 해당 부분만 |
| 범위가 파일 크기를 벗어남 | `416` |
| 범위 여러 개 (`bytes=0-1,4-5`) | `200`, 파일 전체 |

- 응답에 `etag`, `last-modified`, `accept-ranges: bytes`가 붙습니다.
- `etag`는 파일 크기와 수정 시각으로 만듭니다. 내용을 해시하지 않습니다.
- `cache-control`은 붙이지 않습니다. 필요하면 미들웨어로 추가합니다.
- 파일이 많거나 트래픽이 크면 CDN이나 리버스 프록시가 정적 파일을 맡는 편이 낫습니다.

## 없는 경로 처리 (fallback)

```rust
.configure(|router| router.fallback(|req: Request| async move {
    (StatusCode::NOT_FOUND, Json(json!({ "error": "no such page", "path": req.path() })))
}))
```

- 어떤 라우트에도 맞지 않는 요청을 처리합니다. 기본 `404` 대신 실행됩니다.
- 경로는 맞는데 메서드가 다르면 여전히 `405`입니다.
- 미들웨어는 fallback에도 적용됩니다.
- SPA라면 여기서 `files::file("public/index.html")`을 반환합니다.

## 보안 헤더

```rust
use rest_rs::middleware::security_headers;

app.middleware(security_headers)
```

| 헤더 | 효과 |
|---|---|
| `x-content-type-options: nosniff` | 브라우저가 `content-type`을 추측하지 않음 |
| `x-frame-options: DENY` | 다른 사이트의 프레임에 넣을 수 없음 (클릭재킹) |
| `referrer-policy: no-referrer` | URL이 다른 사이트로 새지 않음 |
| `strict-transport-security` | 1년간 HTTPS만 사용 |
| `cross-origin-resource-policy: same-origin` | 다른 사이트가 응답을 끼워 넣지 못함 |

- 핸들러가 이미 설정한 헤더는 덮어쓰지 않습니다.
- HTML을 제공한다면 `content-security-policy`는 사이트의 스크립트에 맞게 직접 설정해야 합니다.

## 요청 수 제한 (rate limit)

```rust
use rest_rs::middleware::{rate_limit, RateLimit};

app.middleware(rate_limit(RateLimit::new(100, Duration::from_secs(60))))
```

- 클라이언트마다 60초에 100번까지 허용하고, 넘으면 `429`와 `retry-after`를 반환합니다.
- 모든 응답에 `x-ratelimit-limit`, `x-ratelimit-remaining`이 붙습니다.

| 클라이언트 구분 | 설정 |
|---|---|
| 연결 주소 (기본) | `RateLimit::new(..)` |
| 프록시가 붙인 `x-forwarded-for`의 마지막 주소 | `.behind_proxy()` |
| API 키, 사용자 ID 등 | `.by(\|req\| req.header("x-api-key").map(str::to_owned))` |

- **리버스 프록시나 로드 밸런서 뒤에서는 `.behind_proxy()`가 필요합니다.** 그렇지 않으면 모든 요청이 프록시 주소 하나로 집계됩니다.
- `.behind_proxy()`는 모든 요청이 그 프록시를 거칠 때만 씁니다. 직접 접근이 가능하면 헤더를 위조할 수 있습니다.
- 횟수는 프로세스 안에만 저장됩니다. 인스턴스가 여러 개면 각자 따로 셉니다.
- 고정 구간 방식입니다. 구간 경계에서는 짧은 시간에 최대 두 배까지 통과할 수 있습니다.
- 라우트 일부에만 걸려면 그 라우트들을 별도 `Router`로 묶어 `nest`합니다([코어 라이브러리](10-http-core.md)).

`concurrency_limit`과의 차이:

| | 제한 대상 | 초과 시 | 목적 |
|---|---|---|---|
| `rate_limit` | 클라이언트별 요청 횟수 | `429` | 남용 방지 |
| `concurrency_limit` | 서버 전체 동시 요청 수 | `503` | 과부하 방지 |

## 클라이언트 주소

```rust
let ip = req.remote_addr().map(|addr| addr.ip());
```

- 연결을 맺은 상대의 주소입니다. 프록시 뒤에서는 프록시의 주소입니다.
- 테스트에서 직접 만든 요청은 `None`입니다. `Request::get("/").with_remote_addr(addr)`로 넣습니다.
