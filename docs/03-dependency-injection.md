# 의존성 주입과 모듈

## provider 만들기

방법은 두 가지이고, 상태가 있느냐로 고릅니다.

### 의존성만 있는 경우: struct에 붙임

모든 필드는 `Arc<T>`여야 합니다.

```rust
#[injectable]
pub struct TodoService {
    todos: Arc<dyn TodoRepository>,
    config: Arc<AppConfig>,
}
```

### 자체 상태가 있는 경우: `impl`에 붙임

`new`가 생성자입니다.

```rust
pub struct Database {
    pool: Pool,
}

#[injectable]
impl Database {
    async fn new(config: Arc<AppConfig>) -> Result<Self> {
        Ok(Self { pool: Pool::connect(&config.database_url).await? })
    }
}
```

- `new`의 인자는 모두 `Arc<T>`입니다.
- `async`여도 됩니다.
- `Self` 또는 `Result<Self, E>`를 반환합니다. 에러면 앱이 부팅 중에 멈춥니다.

## provider의 수명

- 모든 provider는 싱글턴입니다. 모듈당 인스턴스 하나가 부팅 때 만들어집니다.
- 요청마다 달라지는 값(로그인 사용자 등)은 provider가 아니라 `Request`에 넣습니다. ([컨트롤러](04-controllers.md)의 `#[ext]`)

## 모듈

```rust
#[module(
    imports(CommonModule::{AuthGuard}, HealthModule),
    providers(TodoService),
    binds(dyn TodoRepository => InMemoryTodoRepository),
    controllers(TodoController),
    exports(TodoService),
)]
pub struct TodoModule;
```

| 옵션 | 의미 |
|---|---|
| `providers(A, B)` | 이 모듈이 소유하는 provider |
| `binds(dyn Trait => Impl)` | `Arc<dyn Trait>`을 주입하면 `Impl`이 들어감 |
| `controllers(C)` | 이 모듈이 라우트를 등록하는 컨트롤러 |
| `imports(M::{A, dyn T})` | 모듈 `M`이 export한 `A`와 `dyn T`를 여기서 사용 |
| `imports(M)` | `M`의 라우트만 포함 (provider는 가져오지 않음) |
| `exports(A, dyn T)` | 다른 모듈이 import할 수 있게 공개 |
| `lifecycle(A)` | `A`의 시작/종료 훅을 실행 |

- 가드, 인터셉터, 의존성이 있는 애스펙트도 provider입니다. `providers(...)`에 적습니다.
- 한 모듈이 여러 곳에서 import되어도 한 번만 등록됩니다.

## 수명 주기 훅

시작할 때와 종료할 때 실행할 코드를 provider에 둡니다.

```rust
impl Lifecycle for Database {
    async fn on_start(&self) -> Result<()> {
        self.run_migrations().await
    }

    async fn on_shutdown(&self) {
        self.pool.close().await;
    }
}

#[module(providers(Database), exports(Database), lifecycle(Database))]
pub struct DatabaseModule;
```

| 훅 | 실행 시점 | 실패하면 |
|---|---|---|
| `on_start` | 모든 provider 생성 후, 요청을 받기 전 | 부팅 중단 |
| `on_shutdown` | 서버가 멈추고 진행 중인 요청이 끝난 뒤 | (실패할 수 없음) |

- 둘 다 선택 사항입니다. 필요한 것만 구현합니다.
- 모듈의 `lifecycle(...)`에 적어야 실행됩니다. 구현만 하고 적지 않으면 실행되지 않습니다.
- `on_shutdown`은 등록의 역순으로 실행됩니다. 나중에 만들어진 것이 먼저 정리됩니다.
- `on_shutdown`은 `listen`으로 실행한 앱에서 실행됩니다. 테스트의 `build()`에서는 실행되지 않으며, 필요하면 `build_with_shutdown()`을 씁니다. ([테스트](09-testing.md))

## 트레이트 바인딩

구현이 아니라 인터페이스에 의존하게 합니다.

```rust
#[async_trait]
pub trait TodoRepository: Send + Sync {
    async fn find(&self, id: u64) -> Result<Option<Todo>>;
}

pub struct InMemoryTodoRepository { /* ... */ }

#[injectable]
impl InMemoryTodoRepository {
    fn new() -> Self { /* ... */ }
}

#[async_trait]
impl TodoRepository for InMemoryTodoRepository {
    async fn find(&self, id: u64) -> Result<Option<Todo>> { /* ... */ }
}
```

- 트레이트에는 `Send + Sync`를 붙입니다.
- `async fn`이 있는 트레이트는 `#[async_trait]`을 트레이트와 `impl` 양쪽에 붙입니다.
- 바인딩한 구현 타입은 `providers(...)`에 다시 적지 않습니다. 트레이트로만 접근하게 하기 위해서입니다.
- 구현 타입에 수명 주기 훅이 있으면 `lifecycle(구현타입)`에 적습니다. 바인딩과 같은 인스턴스의 훅이 실행됩니다.
- **다른 모듈의 provider를 트레이트로 바인딩할 때는 그 타입을 가져옵니다**: `imports(ConfigModule::{AppConfig}), binds(dyn DbSettings => AppConfig)`. 가져온 인스턴스 하나를 그대로 씁니다. 가져오지 않으면 이 모듈이 인스턴스를 따로 하나 더 만듭니다.
- `imports(...)`의 모듈 경로는 `crate::a::B`, `::other_crate::B` 모두 됩니다.

## 컴파일 에러 읽기

필요한 것이 모듈에 없으면 이렇게 나옵니다.

```text
error[E0277]: `Db` is not available in module `UserModule`
  |
  | #[module(providers(UserService), controllers(UserController))]
  |                    ^^^^^^^^^^^ this needs `Db`, which `UserModule` neither provides nor imports
  = note: add `Db` to `providers(...)` of `UserModule`, or import it from the module that exports it: `imports(ThatModule::{Db})`
  = note: for a trait object, bind an implementation: `binds(dyn Trait => Implementation)`
```

| 메시지 | 고치는 법 |
|---|---|
| `X is not available in module M` | `M`의 `providers`에 추가하거나, `imports(Other::{X})` |
| `X is not exported by module M` | `M`의 `exports`에 추가 |
| `X cannot be injected` | `X`에 `#[injectable]` 추가 |
| `X is not a guard` / `not an interceptor` | 해당 트레이트 구현 |

## 부팅 때 잡히는 것

- **의존성 순환**: `dependency cycle: A -> B -> A` 메시지와 함께 부팅 실패
- **생성자 실패**: `failed to build X: ...` 메시지와 함께 부팅 실패
- **`on_start` 실패**: `` `on_start` of X failed: ... `` 메시지와 함께 부팅 실패

모두 `Application::create`가 `Err`를 반환하므로, 앱을 한 번 생성하는 테스트 하나로 잡을 수 있습니다.
