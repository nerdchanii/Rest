//! End-to-end tests against the wired application, without opening a socket.

use rest_rs::{App, Application, Request, StatusCode};
use serde_json::json;
use todo::todos::Todo;
use todo::AppModule;

async fn app() -> App {
    Application::create::<AppModule>()
        .await
        .unwrap()
        .build()
        .unwrap()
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

    let res = app
        .handle(
            Request::post("/todos")
                .with_header("authorization", "Bearer ada")
                .with_json(&json!({ "title": "write docs" })),
        )
        .await;
    assert_eq!(res.status, StatusCode::CREATED);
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
async fn bad_input_is_a_4xx_not_a_crash() {
    let app = app().await;
    let auth = ("authorization", "Bearer ada");

    let res = app.handle(Request::get("/todos/abc")).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);

    let res = app.handle(Request::get("/todos?done=maybe")).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);

    let res = app
        .handle(
            Request::post("/todos")
                .with_header(auth.0, auth.1)
                .with_body("{not json"),
        )
        .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);

    let res = app
        .handle(
            Request::post("/todos")
                .with_header(auth.0, auth.1)
                .with_json(&json!({ "title": " " })),
        )
        .await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);

    let res = app.handle(Request::put("/todos/1")).await;
    assert_eq!(res.status, StatusCode::METHOD_NOT_ALLOWED);

    let res = app.handle(Request::get("/nope")).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
}
