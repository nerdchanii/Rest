//! Lifecycle hooks and the full listen/shutdown path.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use rest_rs::prelude::*;

static EVENTS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

fn record(event: &'static str) {
    EVENTS.lock().unwrap().push(event);
}

#[injectable]
pub struct Database;

impl Lifecycle for Database {
    async fn on_start(&self) -> Result<()> {
        record("database:start");
        Ok(())
    }

    async fn on_shutdown(&self) {
        record("database:shutdown");
    }
}

#[module(providers(Database), exports(Database), lifecycle(Database))]
pub struct DatabaseModule;

#[injectable]
pub struct Worker {
    _database: Arc<Database>,
}

// Only `on_shutdown` is overridden; `on_start` keeps its default.
impl Lifecycle for Worker {
    async fn on_shutdown(&self) {
        record("worker:shutdown");
    }
}

#[injectable]
pub struct PingController;

#[controller("/ping")]
impl PingController {
    #[get]
    async fn ping(&self) -> &'static str {
        "pong"
    }
}

#[module(
    imports(DatabaseModule::{Database}),
    providers(Worker),
    controllers(PingController),
    lifecycle(Worker)
)]
pub struct AppModule;

/// Starts the real server on a free port, stops it with a real SIGTERM, and
/// checks the hooks ran in the right order around it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn hooks_run_around_a_real_listen_and_sigterm() {
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = probe.local_addr().unwrap();
    drop(probe);

    let app = Application::create::<AppModule>().await.unwrap();
    assert_eq!(
        *EVENTS.lock().unwrap(),
        ["database:start"],
        "on_start runs during create"
    );

    let listening = tokio::spawn(
        app.server(|server| server.shutdown_grace(Duration::from_secs(5)))
            .listen(addr),
    );
    wait_until_reachable(addr).await;
    let response = raw_get(addr, "/ping").await;
    assert!(response.ends_with("pong"), "{response}");

    // Deliver SIGTERM to this process; the server must shut down cleanly.
    let pid = std::process::id().to_string();
    assert!(std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .unwrap()
        .success());
    listening.await.unwrap().unwrap();

    assert_eq!(
        *EVENTS.lock().unwrap(),
        ["database:start", "worker:shutdown", "database:shutdown"],
        "shutdown hooks run last-registered first"
    );
}

async fn wait_until_reachable(addr: std::net::SocketAddr) {
    for _ in 0..100 {
        if tokio::net::TcpStream::connect(addr).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("server did not start");
}

async fn raw_get(addr: std::net::SocketAddr, path: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response).await;
    response
}

/// Tests that build an app without a server can still run the shutdown hooks.
#[tokio::test]
async fn an_app_built_for_tests_can_run_its_shutdown_hooks() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static STOPPED: AtomicBool = AtomicBool::new(false);

    #[injectable]
    pub struct Background;

    impl Lifecycle for Background {
        async fn on_shutdown(&self) {
            STOPPED.store(true, Ordering::SeqCst);
        }
    }

    #[module(providers(Background), lifecycle(Background))]
    pub struct TestModule;

    let (app, shutdown) = Application::create::<TestModule>()
        .await
        .unwrap()
        .build_with_shutdown()
        .unwrap();
    assert_eq!(
        app.handle(Request::get("/nothing")).await.status,
        StatusCode::NOT_FOUND
    );
    assert!(!STOPPED.load(Ordering::SeqCst));
    shutdown.run().await;
    assert!(STOPPED.load(Ordering::SeqCst));
}
