use std::sync::Arc;

use rest_rs::prelude::*;

use super::dto::{Credentials, Registration, Session};
use super::service::AccountService;
use super::tokens::{CurrentUser, Tokens};

#[injectable]
pub struct AuthController {
    accounts: Arc<AccountService>,
    tokens: Arc<Tokens>,
}

#[controller("/auth")]
impl AuthController {
    /// Create an account and log in.
    #[post("/register")]
    #[status(201)]
    async fn register(&self, #[body(validate)] input: Registration) -> Result<Json<Session>> {
        Ok(Json(self.accounts.register(input).await?))
    }

    /// Exchange an email and password for a token.
    #[post("/login")]
    async fn log_in(&self, #[body(validate)] input: Credentials) -> Result<Json<Session>> {
        Ok(Json(self.accounts.log_in(input).await?))
    }

    /// Who the token belongs to.
    #[get("/me")]
    async fn me(&self, #[from(self.tokens)] user: CurrentUser) -> Json<CurrentUser> {
        Json(user)
    }
}
