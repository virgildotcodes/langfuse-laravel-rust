// Each test binary uses a different part of the support code.
#![allow(dead_code)]

pub mod stub;

use langfuse::LangfuseServiceProvider;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use opentelemetry_proto::tonic::common::v1::KeyValue;
use opentelemetry_proto::tonic::common::v1::any_value::Value;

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

/// A test application whose Langfuse settings come only from the test, never the developer's
/// environment.
pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(LANGFUSE_VARIABLES.map(|name| (name, "")))
        .with_providers(|providers| {
            providers.add(LangfuseServiceProvider::default());
        })
}

pub fn with_keys() -> ApplicationBuilder {
    configure().with_envs([
        ("LANGFUSE_PUBLIC_KEY", "pk-lf-test"),
        ("LANGFUSE_SECRET_KEY", "sk-lf-test"),
    ])
}

/// A test application that sends everything to `stub`.
pub fn exporting_to(stub: &stub::Stub) -> ApplicationBuilder {
    with_keys().with_env("LANGFUSE_BASE_URL", stub.url())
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
