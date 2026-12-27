# WebSocket과 HTTPS

둘 다 선택 기능(feature)입니다. 쓰지 않으면 의존성이 추가되지 않습니다.

```toml
rest-rs = { git = "https://github.com/nerdchanii/Rest", features = ["ws", "tls"] }
```

## WebSocket (`ws`)

```rust
use rest_rs::ws::{self, Message};

#[get("/chat")]
#[guard(AuthGuard)]
async fn chat(&self, #[ext] user: CurrentUser, mut req: Request) -> Result<Response> {
    let room = self.room.clone();
    ws::upgrade(&mut req, move |mut socket| async move {
        let mut inbox = room.join(&user.name);
        loop {
            tokio::select! {
                // 클라이언트가 보낸 메시지
                received = socket.recv() => match received {
                    Some(Ok(Message::Text(text))) => room.say(&user.name, text),
                    Some(Ok(Message::Binary(_))) => {}
                    Some(Err(_)) | None => break, // 끊김 또는 닫힘
                },
                // 다른 사람이 보낸 메시지
                Some(line) = inbox.recv() => {
                    if socket.send(Message::text(line)).await.is_err() {
                        break;
                    }
                }
            }
        }
    })
}
```

| 동작 | 내용 |
|---|---|
| `ws::upgrade(&mut req, handler)` | 핸드셰이크를 검사하고 `101` 응답을 돌려줌. `handler`는 별도 태스크에서 실행 |
| `socket.recv().await` | 다음 메시지. 닫히면 `None`, 연결이 깨지면 `Some(Err(..))` |
| `socket.send(message).await` | 전송. 상대가 없으면 `Err` |
| `socket.close().await` | 정상 종료 |
| `Message::text(..)`, `Message::json(&value)?`, `Message::Binary(..)` | 메시지 만들기 |

- 가드와 인터셉터는 핸드셰이크 요청에 그대로 적용됩니다. 인증은 가드에서 끝냅니다.
- ping에는 자동으로 pong을 보냅니다. 핸들러에는 전달되지 않습니다.
- WebSocket 핸드셰이크가 아닌 요청은 `400`입니다.

### 설정

```rust
use rest_rs::ws::Options;

let options = Options::new()
    .allow_origins(["https://app.example.com"])
    .max_message_bytes(64 * 1024);
ws::upgrade_with(&mut req, options, handler)
```

| 옵션 | 기본값 | 의미 |
|---|---|---|
| `max_message_bytes` | 1 MiB | 더 큰 메시지를 받으면 연결을 끊음 |
| `max_send_bytes` | 4 MiB | 읽지 않는 클라이언트 앞으로 쌓아 둘 수 있는 양. 보낼 수 있는 가장 큰 메시지이기도 함 |
| `keep_alive(d)` / `no_keep_alive()` | 30초 | `recv`로 기다리는 동안 이 간격으로 핑을 보내고, 두 간격 동안 아무것도 오지 않으면 닫음 |
| `allow_origins` | 같은 사이트만 | 목록에 있는 출처만 허용. 나머지는 `403` |
| `allow_any_origin` | 꺼짐 | 모든 사이트의 페이지에서 연결 허용 |

- 핑은 핸들러가 `recv()`에서 기다리는 동안에만 나갑니다. 보내기만 하는 핸들러는 `send`가 실패할 때 끊긴 것을 압니다.
- 클라이언트가 닫으면 닫기 응답을 보낸 뒤 연결을 끊습니다(브라우저에서 `1006`이 아닌 정상 종료).
- 서버가 종료될 때 열린 소켓의 `recv()`는 `None`을 돌려주지만, 서버는 소켓 핸들러가 끝나기를 기다리지 않습니다.

### 주의할 점

- **브라우저는 WebSocket에 CORS를 적용하지 않습니다.** 다른 사이트의 페이지도 연결을 시도할 수 있고 쿠키도 함께 전송됩니다. 그래서 기본값이 "같은 사이트만"입니다.
  - 기본: `origin` 헤더가 요청의 `host`와 같아야 합니다. 다르면 `403`.
  - 브라우저가 아닌 클라이언트(`origin` 없음)는 허용합니다.
  - 프런트엔드가 다른 도메인이면 `allow_origins`에 적습니다.
  - 프록시가 `host`를 바꾼다면 `allow_origins`에 실제 주소를 적습니다.
  - `allow_any_origin`은 쿠키로 인증하지 않는 소켓에만 씁니다.
