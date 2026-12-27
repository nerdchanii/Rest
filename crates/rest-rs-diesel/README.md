# rest-rs-diesel

[Diesel](https://diesel.rs) for [Rest.rs](https://github.com/nerdchanii/rest), through [diesel-async](https://docs.rs/diesel-async): a connection pool to inject, and `#[transactional]`.

```toml
[dependencies]
rest-rs = "0.1"
rest-rs-diesel = "0.1"
diesel = { version = "2.4", default-features = false }
diesel-async = { version = "0.10", features = ["postgres"] }
```

```rust
use diesel::prelude::*;
use diesel_async::{AsyncPgConnection, RunQueryDsl};
use rest_rs::prelude::*;
use rest_rs_diesel::{Db, DbSettings};

impl DbSettings for AppConfig {
    fn url(&self) -> String {
        self.database_url.clone()
    }
}

#[module(providers(Db<AsyncPgConnection>, Accounts), binds(dyn DbSettings => AppConfig))]
pub struct AccountModule;

#[injectable]
pub struct Accounts {
    db: Arc<Db<AsyncPgConnection>>,
}

impl Accounts {
    async fn add(&self, id: i64, amount: i64) -> Result<()> {
        diesel::update(accounts::table.find(id))
            .set(accounts::balance.eq(accounts::balance + amount))
            .execute(&mut *self.db.conn().await?)
            .await?;
        Ok(())
    }

    /// Both updates happen, or neither does.
    #[transactional(self.db)]
    pub async fn transfer(&self, from: i64, to: i64, amount: i64) -> Result<()> {
        self.add(from, -amount).await?;
        self.add(to, amount).await
    }
}
```

Limits worth knowing:

- `Db::connect` reaches PostgreSQL without TLS. For TLS, build the pool with diesel-async's `ManagerConfig::custom_setup` and pass it to `Db::new`.
- Take a connection per query. Holding one while asking for another inside a transaction waits forever.
- A transaction that is cancelled, or dropped by a panic, closes its connection.
- Transactions are not shared with other adapters: each has its own pool.
