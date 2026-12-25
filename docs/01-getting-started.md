# 시작하기

## 설치

아직 crates.io에 게시하지 않았습니다. git 의존성으로 추가합니다.

```toml
[dependencies]
rest-rs = { git = "https://github.com/nerdchanii/Rest" }
serde = { version = "1", features = ["derive"] }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

- Rust 1.85 이상이 필요합니다.
- 코드에서는 `rest_rs`로 씁니다.

## 첫 앱

```rust
use std::sync::Arc;
use rest_rs::prelude::*;

// 1. 서비스: 비즈니스 로직
#[injectable]
pub struct GreetService;

impl GreetService {
    fn greet(&self, name: &str) -> String {
        format!("hello, {name}")
    }
}

// 2. 컨트롤러: HTTP 입출력
#[injectable]
pub struct GreetController {
    service: Arc<GreetService>,
}

#[controller("/greet")]
impl GreetController {
    #[get("/{name}")]
    async fn greet(&self, #[param] name: String) -> String {
        self.service.greet(&name)
    }
}

// 3. 모듈: 위 둘을 묶음
#[module(providers(GreetService), controllers(GreetController))]
pub struct AppModule;

// 4. 실행
#[tokio::main]
async fn main() -> Result<()> {
    Application::create::<AppModule>().await?.listen("127.0.0.1:3000").await
}
```

```bash
cargo run
```

```bash
curl localhost:3000/greet/ada
```

## 네 가지 기본 요소

| 매크로 | 붙이는 곳 | 역할 |
|---|---|---|
| `#[injectable]` | struct 또는 `impl` | 주입 가능한 provider로 만듦 |
| `#[controller("/path")]` | `impl` | 메서드를 라우트로 만듦 |
| `#[module(...)]` | 단위 struct | provider와 컨트롤러를 묶음 |
| `#[around(...)]` | `async` 메서드 | 애스펙트로 감쌈 (AOP) |

## 다음 단계

- 실제 서비스 구조는 [아키텍처](02-architecture.md)를 봅니다.
- 전체 예제는 `examples/todo`에 있습니다.

```bash
cargo run -p todo
```
