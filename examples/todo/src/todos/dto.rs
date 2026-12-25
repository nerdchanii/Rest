use rest_rs::{Schema, Validate};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Schema)]
pub struct Todo {
    pub id: u64,
    pub title: String,
    pub done: bool,
    pub owner: String,
}

#[derive(Debug, Deserialize, Validate, Schema)]
pub struct CreateTodo {
    #[validate(not_blank, length(max = 100))]
    pub title: String,
}

#[derive(Debug, Deserialize, Schema)]
pub struct ListQuery {
    pub done: Option<bool>,
}
