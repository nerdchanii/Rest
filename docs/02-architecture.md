# 아키텍처

## 두 크레이트

| 크레이트 | 역할 | 비유 |
|---|---|---|
| `rest-rs-http` | 라우터, 요청/응답, 미들웨어, 서버 | express / fastify |
| `rest-rs` | 모듈, DI, 컨트롤러, 가드, 인터셉터, 애스펙트, 검증 | NestJS / Spring |

- `rest-rs`는 `rest-rs-http` 위에서 동작합니다.
- `rest-rs-http`만 단독으로 쓸 수 있습니다. ([코어 라이브러리](10-http-core.md))

## 계층

요청은 위에서 아래로만 흐릅니다.

```text
HTTP 요청
   │
   ▼
┌──────────────────────────────────────────┐
│ 미들웨어        전역. 로깅, CORS, 타임아웃   │
├──────────────────────────────────────────┤
│ 가드           이 요청을 통과시킬지 결정     │
│ 인터셉터        핸들러 전후 처리            │
│ 컨트롤러        HTTP ↔ 타입 변환, 검증      │  presentation
├──────────────────────────────────────────┤
│ 서비스          비즈니스 규칙               │  application
│  └ 애스펙트     메서드 단위 횡단 관심사       │
├──────────────────────────────────────────┤
│ 리포지토리       저장소 접근 (트레이트 뒤)    │  infrastructure
└──────────────────────────────────────────┘
```

| 계층 | 하는 일 | 하지 않는 일 |
|---|---|---|
| 컨트롤러 | 입력을 타입으로 받고, 서비스 호출, 응답 반환 | 비즈니스 규칙, 저장소 접근 |
| 서비스 | 규칙 검사, 여러 리포지토리 조합 | `Request`/`Response` 다루기 |
| 리포지토리 | 데이터 읽기/쓰기 | 규칙 판단 |

## 의존 방향

- 컨트롤러 → 서비스 → 리포지토리 **트레이트**
- 서비스는 구체 저장소 타입을 모릅니다. `Arc<dyn TodoRepository>`만 압니다.
- 어떤 구현을 쓸지는 모듈이 `binds(dyn TodoRepository => InMemoryTodoRepository)`로 정합니다.
- 이 덕분에 저장소를 바꾸거나 테스트에서 가짜로 교체해도 서비스 코드는 그대로입니다.

## 폴더 구조

기능 하나가 폴더 하나, 모듈 하나입니다.

```text
src/
  main.rs               앱 시작, 전역 미들웨어
  lib.rs                AppModule (루트 모듈)
  config.rs             설정 provider + ConfigModule
  common/               여러 기능이 공유하는 것
    mod.rs                CommonModule
    auth.rs               AuthGuard, CurrentUser
    timing.rs             ResponseTime 인터셉터
  todos/                기능 모듈
    mod.rs                TodoModule
    controller.rs         presentation
    service.rs            application
    repository.rs         트레이트 + 구현
    dto.rs                요청/응답 타입, 검증 규칙
```

## 모듈 경계

- 모듈 밖에서 쓸 수 있는 것은 `exports(...)`에 적은 것뿐입니다.
- 다른 모듈의 것을 쓰려면 `imports(Module::{Type})`에 적어야 합니다.
- 둘 중 하나라도 빠지면 컴파일 에러가 납니다.

```rust
#[module(
    imports(CommonModule::{AuthGuard, ResponseTime}, ConfigModule::{AppConfig}),
    providers(TodoService),
    binds(dyn TodoRepository => InMemoryTodoRepository),
    controllers(TodoController),
    exports(TodoService),
)]
pub struct TodoModule;
```

## 문제가 잡히는 시점

| 문제 | 시점 |
|---|---|
| 모듈에 없는 provider 주입 | 컴파일 |
| export 안 된 것을 import | 컴파일 |
| 경로 파라미터와 `#[param]` 불일치 | 컴파일 |
| 인자 출처 누락 | 컴파일 |
| 모듈에 없는 가드/인터셉터 사용 | 컴파일 |
| 의존성 순환, 생성자 실패, 라우트 충돌, 환경 변수 누락 | 부팅 (요청을 받기 전) |
| 잘못된 입력 | 요청 시 `400` / `422` |
| 핸들러 panic | 요청 시 `500` (서버는 계속 동작) |
