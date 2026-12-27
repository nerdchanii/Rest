# 데이터베이스와 트랜잭션

`sqlx` 기능(feature)을 켜고, 쓰는 드라이버로 sqlx를 직접 추가합니다.

```toml
rest-rs = { git = "https://github.com/nerdchanii/Rest", features = ["sqlx"] }
sqlx = { version = "0.9", features = ["runtime-tokio", "postgres"] }
```

- PostgreSQL, MySQL, SQLite 모두 같은 방식으로 씁니다. 아래 예제의 `Postgres`만 바꾸면 됩니다.
- 쿼리 작성은 sqlx 그대로입니다. Rest.rs는 연결 풀 주입과 트랜잭션 범위만 제공합니다.

## 연결 설정

설정 provider에 `DbSettings`를 구현하고 바인딩합니다.

```rust
use rest_rs::db::{Db, DbSettings};
use sqlx::Postgres;

impl DbSettings for AppConfig {
    fn url(&self) -> String {
        self.database_url.clone()
    }

    fn max_connections(&self) -> u32 {
        20 // 기본값 10
    }
}

#[module(
    imports(ConfigModule::{AppConfig}),   // 가져온 인스턴스를 그대로 바인딩
    providers(Db<Postgres>),
    binds(dyn DbSettings => AppConfig),
    exports(Db<Postgres>)
)]
pub struct DatabaseModule;
```

- DB에 연결할 수 없으면 부팅이 실패합니다.
- `binds`를 빠뜨리면 컴파일 에러가 납니다.

## 쿼리

- sqlx 0.9는 실행 중에 조립한 SQL 문자열(`format!`)을 받지 않습니다. 쿼리는 문자열 리터럴로 쓰고 값은 `.bind(..)`로 넣습니다. 조건이 달라지는 쿼리는 `sqlx::QueryBuilder`를 씁니다.

모든 쿼리는 `db.conn()`으로 얻은 연결에서 실행합니다.

```rust
#[injectable]
pub struct AccountRepository {
    db: Arc<Db<Postgres>>,
}

impl AccountRepository {
    pub async fn add(&self, id: i64, amount: i64) -> Result<()> {
        sqlx::query("UPDATE accounts SET balance = balance + $1 WHERE id = $2")
            .bind(amount)
            .bind(id)
            .execute(&mut *self.db.conn().await?)
            .await?;
        Ok(())
    }

    pub async fn balance(&self, id: i64) -> Result<i64> {
        Ok(sqlx::query_scalar("SELECT balance FROM accounts WHERE id = $1")
            .bind(id)
            .fetch_one(&mut *self.db.conn().await?)
            .await?)
    }
}
```

- `conn()`은 트랜잭션 안에서는 그 트랜잭션의 연결을, 밖에서는 풀의 연결을 돌려줍니다.
- 그래서 리포지토리는 트랜잭션을 전혀 몰라도 됩니다.
- sqlx 에러는 `?`로 `500`이 됩니다. 내용은 로그에만 남습니다.
- **값은 항상 `.bind()`로 넣습니다.** 문자열로 SQL을 조립하면 SQL 인젝션이 생깁니다.

## 트랜잭션

`#[transactional]`은 `rest_rs::prelude::*`에 들어 있습니다(`sqlx` 기능을 켰을 때).

```rust
#[injectable]
pub struct TransferService {
    db: Arc<Db<Postgres>>,
    accounts: Arc<AccountRepository>,
}

impl TransferService {
    /// 둘 다 반영되거나, 둘 다 반영되지 않는다.
    #[transactional(self.db)]
    pub async fn transfer(&self, from: i64, to: i64, amount: i64) -> Result<()> {
        self.accounts.add(from, -amount).await?;
        if self.accounts.balance(from).await? < 0 {
            return Err(Error::conflict("insufficient funds"));
        }
        self.accounts.add(to, amount).await
    }
}
```

| 결과 | 동작 |
|---|---|
| `Ok` 반환 | 커밋 |
| `Err` 반환 (`?`, `return Err`) | 롤백 |
| panic | 롤백 |
| 커밋 실패 | 메서드가 `Err`를 반환 |

