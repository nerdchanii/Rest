use std::sync::Arc;

use rest_rs::prelude::*;
use rest_rs::Traced;

use super::dto::{CreateTodo, Todo};
use super::repository::TodoRepository;
use crate::config::AppConfig;

/// Business rules for todos.
#[injectable]
pub struct TodoService {
    todos: Arc<dyn TodoRepository>,
    config: Arc<AppConfig>,
}

impl TodoService {
    pub async fn list(&self, done: Option<bool>) -> Result<Vec<Todo>> {
        let todos = self.todos.list().await?;
        Ok(todos
            .into_iter()
            .filter(|todo| done.is_none_or(|done| todo.done == done))
            .collect())
    }

    pub async fn find(&self, id: u64) -> Result<Todo> {
        self.todos
            .find(id)
            .await?
            .ok_or_else(|| Error::not_found(format!("todo {id} not found")))
    }

    #[around(Traced)]
    pub async fn create(&self, input: CreateTodo, owner: String) -> Result<Todo> {
        let owned = self
            .todos
            .list()
            .await?
            .iter()
            .filter(|todo| todo.owner == owner)
            .count();
        if owned >= self.config.max_todos_per_user {
            return Err(Error::conflict("todo limit reached"));
        }
        self.todos.insert(input.title, owner).await
    }

    #[around(Traced)]
    pub async fn remove(&self, id: u64) -> Result<()> {
        if self.todos.remove(id).await? {
            Ok(())
        } else {
            Err(Error::not_found(format!("todo {id} not found")))
        }
    }
}
