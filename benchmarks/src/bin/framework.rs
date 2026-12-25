//! rest-rs: module + injected service + controller.

use std::sync::Arc;

use benchmarks::{Echo, User, ADDR};
use rest_rs::prelude::*;

#[injectable]
pub struct UserService;

impl UserService {
    fn find(&self, id: u64) -> User {
        User::with_id(id)
    }
}

#[injectable]
pub struct BenchController {
    users: Arc<UserService>,
}

#[controller("/")]
impl BenchController {
    #[get("/plaintext")]
    async fn plaintext(&self) -> &'static str {
        "Hello, World!"
    }

    #[get("/users/{id}")]
    async fn user(&self, #[param] id: u64) -> Json<User> {
        Json(self.users.find(id))
    }

    #[post("/echo")]
    async fn echo(&self, #[body] input: Echo) -> Json<Echo> {
        Json(input)
    }
}

#[module(providers(UserService), controllers(BenchController))]
pub struct AppModule;

#[tokio::main]
async fn main() -> Result<()> {
    Application::create::<AppModule>().await?.listen(ADDR).await
}
