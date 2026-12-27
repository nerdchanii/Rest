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
//!
//! `Application::swagger_ui` adds a page
//! to browse the document.

#![forbid(unsafe_code)]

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
    /// The JSON Schema of this type.
    ///
    /// Types with a name register themselves in `components` and return a
    /// `$ref` to it; simple types return their schema directly and ignore
    /// the argument.
    fn schema(components: &mut Components) -> Value;
}

/// The named schemas of a document: its `components.schemas`.
#[derive(Debug, Default)]
pub struct Components {
    schemas: BTreeMap<String, Value>,
    /// Rust type name → the name it is registered under.
    names: HashMap<&'static str, String>,
}

impl Components {
    /// Register the schema of the type `T` under `name` and return a
    /// reference to it. `build` runs only the first time `T` is seen, so
    /// types that contain themselves are fine.
    ///
    /// Two different types with the same name get distinct entries
    /// (`User`, `User2`).
    pub fn named<T: ?Sized>(
        &mut self,
        name: &str,
        build: impl FnOnce(&mut Self) -> Value,
    ) -> Value {
        let key = std::any::type_name::<T>();
        if let Some(existing) = self.names.get(key) {
            return reference(existing);
        }
        let mut unique = name.to_owned();
        let mut suffix = 2;
        while self.schemas.contains_key(&unique) {
            unique = format!("{name}{suffix}");
            suffix += 1;
        }
        self.names.insert(key, unique.clone());
        // Reserve the name before building: a recursive type refers to itself.
        self.schemas.insert(unique.clone(), Value::Null);
        let schema = build(self);
        self.schemas.insert(unique.clone(), schema);
        reference(&unique)
    }

    /// Follow a `$ref` produced by [`Components::named`]; other schemas are
    /// returned as they are.
    fn resolve<'a>(&'a self, schema: &'a Value) -> &'a Value {
        schema["$ref"]
            .as_str()
            .and_then(|path| path.strip_prefix("#/components/schemas/"))
            .and_then(|name| self.schemas.get(name))
            .unwrap_or(schema)
    }
}

fn reference(name: &str) -> Value {
    json!({ "$ref": format!("#/components/schemas/{name}") })
}

