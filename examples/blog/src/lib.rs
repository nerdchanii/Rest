//! A blog API with real accounts and a real database.
//!
//! ```text
//! src/
//!   config.rs      settings from the environment
//!   database.rs    the connection pool, the schema, GET /health
//!   auth/          accounts: register, log in, "who is calling"
//!   posts/         posts: public reads, writes by their author
//! ```
//!
//! What it shows beyond the `todo` example:
//! - passwords hashed with Argon2 off the async threads (`blocking`)
//! - JWT login, and the caller as a typed handler argument (`#[from]`)
//! - SQLite through `rest_rs::db`, with `#[transactional]`
//! - tests that run the whole application against a temporary database

pub mod auth;
pub mod config;
pub mod database;
pub mod posts;

use rest_rs::prelude::*;

use crate::auth::AuthModule;
use crate::config::ConfigModule;
use crate::database::DatabaseModule;
use crate::posts::PostModule;

#[module(imports(ConfigModule, DatabaseModule, AuthModule, PostModule))]
pub struct AppModule;
