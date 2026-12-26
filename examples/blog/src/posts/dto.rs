use rest_rs::{Schema, Validate};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Schema, sqlx::FromRow)]
pub struct Post {
    pub id: i64,
    pub author_id: i64,
    pub author: String,
    pub title: String,
    pub body: String,
}

#[derive(Debug, Deserialize, Validate, Schema)]
pub struct PostInput {
    #[validate(not_blank, length(max = 120))]
    pub title: String,
    #[validate(not_blank, length(max = 20000))]
    pub body: String,
}

/// `?page=2&per_page=20`. Both are optional.
#[derive(Debug, Deserialize, Validate, Schema)]
pub struct Page {
    #[serde(default = "first_page")]
    #[validate(range(min = 1))]
    pub page: u32,
    #[serde(default = "default_per_page")]
    #[validate(range(min = 1, max = 100))]
    pub per_page: u32,
}

fn first_page() -> u32 {
    1
}

fn default_per_page() -> u32 {
    20
}
