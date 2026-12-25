use std::time::Duration;

use rest_rs::middleware::{logger, request_id, timeout};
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
        .middleware(timeout(Duration::from_secs(30)))
        .listen(("127.0.0.1", port))
        .await
}
