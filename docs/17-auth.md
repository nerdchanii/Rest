# 인증: JWT, 세션, 요청별 값

`auth` 기능(feature)을 켜야 합니다.

```toml
rest-rs = { git = "https://github.com/nerdchanii/Rest", features = ["auth"] }
```

| 방식 | 상태 저장 위치 | 맞는 곳 |
|---|---|---|
| JWT | 토큰 안 (서버는 저장 안 함) | 모바일 앱, 서비스 간 API |
| 세션 | 서버 (브라우저는 ID 쿠키만) | 브라우저 웹 앱 |

- 둘 다 "누구인지 확인된 뒤"의 처리만 합니다. 비밀번호 확인은 직접 구현하고, 해시 검증은 `blocking`으로 감쌉니다.

## JWT

```rust
use rest_rs::auth::Jwt;

#[derive(Serialize, Deserialize, Clone)]
pub struct Claims {
    pub sub: String,
    pub role: String,
}

pub struct Tokens(Jwt);

#[injectable]
impl Tokens {
    fn new(config: Arc<AppConfig>) -> Result<Self> {
        Ok(Self(Jwt::hs256(&config.jwt_secret)?))
    }

    pub fn issue(&self, claims: &Claims) -> Result<String> {
        self.0.sign(claims, Duration::from_secs(15 * 60))
    }
}
```

| 동작 | 내용 |
|---|---|
| `Jwt::hs256(secret)?` | 비밀 키가 32바이트 미만이면 부팅 실패 |
| `jwt.sign(&claims, ttl)?` | 토큰 발급. `iat`, `exp`가 자동으로 들어감 |
| `jwt.verify::<Claims>(token)?` | 검증 후 클레임 반환. 실패는 전부 `401` |

- **모든 토큰은 만료됩니다.** `exp` 없는 토큰은 거절합니다.
- **`HS256`만 받습니다.** 토큰이 알고리즘을 고를 수 없습니다(`alg: none` 공격 차단).
- 실패 이유(만료, 서명 불일치 등)는 구분해서 알려주지 않습니다.
- 토큰은 서명만 되고 암호화되지 않습니다. 가진 사람은 내용을 읽을 수 있으므로 민감한 값은 넣지 않습니다.
- **만료 전에는 취소할 수 없습니다.** 수명을 짧게(예: 15분) 잡습니다. 로그아웃 즉시 무효화가 필요하면 세션을 씁니다.
- 비밀 키는 환경 변수에서 읽고, 모든 인스턴스가 같은 값을 써야 합니다.

### 외부 인증 서버의 토큰 검증

Auth0, Cognito, Keycloak, Google, Supabase처럼 다른 곳에서 발급한 토큰은 `JwtVerifier`로 검증합니다. `jwks` 기능을 켭니다.

```toml
rest-rs = { git = "https://github.com/nerdchanii/Rest", features = ["jwks"] }
```

```rust
use rest_rs::auth::JwtVerifier;

// jwks_json: 인증 서버의 /.well-known/jwks.json 응답 본문
let verifier = JwtVerifier::from_jwks(&jwks_json)?
    .issuer("https://example.auth0.com/")
    .audience("https://api.example.com");

let claims: Claims = verifier.verify(token)?;   // 실패하면 401
```

| 검사 | 내용 |
|---|---|
| 서명 | `RS256`, `ES256`. 토큰의 `kid`로 키를 고름 |
| 알고리즘 | 키 종류와 토큰의 `alg`가 맞아야 함. `none`, `HS256`은 항상 거절 |
| `exp` | 필수 |
| `nbf` | 있으면 검사. 숫자가 아니면 거절 |
| `iss`, `aud` | 설정했을 때만 검사 |

- **`issuer`와 `audience`를 둘 다 설정하세요.** 안 하면 같은 인증 서버가 다른 앱용으로 발급한 토큰도 통과합니다.
- 이 타입은 네트워크 요청을 하지 않습니다. JWKS를 받아 오고 주기적으로 갱신하는 일은 `rest-rs-client`의 `RemoteJwks`가 합니다([HTTP 클라이언트](21-http-client.md)).
- 직접 받을 때: 인증 서버가 키를 바꾸면 `verifier.replace_keys(&new_json)?`로 교체합니다. 실패하면 기존 키가 유지됩니다.
- 서버 시계가 조금 다르면 `leeway_seconds(30)`으로 여유를 줍니다.
- 서명(발급)은 지원하지 않습니다. 직접 발급하는 토큰은 `Jwt`(HS256)를 씁니다.

### 아직 없는 것

- `Jwt`(HS256)의 `iss`, `aud` 자동 검사. 클레임 구조체에 넣고 직접 비교합니다.
- 리프레시 토큰

## 요청별 값: `#[from]`과 `#[extract]`

토큰을 검증해 사용자 정보로 바꾸는 일은 요청마다 일어나고, 주입받은 의존성이 필요합니다. `Provide<T>`를 구현하면 핸들러 인자로 바로 받을 수 있습니다.

```rust
impl Provide<Claims> for Tokens {
    async fn provide(&self, req: &mut Request) -> Result<Claims> {
        let token = req.bearer_token().ok_or_else(|| Error::unauthorized("missing token"))?;
        self.0.verify(token)
    }
}

#[injectable]
pub struct ProfileController {
    tokens: Arc<Tokens>,
    profiles: Arc<ProfileService>,
}

#[controller("/profile")]
impl ProfileController {
    #[get]
    async fn me(&self, #[from(self.tokens)] claims: Claims) -> Result<Json<Profile>> {
        Ok(Json(self.profiles.find(&claims.sub).await?))
    }
}
```

