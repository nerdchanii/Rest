# 스트리밍과 SSE

## 언제 쓰는가

- 응답이 커서 한 번에 메모리에 올리기 싫을 때: **스트리밍 응답**
- 서버가 클라이언트로 이벤트를 계속 밀어줄 때: **SSE** (Server-Sent Events)

둘 다 핸들러가 `Response`를 반환하는 방식이라, 코어와 프레임워크에서 똑같이 씁니다.

## 스트리밍 응답

채널을 만들고, 보내는 쪽은 별도 태스크에서 실행합니다.

```rust
use rest_rs::prelude::*;
use rest_rs::stream;

#[get("/export")]
async fn export(&self) -> Response {
    let (sender, body) = stream::channel(16);
    let rows = self.rows.clone();
    tokio::spawn(async move {
        for row in rows.iter() {
            // 클라이언트가 끊으면 send가 실패한다: 작업을 멈춘다.
            if sender.send(format!("{row}\n")).await.is_err() {
                break;
            }
        }
    });
    Response::stream(body).with_header(
        rest_rs::http::header::CONTENT_TYPE,
        "text/csv".parse().unwrap(),
    )
}
```

| 동작 | 의미 |
|---|---|
| `sender.send(chunk).await` | 청크 하나 전송. 클라이언트가 느리면 기다림 |
| `send`가 `Err(Disconnected)` | 클라이언트가 끊김. 생산을 멈춰야 함 |
| `sender`를 drop | 응답 본문이 정상 종료 |
| `sender.fail(error).await` | 연결을 끊어 본문이 불완전함을 알림. 에러는 로그에만 남음 |
| `sender.closed().await` | 클라이언트가 끊길 때까지 대기 |

- 채널 용량(`channel(16)`)만큼만 버퍼에 쌓입니다. 응답이 아무리 커도 메모리 사용량은 일정합니다.
- 헤더는 이미 전송된 뒤이므로, 스트리밍 도중의 실패는 상태 코드로 알릴 수 없습니다. 그래서 `fail`은 연결을 끊습니다.
- 직접 만든 `Stream<Item = Result<Bytes>>`도 `Response::stream`에 넘길 수 있습니다.

## SSE

```rust
use std::time::Duration;
use rest_rs::prelude::*;
use rest_rs::sse::{self, Event};

#[get("/notifications")]
#[guard(AuthGuard)]
async fn notifications(&self, #[ext] user: CurrentUser) -> Response {
    let (events, response) = sse::channel(16);
    let mut inbox = self.notifications.subscribe(&user.name);
    tokio::spawn(async move {
        while let Some(notification) = inbox.recv().await {
            let Ok(event) = Event::json(&notification) else { continue };
            if events.send(event.event("notification")).await.is_err() {
                break; // 클라이언트가 끊김
            }
        }
    });
    response
}
```

| `Event` 메서드 | 의미 |
|---|---|
| `Event::new(data)` | 데이터가 있는 이벤트. 줄바꿈은 유지됨 |
| `Event::json(&value)` | 데이터를 JSON으로 직렬화 |
| `.event(name)` | 이벤트 종류. 브라우저의 `addEventListener(name, ..)`에 대응 |
| `.id(id)` | 재연결 시 클라이언트가 `last-event-id` 헤더로 돌려보내는 값 |
| `.retry(duration)` | 클라이언트의 재연결 대기 시간 |

- 응답에는 `content-type: text/event-stream`과 `cache-control: no-cache`가 자동으로 붙습니다.
- 이벤트가 없는 동안 15초마다 주석 줄(`: keep-alive`)을 보냅니다. 프록시가 유휴 연결을 끊지 않게 하기 위해서입니다.
- `event`, `id` 값의 줄바꿈은 공백으로 바뀝니다. 값으로 다른 필드를 끼워 넣을 수 없습니다.

## 다른 기능과의 관계

| 기능 | 스트리밍 응답에서의 동작 |
|---|---|
| `middleware::timeout` | 응답 헤더가 나갈 때까지만 적용. 스트림 자체는 끊지 않음 |
| `middleware::compression` | 스트리밍 응답은 압축하지 않음 |
| `middleware::logger` | 헤더가 나간 시점의 상태와 시간을 기록 |
| 종료(`SIGTERM`) | `shutdown_grace`가 지나면 열린 스트림을 끊음 |
| `HEAD` 요청 | 헤더만 보내고 스트림은 버림 |

## 테스트

`into_bytes()`가 스트림이 끝날 때까지 모아서 돌려줍니다.

```rust
let res = app.handle(Request::get("/feed")).await;
assert!(res.is_streaming());
assert_eq!(res.headers["content-type"], "text/event-stream");
assert_eq!(res.into_bytes().await.unwrap(), "data: 1\n\ndata: 2\n\n");
```

- 스트리밍 응답의 `res.body`와 `body_text()`는 비어 있습니다. `into_bytes()`를 씁니다.
- 끝나지 않는 스트림을 테스트할 때는 보내는 쪽을 유한하게 만들거나 `tokio::time::timeout`으로 감쌉니다.

## 관련 문서

- WebSocket: [WebSocket과 TLS](16-websocket-tls.md)
- 요청 본문 스트리밍(`req.body_stream()`)과 파일 업로드: [업로드](14-uploads.md)