- 메서드는 `async`이고 `Result`를 반환해야 합니다.
- 에러 타입은 `From<sqlx::Error>`여야 합니다. `rest_rs::Error`는 해당됩니다.
- 트랜잭션 안에서 호출된 다른 `#[transactional]` 메서드는 **같은 트랜잭션에 합류**합니다. 가장 바깥 메서드가 커밋을 결정합니다.
- 매크로 없이 `self.db.transaction(async { ... }).await`로도 쓸 수 있습니다.

### 주의할 점

- **`tokio::spawn`으로 넘긴 작업은 트랜잭션 밖입니다.** 트랜잭션은 현재 태스크에 묶입니다.
- **`conn()`으로 받은 연결을 트랜잭션 밖으로 내보내지 않습니다**(다른 태스크로 이동, 필드에 저장). 트랜잭션이 끝날 때 연결이 아직 잡혀 있으면 커밋하지 않고 에러를 반환합니다.
- 안쪽 메서드가 바깥 트랜잭션에 합류했다가 실패하면, 그 `Err`를 바깥으로 전달해야 롤백됩니다. 바깥에서 에러를 삼키면 커밋됩니다.
- **`conn()`을 변수에 잡아 두지 않습니다.** 트랜잭션 안에서 연결을 잡은 채 `conn()`을 또 부르면 영원히 기다립니다. 쿼리마다 `&mut *self.db.conn().await?`로 씁니다.
- 트랜잭션 안에서 `tokio::join!`으로 쿼리를 동시에 실행해도 연결은 하나라 차례로 실행됩니다.
- `db.pool()`에 직접 실행한 쿼리는 트랜잭션에 참여하지 않습니다.
- 트랜잭션 안에서 외부 API를 호출하지 않습니다. 롤백해도 외부 호출은 되돌릴 수 없고, 그동안 DB 연결과 락을 잡고 있습니다.
- `#[retry]`와 함께 쓸 때는 `#[retry]`를 위에 둡니다. 실패한 트랜잭션 전체를 다시 실행합니다.
- 격리 수준 설정, 중첩 세이브포인트, 읽기 전용 트랜잭션은 없습니다. 필요하면 `db.pool().begin()`으로 sqlx 트랜잭션을 직접 씁니다.

## 수명 주기와 헬스 체크

```rust
impl Lifecycle for Migrations {
    async fn on_start(&self) -> Result<()> {
        sqlx::migrate!().run(self.db.pool()).await?;
        Ok(())
    }

    async fn on_shutdown(&self) {
        self.db.close().await;
    }
}

#[get("/ready")]
async fn ready(&self) -> Report {
    Report::new().check("database", self.db.ping().await)
}
```

- `sqlx::migrate!`를 쓰려면 sqlx의 `migrate` 기능을 켭니다.

## 테스트

- 가장 쉬운 방법은 설정을 교체하는 것입니다. 테스트마다 임시 파일을 가리키는 `AppConfig`를 넣으면 `Db`는 평소대로 만들어집니다.

```rust
let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.db"));
let _ = std::fs::remove_file(&path);
let config = AppConfig {
    database_url: format!("sqlite://{}?mode=rwc", path.display()),   // mode=rwc: 파일이 없으면 만듦
    ..AppConfig::for_tests()
};
let app = Application::builder::<AppModule>()
    .override_with::<AppConfig>(Arc::new(config))
    .create()
    .await?;
```

- 테이블은 `Lifecycle::on_start`에서 `CREATE TABLE IF NOT EXISTS ..`로 만들거나 `sqlx::migrate!`를 씁니다. 전체 예는 `examples/blog`에 있습니다.
- `sqlite::memory:`는 연결마다 다른 DB가 되므로 풀과 함께 쓰지 않습니다. 임시 파일을 씁니다.
- 리포지토리를 트레이트로 두고 가짜 구현을 바인딩하면 DB 없이 서비스 로직을 테스트할 수 있습니다([테스트](09-testing.md)).
