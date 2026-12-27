# rest-rs-otel

OpenTelemetry tracing for [Rest.rs](https://github.com/nerdchanii/rest): one span per request, exported over OTLP/HTTP to Jaeger, Grafana Tempo, Datadog, Honeycomb or an OpenTelemetry Collector.

```rust
let telemetry = Telemetry::builder("orders").build()?;

Application::create::<AppModule>()
    .await?
    .middleware(telemetry.middleware())
    .listen("0.0.0.0:3000")
    .await?;

telemetry.shutdown().await;
```

See [docs/22-opentelemetry.md](https://github.com/nerdchanii/rest/blob/main/docs/22-opentelemetry.md).
