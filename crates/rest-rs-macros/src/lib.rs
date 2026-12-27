//! Procedural macros for `rest_rs`. Use them through the `rest_rs` crate.

#![forbid(unsafe_code)]

mod aspect;
mod controller;
mod injectable;
mod module;
mod retry;
mod schema;
mod transactional;
mod validate;

use proc_macro::TokenStream;
use syn::{GenericArgument, PathArguments, Type};

/// Make a type constructible by dependency injection.
///
/// On a struct, every field must be an `Arc<T>` of another provider:
///
/// ```ignore
/// #[injectable]
/// pub struct TodoService {
///     store: Arc<TodoStore>,
/// }
/// ```
///
/// On an `impl` block, the `new` function is the constructor. Its arguments
/// must be `Arc<T>`; it may be `async` and may return `Self` or `Result<Self>`:
///
/// ```ignore
/// #[injectable]
/// impl Database {
///     async fn new(config: Arc<Config>) -> Result<Self> { /* connect */ }
/// }
/// ```
#[proc_macro_attribute]
pub fn injectable(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand(injectable::expand(attr.into(), item.into()))
}

/// Turn an `impl` block into a set of routes.
///
/// ```ignore
/// #[controller("/todos", guard(AuthGuard), intercept(AuditInterceptor))]
/// impl TodoController {
///     #[get("/{id}")]
///     async fn find(&self, #[param] id: u64) -> Result<Json<Todo>> { /* ... */ }
///
///     #[post]
///     async fn create(&self, #[body(validate)] input: CreateTodo) -> Result<(StatusCode, Json<Todo>)> { /* ... */ }
/// }
/// ```
///
/// Route attributes: `#[get]`, `#[post]`, `#[put]`, `#[patch]`, `#[delete]`,
/// each with an optional path. `#[guard(A, B)]` and `#[intercept(A, B)]` add
/// guards and interceptors to one route; the same options on `#[controller]`
/// apply to every route.
///
/// Every handler argument states where it comes from:
///
/// | argument | source |
/// |---|---|
/// | `#[param] id: T` | path segment `{id}` (`T: FromStr`) |
/// | `#[query] q: T` | query string (`T: Deserialize`) |
/// | `#[body] input: T` | JSON body (`T: Deserialize`) |
/// | `#[header("x-name")] v: T` | request header (`T: FromStr`, or `Option<T>`) |
/// | `#[ext] user: T` | request data inserted by a guard or middleware |
/// | `req: Request` | the raw request |
///
/// `#[body(validate)]` and `#[query(validate)]` also run `Validate::validate`
/// and answer `422` when it fails.
///
/// Path parameters are checked at compile time against the route path.
#[proc_macro_attribute]
pub fn controller(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand(controller::expand(attr.into(), item.into()))
}

/// Declare a module on a unit struct.
///
/// ```ignore
/// #[module(
///     imports(AuthModule::{AuthGuard}, HealthModule),
///     providers(TodoService),
///     binds(dyn TodoRepository => InMemoryTodoRepository),
///     controllers(TodoController),
///     exports(TodoService),
///     lifecycle(TodoService),
/// )]
/// pub struct TodoModule;
/// ```
///
/// * `providers` — injectables owned by this module (one instance each)
/// * `binds` — `dyn Trait => Implementation`: inject `Arc<dyn Trait>`, get the implementation
/// * `controllers` — controllers whose routes this module registers
/// * `imports` — `Other::{A, B}` makes the exported providers `A` and `B` of
///   `Other` usable here; a bare `Other` only includes its routes
/// * `exports` — providers other modules may import
/// * `lifecycle` — providers of this module whose `Lifecycle` hooks run at start and shutdown
#[proc_macro_attribute]
pub fn module(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand(module::expand(attr.into(), item.into()))
}

