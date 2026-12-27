# HTTP 클라이언트: `rest-rs-client`

다른 서비스를 호출할 때 씁니다. 결제 API, 사내 마이크로서비스, 인증 서버 등.

```toml
rest-rs-client = { git = "https://github.com/nerdchanii/Rest" }
```

## 기본 사용

```rust
use rest_rs::prelude::*;
use rest_rs_client::HttpClient;

#[injectable]
pub struct RateService {
    http: Arc<HttpClient>,
}

impl RateService {
    pub async fn usd(&self) -> Result<Rate> {
        self.http
            .get("https://rates.example.com/usd")
            .send_json()          // 2xx 확인 + JSON 파싱
            .await
    }
}

#[module(providers(HttpClient, RateService))]
pub struct RateModule;
```

- `HttpClient`는 provider입니다. `Arc<HttpClient>`로 주입받습니다.
- 연결 풀을 공유하므로 앱에 하나만 둡니다.

## 요청 만들기

```rust
let created: Order = self.http
    .post("https://api.example.com/orders")
    .bearer(&token)                          // authorization: Bearer ..
    .header("idempotency-key", &key)
    .query(&[("dry_run", "true")])
    .json(&new_order)
    .timeout(Duration::from_secs(3))         // 이 호출만 다른 제한 시간
    .send_json()
    .await?;
```

| 메서드 | 의미 |
|---|---|
| `get` `post` `put` `patch` `delete` | 요청 시작 |
| `.json(&body)` | JSON 본문 |
| `.body(bytes)` | 본문 그대로 |
| `.query(&params)` | 쿼리 문자열 |
| `.bearer(token)` / `.header(name, value)` | 헤더 |
| `.timeout(d)` | 이 호출의 제한 시간 |
| `.send_json::<T>()` | 보내고, 2xx 확인, JSON으로 읽기 |
| `.send()` | 보내고 응답을 그대로 받기 |

## 응답 직접 다루기

```rust
let response = self.http.get(&url).send().await?;
if response.status() == StatusCode::NOT_FOUND {
    return Ok(None);                         // 상대의 404는 정상 흐름
}
let user: User = response.success()?.json().await?;
```

- `send()`는 상대가 에러 상태로 답해도 `Ok`입니다. 상태를 보고 직접 처리합니다.
- `success()`는 2xx가 아니면 `502`로 바꿉니다.

## 실패가 바뀌는 방식

핸들러에서 `?`로 그대로 올리면 됩니다.

| 상황 | 클라이언트가 받는 응답 |
|---|---|
| 제한 시간 초과 | `504 Gateway Timeout` |
| 연결 실패, DNS 실패, 잘못된 URL | `502 Bad Gateway` |
| `success()`에서 2xx가 아님 | `502 Bad Gateway` |
| JSON 모양이 다름 | `502 Bad Gateway` |
| 응답이 크기 제한 초과 | `502 Bad Gateway` |

- 상대 서비스의 상태 코드와 본문은 **클라이언트에게 보내지 않습니다.** 로그에만 남습니다.
- 로그에는 `GET api.example.com/orders`처럼 메서드·호스트·경로만 남습니다. 쿼리 문자열은 토큰이 들어 있을 수 있어 남기지 않습니다.

## 설정

```rust
let http = HttpClient::builder()
    .base_url("https://api.example.com/v1")   // get("/users") → .../v1/users
    .timeout(Duration::from_secs(10))
    .connect_timeout(Duration::from_secs(2))
    .max_response_bytes(1024 * 1024)
    .user_agent("orders/1.0")
    .build()?;
```

| 설정 | 기본값 |
|---|---|
| `timeout` (본문까지 전체) | 30초 |
| `connect_timeout` | 5초 |
| `max_response_bytes` | 10 MiB |
| `base_url` | 없음 |

- 사내 인증 기관이 서명한 서버는 `.trust_certificate_pem(pem)`으로 신뢰 목록에 추가합니다.
- 상대 서버가 지원하면 양자내성 키 교환(X25519MLKEM768)을 씁니다([HTTPS](16-websocket-tls.md)).
- 서비스마다 설정이 다르면 직접 만든 클라이언트를 감싸는 provider를 둡니다.

```rust
pub struct PaymentsApi(HttpClient);

#[injectable]
impl PaymentsApi {
    fn new(config: Arc<AppConfig>) -> Result<Self> {
        Ok(Self(HttpClient::builder().base_url(&config.payments_url).build()?))
    }
}
```

## 추적 이어 붙이기

- `trace_context` 미들웨어(또는 `rest-rs-otel`)를 쓰면 호출마다 `traceparent` 헤더가 자동으로 붙습니다.
- 상대 서비스의 로그·스팬이 같은 추적에 묶입니다. [추적](22-opentelemetry.md) 참고.

## 인증 서버 키 자동 갱신: `RemoteJwks`

`jwks` 기능을 켭니다.

```toml
rest-rs-client = { git = "https://github.com/nerdchanii/Rest", features = ["jwks"] }
```

```rust
use rest_rs_client::{HttpClient, RemoteJwks};

let jwks = RemoteJwks::new(HttpClient::new()?, "https://login.example.com/.well-known/jwks.json");
let verifier = Arc::new(
    jwks.verifier().await?                    // 부팅 때 받기. 실패하면 앱이 시작되지 않음
        .issuer("https://login.example.com/")
        .audience("my-api"),
);
jwks.refresh_every(Duration::from_secs(3600), verifier.clone());   // 1시간마다 다시 받기
```

- 인증 서버가 키를 바꿔도 재시작 없이 따라갑니다.
- 갱신에 실패하면 기존 키를 그대로 씁니다. 다음 주기에 다시 시도합니다.
- `https://` 주소만 받습니다(개발용 `http://localhost` 제외). 평문으로 받은 키는 중간에서 바꿔치기할 수 있습니다.
- 토큰 검증 자체는 [인증](17-auth.md)의 `JwtVerifier`입니다.

## 테스트

- 실제 서버 대신 `Router`로 가짜 상대 서비스를 띄웁니다.

```rust
let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
let url = format!("http://{}", listener.local_addr()?);
let fake = Router::new().get("/usd", |_req: Request| async { Json(json!({"value": 1300.0})) });
tokio::spawn(rest_rs::http::serve_with_shutdown(listener, fake.build()?, std::future::pending()));
```

- 서비스가 트레이트 뒤에 있으면 `override_with`로 통째로 바꾸는 편이 더 간단합니다([테스트](09-testing.md)).

## 아직 없는 것

- 자동 재시도. `#[retry]` 애스펙트를 서비스 메서드에 붙입니다([AOP](05-aop.md)). 멱등하지 않은 호출(POST)은 재시도하면 안 됩니다.
- 서킷 브레이커
- 응답 스트리밍. `http.inner()`로 `reqwest`를 직접 씁니다(이 경우 위 동작은 적용되지 않습니다).
