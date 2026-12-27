# Rest.rs 가이드

| 문서 | 내용 |
|---|---|
| [시작하기](01-getting-started.md) | 설치, 첫 앱, 실행 |
| [아키텍처](02-architecture.md) | 계층, 폴더 구조, 의존 방향 |
| [의존성 주입과 모듈](03-dependency-injection.md) | provider, 모듈, import/export, 트레이트 바인딩 |
| [컨트롤러](04-controllers.md) | 라우트, 인자 출처, 응답 |
| [AOP](05-aop.md) | 미들웨어, 가드, 인터셉터, 애스펙트 |
| [검증](06-validation.md) | `#[derive(Validate)]`, 규칙 목록 |
| [에러 처리](07-errors.md) | `Error`, 도메인 에러 변환 |
| [설정](08-configuration.md) | 환경 변수, 설정 provider |
| [테스트](09-testing.md) | 소켓 없는 테스트, provider 교체 |
| [코어 라이브러리](10-http-core.md) | `rest-rs-http`만 쓰기 |
| [스트리밍과 SSE](11-streaming.md) | 큰 응답 스트리밍, 서버에서 이벤트 보내기 |
| [동시성 모델](12-concurrency.md) | 스레드와 태스크, 블로킹 코드, 과부하 상한 |
| [쿠키, 인증 토큰, 파일, 보안](13-web-essentials.md) | 쿠키, Bearer 토큰, 정적 파일, 보안 헤더, 요청 수 제한 |
| [파일 업로드](14-uploads.md) | multipart 업로드, 요청 본문 스트리밍 |
| [운영](15-operations.md) | 헬스 체크, 메트릭, 예약 작업 |
| [WebSocket과 HTTPS](16-websocket-tls.md) | 양방향 통신, TLS 직접 처리 |
| [인증](17-auth.md) | JWT, 세션, 요청별 값(`#[from]`, `#[extract]`) |
| [데이터베이스](18-database.md) | sqlx·SeaORM·Diesel 연결 풀 주입, `#[transactional]` |
| [OpenAPI와 tower](19-openapi-tower.md) | API 문서 자동 생성, Swagger UI, tower 레이어 사용 |
| [생태계](20-ecosystem.md) | 같이 쓰는 크레이트 목록, `rest` CLI, Redis 연동(세션·요청 수 제한·락·캐시) |
| [HTTP 클라이언트](21-http-client.md) | 다른 서비스 호출, 인증 서버 키 자동 갱신 |
| [분산 추적](22-opentelemetry.md) | `traceparent`, OpenTelemetry(OTLP) 내보내기 |
| [캐시](23-caching.md) | `Cache`, 메모리·Redis 저장소 |

에이전트가 코드를 작성할 때 지킬 규칙은 저장소 루트의 [`AGENTS.md`](../AGENTS.md)에 있습니다.
