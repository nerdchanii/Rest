//! The core library on its own, without the framework.

use rest_rs_http::{middleware, serve, Json, Request, Result, Router};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
struct Greeting {
    name: String,
}

#[derive(Serialize)]
struct Message {
    message: String,
}

async fn hello(req: Request) -> Result<Json<Message>> {
    let name: String = req.param("name")?;
    Ok(Json(Message {
        message: format!("hello, {name}"),
    }))
}

async fn greet(mut req: Request) -> Result<Json<Message>> {
    let greeting: Greeting = req.json().await?;
    Ok(Json(Message {
        message: format!("hello, {}", greeting.name),
    }))
}

#[tokio::main]
async fn main() -> Result<()> {
    let app = Router::new()
        .middleware(middleware::logger)
        .get("/hello/{name}", hello)
        .post("/hello", greet)
        .build()?;
    serve("127.0.0.1:3000", app).await
}
