//! `rest_rs` — a modular backend framework on top of [`rest_rs_http`].
//!
//! Applications are built from a few attribute macros:
//!
//! * [`injectable`] — a provider whose dependencies are injected
//! * [`controller`] — an `impl` block whose methods are HTTP routes
//! * [`module`] — groups providers and controllers, and declares what it
//!   imports from and exports to other modules
//! * [`around`] — wraps a method in an [`Aspect`] (AOP)
//!
//! The dependency graph is checked **at compile time**: using a provider that
//! a module neither provides nor imports is a compile error that names the
//! missing type and the module.
//!
//! ```
//! use std::sync::Arc;
//! use rest_rs::prelude::*;
//!
//! #[injectable]
//! pub struct GreetService;
//!
//! impl GreetService {
//!     fn greet(&self, name: &str) -> String {
//!         format!("hello, {name}")
//!     }
//! }
//!
//! #[injectable]
//! pub struct GreetController {
//!     service: Arc<GreetService>,
//! }
//!
//! #[controller("/greet")]
//! impl GreetController {
//!     #[get("/{name}")]
//!     async fn greet(&self, #[param] name: String) -> String {
//!         self.service.greet(&name)
//!     }
//! }
//!
//! #[module(providers(GreetService), controllers(GreetController))]
//! pub struct AppModule;
//!
//! # async fn run() -> rest_rs::Result<()> {
//! Application::create::<AppModule>().await?.listen("127.0.0.1:3000").await
//! # }
//! ```
//!
//! Modules, controllers, guards and [`Application`] live in this crate. The
//! rest is re-exported from crates with one job each:
//!
//! | here | crate |
//! |---|---|
//! | [`http`], [`middleware`], [`Router`], [`Request`], ... | `rest-rs-http` |
//! | [`Container`], [`Has`], [`Injectable`], [`Lifecycle`] | `rest-rs-di` |
//! | [`Aspect`], [`JoinPoint`], [`Traced`] | `rest-rs-aop` |
//! | [`validation`] | `rest-rs-validation` |
//! | [`openapi`] | `rest-rs-openapi` |
//! | [`cache`] | `rest-rs-cache` |
//! | [`schedule`] | `rest-rs-schedule` |
//! | `auth` | `rest-rs-auth` |
//! | `db` | `rest-rs-db` |
//!
//! The guide lives in the repository's `docs/` folder.

#![forbid(unsafe_code)]

mod application;
pub mod env;
mod extract;
mod module;
pub mod page;
mod pipeline;

pub use application::{Application, ApplicationBuilder, Shutdown};
pub use extract::{FromRequest, Provide};
pub use module::{Controller, Module};
pub use pipeline::{Guard, Interceptor};

/// Lets a trait have `async fn` and still be used as `Arc<dyn Trait>`.
/// Put it on the trait and on each `impl` of it.
pub use async_trait::async_trait;
pub use rest_rs_aop::{Aspect, JoinPoint, Traced};
#[cfg(feature = "auth")]
pub use rest_rs_auth as auth;
pub use rest_rs_cache as cache;
#[cfg(feature = "sqlx")]
pub use rest_rs_db as db;
pub use rest_rs_di::{BootFuture, Container, Exports, Has, Injectable, Lifecycle};
pub use rest_rs_http as http;
#[cfg(feature = "tls")]
pub use rest_rs_http::tls;
#[cfg(feature = "tower")]
pub use rest_rs_http::tower;
#[cfg(feature = "ws")]
pub use rest_rs_http::ws;
pub use rest_rs_http::{
    blocking, files, health, metrics, middleware, multipart, sse, stream, trace, try_blocking,
};
pub use rest_rs_http::{
    App, Cookie, Error, IntoResponse, Json, Method, Next, Request, Response, Result, Router,
    SameSite, Server, StatusCode,
};
#[cfg(feature = "sqlx")]
pub use rest_rs_macros::transactional;
pub use rest_rs_macros::{around, controller, injectable, module, retry, Schema, Validate};
pub use rest_rs_openapi as openapi;
pub use rest_rs_openapi::Schema;
pub use rest_rs_schedule as schedule;
pub use rest_rs_validation as validation;
pub use rest_rs_validation::{Validate, ValidationErrors};

/// Everything an application file usually needs.
pub mod prelude {
    pub use crate::page::{Page, PageQuery};
    #[cfg(feature = "sqlx")]
    pub use crate::transactional;
    pub use crate::{
        around, async_trait, controller, injectable, module, retry, Application, Aspect, Error,
        FromRequest, Guard, Interceptor, IntoResponse, JoinPoint, Json, Lifecycle, Method, Next,
        Provide, Request, Response, Result, Schema, StatusCode, Traced, Validate, ValidationErrors,
    };
    pub use crate::{blocking, try_blocking};
}

/// Support code for the macros. Not part of the public API.
#[doc(hidden)]
pub mod __private {
    pub use serde_json;

    pub use rest_rs_aop::__private::*;
    pub use rest_rs_di::__private::*;
    pub use rest_rs_openapi::__private::string_schema;
}
