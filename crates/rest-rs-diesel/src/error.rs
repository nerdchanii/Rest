use std::fmt;

use diesel_async::pooled_connection::deadpool::PoolError;

/// What can go wrong between a query and the database. A failed query
/// itself is a `diesel::result::Error`.
#[derive(Debug)]
#[non_exhaustive]
pub enum DbError {
    /// No connection: the database is unreachable, or all are in use.
    Pool(PoolError),
    /// `BEGIN`, `COMMIT` or `ROLLBACK` failed.
    Transaction(diesel::result::Error),
    /// The transaction was given up because its connection was still in
    /// use when it ended.
    Escaped(&'static str),
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pool(error) => write!(f, "no database connection: {error}"),
            Self::Transaction(error) => write!(f, "transaction failed: {error}"),
            Self::Escaped(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for DbError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Pool(error) => Some(error),
            Self::Transaction(error) => Some(error),
            Self::Escaped(_) => None,
        }
    }
}

impl From<PoolError> for DbError {
    fn from(error: PoolError) -> Self {
        Self::Pool(error)
    }
}

impl From<diesel::result::Error> for DbError {
    fn from(error: diesel::result::Error) -> Self {
        Self::Transaction(error)
    }
}
