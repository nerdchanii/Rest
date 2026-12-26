//! JWT and sessions wired through the framework.

use std::sync::Arc;
use std::time::Duration;

use rest_rs::auth::{Jwt, MemorySessionStore, SessionStore, Sessions};
use rest_rs::prelude::*;
use rest_rs::StatusCode;
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------- jwt

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    sub: String,
    admin: bool,
}

/// The JWT service as a provider: the secret comes from configuration.
pub struct Tokens(Jwt);

#[injectable]
impl Tokens {
    fn new() -> Result<Self> {
        Ok(Self(Jwt::hs256("test secret that is long enough to use")?))
    }
}

/// A request-scoped value with a dependency: verified claims.
impl Provide<Claims> for Tokens {
    async fn provide(&self, req: &mut Request) -> Result<Claims> {
        let token = req
            .bearer_token()
            .ok_or_else(|| Error::unauthorized("missing token"))?;
        self.0.verify(token)
    }
}

#[injectable]
pub struct ApiController {
    tokens: Arc<Tokens>,
}

#[controller("/api")]
impl ApiController {
    #[post("/token")]
    async fn token(&self) -> Result<String> {
        self.tokens.0.sign(
            &Claims {
                sub: "ada".into(),
                admin: false,
            },
            Duration::from_secs(60),
        )
    }

    #[get("/me")]
    async fn me(&self, #[from(self.tokens)] claims: Claims) -> String {
        format!("{} admin={}", claims.sub, claims.admin)
    }
}

// ----------------------------------------------------------------- sessions

#[derive(Serialize, Deserialize)]
pub struct Login {
    user: String,
    visits: u32,
}

#[injectable]
pub struct WebController {
    sessions: Arc<Sessions>,
}

#[controller("/web")]
impl WebController {
    #[post("/login")]
    async fn login(&self) -> Result<Response> {
        let cookie = self
            .sessions
            .start(&Login {
                user: "ada".into(),
                visits: 0,
            })
            .await?;
        Ok(Response::no_content().with_cookie(cookie))
    }

    #[get("/me")]
    async fn me(&self, req: Request) -> Result<String> {
        let mut login: Login = self
            .sessions
            .load(&req)
            .await?
            .ok_or_else(|| Error::unauthorized("sign in first"))?;
        login.visits += 1;
        self.sessions.update(&req, &login).await?;
        Ok(format!("{} visit {}", login.user, login.visits))
    }

    #[post("/logout")]
    async fn logout(&self, req: Request) -> Result<Response> {
        Ok(Response::no_content().with_cookie(self.sessions.end(&req).await?))
    }
}

#[module(
    providers(Tokens, Sessions),
    binds(dyn SessionStore => MemorySessionStore),
    controllers(ApiController, WebController)
)]
pub struct AuthModule;

async fn app() -> rest_rs::App {
    Application::create::<AuthModule>()
        .await
        .unwrap()
        .build()
        .unwrap()
}