| 인자 | 값을 만드는 것 | 의존성 |
|---|---|---|
| `#[from(self.field)] v: T` | 컨트롤러에 주입된 provider의 `Provide<T>` | 사용 가능 |
| `#[extract] v: T` | `T`의 `FromRequest` | 없음 (요청만 사용) |
| `#[ext] v: T` | 가드·미들웨어가 미리 넣어 둔 값 | 가드 쪽에서 사용 |

```rust
impl FromRequest for Pagination {
    async fn from_request(req: &mut Request) -> Result<Self> {
        let raw: RawPagination = req.query()?;
        Ok(Self { page: raw.page.unwrap_or(1), size: raw.size.unwrap_or(20).min(100) })
    }
}

#[get]
async fn list(&self, #[extract] page: Pagination) -> Json<Vec<Item>> { /* ... */ }
```

- 값은 요청마다 새로 만들어집니다. 한 요청 안에서 캐시되지 않으므로, 인자 두 곳에서 받으면 두 번 만들어집니다.
- 여러 라우트에 일괄 적용하고 접근 자체를 막으려면 가드 + `#[ext]`가 낫습니다. 특정 핸들러에서만 값이 필요하면 `#[from]`이 간단합니다.
- provider 자체는 여전히 싱글턴입니다. 요청마다 새 인스턴스가 만들어지는 provider(NestJS의 `Scope.REQUEST`)는 없습니다.

## 세션

```rust
use rest_rs::auth::{MemorySessionStore, SessionStore, Sessions};

#[derive(Serialize, Deserialize)]
pub struct Login {
    pub user_id: u64,
}

#[controller("/auth")]
impl AuthController {
    #[post("/login")]
    async fn login(&self, #[body(validate)] dto: LoginDto) -> Result<Response> {
        let user = self.users.check_password(&dto).await?;
        let cookie = self.sessions.start(&Login { user_id: user.id }).await?;
        Ok(Response::no_content().with_cookie(cookie))
    }

    #[get("/me")]
    async fn me(&self, req: Request) -> Result<Json<User>> {
        let login = self.sessions.load::<Login>(&req).await?;
        let login = login.ok_or_else(|| Error::unauthorized("sign in first"))?;
        Ok(Json(self.users.find(login.user_id).await?))
    }

    #[post("/logout")]
    async fn logout(&self, req: Request) -> Result<Response> {
        Ok(Response::no_content().with_cookie(self.sessions.end(&req).await?))
    }
}

#[module(
    providers(Sessions, UserService),
    binds(dyn SessionStore => MemorySessionStore),
    controllers(AuthController)
)]
pub struct AuthModule;
```

| 동작 | 내용 |
|---|---|
| `sessions.start(&data).await?` | 새 세션을 만들고 설정할 쿠키를 반환 |
| `sessions.load::<T>(&req).await?` | 세션 데이터. 없거나 만료면 `None` |
| `sessions.update(&req, &data).await?` | 데이터 교체 (ID 유지, 유효 시간 갱신) |
| `sessions.end(&req).await?` | 세션 삭제 후 쿠키 제거용 쿠키를 반환 |

- 쿠키에는 256비트 무작위 ID만 들어갑니다. 데이터는 서버에 있습니다.
- 쿠키는 `HttpOnly`, `Secure`, `SameSite=Lax`입니다. 로컬 HTTP 개발에서는 `Sessions::new(store).secure(false)`로 만든 provider를 씁니다.
- 기본 유효 시간(`ttl`)은 24시간, 쿠키 이름은 `session`입니다.
- **최대 수명(`max_lifetime`)은 기본 30일입니다.** `update`로 계속 갱신해도 시작 후 이 시간이 지나면 끝납니다. 훔친 세션을 영원히 유지할 수 없게 합니다.
- 설정: `Sessions::new(store).ttl(..).max_lifetime(..)`
- **로그인할 때마다 `start`를 호출합니다.** 새 ID가 발급되어 세션 고정 공격을 막습니다.
- 로그아웃하면 서버에서 즉시 지워집니다. 훔친 쿠키도 더는 쓸 수 없습니다.

- 저장소를 직접 구현한다면 `replace`(있을 때만 교체)도 구현하는 것이 좋습니다. 기본 구현은 조회 후 저장이라, 동시에 로그아웃한 세션이 되살아날 틈이 있습니다. 내장 메모리 저장소와 Redis 저장소는 한 번에 처리합니다.

### 저장소

| 저장소 | 특징 |
|---|---|
| `MemorySessionStore` | 프로세스 메모리. 재시작하면 사라지고 인스턴스 간 공유 안 됨 |
| 직접 구현 (`SessionStore`) | Redis, DB 등. 여러 인스턴스 운영에 필요 |

```rust
#[async_trait]
impl SessionStore for RedisSessionStore {
    async fn save(&self, id: &str, data: String, ttl: Duration) -> Result<()> { /* SET id data EX ttl */ }
    async fn load(&self, id: &str) -> Result<Option<String>> { /* GET id */ }
    async fn delete(&self, id: &str) -> Result<()> { /* DEL id */ }
}
```

- Redis 구현체는 `rest-rs-redis` 크레이트에 있습니다([생태계](20-ecosystem.md)). 다른 저장소는 위 트레이트를 구현해 `binds`로 바꿔 끼웁니다.
- 세션 쿠키로 인증하면 CSRF 방어가 필요합니다. `SameSite=Lax`와 JSON `content-type` 검사가 기본 방어이고, WebSocket에는 `allow_origins`를 설정합니다.
