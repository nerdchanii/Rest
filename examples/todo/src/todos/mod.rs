mod controller;
mod dto;
mod service;

use keel::prelude::*;

pub use controller::TodoController;
pub use dto::{CreateTodo, ListQuery, Todo};
pub use service::TodoService;

use crate::auth::{AuthGuard, AuthModule};

#[module(
    imports(AuthModule::{AuthGuard}),
    providers(TodoService),
    controllers(TodoController),
    exports(TodoService),
)]
pub struct TodoModule;
