//! End-to-end tests against the wired application, without opening a socket.

use std::sync::Arc;

use rest_rs::prelude::*;
use rest_rs::App;
use serde_json::{json, Value};
use todo::todos::{Todo, TodoRepository};
use todo::AppModule;

async fn app() -> App {
    Application::create::<AppModule>()
        .await
        .unwrap()
        .build()
        .unwrap()
}

fn create(title: &str) -> Request {
    Request::post("/todos")
        .with_header("authorization", "Bearer ada")
        .with_json(&json!({ "title": title }))
}

#[tokio::test]
async fn create_requires_auth() {
    let app = app().await;
    let res = app
        .handle(Request::post("/todos").with_json(&json!({ "title": "write docs" })))
        .await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn create_find_list_delete() {
    let app = app().await;

    let res = app.handle(create("write docs")).await;
    assert_eq!(res.status, StatusCode::CREATED);
    assert!(
        res.headers.contains_key("x-response-time"),
        "the controller's interceptor ran"
    );
    let created: Todo = res.body_json().unwrap();
    assert_eq!(
        created,
        Todo {
            id: 1,
            title: "write docs".into(),
            done: false,
            owner: "ada".into()
        }
    );

    let res = app.handle(Request::get("/todos/1")).await;
    assert_eq!(res.body_json::<Todo>().unwrap(), created);

    let res = app.handle(Request::get("/todos?done=true")).await;
    assert_eq!(res.body_json::<Vec<Todo>>().unwrap(), vec![]);

    let res = app
        .handle(Request::delete("/todos/1").with_header("authorization", "Bearer ada"))
        .await;
    assert_eq!(res.status, StatusCode::NO_CONTENT);

    let res = app.handle(Request::get("/todos/1")).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn invalid_input_is_rejected_with_field_errors() {
    let app = app().await;

    let res = app.handle(create("   ")).await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value = res.body_json().unwrap();
    assert_eq!(
        body["details"],
        json!([{ "field": "title", "message": "must not be blank" }])
    );

    let res = app.handle(create(&"x".repeat(101))).await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn bad_input_is_a_4xx_not_a_crash() {
    let app = app().await;

    let res = app.handle(Request::get("/todos/abc")).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);

    let res = app.handle(Request::get("/todos?done=maybe")).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);

    let res = app
        .handle(
            Request::post("/todos")
                .with_header("authorization", "Bearer ada")
                .with_header("content-type", "application/json")
                .with_body("{not json"),
        )
        .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);

    let res = app.handle(Request::put("/todos/1")).await;
    assert_eq!(res.status, StatusCode::METHOD_NOT_ALLOWED);

    let res = app.handle(Request::get("/nope")).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
}

/// A repository that always fails, to test how the app reports a broken store.
struct BrokenRepository;

#[async_trait]
impl TodoRepository for BrokenRepository {
    async fn list(&self) -> Result<Vec<Todo>> {
        Err(Error::internal("connection refused: db-1.internal:5432"))
    }
    async fn find(&self, _id: u64) -> Result<Option<Todo>> {
        Err(Error::internal("connection refused: db-1.internal:5432"))
    }
    async fn insert(&self, _title: String, _owner: String) -> Result<Todo> {
        Err(Error::internal("connection refused: db-1.internal:5432"))
    }
    async fn remove(&self, _id: u64) -> Result<bool> {
        Err(Error::internal("connection refused: db-1.internal:5432"))
    }
}

#[tokio::test]
async fn a_provider_can_be_replaced_in_tests() {
    let app = Application::builder::<AppModule>()
        .override_with::<dyn TodoRepository>(Arc::new(BrokenRepository))
        .create()
        .await
        .unwrap()
        .build()
        .unwrap();

    let res = app.handle(Request::get("/todos")).await;
    assert_eq!(res.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        !res.body_text().contains("db-1.internal"),
        "internal details must not reach the client"
    );
}
