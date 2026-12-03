mod support;

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use langfuse::{Error, Langfuse, Observation};
use opentelemetry_proto::tonic::trace::v1::Span;
use opentelemetry_proto::tonic::trace::v1::status::StatusCode;
use serde::ser::{Serialize, SerializeMap, Serializer};
use support::stub::Stub;
use support::{configure, exported_spans, exporting_to, string_attribute};

const REENTRANT_RUN: &str = "serializers_record_on_their_own_observation";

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

#[laravel::test]
async fn a_callback_preamble_runs_inside_the_observation() {
    let app = configure().create();
    let langfuse = app.resolve::<Langfuse>().await;

    let (carrier, id) = langfuse
        .span("outer")
        .run(|observation: &Observation| {
            let carrier = langfuse.carrier();
            let id = observation.id();
            async move { Ok::<_, Error>((carrier, id)) }
        })
        .await
        .unwrap();

    let carrier = serde_json::to_value(carrier.expect("a carrier inside the observation")).unwrap();
    assert_eq!(carrier["parent_span_id"], id);
}

/// Runs this binary's ignored test in a child process and fails it when it hasn't finished by a
/// deadline, since a test deadlocked on the observation's lock can't be interrupted in-process.
#[test]
fn a_serializer_may_record_on_its_own_observation() {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([REENTRANT_RUN, "--exact", "--ignored"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("recording from a serializer deadlocked the observation");
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("test result: ok. 1 passed"), "{stdout}\n{stderr}");
}

/// Model parameters whose serializer records `progress` as metadata on `observation`.
struct Reporting<'a, T> {
    observation: &'a Observation<T>,
    progress: &'static str,
}

impl<T> Serialize for Reporting<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.observation.metadata(self.progress, "serialized");
        let mut parameters = serializer.serialize_map(Some(1))?;
        parameters.serialize_entry("temperature", &0.2)?;
        parameters.end()
    }
}

#[laravel::test]
#[ignore = "run by `a_serializer_may_record_on_its_own_observation`, which fails it if it deadlocks"]
async fn serializers_record_on_their_own_observation() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let _ = langfuse
        .generation("answer")
        .run(async |generation| {
            generation.metadata(
                "settings",
                Reporting {
                    observation: generation,
                    progress: "metadata",
                },
            );
            generation.model_parameters(Reporting {
                observation: generation,
                progress: "parameters",
            });
            Ok::<_, Error>(())
        })
        .await;
    langfuse.flush().await;

    let span = exported_span(&stub);
    let attribute = |key: &str| string_attribute(&span.attributes, key);
    assert_eq!(
        attribute("langfuse.observation.metadata.settings"),
        Some(r#"{"temperature":0.2}"#)
    );
    assert_eq!(
        attribute("langfuse.observation.model.parameters"),
        Some(r#"{"temperature":0.2}"#)
    );
    for progress in ["metadata", "parameters"] {
        let key = format!("langfuse.observation.metadata.{progress}");
        assert_eq!(attribute(&key), Some("serialized"), "{progress}");
    }
}
