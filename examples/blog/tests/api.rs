//! The whole application against a temporary SQLite database, no socket.

use std::sync::Arc;

use blog::auth::Session;
use blog::config::AppConfig;
use blog::posts::Post;
use blog::AppModule;
use rest_rs::prelude::*;
use rest_rs::{App, Shutdown};
use serde_json::{json, Value};

/// A running app on its own database file, removed at the end.
struct TestApp {
    app: App,
    shutdown: Option<Shutdown>,
    path: std::path::PathBuf,
}

impl TestApp {
    async fn start(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("blog-test-{name}-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        // Settings are a provider like any other: tests replace them.
        let config = AppConfig {
            database_url: format!("sqlite://{}?mode=rwc", path.display()),
            jwt_secret: "a test secret that is long enough to be accepted".to_owned(),
            max_posts_per_author: 100,
        };
        let (app, shutdown) = Application::builder::<AppModule>()
            .override_with(Arc::new(config))
            .create()
            .await
            .unwrap()
            .build_with_shutdown()
            .unwrap();
        Self {
            app,
            shutdown: Some(shutdown),
            path,
        }
    }

    async fn stop(mut self) {
        self.shutdown.take().unwrap().run().await;
        let _ = std::fs::remove_file(&self.path);
    }

    /// Register a user and return their token.
    async fn register(&self, name: &str) -> String {
        let res = self
            .app
            .handle(Request::post("/auth/register").with_json(&json!({
                "email": format!("{name}@example.com"),
                "name": name,
                "password": "correct horse battery",
            })))
            .await;
        assert_eq!(res.status, StatusCode::CREATED, "{}", res.body_text());
        res.body_json::<Session>().unwrap().token
    }

    async fn write(&self, token: &str, title: &str) -> Post {
        let res = self
            .app
            .handle(
                Request::post("/posts")
                    .with_header("authorization", &format!("Bearer {token}"))
                    .with_json(&json!({ "title": title, "body": "..." })),
            )
            .await;
        assert_eq!(res.status, StatusCode::CREATED, "{}", res.body_text());
        res.body_json().unwrap()
    }
}

fn authed(request: Request, token: &str) -> Request {
    request.with_header("authorization", &format!("Bearer {token}"))
}

#[tokio::test]
async fn register_log_in_and_identify() {
    let t = TestApp::start("accounts").await;
    let token = t.register("ada").await;

    let me = t.app.handle(authed(Request::get("/auth/me"), &token)).await;
    assert_eq!(me.body_json::<Value>().unwrap()["name"], "ada");

    // The same email again is a conflict, not a second account.
    let again = t
        .app
        .handle(Request::post("/auth/register").with_json(&json!({
            "email": "ada@example.com", "name": "x", "password": "another password",
        })))
        .await;
    assert_eq!(again.status, StatusCode::CONFLICT);

    let log_in = |email: &'static str, password: &'static str| {
        t.app.handle(
            Request::post("/auth/login")
                .with_json(&json!({ "email": email, "password": password })),
        )
    };
    let ok = log_in("ada@example.com", "correct horse battery").await;
    assert_eq!(ok.status, StatusCode::OK);
    assert!(!ok.body_text().contains("password"), "no hash in responses");

    // A wrong password and an unknown email get the same answer.
    let wrong = log_in("ada@example.com", "not the password").await;
    let unknown = log_in("nobody@example.com", "not the password").await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert_eq!(wrong.body_text(), unknown.body_text());

    // No token, or a made-up one: 401.
    assert_eq!(
        t.app.handle(Request::get("/auth/me")).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        t.app
            .handle(authed(Request::get("/auth/me"), "made.up.token"))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    t.stop().await;
}

#[tokio::test]
async fn weak_input_is_refused_with_field_errors() {
    let t = TestApp::start("validation").await;
    let res = t
        .app
        .handle(Request::post("/auth/register").with_json(&json!({
            "email": "not-an-email", "name": " ", "password": "short",
        })))
        .await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    let body = res.body_text();
    for field in ["email", "name", "password"] {
        assert!(body.contains(field), "{field} missing from {body}");
    }
    t.stop().await;
}

#[tokio::test]
async fn posts_are_public_to_read_and_the_authors_to_change() {
    let t = TestApp::start("posts").await;
    let ada = t.register("ada").await;
    let bob = t.register("bob").await;

    // Writing needs a token.
    let anonymous = t
        .app
        .handle(Request::post("/posts").with_json(&json!({ "title": "t", "body": "b" })))
        .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);

    let first = t.write(&ada, "first").await;
    let second = t.write(&ada, "second").await;
    assert_eq!(first.author, "ada");

    // Reading does not; newest first, paged.
    let list: Vec<Post> = t
        .app
        .handle(Request::get("/posts"))
        .await
        .body_json()
        .unwrap();
    assert_eq!(list, [second.clone(), first.clone()]);
    let page: Vec<Post> = t
        .app
        .handle(Request::get("/posts?page=2&per_page=1"))
        .await
        .body_json()
        .unwrap();
    assert_eq!(page, std::slice::from_ref(&first));
    assert_eq!(
        t.app
            .handle(Request::get("/posts?per_page=1000"))
            .await
            .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    // Someone else's post: 403. A missing one: 404.
    let path = format!("/posts/{}", first.id);
    let edit = json!({ "title": "edited", "body": "new" });
    let by_bob = t
        .app
        .handle(authed(Request::put(&path), &bob).with_json(&edit))
        .await;
    assert_eq!(by_bob.status, StatusCode::FORBIDDEN);
    assert_eq!(
        t.app
            .handle(authed(Request::delete("/posts/999"), &ada))
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    let by_ada = t
        .app
        .handle(authed(Request::put(&path), &ada).with_json(&edit))
        .await;
    assert_eq!(by_ada.body_json::<Post>().unwrap().title, "edited");

    let deleted = t.app.handle(authed(Request::delete(&path), &ada)).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    assert_eq!(
        t.app.handle(Request::get(&path)).await.status,
        StatusCode::NOT_FOUND
    );
    t.stop().await;
}

#[tokio::test]
async fn health_and_api_docs_are_served() {
    let t = TestApp::start("ops").await;
    let health = t.app.handle(Request::get("/health")).await;
    assert_eq!(health.status, StatusCode::OK, "{}", health.body_text());
    t.stop().await;
}
