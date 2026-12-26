//! Transactions against a real SQLite database file.

use std::sync::Arc;

use rest_rs::db::{Db, DbSettings};
use rest_rs::prelude::*;
use rest_rs::transactional;
use sqlx::Sqlite;

/// Settings pointing at a fresh database file, removed on drop.
pub struct TestSettings {
    path: std::path::PathBuf,
}

impl TestSettings {
    fn named(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("rest-rs-{name}-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Self { path }
    }
}

#[injectable]
impl TestSettings {
    fn new() -> Self {
        Self::named("injected")
    }
}

impl Drop for TestSettings {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl DbSettings for TestSettings {
    fn url(&self) -> String {
        format!("sqlite://{}?mode=rwc", self.path.display())
    }

    fn max_connections(&self) -> u32 {
        4
    }
}

/// The repository never mentions transactions: it asks for "the" connection.
#[injectable]
pub struct Accounts {
    db: Arc<Db<Sqlite>>,
}

impl Accounts {
    async fn add(&self, id: i64, amount: i64) -> Result<()> {
        let changed = sqlx::query("UPDATE accounts SET balance = balance + ? WHERE id = ?")
            .bind(amount)
            .bind(id)
            .execute(&mut *self.db.conn().await?)
            .await?
            .rows_affected();
        if changed == 0 {
            return Err(Error::not_found(format!("no account {id}")));
        }
        Ok(())
    }

    async fn balance(&self, id: i64) -> Result<i64> {
        Ok(
            sqlx::query_scalar("SELECT balance FROM accounts WHERE id = ?")
                .bind(id)
                .fetch_one(&mut *self.db.conn().await?)
                .await?,
        )
    }
}

#[injectable]
pub struct Bank {
    db: Arc<Db<Sqlite>>,
    accounts: Arc<Accounts>,
}

impl Bank {
    #[transactional(self.db)]
    pub async fn transfer(&self, from: i64, to: i64, amount: i64) -> Result<()> {
        self.accounts.add(from, -amount).await?;
        // Inside the transaction the withdrawal is already visible.
        if self.accounts.balance(from).await? < 0 {
            return Err(Error::conflict("insufficient funds"));
        }
        self.accounts.add(to, amount).await
    }

    /// Joins the transaction of `transfer_twice` instead of opening its own.
    #[transactional(self.db)]
    pub async fn transfer_twice(&self, from: i64, to: i64, amount: i64) -> Result<()> {
        self.transfer(from, to, amount).await?;
        self.transfer(from, to, amount).await
    }

    #[transactional(self.db)]
    pub async fn transfer_then_panic(&self, from: i64, to: i64) -> Result<()> {
        self.accounts.add(from, -1).await?;
        self.accounts.add(to, 1).await?;
        panic!("crash before commit");
    }
}

impl Lifecycle for Bank {
    async fn on_start(&self) -> Result<()> {
        let mut conn = self.db.conn().await?;
        sqlx::query("CREATE TABLE accounts (id INTEGER PRIMARY KEY, balance INTEGER NOT NULL)")
            .execute(&mut *conn)
            .await?;
        sqlx::query("INSERT INTO accounts (id, balance) VALUES (1, 100), (2, 0)")
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    async fn on_shutdown(&self) {
        self.db.close().await;
    }
}

#[injectable]
pub struct BankController {
    bank: Arc<Bank>,
    accounts: Arc<Accounts>,
    db: Arc<Db<Sqlite>>,
}

#[controller("/bank")]
impl BankController {
    #[post("/transfer/{amount}")]
    async fn transfer(&self, #[param] amount: i64) -> Result<String> {
        self.bank.transfer(1, 2, amount).await?;
        Ok("ok".into())
    }

    #[get("/health")]
    async fn health(&self) -> rest_rs::health::Report {
        rest_rs::health::Report::new().check("database", self.db.ping().await)
    }

