//! Input validation.
//!
//! Derive [`Validate`](derive@crate::Validate) on a DTO and ask for it with
//! `#[body(validate)]` or `#[query(validate)]`. Invalid input is answered
//! with `422` and the list of field errors; the handler is not called.
//!
//! ```
//! use rest_rs::prelude::*;
//! use serde::Deserialize;
//!
//! #[derive(Deserialize, Validate)]
//! pub struct CreateUser {
//!     #[validate(length(min = 2, max = 30))]
//!     pub name: String,
//!     #[validate(email)]
//!     pub email: String,
//!     #[validate(range(min = 0, max = 150))]
//!     pub age: Option<u8>,
//! }
//! ```
//!
//! | rule | applies to | meaning |
//! |---|---|---|
//! | `length(min = a, max = b)` | `String`, `Vec<T>` | character / element count |
//! | `range(min = a, max = b)` | numbers | inclusive bounds |
//! | `not_blank` | `String` | has a non-whitespace character |
//! | `email` | `String` | looks like an email address |
//! | `nested` | a type that is `Validate` | validate it too |
//! | `custom = path` | anything | `fn(&T) -> Result<(), String>` |
//!
//! Either bound of `length` and `range` may be omitted. Rules on an
//! `Option<T>` field apply only when the value is present.

use std::fmt::Display;

use serde::Serialize;

use crate::Error;

/// A type that can check its own contents.
/// Usually derived: see the [module documentation](self).
pub trait Validate {
    fn validate(&self) -> Result<(), ValidationErrors>;
}

impl<T: Validate> Validate for Vec<T> {
    fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errors = ValidationErrors::new();
        for (index, item) in self.iter().enumerate() {
            errors.nest(&index.to_string(), item.validate());
        }
        errors.into_result()
    }
}

/// One failed rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldError {
    pub field: String,
    pub message: String,
}

/// All failed rules of one value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ValidationErrors {
    pub errors: Vec<FieldError>,
}

impl ValidationErrors {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a failure for `field`.
    pub fn add(&mut self, field: &str, message: impl Into<String>) {
        self.errors.push(FieldError {
            field: field.to_owned(),
            message: message.into(),
        });
    }

    /// Record the outcome of one rule.
    pub fn check(&mut self, field: &str, outcome: Option<String>) {
        if let Some(message) = outcome {
            self.add(field, message);
        }
    }

    /// Record the failures of a nested value as `field.inner`.
    pub fn nest(&mut self, field: &str, outcome: Result<(), ValidationErrors>) {
        if let Err(nested) = outcome {
            for error in nested.errors {
                self.errors.push(FieldError {
                    field: format!("{field}.{}", error.field),
                    message: error.message,
                });
            }
        }
    }

    /// `Ok(())` if nothing failed.
    pub fn into_result(self) -> Result<(), ValidationErrors> {
        if self.errors.is_empty() {
            Ok(())
        } else {
            Err(self)
        }
    }
}

/// `422 Unprocessable Entity` with the field errors under `"details"`.
impl From<ValidationErrors> for Error {
    fn from(errors: ValidationErrors) -> Self {
        Error::unprocessable("validation failed").with_details(errors.errors)
    }
}

/// The rule functions used by the derive. Each returns the failure message, if any.
pub mod rules {
    use super::Display;
    use std::cmp::Ordering;

    /// Things with a length: text (in characters) and lists (in elements).
    pub trait Length {
        fn length(&self) -> usize;
    }

    impl Length for String {
        fn length(&self) -> usize {
            self.chars().count()
        }
    }

    impl Length for str {
        fn length(&self) -> usize {
            self.chars().count()
        }
    }

    impl<T> Length for Vec<T> {
        fn length(&self) -> usize {
            self.len()
        }
    }

    pub fn length<T: Length + ?Sized>(
        value: &T,
        min: Option<usize>,
        max: Option<usize>,
    ) -> Option<String> {
        let length = value.length();
        match (min, max) {
            (Some(min), _) if length < min => {
                Some(format!("must have at least {min} item(s) or character(s)"))
            }
            (_, Some(max)) if length > max => {
                Some(format!("must have at most {max} item(s) or character(s)"))
            }
            _ => None,
        }
    }

    pub fn range<T: PartialOrd + Display>(
        value: &T,
        min: Option<T>,
        max: Option<T>,
    ) -> Option<String> {
        // Written so that a value that cannot be compared (NaN) fails.
        match (min, max) {
            (Some(min), _)
                if !matches!(
                    value.partial_cmp(&min),
                    Some(Ordering::Greater | Ordering::Equal)
                ) =>
            {
                Some(format!("must be at least {min}"))
            }
            (_, Some(max))
                if !matches!(
                    value.partial_cmp(&max),
                    Some(Ordering::Less | Ordering::Equal)
                ) =>
            {
                Some(format!("must be at most {max}"))
            }
            _ => None,
        }
    }

    pub fn not_blank(value: &str) -> Option<String> {
        value
            .trim()
            .is_empty()
            .then(|| "must not be blank".to_owned())
    }

    /// A deliberately simple check: `local@domain.tld`, no spaces.
    pub fn email(value: &str) -> Option<String> {
        let valid = match value.split_once('@') {
            Some((local, domain)) => {
                !local.is_empty()
                    && !value.contains(char::is_whitespace)
                    && !domain.contains('@')
                    && domain.split('.').count() >= 2
                    && domain.split('.').all(|part| !part.is_empty())
            }
            None => false,
        };
        (!valid).then(|| "must be a valid email address".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::rules::*;

    #[test]
    fn rules_accept_and_reject() {
        assert!(length("héllo", Some(5), Some(5)).is_none());
        assert!(length("", Some(1), None).is_some());
        assert!(length(&vec![1, 2, 3], None, Some(2)).is_some());
        assert!(range(&5, Some(1), Some(5)).is_none());
        assert!(range(&0.5, Some(1.0), None).is_some());
        assert!(not_blank("  ").is_some());
        assert!(email("ada@example.com").is_none());
        for bad in [
            "ada",
            "@example.com",
            "ada@example",
            "a da@example.com",
            "ada@@example.com",
            "ada@.com",
        ] {
            assert!(email(bad).is_some(), "{bad}");
        }
    }
}
