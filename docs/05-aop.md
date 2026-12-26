# AOP: 횡단 관심사

로깅, 인증, 측정, 감사처럼 여러 곳에 걸치는 코드를 본문과 분리하는 방법입니다.

## 네 가지 도구

| 도구 | 적용 범위 | 대표 용도 | 붙이는 법 |
|---|---|---|---|
| 미들웨어 | 모든 요청 (라우트 매칭 전) | 로깅, CORS, 타임아웃, 요청 ID | `Application::middleware(f)` |
| 가드 | 컨트롤러/라우트 | 인증, 권한 | `#[guard(G)]` |
| 인터셉터 | 컨트롤러/라우트 | 응답 가공, 캐시, 측정 | `#[intercept(I)]` |
| 애스펙트 | 임의의 `async` 메서드 | 서비스 계층의 추적, 감사 | `#[around(A)]` |

고르는 기준입니다.

- HTTP와 무관한 서비스 메서드에 걸고 싶다 → **애스펙트**
- 요청을 막을지 말지만 정한다 → **가드**
- 특정 라우트의 요청/응답을 감싼다 → **인터셉터**
- 매칭되지 않은 요청(404)까지 포함해 전부 → **미들웨어**

## 실행 순서

```text
미들웨어 (추가한 순서)
  └ 가드 (컨트롤러 → 라우트)
      └ 인터셉터 (컨트롤러 → 라우트, 바깥에서 안으로)
          └ 인자 추출과 검증
              └ 컨트롤러 메서드
                  └ 애스펙트 (적은 순서, 바깥에서 안으로)
                      └ 서비스 메서드 본문
```

- 가드가 거부하면 그 뒤는 실행되지 않습니다.
- 인터셉터와 애스펙트는 돌아올 때 역순으로 빠져나옵니다.

## 미들웨어

`async fn(Request, Next) -> impl IntoResponse` 형태의 함수입니다.

```rust
async fn server_header(req: Request, next: Next) -> Response {
    let mut response = next.run(req).await;
    response.headers.insert("server", "rest.rs".parse().unwrap());
    response
}

Application::create::<AppModule>()
    .await?
    .middleware(request_id)
    .middleware(logger)
    .middleware(cors(Cors::new().allow_origin("https://app.example.com")))
    .middleware(timeout(Duration::from_secs(30)))
    .middleware(server_header)
    .listen("0.0.0.0:3000")
    .await
```

기본 제공 미들웨어 (`rest_rs::middleware`):

| 이름 | 하는 일 |
|---|---|
| `logger` | 메서드, 경로, 상태, 소요 시간을 `tracing`으로 기록 |
| `request_id` | `x-request-id`를 받거나 생성해 요청과 응답에 붙임 |
| `timeout(Duration)` | 시간이 넘으면 `503` |
| `cors(Cors)` | preflight 응답과 CORS 헤더. 기본은 모든 출처 차단 |
| `compression` | 클라이언트가 gzip을 받으면 응답 본문을 압축 |
| `security_headers` | 브라우저 보안 헤더 추가 ([설명](13-web-essentials.md)) |
| `rate_limit(RateLimit)` | 클라이언트별 요청 수 초과 시 `429` ([설명](13-web-essentials.md)) |
| `concurrency_limit(n)` | 동시 요청이 `n`을 넘으면 `503` ([동시성 모델](12-concurrency.md)) |

- `request_id`를 `logger`보다 먼저 추가해야 로그에 ID가 찍힙니다.
- `compression`은 1 KiB 이상의 텍스트 계열 본문(`text/*`, JSON, JavaScript, XML, SVG)만 압축합니다. 이미지, 스트리밍 응답, 이미 인코딩된 응답은 그대로 둡니다.
- `compression`은 가장 나중에 추가합니다. 다른 미들웨어가 본문을 다 만든 뒤에 압축해야 하기 때문입니다.
- `Cors`에서 `allow_any_origin`과 `allow_credentials`를 함께 쓰면 부팅 때 panic합니다. 임의의 사이트가 사용자 쿠키로 요청할 수 있게 되기 때문입니다.

## 가드

```rust
#[injectable]
pub struct AuthGuard {
    tokens: Arc<TokenService>,
}

impl Guard for AuthGuard {
    async fn check(&self, req: &mut Request) -> Result<()> {
        let token = req.header("authorization").ok_or_else(|| Error::unauthorized("missing token"))?;
        let user = self.tokens.verify(token).await?;
        req.insert(user);
        Ok(())
    }
}
```

- `Ok(())`면 통과, `Err`면 그 에러가 응답이 됩니다.
- 가드는 provider이므로 다른 provider를 주입받을 수 있습니다.

## 인터셉터

```rust
#[injectable]
pub struct ResponseTime;

impl Interceptor for ResponseTime {
    async fn intercept(&self, req: Request, next: Next) -> Response {
        let started = Instant::now();
        let mut response = next.run(req).await;
        if let Ok(value) = started.elapsed().as_micros().to_string().parse() {
            response.headers.insert("x-response-time", value);
        }
        response
    }
}
```

- `next.run(req)` 앞이 "전", 뒤가 "후"입니다.
- `next`를 호출하지 않고 응답을 반환하면 핸들러가 실행되지 않습니다. (캐시 등)
- 실패한 요청도 `Response`로 보입니다. `response.status`로 구분합니다.

## 애스펙트

