//! axum baseline doing the same work.

use axum::extract::Path;
use axum::routing::{get, post};
use axum::{Json, Router};
use benchmarks::{Echo, User, ADDR};

async fn plaintext() -> &'static str {
    "Hello, World!"
}

async fn user(Path(id): Path<u64>) -> Json<User> {
    Json(User::with_id(id))
}

async fn echo(Json(input): Json<Echo>) -> Json<Echo> {
    Json(input)
}

#[tokio::main]
async fn main() {
    let app = Router::new().route("/plaintext", get(plaintext)).route("/users/{id}", get(user)).route("/echo", post(echo));
    let listener = tokio::net::TcpListener::bind(ADDR).await.unwrap();
    axum::serve(listener, app).await.unwrap();
}
