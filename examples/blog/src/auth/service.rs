use std::sync::{Arc, LazyLock};

use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use rest_rs::prelude::*;
use rest_rs::try_blocking;

use super::dto::{Credentials, Registration, Session, User};
use super::tokens::{CurrentUser, Tokens};
use crate::database::Database;

#[injectable]
pub struct AccountService {
    db: Arc<Database>,
    tokens: Arc<Tokens>,
}

impl AccountService {
    pub async fn register(&self, input: Registration) -> Result<Session> {
        let hash = hash_password(input.password).await?;
        let created = sqlx::query_scalar::<_, i64>(
            "INSERT INTO users (email, name, password_hash) VALUES (?, ?, ?) RETURNING id",
        )
        .bind(&input.email)
        .bind(&input.name)
        .bind(hash)
        .fetch_one(&mut *self.db.conn().await?)
        .await;
        let id = match created {
            Ok(id) => id,
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                return Err(Error::conflict("that email is already registered"));
            }
            Err(error) => return Err(error.into()),
        };
        self.session(User {
            id,
            email: input.email,
            name: input.name,
        })
    }

    pub async fn log_in(&self, input: Credentials) -> Result<Session> {
        let row = sqlx::query_as::<_, (i64, String, String)>(
            "SELECT id, name, password_hash FROM users WHERE email = ?",
        )
        .bind(&input.email)
        .fetch_optional(&mut *self.db.conn().await?)
        .await?;

        // The same answer, after the same work, whether the email or the
        // password is wrong: the response must not reveal who has an account.
        let hash = row.as_ref().map(|(_, _, hash)| hash.clone());
        let matches = verify_password(input.password, hash).await?;
        match row {
            Some((id, name, _)) if matches => self.session(User {
                id,
                email: input.email,
                name,
            }),
            _ => Err(Error::unauthorized("wrong email or password")),
        }
    }

    fn session(&self, user: User) -> Result<Session> {
        let token = self.tokens.issue(&CurrentUser {
            id: user.id,
            name: user.name.clone(),
        })?;
        Ok(Session { token, user })
    }
}

/// The hash of a password nobody has, checked when the email is unknown
/// so that the answer takes as long as for a known one.
static UNKNOWN_USER_HASH: LazyLock<String> = LazyLock::new(|| {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(b"no account has this password", &salt)
        .map(|hash| hash.to_string())
        .unwrap_or_default()
});

/// Hashing takes tens of milliseconds of CPU: it runs on the blocking
/// thread pool so other requests keep moving.
async fn hash_password(password: String) -> Result<String> {
    try_blocking(move || {
        let salt = SaltString::generate(&mut OsRng);
        Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map(|hash| hash.to_string())
            .map_err(|error| Error::internal(format!("could not hash the password: {error}")))
    })
    .await
}

/// Whether `password` matches `hash`. With no hash (unknown email) the
/// same work is done and the answer is `false`.
async fn verify_password(password: String, hash: Option<String>) -> Result<bool> {
    try_blocking(move || {
        let known = hash.is_some();
        let hash = hash.unwrap_or_else(|| UNKNOWN_USER_HASH.clone());
        let parsed = PasswordHash::new(&hash).map_err(|error| {
            Error::internal(format!("stored password hash is invalid: {error}"))
        })?;
        let matches = Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok();
        Ok::<_, Error>(known && matches)
    })
    .await
}
