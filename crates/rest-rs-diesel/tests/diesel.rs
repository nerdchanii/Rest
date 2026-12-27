//! Transactions through Diesel against real databases: a SQLite file, and
//! PostgreSQL when `POSTGRES_URL` names a server (those tests skip
//! themselves otherwise). Every test gets a database of its own.

use std::sync::Arc;
use std::time::Duration;

use diesel::prelude::*;
use diesel_async::{AsyncConnection, RunQueryDsl, SimpleAsyncConnection};
use rest_rs::prelude::*;
use rest_rs_diesel::{Db, DbSettings};

diesel::table! {
    accounts (id) {
        id -> BigInt,
        balance -> BigInt,
    }
}

const SCHEMA: &str = "CREATE TABLE accounts (id BIGINT PRIMARY KEY, balance BIGINT NOT NULL);
    INSERT INTO accounts (id, balance) VALUES (1, 100), (2, 0);";

pub struct TestSettings {
    url: String,
}

#[injectable]
impl TestSettings {
    fn new() -> Self {
        Self { url: String::new() }
    }
}

impl DbSettings for TestSettings {
    fn url(&self) -> String {
        self.url.clone()
    }

    fn max_connections(&self) -> u32 {
        4
    }
}

/// A path to a SQLite file that does not exist yet.
async fn sqlite_url(name: &str) -> Option<String> {
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.sqlite"));
    let _ = std::fs::remove_file(&path);
    Some(path.display().to_string())
}

/// A new, empty PostgreSQL database.
async fn postgres_url(name: &str) -> Option<String> {
    let Ok(server) = std::env::var("POSTGRES_URL") else {
        eprintln!("skipped: POSTGRES_URL is not set");
        return None;
    };
    let database = format!("rest_rs_diesel_{name}");
    let mut admin = diesel_async::AsyncPgConnection::establish(&server)
        .await
        .expect("POSTGRES_URL names a reachable server");
    for statement in [
        format!("DROP DATABASE IF EXISTS {database} WITH (FORCE)"),
        format!("CREATE DATABASE {database}"),
    ] {
        admin.batch_execute(&statement).await.unwrap();
    }
    let (server, _) = server
        .rsplit_once('/')
        .expect("POSTGRES_URL ends in /database");
    Some(format!("{server}/{database}"))
}

