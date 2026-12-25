//! rest-rs-http only.

use benchmarks::{Echo, User, ADDR};
use rest_rs_http::{serve, Json, Request, Result, Router};

async fn plaintext(_req: Request) -> &'static str {
    "Hello, World!"
}

async fn user(req: Request) -> Result<Json<User>> {
    Ok(Json(User::with_id(req.param("id")?)))
}

async fn echo(mut req: Request) -> Result<Json<Echo>> {
    Ok(Json(req.json().await?))
}

#[tokio::main]
async fn main() -> Result<()> {
    let app = Router::new().get("/plaintext", plaintext).get("/users/{id}", user).post("/echo", echo).build()?;
    serve(ADDR, app).await
}
