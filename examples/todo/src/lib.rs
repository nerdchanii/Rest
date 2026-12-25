//! A small todo API showing the usual layout: one folder per feature module.

pub mod auth;
pub mod todos;

use rest_rs::prelude::*;

use crate::todos::TodoModule;

#[module(imports(TodoModule))]
pub struct AppModule;
