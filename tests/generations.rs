mod support;

use std::time::{Duration, SystemTime};

use langfuse::{Error, Langfuse};
use opentelemetry_proto::tonic::trace::v1::Span;
use serde_json::json;
use support::stub::Stub;
use support::{exporting_to, string_attribute};

fn exported_span(stub: &Stub) -> Span {
    let export = stub.wait_for(1)[0].export();
    let [span] = &export.resource_spans[0].scope_spans[0].spans[..] else {
        panic!("expected one span, got {export:?}");
    };
    span.clone()
}

#[laravel::test]
async fn a_generation_exports_model_usage_cost_and_completion_start() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;
    // 2023-11-14T22:13:20.123456789Z
    let first_token = SystemTime::UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_789);

    let answer = langfuse
        .generation("answer")
        .model("gpt-4o")
        .model_parameters(json!({"max_tokens": 500, "temperature": 0.2}))
        .input("What is the capital of France?")
        .run(async |generation| {
            generation.completion_start_time(first_token);
            generation.model("gpt-4o-2024-08-06");
            generation.usage([
                ("output", 30),
                ("input", 120),
                ("input_cached_tokens", 80),
                ("input_cache_write_tokens", 16),
                ("output_reasoning_tokens", 12),
                ("audio_seconds", 4),
            ]);
            generation.cost([("output", 0.00045), ("input", 0.0003)]);
            generation.output("Paris");
            Ok::<_, Error>("Paris")
        })
        .await;
    langfuse.flush().await;

    assert_eq!(answer.unwrap(), "Paris");
    let span = exported_span(&stub);
    let attribute = |key| string_attribute(&span.attributes, key);
    assert_eq!(attribute("langfuse.observation.type"), Some("generation"));
    assert_eq!(attribute("langfuse.observation.model.name"), Some("gpt-4o-2024-08-06"));
    assert_eq!(
        attribute("langfuse.observation.model.parameters"),
        Some(r#"{"max_tokens":500,"temperature":0.2}"#)
    );
    assert_eq!(
        attribute("langfuse.observation.usage_details"),
        Some(
            r#"{"audio_seconds":4,"input":120,"input_cache_write_tokens":16,"input_cached_tokens":80,"output":30,"output_reasoning_tokens":12}"#
        )
    );
    assert_eq!(
        attribute("langfuse.observation.cost_details"),
        Some(r#"{"input":0.0003,"output":0.00045}"#)
    );
    assert_eq!(
        attribute("langfuse.observation.completion_start_time"),
        Some("2023-11-14T22:13:20.123Z")
    );

    let mut keys: Vec<&str> = span.attributes.iter().map(|attribute| attribute.key.as_str()).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "langfuse.environment",
            "langfuse.internal.is_app_root",
            "langfuse.observation.completion_start_time",
            "langfuse.observation.cost_details",
            "langfuse.observation.input",
            "langfuse.observation.model.name",
            "langfuse.observation.model.parameters",
            "langfuse.observation.output",
            "langfuse.observation.type",
            "langfuse.observation.usage_details",
        ]
    );
}

#[laravel::test]
async fn an_embedding_exports_model_and_usage() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let _ = langfuse
        .embedding("embed")
        .model("text-embedding-3-small")
        .run(async |embedding| {
            embedding.usage([("input", 42)]);
            Ok::<_, Error>(())
        })
        .await;
    langfuse.flush().await;

    let span = exported_span(&stub);
    let attribute = |key| string_attribute(&span.attributes, key);
    assert_eq!(attribute("langfuse.observation.type"), Some("embedding"));
    assert_eq!(
        attribute("langfuse.observation.model.name"),
        Some("text-embedding-3-small")
    );
    assert_eq!(attribute("langfuse.observation.usage_details"), Some(r#"{"input":42}"#));
    assert_eq!(attribute("langfuse.observation.model.parameters"), None);
    assert_eq!(attribute("langfuse.observation.cost_details"), None);
    assert_eq!(attribute("langfuse.observation.completion_start_time"), None);
}
