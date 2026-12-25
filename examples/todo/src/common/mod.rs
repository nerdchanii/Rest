pub mod auth;
pub mod timing;

use rest_rs::prelude::*;

pub use auth::{AuthGuard, CurrentUser};
pub use timing::ResponseTime;

/// Guards and interceptors that any feature module may import.
#[module(providers(AuthGuard, ResponseTime), exports(AuthGuard, ResponseTime))]
pub struct CommonModule;
