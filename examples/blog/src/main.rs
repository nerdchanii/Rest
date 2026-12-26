use std::time::Duration;

use blog::AppModule;
use rest_rs::metrics::Metrics;
use rest_rs::middleware::{
    compression, logger, rate_limit, request_id, security_headers, timeout, RateLimit,
};
use rest_rs::openapi::Info;
use rest_rs::{env, Application, Result};

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();

    let port: u16 = env::or("PORT", 3000)?;
    let metrics = Metrics::new();
    Application::create::<AppModule>()
        .await?
        .middleware(request_id)
        .middleware(logger)
        .middleware(metrics.middleware())
        .middleware(security_headers)
        .middleware(rate_limit(RateLimit::new(300, Duration::from_secs(60))))
        .middleware(timeout(Duration::from_secs(30)))
        .middleware(compression)
        // Keep /metrics on an internal network in production.
        .configure(|router| router.get("/metrics", metrics.handler()))
        .openapi(
            "/openapi.json",
            Info::new("Blog API", "0.1.0").bearer_auth(),
        )
        .swagger_ui("/docs", "/openapi.json")
        .listen(("127.0.0.1", port))
        .await
}
