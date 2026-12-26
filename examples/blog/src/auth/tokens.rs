use std::sync::Arc;
use std::time::Duration;

use rest_rs::auth::Jwt;
use rest_rs::prelude::*;
use serde::{Deserialize, Serialize};

use crate::config::AppConfig;

/// Who is calling: what a token says once its signature is checked.
///
/// A handler asks for it with `#[from(self.tokens)] user: CurrentUser`;
/// without a valid token the request ends in `401` before the handler runs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CurrentUser {
    pub id: i64,
    pub name: String,
}

/// Issues and checks login tokens.
pub struct Tokens {
    jwt: Jwt,
}

impl Tokens {
    const LIFETIME: Duration = Duration::from_secs(60 * 60);

    pub fn issue(&self, user: &CurrentUser) -> Result<String> {
        self.jwt.sign(user, Self::LIFETIME)
    }
}

#[injectable]
impl Tokens {
    fn new(config: Arc<AppConfig>) -> Result<Self> {
        Ok(Self {
            jwt: Jwt::hs256(&config.jwt_secret)?,
        })
    }
}

impl Provide<CurrentUser> for Tokens {
    async fn provide(&self, req: &mut Request) -> Result<CurrentUser> {
        let token = req.bearer_token().ok_or_else(|| {
            Error::unauthorized("log in first: send `authorization: Bearer <token>`")
        })?;
        self.jwt.verify(token)
    }
}