/// Wrap an `async` method in one or more aspects (AOP).
///
/// ```ignore
/// impl TodoService {
///     #[around(Traced)]
///     pub async fn create(&self, input: CreateTodo) -> Result<Todo> { /* ... */ }
///
///     // An aspect with dependencies is an injected field.
///     #[around(self.audit, Traced)]
///     pub async fn remove(&self, id: u64) -> Result<()> { /* ... */ }
/// }
/// ```
///
/// Each argument is an expression of a type that implements `Aspect`.
/// The first one listed is the outermost.
#[proc_macro_attribute]
pub fn around(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand(aspect::expand(attr.into(), item.into()))
}

/// Run an `async` method again when it returns `Err`.
///
/// ```ignore
/// impl PaymentClient {
///     #[retry(times = 3, delay_ms = 100, when = is_transient)]
///     pub async fn charge(&self, order: OrderId, amount: u64) -> Result<Receipt, GatewayError> { /* ... */ }
/// }
///
/// fn is_transient(error: &GatewayError) -> bool {
///     matches!(error, GatewayError::Timeout | GatewayError::Unavailable)
/// }
/// ```
///
/// * `times` — total attempts, including the first (required, at least 2)
/// * `delay_ms` — wait before the second attempt; doubles each time, capped at 30s (default 0)
/// * `when` — `fn(&E) -> bool` deciding whether an error is worth retrying (default: always)
///
/// The method must return `Result`, and every argument must be `Clone`
/// (references are), because each attempt gets its own copy.
/// Only retry operations that are safe to repeat.
#[proc_macro_attribute]
pub fn retry(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand(retry::expand(attr.into(), item.into()))
}

/// Run an `async` method in a database transaction. Needs a database
/// adapter: the `sqlx` feature of `rest-rs`, `rest-rs-seaorm` or
/// `rest-rs-diesel`.
///
/// ```ignore
/// #[transactional(self.db)]
/// pub async fn transfer(&self, from: i64, to: i64, amount: i64) -> Result<()> {
///     self.withdraw(from, amount).await?;
///     self.deposit(to, amount).await
/// }
/// ```
///
/// `Ok` commits, `Err` or a panic rolls back. The argument is the
/// `Db` (or `Arc<Db>`) to open the transaction on: any type with an
/// `async fn transaction(&self, work: impl Future)`. The error type must
/// implement `From` for the adapter's error (`sqlx::Error`,
/// `sea_orm::DbErr`, `rest_rs_diesel::DbError`); `rest_rs::Error` does.
#[proc_macro_attribute]
pub fn transactional(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand(transactional::expand(attr.into(), item.into()))
}

/// Derive `Validate` from `#[validate(...)]` rules on the fields.
/// See `rest_rs::validation` for the list of rules.
#[proc_macro_derive(Validate, attributes(validate))]
pub fn derive_validate(input: TokenStream) -> TokenStream {
    expand(validate::expand(input.into()))
}

/// Derive `rest_rs::openapi::Schema`: the JSON shape of a type, for the
/// generated OpenAPI document.
///
/// Works on structs with named fields and on enums whose variants carry no
/// data. Doc comments become descriptions. `#[serde(rename)]`,
/// `#[serde(rename_all)]`, `#[serde(skip)]` and `#[serde(default)]` are
/// respected so the schema matches the JSON, and `#[validate(..)]` rules
/// appear as `minLength`, `maximum` and so on.
#[proc_macro_derive(Schema, attributes(serde, validate))]
pub fn derive_schema(input: TokenStream) -> TokenStream {
    expand(schema::expand(input.into()))
}

fn expand(result: syn::Result<proc_macro2::TokenStream>) -> TokenStream {
    result.unwrap_or_else(syn::Error::into_compile_error).into()
}

/// `Arc<T>` -> `T`
fn arc_inner(ty: &Type) -> Option<&Type> {
    let Type::Path(path) = ty else { return None };
    let segment = path.path.segments.last()?;
    if segment.ident != "Arc" {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &segment.arguments else {
        return None;
    };
    match args.args.first() {
        Some(GenericArgument::Type(inner)) if args.args.len() == 1 => Some(inner),
        _ => None,
    }
}
