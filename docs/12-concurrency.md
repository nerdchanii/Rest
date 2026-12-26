# 동시성 모델

## 한 줄 요약

Rest.rs는 스레드를 직접 관리하지 않습니다. Tokio 런타임 위에서 **연결마다 가벼운 태스크 하나**를 만들어 처리합니다.

## 다른 프레임워크와 비교

| | Spring MVC | Node.js | Rest.rs (Tokio) |
|---|---|---|---|
| 실행 단위 | 요청당 스레드 | 이벤트 루프 1개 | 연결당 태스크 |
| 스레드 수 | 풀 크기 (보통 200) | 1 | CPU 코어 수 |
| I/O 대기 중 | 스레드가 멈춰서 대기 | 다른 요청 처리 | 다른 요청 처리 |
| 멀티코어 | 사용 | 프로세스를 여러 개 띄움 | 사용 |
| 블로킹 코드 | 괜찮음 | 전체가 멈춤 | 워커 하나가 멈춤 |
| 동시 요청 상한 | 풀 크기 | 없음 | 없음 (직접 설정) |

- Node.js의 이벤트 루프가 코어 수만큼 있고, 한가한 스레드가 바쁜 스레드의 일을 가져가는 구조입니다.
- Spring WebFlux나 Java 21 가상 스레드와 같은 계열입니다.

## 동작 방식

- **런타임**: `#[tokio::main]`이 워커 스레드를 CPU 코어 수만큼 만듭니다. 이 설정은 앱의 `main`에 있습니다.
- **연결**: 연결 하나를 받을 때마다 태스크 하나를 만듭니다. 태스크는 수 KB라 수만 개도 가능합니다.
- **요청**
  - HTTP/1.1: 한 연결의 요청은 순서대로 처리됩니다.
  - HTTP/2: 한 연결의 요청들이 동시에 처리됩니다.
- **핸들러**: `.await`에서 멈춘 동안 워커는 다른 요청을 처리합니다.
- **provider**: 여러 스레드가 동시에 씁니다. 그래서 `Send + Sync`여야 하고, 컴파일러가 검사합니다.

워커 수를 바꾸려면:

```rust
#[tokio::main(flavor = "multi_thread", worker_threads = 8)]
async fn main() -> Result<()> { /* ... */ }
```

- 보통은 기본값(코어 수)이 가장 좋습니다.

## 규칙 1: 워커를 막지 않는다

워커는 코어 수만큼뿐입니다. `.await` 없이 오래 걸리는 코드는 워커 하나를 통째로 잡습니다. 4코어 서버에서 이런 요청 4개가 겹치면 서버 전체가 멈춥니다.

| 막는 코드 | 대신 쓸 것 |
|---|---|
| 동기 DB 드라이버, 동기 HTTP 클라이언트 | 비동기 드라이버, 또는 `blocking` |
| `std::fs`, `std::thread::sleep` | `tokio::fs`, `tokio::time::sleep` |
| 비밀번호 해시, 이미지 처리, 큰 JSON 변환 | `blocking` |

```rust
use rest_rs::blocking;

#[post("/login")]
async fn login(&self, #[body] dto: LoginDto) -> Result<Json<Token>> {
    let hash = self.users.password_hash(&dto.email).await?;
    // 해시 검증은 수십 ms가 걸린다: 블로킹 풀로 보낸다.
    let valid = blocking(move || verify_password(&dto.password, &hash)).await?;
    if !valid {
        return Err(Error::unauthorized("wrong email or password"));
    }
    Ok(Json(self.tokens.issue(&dto.email)))
}
```

- `blocking`은 Tokio의 블로킹 전용 스레드풀(기본 최대 512개)에서 실행합니다. Spring의 스레드풀과 같은 역할입니다.
- 클로저가 panic하면 `500` 에러가 됩니다.
- 기준: `.await` 없이 약 1ms 넘게 걸리면 `blocking`으로 보냅니다.
- 한 번 시작한 `blocking` 작업은 취소되지 않습니다. 요청이 타임아웃돼도 끝까지 실행됩니다.
- 작업이 `Result`를 반환하면 `try_blocking`을 씁니다. `?` 한 번으로 끝납니다.

## 규칙 2: 락을 잡은 채 `.await`하지 않는다

