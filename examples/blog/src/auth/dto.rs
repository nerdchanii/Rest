use rest_rs::{Schema, Validate};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, Validate, Schema)]
pub struct Registration {
    #[validate(email)]
    pub email: String,
    #[validate(not_blank, length(max = 50))]
    pub name: String,
    #[validate(length(min = 10, max = 200))]
    pub password: String,
}

#[derive(Debug, Deserialize, Validate, Schema)]
pub struct Credentials {
    #[validate(email)]
    pub email: String,
    #[validate(length(max = 200))]
    pub password: String,
}

/// A user as other people may see them: never the password hash.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub struct User {
    pub id: i64,
    pub email: String,
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, Schema)]
pub struct Session {
    /// Send it back as `authorization: Bearer <token>`.
    pub token: String,
    pub user: User,
}
