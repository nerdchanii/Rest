//! Types shared by the three benchmark servers, so they all do the same work.

use serde::{Deserialize, Serialize};

pub const ADDR: &str = "127.0.0.1:3000";

#[derive(Serialize)]
pub struct User {
    pub id: u64,
    pub name: &'static str,
    pub active: bool,
}

impl User {
    pub fn with_id(id: u64) -> Self {
        Self { id, name: "ada", active: true }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Echo {
    pub title: String,
    pub count: u32,
}
