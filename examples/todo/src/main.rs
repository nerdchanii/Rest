use std::time::Duration;

use rest_rs::middleware::{compression, concurrency_limit, logger, request_id, timeout};
use rest_rs::openapi::Info;
use rest_rs::{env, Application, Result};
use todo::AppModule;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();

    let port: u16 = env::or("PORT", 3000)?;
    Application::create::<AppModule>()
        .await?
        .middleware(request_id)
        .middleware(logger)
        .middleware(concurrency_limit(512))
        .middleware(timeout(Duration::from_secs(30)))
        .middleware(compression)
        .openapi(
            "/openapi.json",
            Info::new("Todo API", "0.1.0").bearer_auth(),
        )
        .server(|server| server.max_connections(10_000))
        .listen(("127.0.0.1", port))
        .await
}
