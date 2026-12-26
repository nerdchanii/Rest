//! Startup behaviour: sharing, ordering, and the failures that are reported at boot.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use rest_rs::prelude::*;

static CONFIGS_BUILT: AtomicUsize = AtomicUsize::new(0);

pub struct Config {
    greeting: String,
}

#[injectable]
impl Config {
    async fn new() -> Result<Self> {
        CONFIGS_BUILT.fetch_add(1, Ordering::SeqCst);
        Ok(Self {
            greeting: "hi".into(),
        })
    }
}

#[module(providers(Config), exports(Config))]
pub struct ConfigModule;

#[injectable]
pub struct Greeter {
    config: Arc<Config>,
}

#[injectable]
pub struct GreetController {
    greeter: Arc<Greeter>,
    config: Arc<Config>,
}

#[controller("/greet")]
impl GreetController {
    #[get("/{name}")]
    async fn greet(&self, #[param] name: String) -> String {
        assert!(
            Arc::ptr_eq(&self.config, &self.greeter.config),
            "providers are singletons"
        );
        format!("{}, {name}", self.greeter.config.greeting)
    }

    #[get("/raw/{*rest}")]
    async fn raw(&self, req: Request) -> Result<String> {
        req.param("rest")
    }
}

#[module(imports(ConfigModule::{Config}), providers(Greeter), controllers(GreetController))]
pub struct GreetModule;

// ConfigModule is reachable twice; it must still be registered once.
#[module(imports(ConfigModule, GreetModule))]
pub struct AppModule;

#[tokio::test]
async fn providers_are_shared_singletons() {
    let app = Application::create::<AppModule>()
        .await
        .unwrap()
        .build()
        .unwrap();
    let res = app.handle(Request::get("/greet/ada%20l")).await;
    assert_eq!(res.body_text(), "hi, ada l");
    let res = app.handle(Request::get("/greet/raw/a/b")).await;
    assert_eq!(res.body_text(), "a/b");
    assert_eq!(CONFIGS_BUILT.load(Ordering::SeqCst), 1);
}

#[injectable]
pub struct Chicken {
    _egg: Arc<Egg>,
}

#[injectable]
pub struct Egg {
    _chicken: Arc<Chicken>,
}

#[module(providers(Chicken, Egg))]
pub struct CycleModule;

#[tokio::test]
async fn dependency_cycle_fails_at_startup_with_the_path() {
    let error = Application::create::<CycleModule>()
        .await
        .err()
        .expect("cycle must be rejected");
    let text = format!("{error:?}");
    assert!(text.contains("dependency cycle"), "{text}");
    assert!(text.contains("Chicken") && text.contains("Egg"), "{text}");
}

pub struct Broken;

#[injectable]
impl Broken {
    fn new() -> Result<Self, std::num::ParseIntError> {
        "not a number".parse::<u32>().map(|_| Self)
    }
}

#[module(providers(Broken))]
pub struct BrokenModule;

#[tokio::test]
async fn failing_constructor_fails_at_startup() {
    let error = Application::create::<BrokenModule>()
        .await
        .err()
        .expect("constructor error must surface");
    assert!(
        format!("{error:?}").contains("failed to build"),
        "{error:?}"
    );
}

#[injectable]
pub struct DuplicateController;

#[controller("/same")]
impl DuplicateController {
    #[get("/{a}")]
    async fn one(&self, #[param] a: String) -> String {
        a
    }

    #[get("/{b}")]
    async fn two(&self, #[param] b: String) -> String {
        b
    }
}

#[module(controllers(DuplicateController))]
pub struct DuplicateModule;

#[tokio::test]
async fn conflicting_routes_fail_at_startup() {
    // Found by `create`, so a test that only boots the application sees it.
    let error = Application::create::<DuplicateModule>()
        .await
        .err()
        .expect("conflict");
    assert!(format!("{error:?}").contains("invalid route"), "{error:?}");
}

#[tokio::test]
async fn handler_panic_becomes_a_500() {
    let app = rest_rs::Router::new()
        .get("/boom", |_req: Request| async {
            if true {
                panic!("boom");
            }
            "unreachable"
        })
        .build()
        .unwrap();
    let res = app.handle(Request::get("/boom")).await;
    assert_eq!(res.status, StatusCode::INTERNAL_SERVER_ERROR);
}

#[injectable]
pub struct Migrations;

impl Lifecycle for Migrations {
    async fn on_start(&self) -> Result<()> {
        Err(Error::internal("migration 7 failed"))
    }
}

#[module(providers(Migrations), lifecycle(Migrations))]
pub struct MigrationsModule;

#[tokio::test]
async fn failing_on_start_fails_at_startup() {
    let error = Application::create::<MigrationsModule>()
        .await
        .err()
        .expect("on_start error must surface");
    let text = format!("{error:?}");
    assert!(
        text.contains("`on_start` of") && text.contains("migration 7 failed"),
        "{text}"
    );
}

/// Binding a trait to a type imported from another module must hand out
/// that module's instance, not build a second one.
mod bound_imports {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    use rest_rs::prelude::*;

    static BUILT: AtomicU32 = AtomicU32::new(0);

    pub trait Settings: Send + Sync {
        fn id(&self) -> u32;
    }

    pub struct Config {
        id: u32,
    }

    #[injectable]
    impl Config {
        fn new() -> Self {
            Self {
                id: BUILT.fetch_add(1, Ordering::SeqCst),
            }
        }
    }

    impl Settings for Config {
        fn id(&self) -> u32 {
            self.id
        }
    }

    #[module(providers(Config), exports(Config))]
    pub struct ConfigModule;

    #[injectable]
    pub struct Consumer {
        config: Arc<Config>,
        settings: Arc<dyn Settings>,
    }

    #[module(
        imports(ConfigModule::{Config}),
        providers(Consumer),
        binds(dyn Settings => Config),
    )]
    pub struct AppModule;

    #[tokio::test]
    async fn a_trait_bound_to_an_imported_type_shares_its_instance() {
        let mut app = Application::create::<AppModule>().await.unwrap();
        let consumer = app.provider::<AppModule, Consumer>().await.unwrap();
        assert_eq!(BUILT.load(Ordering::SeqCst), 1, "the config was built once");
        assert_eq!(consumer.config.id, consumer.settings.id());
    }
}
