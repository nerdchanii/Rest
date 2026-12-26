//! The files the generators write. `{{snake}}`, `{{Pascal}}`, `{{route}}`
//! and `{{words}}` are replaced with the spellings of the name.

use crate::names::Name;

pub fn render(template: &str, name: &Name) -> String {
    template
        .replace("{{snake}}", &name.snake)
        .replace("{{Pascal}}", &name.pascal)
        .replace("{{route}}", &name.route)
        .replace("{{words}}", &name.words)
}

pub const GITIGNORE: &str = "/target\n.env\n";

pub const CARGO_TOML: &str = r#"[package]
name = "{{package}}"
version = "0.1.0"
edition = "2021"

[dependencies]
rest-rs = {{rest_rs}}
serde = { version = "1", features = ["derive"] }
serde_json = "1"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
tracing = "0.1"
tracing-subscriber = "0.3"
"#;

pub const MAIN_RS: &str = r#"use rest_rs::{env, Application, Result};
use {{snake}}::{configure, AppModule};

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();

    let port: u16 = env::or("PORT", 3000)?;
    configure(Application::create::<AppModule>().await?)
        .listen(("0.0.0.0", port))
        .await
}
"#;

pub const LIB_RS: &str = r#"//! One feature = one folder = one module. Add features with
//! `rest generate resource <name>`.

pub mod config;
pub mod health;

use std::time::Duration;

use rest_rs::middleware::{compression, logger, request_id, security_headers, timeout};
use rest_rs::openapi::Info;
use rest_rs::prelude::*;

use crate::health::HealthModule;

/// The root module: everything the application is made of.
///
/// `ConfigModule` is not listed here: a feature that needs the settings
/// imports them itself, with `imports(ConfigModule::{AppConfig})`.
#[module(imports(HealthModule))]
pub struct AppModule;

/// Middleware and API documentation. `main` and the tests both build the
/// application through this, so tests exercise what production runs.
pub fn configure(app: Application) -> Application {
    app.middleware(request_id)
        .middleware(logger)
        .middleware(security_headers)
        .middleware(timeout(Duration::from_secs(30)))
        .middleware(compression)
        .openapi(
            "/openapi.json",
            Info::new("{{Pascal}} API", env!("CARGO_PKG_VERSION")),
        )
        .swagger_ui("/docs", "/openapi.json")
}
"#;

pub const CONFIG_RS: &str = r#"use rest_rs::env;
use rest_rs::prelude::*;

/// Settings read once at startup. A bad value stops the app before it serves.
pub struct AppConfig {
    pub environment: String,
}

#[injectable]
impl AppConfig {
    fn new() -> Result<Self> {
        Ok(Self {
            environment: env::or("APP_ENV", "development".to_owned())?,
        })
    }
}

#[module(providers(AppConfig), exports(AppConfig))]
pub struct ConfigModule;
"#;

pub const HEALTH_RS: &str = r#"use rest_rs::health::Report;
use rest_rs::prelude::*;

#[injectable]
pub struct HealthController;

#[controller("/health")]
impl HealthController {
    /// Whether the process is up. Add `.check("database", ..)` for each
    /// dependency the application cannot work without.
    #[get]
    async fn check(&self) -> Report {
        Report::new()
    }
}

#[module(controllers(HealthController))]
pub struct HealthModule;
"#;

pub const API_TEST_RS: &str = r#"//! Tests run against the wired application, without opening a socket.

use rest_rs::prelude::*;
use rest_rs::App;
use {{snake}}::{configure, AppModule};

async fn app() -> App {
    configure(Application::create::<AppModule>().await.unwrap())
        .build()
        .unwrap()
}

#[tokio::test]
async fn health_check_answers() {
    let res = app().await.handle(Request::get("/health")).await;
    assert_eq!(res.status, StatusCode::OK);
}