macro_rules! primitive {
    ($($ty:ty => $schema:tt),* $(,)?) => {
        $(impl Schema for $ty {
            fn schema(_components: &mut Components) -> Value {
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
    fn schema(components: &mut Components) -> Value {
        T::schema(components)
    }
}

impl<T: Schema + ?Sized> Schema for Box<T> {
    fn schema(components: &mut Components) -> Value {
        T::schema(components)
    }
}

impl<T: Schema + ?Sized> Schema for Arc<T> {
    fn schema(components: &mut Components) -> Value {
        T::schema(components)
    }
}

/// An optional value is its content or `null` (what `None` serializes
/// to); "may be absent" is expressed by the field not being `required`.
impl<T: Schema> Schema for Option<T> {
    fn schema(components: &mut Components) -> Value {
        let mut inner = T::schema(components);
        // `"type": ["string", "null"]` where the content has a plain type,
        // `anyOf` around references and anything else.
        match inner.get("type").and_then(Value::as_str).map(str::to_owned) {
            Some(kind) => {
                inner["type"] = json!([kind, "null"]);
                inner
            }
            None => json!({ "anyOf": [inner, { "type": "null" }] }),
        }
    }
}

impl<T: Schema> Schema for Vec<T> {
    fn schema(components: &mut Components) -> Value {
        json!({ "type": "array", "items": T::schema(components) })
    }
}

impl<T: Schema> Schema for [T] {
    fn schema(components: &mut Components) -> Value {
        json!({ "type": "array", "items": T::schema(components) })
    }
}

impl<T: Schema> Schema for HashMap<String, T> {
    fn schema(components: &mut Components) -> Value {
        json!({ "type": "object", "additionalProperties": T::schema(components) })
    }
}

impl<T: Schema> Schema for BTreeMap<String, T> {
    fn schema(components: &mut Components) -> Value {
        json!({ "type": "object", "additionalProperties": T::schema(components) })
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
    /// The controller's type name.
    pub controller: &'static str,
    pub tag: &'static str,
    /// Whether a body or query is validated: such a route can answer `422`.
    pub validated: bool,
    /// Left out of the document: `#[hidden]`.
    pub hidden: bool,
    /// The handler's doc comment.
    pub docs: &'static str,
    pub parameters: Vec<Parameter>,
    /// The schema of the `#[query]` struct.
    pub query: Option<SchemaFn>,
    pub body: Option<SchemaFn>,
    pub response: Option<SchemaFn>,
    /// The status of a successful response, from `#[status(..)]`.
    pub status: u16,
    pub guarded: bool,
}

#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct Parameter {
    pub name: &'static str,
    /// `path`, `header` or `cookie`.
    pub location: &'static str,
    pub required: bool,
    pub schema: Option<SchemaFn>,
}

/// Builds the schema of one type.
#[doc(hidden)]
pub type SchemaFn = fn(&mut Components) -> Value;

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

/// The document that describes `operations`.
#[doc(hidden)]
pub fn document(info: &Info, operations: &[Operation]) -> Value {
    let mut components = Components::default();
    components
        .schemas
        .insert("Error".to_owned(), error_schema());

    let mut paths: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for operation in operations.iter().filter(|operation| !operation.hidden) {
        let (summary, description) = match operation.docs.split_once("\n\n") {
            Some((summary, rest)) => (summary, rest.trim()),
            None => (operation.docs, ""),
        };

        let mut parameters: Vec<Value> = operation
            .parameters
            .iter()
            .map(|parameter| {
                let schema = match parameter.schema {
                    Some(schema) => schema(&mut components),
                    None => json!({ "type": "string" }),
                };
                json!({
                    "name": parameter.name.trim_start_matches('*'),
                    "in": parameter.location,
                    "required": parameter.required,
                    "schema": not_null(schema),
                })
            })
            .collect();
        // Each property of the query struct is one query parameter.
        if let Some(query) = operation.query {
            let schema = query(&mut components);
            let query = components.resolve(&schema);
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
                    "schema": not_null(schema.clone()),
                }));
            }
        }

        let success = match operation.response {
            // `204 No Content` and `304 Not Modified` never carry a body.
            Some(schema) if !matches!(operation.status, 204 | 304) => json!({
                "description": "Success",
                "content": { "application/json": { "schema": schema(&mut components) } }
            }),
            _ => json!({ "description": "Success" }),
        };
        let mut responses = Map::new();
        responses.insert(operation.status.to_string(), success);
        // The failures this route can be expected to answer with; anything
        // else falls under `default`.
        let takes_input = !operation.parameters.is_empty()
            || operation.query.is_some()
            || operation.body.is_some();
        let failures = [
            (
                takes_input,
                "400",
                "The request could not be read: a malformed path, query, header or body",
            ),
            (operation.guarded, "401", "Not signed in"),
            (operation.guarded, "403", "Signed in, but not allowed"),
            (
                operation.validated,
                "422",
                "The input broke a validation rule; `details` lists the fields",
            ),
        ];
        for (_, status, description) in failures.iter().filter(|(applies, ..)| *applies) {
            responses.insert(
                (*status).to_owned(),
                json!({
                    "description": description,
                    "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                }),
            );
        }
        responses.insert(
            "default".to_owned(),
            json!({
                "description": "Error",
                "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
            }),
        );
        let mut entry = json!({
            "operationId": format!("{}_{}", operation.controller, operation.id),
            "tags": [operation.tag],
            "parameters": parameters,
            "responses": responses,
        });
        if !summary.is_empty() {
            entry["summary"] = summary.replace('\n', " ").into();
        }
        if !description.is_empty() {
            entry["description"] = description.into();
        }
        if let Some(body) = operation.body {
            entry["requestBody"] = json!({
                "required": true,
                "content": { "application/json": { "schema": body(&mut components) } }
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

    let mut components = json!({ "schemas": components.schemas });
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

/// A page that shows the document at `spec_path` with Swagger UI.
#[doc(hidden)]
pub fn swagger_ui(title: &str, spec_path: &str) -> String {
    let title = title.replace('&', "&amp;").replace('<', "&lt;");
    let spec = serde_json::to_string(spec_path)
        .unwrap_or_default()
        .replace('<', "\\u003c");
    format!(
        r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
<link rel="stylesheet" href="https://unpkg.com/swagger-ui-dist@5/swagger-ui.css">
</head>
<body>
<div id="swagger-ui"></div>
<script src="https://unpkg.com/swagger-ui-dist@5/swagger-ui-bundle.js" crossorigin></script>
<script>
window.ui = SwaggerUIBundle({{ url: {spec}, dom_id: "#swagger-ui" }});
</script>
</body>
</html>
"##
    )
}

/// Finds the schema of a type if it has one, without requiring it.
#[doc(hidden)]
pub mod __private {
    use std::marker::PhantomData;

    use serde_json::{json, Value};

    use super::{Schema, SchemaFn};

    /// The schema of a path parameter read from the `Request` directly.
    pub fn string_schema() -> Value {
        json!({ "type": "string" })
    }

    pub struct Probe<T: ?Sized>(PhantomData<T>);

    impl<T: ?Sized> Probe<T> {
        #[allow(clippy::new_without_default)]
        pub fn new() -> Self {
            Self(PhantomData)
        }
    }

    /// Chosen when `T: Schema`: inherent methods win over trait methods.
    impl<T: Schema + ?Sized> Probe<T> {
        pub fn schema(&self) -> Option<SchemaFn> {
            Some(T::schema)
        }
    }

    /// The fallback for every other type.
    pub trait NoSchema {
        fn schema(&self) -> Option<SchemaFn> {
            None
        }
    }

    impl<T: ?Sized> NoSchema for Probe<T> {}
}

/// A parameter is present or absent, never `null`: undo what `Option`
/// adds to a schema.
fn not_null(mut schema: Value) -> Value {
    let null = json!({ "type": "null" });
    if let Some(kinds) = schema.get("type").and_then(Value::as_array) {
        let kinds: Vec<&Value> = kinds.iter().filter(|kind| *kind != "null").collect();
        if let [only] = kinds[..] {
            schema["type"] = only.clone();
        }
    } else if let Some(options) = schema.get("anyOf").and_then(Value::as_array) {
        let options: Vec<&Value> = options.iter().filter(|option| **option != null).collect();
        if let [only] = options[..] {
            return only.clone();
        }
    }
    schema
}
