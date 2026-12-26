//! What must change together does: tested on the service, below HTTP.

use std::sync::Arc;

use blog::auth::{AccountService, AuthModule, CurrentUser, Registration};
use blog::config::AppConfig;
use blog::database::{Database, DatabaseModule};
use blog::posts::{PostInput, PostModule, PostRepository, PostService};
use blog::AppModule;
use rest_rs::prelude::*;

fn post(title: &str) -> PostInput {
    PostInput {
        title: title.into(),
        body: "...".into(),
    }
}

#[tokio::test]
async fn a_refused_post_leaves_nothing_behind() {
    let path = std::env::temp_dir().join(format!("blog-test-tx-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let config = AppConfig {
        database_url: format!("sqlite://{}?mode=rwc", path.display()),
        jwt_secret: "a test secret that is long enough to be accepted".to_owned(),
        max_posts_per_author: 2,
    };
    let mut app = Application::builder::<AppModule>()
        .override_with(Arc::new(config))
        .create()
        .await
        .unwrap();
    // Providers exactly as the application wired them.
    let accounts = app.provider::<AuthModule, AccountService>().await.unwrap();
    let posts = app.provider::<PostModule, PostService>().await.unwrap();
    let repository = app.provider::<PostModule, PostRepository>().await.unwrap();
    let db = app.provider::<DatabaseModule, Database>().await.unwrap();

    let session = accounts
        .register(Registration {
            email: "ada@example.com".into(),
            name: "ada".into(),
            password: "correct horse battery".into(),
        })
        .await
        .unwrap();
    let ada = CurrentUser {
        id: session.user.id,
        name: session.user.name,
    };

    posts.create(&ada, post("one")).await.unwrap();
    posts.create(&ada, post("two")).await.unwrap();

    // The third is inserted and counted, then the limit check fails:
    // both writes must be undone.
    let error = posts.create(&ada, post("three")).await.unwrap_err();
    assert_eq!(error.status(), StatusCode::CONFLICT);
    assert_eq!(repository.list(10, 0).await.unwrap().len(), 2);
    assert_eq!(repository.post_count(ada.id).await.unwrap(), 2);

    // A token can outlive its account: nothing is written for it either.
    let ghost = CurrentUser {
        id: 404,
        name: "ghost".into(),
    };
    let error = posts.create(&ghost, post("boo")).await.unwrap_err();
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(repository.list(10, 0).await.unwrap().len(), 2);

    db.close().await;
    let _ = std::fs::remove_file(&path);
}
