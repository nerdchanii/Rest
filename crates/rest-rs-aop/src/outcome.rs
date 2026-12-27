//! Telling a failed call from a successful one, whatever its return type.

/// Implemented by every `Result`: what `#[transactional]` needs.
#[diagnostic::on_unimplemented(
    message = "`#[transactional]` needs a method that returns `Result`, not `{Self}`",
    note = "`Err` is what rolls the transaction back; return `Result<T>`"
)]
pub trait IsResult {}

impl<T, E> IsResult for ::core::result::Result<T, E> {}

/// Passes the future through; exists for the error message above.
pub fn returns_result<F>(future: F) -> F
where
    F: ::core::future::Future,
    F::Output: IsResult,
{
    future
}

/// Tells whether a method's output is a failure, whatever name its
/// `Result` type goes by.
pub struct Outcome<'a, T>(pub &'a T);

/// Chosen for `Result`s (aliases included): inherent methods win.
impl<T, E> Outcome<'_, ::core::result::Result<T, E>> {
    pub fn failed(&self) -> bool {
        self.0.is_err()
    }
}

/// The fallback: any other output is not a failure.
pub trait NotAResult {
    fn failed(&self) -> bool {
        false
    }
}

impl<T> NotAResult for Outcome<'_, T> {}

/// For a return type that cannot fail.
pub fn never_failed<T>(_output: &T) -> bool {
    false
}