/// The same application and tests for each kind of connection.
macro_rules! backend {
    ($name:ident, $connection:ty, $url:path) => {
        mod $name {
            use super::*;

            type Database = Db<$connection>;

            /// The repository never mentions transactions.
            #[injectable]
            pub struct Accounts {
                db: Arc<Database>,
            }

            impl Accounts {
                pub async fn add(&self, id: i64, amount: i64) -> Result<()> {
                    let changed = diesel::update(accounts::table.find(id))
                        .set(accounts::balance.eq(accounts::balance + amount))
                        .execute(&mut *self.db.conn().await?)
                        .await?;
                    if changed == 0 {
                        return Err(Error::not_found(format!("no account {id}")));
                    }
                    Ok(())
                }

                pub async fn balance(&self, id: i64) -> Result<i64> {
                    Ok(accounts::table
                        .find(id)
                        .select(accounts::balance)
                        .first(&mut *self.db.conn().await?)
                        .await?)
                }
            }

            #[injectable]
            pub struct Bank {
                db: Arc<Database>,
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

                /// Joins the transaction of `transfer_twice`.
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

            #[injectable]
            pub struct BankController {
                bank: Arc<Bank>,
                db: Arc<Database>,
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
            }

            #[module(providers(Database, Accounts, Bank), binds(dyn DbSettings => TestSettings), controllers(BankController))]
            pub struct BankModule;

            struct Fixture {
                url: String,
                db: Arc<Database>,
                bank: Bank,
                accounts: Arc<Accounts>,
            }

            impl Fixture {
                async fn balances(&self) -> (i64, i64) {
                    (
                        self.accounts.balance(1).await.unwrap(),
                        self.accounts.balance(2).await.unwrap(),
                    )
                }
            }

            async fn fixture(name: &str) -> Option<Fixture> {
                let url = $url(name).await?;
                let db = Arc::new(Database::connect(&url, 4).await.unwrap());
                db.conn()
                    .await
                    .unwrap()
                    .batch_execute(SCHEMA)
                    .await
                    .unwrap();
                let accounts = Arc::new(Accounts { db: db.clone() });
                Some(Fixture {
                    url,
                    bank: Bank {
                        db: db.clone(),
                        accounts: accounts.clone(),
                    },
                    db,
                    accounts,
                })
            }

            #[tokio::test]
            async fn db_is_built_from_the_bound_settings() {
                let Some(f) = fixture("boot").await else {
                    return;
                };
                let app = Application::builder::<BankModule>()
                    .override_with(Arc::new(TestSettings { url: f.url.clone() }))
                    .create()
                    .await
                    .unwrap()
                    .build()
                    .unwrap();
                let health = app.handle(Request::get("/bank/health")).await;
                assert_eq!(health.status, StatusCode::OK);
                let transfer = app.handle(Request::post("/bank/transfer/10")).await;
                assert_eq!(transfer.status, StatusCode::OK);
                assert_eq!(f.balances().await, (90, 10));
            }

            #[tokio::test]
            async fn ok_commits_and_err_rolls_back() {
                let Some(f) = fixture("commit").await else {
                    return;
                };
                f.bank.transfer(1, 2, 30).await.unwrap();
                assert_eq!(f.balances().await, (70, 30));

                let error = f.bank.transfer(1, 2, 500).await.unwrap_err();
                assert_eq!(error.message(), "insufficient funds");
                assert_eq!(f.balances().await, (70, 30));

                // The second step fails (no such account): the first is undone.
                assert!(f.bank.transfer(1, 99, 10).await.is_err());
                assert_eq!(f.balances().await, (70, 30));
            }

            #[tokio::test]
            async fn nested_calls_share_one_transaction() {
                let Some(f) = fixture("nested").await else {
                    return;
                };
                f.bank.transfer_twice(1, 2, 40).await.unwrap();
                assert_eq!(f.balances().await, (20, 80));

                // The first inner transfer succeeds, the second fails: both
                // are undone, so the inner calls joined the outer one.
                assert!(f.bank.transfer_twice(1, 2, 15).await.is_err());
                assert_eq!(f.balances().await, (20, 80));
            }

            #[tokio::test]
            async fn a_panic_rolls_back() {
                let Some(f) = fixture("panic").await else {
                    return;
                };
                let Fixture { url, bank, .. } = f;
                let crashed =
                    tokio::spawn(async move { bank.transfer_then_panic(1, 2).await }).await;
                assert!(crashed.is_err());
                let db = Arc::new(Database::connect(&url, 1).await.unwrap());
                assert_eq!(Accounts { db }.balance(1).await.unwrap(), 100);
            }

            #[tokio::test]
            async fn a_cancelled_transaction_rolls_back_and_frees_its_locks() {
                let Some(f) = fixture("cancel").await else {
                    return;
                };
                let cancelled = tokio::time::timeout(
                    Duration::from_millis(500),
                    f.db.transaction(async {
                        f.accounts.add(1, -50).await?;
                        std::future::pending::<()>().await;
                        Ok::<_, Error>(())
                    }),
                )
                .await;
                assert!(cancelled.is_err());

                // From a pool of its own, so nothing here cleans up the
                // first one. A leftover transaction would hold the row.
                let other = Accounts {
                    db: Arc::new(Database::connect(&f.url, 1).await.unwrap()),
                };
                tokio::time::timeout(Duration::from_secs(5), other.add(1, 1))
                    .await
                    .expect("the cancelled transaction still holds its lock")
                    .unwrap();
                assert_eq!(f.balances().await, (101, 0));
            }

            #[tokio::test]
            async fn work_in_another_task_is_outside_the_transaction() {
                let Some(f) = fixture("spawn").await else {
                    return;
                };
                let seen =
                    f.db.transaction(async {
                        f.accounts.add(1, -50).await?;
                        let accounts = f.accounts.clone();
                        let outside = tokio::spawn(async move { accounts.balance(1).await });
                        Ok::<_, Error>((f.accounts.balance(1).await?, outside.await??))
                    })
                    .await
                    .unwrap();
                assert_eq!(seen, (50, 100));
            }

            #[tokio::test]
            async fn a_connection_that_escapes_fails_the_transaction() {
                let Some(f) = fixture("escape").await else {
                    return;
                };
                let mut kept = None;
                let outcome: Result<()> =
                    f.db.transaction(async {
                        f.accounts.add(1, -50).await?;
                        kept = Some(f.db.conn().await?);
                        Ok(())
                    })
                    .await;
                assert!(
                    outcome.is_err(),
                    "nothing was committed, so it cannot be Ok"
                );
                drop(kept);
                assert_eq!(f.balances().await, (100, 0));
            }

            #[tokio::test]
            async fn a_cancelled_savepoint_fails_the_transaction_instead_of_losing_it() {
                let Some(f) = fixture("savepoint").await else {
                    return;
                };
                let outcome: Result<()> =
                    f.db.transaction(async {
                        f.accounts.add(1, -50).await?;
                        let mut conn = f.db.conn().await?;
                        let nested = conn.transaction(async |_| {
                            std::future::pending::<()>().await;
                            Ok::<_, diesel::result::Error>(())
                        });
                        let cancelled =
                            tokio::time::timeout(Duration::from_millis(200), nested).await;
                        assert!(cancelled.is_err());
                        Ok(())
                    })
                    .await;
                assert!(
                    outcome.is_err(),
                    "nothing was committed, so it cannot be Ok"
                );
                assert_eq!(f.balances().await, (100, 0));
            }
        }
    };
}

backend!(
    sqlite,
    diesel_async::sync_connection_wrapper::SyncConnectionWrapper<diesel::SqliteConnection>,
    sqlite_url
);
backend!(postgres, diesel_async::AsyncPgConnection, postgres_url);

/// PostgreSQL only: SQLite allows one writer at a time.
#[tokio::test]
async fn concurrent_transactions_do_not_mix() {
    let Some(url) = postgres_url("concurrent").await else {
        return;
    };
    let db = Db::<diesel_async::AsyncPgConnection>::connect(&url, 4)
        .await
        .unwrap();
    db.conn()
        .await
        .unwrap()
        .batch_execute(SCHEMA)
        .await
        .unwrap();
    let app = Application::builder::<postgres::BankModule>()
        .override_with(Arc::new(TestSettings { url }))
        .create()
        .await
        .unwrap()
        .build()
        .unwrap();

    let transfers = (0..10).map(|_| app.handle(Request::post("/bank/transfer/20")));
    let succeeded = futures_util::future::join_all(transfers)
        .await
        .iter()
        .filter(|response| response.status.is_success())
        .count();
    assert_eq!(succeeded, 5, "100 in the account, 20 per transfer");
    let left: Vec<i64> = accounts::table
        .order(accounts::id)
        .select(accounts::balance)
        .load(&mut *db.conn().await.unwrap())
        .await
        .unwrap();
    assert_eq!(left, [0, 100]);
}
