mod controller;
mod dto;
mod repository;
mod service;

use rest_rs::prelude::*;

pub use controller::TodoController;
pub use dto::{CreateTodo, ListQuery, Todo};
pub use repository::{InMemoryTodoRepository, TodoRepository};
pub use service::TodoService;

use crate::common::{AuthGuard, CommonModule, ResponseTime};
use crate::config::{AppConfig, ConfigModule};

#[module(
    imports(CommonModule::{AuthGuard, ResponseTime}, ConfigModule::{AppConfig}),
    providers(TodoService),
    binds(dyn TodoRepository => InMemoryTodoRepository),
    controllers(TodoController),
    exports(TodoService),
)]
pub struct TodoModule;
