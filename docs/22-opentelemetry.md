# 분산 추적: `trace_context`와 `rest-rs-otel`

요청 하나가 여러 서비스를 거칠 때, 어디서 느려졌고 어디서 실패했는지 보는 방법입니다.

| 필요한 것 | 쓰는 것 |
|---|---|
| 로그를 요청 단위로 묶기 | `trace_context` 미들웨어 (본체에 포함) |
| Jaeger·Tempo·Datadog 화면에서 추적 보기 | `rest-rs-otel` |

둘 중 **하나만** 씁니다.

## 로그만: `trace_context`

```rust
use rest_rs::middleware::{logger, trace_context};

Application::create::<AppModule>()
    .await?
    .middleware(trace_context)     // logger보다 먼저
    .middleware(logger)
    .listen("0.0.0.0:3000")
    .await
```

- 들어온 `traceparent` 헤더(W3C 표준)를 이어받습니다. 없으면 새 추적을 시작합니다.
- 요청 처리 중 남기는 모든 로그에 `trace_id`가 붙습니다.
- 형식이 잘못된 헤더는 무시하고 새 추적을 시작합니다.

```rust
use rest_rs::trace;

if let Some(current) = trace::current() {
    current.trace_id();     // 32자리 16진수. 모든 서비스에서 같음
    current.span_id();      // 이 서비스의 구간
    current.header();       // 다음 서비스에 보낼 traceparent 값
}
```

- `rest-rs-client`로 호출하면 헤더가 자동으로 붙습니다([HTTP 클라이언트](21-http-client.md)).
- `tokio::spawn`으로 띄운 작업에는 이어지지 않습니다. 이어야 하면 감쌉니다.

```rust
let current = trace::current();
tokio::spawn(async move {
    match current {
        Some(context) => trace::scope(context, work()).await,
        None => work().await,
    }
});
```

## 추적 도구로 내보내기: `rest-rs-otel`

```toml
rest-rs-otel = { git = "https://github.com/nerdchanii/Rest" }
```

```rust
use rest_rs_otel::Telemetry;

#[tokio::main]
async fn main() -> Result<()> {
    let telemetry = Telemetry::builder("orders")           // 추적 도구에 보이는 서비스 이름
        .endpoint("http://collector:4318")
        .build()?;

    Application::create::<AppModule>()
        .await?
        .middleware(telemetry.middleware())                // 가장 먼저
        .middleware(logger)
        .listen("0.0.0.0:3000")
        .await?;

    telemetry.shutdown().await;                            // 남은 스팬 전송
    Ok(())
}
```

- 요청마다 스팬 하나를 만들어 OTLP/HTTP로 보냅니다.
- `shutdown()`을 빼먹으면 마지막 몇 초의 스팬이 사라집니다.

### 스팬에 담기는 것

| 항목 | 값 |
|---|---|
| 이름 | `GET /orders/{id}` (라우트 패턴. 매칭 실패 시 `GET`) |
| `http.request.method` | `GET` |
| `http.route` | `/orders/{id}` |
| `http.response.status_code` | `200` |
| 상태 | `5xx`만 에러. `4xx`는 클라이언트 잘못이라 에러로 치지 않음 |

- 실제 경로(`/orders/42`)와 쿼리 문자열은 기록하지 않습니다. 개인정보·토큰이 들어갈 수 있고, 이름 종류가 무한히 늘어납니다.

### 설정

```rust
Telemetry::builder("orders")
    .endpoint("https://api.honeycomb.io")
    .header("x-honeycomb-team", &api_key)       // 벤더 API 키
    .attribute("deployment.environment", "production")
    .attribute("service.version", env!("CARGO_PKG_VERSION"))
    .sample_ratio(0.1)                          // 새 추적의 10%만 기록
    .build()?
```

| 설정 | 기본값 |
|---|---|
| `endpoint` | `OTEL_EXPORTER_OTLP_ENDPOINT` 환경 변수, 없으면 `http://localhost:4318` |
| `sample_ratio` | `1.0` (전부) |
| `export_timeout` | 10초 |

- 샘플링은 호출한 쪽의 결정을 따릅니다. 추적 하나는 전부 기록되거나 전부 빠집니다.
- 수집기가 죽어 있어도 요청은 느려지거나 실패하지 않습니다. 스팬만 버려집니다.

### 요청 안의 작업을 스팬으로

```rust
let order = rest_rs_otel::span("load order", self.orders.find(id)).await?;
```

- 요청 스팬의 자식으로 기록됩니다.
- 주입받을 것이 없습니다. `Telemetry`를 만들지 않은 프로세스(테스트 등)에서는 작업만 실행합니다.
- 그 안에서 `rest-rs-client`로 호출하면 상대 서비스의 스팬이 이 스팬 아래에 붙습니다.

### 받는 쪽 예시

| 도구 | 주소 |
|---|---|
| Jaeger (`jaegertracing/jaeger`) | `http://localhost:4318` |
| Grafana Tempo, OpenTelemetry Collector | `http://<host>:4318` |
| Honeycomb, Datadog 등 | 벤더 문서의 OTLP/HTTP 주소 + API 키 헤더 |

## 아직 없는 것

- 메트릭·로그의 OTLP 전송. 메트릭은 `/metrics`(Prometheus 형식)로 나갑니다([운영](15-operations.md)).
- gRPC(포트 4317) 전송. HTTP(4318)만 지원합니다.
- `tracestate`, `baggage` 헤더 전달
- DB 쿼리 자동 스팬. `telemetry.span(..)`으로 직접 감쌉니다.