#[tokio::test]
async fn unknown_paths_are_404() {
    let res = app().await.handle(Request::get("/nope")).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_api_is_documented() {
    let res = app().await.handle(Request::get("/openapi.json")).await;
    assert_eq!(res.status, StatusCode::OK);
}
"#;

pub const README_MD: &str = r#"# {{Pascal}}

A [Rest.rs](https://github.com/nerdchanii/rest) application.

```bash
cargo run
```

```bash
cargo test
```

| URL | What |
|---|---|
| `http://localhost:3000/health` | health check |
| `http://localhost:3000/docs` | API documentation (Swagger UI) |
| `http://localhost:3000/openapi.json` | OpenAPI document |

Add a feature:

```bash
rest generate resource product
```

Settings come from the environment: `PORT` (default 3000), `APP_ENV`.
"#;

pub const AGENTS_MD: &str = r#"# Working in this project

This is a [Rest.rs](https://github.com/nerdchanii/rest) application. The
compiler checks the wiring: when a build fails, the error message says which
attribute to add.

## Layout

```text
src/
  main.rs        starts the server
  lib.rs         AppModule (the list of feature modules) and `configure`
                 (middleware, OpenAPI), shared by `main` and the tests
  config.rs      AppConfig: settings from the environment
  health.rs      GET /health
  <feature>/     one folder per feature
    mod.rs         the feature's module: what it provides, imports, exports
    dto.rs         request and response shapes, validation rules
    repository.rs  storage, behind a trait (in memory until you replace it)
    service.rs     business rules
    controller.rs  HTTP in, HTTP out; no business rules
tests/           tests against the whole application, no socket needed
```

## Rules

1. Start a feature with `rest generate resource <name>`, then change the generated files to fit: the fields in `dto.rs`, the storage in `repository.rs`.
2. Dependencies point one way: controller -> service -> repository (a trait, bound in `mod.rs` with `binds(dyn XRepository => Impl)`).
3. A struct that is injected gets `#[injectable]` and is listed in its module's `providers(..)`.
4. To use a provider from another module: that module lists it in `exports(..)`, and this module lists the module in `imports(..)`.
5. Handlers return `Result<T>`; use `?`. Never `unwrap()` or `expect()` on a request path.
6. Errors are `Error::not_found(..)`, `Error::bad_request(..)`, `Error::conflict(..)`, `Error::unauthorized(..)`, `Error::forbidden(..)`.
7. Request bodies are `#[body(validate)] input: Dto` with `#[derive(Deserialize, Validate, Schema)]` on the DTO.
8. Blocking work (CPU-heavy code, synchronous I/O) goes in `blocking(|| ..)` or `try_blocking(|| ..)`.
9. Every route gets a test in `tests/`, including one failure case.

## Handler arguments

| Attribute | Source |
|---|---|
| `#[param] id: u64` | path `/{id}` |
| `#[query] q: ListQuery` | query string |
| `#[body] dto: T` / `#[body(validate)]` | JSON body |
| `#[header("x-name")] v: String` | header (`Option<T>` if optional) |
| `#[cookie("name")] v: String` | cookie |
| `#[ext] user: CurrentUser` | value a guard put on the request with `req.insert(..)` |
| `#[extract] page: Page` | a type that implements `FromRequest` |
| `#[from(self.tokens)] user: CurrentUser` | built by an injected provider (`Provide<T>`) |
| `req: Request` | the whole request |

## What is in scope

`use rest_rs::prelude::*;` brings the attributes (`module`, `injectable`,
`controller`, `around`, `retry`, `transactional`, `async_trait`), the traits
(`Guard`, `Interceptor`, `Aspect`, `Lifecycle`, `Provide`, `FromRequest`,
`Validate`, `Schema`) and the types (`Application`, `Request`, `Response`,
`Json`, `Error`, `Result`, `StatusCode`, `Next`, `JoinPoint`), plus
`blocking` and `try_blocking`. The route attributes (`get`, `post`, ..),
`guard`, `status` and the argument attributes only work inside a
`#[controller]` block and need no import.

Inside a guard, read what an earlier guard stored with
`req.extension::<T>()` (an `Option`) or `req.require::<T>()?`.

## Before finishing

```bash
cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test
```
"#;

pub const RESOURCE_MOD_RS: &str = r#"mod controller;
mod dto;
mod repository;
mod service;

use rest_rs::prelude::*;

pub use controller::{{Pascal}}Controller;
pub use dto::{Create{{Pascal}}, Update{{Pascal}}, {{Pascal}}};
pub use repository::{InMemory{{Pascal}}Repository, {{Pascal}}Repository};
pub use service::{{Pascal}}Service;

#[module(
    providers({{Pascal}}Service),
    binds(dyn {{Pascal}}Repository => InMemory{{Pascal}}Repository),
    controllers({{Pascal}}Controller),
    exports({{Pascal}}Service),
)]
pub struct {{Pascal}}Module;
"#;

pub const RESOURCE_DTO_RS: &str = r#"use rest_rs::{Schema, Validate};
use serde::{Deserialize, Serialize};

/// One {{words}}, as the API returns it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Schema)]
pub struct {{Pascal}} {
    pub id: u64,
    pub name: String,
}

/// What a client sends to create a {{words}}.
#[derive(Debug, Deserialize, Validate, Schema)]
pub struct Create{{Pascal}} {
    #[validate(not_blank, length(max = 100))]
    pub name: String,
}

/// What a client sends to change a {{words}}. Absent fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
pub struct Update{{Pascal}} {
    #[validate(not_blank, length(max = 100))]
    pub name: Option<String>,
}
"#;

pub const RESOURCE_REPOSITORY_RS: &str = r#"use std::sync::Mutex;

use rest_rs::prelude::*;

use super::dto::{{Pascal}};

/// Where {{words}} records are kept. The service only knows this trait:
/// to use a database, write another implementation and change the
/// `binds(..)` line in `mod.rs`.
#[async_trait]
pub trait {{Pascal}}Repository: Send + Sync {
    async fn list(&self) -> Result<Vec<{{Pascal}}>>;
    async fn find(&self, id: u64) -> Result<Option<{{Pascal}}>>;
    async fn insert(&self, name: String) -> Result<{{Pascal}}>;
    async fn save(&self, record: {{Pascal}}) -> Result<()>;
    /// Whether there was a record to delete.
    async fn delete(&self, id: u64) -> Result<bool>;
}

/// Records in memory, so the generated code runs as it is. They are lost
/// on restart.
#[derive(Default)]
pub struct InMemory{{Pascal}}Repository {
    records: Mutex<Vec<{{Pascal}}>>,
    last_id: Mutex<u64>,
}

#[injectable]
impl InMemory{{Pascal}}Repository {
    fn new() -> Self {
        Self::default()
    }
}

impl InMemory{{Pascal}}Repository {
    fn records(&self) -> std::sync::MutexGuard<'_, Vec<{{Pascal}}>> {
        self.records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[async_trait]
impl {{Pascal}}Repository for InMemory{{Pascal}}Repository {
    async fn list(&self) -> Result<Vec<{{Pascal}}>> {
        Ok(self.records().clone())
    }

    async fn find(&self, id: u64) -> Result<Option<{{Pascal}}>> {
        Ok(self.records().iter().find(|record| record.id == id).cloned())
    }

    async fn insert(&self, name: String) -> Result<{{Pascal}}> {
        let id = {
            let mut last_id = self
                .last_id
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *last_id += 1;
            *last_id
        };
        let record = {{Pascal}} { id, name };
        self.records().push(record.clone());
        Ok(record)
    }

    async fn save(&self, record: {{Pascal}}) -> Result<()> {
        if let Some(existing) = self.records().iter_mut().find(|r| r.id == record.id) {
            *existing = record;
        }
        Ok(())
    }

    async fn delete(&self, id: u64) -> Result<bool> {
        let mut records = self.records();
        let before = records.len();
        records.retain(|record| record.id != id);
        Ok(records.len() != before)
    }
}
"#;

pub const RESOURCE_SERVICE_RS: &str = r#"use std::sync::Arc;

use rest_rs::prelude::*;

use super::dto::{Create{{Pascal}}, Update{{Pascal}}, {{Pascal}}};
use super::repository::{{Pascal}}Repository;

/// Business rules for the {{words}} feature. Storage is behind
/// [`{{Pascal}}Repository`], so the rules can be tested without it.
#[injectable]
pub struct {{Pascal}}Service {
    repository: Arc<dyn {{Pascal}}Repository>,
}

impl {{Pascal}}Service {
    pub async fn list(&self) -> Result<Vec<{{Pascal}}>> {
        self.repository.list().await
    }

    pub async fn find(&self, id: u64) -> Result<{{Pascal}}> {
        self.repository
            .find(id)
            .await?
            .ok_or_else(|| Error::not_found(format!("{{words}} {id} not found")))
    }

    pub async fn create(&self, input: Create{{Pascal}}) -> Result<{{Pascal}}> {
        self.repository.insert(input.name).await
    }

    pub async fn update(&self, id: u64, input: Update{{Pascal}}) -> Result<{{Pascal}}> {
        let mut record = self.find(id).await?;
        if let Some(name) = input.name {
            record.name = name;
        }
        self.repository.save(record.clone()).await?;
        Ok(record)
    }

    pub async fn remove(&self, id: u64) -> Result<()> {
        if !self.repository.delete(id).await? {
            return Err(Error::not_found(format!("{{words}} {id} not found")));
        }
        Ok(())
    }
}
"#;

pub const RESOURCE_CONTROLLER_RS: &str = r#"use std::sync::Arc;

use rest_rs::prelude::*;

use super::dto::{Create{{Pascal}}, Update{{Pascal}}, {{Pascal}}};
use super::service::{{Pascal}}Service;

/// HTTP in, HTTP out. No business rules here.
#[injectable]
pub struct {{Pascal}}Controller {
    service: Arc<{{Pascal}}Service>,
}

#[controller("/{{route}}")]
impl {{Pascal}}Controller {
    /// List every {{words}}.
    #[get]
    async fn list(&self) -> Result<Json<Vec<{{Pascal}}>>> {
        Ok(Json(self.service.list().await?))
    }

    /// Fetch one {{words}}.
    #[get("/{id}")]
    async fn find(&self, #[param] id: u64) -> Result<Json<{{Pascal}}>> {
        Ok(Json(self.service.find(id).await?))
    }

    /// Create a {{words}}.
    #[post]
    #[status(201)]
    async fn create(&self, #[body(validate)] input: Create{{Pascal}}) -> Result<Json<{{Pascal}}>> {
        Ok(Json(self.service.create(input).await?))
    }

    /// Change a {{words}}.
    #[patch("/{id}")]
    async fn update(&self, #[param] id: u64, #[body(validate)] input: Update{{Pascal}}) -> Result<Json<{{Pascal}}>> {
        Ok(Json(self.service.update(id, input).await?))
    }

    /// Delete a {{words}}.
    #[delete("/{id}")]
    #[status(204)]
    async fn remove(&self, #[param] id: u64) -> Result<()> {
        self.service.remove(id).await
    }
}
"#;

pub const RESOURCE_TEST_RS: &str = r#"use std::sync::Arc;

use rest_rs::prelude::*;
use rest_rs::App;
use serde_json::{json, Value};
use {{package}}::{{snake}}::{{{Pascal}}, {{Pascal}}Repository};
use {{package}}::{configure, AppModule};

async fn app() -> App {
    configure(Application::create::<AppModule>().await.unwrap())
        .build()
        .unwrap()
}

#[tokio::test]
async fn create_read_update_delete() {
    let app = app().await;

    let res = app
        .handle(Request::post("/{{route}}").with_json(&json!({ "name": "first" })))
        .await;
    assert_eq!(res.status, StatusCode::CREATED);
    let created: Value = res.body_json().unwrap();
    let id = created["id"].as_u64().unwrap();
    let path = format!("/{{route}}/{id}");

    let res = app.handle(Request::get(&path)).await;
    assert_eq!(res.body_json::<Value>().unwrap()["name"], "first");

    let res = app
        .handle(Request::patch(&path).with_json(&json!({ "name": "renamed" })))
        .await;
    assert_eq!(res.body_json::<Value>().unwrap()["name"], "renamed");

    let res = app.handle(Request::get("/{{route}}")).await;
    assert_eq!(res.body_json::<Vec<Value>>().unwrap().len(), 1);

    let res = app.handle(Request::delete(&path)).await;
    assert_eq!(res.status, StatusCode::NO_CONTENT);
    let res = app.handle(Request::get(&path)).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn invalid_input_is_refused() {
    let app = app().await;
    let res = app
        .handle(Request::post("/{{route}}").with_json(&json!({ "name": "  " })))
        .await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    let res = app.handle(Request::get("/{{route}}/not-a-number")).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
}

/// Storage that always fails, to see what callers get when it does.
struct Broken;

#[async_trait]
impl {{Pascal}}Repository for Broken {
    async fn list(&self) -> Result<Vec<{{Pascal}}>> {
        Err(Error::internal("the database is down"))
    }
    async fn find(&self, _id: u64) -> Result<Option<{{Pascal}}>> {
        Err(Error::internal("the database is down"))
    }
    async fn insert(&self, _name: String) -> Result<{{Pascal}}> {
        Err(Error::internal("the database is down"))
    }
    async fn save(&self, _record: {{Pascal}}) -> Result<()> {
        Err(Error::internal("the database is down"))
    }
    async fn delete(&self, _id: u64) -> Result<bool> {
        Err(Error::internal("the database is down"))
    }
}

#[tokio::test]
async fn storage_failures_are_a_500_without_details() {
    // Any provider can be replaced for a test.
    let app = Application::builder::<AppModule>()
        .override_with::<dyn {{Pascal}}Repository>(Arc::new(Broken))
        .create()
        .await
        .unwrap()
        .build()
        .unwrap();
    let res = app.handle(Request::get("/{{route}}")).await;
    assert_eq!(res.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!res.body_text().contains("database"));
}
"#;

pub const MODULE_MOD_RS: &str = r#"use rest_rs::prelude::*;

/// The {{words}} feature. List what it is made of:
///
/// * `providers(..)`: injectable structs
/// * `controllers(..)`: controllers
/// * `imports(..)`: modules whose exports this one uses
/// * `exports(..)`: providers other modules may use
#[module]
pub struct {{Pascal}}Module;
"#;
