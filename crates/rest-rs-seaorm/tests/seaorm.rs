//! Transactions through SeaORM against a real SQLite database file.

use std::sync::Arc;
use std::time::Duration;

use rest_rs::prelude::*;
use rest_rs_seaorm::{Db, DbSettings};
use sea_orm::entity::prelude::*;
use sea_orm::{ActiveValue::Set, ExprTrait, TransactionSession, TransactionTrait};

mod account {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "accounts")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub balance: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// An author with posts, saved together by SeaORM's nested models.
mod author {
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "authors")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub name: String,
        #[sea_orm(has_many)]
        pub posts: HasMany<super::post::Entity>,
    }

    impl ActiveModelBehavior for ActiveModel {}
}

mod post {
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "posts")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub author_id: i64,
        pub title: String,
        #[sea_orm(belongs_to, from = "author_id", to = "id")]
        pub author: HasOne<super::author::Entity>,
    }

    impl ActiveModelBehavior for ActiveModel {}
}

/// Settings pointing at a fresh database file, removed on drop.
pub struct TestSettings {
    path: std::path::PathBuf,
}

impl TestSettings {
    fn named(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "rest-rs-seaorm-{name}-{}.sqlite",
            std::process::id()
        ));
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

/// The repository never mentions transactions: it hands `Db` to SeaORM.
#[injectable]
pub struct Accounts {
    db: Arc<Db>,
}

impl Accounts {
    async fn add(&self, id: i64, amount: i64) -> Result<()> {
        let changed = account::Entity::update_many()
            .col_expr(
                account::Column::Balance,
                Expr::col(account::Column::Balance).add(amount),
            )
            .filter(account::Column::Id.eq(id))
            .exec(&*self.db)
            .await?
            .rows_affected;
        if changed == 0 {
            return Err(Error::not_found(format!("no account {id}")));
        }
        Ok(())
    }

    async fn balance(&self, id: i64) -> Result<i64> {
        Ok(account::Entity::find_by_id(id)
            .one(&*self.db)
            .await?
            .ok_or_else(|| Error::not_found(format!("no account {id}")))?
            .balance)
    }

    async fn balances(&self) -> Result<(i64, i64)> {
        Ok((self.balance(1).await?, self.balance(2).await?))
    }
}

#[injectable]
pub struct Bank {
    db: Arc<Db>,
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
        for statement in [
            "CREATE TABLE accounts (id INTEGER PRIMARY KEY, balance BIGINT NOT NULL)",
            "CREATE TABLE authors (id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
            "CREATE TABLE posts (id INTEGER PRIMARY KEY, author_id BIGINT NOT NULL, title TEXT NOT NULL)",
        ] {
            self.db.execute_unprepared(statement).await?;
        }
        account::Entity::insert_many([(1, 100), (2, 0)].map(|(id, balance)| {
            account::ActiveModel {
                id: Set(id),
                balance: Set(balance),
            }
        }))
        .exec(&*self.db)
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
    db: Arc<Db>,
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

#[module(
    providers(Db, Accounts, Bank),
    binds(dyn DbSettings => TestSettings),
    controllers(BankController),
    lifecycle(Bank)
)]
pub struct BankModule;

struct Fixture {
    db: Arc<Db>,
    app: rest_rs::App,
    bank: Arc<Bank>,
    accounts: Arc<Accounts>,
    _settings: TestSettings,
}

impl Fixture {
    async fn balances(&self) -> (i64, i64) {
        self.accounts.balances().await.unwrap()
    }
}

async fn fixture(name: &str) -> Fixture {
    let settings = TestSettings::named(name);
    let db = Arc::new(
        Db::connect(&settings.url(), settings.max_connections())
            .await
            .unwrap(),
    );
    let accounts = Arc::new(Accounts { db: db.clone() });
    let bank = Arc::new(Bank {
        db: db.clone(),
        accounts: accounts.clone(),
    });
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
        _settings: settings,
    }
}

#[tokio::test]
async fn db_is_built_from_the_bound_settings() {
    // Kept here: dropping the settings deletes the file.
    let settings = Arc::new(TestSettings::named("boot"));
    let app = Application::builder::<BankModule>()
        .override_with(settings.clone())
        .create()
        .await
        .unwrap()
        .build()
        .unwrap();
    let health = app.handle(Request::get("/bank/health")).await;
    assert_eq!(health.status, StatusCode::OK);
    let transfer = app.handle(Request::post("/bank/transfer/10")).await;
    assert_eq!(transfer.status, StatusCode::OK);
}

