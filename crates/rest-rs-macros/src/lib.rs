//! Procedural macros for `rest_rs`. Use them through the `rest_rs` crate.

mod controller;
mod injectable;
mod module;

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
/// #[controller("/todos", guard(AuthGuard))]
/// impl TodoController {
///     #[get("/{id}")]
///     async fn find(&self, #[param] id: u64) -> Result<Json<Todo>> { /* ... */ }
///
///     #[post]
///     async fn create(&self, #[body] input: CreateTodo) -> Result<(StatusCode, Json<Todo>)> { /* ... */ }
/// }
/// ```
///
/// Route attributes: `#[get]`, `#[post]`, `#[put]`, `#[patch]`, `#[delete]`,
/// each with an optional path. `#[guard(A, B)]` adds guards to one route.
///
/// Every handler argument states where it comes from:
///
/// | argument | source |
/// |---|---|
/// | `#[param] id: T` | path segment `{id}` (`T: FromStr`) |
/// | `#[query] q: T` | query string (`T: Deserialize`) |
/// | `#[body] input: T` | JSON body (`T: Deserialize`) |
/// | `#[ext] user: T` | request data inserted by a guard or middleware |
/// | `req: Request` | the raw request |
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
///     controllers(TodoController),
///     exports(TodoService),
/// )]
/// pub struct TodoModule;
/// ```
///
/// * `providers` — injectables owned by this module (one instance each)
/// * `controllers` — controllers whose routes this module registers
/// * `imports` — `Other::{A, B}` makes the exported providers `A` and `B` of
///   `Other` usable here; a bare `Other` only includes its routes
/// * `exports` — providers other modules may import
#[proc_macro_attribute]
pub fn module(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand(module::expand(attr.into(), item.into()))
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
