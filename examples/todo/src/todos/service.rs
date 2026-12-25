use std::sync::Mutex;

use rest_rs::prelude::*;

use super::dto::{CreateTodo, Todo};

/// In-memory storage. A real app would inject a database provider here.
pub struct TodoService {
    todos: Mutex<Vec<Todo>>,
}

#[injectable]
impl TodoService {
    fn new() -> Self {
        Self {
            todos: Mutex::new(Vec::new()),
        }
    }

    pub fn list(&self, done: Option<bool>) -> Vec<Todo> {
        let todos = self.todos.lock().unwrap();
        todos
            .iter()
            .filter(|todo| done.is_none_or(|done| todo.done == done))
            .cloned()
            .collect()
    }

    pub fn find(&self, id: u64) -> Result<Todo> {
        let todos = self.todos.lock().unwrap();
        todos
            .iter()
            .find(|todo| todo.id == id)
            .cloned()
            .ok_or_else(|| Error::not_found(format!("todo {id} not found")))
    }

    pub fn create(&self, input: CreateTodo, owner: String) -> Result<Todo> {
        if input.title.trim().is_empty() {
            return Err(Error::unprocessable("title must not be empty"));
        }
        let mut todos = self.todos.lock().unwrap();
        let id = todos.last().map_or(1, |todo| todo.id + 1);
        let todo = Todo {
            id,
            title: input.title,
            done: false,
            owner,
        };
        todos.push(todo.clone());
        Ok(todo)
    }

    pub fn remove(&self, id: u64) -> Result<()> {
        let mut todos = self.todos.lock().unwrap();
        let index = todos
            .iter()
            .position(|todo| todo.id == id)
            .ok_or_else(|| Error::not_found(format!("todo {id} not found")))?;
        todos.remove(index);
        Ok(())
    }
}
