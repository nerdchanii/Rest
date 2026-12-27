//! Interceptors, aspects, validation, trait bindings, header arguments.

use std::future::Future;
use std::sync::{Arc, Mutex};

use rest_rs::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};

// ---------------------------------------------------------------- shared log

/// Records the order in which things ran.
pub struct Log {
    events: Mutex<Vec<String>>,
}

#[injectable]
impl Log {
    fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
        }
    }

    fn push(&self, event: impl Into<String>) {
        self.events.lock().unwrap().push(event.into());
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.events.lock().unwrap())
    }
}

// ------------------------------------------------- guards and interceptors

#[injectable]
pub struct Gate {
    log: Arc<Log>,
}

impl Guard for Gate {
    async fn check(&self, req: &mut Request) -> Result<()> {
        self.log.push("guard");
        match req.header("x-open") {
            Some(_) => Ok(()),
            None => Err(Error::forbidden("closed")),
        }
    }
}

#[injectable]
pub struct Outer {
    log: Arc<Log>,
}

impl Interceptor for Outer {
    async fn intercept(&self, req: Request, next: Next) -> Response {
        self.log.push("outer:before");
        let response = next.run(req).await;
        self.log.push("outer:after");
        response
    }
}

#[injectable]
pub struct Inner {
    log: Arc<Log>,
}

impl Interceptor for Inner {
    async fn intercept(&self, req: Request, next: Next) -> Response {
        self.log.push("inner:before");
        let response = next.run(req).await;
        self.log.push("inner:after");
        response
    }
}

/// Answers without calling the handler.
#[injectable]
pub struct ShortCircuit;

impl Interceptor for ShortCircuit {
    async fn intercept(&self, _req: Request, _next: Next) -> Response {
        "cached".into_response()
    }
}

// ------------------------------------------------------------------ aspects

/// An aspect with an injected dependency.
#[injectable]
pub struct Audit {
    log: Arc<Log>,
}

impl Aspect for Audit {
    async fn around<T, F>(&self, point: JoinPoint<T>, call: F) -> T
    where
        F: Future<Output = T> + Send,
        T: Send,
    {
        self.log.push(format!("audit:before:{}", point.method));
        let output = call.await;
        let outcome = if point.failed(&output) {
            "failed"
        } else {
            "after"
        };
        self.log.push(format!("audit:{outcome}:{}", point.method));
        output
    }
}

/// A stateless aspect.
pub struct Shout;

impl Aspect for Shout {
    async fn around<T, F>(&self, point: JoinPoint<T>, call: F) -> T
    where
        F: Future<Output = T> + Send,
        T: Send,
    {
        assert!(point.target.ends_with("Greeter"), "{}", point.target);
        call.await
    }
}

// ------------------------------------------------------- service behind a trait

#[async_trait]
pub trait Greeting: Send + Sync {
    async fn greet(&self, name: &str) -> Result<String>;
}

#[injectable]
pub struct Greeter {
    log: Arc<Log>,
    audit: Arc<Audit>,
}

#[async_trait]
impl Greeting for Greeter {
    async fn greet(&self, name: &str) -> Result<String> {
        self.greet_inner(name).await
    }
}

impl Greeter {
    #[around(self.audit, Shout)]
    async fn greet_inner(&self, name: &str) -> Result<String> {
        if name == "nobody" {
            return Err(Error::not_found("nobody here"));
        }
        self.log.push("greet");
        Ok(format!("hello, {name}"))
    }
}

#[module(providers(Log, Audit), binds(dyn Greeting => Greeter), exports(Log, dyn Greeting))]
pub struct GreetingModule;

// ------------------------------------------------------------------ controller

fn even(value: &u32) -> Result<(), String> {
    if value.is_multiple_of(2) {
        Ok(())
    } else {
        Err("must be even".into())
    }
}

#[derive(Deserialize, Validate)]
pub struct Address {
    #[validate(not_blank)]
    city: String,
}

#[derive(Deserialize, Validate)]
pub struct Signup {
    #[validate(length(min = 2, max = 10))]
    name: String,
    #[validate(email)]
    email: String,
    #[validate(range(min = 18))]
    age: Option<u8>,
    #[validate(custom = even)]
    lucky: u32,
    #[validate(nested)]
    address: Address,
    #[validate(length(max = 2), nested)]
    previous: Vec<Address>,
}

#[derive(Deserialize, Validate)]
pub struct Page {
    #[validate(range(min = 1, max = 100))]
    size: u32,
}

#[injectable]
pub struct DemoController {
    greeting: Arc<dyn Greeting>,
    log: Arc<Log>,
}

#[controller("/demo", intercept(Outer))]
impl DemoController {
    #[get("/greet/{name}")]
    #[guard(Gate)]
    #[intercept(Inner)]
    async fn greet(&self, #[param] name: String) -> Result<String> {
        self.greeting.greet(&name).await
    }

    #[get("/cached")]
    #[intercept(ShortCircuit)]
    async fn cached(&self) -> &'static str {
        self.log.push("handler");
        "fresh"
    }

    #[get("/log")]
    async fn log(&self) -> Json<Vec<String>> {
        Json(self.log.take())
    }

    #[post("/signup")]
    async fn signup(&self, #[body(validate)] input: Signup) -> String {
        format!(
            "{} <{}> {:?} {}",
            input.name, input.email, input.age, input.lucky
        )
    }

    #[get("/page")]
    async fn page(&self, #[query(validate)] page: Page) -> String {
        page.size.to_string()
    }

    #[get("/headers")]
    async fn headers(
        &self,
        #[header("X-Tenant")] tenant: u32,
        #[header("x-trace")] trace: Option<String>,
    ) -> String {
        format!("{tenant} {trace:?}")
    }
}

#[module(
    imports(GreetingModule::{Log, dyn Greeting}),
    providers(Gate, Outer, Inner, ShortCircuit),
    controllers(DemoController),
)]
pub struct DemoModule;

async fn app() -> rest_rs::App {
    Application::create::<DemoModule>()
        .await
        .unwrap()
        .build()
        .unwrap()
}

async fn log(app: &rest_rs::App) -> Vec<String> {
    app.handle(Request::get("/demo/log"))
        .await
        .body_json()
        .unwrap()
}

// ----------------------------------------------------------------------- tests

#[tokio::test]
async fn guards_then_interceptors_then_aspects_then_the_method() {
    let app = app().await;
    let res = app
        .handle(Request::get("/demo/greet/ada").with_header("x-open", "1"))
        .await;
    assert_eq!(res.body_text(), "hello, ada");
    assert_eq!(
        log(&app).await,
        [
            "guard",
            "outer:before",
            "inner:before",
            "audit:before:greet_inner",
            "greet",
            "audit:after:greet_inner",
            "inner:after",
            "outer:after",
            // `/demo/log` itself is wrapped by the controller-level interceptor.
            "outer:before",
        ]
    );
}

#[tokio::test]
async fn a_rejecting_guard_stops_everything_after_it() {
    let app = app().await;
    let res = app.handle(Request::get("/demo/greet/ada")).await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    assert_eq!(log(&app).await, ["guard", "outer:before"]);
}

