//! An OpenAPI 3.1 description generated from the controllers.
//!
//! ```ignore
//! use rest_rs::openapi::Info;
//!
//! Application::create::<AppModule>()
//!     .await?
//!     .openapi("/openapi.json", Info::new("Todo API", "1.0.0").bearer_auth())
//!     .listen("0.0.0.0:3000")
//!     .await
//! ```
//!
//! Routes, path parameters, headers and cookies are always described.
//! Request bodies, query strings and responses are described when their
//! type implements [`Schema`] — add `#[derive(Schema)]` to your DTOs.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use serde_json::{json, Map, Value};

/// A type that can describe its JSON shape as a JSON Schema.
///
/// Derive it for structs with named fields and for enums whose variants
/// carry no data; implement it by hand for anything else.
///
/// ```
/// use rest_rs::Schema;
///
/// #[derive(Schema)]
/// pub struct CreateTodo {
///     /// What needs doing.
///     pub title: String,
///     pub due: Option<String>,
/// }
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` has no OpenAPI schema",
    note = "add `#[derive(Schema)]` to `{Self}`"
)]
pub trait Schema {
    fn schema() -> Value;
}

macro_rules! primitive {
    ($($ty:ty => $schema:tt),* $(,)?) => {
        $(impl Schema for $ty {
            fn schema() -> Value {
                json!($schema)
            }
        })*
    };
}

primitive! {
    bool => { "type": "boolean" },
    String => { "type": "string" },
    str => { "type": "string" },
    char => { "type": "string", "minLength": 1, "maxLength": 1 },
    f32 => { "type": "number", "format": "float" },
    f64 => { "type": "number", "format": "double" },
    i8 => { "type": "integer" },
    i16 => { "type": "integer" },
    i32 => { "type": "integer", "format": "int32" },
    i64 => { "type": "integer", "format": "int64" },
    isize => { "type": "integer" },
    u8 => { "type": "integer", "minimum": 0 },
    u16 => { "type": "integer", "minimum": 0 },
    u32 => { "type": "integer", "minimum": 0 },
    u64 => { "type": "integer", "minimum": 0 },
    usize => { "type": "integer", "minimum": 0 },
    Value => {},
}

impl<T: Schema + ?Sized> Schema for &T {
    fn schema() -> Value {
        T::schema()
    }
}

impl<T: Schema + ?Sized> Schema for Box<T> {
    fn schema() -> Value {
        T::schema()
    }
}

impl<T: Schema + ?Sized> Schema for Arc<T> {
    fn schema() -> Value {
        T::schema()
    }
}

/// An optional value has the schema of its content; "may be absent" is
/// expressed by the field not being `required`.
impl<T: Schema> Schema for Option<T> {
    fn schema() -> Value {
        T::schema()
    }
}

impl<T: Schema> Schema for Vec<T> {
    fn schema() -> Value {
        json!({ "type": "array", "items": T::schema() })
    }
}

impl<T: Schema> Schema for [T] {
    fn schema() -> Value {
        json!({ "type": "array", "items": T::schema() })
    }
}

impl<T: Schema> Schema for HashMap<String, T> {
    fn schema() -> Value {
        json!({ "type": "object", "additionalProperties": T::schema() })
    }
}

impl<T: Schema> Schema for BTreeMap<String, T> {
    fn schema() -> Value {
        json!({ "type": "object", "additionalProperties": T::schema() })
    }
}

/// The title and options of the generated document.
#[derive(Debug, Clone)]
pub struct Info {
    title: String,
    version: String,
    description: Option<String>,
    bearer_auth: bool,
}

impl Info {
    pub fn new(title: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            version: version.into(),
            description: None,
            bearer_auth: false,
        }
    }

    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Declare that guarded routes take `authorization: Bearer <token>`.
    /// Routes with a guard are then marked as requiring it.
    pub fn bearer_auth(mut self) -> Self {
        self.bearer_auth = true;
        self
    }
}

/// One route, as recorded by `#[controller]`.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct Operation {
    pub method: &'static str,
    pub path: &'static str,
    pub id: &'static str,
    pub tag: &'static str,
    /// The handler's doc comment.
    pub docs: &'static str,
    pub parameters: Vec<Parameter>,
    /// The schema of the `#[query]` struct.
    pub query: Option<Value>,
    pub body: Option<Value>,
    pub response: Option<Value>,
    pub guarded: bool,
}

