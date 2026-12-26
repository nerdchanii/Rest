mod controller;
mod dto;
mod service;
mod tokens;

use rest_rs::prelude::*;

pub use controller::AuthController;
pub use dto::{Credentials, Registration, Session, User};
pub use service::AccountService;
pub use tokens::{CurrentUser, Tokens};

use crate::config::{AppConfig, ConfigModule};
use crate::database::{Database, DatabaseModule};

#[module(
    imports(ConfigModule::{AppConfig}, DatabaseModule::{Database}),
    providers(Tokens, AccountService),
    controllers(AuthController),
    exports(Tokens),
)]
pub struct AuthModule;
