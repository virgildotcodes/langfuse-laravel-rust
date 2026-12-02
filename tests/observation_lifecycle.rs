mod support;

use std::sync::Arc;
use std::time::Duration;

use langfuse::{Error, Langfuse};
use opentelemetry_proto::tonic::trace::v1::Span;
use opentelemetry_proto::tonic::trace::v1::status::StatusCode;
use support::stub::Stub;
use support::{exporting_to, string_attribute};

/// Every span the stub has received, after waiting for the first export.
fn exported_spans(stub: &Stub) -> Vec<Span> {
    stub.wait_for(1);
    stub.requests()
        .iter()
        .flat_map(|request| request.export().resource_spans)
        .flat_map(|resource| resource.scope_spans)
        .flat_map(|scope| scope.spans)
        .collect()
}

fn exported_span(stub: &Stub) -> Span {
    match &exported_spans(stub)[..] {
        [span] => span.clone(),
        spans => panic!("expected one span, got {spans:?}"),
    }
}

fn level_and_status_message(span: &Span) -> (Option<&str>, Option<&str>) {
    (
        string_attribute(&span.attributes, "langfuse.observation.level"),
        string_attribute(&span.attributes, "langfuse.observation.status_message"),
    )
}

#[laravel::test]
async fn an_error_marks_the_observation_and_returns_the_error() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let result = langfuse
        .tool("search")
        .run(async |_| Err::<(), _>(std::io::Error::other("the index is offline")))
        .await;
    langfuse.flush().await;

    assert_eq!(result.unwrap_err().to_string(), "the index is offline");
    let span = exported_span(&stub);
    assert_eq!(
        level_and_status_message(&span),
        (Some("ERROR"), Some("the index is offline"))
    );
    let status = span.status.unwrap();
    assert_eq!(status.code(), StatusCode::Error);
    assert_eq!(status.message, "the index is offline");
}

#[laravel::test]
async fn a_cancelled_future_ends_its_observation_as_a_warning() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let never_polled = langfuse.tool("never polled").run(async |_| Ok::<_, Error>(()));
    drop(never_polled);
    let timed_out = tokio::time::timeout(
        Duration::from_millis(10),
        langfuse.generation("slow answer").run(async |_| {
            std::future::pending::<()>().await;
            Ok::<_, Error>(())
        }),
    )
    .await;
    langfuse.flush().await;

    assert!(timed_out.is_err());
    let span = exported_span(&stub);
    assert_eq!(span.name, "slow answer");
    assert_eq!(level_and_status_message(&span), (Some("WARNING"), Some("cancelled")));
}

#[laravel::test]
async fn a_manual_handle_ends_once() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let stream = Arc::new(langfuse.generation("streamed answer").model("gpt-4o").start());
    let on_last_chunk = stream.clone();
    tokio::spawn(async move {
        on_last_chunk.usage([("input", 12), ("output", 3)]);
        on_last_chunk.output("Paris");
        on_last_chunk.end();
    })
    .await
    .unwrap();
    stream.end();
    stream.output("ignored after the end");
    drop(stream);
    langfuse.flush().await;

    let span = exported_span(&stub);
    assert_eq!(span.name, "streamed answer");
    let attribute = |key| string_attribute(&span.attributes, key);
    assert_eq!(attribute("langfuse.observation.output"), Some(r#""Paris""#));
    assert_eq!(
        attribute("langfuse.observation.usage_details"),
        Some(r#"{"input":12,"output":3}"#)
    );
    assert_eq!(level_and_status_message(&span), (None, None));
}

#[laravel::test]
async fn an_abandoned_handle_is_ended_on_drop() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let callback = langfuse.tool("weather callback").start();
    callback.output("partial");
    drop(callback);
    langfuse.flush().await;

    let span = exported_span(&stub);
    assert_eq!(
        string_attribute(&span.attributes, "langfuse.observation.output"),
        Some(r#""partial""#)
    );
    assert_eq!(
        level_and_status_message(&span),
        (Some("WARNING"), Some("dropped without end"))
    );
}

#[laravel::test]
async fn manual_children_attach_to_an_explicit_parent() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let run = langfuse.agent("agent run").start();
    langfuse
        .span("unrelated request")
        .run_infallible(async |_| {
            let step = run.child(langfuse.chain("step"));
            step.child(langfuse.generation("answer")).end();
            step.end();
        })
        .await;
    run.end();
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    assert_eq!(spans.len(), 4);
    let named = |name| spans.iter().find(|span| span.name == name).unwrap();
    let (run, step, answer) = (named("agent run"), named("step"), named("answer"));
    assert!(run.parent_span_id.is_empty());
    assert_ne!(run.trace_id, named("unrelated request").trace_id);
    for (child, parent) in [(step, run), (answer, step)] {
        assert_eq!(child.trace_id, parent.trace_id);
        assert_eq!(child.parent_span_id, parent.span_id);
    }
}
