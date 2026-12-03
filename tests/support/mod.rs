// Each test binary uses a different part of the support code.
#![allow(dead_code)]

pub mod datasets;
pub mod host;
pub mod logs;
pub mod openapi;
pub mod stub;

use langfuse::{Langfuse, LangfuseServiceProvider};
use laravel::foundation::ApplicationBuilder;
use laravel::http::client::{self, HttpFake};
use laravel::testing::prelude::*;
use opentelemetry_proto::tonic::common::v1::KeyValue;
use opentelemetry_proto::tonic::common::v1::any_value::Value;
use opentelemetry_proto::tonic::trace::v1::Span;

const LANGFUSE_VARIABLES: [&str; 16] = [
    "LANGFUSE_PUBLIC_KEY",
    "LANGFUSE_SECRET_KEY",
    "LANGFUSE_BASE_URL",
    "LANGFUSE_HOST",
    "LANGFUSE_TRACING_ENABLED",
    "LANGFUSE_TRACING_ENVIRONMENT",
    "LANGFUSE_RELEASE",
    "LANGFUSE_SAMPLE_RATE",
    "LANGFUSE_TRACE_LINK",
    "LANGFUSE_FLUSH_AT",
    "LANGFUSE_FLUSH_INTERVAL",
    "LANGFUSE_TIMEOUT",
    "LANGFUSE_OTEL_COMPRESSION",
    "LANGFUSE_PROMPT_CACHE_STORE",
    "LANGFUSE_PROMPT_CACHE_TTL",
    "LANGFUSE_PROMPT_CACHE_GRACE",
];

const KEYS: [(&str, &str); 2] = [
    ("LANGFUSE_PUBLIC_KEY", "pk-lf-test"),
    ("LANGFUSE_SECRET_KEY", "sk-lf-test"),
];

/// A test application whose Langfuse settings come only from the test, never the developer's
/// environment.
pub fn configure() -> ApplicationBuilder {
    configure_with(LangfuseServiceProvider::default())
}

/// A test application like [`configure`]'s that registers Langfuse with `provider`.
pub fn configure_with(provider: LangfuseServiceProvider) -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(LANGFUSE_VARIABLES.map(|name| (name, "")))
        .with_providers(|providers| {
            providers.add(provider);
        })
}

pub fn with_keys() -> ApplicationBuilder {
    configure().with_envs(KEYS)
}

/// Runs `test` in `builder`'s application, where HTTP fakes and the cache apply.
pub async fn in_app(builder: ApplicationBuilder, test: impl AsyncFnOnce(&Application, &Langfuse)) {
    let app = builder.create();
    let langfuse = app.resolve::<Langfuse>().await;
    app.scope(async || test(&app, &langfuse).await).await;
}

/// The id of the project the test keys belong to, unless a test answers with another.
pub const PROJECT_ID: &str = "cm1project";

/// Answers every `GET /api/public/projects` in the current application scope with the project
/// `project_id`, checked against the pinned spec, and turns away any other request through
/// Laravel's HTTP client that isn't added to the fake, so experiments that look their project up
/// never send the stub a REST request.
pub fn answer_projects(project_id: &str) -> HttpFake {
    let body = serde_json::json!({"data": [{
        "id": project_id,
        "name": "Support",
        "organization": {"id": "cm1org", "name": "Acme"},
        "metadata": {},
    }]});
    openapi::check_response("GET", "/api/public/projects", 200, &body).unwrap_or_else(|problem| panic!("{problem}"));
    client::fake()
        .with("*/api/public/projects", body)
        .prevent_stray_requests()
}

/// Runs `test` in `builder`'s application, like [`in_app`], with the project lookups of
/// experiments answered with [`PROJECT_ID`] by [`answer_projects`].
pub async fn in_experiment_app(builder: ApplicationBuilder, test: impl AsyncFnOnce(&Application, &Langfuse)) {
    in_app(builder, async |app, langfuse| {
        let _projects = answer_projects(PROJECT_ID);
        test(app, langfuse).await;
    })
    .await;
}

