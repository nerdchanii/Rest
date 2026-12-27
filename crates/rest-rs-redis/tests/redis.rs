//! These tests need a Redis server: `REDIS_URL`, or a `redis-server`
//! binary to start one. Without either they are skipped with a notice.

use std::sync::Arc;
use std::time::Duration;

use rest_rs::auth::{SessionStore, Sessions};
use rest_rs::middleware::RateLimit;
use rest_rs::{Request, Router, StatusCode};
use rest_rs_redis::{Redis, RedisLock, RedisSessionStore};
use serde::{Deserialize, Serialize};

/// A server for one test, stopped when dropped.
struct Server {
    url: String,
    _process: Option<tokio::process::Child>,
}

async fn server() -> Option<Server> {
    if let Ok(url) = std::env::var("REDIS_URL") {
        return Some(Server {
            url,
            _process: None,
        });
    }
    // Ask the OS for a free port, then hand it to redis-server.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .ok()?
        .local_addr()
        .ok()?
        .port();
    let process = tokio::process::Command::new("redis-server")
        .args([
            "--port",
            &port.to_string(),
            "--save",
            "",
            "--appendonly",
            "no",
            "--bind",
            "127.0.0.1",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn();
    let Ok(process) = process else {
        eprintln!("SKIPPED: set REDIS_URL or install redis-server to run this test");
        return None;
    };
    let url = format!("redis://127.0.0.1:{port}");
    for _ in 0..100 {
        if Redis::connect(&url).await.is_ok() {
            return Some(Server {
                url,
                _process: Some(process),
            });
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("redis-server did not start");
}

/// Keys of one test never collide with another's.
fn unique(name: &str) -> String {
    format!(
        "test-{name}-{}-{:?}:",
        std::process::id(),
        std::time::SystemTime::now()
    )
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct Login {
    user: String,
}

#[tokio::test]
async fn sessions_are_shared_and_expire() {
    let Some(server) = server().await else { return };
    let redis = Redis::connect(&server.url).await.unwrap();
    redis.ping().await.unwrap();

    // Two instances of the application, each with its own connection.
    let prefix = unique("session");
    let first = RedisSessionStore::new(redis.clone()).prefix(prefix.clone());
    let second =
        RedisSessionStore::new(Redis::connect(&server.url).await.unwrap()).prefix(prefix.clone());

    first
        .save("abc", "data".into(), Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(second.load("abc").await.unwrap().as_deref(), Some("data"));
    second.delete("abc").await.unwrap();
    assert_eq!(first.load("abc").await.unwrap(), None);

    first
        .save("short", "data".into(), Duration::from_millis(100))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        first.load("short").await.unwrap(),
        None,
        "Redis expires sessions itself"
    );

    // Through the framework's `Sessions`, as an application uses it.
    let sessions = Sessions::new(Arc::new(first)).secure(false);
    let cookie = sessions.start(&Login { user: "ada".into() }).await.unwrap();
    let request =
        Request::get("/").with_header("cookie", &format!("{}={}", cookie.name(), cookie.value()));
    assert_eq!(
        sessions.load::<Login>(&request).await.unwrap(),
        Some(Login { user: "ada".into() })
    );
    // Updating keeps the session; after it has ended, updating must not
    // bring it back (a logout racing with another request).
    assert!(sessions
        .update(
            &request,
            &Login {
                user: "ada2".into()
            }
        )
        .await
        .unwrap());
    assert_eq!(
        sessions.load::<Login>(&request).await.unwrap(),
        Some(Login {
            user: "ada2".into()
        })
    );
    let _ = sessions.end(&request).await.unwrap();
    assert_eq!(sessions.load::<Login>(&request).await.unwrap(), None);
    assert!(!sessions
        .update(
            &request,
            &Login {
                user: "ghost".into()
            }
        )
        .await
        .unwrap());
    assert_eq!(sessions.load::<Login>(&request).await.unwrap(), None);

    // The store's own "only if it exists" step.
    let store = RedisSessionStore::new(redis.clone()).prefix(prefix);
    assert!(!store
        .replace("never", "x".into(), Duration::from_secs(60))
        .await
        .unwrap());
    assert_eq!(store.load("never").await.unwrap(), None);
    // Durations beyond what Redis accepts are clamped, not refused.
    store
        .save("forever", "x".into(), Duration::MAX)
        .await
        .unwrap();
    assert_eq!(store.load("forever").await.unwrap().as_deref(), Some("x"));
    store.delete("forever").await.unwrap();
}

#[tokio::test]
async fn the_rate_limit_is_one_budget_across_instances() {
    let Some(server) = server().await else { return };
    let name = unique("limit");
    let instance = |redis: Redis| {
        let limit = RateLimit::new(3, Duration::from_millis(400))
            .by(|req| req.header("x-client").map(str::to_owned));
        Router::new()
            .middleware(rest_rs_redis::rate_limit(redis, &name, limit))
            .get("/", |_req: Request| async { "ok" })
            .build()
            .unwrap()
    };
    let first = instance(Redis::connect(&server.url).await.unwrap());
    let second = instance(Redis::connect(&server.url).await.unwrap());
    let from = |client: &str| Request::get("/").with_header("x-client", client);

    let mut statuses = Vec::new();
    let mut remaining = Vec::new();
    for app in [&first, &second, &first, &second] {
        let res = app.handle(from("ada")).await;
        statuses.push(res.status.as_u16());
        remaining.push(
            res.headers["x-ratelimit-remaining"]
                .to_str()
                .unwrap()
                .to_owned(),
        );
        if res.status == StatusCode::TOO_MANY_REQUESTS {
            assert_eq!(res.headers["retry-after"], "1");
            assert_eq!(res.headers["x-ratelimit-limit"], "3");
        }
    }
    assert_eq!(statuses, [200, 200, 200, 429]);
    assert_eq!(remaining, ["2", "1", "0", "0"]);
    // Another client has its own budget.
    assert_eq!(second.handle(from("bob")).await.status, StatusCode::OK);
    // The window ends by itself.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(first.handle(from("ada")).await.status, StatusCode::OK);
}

#[tokio::test]
async fn requests_pass_when_redis_is_down() {
    let Some(server) = server().await else { return };
    if server._process.is_none() {
        eprintln!("SKIPPED: cannot stop a Redis given by REDIS_URL");
        return;
    }
    let redis = Redis::connect(&server.url).await.unwrap();
    let limit = RateLimit::new(1, Duration::from_secs(60));
    let app = Router::new()
        .middleware(rest_rs_redis::rate_limit(redis.clone(), "down", limit))
        .get("/", |_req: Request| async { "ok" })
        .build()
        .unwrap();
    assert_eq!(app.handle(Request::get("/")).await.status, StatusCode::OK);
    drop(server);
    tokio::time::sleep(Duration::from_millis(300)).await;
    // Over the limit, but the limiter cannot know: the request is served.
    let res = tokio::time::timeout(Duration::from_secs(10), app.handle(Request::get("/")))
        .await
        .unwrap();
    assert_eq!(res.status, StatusCode::OK);
    assert!(redis.ping().await.is_err());
}

#[tokio::test]
async fn a_lock_is_held_by_one_holder_at_a_time() {
    let Some(server) = server().await else { return };
    let prefix = unique("lock");
    let first = RedisLock::new(Redis::connect(&server.url).await.unwrap()).prefix(prefix.clone());
    let second = RedisLock::new(Redis::connect(&server.url).await.unwrap()).prefix(prefix.clone());

    let held = first
        .try_acquire("report", Duration::from_secs(30))
        .await
        .unwrap()
        .expect("free");
    assert!(second
        .try_acquire("report", Duration::from_secs(30))
        .await
        .unwrap()
        .is_none());
    assert!(second
        .try_acquire("other", Duration::from_secs(30))
        .await
        .unwrap()
        .is_some());
    held.release().await;
    assert!(second
        .try_acquire("report", Duration::from_millis(100))
        .await
        .unwrap()
        .is_some());

    // A holder that never releases loses the lock when it expires ...
    let stale = first
        .try_acquire("crashy", Duration::from_millis(100))
        .await
        .unwrap()
        .expect("free");
    tokio::time::sleep(Duration::from_millis(250)).await;
    let current = second
        .try_acquire("crashy", Duration::from_secs(30))
        .await
        .unwrap()
        .expect("expired");
    // ... and its late release must not free the new holder's lock.
    stale.release().await;
    assert!(first
        .try_acquire("crashy", Duration::from_secs(30))
        .await
        .unwrap()
        .is_none());
    current.release().await;
}

#[tokio::test]
async fn cached_values_are_shared_between_instances_and_expire() {
    use rest_rs::cache::Cache;
    use rest_rs_redis::RedisCache;

    let Some(server) = server().await else { return };
    let prefix = unique("cache");
    let instance = |redis: Redis| Cache::new(Arc::new(RedisCache::new(redis).prefix(&prefix)));
    let one = instance(Redis::connect(&server.url).await.unwrap());
    let two = instance(Redis::connect(&server.url).await.unwrap());

    let login = Login { user: "ada".into() };
    one.set("who", &login, Duration::from_secs(30))
        .await
        .unwrap();
    assert_eq!(two.get::<Login>("who").await.unwrap(), Some(login));

    // Loaded on one instance, found by the other.
    let loaded = one
        .get_or_load("n", Duration::from_secs(30), || async {
            Ok::<_, rest_rs::Error>(7u32)
        })
        .await
        .unwrap();
    let found = two
        .get_or_load("n", Duration::from_secs(30), || async {
            Err::<u32, _>(rest_rs::Error::internal("must not load again"))
        })
        .await
        .unwrap();
    assert_eq!((loaded, found), (7, 7));

    // Deleted on one, gone for both.
    two.delete("who").await.unwrap();
    assert_eq!(one.get::<Login>("who").await.unwrap(), None);

    one.set("brief", &1u8, Duration::from_millis(80))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(two.get::<u8>("brief").await.unwrap(), None);
    // The longest time there is does not overflow.
    one.set("forever", &1u8, Duration::MAX).await.unwrap();
    assert_eq!(two.get::<u8>("forever").await.unwrap(), Some(1));
}
