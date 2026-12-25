//! Typed access to environment variables, for configuration providers.
//!
//! ```
//! use rest_rs::prelude::*;
//! use rest_rs::env;
//!
//! pub struct AppConfig {
//!     pub port: u16,
//!     pub database_url: String,
//! }
//!
//! #[injectable]
//! impl AppConfig {
//!     fn new() -> Result<Self> {
//!         Ok(Self {
//!             port: env::or("PORT", 3000)?,
//!             database_url: env::required("DATABASE_URL")?,
//!         })
//!     }
//! }
//! ```
//!
//! A missing or malformed variable stops the application at startup with a
//! message naming the variable.

use std::str::FromStr;

use crate::{Error, Result};

/// The variable `name` parsed as `T`, or `None` if it is not set.
pub fn optional<T: FromStr>(name: &str) -> Result<Option<T>> {
    match std::env::var(name) {
        Ok(raw) => raw.parse().map(Some).map_err(|_| {
            Error::internal(format!(
                "environment variable `{name}` is not a valid `{}`",
                std::any::type_name::<T>()
            ))
        }),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(Error::internal(format!(
            "environment variable `{name}` is not valid UTF-8"
        ))),
    }
}

/// The variable `name` parsed as `T`. Not being set is an error.
pub fn required<T: FromStr>(name: &str) -> Result<T> {
    optional(name)?
        .ok_or_else(|| Error::internal(format!("environment variable `{name}` is not set")))
}

/// The variable `name` parsed as `T`, or `default` if it is not set.
pub fn or<T: FromStr>(name: &str, default: T) -> Result<T> {
    Ok(optional(name)?.unwrap_or(default))
}
