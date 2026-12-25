//! Authentication building blocks, behind the `auth` feature:
//!
//! * [`Jwt`] — signed tokens for stateless APIs
//! * [`Sessions`] — server-side sessions identified by a cookie
//!
//! Neither decides *who* may log in or *what* they may do: check passwords
//! in your own service and permissions in a [`crate::Guard`].

mod jwt;
mod session;

pub use jwt::Jwt;
pub use session::{MemorySessionStore, SessionStore, Sessions};
