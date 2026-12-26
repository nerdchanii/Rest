//! Paged lists: the query a client sends and the body it gets back.
//!
//! ```ignore
//! #[get("/")]
//! async fn list(&self, #[query(validate)] page: PageQuery) -> Result<Json<Page<Todo>>> {
//!     let total = self.todos.count().await?;
//!     let items = self.todos.list(page.limit(), page.offset()).await?;
//!     Ok(Json(Page::new(items, &page, total)))
//! }
//! ```

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::openapi::{Components, Schema};
use crate::{Validate, ValidationErrors};

/// `?page=2&per_page=20`. Pages start at 1; both parts are optional.
///
/// Take it with `#[query(validate)]`: validation refuses page `0` and a
/// `per_page` above [`PageQuery::MAX_PER_PAGE`], so a client cannot ask
/// for the whole table at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct PageQuery {
    #[serde(default = "first_page")]
    pub page: u32,
    #[serde(default = "default_per_page")]
    pub per_page: u32,
}

fn first_page() -> u32 {
    1
}

fn default_per_page() -> u32 {
    PageQuery::DEFAULT_PER_PAGE
}

impl Default for PageQuery {
    fn default() -> Self {
        Self {
            page: 1,
            per_page: Self::DEFAULT_PER_PAGE,
        }
    }
}

impl PageQuery {
    pub const DEFAULT_PER_PAGE: u32 = 20;
    pub const MAX_PER_PAGE: u32 = 100;

    /// How many rows to read: `LIMIT`.
    pub fn limit(&self) -> i64 {
        i64::from(self.per_page.clamp(1, Self::MAX_PER_PAGE))
    }

    /// How many rows to skip: `OFFSET`.
    pub fn offset(&self) -> i64 {
        i64::from(self.page.max(1) - 1) * self.limit()
    }
}

impl Validate for PageQuery {
    fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errors = ValidationErrors::new();
        if self.page < 1 {
            errors.add("page", "must be at least 1");
        }
        if !(1..=Self::MAX_PER_PAGE).contains(&self.per_page) {
            errors.add(
                "per_page",
                format!("must be between 1 and {}", Self::MAX_PER_PAGE),
            );
        }
        errors.into_result()
    }
}

impl Schema for PageQuery {
    fn schema(_: &mut Components) -> Value {
        json!({
            "type": "object",
            "properties": {
                "page": { "type": "integer", "minimum": 1, "default": 1 },
                "per_page": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": Self::MAX_PER_PAGE,
                    "default": Self::DEFAULT_PER_PAGE
                }
            }
        })
    }
}

/// One page of a longer list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub page: u32,
    pub per_page: u32,
    /// How many items there are across all pages.
    pub total: u64,
    pub total_pages: u64,
}

impl<T> Page<T> {
    /// `total` is the count of all matching items, not of this page.
    pub fn new(items: Vec<T>, query: &PageQuery, total: u64) -> Self {
        let per_page = query.per_page.clamp(1, PageQuery::MAX_PER_PAGE);
        Self {
            items,
            page: query.page.max(1),
            per_page,
            total,
            total_pages: total.div_ceil(u64::from(per_page)),
        }
    }

    /// The same page with each item converted, e.g. a row into its DTO.
    pub fn map<U>(self, convert: impl FnMut(T) -> U) -> Page<U> {
        Page {
            items: self.items.into_iter().map(convert).collect(),
            page: self.page,
            per_page: self.per_page,
            total: self.total,
            total_pages: self.total_pages,
        }
    }
}

impl<T: Schema> Schema for Page<T> {
    fn schema(components: &mut Components) -> Value {
        json!({
            "type": "object",
            "properties": {
                "items": { "type": "array", "items": T::schema(components) },
                "page": { "type": "integer" },
                "per_page": { "type": "integer" },
                "total": { "type": "integer" },
                "total_pages": { "type": "integer" }
            },
            "required": ["items", "page", "per_page", "total", "total_pages"]
        })
    }
}
