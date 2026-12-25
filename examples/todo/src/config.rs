use rest_rs::env;
use rest_rs::prelude::*;

/// Settings read once at startup. A bad value stops the app before it serves.
pub struct AppConfig {
    pub max_todos_per_user: usize,
}

#[injectable]
impl AppConfig {
    fn new() -> Result<Self> {
        Ok(Self {
            max_todos_per_user: env::or("MAX_TODOS_PER_USER", 100)?,
        })
    }
}

#[module(providers(AppConfig), exports(AppConfig))]
pub struct ConfigModule;