#[tokio::test]
async fn aspects_see_early_returns_and_errors_pass_through() {
    let app = app().await;
    let res = app
        .handle(Request::get("/demo/greet/nobody").with_header("x-open", "1"))
        .await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
    let events = log(&app).await;
    assert!(
        events.contains(&"audit:failed:greet_inner".to_string()),
        "{events:?}"
    );
    assert!(!events.contains(&"greet".to_string()), "{events:?}");
}

#[tokio::test]
async fn an_interceptor_can_answer_instead_of_the_handler() {
    let app = app().await;
    let res = app.handle(Request::get("/demo/cached")).await;
    assert_eq!(res.body_text(), "cached");
    assert!(!log(&app).await.contains(&"handler".to_string()));
}

#[tokio::test]
async fn validation_reports_every_failed_field() {
    let app = app().await;
    let res = app
        .handle(Request::post("/demo/signup").with_json(&json!({
            "name": "a",
            "email": "nope",
            "age": 12,
            "lucky": 7,
            "address": { "city": " " },
            "previous": [{ "city": "Seoul" }, { "city": "" }, { "city": "Busan" }],
        })))
        .await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value = res.body_json().unwrap();
    let fields: Vec<&str> = body["details"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["field"].as_str().unwrap())
        .collect();
    assert_eq!(
        fields,
        [
            "name",
            "email",
            "age",
            "lucky",
            "address.city",
            "previous",
            "previous.1.city"
        ]
    );
}

