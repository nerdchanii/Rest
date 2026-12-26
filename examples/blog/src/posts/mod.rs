mod controller;
mod dto;
mod repository;
mod service;

use rest_rs::prelude::*;

pub use controller::PostController;
pub use dto::{Page, Post, PostInput};
pub use repository::PostRepository;
pub use service::PostService;

use crate::auth::{AuthModule, Tokens};
use crate::config::{AppConfig, ConfigModule};
use crate::database::{Database, DatabaseModule};

#[module(
    imports(DatabaseModule::{Database}, AuthModule::{Tokens}, ConfigModule::{AppConfig}),
    providers(PostRepository, PostService),
    controllers(PostController),
)]
pub struct PostModule;