```rust
// 나쁨: 락을 잡은 채 다른 요청으로 넘어간다
let mut cache = self.cache.lock().unwrap();
let value = self.db.load(id).await?;
cache.insert(id, value);

// 좋음: 락은 짧게, await 밖에서
let value = self.db.load(id).await?;
self.cache.lock().unwrap().insert(id, value);
```

- 짧게 잡는 락은 `std::sync::Mutex`가 가장 빠릅니다.
- `.await`를 사이에 두고 잡아야 하면 `tokio::sync::Mutex`를 씁니다.

## 규칙 3: 상한을 정한다

스레드풀이 없으므로 자연스러운 상한도 없습니다. 과부하 때 요청이 끝없이 쌓이지 않도록 직접 정합니다.

```rust
Application::create::<AppModule>()
    .await?
    .middleware(concurrency_limit(512))                // 동시 요청 수
    .middleware(timeout(Duration::from_secs(30)))      // 요청 시간
    .server(|server| server.max_connections(10_000))   // 연결 수
    .listen("0.0.0.0:3000")
    .await
```

| 설정 | 초과하면 | 기본값 |
|---|---|---|
| `middleware::concurrency_limit(n)` | 즉시 `503` + `retry-after: 1` | 제한 없음 |
| `Server::max_connections(n)` | 새 연결이 OS 대기열에서 기다림 | 제한 없음 |
| `middleware::timeout(d)` | 응답을 만들 때까지의 시간. 넘으면 `503`. 스트리밍 본문은 포함하지 않음 | 제한 없음 |
| `Server::write_timeout(d)` | 클라이언트가 응답을 받지 않으면 연결 종료. HTTP/2는 응답 하나만 멈춰도 그 연결을 종료 | 60초 |
| `Server::idle_timeout(d)` | 진행 중인 요청이 없는 HTTP/2 연결 종료. 열린 스트림·WebSocket은 해당 없음 | 60초 |
| `middleware::rate_limit(..)` | 클라이언트별 `429` | 제한 없음 |
| `Router::body_limit(bytes)` | `413` | 2 MiB |
| `Server::body_read_timeout(d)` | 본문 전송이 멈추면 `408` | 30초 |
| `Server::header_read_timeout(d)` | 헤더를 못 보내면 연결 종료 | 10초 |
| `Server::shutdown_grace(d)` | 종료 때 남은 요청을 중단 | 30초 |

- `concurrency_limit`은 가장 느린 공유 자원에 맞춥니다. 예: DB 커넥션 풀 크기의 몇 배.
- 초과 요청을 빨리 거절해야 받아들인 요청이 빠르게 유지됩니다.
- `concurrency_limit`은 스트리밍 응답을 헤더가 나갈 때까지만 셉니다. 열려 있는 SSE 연결 수는 `max_connections`로 제한합니다.
- `max_connections`는 파일 디스크립터 한도(`ulimit -n`)보다 작게 잡습니다. 열려 있는 WebSocket도 연결 수에 포함됩니다.
- **운영에서는 `max_connections`를 설정합니다.** 기본값은 제한 없음이라, 연결이 한도까지 차면 타임아웃으로 정리될 때까지 새 연결과 파일 열기가 실패합니다(정적 파일은 그동안 `503`).
- HTTP/2 연결 하나는 동시에 요청 200개까지 처리합니다.
- 핸들러의 패닉은 그 자리에서 `500` 응답이 됩니다. 로그·메트릭·헤더 미들웨어는 평소처럼 그 응답을 봅니다.
- 종료할 때 열려 있는 SSE·스트림이 있으면 유예 시간(`shutdown_grace`, 30초)을 다 씁니다. 배포를 빨리 끝내려면 유예 시간을 줄입니다.
- 응답 없는 HTTP/2 연결은 ping에 20초 안에 답하지 않으면 닫힙니다.
- `rate_limit`은 IPv6 클라이언트를 `/64` 단위로 묶어 셉니다. 추적하는 클라이언트 수에는 상한(20만)이 있습니다.

## 프레임워크가 알아서 하는 것

- 큰 응답(64 KiB 이상)의 gzip 압축은 블로킹 풀에서 실행됩니다.
- DI 컨테이너는 부팅 때만 쓰입니다. 요청 처리 중에는 락 경합이 없습니다.
- 핸들러가 panic해도 그 요청만 `500`이 되고 서버는 계속 동작합니다.
