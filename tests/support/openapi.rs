//! A structural check of requests and response fixtures against the pinned Langfuse OpenAPI spec.
//!
//! Requests must use a declared operation, declared path and query parameters with the required ones present, and a
//! JSON body whose properties are declared with the required ones present. Response fixtures must carry every
//! required property. Values are checked for their JSON type and enumerated values; `null` is always accepted.

use std::fs;
use std::sync::OnceLock;

use serde_json::{Map, Number, Value};
use yaml_rust2::{Yaml, YamlLoader};

pub const SPEC: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/openapi/langfuse-4.92.0.yml"
);
pub const PROVENANCE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/openapi/PROVENANCE.md");

/// Responses the server sends with a status the spec documents under another one: `(method, path, sent, documented)`.
/// The generated `POST /api/public/scores` reference shows only `200`, while the endpoint answers `202` or `207`.
const UNDOCUMENTED_STATUSES: [(&str, &str, u16, u16); 2] = [
    ("POST", "/api/public/scores", 202, 200),
    ("POST", "/api/public/scores", 207, 200),
];

/// Checks a request to `url` (any base URL prefix is ignored) against the operation the spec declares for it.
pub fn check_request(method: &str, url: &str, body: &[u8]) -> Result<(), String> {
    let (path, query) = url_path(url).split_once('?').unwrap_or((url_path(url), ""));
    let (template, operation) = operation(method, path)?;
    let request = format!("{method} {template}");
    let parameters = parameters(template, operation);
    let declared = |name: &str, location: &str| {
        parameters
            .iter()
            .any(|parameter| parameter["name"] == name && parameter["in"] == location)
    };

    for name in template
        .split('/')
        .filter_map(|segment| segment.strip_prefix('{')?.strip_suffix('}'))
    {
        if !declared(name, "path") {
            return Err(format!("{request}: the path parameter {name} is not declared"));
        }
    }
    let names: Vec<&str> = query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| pair.split_once('=').map_or(pair, |(name, _)| name))
        .collect();
    if let Some(name) = names.iter().find(|name| !declared(name, "query")) {
        return Err(format!("{request}: the query parameter {name} is not declared"));
    }
    if let Some(parameter) = parameters.iter().find(|parameter| {
        parameter["in"] == "query"
            && parameter["required"] == true
            && !names.iter().any(|name| parameter["name"] == *name)
    }) {
        return Err(format!(
            "{request}: the required query parameter {} is missing",
            parameter["name"]
        ));
    }

    check_body(&request, operation, body)
}

/// Checks that the response fixture `body` fits the spec's schema for `method` `path`'s `status` response.
pub fn check_response(method: &str, path: &str, status: u16, body: &Value) -> Result<(), String> {
    let (template, operation) = operation(method, path)?;
    let documented = UNDOCUMENTED_STATUSES
        .iter()
        .find(|exception| exception.0 == method && exception.1 == template && exception.2 == status)
        .map_or(status, |exception| exception.3);
    let schema = operation["responses"][documented.to_string()]["content"]["application/json"]
        .get("schema")
        .ok_or_else(|| format!("{method} {template}: the spec declares no JSON {status} response"))?;
    check(
        schema,
        body,
        &format!("{method} {template} {status} response"),
        Mode::Response,
    )
}

fn check_body(request: &str, operation: &Value, body: &[u8]) -> Result<(), String> {
    let declaration = &operation["requestBody"];
    if body.is_empty() {
        return match declaration["required"] == true {
            true => Err(format!("{request}: the required body is missing")),
            false => Ok(()),
        };
    }
    if declaration.is_null() {
        return Err(format!("{request}: the spec declares no request body"));
    }
    let Some(schema) = declaration["content"]["application/json"].get("schema") else {
        return Ok(());
    };
    let body: Value =
        serde_json::from_slice(body).map_err(|error| format!("{request}: the body is not JSON: {error}"))?;
    check(schema, &body, &format!("{request} body"), Mode::Request)
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Every property must be declared.
    Request,
    /// Undeclared properties are allowed, as clients ignore them.
    Response,
}

fn check(schema: &Value, value: &Value, at: &str, mode: Mode) -> Result<(), String> {
    let schema = resolve(schema);
    if value.is_null() {
        return Ok(());
    }
    if let Some(variants) = schema
        .get("oneOf")
        .or_else(|| schema.get("anyOf"))
        .and_then(Value::as_array)
    {
        let problems: Vec<String> = variants
            .iter()
            .filter_map(|variant| check(variant, value, at, mode).err())
            .collect();
        return match problems.len() == variants.len() {
            true => Err(format!("{at} matches none of its variants: [{}]", problems.join("; "))),
            false => Ok(()),
        };
    }

    let shape = Shape::of(schema);
    if let Some(kind) = shape.kind
        && !is_kind(value, kind)
    {
        return Err(format!("{at} is {value}, not {kind}"));
    }
    if let Some(allowed) = shape.allowed
        && !allowed.contains(value)
    {
        return Err(format!("{at} is {value}, not one of {allowed:?}"));
    }
    match value {
        Value::Array(items) => match shape.items {
            Some(schema) => items
                .iter()
                .enumerate()
                .try_for_each(|(index, item)| check(schema, item, &format!("{at}[{index}]"), mode)),
            None => Ok(()),
        },
        Value::Object(object) => {
            if let Some(name) = shape.required.iter().find(|name| !object.contains_key(**name)) {
                return Err(format!("{at} lacks the required property {name}"));
            }
            object
                .iter()
                .try_for_each(|(name, value)| match shape.properties.get(name) {
                    Some(schema) => check(schema, value, &format!("{at}.{name}"), mode),
                    None if mode == Mode::Request && !shape.open => {
                        Err(format!("{at}.{name} is not a declared property"))
                    }
                    None => Ok(()),
                })
        }
        _ => Ok(()),
    }
}