/// A test application that sends everything to `stub`.
pub fn exporting_to(stub: &stub::Stub) -> ApplicationBuilder {
    exporting_with(stub, LangfuseServiceProvider::default())
}

/// A test application that registers Langfuse with `provider` and sends everything to `stub`.
pub fn exporting_with(stub: &stub::Stub, provider: LangfuseServiceProvider) -> ApplicationBuilder {
    configure_with(provider)
        .with_envs(KEYS)
        .with_env("LANGFUSE_BASE_URL", stub.url())
}

/// The string value of the attribute `key`, if there is one.
pub fn string_attribute<'a>(attributes: &'a [KeyValue], key: &str) -> Option<&'a str> {
    attributes
        .iter()
        .find(|attribute| attribute.key == key)
        .and_then(|attribute| match attribute.value.as_ref()?.value.as_ref()? {
            Value::StringValue(value) => Some(value.as_str()),
            _ => None,
        })
}

/// The boolean value of the attribute `key`, if there is one.
pub fn bool_attribute(attributes: &[KeyValue], key: &str) -> Option<bool> {
    attributes
        .iter()
        .find(|attribute| attribute.key == key)
        .and_then(|attribute| match attribute.value.as_ref()?.value.as_ref()? {
            Value::BoolValue(value) => Some(*value),
            _ => None,
        })
}

/// The path observations are exported to.
pub const TRACES_PATH: &str = "/api/public/otel/v1/traces";

/// Every span the stub has received, after waiting for the first export of observations. Other
/// requests, such as scores, are left out.
pub fn exported_spans(stub: &stub::Stub) -> Vec<Span> {
    stub.wait_for_path(TRACES_PATH, 1);
    stub.requests()
        .iter()
        .filter(|request| request.path == TRACES_PATH)
        .flat_map(|request| request.export().resource_spans)
        .flat_map(|resource| resource.scope_spans)
        .flat_map(|scope| scope.spans)
        .collect()
}

/// The path scores are sent to.
pub const SCORES_PATH: &str = "/api/public/scores";

/// Every request the stub has received with scores, without waiting.
pub fn score_requests(stub: &stub::Stub) -> Vec<stub::Request> {
    stub.requests()
        .into_iter()
        .filter(|request| request.path == SCORES_PATH)
        .collect()
}

/// Every score the stub has received, in the order it received them, each request checked against
/// the pinned OpenAPI spec.
pub fn sent_scores(stub: &stub::Stub) -> Vec<serde_json::Map<String, serde_json::Value>> {
    score_requests(stub)
        .iter()
        .inspect(|request| {
            openapi::check_request(&request.method, &request.path, &request.body)
                .unwrap_or_else(|problem| panic!("{problem}"));
        })
        .flat_map(|request| match request.json() {
            serde_json::Value::Array(scores) => scores,
            body => panic!("expected an array of scores, got {body}"),
        })
        .map(|score| match score {
            serde_json::Value::Object(score) => score,
            score => panic!("expected a score object, got {score}"),
        })
        .collect()
}

/// The one span called `name`.
pub fn named<'a>(spans: &'a [Span], name: &str) -> &'a Span {
    let mut matching = spans.iter().filter(|span| span.name == name);
    match (matching.next(), matching.next()) {
        (Some(span), None) => span,
        _ => panic!("expected one span named {name:?}, got {spans:?}"),
    }
}

/// The integer value of the attribute `key`, if there is one.
pub fn int_attribute(attributes: &[KeyValue], key: &str) -> Option<i64> {
    attributes
        .iter()
        .find(|attribute| attribute.key == key)
        .and_then(|attribute| match attribute.value.as_ref()?.value.as_ref()? {
            Value::IntValue(value) => Some(*value),
            _ => None,
        })
}
