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
    if value % 2 == 0 {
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