/// `name=value` of the `set-cookie` header, as a browser would send it back.
fn cookie_pair(response: &Response) -> String {
    response.headers["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn bearer_tokens_become_typed_claims() {
    let app = app().await;
    let token = app.handle(Request::post("/api/token")).await.body_text();

    let res = app
        .handle(Request::get("/api/me").with_header("authorization", &format!("Bearer {token}")))
        .await;
    assert_eq!(res.body_text(), "ada admin=false");

    assert_eq!(
        app.handle(Request::get("/api/me")).await.status,
        StatusCode::UNAUTHORIZED
    );

    // Flipping one character of the payload invalidates the signature.
    let mut tampered = token.clone().into_bytes();
    let middle = token.find('.').unwrap() + 5;
    tampered[middle] = if tampered[middle] == b'A' { b'B' } else { b'A' };
    let tampered = String::from_utf8(tampered).unwrap();
    let res = app
        .handle(Request::get("/api/me").with_header("authorization", &format!("Bearer {tampered}")))
        .await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    assert!(res.body_text().contains("invalid or expired token"));
}

#[tokio::test]
async fn sessions_live_on_the_server_and_end_on_logout() {
    let app = app().await;
    assert_eq!(
        app.handle(Request::get("/web/me")).await.status,
        StatusCode::UNAUTHORIZED
    );

    let res = app.handle(Request::post("/web/login")).await;
    let set_cookie = res.headers["set-cookie"].to_str().unwrap().to_owned();
    assert!(
        set_cookie.contains("HttpOnly")
            && set_cookie.contains("Secure")
            && set_cookie.contains("Max-Age=86400")
    );
    let cookie = cookie_pair(&res);
    assert!(
        cookie.len() > "session=".len() + 40,
        "the id must be long and random: {cookie}"
    );
    assert!(!cookie.contains("ada"), "no session data in the cookie");

    let me = |cookie: &str| Request::get("/web/me").with_header("cookie", cookie);
    assert_eq!(app.handle(me(&cookie)).await.body_text(), "ada visit 1");
    assert_eq!(
        app.handle(me(&cookie)).await.body_text(),
        "ada visit 2",
        "updates are kept"
    );

    // Each login gets its own id.
    let other = cookie_pair(&app.handle(Request::post("/web/login")).await);
    assert_ne!(other, cookie);

    // A made-up id is not a session.
    assert_eq!(
        app.handle(me("session=guessed")).await.status,
        StatusCode::UNAUTHORIZED
    );

    let res = app
        .handle(Request::post("/web/logout").with_header("cookie", &cookie))
        .await;
    assert!(res.headers["set-cookie"]
        .to_str()
        .unwrap()
        .contains("Max-Age=0"));
    assert_eq!(
        app.handle(me(&cookie)).await.status,
        StatusCode::UNAUTHORIZED,
        "the old cookie is dead"
    );
    assert_eq!(
        app.handle(me(&other)).await.status,
        StatusCode::OK,
        "other sessions are untouched"
    );
}

#[tokio::test(start_paused = true)]
async fn sessions_expire() {
    let store = Arc::new(MemorySessionStore::new());
    let sessions = Sessions::new(store)
        .ttl(Duration::from_secs(60))
        .cookie_name("sid")
        .secure(false);
    let cookie = sessions
        .start(&Login {
            user: "ada".into(),
            visits: 0,
        })
        .await
        .unwrap();
    let response = Response::no_content().with_cookie(cookie);
    let set_cookie = response.headers["set-cookie"].to_str().unwrap();
    assert!(set_cookie.starts_with("sid=") && !set_cookie.contains("Secure"));
    let request = || Request::get("/").with_header("cookie", &cookie_pair(&response));

    tokio::time::advance(Duration::from_secs(59)).await;
    assert!(sessions.load::<Login>(&request()).await.unwrap().is_some());
    tokio::time::advance(Duration::from_secs(2)).await;
    assert!(sessions.load::<Login>(&request()).await.unwrap().is_none());
    assert!(!sessions
        .update(
            &request(),
            &Login {
                user: "x".into(),
                visits: 0
            }
        )
        .await
        .unwrap());
}

#[tokio::test]
async fn sessions_end_at_their_maximum_lifetime_however_often_they_are_updated() {
    let login = Login {
        user: "ada".into(),
        visits: 0,
    };
    let sessions = Sessions::new(Arc::new(MemorySessionStore::new()))
        .ttl(Duration::from_secs(3600))
        .max_lifetime(Duration::from_secs(2))
        .secure(false);
    let response = Response::no_content().with_cookie(sessions.start(&login).await.unwrap());
    // The cookie does not outlive the session either.
    assert!(response.headers["set-cookie"]
        .to_str()
        .unwrap()
        .contains("Max-Age=2"));
    let request = || Request::get("/").with_header("cookie", &cookie_pair(&response));

    // Activity keeps a session alive only up to the cap.
    assert!(sessions.update(&request(), &login).await.unwrap());
    assert!(sessions.load::<Login>(&request()).await.unwrap().is_some());
    tokio::time::sleep(Duration::from_millis(2100)).await;
    assert!(sessions.load::<Login>(&request()).await.unwrap().is_none());
    assert!(!sessions.update(&request(), &login).await.unwrap());
}

#[tokio::test]
async fn sessions_that_never_expire_do_not_overflow() {
    let login = Login {
        user: "ada".into(),
        visits: 0,
    };
    let sessions = Sessions::new(Arc::new(MemorySessionStore::new()))
        .ttl(Duration::MAX)
        .max_lifetime(Duration::MAX)
        .secure(false);
    let response = Response::no_content().with_cookie(sessions.start(&login).await.unwrap());
    let request = Request::get("/").with_header("cookie", &cookie_pair(&response));
    assert!(sessions.load::<Login>(&request).await.unwrap().is_some());
    assert!(sessions.update(&request, &login).await.unwrap());
}

#[tokio::test]
async fn updating_cannot_bring_back_an_ended_session() {
    let store = MemorySessionStore::new();
    store
        .save("id", "old".into(), Duration::from_secs(60))
        .await
        .unwrap();
    assert!(store
        .replace("id", "new".into(), Duration::from_secs(60))
        .await
        .unwrap());
    assert_eq!(store.load("id").await.unwrap().as_deref(), Some("new"));

    // Logged out in another request: the update finds nothing and adds nothing.
    store.delete("id").await.unwrap();
    assert!(!store
        .replace("id", "again".into(), Duration::from_secs(60))
        .await
        .unwrap());
    assert!(store.load("id").await.unwrap().is_none());
}
