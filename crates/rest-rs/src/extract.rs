use std::future::Future;

use rest_rs_http::{Request, Result};

/// A value built from the request alone, once per request.
///
/// Take it in a handler with `#[extract]`:
///
/// ```
/// use rest_rs::prelude::*;
///
/// pub struct Pagination {
///     pub page: u32,
///     pub size: u32,
/// }
///
/// impl FromRequest for Pagination {
///     async fn from_request(req: &mut Request) -> Result<Self> {
///         #[derive(serde::Deserialize)]
///         struct Raw {
///             page: Option<u32>,
///             size: Option<u32>,
///         }
///         let raw: Raw = req.query()?;
///         Ok(Self { page: raw.page.unwrap_or(1), size: raw.size.unwrap_or(20).min(100) })
///     }
/// }
/// ```
///
/// When building the value needs an injected dependency, use [`Provide`].
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be built from a request",
    note = "implement `FromRequest` for `{Self}`, or use another source such as `#[ext]` or `#[from(self.field)]`"
)]
pub trait FromRequest: Sized {
    fn from_request(req: &mut Request) -> impl Future<Output = Result<Self>> + Send;
}

/// A provider that builds a `T` for each request, with access to its own
/// injected dependencies: a request-scoped value.
///
/// Take the value in a handler with `#[from(self.field)]`, where `field` is
/// the provider injected into the controller:
///
/// ```ignore
/// impl Provide<CurrentUser> for AuthService {
///     async fn provide(&self, req: &mut Request) -> Result<CurrentUser> {
///         let token = req.bearer_token().ok_or_else(|| Error::unauthorized("missing token"))?;
///         self.users.find_by_token(token).await
///     }
/// }
///
/// #[get("/me")]
/// async fn me(&self, #[from(self.auth)] user: CurrentUser) -> Json<CurrentUser> { Json(user) }
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` does not provide `{T}` for a request",
    note = "implement `Provide<{T}>` for `{Self}`"
)]
pub trait Provide<T>: Send + Sync {
    fn provide(&self, req: &mut Request) -> impl Future<Output = Result<T>> + Send;
}