/// A schema with its `allOf` parts merged.
#[derive(Default)]
struct Shape<'a> {
    kind: Option<&'a str>,
    allowed: Option<Vec<Value>>,
    items: Option<&'a Value>,
    properties: Map<String, Value>,
    required: Vec<&'a str>,
    /// Whether properties beyond the declared ones are allowed.
    open: bool,
}

impl<'a> Shape<'a> {
    fn of(schema: &'a Value) -> Self {
        let mut shape = Shape::default();
        shape.merge(schema);
        shape.open |= shape.properties.is_empty();
        shape
    }

    fn merge(&mut self, schema: &'a Value) {
        let schema = resolve(schema);
        self.kind = self.kind.or(schema["type"].as_str());
        self.items = self.items.or(schema.get("items"));
        if let Some(allowed) = schema["enum"].as_array() {
            self.allowed = Some(allowed.clone());
        } else if let Some(constant) = schema.get("const") {
            self.allowed = Some(vec![constant.clone()]);
        }
        if let Some(properties) = schema["properties"].as_object() {
            for (name, property) in properties {
                self.properties.entry(name).or_insert_with(|| property.clone());
            }
        }
        self.required.extend(
            schema["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str),
        );
        self.open |= matches!(&schema["additionalProperties"], Value::Bool(true) | Value::Object(_));
        for part in schema["allOf"].as_array().into_iter().flatten() {
            self.merge(part);
        }
    }
}

fn is_kind(value: &Value, kind: &str) -> bool {
    match kind {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        _ => true,
    }
}

/// `schema`, or the local definition its `$ref` points to.
fn resolve(schema: &Value) -> &Value {
    match schema["$ref"].as_str() {
        Some(reference) => {
            let target = reference
                .strip_prefix('#')
                .and_then(|pointer| spec().pointer(pointer))
                .unwrap_or_else(|| panic!("the spec has no local definition {reference}"));
            resolve(target)
        }
        None => schema,
    }
}

/// The operation's parameters, including those declared once for its whole path.
fn parameters<'a>(template: &str, operation: &'a Value) -> Vec<&'a Value> {
    let shared = spec()["paths"][template]["parameters"].as_array();
    let own = operation["parameters"].as_array();
    shared.into_iter().chain(own).flatten().map(resolve).collect()
}

fn spec() -> &'static Value {
    static PARSED: OnceLock<Value> = OnceLock::new();
    PARSED.get_or_init(|| {
        let text = fs::read_to_string(SPEC).unwrap();
        json(&YamlLoader::load_from_str(&text).unwrap()[0])
    })
}

fn json(yaml: &Yaml) -> Value {
    match yaml {
        Yaml::Real(real) => Number::from_f64(real.parse().unwrap()).map_or(Value::Null, Value::Number),
        Yaml::Integer(integer) => Value::from(*integer),
        Yaml::String(string) => Value::from(string.as_str()),
        Yaml::Boolean(boolean) => Value::from(*boolean),
        Yaml::Array(items) => items.iter().map(json).collect(),
        Yaml::Hash(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, value)| match json(key) {
                    Value::String(key) => (key, json(value)),
                    key => (key.to_string(), json(value)),
                })
                .collect(),
        ),
        Yaml::Null | Yaml::Alias(_) | Yaml::BadValue => Value::Null,
    }
}

/// The path part of `url`, without its scheme and host.
fn url_path(url: &str) -> &str {
    match url.split_once("://") {
        Some((_, rest)) => rest.find('/').map_or("/", |start| &rest[start..]),
        None => url,
    }
}

/// The declared path template matching `path` and its `method` operation.
fn operation(method: &str, path: &str) -> Result<(&'static str, &'static Value), String> {
    let segments: Vec<&str> = path.split('/').filter(|segment| !segment.is_empty()).collect();
    let paths = spec()["paths"].as_object().unwrap();
    let template = paths
        .keys()
        .filter(|template| matches(template, &segments))
        .max_by_key(|template| template.split('/').filter(|segment| !segment.starts_with('{')).count())
        .ok_or_else(|| format!("{method} {path}: the spec declares no such path"))?;
    let operation = paths[template]
        .get(method.to_lowercase())
        .ok_or_else(|| format!("{method} {path}: the spec declares no {method} operation on {template}"))?;
    Ok((template, operation))
}

/// Whether `segments` end with `template`'s segments, whatever base URL prefix comes before them.
fn matches(template: &str, segments: &[&str]) -> bool {
    let expected: Vec<&str> = template.split('/').filter(|segment| !segment.is_empty()).collect();
    segments.len() >= expected.len()
        && segments[segments.len() - expected.len()..]
            .iter()
            .zip(&expected)
            .all(|(actual, expected)| expected.starts_with('{') || actual == expected)
}
