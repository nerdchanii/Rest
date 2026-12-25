//! A todo API laid out the way a real service would be.
//!
//! ```text
//! src/
//!   config.rs            configuration provider (reads the environment)
//!   common/              cross-cutting pieces shared by feature modules
//!     auth.rs              AuthGuard + CurrentUser
//!     timing.rs            ResponseTime interceptor
//!   todos/               one feature = one folder = one module
//!     controller.rs        presentation: HTTP in, HTTP out
//!     service.rs           business rules
//!     repository.rs        persistence, behind a trait
//!     dto.rs               request/response shapes and validation
//! ```
//!
//! Dependencies point one way: controller -> service -> repository.

pub mod common;
pub mod config;
pub mod todos;

use rest_rs::prelude::*;

use crate::config::ConfigModule;
use crate::todos::TodoModule;

#[module(imports(ConfigModule, TodoModule))]
pub struct AppModule;
