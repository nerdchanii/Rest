# rest-rs-seaorm

[SeaORM](https://www.sea-ql.org/SeaORM/) for [Rest.rs](https://github.com/nerdchanii/rest): a connection pool to inject, and `#[transactional]`.

```toml
[dependencies]
rest-rs = "0.1"
rest-rs-seaorm = "0.1"
sea-orm = { version = "2", features = ["runtime-tokio", "sqlx-postgres"] }
```

```rust
use rest_rs::prelude::*;
use rest_rs_seaorm::{Db, DbSettings};
use sea_orm::entity::prelude::*;
use sea_orm::ActiveValue::Set;

impl DbSettings for AppConfig {
    fn url(&self) -> String {
        self.database_url.clone()
    }
}

#[module(providers(Db, Accounts), binds(dyn DbSettings => AppConfig))]
pub struct AccountModule;

#[injectable]
pub struct Accounts {
    db: Arc<Db>,
}

impl Accounts {
    #[transactional(self.db)]
    pub async fn rename(&self, id: i64, name: String) -> Result<account::Model> {
        let found = account::Entity::find_by_id(id)
            .one(&*self.db)
            .await?
            .ok_or_else(|| Error::not_found("no such account"))?;
        let mut account: account::ActiveModel = found.into();
        account.name = Set(name);
        Ok(account.update(&*self.db).await?)
    }
}
```

Pass `&*self.db` wherever SeaORM wants a connection. Inside `#[transactional]` the query runs in the transaction; outside, on a connection from the pool.

Limits worth knowing:

- SeaORM's `stream()` does not accept `Db`. Give it `db.pool()`; that query is outside any transaction.
- A transaction from `db.begin()` inside `#[transactional]` is a savepoint and must end first, or nothing is committed.
- Transactions are not shared with the sqlx adapter (`rest_rs::db`): each has its own pool.
