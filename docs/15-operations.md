# 운영: 헬스 체크, 메트릭, 예약 작업

## 헬스 체크

로드 밸런서나 Kubernetes가 인스턴스 상태를 확인하는 엔드포인트입니다. 의존성을 주입받아야 하므로 컨트롤러로 만듭니다.

```rust
use rest_rs::health::Report;

#[injectable]
pub struct HealthController {
    db: Arc<Database>,
    cache: Arc<Cache>,
}

#[controller("/health")]
impl HealthController {
    /// 살아 있는가: 프로세스가 응답하면 충분하다.
    #[get("/live")]
    async fn live(&self) -> Report {
        Report::new()
    }

    /// 트래픽을 받을 수 있는가: 의존하는 것들을 확인한다.
    #[get("/ready")]
    async fn ready(&self) -> Report {
        Report::new()
            .check("database", self.db.ping().await)
            .check("cache", self.cache.ping().await)
    }
}
```

| 결과 | 상태 | 본문 |
|---|---|---|
| 모든 검사 통과 | `200` | `{"status":"up","checks":{"database":"up","cache":"up"}}` |
| 하나라도 실패 | `503` | `{"status":"down","checks":{"database":"down","cache":"up"}}` |

- 실패 이유는 로그에만 남습니다. 헬스 엔드포인트는 보통 인증 없이 열려 있기 때문입니다.
- **liveness에는 의존성 검사를 넣지 않습니다.** DB가 잠깐 죽었다고 모든 인스턴스가 재시작되면 장애가 커집니다.
- 헬스 라우트는 `rate_limit`이나 인증 가드 밖에 둡니다.
- 종료 중에는 서버가 새 연결을 받지 않으므로 검사가 실패하고, 로드 밸런서가 인스턴스를 뺍니다.

## 메트릭

Prometheus 형식으로 요청 수와 처리 시간을 내보냅니다.

```rust
use rest_rs::metrics::Metrics;

let metrics = Metrics::new();
Application::create::<AppModule>()
    .await?
    .middleware(metrics.middleware())           // 가장 먼저 추가
    .configure(|router| router.get("/metrics", metrics.handler()))
    .listen("0.0.0.0:3000")
    .await
```

| 메트릭 | 종류 | 레이블 |
|---|---|---|
| `http_requests_total` | counter | `method`, `route`, `status` |
| `http_request_duration_seconds` | histogram | `method`, `route` |
| `http_requests_in_flight` | gauge | 없음 |

- `route`는 패턴(`/todos/{id}`)입니다. 실제 경로(`/todos/123`)가 아니므로 시계열 수가 늘지 않습니다.
- 맞는 라우트가 없는 요청은 `route="unmatched"`로 모입니다.
- 표준이 아닌 메서드는 `method="OTHER"`로 모입니다.
- 처리 시간은 응답 헤더가 나갈 때까지입니다. 스트리밍 본문 전송 시간은 포함되지 않습니다.
- **`/metrics`는 내부망에서만 열거나 인증을 겁니다.** 라우트 목록과 트래픽 양이 드러납니다.
- 다른 미들웨어보다 먼저 추가해야 `rate_limit` 등이 거절한 요청도 집계됩니다.
- 핸들러에서 매칭된 패턴이 필요하면 `req.route()`를 씁니다.

### 아직 없는 것

- 직접 정의하는 메트릭(카운터, 게이지). 지금은 HTTP 요청 메트릭만 있습니다.
- 분산 추적(OpenTelemetry). 로그는 `tracing`으로 나가므로 `tracing-opentelemetry`를 직접 붙일 수 있습니다.

## 예약 작업

일정 간격으로 실행되는 백그라운드 작업입니다. `Scheduler`를 provider로 등록하고, 수명 주기 훅에서 시작하고 멈춥니다.

```rust
use rest_rs::schedule::Scheduler;

#[injectable]
pub struct Jobs {
    scheduler: Arc<Scheduler>,
    sessions: Arc<SessionService>,
}

impl Lifecycle for Jobs {
    async fn on_start(&self) -> Result<()> {
        let sessions = self.sessions.clone();
        self.scheduler.every("delete expired sessions", Duration::from_secs(600), move || {
            let sessions = sessions.clone();
            async move { sessions.delete_expired().await }
        });
        Ok(())
    }

    async fn on_shutdown(&self) {
        self.scheduler.shutdown().await;
    }
}

#[module(providers(Scheduler, SessionService, Jobs), lifecycle(Jobs))]
pub struct JobsModule;
```

| 동작 | 내용 |
|---|---|
| 첫 실행 | 등록하고 한 간격이 지난 뒤 |
| 간격 | 한 실행이 끝난 시점부터 다음 실행까지 |
| 겹침 | 없음. 느린 실행은 다음 실행을 늦춤 |
| 실패(`Err`)·panic | 로그를 남기고 일정은 유지 |
| `shutdown()` | 새 실행을 멈추고, 진행 중인 실행이 끝나길 기다림 |

- **인스턴스마다 따로 실행됩니다.** 인스턴스가 3개면 작업도 3번 실행됩니다. 한 번만 실행돼야 하면 DB 락 등으로 직접 조정해야 합니다.
- cron 표현식("매일 03:00")은 지원하지 않습니다. 간격만 지원합니다.
- 작업 안에서 블로킹 코드는 `blocking`으로 감쌉니다.