메서드 호출을 감쌉니다. Spring의 `@Around`에 해당합니다.

```rust
pub struct Timed;

impl Aspect for Timed {
    async fn around<T, F>(&self, point: JoinPoint<T>, call: F) -> T
    where
        F: Future<Output = T> + Send,
        T: Send,
    {
        let started = Instant::now();
        let output = call.await;
        tracing::info!(target_type = point.target, method = point.method, elapsed = ?started.elapsed());
        output
    }
}

impl TodoService {
    #[around(Timed)]
    pub async fn create(&self, input: CreateTodo) -> Result<Todo> { /* ... */ }
}
```

- `call`이 원래 메서드 본문입니다. `call.await` 앞뒤에 코드를 넣습니다.
- `point.target`은 타입 이름, `point.method`는 메서드 이름입니다.
- 컴파일 타임에 엮입니다. 프록시나 리플렉션이 없습니다.
- `async fn`에만 쓸 수 있습니다.

### 의존성이 있는 애스펙트

애스펙트를 provider로 만들고 필드로 주입받아 `self.필드`로 지정합니다.

```rust
#[injectable]
pub struct Audit {
    log: Arc<AuditLog>,
}

impl Aspect for Audit { /* ... */ }

#[injectable]
pub struct PaymentService {
    audit: Arc<Audit>,
}

impl PaymentService {
    #[around(self.audit, Timed)]
    pub async fn charge(&self, amount: u64) -> Result<Receipt> { /* ... */ }
}
```

- 여러 개를 적으면 첫 번째가 가장 바깥입니다.
- `Audit`은 모듈의 `providers(...)`에 적어야 합니다.

### 기본 제공

- `rest_rs::Traced`: 호출, 소요 시간, 실패 여부를 `debug` 레벨로 기록합니다.

### 결과에 따라 다르게 동작하기

`point.failed(&output)`는 메서드가 `Result`를 반환하고 그 값이 `Err`일 때만 `true`입니다.

```rust
impl Aspect for Transactional {
    async fn around<T, F>(&self, point: JoinPoint<T>, call: F) -> T
    where
        F: Future<Output = T> + Send,
        T: Send,
    {
        self.begin().await;
        let output = call.await;
        if point.failed(&output) {
            self.rollback().await;
        } else {
            self.commit().await;
        }
        output
    }
}
```

- 에러 횟수 집계, 실패 시 알림, 커밋/롤백 같은 애스펙트를 이 방식으로 만듭니다.
- `Result`가 아닌 타입을 반환하는 메서드는 항상 `false`입니다.
- 실제 DB 트랜잭션은 직접 만들 필요가 없습니다. `sqlx` 기능의 `#[transactional(self.db)]`를 씁니다. ([데이터베이스](18-database.md))
- 애스펙트와 함께 쓸 때는 `#[around(..)]`를 `#[transactional(..)]` 위에 적습니다. 애스펙트가 롤백된 `Err`까지 봅니다.
- 반환 타입 안쪽에 `impl Trait`가 있는 메서드(`Result<impl Iterator>`)에는 `#[around]`를 쓸 수 없습니다. 타입 이름을 적거나 `Box<dyn ..>`로 바꿉니다.
- `#[around(self.field)]`는 `&self` 메서드에서 씁니다.

## 재시도

`#[retry]`는 `Err`를 반환한 `async` 메서드를 다시 실행합니다.

```rust
impl PaymentClient {
    #[retry(times = 3, delay_ms = 100, when = is_transient)]
    pub async fn charge(&self, order: OrderId, amount: u64) -> Result<Receipt, GatewayError> {
        self.http.post(/* ... */).await
    }
}

fn is_transient(error: &GatewayError) -> bool {
    matches!(error, GatewayError::Timeout | GatewayError::Unavailable)
}
```

| 옵션 | 의미 | 기본값 |
|---|---|---|
| `times` | 첫 시도를 포함한 총 시도 횟수 (2 이상) | 필수 |
| `delay_ms` | 두 번째 시도 전 대기 시간. 매번 두 배, 최대 30초 | 0 |
| `when` | 재시도할 에러인지 판단하는 `fn(&E) -> bool` | 항상 재시도 |

- 메서드는 `Result`를 반환해야 합니다.
- 모든 인자는 `Clone`이어야 합니다. 시도마다 복사본을 쓰기 때문입니다. 참조(`&T`)는 그대로 됩니다.
- 에러 타입은 `Debug`여야 합니다. 실패한 시도는 `warn` 레벨로 기록됩니다.
- **반복해도 안전한 작업에만 씁니다.** 결제처럼 중복되면 안 되는 호출에는 멱등 키가 필요합니다.
- `when`을 지정해 일시적 오류만 재시도합니다. 입력 오류(4xx)를 재시도하면 부하만 늘어납니다.

### 애스펙트와 함께 쓰기

위에 적은 것이 바깥입니다.

```rust
#[around(Traced)]       // 재시도 전체를 한 번의 호출로 측정
#[retry(times = 3)]
pub async fn fetch(&self, id: u64) -> Result<Item> { /* ... */ }
```

## 애스펙트의 한계

- 애스펙트(`#[around]`) 자체는 본문을 다시 실행할 수 없습니다. 재시도는 `#[retry]`를 씁니다.
- 애스펙트는 에러의 내용(어떤 에러인지)은 볼 수 없고, 실패 여부만 알 수 있습니다.
