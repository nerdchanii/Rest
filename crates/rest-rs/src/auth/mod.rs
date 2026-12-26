//! Authentication building blocks, behind the `auth` feature:
//!
//! * [`Jwt`] — signed tokens for stateless APIs
//! * [`Sessions`] — server-side sessions identified by a cookie
//! * `JwtVerifier` — tokens issued by an identity provider (`RS256`, `ES256`),
//!   behind the `jwks` feature
//!
//! Neither decides *who* may log in or *what* they may do: check passwords
//! in your own service and permissions in a [`crate::Guard`].

#[cfg(feature = "jwks")]
mod jwks;
mod jwt;
mod session;

#[cfg(feature = "jwks")]
pub use jwks::JwtVerifier;
pub use jwt::Jwt;
pub use session::{MemorySessionStore, SessionStore, Sessions};
