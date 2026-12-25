use rest_rs::{middleware, Application, Result};
use todo::AppModule;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();

    Application::create::<AppModule>()
        .await?
        .middleware(middleware::logger)
        .listen("127.0.0.1:3000")
        .await
}
