use std::sync::Arc;

use rest_rs::db::{Db, DbSettings};
use rest_rs::health::Report;
use rest_rs::prelude::*;
use sqlx::Sqlite;

use crate::config::{AppConfig, ConfigModule};

/// The database every repository shares.
pub type Database = Db<Sqlite>;

/// Creates the tables at startup and closes the pool at shutdown.
#[injectable]
pub struct Schema {
    db: Arc<Database>,
}

impl Lifecycle for Schema {
    async fn on_start(&self) -> Result<()> {
        let statements = [
            "CREATE TABLE IF NOT EXISTS users (
                id INTEGER PRIMARY KEY,
                email TEXT NOT NULL UNIQUE,
                name TEXT NOT NULL,
                password_hash TEXT NOT NULL,
                post_count INTEGER NOT NULL DEFAULT 0
            )",
            "CREATE TABLE IF NOT EXISTS posts (
                id INTEGER PRIMARY KEY,
                author_id INTEGER NOT NULL REFERENCES users(id),
                title TEXT NOT NULL,
                body TEXT NOT NULL
            )",
        ];
        for statement in statements {
            sqlx::query(statement)
                .execute(&mut *self.db.conn().await?)
                .await?;
        }
        Ok(())
    }

    async fn on_shutdown(&self) {
        self.db.close().await;
    }
}

#[injectable]
pub struct HealthController {
    db: Arc<Database>,
}

#[controller("/health")]
impl HealthController {
    /// `200` while the database answers, `503` otherwise.
    #[get]
    async fn health(&self) -> Report {
        Report::new().check("database", self.db.ping().await)
    }
}

#[module(
    imports(ConfigModule::{AppConfig}),
    providers(Database, Schema),
    binds(dyn DbSettings => AppConfig),
    controllers(HealthController),
    lifecycle(Schema),
    exports(Database),
)]
pub struct DatabaseModule;