- 연결이 열려 있는 동안 태스크 하나가 유지됩니다. 연결 수는 `Server::max_connections`로 제한합니다.
- `middleware::timeout`과 `concurrency_limit`은 핸드셰이크까지만 적용됩니다.
- 종료(`SIGTERM`) 시 열린 WebSocket은 기다리지 않습니다. 프로세스가 끝나면 끊깁니다.
- 연결 상태(누가 접속해 있는지)는 프로세스 안에만 있습니다. 인스턴스가 여러 개면 Redis pub/sub 같은 중계가 필요합니다.
- `app.handle(..)`로 하는 테스트에서는 실제 연결이 없어 업그레이드할 수 없습니다. 실제 포트를 열어 테스트합니다.

## HTTPS (`tls`)

```rust
use rest_rs::tls::TlsConfig;

Application::create::<AppModule>()
    .await?
    .server(|server| {
        server.tls(TlsConfig::from_pem_files("cert.pem", "key.pem").expect("valid certificate"))
    })
    .listen("0.0.0.0:443")
    .await
```

- TLS 1.2와 1.3을 지원합니다(rustls 기본 설정).
- HTTP/2는 ALPN으로 자동 협상됩니다.
- 인증서 파일은 체인 전체(서버 인증서가 먼저)를 담은 PEM, 키는 PEM 개인 키입니다.
- 인증서나 키가 잘못되면 시작할 때 에러가 납니다.
- 핸드셰이크를 끝내지 않는 클라이언트는 `header_read_timeout`(기본 10초) 뒤에 끊깁니다.

### 양자내성 키 교환

별도 설정 없이 켜져 있습니다.

- 클라이언트가 지원하면 **X25519MLKEM768**(X25519 + ML-KEM-768 하이브리드)로 키를 교환합니다. 최신 Chrome·Firefox·Edge·Safari가 지원합니다.
- 지원하지 않는 클라이언트는 이전처럼 X25519나 NIST 곡선으로 연결됩니다. 왕복이 늘지 않습니다.
- 막는 위협: 지금 트래픽을 저장해 두었다가 나중에 양자 컴퓨터로 푸는 공격.
- 두 알고리즘을 모두 깨야 세션 키가 나옵니다. ML-KEM 쪽에 결함이 있어도 X25519만 쓸 때보다 약해지지 않습니다.
- TLS 1.3에서만 쓰입니다. TLS 1.2 연결은 기존 방식입니다.

| 항목 | 내용 |
|---|---|
| 구현 | 내부 크레이트 `rest-rs-crypto` (rustls provider). C 컴파일러 없이 빌드됩니다 |
| X25519 | `ring` |
| ML-KEM-768 | RustCrypto `ml-kem`. **외부 보안 감사를 받지 않은 구현입니다** |
| 검증 | AWS-LC 구현과 양방향 핸드셰이크 테스트 |
| 핸드셰이크 크기 | 클라이언트 쪽 약 1.2KB, 서버 쪽 약 1.1KB 증가 |

- 인증서 서명은 여전히 RSA·ECDSA입니다. 양자내성 인증서는 공인 인증 기관이 아직 발급하지 않습니다.
- FIPS 인증 모듈이 아닙니다. FIPS가 필요하면 프록시에서 TLS를 처리합니다.
- `rest-rs-client`와 `rest-rs-otel`의 나가는 연결도 같은 provider를 씁니다.
- 다른 rustls 기반 라이브러리에도 쓸 수 있습니다: `rest_rs_crypto::provider()`.

### 언제 쓰는가

| 구성 | 권장 |
|---|---|
| 로드 밸런서·리버스 프록시(nginx, ALB, Cloudflare) 뒤 | TLS는 프록시에 맡기고 이 기능은 끔 |
| 프록시 없이 직접 노출 | 이 기능을 켬 |
| 프록시와 앱 사이도 암호화해야 함 | 이 기능을 켬 |

### 아직 없는 것

- 인증서 자동 갱신. 인증서를 바꾸려면 재시작해야 합니다.
- 클라이언트 인증서(mTLS)
- HTTP에서 HTTPS로의 자동 리다이렉트. 필요하면 80번 포트에 `Response::redirect_permanent`를 반환하는 작은 앱을 따로 띄웁니다.
- 암호화 구현은 `ring`입니다. 양자 내성 키 교환은 지원하지 않습니다.