#[tokio::test]
async fn ok_commits_and_err_rolls_back() {
    let f = fixture("commit").await;
    f.bank.transfer(1, 2, 30).await.unwrap();
    assert_eq!(f.balances().await, (70, 30));

    // The withdrawal ran, then the method failed: nothing may remain of it.
    let error = f.bank.transfer(1, 2, 500).await.unwrap_err();
    assert_eq!(error.message(), "insufficient funds");
    assert_eq!(f.balances().await, (70, 30));

    // The second step fails (no such account): the first is undone.
    assert!(f.bank.transfer(1, 99, 10).await.is_err());
    assert_eq!(f.balances().await, (70, 30));
}

#[tokio::test]
async fn nested_calls_share_one_transaction() {
    let f = fixture("nested").await;
    f.bank.transfer_twice(1, 2, 40).await.unwrap();
    assert_eq!(f.balances().await, (20, 80));

    // The first inner transfer succeeds, the second fails: both are undone,
    // which only holds if the inner calls joined the outer transaction.
    assert!(f.bank.transfer_twice(1, 2, 15).await.is_err());
    assert_eq!(f.balances().await, (20, 80));
}

#[tokio::test]
async fn a_panic_rolls_back() {
    let f = fixture("panic").await;
    let bank = f.bank.clone();
    let crashed = tokio::spawn(async move { bank.transfer_then_panic(1, 2).await }).await;
    assert!(crashed.is_err());
    assert_eq!(f.balances().await, (100, 0));
}

#[tokio::test]
async fn a_cancelled_transaction_rolls_back() {
    let f = fixture("cancel").await;
    let cancelled = tokio::time::timeout(
        Duration::from_millis(200),
        f.db.transaction(async {
            f.accounts.add(1, -50).await?;
            std::future::pending::<()>().await;
            Ok::<_, Error>(())
        }),
    )
    .await;
    assert!(cancelled.is_err());
    assert_eq!(f.balances().await, (100, 0));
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

    // Money is neither created nor lost, whichever requests succeed.
    let (from, to) = f.balances().await;
    assert_eq!(from + to, 100, "{statuses:?}");
    assert_eq!(to, 20 * succeeded as i64, "{statuses:?}");
    assert!(succeeded > 0 && from >= 0, "{statuses:?}");
}

#[tokio::test]
async fn work_in_another_task_is_outside_the_transaction() {
    let f = fixture("spawn").await;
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
async fn begin_inside_a_transaction_is_a_savepoint() {
    let f = fixture("savepoint").await;
    f.db.transaction(async {
        f.accounts.add(1, -10).await?;

        let kept = f.db.begin().await?;
        f.accounts.add(2, 10).await?;
        kept.commit().await?;

        let undone = f.db.begin().await?;
        f.accounts.add(2, 1000).await?;
        undone.rollback().await?;
        Ok::<_, Error>(())
    })
    .await
    .unwrap();
    assert_eq!(f.balances().await, (90, 10));

    // A committed savepoint still falls with the transaction around it.
    let failed =
        f.db.transaction(async {
            let inner = f.db.begin().await?;
            f.accounts.add(2, 5).await?;
            inner.commit().await?;
            Err::<(), _>(Error::conflict("no"))
        })
        .await;
    assert!(failed.is_err());
    assert_eq!(f.balances().await, (90, 10));
}

#[tokio::test]
async fn a_savepoint_that_escapes_fails_the_transaction_instead_of_losing_it() {
    let f = fixture("escape").await;
    let mut escaped = None;
    let outcome: Result<()> =
        f.db.transaction(async {
            f.accounts.add(1, -50).await?;
            escaped = Some(f.db.begin().await?);
            Ok(())
        })
        .await;
    assert!(
        outcome.is_err(),
        "nothing was committed, so it cannot be Ok"
    );

    // Committing the leftover must not write the abandoned transaction.
    assert!(escaped.unwrap().commit().await.is_err());
    assert_eq!(f.balances().await, (100, 0));
}

#[tokio::test]
async fn models_with_relations_are_saved_in_the_current_transaction() {
    let f = fixture("relations").await;
    let save = |fail: bool| {
        let db = &f.db;
        db.transaction(async move {
            author::ActiveModel::builder()
                .set_name("Ann")
                .add_post(post::ActiveModel::builder().set_title("Hello"))
                .insert(&**db)
                .await?;
            if fail {
                return Err(Error::conflict("no"));
            }
            Ok(())
        })
    };

    assert!(save(true).await.is_err());
    assert_eq!(author::Entity::find().count(&*f.db).await.unwrap(), 0);
    assert_eq!(post::Entity::find().count(&*f.db).await.unwrap(), 0);

    save(false).await.unwrap();
    assert_eq!(author::Entity::find().count(&*f.db).await.unwrap(), 1);
    assert_eq!(post::Entity::find().count(&*f.db).await.unwrap(), 1);
}
