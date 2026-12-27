# 캐시

만드는 데 오래 걸리는 값을 잠시 보관합니다. DB 조회 결과, 다른 서비스 응답 등.

## 설정

```rust
use rest_rs::cache::{Cache, CacheStore, MemoryCache};

#[module(
    providers(Cache),
    binds(dyn CacheStore => MemoryCache),
    exports(Cache),
)]
pub struct CacheModule;
```

| 저장소 | 특징 |
|---|---|
| `MemoryCache` | 이 프로세스의 메모리. 재시작하면 사라짐. 인스턴스마다 따로 |
| `RedisCache` (`rest-rs-redis`) | 모든 인스턴스가 공유. 한 곳에서 지우면 전부에서 사라짐 |

```rust
// Redis로 바꾸기: 바인딩 한 줄만 다릅니다.
#[module(
    imports(RedisModule::{Redis}),
    providers(Cache),
    binds(dyn CacheStore => RedisCache),
    exports(Cache),
)]
pub struct CacheModule;
```

## 사용

```rust
#[injectable]
pub struct ProductService {
    cache: Arc<Cache>,
    products: Arc<dyn ProductRepository>,
}

impl ProductService {
    pub async fn find(&self, id: u64) -> Result<Product> {
        self.cache
            .get_or_load(&format!("product:{id}"), Duration::from_secs(60), || {
                self.products.find(id)
            })
            .await
    }

    pub async fn rename(&self, id: u64, name: String) -> Result<()> {
        self.products.rename(id, name).await?;
        self.cache.delete(&format!("product:{id}")).await     // 바뀌면 지우기
    }
}
```

| 메서드 | 의미 |
|---|---|
| `get_or_load(key, ttl, load)` | 있으면 반환, 없으면 `load` 실행 후 저장 |
| `get::<T>(key)` | 없으면 `None` |
| `set(key, &value, ttl)` | 저장 |
| `delete(key)` | 삭제 |

- 값은 `Serialize + DeserializeOwned`이면 됩니다(JSON으로 저장).

## 동작 방식

- **동시 요청은 한 번만 로드합니다.** 인기 있는 키가 만료되는 순간 요청 100개가 들어와도 `load`는 한 번 실행되고 나머지는 기다립니다. (프로세스 단위. Redis를 써도 인스턴스마다 한 번씩은 실행될 수 있습니다.)
- **에러는 캐시하지 않습니다.** `load`가 `Err`를 돌려주면 그대로 반환하고, 다음 요청이 다시 시도합니다.
- **저장소가 죽어도 요청은 성공합니다.** Redis에 연결할 수 없으면 캐시가 없는 것처럼 `load`를 실행하고 경고 로그를 남깁니다.
- **타입이 바뀌면 없는 것으로 칩니다.** 배포로 구조체 모양이 바뀌어 옛 값을 읽을 수 없으면 `None`입니다.

## `MemoryCache` 크기

- 기본 10,000개까지 담습니다.
- 가득 차면 만료된 값을 먼저 지우고, 그래도 가득이면 곧 만료될 값부터 지웁니다.
- 크기를 바꾸거나 용도별로 캐시를 나누려면 `Cache`를 감싼 provider를 둡니다.

```rust
pub struct ProductCache(pub Cache);

#[injectable]
impl ProductCache {
    fn new() -> Self {
        Self(Cache::new(Arc::new(MemoryCache::with_max_entries(50_000))))
    }
}
```

## 주의할 점

- **키에 사용자를 넣습니다.** 사용자마다 다른 값을 `"profile"` 같은 키로 저장하면 다른 사람의 데이터가 나갑니다. `format!("profile:{user_id}")`.
- **TTL은 "오래된 값을 얼마나 참을 수 있나"입니다.** 바뀌면 즉시 반영돼야 하는 값은 변경 시 `delete`합니다.
- 인스턴스가 여러 개면 `MemoryCache`의 `delete`는 그 인스턴스에만 적용됩니다. 공유가 필요하면 `RedisCache`.
- 권한 검사 결과, 결제 금액처럼 틀리면 안 되는 값은 캐시하지 않습니다.

## 아직 없는 것

- `#[cached]` 애트리뷰트. 지금은 `get_or_load`를 직접 호출합니다.
- 패턴으로 여러 키 삭제 (`product:*`)
- HTTP 응답 캐시 미들웨어. 브라우저·CDN 캐시는 `cache-control` 헤더로 제어합니다.
