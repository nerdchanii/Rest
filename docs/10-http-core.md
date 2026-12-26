# 코어 라이브러리 (`rest-rs-http`)

프레임워크 없이 라우터와 서버만 씁니다. DI, 모듈, 매크로가 없습니다.

```toml
[dependencies]
rest-rs-http = { git = "https://github.com/nerdchanii/Rest" }
```

## 기본

```rust
use rest_rs_http::{middleware, serve, Json, Request, Result, Router};

async fn hello(req: Request) -> Result<Json<String>> {
    let name: String = req.param("name")?;
    Ok(Json(format!("hello, {name}")))
}

#[tokio::main]
async fn main() -> Result<()> {
    let app = Router::new()
        .middleware(middleware::logger)
        .get("/hello/{name}", hello)
        .build()?;
    serve("127.0.0.1:3000", app).await
}
```

- 핸들러: `async fn(Request) -> impl IntoResponse`
- 미들웨어: `async fn(Request, Next) -> impl IntoResponse`
- 핸들러는 이름 있는 `async fn`으로 쓰는 것을 권합니다. 클로저 안에서 `?`를 쓰면 반환 타입을 추론하지 못하는 경우가 있습니다.

## Request

| 메서드 | 내용 | 실패 |
|---|---|---|
| `req.param::<T>("id")` | 경로 파라미터 | `400` |
| `req.query::<T>()` | 쿼리 문자열 | `400` |
| `req.json::<T>().await` | JSON 본문 | `400`, `content-type`이 JSON이 아니거나 없으면 `415` |
| `req.form::<T>().await` | 폼 본문 | `400` |
| `req.bytes().await` | 본문 전체 | 한도 초과 시 `413` |
| `req.header("name")` | 헤더 (`Option<&str>`) | |
| `req.insert(value)` / `req.extension::<T>()` / `req.require::<T>()` | 요청 범위 데이터 | `require`는 없으면 `500` |
| `req.method`, `req.uri`, `req.headers`, `req.path()` | 원본 정보 | |

## Response

| 만드는 법 | 내용 |
|---|---|
| `Response::text(body)` | `200`, 텍스트 |
| `Response::json(&value)` | `200`, JSON |
| `Response::new(status)` | 본문 없는 응답 |
| `Response::stream(stream)` | 청크 단위로 보내는 응답 ([스트리밍과 SSE](11-streaming.md)) |
| `.with_status(..)`, `.with_header(..)`, `.with_body(..)` | 일부 교체 |
| `.try_with_header("이름", "값")?` | 실행 중에 만든 문자열로 헤더 설정. 잘못된 값은 에러 |

- `status`, `headers`, `body`는 공개 필드입니다.

## Router

| 메서드 | 내용 |
|---|---|
| `.get/.post/.put/.patch/.delete(path, handler)` | 라우트 등록 |
| `.route(Method, path, handler)` | 임의 메서드 |
| `.middleware(f)` | 전역 미들웨어 (추가한 순서대로 실행) |
| `.nest(prefix, router)` | 하위 라우터. 그 미들웨어는 그 라우트에만 적용. 하위 라우터의 `fallback`·`body_limit`은 쓸 수 없음(`build`에서 에러) |
| `.body_limit(bytes)` | 본문 크기 한도 (기본 2 MiB) |
| `.build()` | 검증 후 `App` 생성. 라우트 충돌은 여기서 에러 |

동작 규칙입니다.

- 경로 끝의 `/`는 무시합니다. `/todos`와 `/todos/`는 같습니다.
- 경로는 맞는데 메서드가 다르면 `405`와 `allow` 헤더를 보냅니다.
- `HEAD`는 `GET` 라우트로 처리하고 본문을 비웁니다.
- 경로 파라미터는 퍼센트 디코딩됩니다.

## 서버

| 함수 | 내용 |
|---|---|
| `serve(addr, app)` | 기본 설정으로 실행 |
| `Server::new(app)...listen(addr)` | 설정을 바꿔서 실행 |
| `Server::new(app)...serve(listener, future)` | 리스너와 종료 시점을 직접 지정 |

```rust
Server::new(app)
    .header_read_timeout(Duration::from_secs(5))
    .shutdown_grace(Duration::from_secs(20))
    .listen("0.0.0.0:3000")
    .await
```

| 설정 | 기본값 | 의미 |
|---|---|---|
| `header_read_timeout` | 10초 | 요청 헤더를 이 시간 안에 다 보내지 않으면 연결을 끊음 |
| `shutdown_grace` | 30초 | 종료 요청 후 진행 중인 요청을 기다리는 최대 시간 |

- Ctrl-C와 `SIGTERM`(컨테이너 플랫폼이 보내는 신호) 모두에서 정상 종료합니다.
- 종료 시 새 연결은 받지 않고, 진행 중인 요청은 끝까지 처리합니다.
- HTTP/1.1과 HTTP/2를 지원합니다.
- 본문 크기 한도는 `content-length`가 있으면 읽기 전에, 없으면(chunked) 읽는 도중에 적용됩니다.
- TLS는 `tls` 기능의 `Server::tls`로 켜거나, 앞단의 프록시(로드밸런서, nginx 등)에서 처리합니다. ([WebSocket과 TLS](16-websocket-tls.md))
- 요청 처리 시간 제한은 `middleware::timeout`으로 겁니다.

## 프레임워크에서 코어 쓰기

`Application::configure`로 `Router`에 직접 접근합니다.

```rust
Application::create::<AppModule>()
    .await?
    .configure(|router| router.body_limit(10 * 1024 * 1024).get("/health", health))
    .listen("0.0.0.0:3000")
    .await
```

`Server::max_connections(n)`으로 동시 연결 수를 제한할 수 있습니다. 기본은 제한 없음입니다.

서버 설정은 `server`로 바꿉니다. 수명 주기 훅도 그대로 실행됩니다.

```rust
Application::create::<AppModule>()
    .await?
    .server(|server| server.shutdown_grace(Duration::from_secs(60)))
    .listen("0.0.0.0:3000")
    .await
```
