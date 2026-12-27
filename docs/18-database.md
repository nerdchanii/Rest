# 데이터베이스와 트랜잭션

쿼리를 무엇으로 쓸지에 따라 어댑터를 고릅니다.

| 쿼리 작성 | 어댑터 | 연결을 넘기는 법 |
|---|---|---|
| sqlx (SQL을 직접 작성) | `rest-rs`의 `sqlx` 기능 → `rest_rs::db::Db<Postgres>` | `&mut *self.db.conn().await?` |
| SeaORM 2 (엔티티) | `rest-rs-seaorm` 크레이트 → `rest_rs_seaorm::Db` ([아래](#seaorm)) | `&*self.db` |
| Diesel 2.4 (타입 검사되는 쿼리) | `rest-rs-diesel` 크레이트 → `rest_rs_diesel::Db<AsyncPgConnection>` ([아래](#diesel)) | `&mut *self.db.conn().await?` |

- `DbSettings`, `#[transactional]`, 트랜잭션 규칙은 어느 쪽이든 같습니다.
- 서비스가 리포지토리 트레이트에 의존하면, 어댑터를 바꿀 때 고칠 곳은 리포지토리 구현과 `Db` 타입을 적은 곳뿐입니다.
- 어댑터마다 연결 풀이 따로입니다. 서로 다른 어댑터의 쿼리를 한 트랜잭션으로 묶을 수는 없습니다.

## sqlx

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

`#[transactional]`은 `rest_rs::prelude::*`에 들어 있습니다.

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
- 에러 타입은 `From<sqlx::Error>`(SeaORM은 `From<DbErr>`, Diesel은 `From<DbError>`)여야 합니다. `rest_rs::Error`는 해당됩니다.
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

## SeaORM

```toml
rest-rs = { git = "https://github.com/nerdchanii/Rest" }
rest-rs-seaorm = { git = "https://github.com/nerdchanii/Rest" }
sea-orm = { version = "2", features = ["runtime-tokio", "sqlx-postgres"] }
```

- `rest-rs`의 `sqlx` 기능은 필요 없습니다.
- DB 종류는 `sea-orm`의 드라이버 기능(`sqlx-postgres`, `sqlx-mysql`, `sqlx-sqlite`)과 접속 주소로 정해집니다. 그래서 `Db`에 타입 인자가 없습니다.

```rust
use rest_rs::prelude::*;
use rest_rs_seaorm::{Db, DbSettings};
use sea_orm::entity::prelude::*;

#[module(
    imports(ConfigModule::{AppConfig}),
    providers(Db),
    binds(dyn DbSettings => AppConfig),
    exports(Db)
)]
pub struct DatabaseModule;

#[injectable]
pub struct SeaOrmAccounts {
    db: Arc<Db>,
}

impl SeaOrmAccounts {
    pub async fn find(&self, id: i64) -> Result<account::Model> {
        account::Entity::find_by_id(id)
            .one(&*self.db)
            .await?
            .ok_or_else(|| Error::not_found("no such account"))
    }
}
```

- SeaORM이 연결을 받는 자리에 `&*self.db`를 넘깁니다. 트랜잭션 안이면 그 트랜잭션에서, 밖이면 풀의 연결에서 실행됩니다.
- 트랜잭션은 위와 같이 `#[transactional(self.db)]`를 씁니다.
- 관계까지 함께 저장하는 모델(`ActiveModel::builder()`)도 현재 트랜잭션에 참여합니다.
- 실행한 SQL은 `debug`로 기록합니다(SeaORM 기본값은 `info`). 풀 설정을 직접 하려면 `Db::new(connection)`을 씁니다.

### SeaORM의 `begin`

- `self.db.begin()`은 `#[transactional]` 안에서는 세이브포인트, 밖에서는 새 트랜잭션입니다. 일부만 되돌려야 할 때만 씁니다.
- 밖에서 `begin()`으로 연 트랜잭션에는 `&*self.db`로 실행한 쿼리가 참여하지 않습니다. 돌려받은 트랜잭션을 직접 넘겨야 합니다. 보통은 `#[transactional]`을 씁니다.
- 세이브포인트는 바깥 트랜잭션보다 먼저 끝나야 합니다. 남아 있으면 커밋하지 않고 에러를 반환합니다.

### 한계

- 결과를 한 행씩 받는 `stream()`에는 `Db`를 넘길 수 없습니다. `self.db.pool()`을 넘기며, 이 쿼리는 트랜잭션에 참여하지 않습니다.

## Diesel

```toml
rest-rs = { git = "https://github.com/nerdchanii/Rest" }
rest-rs-diesel = { git = "https://github.com/nerdchanii/Rest" }
diesel = { version = "2.4", default-features = false }
diesel-async = { version = "0.10", features = ["postgres"] }
```

- 비동기 연결인 `diesel-async`를 씁니다. `rest-rs`의 `sqlx` 기능은 필요 없습니다.
- PostgreSQL은 `libpq` 설치가 필요 없습니다.

| DB | `diesel-async` 기능 | 연결 타입 |
|---|---|---|
| PostgreSQL | `postgres` | `AsyncPgConnection` |
| MySQL | `mysql` | `AsyncMysqlConnection` |
| SQLite | `sqlite` | `SyncConnectionWrapper<SqliteConnection>` |

```rust
use diesel::prelude::*;
use diesel_async::{AsyncPgConnection, RunQueryDsl};
use rest_rs::prelude::*;
use rest_rs_diesel::{Db, DbSettings};

#[module(
    imports(ConfigModule::{AppConfig}),
    providers(Db<AsyncPgConnection>),
    binds(dyn DbSettings => AppConfig),
    exports(Db<AsyncPgConnection>)
)]
pub struct DatabaseModule;

#[injectable]
pub struct DieselAccounts {
    db: Arc<Db<AsyncPgConnection>>,
}

impl DieselAccounts {
    pub async fn add(&self, id: i64, amount: i64) -> Result<()> {
        diesel::update(accounts::table.find(id))
            .set(accounts::balance.eq(accounts::balance + amount))
            .execute(&mut *self.db.conn().await?)
            .await?;
        Ok(())
    }
}
```

- 쓰는 법과 주의할 점은 sqlx와 같습니다. `conn()`은 쿼리마다 부르고 변수에 잡아 두지 않습니다.
- `RunQueryDsl`은 `diesel`이 아니라 `diesel_async`의 것을 가져옵니다.
- 빈 연결을 30초 동안 얻지 못하면 에러를 반환합니다.
- 커밋도 롤백도 못 하고 끝난 트랜잭션(panic, 요청 취소)은 연결을 닫아서 롤백합니다. 풀은 필요할 때 새 연결을 엽니다.
- `conn.transaction(..)`(세이브포인트)이 중간에 취소되면 바깥 트랜잭션도 커밋하지 않고 에러를 반환합니다.

### 한계

- `Db::connect`의 PostgreSQL 연결은 TLS를 쓰지 않습니다. TLS가 필요하면 `diesel-async`의 `ManagerConfig::custom_setup`으로 풀을 만들어 `Db::new(pool)`에 넘깁니다.
- SQLite는 다른 연결이 쓰는 중이면 기다리지 않고 바로 실패합니다. 기다리게 하려면 같은 방법으로 연결마다 `PRAGMA busy_timeout`을 실행합니다.

## 다른 ORM 붙이기

`rest-rs-tx`의 `Connector`를 구현합니다. `begin`, `commit`, `rollback`과 연결이 새어 나갔을 때의 에러만 정하면 됩니다.

- 트랜잭션 합류, 롤백, 태스크 구분은 `Transactions`가 맡습니다.
- `transaction` 메서드가 있는 `Db` 타입을 만들면 `#[transactional(self.db)]`가 그대로 동작합니다.
- `Connector::Transaction`은 커밋 없이 버려질 때(drop) 롤백되어야 합니다.
- `rest-rs-db`, `rest-rs-seaorm`, `rest-rs-diesel`이 예입니다.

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