#[tokio::test]
async fn valid_input_reaches_the_handler_and_optional_fields_may_be_absent() {
    let app = app().await;
    let res = app
        .handle(Request::post("/demo/signup").with_json(&json!({
            "name": "ada",
            "email": "ada@example.com",
            "lucky": 8,
            "address": { "city": "London" },
            "previous": [],
        })))
        .await;
    assert_eq!(res.body_text(), "ada <ada@example.com> None 8");

    assert_eq!(
        app.handle(Request::get("/demo/page?size=50"))
            .await
            .body_text(),
        "50"
    );
    assert_eq!(
        app.handle(Request::get("/demo/page?size=0")).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

#[tokio::test]
async fn header_arguments_are_typed() {
    let app = app().await;
    let res = app
        .handle(Request::get("/demo/headers").with_header("x-tenant", "7"))
        .await;
    assert_eq!(res.body_text(), "7 None");

    let res = app
        .handle(
            Request::get("/demo/headers")
                .with_header("x-tenant", "7")
                .with_header("x-trace", "abc"),
        )
        .await;
    assert_eq!(res.body_text(), "7 Some(\"abc\")");

    assert_eq!(
        app.handle(Request::get("/demo/headers")).await.status,
        StatusCode::BAD_REQUEST
    );
    let res = app
        .handle(Request::get("/demo/headers").with_header("x-tenant", "seven"))
        .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
}

/// Replacing the trait object replaces it for every module that imports it.
struct Robot;

#[async_trait]
impl Greeting for Robot {
    async fn greet(&self, name: &str) -> Result<String> {
        Ok(format!("BEEP {name}"))
    }
}

#[tokio::test]
async fn an_override_applies_across_modules() {
    let app = Application::builder::<DemoModule>()
        .override_with::<dyn Greeting>(Arc::new(Robot))
        .create()
        .await
        .unwrap()
        .build()
        .unwrap();
    let res = app
        .handle(Request::get("/demo/greet/ada").with_header("x-open", "1"))
        .await;
    assert_eq!(res.body_text(), "BEEP ada");
}

#[test]
fn env_helpers_parse_and_report() {
    std::env::set_var("REST_RS_TEST_PORT", "8080");
    std::env::set_var("REST_RS_TEST_BAD", "eighty");
    assert_eq!(
        rest_rs::env::required::<u16>("REST_RS_TEST_PORT").unwrap(),
        8080
    );
    assert_eq!(rest_rs::env::or("REST_RS_TEST_MISSING", 5u8).unwrap(), 5);
    assert_eq!(
        rest_rs::env::optional::<u16>("REST_RS_TEST_MISSING").unwrap(),
        None
    );

    let missing = rest_rs::env::required::<u16>("REST_RS_TEST_MISSING").unwrap_err();
    assert!(format!("{missing:?}").contains("`REST_RS_TEST_MISSING` is not set"));
    let bad = rest_rs::env::required::<u16>("REST_RS_TEST_BAD").unwrap_err();
    assert!(format!("{bad:?}").contains("`REST_RS_TEST_BAD` is not a valid `u16`"));
}

// ------------------------------------------------------------ domain errors

/// A domain error maps itself to HTTP once; handlers then just use `?`.
#[derive(Debug)]
pub enum BillingError {
    CardDeclined,
    PlanNotFound(String),
}

impl From<BillingError> for Error {
    fn from(error: BillingError) -> Self {
        match error {
            BillingError::CardDeclined => Error::new(StatusCode::PAYMENT_REQUIRED, "card declined"),
            BillingError::PlanNotFound(plan) => {
                Error::not_found(format!("plan `{plan}` not found"))
            }
        }
    }
}

fn charge(plan: &str) -> std::result::Result<u32, BillingError> {
    match plan {
        "pro" => Ok(20),
        "broke" => Err(BillingError::CardDeclined),
        other => Err(BillingError::PlanNotFound(other.to_owned())),
    }
}

async fn charge_handler(req: Request) -> Result<String> {
    let plan: String = req.param("plan")?;
    Ok(charge(&plan)?.to_string())
}

#[tokio::test]
async fn domain_errors_convert_with_question_mark() {
    let app = rest_rs::Router::new()
        .get("/charge/{plan}", charge_handler)
        .build()
        .unwrap();
    assert_eq!(
        app.handle(Request::get("/charge/pro")).await.body_text(),
        "20"
    );
    assert_eq!(
        app.handle(Request::get("/charge/broke")).await.status,
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        app.handle(Request::get("/charge/gold")).await.status,
        StatusCode::NOT_FOUND
    );
}

// -------------------------------------------------------------------- retry

#[derive(Debug, Clone, PartialEq)]
pub enum GatewayError {
    Timeout,
    Declined,
}

fn is_transient(error: &GatewayError) -> bool {
    *error == GatewayError::Timeout
}

/// Fails with the scripted errors, then succeeds.
pub struct Gateway {
    script: Mutex<Vec<GatewayError>>,
    calls: Mutex<Vec<String>>,
}

impl Gateway {
    fn failing_with(script: Vec<GatewayError>) -> Self {
        Self {
            script: Mutex::new(script),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn attempt(&self, order: &str, amount: u64) -> std::result::Result<String, GatewayError> {
        self.calls.lock().unwrap().push(format!("{order}:{amount}"));
        let mut script = self.script.lock().unwrap();
        if script.is_empty() {
            Ok(format!("receipt for {order}"))
        } else {
            Err(script.remove(0))
        }
    }

    #[retry(times = 3)]
    async fn charge(
        &self,
        order: String,
        amount: u64,
    ) -> std::result::Result<String, GatewayError> {
        // `order` is moved here on every attempt, so it must be cloned per attempt.
        let order: String = order;
        self.attempt(&order, amount)
    }

    #[retry(times = 5, delay_ms = 100, when = is_transient)]
    async fn charge_carefully(&self, order: &str) -> std::result::Result<String, GatewayError> {
        self.attempt(order, 1)
    }
}

#[tokio::test]
async fn retry_runs_again_until_it_succeeds() {
    let gateway = Gateway::failing_with(vec![GatewayError::Timeout, GatewayError::Timeout]);
    assert_eq!(
        gateway.charge("o-1".into(), 500).await,
        Ok("receipt for o-1".into())
    );
    assert_eq!(
        gateway.calls(),
        ["o-1:500", "o-1:500", "o-1:500"],
        "each attempt sees the same arguments"
    );
}

#[tokio::test]
async fn retry_gives_up_after_the_last_attempt() {
    let gateway = Gateway::failing_with(vec![GatewayError::Timeout; 10]);
    assert_eq!(
        gateway.charge("o-2".into(), 1).await,
        Err(GatewayError::Timeout)
    );
    assert_eq!(gateway.calls().len(), 3);
}

#[tokio::test(start_paused = true)]
async fn retry_skips_errors_that_are_not_worth_retrying_and_backs_off() {
    let gateway = Gateway::failing_with(vec![GatewayError::Declined]);
    assert_eq!(
        gateway.charge_carefully("o-3").await,
        Err(GatewayError::Declined)
    );
    assert_eq!(gateway.calls().len(), 1, "a declined card is not retried");

    let gateway = Gateway::failing_with(vec![GatewayError::Timeout, GatewayError::Timeout]);
    let started = tokio::time::Instant::now();
    assert!(gateway.charge_carefully("o-4").await.is_ok());
    assert_eq!(
        started.elapsed(),
        std::time::Duration::from_millis(100 + 200),
        "the delay doubles"
    );
}

// -------------------------------------------------------------- transactions

/// Commits when the method succeeds, rolls back when it returns `Err`.
#[derive(Default)]
pub struct Transactional {
    events: Mutex<Vec<&'static str>>,
}

impl Aspect for Transactional {
    async fn around<T, F>(&self, point: JoinPoint<T>, call: F) -> T
    where
        F: Future<Output = T> + Send,
        T: Send,
    {
        self.events.lock().unwrap().push("begin");
        let output = call.await;
        let end = if point.failed(&output) {
            "rollback"
        } else {
            "commit"
        };
        self.events.lock().unwrap().push(end);
        output
    }
}

pub struct Ledger {
    tx: Transactional,
}

impl Ledger {
    #[around(self.tx)]
    async fn transfer(&self, amount: i64) -> Result<i64> {
        if amount <= 0 {
            return Err(Error::bad_request("amount must be positive"));
        }
        Ok(amount)
    }

    #[around(self.tx)]
    async fn balance(&self) -> i64 {
        42
    }
}

#[tokio::test]
async fn an_aspect_can_commit_or_roll_back_by_outcome() {
    let ledger = Ledger {
        tx: Transactional::default(),
    };
    assert_eq!(ledger.transfer(10).await.unwrap(), 10);
    assert!(ledger.transfer(-1).await.is_err());
    assert_eq!(ledger.balance().await, 42);
    assert_eq!(
        *ledger.tx.events.lock().unwrap(),
        ["begin", "commit", "begin", "rollback", "begin", "commit"],
        "a method that does not return Result never counts as failed"
    );
}

// ------------------------------------------------------------- streaming route

#[injectable]
pub struct FeedController;

#[controller("/feed")]
impl FeedController {
    #[get]
    async fn feed(&self) -> Response {
        let (events, response) = rest_rs::sse::channel(4);
        tokio::spawn(async move {
            for n in 1..=3 {
                if events
                    .send(rest_rs::sse::Event::new(n.to_string()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
        response
    }
}

#[module(controllers(FeedController))]
pub struct FeedModule;

#[tokio::test]
async fn a_controller_can_return_an_event_stream() {
    let app = Application::create::<FeedModule>()
        .await
        .unwrap()
        .build()
        .unwrap();
    let res = app.handle(Request::get("/feed")).await;
    assert_eq!(res.headers["content-type"], "text/event-stream");
    assert_eq!(
        res.into_bytes().await.unwrap(),
        "data: 1\n\ndata: 2\n\ndata: 3\n\n"
    );
}

// ------------------------------------------------------------------ cookies

#[injectable]
pub struct SessionController;

#[controller("/session")]
impl SessionController {
    #[post]
    async fn start(&self) -> Response {
        Response::no_content().with_cookie(rest_rs::Cookie::new("visits", "41"))
    }

    #[get]
    async fn read(
        &self,
        #[cookie("visits")] visits: u32,
        #[cookie("theme")] theme: Option<String>,
    ) -> String {
        format!("{} {}", visits + 1, theme.unwrap_or_else(|| "light".into()))
    }
}

#[module(controllers(SessionController))]
pub struct SessionModule;

#[tokio::test]
async fn controllers_read_cookies_as_typed_arguments() {
    let app = Application::create::<SessionModule>()
        .await
        .unwrap()
        .build()
        .unwrap();

    let res = app.handle(Request::post("/session")).await;
    assert!(res.headers["set-cookie"]
        .to_str()
        .unwrap()
        .starts_with("visits=41; "));

    let res = app
        .handle(Request::get("/session").with_header("cookie", "visits=41; theme=dark"))
        .await;
    assert_eq!(res.body_text(), "42 dark");
    let res = app
        .handle(Request::get("/session").with_header("cookie", "visits=41"))
        .await;
    assert_eq!(res.body_text(), "42 light");

    let res = app.handle(Request::get("/session")).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    assert!(
        res.body_text().contains("missing cookie `visits`"),
        "{}",
        res.body_text()
    );
    let res = app
        .handle(Request::get("/session").with_header("cookie", "visits=many"))
        .await;
    assert!(
        res.body_text().contains("invalid cookie `visits`"),
        "{}",
        res.body_text()
    );
}

// ---------------------------------------------------------------- scheduler

#[tokio::test(start_paused = true)]
async fn scheduled_jobs_repeat_survive_failures_and_stop_on_shutdown() {
    use rest_rs::schedule::Scheduler;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    let runs = Arc::new(AtomicU32::new(0));
    let scheduler = Scheduler::new();
    let counter = runs.clone();
    scheduler.every("flaky", Duration::from_secs(10), move || {
        let counter = counter.clone();
        async move {
            match counter.fetch_add(1, Ordering::SeqCst) {
                0 => Err("first run fails".to_owned()),
                1 => panic!("second run panics"),
                _ => Ok(()),
            }
        }
    });

    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(
        runs.load(Ordering::SeqCst),
        0,
        "the first run comes one interval after scheduling"
    );
    tokio::time::sleep(Duration::from_secs(30)).await;
    assert_eq!(
        runs.load(Ordering::SeqCst),
        3,
        "a failure or panic does not cancel the schedule"
    );

    scheduler.shutdown().await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(
        runs.load(Ordering::SeqCst),
        3,
        "nothing runs after shutdown"
    );
}

#[injectable]
pub struct Janitor {
    pub scheduler: Arc<rest_rs::schedule::Scheduler>,
}

#[module(providers(rest_rs::schedule::Scheduler, Janitor))]
pub struct JanitorModule;

#[tokio::test]
async fn the_scheduler_can_be_injected() {
    assert!(Application::create::<JanitorModule>().await.is_ok());
}

// -------------------------------------------------------- per-request values

pub struct Pagination {
    page: u32,
    size: u32,
}

impl FromRequest for Pagination {
    async fn from_request(req: &mut Request) -> Result<Self> {
        #[derive(serde::Deserialize)]
        struct Raw {
            page: Option<u32>,
            size: Option<u32>,
        }
        let raw: Raw = req.query()?;
        Ok(Self {
            page: raw.page.unwrap_or(1),
            size: raw.size.unwrap_or(20).min(100),
        })
    }
}

pub struct Tenant(String);

/// A provider with its own state decides the tenant of each request.
#[injectable]
pub struct Tenants;

impl Provide<Tenant> for Tenants {
    async fn provide(&self, req: &mut Request) -> Result<Tenant> {
        req.header("x-tenant")
            .map(|name| Tenant(name.to_owned()))
            .ok_or_else(|| Error::bad_request("missing tenant"))
    }
}

#[injectable]
pub struct ListController {
    tenants: Arc<Tenants>,
}

#[controller("/items")]
impl ListController {
    #[get]
    async fn list(
        &self,
        #[extract] page: Pagination,
        #[from(self.tenants)] tenant: Tenant,
    ) -> String {
        format!("{} page={} size={}", tenant.0, page.page, page.size)
    }
}

#[module(providers(Tenants), controllers(ListController))]
pub struct ListModule;

#[tokio::test]
async fn handlers_take_values_built_per_request() {
    let app = Application::create::<ListModule>()
        .await
        .unwrap()
        .build()
        .unwrap();

    let res = app
        .handle(Request::get("/items?page=3&size=500").with_header("x-tenant", "acme"))
        .await;
    assert_eq!(res.body_text(), "acme page=3 size=100");
    let res = app
        .handle(Request::get("/items").with_header("x-tenant", "globex"))
        .await;
    assert_eq!(res.body_text(), "globex page=1 size=20");

    assert_eq!(
        app.handle(Request::get("/items")).await.status,
        StatusCode::BAD_REQUEST
    );
    let res = app
        .handle(Request::get("/items?page=x").with_header("x-tenant", "acme"))
        .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
}

// ------------------------------------------------------------------ openapi

#[allow(dead_code)]
mod api_docs {
    use super::*;
    use rest_rs::openapi::Info;
    use serde::{Deserialize, Serialize};
    use serde_json::json;

    #[derive(Serialize, Deserialize, Schema)]
    #[serde(rename_all = "snake_case")]
    pub enum Priority {
        Low,
        VeryHigh,
    }

    /// A book in the catalogue.
    #[derive(Serialize, Deserialize, Schema, Validate)]
    #[serde(rename_all = "camelCase")]
    pub struct Book {
        pub id: u64,
        /// The title as printed on the cover.
        #[validate(not_blank, length(max = 200))]
        pub title: String,
        #[validate(range(min = 1, max = 10_000))]
        pub page_count: Option<u32>,
        #[validate(length(max = 5))]
        pub tags: Vec<String>,
        pub priority: Priority,
        #[serde(skip)]
        pub internal_note: String,
        #[serde(default)]
        pub in_stock: bool,
        /// A type may contain itself.
        pub sequel: Option<Box<Book>>,
        #[validate(email)]
        pub contact: Option<String>,
    }

    #[derive(Deserialize, Schema)]
    pub struct Search {
        pub q: String,
        pub limit: Option<u32>,
    }

    /// A body type without a schema: the route is still documented.
    #[derive(Deserialize)]
    pub struct Untyped {
        #[allow(dead_code)]
        pub anything: String,
    }

    pub struct Bouncer;

    #[injectable]
    impl Bouncer {
        fn new() -> Self {
            Self
        }
    }

    impl Guard for Bouncer {
        async fn check(&self, _req: &mut Request) -> Result<()> {
            Ok(())
        }
    }

    #[injectable]
    pub struct BookController;

    #[controller("/books")]
    impl BookController {
        /// Search the catalogue.
        ///
        /// Matches titles and tags.
        #[get]
        async fn search(&self, #[query] _search: Search) -> Json<Vec<Book>> {
            Json(Vec::new())
        }

        /// Fetch one book.
        #[get("/{id}")]
        async fn find(
            &self,
            #[param] id: u64,
            #[header("x-trace")] _trace: Option<String>,
        ) -> Result<Json<Book>> {
            Err(Error::not_found(format!("no book {id}")))
        }

        #[post]
        #[status(201)]
        #[guard(Bouncer)]
        async fn create(&self, #[body] book: Book) -> Json<Book> {
            Json(book)
        }

        #[put("/{id}/raw")]
        #[status(204)]
        async fn raw(&self, #[param("id")] _id: String, #[body] _body: Untyped) {}

        #[get("/files/{*path}")]
        async fn file(&self, #[param] path: String) -> String {
            path
        }

        /// Returns nothing: `204`, in the document too.
        #[delete("/{id}")]
        async fn remove(&self, #[param("id")] _id: u64) -> Result<()> {
            Ok(())
        }

        /// Returns nothing, with a status of its own.
        #[post("/{id}/reprint")]
        #[status(202)]
        async fn reprint(&self, #[param("id")] _id: u64) -> Result<()> {
            Ok(())
        }

        /// Reads its path parameter from the request itself.
        #[get("/{id}/cover/{size}")]
        async fn cover(&self, req: Request) -> Result<String> {
            Ok(format!(
                "{}/{}",
                req.param::<u64>("id")?,
                req.param::<String>("size")?
            ))
        }
    }

    #[module(providers(Bouncer), controllers(BookController))]
    pub struct BookModule;

    #[tokio::test]
    async fn the_document_describes_every_route() {
        let app = Application::create::<BookModule>().await.unwrap();
        let info = Info::new("Books", "1.2.3")
            .description("The catalogue API")
            .bearer_auth();
        let document = app.openapi_document(&info);

        assert_eq!(document["openapi"], "3.1.0");
        assert_eq!(
            document["info"],
            json!({ "title": "Books", "version": "1.2.3", "description": "The catalogue API" })
        );
        let paths: Vec<&String> = document["paths"].as_object().unwrap().keys().collect();
        assert_eq!(
            paths,
            [
                "/books",
                "/books/files/{path}",
                "/books/{id}",
                "/books/{id}/cover/{size}",
                "/books/{id}/raw",
                "/books/{id}/reprint"
            ]
        );

        // Named types are defined once and referred to everywhere else.
        let book = json!({ "$ref": "#/components/schemas/Book" });
        let schemas = &document["components"]["schemas"];
        let names: Vec<&String> = schemas.as_object().unwrap().keys().collect();
        assert_eq!(names, ["Book", "Error", "Priority", "Search"]);
        assert_eq!(
            schemas["Book"],
            json!({
                "type": "object",
                "description": "A book in the catalogue.",
                "properties": {
                    "id": { "type": "integer", "minimum": 0 },
                    "title": {
                        "type": "string",
                        "description": "The title as printed on the cover.",
                        "minLength": 1,
                        "maxLength": 200
                    },
                    "pageCount": { "type": ["integer", "null"], "minimum": 1, "maximum": 10000 },
                    "tags": { "type": "array", "items": { "type": "string" }, "maxItems": 5 },
                    "priority": { "$ref": "#/components/schemas/Priority" },
                    "inStock": { "type": "boolean" },
                    "sequel": {
                        "anyOf": [{ "$ref": "#/components/schemas/Book" }, { "type": "null" }],
                        "description": "A type may contain itself."
                    },
                    "contact": { "type": ["string", "null"], "format": "email" }
                },
                "required": ["id", "title", "tags", "priority"]
            })
        );
        assert_eq!(
            schemas["Priority"],
            json!({ "type": "string", "enum": ["low", "very_high"] })
        );

        let search = &document["paths"]["/books"]["get"];
        assert_eq!(search["operationId"], "BookController_search");
        assert_eq!(search["tags"], json!(["Book"]));
        assert_eq!(search["summary"], "Search the catalogue.");
        assert_eq!(search["description"], "Matches titles and tags.");
        assert_eq!(
            search["parameters"],
            json!([
                { "name": "limit", "in": "query", "required": false, "schema": { "type": "integer", "minimum": 0 } },
                { "name": "q", "in": "query", "required": true, "schema": { "type": "string" } }
            ])
        );
        assert_eq!(
            search["responses"]["200"]["content"]["application/json"]["schema"],
            json!({ "type": "array", "items": book })
        );
        assert!(
            search.get("security").is_none(),
            "unguarded routes need no token"
        );

        let find = &document["paths"]["/books/{id}"]["get"];
        assert_eq!(
            find["parameters"],
            json!([
                { "name": "id", "in": "path", "required": true, "schema": { "type": "integer", "minimum": 0 } },
                { "name": "x-trace", "in": "header", "required": false, "schema": { "type": "string" } }
            ])
        );
        assert_eq!(
            find["responses"]["200"]["content"]["application/json"]["schema"],
            book
        );
        assert_eq!(
            find["responses"]["default"]["content"]["application/json"]["schema"],
            json!({ "$ref": "#/components/schemas/Error" })
        );

        // `#[status(201)]` is what the document says and what the route answers.
        let create = &document["paths"]["/books"]["post"];
        assert_eq!(
            create["requestBody"]["content"]["application/json"]["schema"],
            book
        );
        assert_eq!(
            create["responses"]["201"]["content"]["application/json"]["schema"],
            book
        );
        assert!(create["responses"].get("200").is_none());
        assert_eq!(create["security"], json!([{ "bearerAuth": [] }]));
        assert_eq!(
            document["components"]["securitySchemes"]["bearerAuth"]["scheme"],
            "bearer"
        );

        // No schema for the body type: documented without one, not a compile error.
        let raw = &document["paths"]["/books/{id}/raw"]["put"];
        assert!(raw.get("requestBody").is_none());
        assert_eq!(raw["responses"]["204"], json!({ "description": "Success" }));

        assert_eq!(
            document["paths"]["/books/files/{path}"]["get"]["parameters"][0]["name"],
            "path"
        );

        // A handler that returns nothing answers 204, and the document agrees.
        let remove = &document["paths"]["/books/{id}"]["delete"]["responses"];
        assert!(
            remove.get("204").is_some() && remove.get("200").is_none(),
            "{remove}"
        );
        assert_eq!(
            app_response(Request::delete("/books/1")).await,
            StatusCode::NO_CONTENT
        );
        // ...unless it names another status, which then applies to both.
        let reprint = &document["paths"]["/books/{id}/reprint"]["post"]["responses"];
        assert!(
            reprint.get("202").is_some() && reprint.get("204").is_none(),
            "{reprint}"
        );
        assert_eq!(
            app_response(Request::post("/books/1/reprint")).await,
            StatusCode::ACCEPTED
        );

        // Every `{name}` in a path is described, also when the handler
        // reads it from the request.
        assert_eq!(
            document["paths"]["/books/{id}/cover/{size}"]["get"]["parameters"],
            json!([
                { "name": "id", "in": "path", "required": true, "schema": { "type": "string" } },
                { "name": "size", "in": "path", "required": true, "schema": { "type": "string" } }
            ])
        );
    }

    async fn app_response(request: Request) -> StatusCode {
        Application::create::<BookModule>()
            .await
            .unwrap()
            .build()
            .unwrap()
            .handle(request)
            .await
            .status
    }

    #[tokio::test]
    async fn the_status_attribute_sets_the_success_status_only() {
        let app = Application::create::<BookModule>()
            .await
            .unwrap()
            .build()
            .unwrap();
        let book = json!({ "id": 1, "title": "Dune", "tags": [], "priority": "low" });
        let res = app.handle(Request::post("/books").with_json(&book)).await;
        assert_eq!(res.status, StatusCode::CREATED);
        // Errors keep their own status.
        let res = app
            .handle(Request::post("/books").with_json(&json!({ "id": 1 })))
            .await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST);
        let res = app
            .handle(Request::put("/books/1/raw").with_json(&json!({ "anything": "x" })))
            .await;
        assert_eq!(res.status, StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn swagger_ui_points_at_the_document() {
        let app = Application::create::<BookModule>()
            .await
            .unwrap()
            .openapi("/openapi.json", Info::new("Books", "1.0.0"))
            .swagger_ui("/docs", "/openapi.json")
            .build()
            .unwrap();
        let res = app.handle(Request::get("/docs")).await;
        assert_eq!(res.headers["content-type"], "text/html; charset=utf-8");
        let page = res.body_text();
        assert!(page.contains(r#"url: "/openapi.json""#), "{page}");
    }

    #[tokio::test]
    async fn the_document_is_served_as_json() {
        let app = Application::create::<BookModule>()
            .await
            .unwrap()
            .openapi("/openapi.json", Info::new("Books", "1.0.0"))
            .build()
            .unwrap();
        let res = app.handle(Request::get("/openapi.json")).await;
        assert_eq!(res.headers["content-type"], "application/json");
        let document: serde_json::Value = res.body_json().unwrap();
        assert_eq!(document["info"]["title"], "Books");
        assert!(document["components"].get("securitySchemes").is_none());
        assert!(document["paths"]["/books"]["post"]
            .get("security")
            .is_none());
        // The routes themselves still work.
        assert_eq!(
            app.handle(Request::get("/books?q=rust")).await.body_text(),
            "[]"
        );
    }
}

// -------------------------------------------------------------- regressions

mod regressions {
    use super::*;
    use serde::Deserialize;
    use std::time::Duration;

    #[derive(Debug, Deserialize, Validate)]
    struct Ratio {
        #[validate(range(min = 0.0, max = 1.0))]
        ratio: f64,
    }

    #[test]
    fn a_range_refuses_values_that_cannot_be_compared() {
        assert!(Ratio { ratio: 0.5 }.validate().is_ok());
        assert!(Ratio { ratio: f64::NAN }.validate().is_err());
        assert!(Ratio {
            ratio: f64::INFINITY
        }
        .validate()
        .is_err());
        assert!(Ratio { ratio: -0.1 }.validate().is_err());
    }

    #[derive(Schema)]
    #[allow(dead_code)]
    struct Page<T> {
        #[serde(rename(serialize = "rows", deserialize = "items"))]
        items: Vec<T>,
        total: u64,
    }

    #[test]
    fn schemas_handle_generic_types_and_two_way_renames() {
        let mut components = rest_rs::openapi::Components::default();
        let reference = <Page<String> as Schema>::schema(&mut components);
        assert_eq!(reference["$ref"], "#/components/schemas/Page");
    }

    pub struct Flaky {
        attempts: std::sync::atomic::AtomicU32,
    }

    impl Flaky {
        #[retry(times = 3)]
        async fn countdown(&self, mut left: u32) -> Result<u32> {
            self.attempts
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            left -= 1;
            if left > 0 {
                return Err(Error::internal("not yet"));
            }
            Ok(left)
        }
    }

    #[tokio::test]
    async fn retried_methods_may_take_mutable_arguments() {
        let flaky = Flaky {
            attempts: Default::default(),
        };
        // Every attempt starts from the original argument.
        assert!(flaky.countdown(2).await.is_err());
        assert_eq!(flaky.attempts.load(std::sync::atomic::Ordering::SeqCst), 3);
        assert_eq!(flaky.countdown(1).await.unwrap(), 0);
    }

    // ---- `Result` under another name

    type ApiResult<T> = std::result::Result<T, Error>;

    struct Tally(Arc<std::sync::atomic::AtomicU32>);

    impl Aspect for Tally {
        async fn around<T, F>(&self, point: JoinPoint<T>, call: F) -> T
        where
            F: std::future::Future<Output = T> + Send,
            T: Send,
        {
            let output = call.await;
            if point.failed(&output) {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            output
        }
    }

    struct Aliased {
        failures: Arc<std::sync::atomic::AtomicU32>,
        attempts: std::sync::atomic::AtomicU32,
    }

    impl Aliased {
        #[around(Tally(self.failures.clone()))]
        async fn fails(&self) -> ApiResult<u32> {
            Err(Error::conflict("no"))
        }

        #[around(Tally(self.failures.clone()))]
        async fn plain(&self) -> u32 {
            1
        }

        #[retry(times = 3)]
        async fn flaky(&self) -> ApiResult<u32> {
            match self
                .attempts
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            {
                0 | 1 => Err(Error::unavailable("try again")),
                attempt => Ok(attempt),
            }
        }
    }

    #[tokio::test]
    async fn aspects_and_retry_see_through_result_aliases() {
        let failures = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let service = Aliased {
            failures: failures.clone(),
            attempts: Default::default(),
        };
        assert!(service.fails().await.is_err());
        assert_eq!(service.plain().await, 1);
        assert_eq!(
            failures.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "an `Err` behind an alias is a failure; a plain value is not"
        );
        assert_eq!(service.flaky().await.unwrap(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn scheduler_shutdown_does_not_wait_forever_for_a_stuck_job() {
        use rest_rs::schedule::Scheduler;
        let scheduler = Scheduler::new();
        scheduler.every("stuck", Duration::from_secs(1), || async {
            std::future::pending::<()>().await;
            Ok::<_, String>(())
        });
        tokio::time::sleep(Duration::from_secs(2)).await;
        tokio::time::timeout(
            Duration::from_secs(60),
            scheduler.shutdown_within(Duration::from_secs(5)),
        )
        .await
        .expect("shutdown must give up on a job that never finishes");
    }

    #[test]
    fn schema_fields_that_may_be_absent_are_not_required() {
        #[derive(serde::Serialize, serde::Deserialize, Schema)]
        struct Profile {
            name: String,
            #[serde(skip_serializing_if = "Option::is_none")]
            nickname: Option<String>,
            #[serde(default, skip_deserializing)]
            created_by: String,
        }
        let mut components = rest_rs::openapi::Components::default();
        let _ = Profile::schema(&mut components);
        let document = format!("{components:?}");
        assert!(
            document.contains("\"required\": Array [String(\"name\")]"),
            "{document}"
        );
    }
}

mod more_rules {
    use rest_rs::prelude::*;
    use serde::Deserialize;

    #[derive(Debug, Deserialize, Validate, Schema)]
    struct Bookmark {
        #[validate(url)]
        url: String,
        #[validate(length(max = 3), each(not_blank, length(max = 5)))]
        tags: Vec<String>,
        #[validate(each(url))]
        mirrors: Option<Vec<String>>,
    }

    fn errors(bookmark: &Bookmark) -> String {
        match bookmark.validate() {
            Ok(()) => String::new(),
            Err(errors) => format!("{errors:?}"),
        }
    }

    #[test]
    fn urls_and_list_elements_are_checked() {
        let good = Bookmark {
            url: "https://example.com:8443/a?b=c#d".into(),
            tags: vec!["rust".into(), "web".into()],
            mirrors: Some(vec!["http://[::1]:3000/".into()]),
        };
        assert_eq!(errors(&good), "");

        for bad in [
            "example.com",
            "ftp://example.com",
            "https://",
            "https://a b.com",
            "javascript:alert(1)",
            "https://exa mple.com/",
        ] {
            let bookmark = Bookmark {
                url: bad.into(),
                tags: vec![],
                mirrors: None,
            };
            assert!(errors(&bookmark).contains("url"), "`{bad}` passed");
        }

        // Each element is reported by its position.
        let bookmark = Bookmark {
            url: "https://example.com".into(),
            tags: vec!["ok".into(), " ".into(), "far-too-long".into()],
            mirrors: Some(vec!["https://ok.example".into(), "nope".into()]),
        };
        let report = errors(&bookmark);
        for field in ["tags.1", "tags.2", "mirrors.1"] {
            assert!(report.contains(field), "{field} missing from {report}");
        }
        assert!(
            !report.contains("tags.0") && !report.contains("mirrors.0"),
            "{report}"
        );
    }

    #[test]
    fn a_url_field_is_documented_as_one() {
        let mut components = rest_rs::openapi::Components::default();
        let _ = Bookmark::schema(&mut components);
        let document = format!("{components:?}");
        assert!(
            document.contains("\"format\": String(\"uri\")"),
            "{document}"
        );
    }
}

mod audit_three {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    use rest_rs::prelude::*;
    use serde::Deserialize;

    #[derive(Debug, Deserialize, Validate)]
    #[serde(rename_all = "camelCase")]
    struct Renamed {
        #[validate(length(min = 2))]
        user_name: String,
        #[serde(rename = "type")]
        #[validate(not_blank)]
        r#type: String,
        #[validate(email)]
        contact_email: String,
        #[validate(nested, length(max = 1))]
        by_region: HashMap<String, Box<Inner>>,
    }

    #[derive(Debug, Deserialize, Validate)]
    struct Inner {
        #[validate(range(min = 0.0, max = 1.0))]
        ratio: f64,
    }

    #[test]
    fn validation_errors_use_the_names_the_client_sent() {
        let input = Renamed {
            user_name: "a".into(),
            r#type: " ".into(),
            contact_email: "a@b,c.d".into(),
            by_region: HashMap::from([("eu".to_owned(), Box::new(Inner { ratio: 2.0 }))]),
        };
        let report = format!("{:?}", input.validate().unwrap_err());
        for field in [
            "\"userName\"",
            "\"type\"",
            "\"contactEmail\"",
            "byRegion.eu.ratio",
        ] {
            assert!(report.contains(field), "{field} missing from {report}");
        }
        assert!(
            !report.contains("user_name") && !report.contains("r#"),
            "{report}"
        );
    }

    #[test]
    fn email_refuses_characters_that_split_a_mail_header() {
        use rest_rs::validation::rules::email;
        for bad in [
            "\0@a.b",
            "a@b,c.d",
            "a;b@c.d",
            "<x>@y.z",
            "a\u{200b}@b.c",
            "a@-.-",
            "a@b",
        ] {
            assert!(email(bad).is_some(), "{bad:?} passed");
        }
        for good in [
            "a@b.c",
            "first.last+tag@sub.example.co.kr",
            "한글@example.com",
        ] {
            assert!(email(good).is_none(), "{good:?} refused");
        }
    }

    // --- overrides nothing asks for ---------------------------------

    trait Repo: Send + Sync {
        fn name(&self) -> &'static str;
    }

    static STARTED: AtomicU32 = AtomicU32::new(0);

    struct RealRepo;

    #[injectable]
    impl RealRepo {
        // A `Result` alias: the type decides, not its name.
        fn new() -> Fallible<Self> {
            Ok(Self)
        }
    }

    type Fallible<T> = std::result::Result<T, Error>;

    impl Repo for RealRepo {
        fn name(&self) -> &'static str {
            "real"
        }
    }

    impl Lifecycle for RealRepo {
        async fn on_start(&self) -> Result<()> {
            STARTED.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    struct FakeRepo;

    impl Repo for FakeRepo {
        fn name(&self) -> &'static str {
            "fake"
        }
    }

    #[injectable]
    struct Names {
        repo: Arc<dyn Repo>,
    }

    #[controller("/names")]
    impl Names {
        #[get("/")]
        async fn name(&self) -> &'static str {
            self.repo.name()
        }

        #[cfg(any())]
        #[get("/never")]
        async fn never_compiled(&self) -> &'static str {
            "unreachable"
        }
    }

    // A bound implementation may have lifecycle hooks.
    #[module(binds(dyn Repo => RealRepo), controllers(Names), lifecycle(RealRepo))]
    struct NamesModule;

    #[tokio::test]
    async fn an_override_nothing_asks_for_is_an_error() {
        // `T` is inferred as `FakeRepo`, which nothing injects.
        let result = Application::builder::<NamesModule>()
            .override_with(Arc::new(FakeRepo))
            .create()
            .await;
        let message = result.err().expect("the mistake is reported").to_string();
        assert!(
            message.contains("FakeRepo") && message.contains("dyn Trait"),
            "{message}"
        );

        let before = STARTED.load(Ordering::SeqCst);
        let app = Application::builder::<NamesModule>()
            .override_with::<dyn Repo>(Arc::new(FakeRepo))
            .create()
            .await
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(app.handle(Request::get("/names")).await.body_text(), "fake");
        assert_eq!(
            STARTED.load(Ordering::SeqCst),
            before,
            "the real one never started"
        );
        assert_eq!(
            app.handle(Request::get("/names/never")).await.status,
            StatusCode::NOT_FOUND
        );

        let app = Application::create::<NamesModule>()
            .await
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(app.handle(Request::get("/names")).await.body_text(), "real");
        assert_eq!(STARTED.load(Ordering::SeqCst), before + 1);
    }

    // --- conflicting routes are found by `create` --------------------

    #[injectable]
    struct Twice {}

    #[controller("/twice")]
    impl Twice {
        #[get("/{id}")]
        async fn by_id(&self, #[param("id")] _id: String) {}

        #[get("/{name}")]
        async fn by_name(&self, #[param("name")] _name: String) {}
    }

    #[module(controllers(Twice))]
    struct TwiceModule;

    #[tokio::test]
    async fn conflicting_routes_fail_at_create() {
        let message = Application::create::<TwiceModule>()
            .await
            .err()
            .expect("the conflict is reported")
            .to_string();
        assert!(message.contains("/twice/{name}"), "{message}");
    }
}

mod shipping {
    use rest_rs::openapi::Info;
    use rest_rs::prelude::*;
    use serde::Serialize;
    use serde_json::Value;

    #[derive(Clone)]
    struct Caller {
        roles: Vec<&'static str>,
    }

    #[injectable]
    struct SignIn {}

    impl Guard for SignIn {
        async fn check(&self, req: &mut Request) -> Result<()> {
            let roles = match req.header("x-roles") {
                Some(roles) => roles.split(',').map(|role| match role {
                    "admin" => "admin",
                    "editor" => "editor",
                    _ => "reader",
                }),
                None => return Err(Error::unauthorized("sign in")),
            };
            let roles = roles.collect();
            req.insert(Caller { roles });
            Ok(())
        }
    }

    /// A guard with arguments: written in place, not injected.
    struct Roles(&'static [&'static str]);

    impl Roles {
        fn any(roles: &'static [&'static str]) -> Self {
            Self(roles)
        }
    }

    impl Guard for Roles {
        async fn check(&self, req: &mut Request) -> Result<()> {
            let caller = req.require::<Caller>()?;
            if self.0.iter().any(|role| caller.roles.contains(role)) {
                Ok(())
            } else {
                Err(Error::forbidden("not allowed"))
            }
        }
    }

    #[derive(Serialize, Schema)]
    struct Article {
        id: u32,
    }

    #[injectable]
    struct Articles {}

    #[controller("/articles", tag = "Articles", guard(SignIn))]
    impl Articles {
        /// List articles.
        #[get("/")]
        async fn list(&self, #[query(validate)] page: PageQuery) -> Json<Page<Article>> {
            let all: Vec<u32> = (1..=45).collect();
            let items = all
                .into_iter()
                .skip(page.offset() as usize)
                .take(page.limit() as usize)
                .map(|id| Article { id })
                .collect();
            Json(Page::new(items, &page, 45))
        }

        #[delete("/{id}")]
        #[guard(Roles::any(&["admin", "editor"]))]
        async fn remove(&self, #[param] id: u32) -> Result<()> {
            let _ = id;
            Ok(())
        }

        #[get("/internal")]
        #[guard(Roles(&["admin"]))]
        #[hidden]
        async fn internal(&self) -> &'static str {
            "internal"
        }
    }

    #[module(providers(SignIn), controllers(Articles))]
    struct ArticleModule;

    #[tokio::test]
    async fn guards_take_arguments() {
        let app = Application::create::<ArticleModule>()
            .await
            .unwrap()
            .build()
            .unwrap();
        let call = |method: Method, path: &'static str, roles: Option<&'static str>| {
            let app = &app;
            async move {
                let mut req = Request::new(method, path);
                if let Some(roles) = roles {
                    req = req.with_header("x-roles", roles);
                }
                app.handle(req).await.status
            }
        };
        assert_eq!(
            call(Method::DELETE, "/articles/1", None).await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(Method::DELETE, "/articles/1", Some("reader")).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(Method::DELETE, "/articles/1", Some("editor")).await,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            call(Method::GET, "/articles/internal", Some("editor")).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(Method::GET, "/articles/internal", Some("reader,admin")).await,
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn lists_are_paged() {
        let app = Application::create::<ArticleModule>()
            .await
            .unwrap()
            .build()
            .unwrap();
        let get =
            |path: &'static str| app.handle(Request::get(path).with_header("x-roles", "reader"));

        let first: Value = get("/articles").await.body_json().unwrap();
        assert_eq!(first["items"].as_array().unwrap().len(), 20);
        assert_eq!(
            (
                first["page"].as_u64(),
                first["total"].as_u64(),
                first["total_pages"].as_u64()
            ),
            (Some(1), Some(45), Some(3))
        );

        let last: Value = get("/articles?page=3&per_page=20")
            .await
            .body_json()
            .unwrap();
        assert_eq!(last["items"].as_array().unwrap().len(), 5);
        assert_eq!(last["items"][0]["id"], 41);

        for refused in [
            "/articles?page=0",
            "/articles?per_page=0",
            "/articles?per_page=101",
        ] {
            assert_eq!(
                get(refused).await.status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{refused}"
            );
        }
        assert_eq!(
            get("/articles?page=x").await.status,
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn the_document_names_the_tag_the_failures_and_hides_what_is_hidden() {
        let app = Application::create::<ArticleModule>().await.unwrap();
        let document = app.openapi_document(&Info::new("Articles", "1.0.0"));
        let paths = &document["paths"];
        assert!(paths.get("/articles/internal").is_none(), "{paths}");

        let list = &paths["/articles"]["get"];
        assert_eq!(list["tags"], serde_json::json!(["Articles"]));
        assert_eq!(list["operationId"], "Articles_list");
        let responses = list["responses"].as_object().unwrap();
        for status in ["200", "400", "401", "403", "422", "default"] {
            assert!(
                responses.contains_key(status),
                "{status} missing: {responses:?}"
            );
        }
        let items =
            &responses["200"]["content"]["application/json"]["schema"]["properties"]["items"];
        assert_eq!(items["type"], "array");
        let names: Vec<&str> = list["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap())
            .collect();
        assert!(
            names.contains(&"page") && names.contains(&"per_page"),
            "{names:?}"
        );

        let remove = paths["/articles/{id}"]["delete"]["responses"]
            .as_object()
            .unwrap();
        assert!(
            remove.contains_key("403") && !remove.contains_key("422"),
            "{remove:?}"
        );
    }
}

mod caching {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use rest_rs::cache::{Cache, CacheStore, MemoryCache};
    use rest_rs::prelude::*;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    struct Product {
        id: u64,
        name: String,
    }

    #[injectable]
    struct Catalogue {
        cache: Arc<Cache>,
    }

    static LOADS: AtomicU32 = AtomicU32::new(0);

    impl Catalogue {
        async fn find(&self, id: u64) -> Result<Product> {
            self.cache
                .get_or_load(
                    &format!("product:{id}"),
                    Duration::from_secs(60),
                    || async move {
                        LOADS.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        if id == 0 {
                            return Err(Error::not_found("no such product"));
                        }
                        Ok(Product {
                            id,
                            name: format!("product {id}"),
                        })
                    },
                )
                .await
        }
    }

    #[module(providers(Cache, Catalogue), binds(dyn CacheStore => MemoryCache))]
    struct CatalogueModule;

    #[tokio::test]
    async fn values_are_loaded_once_and_errors_are_not_cached() {
        let mut app = Application::create::<CatalogueModule>().await.unwrap();
        let catalogue = app.provider::<CatalogueModule, Catalogue>().await.unwrap();

        // Twenty requests miss together: one of them loads.
        let before = LOADS.load(Ordering::SeqCst);
        let all = futures_util::future::join_all((0..20).map(|_| catalogue.find(7))).await;
        assert!(all
            .iter()
            .all(|found| found.as_ref().unwrap().name == "product 7"));
        assert_eq!(LOADS.load(Ordering::SeqCst), before + 1);
        catalogue.find(7).await.unwrap();
        assert_eq!(LOADS.load(Ordering::SeqCst), before + 1);

        // A failure is returned, and tried again next time.
        assert_eq!(
            catalogue.find(0).await.unwrap_err().status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            catalogue.find(0).await.unwrap_err().status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(LOADS.load(Ordering::SeqCst), before + 3);

        // Deleting sends the next request back to the source.
        catalogue.cache.delete("product:7").await.unwrap();
        catalogue.find(7).await.unwrap();
        assert_eq!(LOADS.load(Ordering::SeqCst), before + 4);
    }

    #[tokio::test(start_paused = true)]
    async fn values_expire_and_the_memory_store_stays_bounded() {
        let cache = Cache::new(Arc::new(MemoryCache::with_max_entries(100)));
        cache
            .set("a", &1u32, Duration::from_secs(10))
            .await
            .unwrap();
        assert_eq!(cache.get::<u32>("a").await.unwrap(), Some(1));
        // A value of another shape is a miss, not an error.
        assert_eq!(cache.get::<Vec<String>>("a").await.unwrap(), None);
        tokio::time::advance(Duration::from_secs(11)).await;
        assert_eq!(cache.get::<u32>("a").await.unwrap(), None);

        let store = MemoryCache::with_max_entries(100);
        for i in 0..1000u64 {
            store
                .set(&format!("k{i}"), "v".into(), Duration::from_secs(i + 1))
                .await
                .unwrap();
        }
        let mut kept = 0;
        for i in 0..1000 {
            kept += usize::from(store.get(&format!("k{i}")).await.unwrap().is_some());
        }
        assert!(kept <= 100, "{kept}");
        // The newest (latest to expire) survive.
        assert!(store.get("k999").await.unwrap().is_some());
        // Never-expiring values do not overflow.
        store
            .set("forever", "v".into(), Duration::MAX)
            .await
            .unwrap();
        assert!(store.get("forever").await.unwrap().is_some());
    }

    /// A store that is down: the cache steps aside.
    struct Down;

    #[async_trait]
    impl CacheStore for Down {
        async fn get(&self, _: &str) -> Result<Option<String>> {
            Err(Error::internal("redis is down"))
        }
        async fn set(&self, _: &str, _: String, _: Duration) -> Result<()> {
            Err(Error::internal("redis is down"))
        }
        async fn delete(&self, _: &str) -> Result<()> {
            Err(Error::internal("redis is down"))
        }
    }

    #[tokio::test]
    async fn a_failing_store_does_not_fail_the_request() {
        let cache = Cache::new(Arc::new(Down));
        let value = cache
            .get_or_load("k", Duration::from_secs(1), || async {
                Ok::<_, Error>(42u32)
            })
            .await
            .unwrap();
        assert_eq!(value, 42);
    }
}
