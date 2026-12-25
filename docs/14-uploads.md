# 파일 업로드와 요청 본문 스트리밍

## 파일 업로드 (multipart)

브라우저의 `<form enctype="multipart/form-data">`나 `FormData`로 보낸 본문을 필드 단위로 읽습니다.

```rust
#[post("/photos")]
async fn upload(&self, mut req: Request) -> Result<Json<Photo>> {
    let mut form = req.multipart(10 * 1024 * 1024)?; // 전체 10 MiB까지
    let mut title = String::new();
    let mut saved = None;

    while let Some(mut field) = form.next_field().await? {
        match field.name() {
            "title" => title = field.text().await?,
            "photo" => {
                // 청크 단위로 저장한다: 파일 전체를 메모리에 올리지 않는다.
                let mut file = self.storage.create().await?;
                while let Some(chunk) = field.chunk().await? {
                    file.write(&chunk).await?;
                }
                saved = Some(file.finish().await?);
            }
            other => return Err(Error::bad_request(format!("unexpected field `{other}`"))),
        }
    }
    let saved = saved.ok_or_else(|| Error::bad_request("missing field `photo`"))?;
    Ok(Json(self.photos.create(title, saved).await?))
}
```

| `Field` 메서드 | 내용 |
|---|---|
| `name()` | 폼 필드 이름 |
| `file_name()` | 클라이언트가 보낸 파일 이름 (파일 필드만) |
| `content_type()` | 클라이언트가 보낸 타입 |
| `chunk().await?` | 다음 청크. 끝나면 `None` |
| `bytes().await?` | 필드 전체 (작은 값·작은 파일용) |
| `text().await?` | 필드 전체를 문자열로. UTF-8이 아니면 `400` |

| 상황 | 응답 |
|---|---|
| `content-type`이 multipart가 아님 | `415` |
| 전체 크기가 한도 초과 | `413` |
| 형식이 깨짐 | `400` |

### 주의할 점

- **한도는 `multipart(max_bytes)`의 인자입니다.** 라우터의 `body_limit`(기본 2 MiB)은 여기에 적용되지 않습니다.
- **`file_name()`을 경로로 쓰지 않습니다.** 클라이언트가 `../../etc/passwd`를 보낼 수 있습니다. 저장 이름은 서버가 만듭니다.
- **`content_type()`도 믿지 않습니다.** 형식이 중요하면 내용을 직접 검사합니다.
- 필드는 보낸 순서대로만 읽을 수 있습니다. 다음 필드로 넘어가면 이전 필드의 남은 부분은 버려집니다.
- 파일 쓰기에는 `tokio::fs`를 씁니다. `std::fs`는 워커를 막습니다([동시성 모델](12-concurrency.md)).

## 요청 본문 스트리밍

multipart가 아닌 큰 본문(예: `PUT /files/{id}`로 보내는 원본 파일)은 스트림으로 읽습니다.

```rust
use futures_util::StreamExt;

#[put("/files/{id}")]
async fn put(&self, #[param] id: u64, mut req: Request) -> Result<StatusCode> {
    let mut body = std::pin::pin!(req.body_stream(1024 * 1024 * 1024)); // 1 GiB까지
    let mut file = self.storage.create(id).await?;
    while let Some(chunk) = body.next().await {
        file.write(&chunk?).await?;
    }
    file.finish().await?;
    Ok(StatusCode::NO_CONTENT)
}
```

- 한도를 넘으면 스트림이 `413` 에러를 냅니다.
- 본문은 한 번만 읽을 수 있습니다. `body_stream` 뒤의 `req.json()`은 빈 본문을 봅니다.
- 중간에 실패하면 이미 저장한 부분은 직접 정리해야 합니다.
- 업로드가 오래 걸리는 라우트에는 `middleware::timeout`을 길게 잡거나 따로 둡니다.
