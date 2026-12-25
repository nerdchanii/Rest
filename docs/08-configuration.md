# 설정

## 설정 provider

설정은 부팅 때 한 번 읽는 provider로 만듭니다.

```rust
use rest_rs::env;
use rest_rs::prelude::*;

pub struct AppConfig {
    pub database_url: String,
    pub max_todos_per_user: usize,
    pub sentry_dsn: Option<String>,
}

#[injectable]
impl AppConfig {
    fn new() -> Result<Self> {
        Ok(Self {
            database_url: env::required("DATABASE_URL")?,
            max_todos_per_user: env::or("MAX_TODOS_PER_USER", 100)?,
            sentry_dsn: env::optional("SENTRY_DSN")?,
        })
    }
}

#[module(providers(AppConfig), exports(AppConfig))]
pub struct ConfigModule;
```

| 함수 | 변수가 없을 때 | 값이 잘못됐을 때 |
|---|---|---|
| `env::required::<T>(name)` | 에러 | 에러 |
| `env::or(name, default)` | 기본값 | 에러 |
| `env::optional::<T>(name)` | `None` | 에러 |

- `T`는 `FromStr`을 구현한 타입이면 됩니다.
- 에러면 앱이 부팅 중에 멈추고, 메시지에 변수 이름이 나옵니다.

```text
failed to build `app::config::AppConfig`: 500 Internal Server Error: environment variable `DATABASE_URL` is not set
```

## 사용

다른 모듈에서는 import해서 주입받습니다.

```rust
#[module(imports(ConfigModule::{AppConfig}), providers(TodoService))]
pub struct TodoModule;

#[injectable]
pub struct TodoService {
    config: Arc<AppConfig>,
}
```

## 규칙

- 환경 변수는 설정 provider 안에서만 읽습니다. 서비스에서 `std::env::var`를 직접 부르지 않습니다.
- `.env` 파일 로딩은 내장하지 않았습니다. 필요하면 `main`에서 `dotenvy` 같은 크레이트를 먼저 호출합니다.
- 테스트에서는 `override_with::<AppConfig>(Arc::new(AppConfig { .. }))`로 교체합니다. ([테스트](09-testing.md))