#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct Parameter {
    pub name: &'static str,
    /// `path`, `header` or `cookie`.
    pub location: &'static str,
    pub required: bool,
    pub schema: Option<Value>,
}

/// The standard error body every failing route answers with.
fn error_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "status": { "type": "integer" },
            "error": { "type": "string" },
            "message": { "type": "string" },
            "details": {}
        },
        "required": ["status", "error", "message"]
    })
}

/// `/files/{*path}` is `/files/{path}` in OpenAPI.
fn openapi_path(path: &str) -> String {
    path.replace("{*", "{")
}

pub(crate) fn document(info: &Info, operations: &[Operation]) -> Value {
    let mut paths: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for operation in operations {
        let (summary, description) = match operation.docs.split_once("\n\n") {
            Some((summary, rest)) => (summary, rest.trim()),
            None => (operation.docs, ""),
        };

        let mut parameters: Vec<Value> = operation
            .parameters
            .iter()
            .map(|parameter| {
                json!({
                    "name": parameter.name.trim_start_matches('*'),
                    "in": parameter.location,
                    "required": parameter.required,
                    "schema": parameter.schema.clone().unwrap_or_else(|| json!({ "type": "string" })),
                })
            })
            .collect();
        // Each property of the query struct is one query parameter.
        if let Some(query) = &operation.query {
            let required: Vec<&str> = query["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            for (name, schema) in query["properties"].as_object().into_iter().flatten() {
                parameters.push(json!({
                    "name": name,
                    "in": "query",
                    "required": required.contains(&name.as_str()),
                    "schema": schema,
                }));
            }
        }

        let success = match &operation.response {
            Some(schema) => json!({
                "description": "Success",
                "content": { "application/json": { "schema": schema } }
            }),
            None => json!({ "description": "Success" }),
        };
        let mut entry = json!({
            "operationId": format!("{}_{}", operation.tag, operation.id),
            "tags": [operation.tag],
            "parameters": parameters,
            "responses": {
                "200": success,
                "default": {
                    "description": "Error",
                    "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                }
            }
        });
        if !summary.is_empty() {
            entry["summary"] = summary.replace('\n', " ").into();
        }
        if !description.is_empty() {
            entry["description"] = description.into();
        }
        if let Some(body) = &operation.body {
            entry["requestBody"] = json!({
                "required": true,
                "content": { "application/json": { "schema": body } }
            });
        }
        if operation.guarded && info.bearer_auth {
            entry["security"] = json!([{ "bearerAuth": [] }]);
        }
        paths
            .entry(openapi_path(operation.path))
            .or_default()
            .insert(operation.method.to_ascii_lowercase(), entry);
    }

    let mut components = json!({ "schemas": { "Error": error_schema() } });
    if info.bearer_auth {
        components["securitySchemes"] =
            json!({ "bearerAuth": { "type": "http", "scheme": "bearer" } });
    }
    let mut document = json!({
        "openapi": "3.1.0",
        "info": { "title": info.title, "version": info.version },
        "paths": paths,
        "components": components,
    });
    if let Some(description) = &info.description {
        document["info"]["description"] = description.as_str().into();
    }
    document
}

/// Finds the schema of a type if it has one, without requiring it.
#[doc(hidden)]
pub mod __private {
    use std::marker::PhantomData;

    use serde_json::Value;

    use super::Schema;

    pub struct Probe<T: ?Sized>(PhantomData<T>);

    impl<T: ?Sized> Probe<T> {
        #[allow(clippy::new_without_default)]
        pub fn new() -> Self {
            Self(PhantomData)
        }
    }

    /// Chosen when `T: Schema`: inherent methods win over trait methods.
    impl<T: Schema + ?Sized> Probe<T> {
        pub fn schema(&self) -> Option<Value> {
            Some(T::schema())
        }
    }

    /// The fallback for every other type.
    pub trait NoSchema {
        fn schema(&self) -> Option<Value> {
            None
        }
    }

    impl<T: ?Sized> NoSchema for Probe<T> {}
}
