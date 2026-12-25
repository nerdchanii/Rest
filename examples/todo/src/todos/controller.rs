use std::sync::Arc;

use rest_rs::prelude::*;

use super::dto::{CreateTodo, ListQuery, Todo};
use super::service::TodoService;
use crate::common::{AuthGuard, CurrentUser, ResponseTime};

/// HTTP in, HTTP out. No business rules here.
#[injectable]
pub struct TodoController {
    todos: Arc<TodoService>,
}

#[controller("/todos", intercept(ResponseTime))]
impl TodoController {
    #[get]
    async fn list(&self, #[query] query: ListQuery) -> Result<Json<Vec<Todo>>> {
        Ok(Json(self.todos.list(query.done).await?))
    }

    #[get("/{id}")]
    async fn find(&self, #[param] id: u64) -> Result<Json<Todo>> {
        Ok(Json(self.todos.find(id).await?))
    }

    #[post]
    #[guard(AuthGuard)]
    async fn create(
        &self,
        #[ext] user: CurrentUser,
        #[body(validate)] input: CreateTodo,
    ) -> Result<(StatusCode, Json<Todo>)> {
        let todo = self.todos.create(input, user.name).await?;
        Ok((StatusCode::CREATED, Json(todo)))
    }

    #[delete("/{id}")]
    #[guard(AuthGuard)]
    async fn remove(&self, #[param] id: u64) -> Result<()> {
        self.todos.remove(id).await
    }
}