    #[get("/balances")]
    async fn balances(&self) -> Result<String> {
        Ok(format!(
            "{} {}",
            self.accounts.balance(1).await?,
            self.accounts.balance(2).await?
        ))
    }
}

#[module(
    providers(Db<Sqlite>, Accounts, Bank),
    binds(dyn DbSettings => TestSettings),
    controllers(BankController),
    lifecycle(Bank)
)]
pub struct BankModule;

struct Fixture {
    db: Arc<Db<Sqlite>>,
    app: rest_rs::App,
    bank: Arc<Bank>,
    accounts: Arc<Accounts>,
}

async fn fixture(name: &str) -> Fixture {
    let settings: Arc<dyn DbSettings> = Arc::new(TestSettings::named(name));
    let db = Arc::new(
        Db::<Sqlite>::connect(&settings.url(), settings.max_connections())
            .await
            .unwrap(),
    );
    let accounts = Arc::new(Accounts { db: db.clone() });
    let bank = Arc::new(Bank {
        db: db.clone(),
        accounts: accounts.clone(),
    });
    // Keep the file alive for the test by leaking the settings on purpose.
    std::mem::forget(settings);
    let app = Application::builder::<BankModule>()
        .override_with(db.clone())
        .override_with(accounts.clone())
        .override_with(bank.clone())
        .create()
        .await
        .unwrap()
        .build()
        .unwrap();
    Fixture {
        db,
        app,
        bank,
        accounts,
    }
}

async fn balances(fixture: &Fixture) -> (i64, i64) {
    (
        fixture.accounts.balance(1).await.unwrap(),
        fixture.accounts.balance(2).await.unwrap(),
    )
}

#[tokio::test]
async fn ok_commits_and_err_rolls_back() {
    let f = fixture("commit").await;
    f.bank.transfer(1, 2, 30).await.unwrap();
    assert_eq!(balances(&f).await, (70, 30));

    // The withdrawal ran, then the method failed: nothing may remain of it.
    let error = f.bank.transfer(1, 2, 500).await.unwrap_err();
    assert_eq!(error.message(), "insufficient funds");
    assert_eq!(balances(&f).await, (70, 30));

    // The second step fails (no such account): the first is undone.
    assert!(f.bank.transfer(1, 99, 10).await.is_err());
    assert_eq!(balances(&f).await, (70, 30));
}

#[tokio::test]
async fn nested_calls_share_one_transaction() {
    let f = fixture("nested").await;
    f.bank.transfer_twice(1, 2, 40).await.unwrap();
    assert_eq!(balances(&f).await, (20, 80));

    // The first inner transfer succeeds, the second fails: both are undone,
    // which only holds if the inner calls joined the outer transaction.
    assert!(f.bank.transfer_twice(1, 2, 15).await.is_err());
    assert_eq!(balances(&f).await, (20, 80));
}

#[tokio::test]
async fn a_panic_rolls_back() {
    let f = fixture("panic").await;
    let bank = f.bank.clone();
    let crashed = tokio::spawn(async move { bank.transfer_then_panic(1, 2).await }).await;
    assert!(crashed.is_err());
    assert_eq!(balances(&f).await, (100, 0));
}

#[tokio::test]
async fn concurrent_requests_each_get_their_own_transaction() {
    let f = fixture("concurrent").await;
    let transfers = (0..10).map(|_| f.app.handle(Request::post("/bank/transfer/20")));
    let statuses: Vec<_> = futures_util::future::join_all(transfers)
        .await
        .into_iter()
        .map(|r| r.status)
        .collect();
    let succeeded = statuses.iter().filter(|status| status.is_success()).count();

    // 100 in the account, 20 per transfer: exactly five can succeed, and
    // money is neither created nor lost.
    let (from, to) = balances(&f).await;
    assert_eq!(from + to, 100, "{statuses:?}");
    assert_eq!(to, 20 * succeeded as i64, "{statuses:?}");
    assert!(from >= 0, "{statuses:?}");

    assert_eq!(
        f.app
            .handle(Request::get("/bank/balances"))
            .await
            .body_text(),
        format!("{from} {to}")
    );
    assert_eq!(
        f.app.handle(Request::get("/bank/health")).await.status,
        rest_rs::StatusCode::OK
    );
}

#[tokio::test]
async fn a_connection_that_escapes_its_transaction_fails_instead_of_hanging() {
    let f = fixture("escape").await;
    let db = f.db.clone();
    let (keep, kept) = tokio::sync::oneshot::channel();

    // The connection is moved out of the transaction's scope. Committing
    // would have to wait for it forever; instead nothing is committed.
    let outcome = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        f.db.transaction(async {
            let mut conn = db.conn().await?;
            sqlx::query("UPDATE accounts SET balance = 0 WHERE id = 1")
                .execute(&mut *conn)
                .await?;
            let _ = keep.send(conn);
            Ok::<_, Error>(())
        }),
    )
    .await
    .expect("the transaction must not wait forever");
    assert!(
        outcome.is_err(),
        "nothing was committed, so it cannot be Ok"
    );

    drop(kept);
    assert_eq!(balances(&f).await, (100, 0), "the update was rolled back");
}
