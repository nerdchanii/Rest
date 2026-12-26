use rest_rs::db::DbSettings;
use rest_rs::env;
use rest_rs::prelude::*;

/// Settings read once at startup. A missing or bad value stops the app
/// before it serves a request.
pub struct AppConfig {
    pub database_url: String,
    pub jwt_secret: String,
    pub max_posts_per_author: i64,
}

#[injectable]
impl AppConfig {
    fn new() -> Result<Self> {
        Ok(Self {
            database_url: env::or("DATABASE_URL", "sqlite://blog.sqlite?mode=rwc".to_owned())?,
            // No default: a guessable secret would let anyone sign tokens.
            jwt_secret: env::required("JWT_SECRET")?,
            max_posts_per_author: env::or("MAX_POSTS_PER_AUTHOR", 1000)?,
        })
    }
}

impl DbSettings for AppConfig {
    fn url(&self) -> String {
        self.database_url.clone()
    }

    fn max_connections(&self) -> u32 {
        8
    }
}

#[module(providers(AppConfig), exports(AppConfig))]
pub struct ConfigModule;
