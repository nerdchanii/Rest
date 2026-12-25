use std::sync::Arc;

use rest_rs::prelude::*;

use super::dto::{CreateTodo, ListQuery, Todo};
use super::service::TodoService;
use crate::auth::{AuthGuard, CurrentUser};

#[injectable]
pub struct TodoController {
    todos: Arc<TodoService>,
}

#[controller("/todos")]
impl TodoController {
    #[get]
    async fn list(&self, #[query] query: ListQuery) -> Json<Vec<Todo>> {
        Json(self.todos.list(query.done))
    }

    #[get("/{id}")]
    async fn find(&self, #[param] id: u64) -> Result<Json<Todo>> {
        Ok(Json(self.todos.find(id)?))
    }

    #[post]
    #[guard(AuthGuard)]
    async fn create(
        &self,
        #[ext] user: CurrentUser,
        #[body] input: CreateTodo,
    ) -> Result<(StatusCode, Json<Todo>)> {
        let todo = self.todos.create(input, user.name)?;
        Ok((StatusCode::CREATED, Json(todo)))
    }

    #[delete("/{id}")]
    #[guard(AuthGuard)]
    async fn remove(&self, #[param] id: u64) -> Result<()> {
        self.todos.remove(id)
    }
}
