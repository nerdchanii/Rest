use std::sync::Mutex;

use rest_rs::prelude::*;

use super::dto::Todo;

/// Persistence for todos. The service depends on this trait, never on a
/// concrete store, so the store can be swapped (or faked in tests).
#[async_trait]
pub trait TodoRepository: Send + Sync {
    async fn list(&self) -> Result<Vec<Todo>>;
    async fn find(&self, id: u64) -> Result<Option<Todo>>;
    async fn insert(&self, title: String, owner: String) -> Result<Todo>;
    async fn remove(&self, id: u64) -> Result<bool>;
}

/// Keeps todos in memory. A real app would bind a database-backed type instead.
pub struct InMemoryTodoRepository {
    todos: Mutex<Vec<Todo>>,
}

#[injectable]
impl InMemoryTodoRepository {
    fn new() -> Self {
        Self {
            todos: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl TodoRepository for InMemoryTodoRepository {
    async fn list(&self) -> Result<Vec<Todo>> {
        Ok(self.todos.lock().unwrap().clone())
    }

    async fn find(&self, id: u64) -> Result<Option<Todo>> {
        Ok(self
            .todos
            .lock()
            .unwrap()
            .iter()
            .find(|todo| todo.id == id)
            .cloned())
    }

    async fn insert(&self, title: String, owner: String) -> Result<Todo> {
        let mut todos = self.todos.lock().unwrap();
        let id = todos.last().map_or(1, |todo| todo.id + 1);
        let todo = Todo {
            id,
            title,
            done: false,
            owner,
        };
        todos.push(todo.clone());
        Ok(todo)
    }

    async fn remove(&self, id: u64) -> Result<bool> {
        let mut todos = self.todos.lock().unwrap();
        let before = todos.len();
        todos.retain(|todo| todo.id != id);
        Ok(todos.len() != before)
    }
}
