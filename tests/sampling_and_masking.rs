mod support;

use std::collections::VecDeque;
use std::sync::Mutex;

use langfuse::{Error, FlushReport, Langfuse, LangfuseServiceProvider, TraceAttributes};
use laravel::container::Inject;
use opentelemetry::trace::{SpanContext, SpanId, TraceContextExt, TraceId};
use opentelemetry_proto::tonic::trace::v1::Span;
use opentelemetry_sdk::trace::{IdGenerator, RandomIdGenerator, Sampler};
use serde_json::{Value, json};
use support::host::Host;
use support::stub::Stub;
use support::{exported_spans, exporting_to, exporting_with, named, string_attribute};

const MASK_FALLBACK: &str = "<fully masked due to failed mask function>";

/// An agent with children nested through the current task, a carried task, a handle and events,
/// returning how many of its steps ran.
async fn agent_with_children(langfuse: &Inject<Langfuse>) -> usize {
    langfuse
        .agent("support agent")
        .run(async |agent| {
            let mut steps = 0;
            langfuse.generation("answer").run(async |_| Ok::<_, Error>(())).await?;
            steps += 1;
            let background = langfuse.clone();
            tokio::spawn(
                langfuse.carry(async move { background.tool("enrich").run(async |_| Ok::<_, Error>(())).await }),
            )
            .await
            .unwrap()?;
            steps += 1;
            let review = langfuse.span("review").start();
            review.child(langfuse.evaluator("grade")).end();
            review.end();
            steps += 1;
            agent.event("cache miss", json!({"key": "paris"}));
            langfuse.event("handoff", json!({"to": "human"}));
            steps += 1;
            Ok::<_, Error>(steps)
        })
        .await
        .unwrap()
}

fn sorted_names(spans: &[Span]) -> Vec<&str> {
    let mut names: Vec<_> = spans.iter().map(|span| span.name.as_str()).collect();
    names.sort_unstable();
    names
}

/// The span the host application's tracing is currently in.
fn host_span() -> SpanContext {
    opentelemetry::Context::current().span().span_context().clone()
}

#[laravel::test]
async fn a_zero_sample_rate_exports_nothing() {
    let stub = Stub::start();
    let app = exporting_to(&stub).with_env("LANGFUSE_SAMPLE_RATE", "0").create();
    let langfuse = app.resolve::<Langfuse>().await;

    let answer = langfuse
        .generation("answer")
        .run(async |generation| {
            generation.output("Paris");
            Ok::<_, Error>(42)
        })
        .await;
    langfuse.event("cache miss", json!({"key": "paris"}));
    let report = langfuse.flush().await;

    assert_eq!(answer.unwrap(), 42);
    assert_eq!(report, FlushReport::default());
    assert!(stub.requests().is_empty());
}

#[laravel::test]
async fn children_follow_the_top_level_decision() {
    let (everything, nothing) = (Stub::start(), Stub::start());
    let sampled_app = exporting_to(&everything).with_env("LANGFUSE_SAMPLE_RATE", "1").create();
    let unsampled_app = exporting_to(&nothing).with_env("LANGFUSE_SAMPLE_RATE", "0").create();
    let sampled = sampled_app.resolve::<Langfuse>().await;
    let unsampled = unsampled_app.resolve::<Langfuse>().await;

    assert_eq!(agent_with_children(&sampled).await, 4);
    assert_eq!(agent_with_children(&unsampled).await, 4);
    sampled.flush().await;
    unsampled.flush().await;

    let spans = exported_spans(&everything);
    assert_eq!(
        sorted_names(&spans),
        [
            "answer",
            "cache miss",
            "enrich",
            "grade",
            "handoff",
            "review",
            "support agent"
        ]
    );
    let agent = named(&spans, "support agent");
    assert!(spans.iter().all(|span| span.trace_id == agent.trace_id));
    assert!(nothing.requests().is_empty());
}

#[laravel::test]
async fn langfuse_sampling_ignores_the_host_sampler() {
    let sampling_host = Host::start();
    let dropping_host = Host::configured(|provider| provider.with_sampler(Sampler::AlwaysOff));
    let (dropped, kept) = (Stub::start(), Stub::start());
    let dropping_app = exporting_to(&dropped).with_env("LANGFUSE_SAMPLE_RATE", "0").create();
    let keeping_app = exporting_to(&kept).with_env("LANGFUSE_SAMPLE_RATE", "1").create();
    let dropping = dropping_app.resolve::<Langfuse>().await;
    let keeping = keeping_app.resolve::<Langfuse>().await;

    let sampled_request = sampling_host
        .in_request(async {
            let _ = dropping.generation("answer").run(async |_| Ok::<_, Error>(())).await;
            host_span()
        })
        .await;
    let unsampled_request = dropping_host
        .in_request(async {
            let _ = keeping.generation("answer").run(async |_| Ok::<_, Error>(())).await;
            host_span()
        })
        .await;
    dropping.flush().await;
    keeping.flush().await;

    assert!(sampled_request.is_valid() && sampled_request.is_sampled());
    assert!(dropped.requests().is_empty());
    assert!(unsampled_request.is_valid() && !unsampled_request.is_sampled());
    let spans = exported_spans(&kept);
    let answer = named(&spans, "answer");
    assert_eq!(answer.trace_id, unsampled_request.trace_id().to_bytes());
    assert_eq!(answer.parent_span_id, unsampled_request.span_id().to_bytes());
}

/// Hands the host's requests the trace ids a test chooses, in order.
#[derive(Debug)]
struct TraceIds(Mutex<VecDeque<TraceId>>);

impl IdGenerator for TraceIds {
    fn new_trace_id(&self) -> TraceId {
        self.0
            .lock()
            .unwrap()
            .pop_front()
            .expect("the host ran out of trace ids")
    }

    fn new_span_id(&self) -> SpanId {
        RandomIdGenerator::default().new_span_id()
    }
}

#[laravel::test]
async fn sampling_is_deterministic_per_trace_id() {
    // At a rate of 0.5 a trace is sampled when the low 64 bits of its id are below 2^63.
    let requests = [
        ("lowest", 0x0000_0000_0000_0001_0000_0000_0000_0000_u128),
        ("just below half", 0x0000_0000_0000_0001_7fff_ffff_ffff_ffff),
        ("half", 0x0000_0000_0000_0001_8000_0000_0000_0000),
        ("highest", 0x0000_0000_0000_0001_ffff_ffff_ffff_ffff),
    ];
    let ids = requests.iter().map(|&(_, id)| TraceId::from(id)).collect();
    let host = Host::configured(|provider| provider.with_id_generator(TraceIds(Mutex::new(ids))));
    let stub = Stub::start();
    let app = exporting_to(&stub).with_env("LANGFUSE_SAMPLE_RATE", "0.5").create();
    let langfuse = app.resolve::<Langfuse>().await;

    for (name, _) in requests {
        host.in_request(async {
            let _ = langfuse.generation(name).run(async |_| Ok::<_, Error>(())).await;
        })
        .await;
    }
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    assert_eq!(sorted_names(&spans), ["just below half", "lowest"]);
    assert_eq!(
        named(&spans, "lowest").trace_id,
        TraceId::from(0x0000_0000_0000_0001_0000_0000_0000_0000_u128).to_bytes()
    );
    assert_eq!(
        named(&spans, "just below half").trace_id,
        TraceId::from(0x0000_0000_0000_0001_7fff_ffff_ffff_ffff_u128).to_bytes()
    );
}

/// Replaces every string that mentions a secret.
fn redact(value: Value) -> Value {
    match value {
        Value::String(text) if text.contains("secret") => Value::String("[redacted]".to_owned()),
        Value::Array(items) => items.into_iter().map(redact).collect(),
        Value::Object(fields) => Value::Object(fields.into_iter().map(|(key, value)| (key, redact(value))).collect()),
        value => value,
    }
}

#[laravel::test]
async fn mask_rewrites_payloads_before_export() {
    let stub = Stub::start();
    let app = exporting_with(&stub, LangfuseServiceProvider::default().mask(redact)).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let _ = langfuse
        .propagate(
            TraceAttributes::new().metadata("origin", "secret origin"),
            langfuse
                .generation("answer")
                .input(json!({"prompt": "my secret plan", "language": "en"}))
                .metadata("note", "a secret note")
                .metadata("attempt", 2)
                .trace_attributes(TraceAttributes::new().metadata("hint", "secret hint"))
                .run(async |generation| {
                    generation.event("lookup", json!(["the secret key"]));
                    generation.output("the secret is out");
                    Ok::<_, Error>(())
                }),
        )
        .await;
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    let answer = &named(&spans, "answer").attributes;
    assert_eq!(
        string_attribute(answer, "langfuse.observation.input"),
        Some(r#"{"prompt":"[redacted]","language":"en"}"#)
    );
    assert_eq!(
        string_attribute(answer, "langfuse.observation.output"),
        Some(r#""[redacted]""#)
    );
    assert_eq!(
        string_attribute(answer, "langfuse.observation.metadata.note"),
        Some("[redacted]")
    );
    assert_eq!(
        string_attribute(answer, "langfuse.observation.metadata.attempt"),
        Some("2")
    );
    assert_eq!(
        string_attribute(answer, "langfuse.trace.metadata.hint"),
        Some("[redacted]")
    );
    assert_eq!(
        string_attribute(answer, "langfuse.trace.metadata.origin"),
        Some("[redacted]")
    );
    assert_eq!(
        string_attribute(&named(&spans, "lookup").attributes, "langfuse.observation.input"),
        Some(r#"["[redacted]"]"#)
    );
    for span in &spans {
        let attributes = format!("{:?}", span.attributes);
        assert!(
            !attributes.contains("secret"),
            "{} exports a secret: {attributes}",
            span.name
        );
    }
}

#[laravel::test]
async fn a_failing_mask_redacts_the_whole_payload() {
    let stub = Stub::start();
    let provider = LangfuseServiceProvider::default().mask(|value| {
        assert!(
            !value.to_string().contains("4111"),
            "the mask can't handle card numbers"
        );
        value
    });
    let app = exporting_with(&stub, provider).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let answer = langfuse
        .generation("answer")
        .input(json!({"card": "4111 1111 1111 1111", "amount": 10}))
        .metadata("card", "4111 1111 1111 1111")
        .run(async |generation| {
            generation.output("charged");
            Ok::<_, Error>("charged")
        })
        .await;
    langfuse.flush().await;

    assert_eq!(answer.unwrap(), "charged");
    let spans = exported_spans(&stub);
    let attributes = &named(&spans, "answer").attributes;
    assert_eq!(
        string_attribute(attributes, "langfuse.observation.input"),
        Some(r#""<fully masked due to failed mask function>""#)
    );
    assert_eq!(string_attribute(attributes, "langfuse.observation.metadata"), None);
    assert_eq!(
        string_attribute(attributes, "langfuse.observation.metadata.masked"),
        Some(MASK_FALLBACK)
    );
    assert_eq!(
        string_attribute(attributes, "langfuse.observation.output"),
        Some(r#""charged""#)
    );
    assert!(!format!("{attributes:?}").contains("4111"));
}

#[laravel::test]
async fn a_failing_mask_keeps_trace_metadata_parseable() {
    let stub = Stub::start();
    let provider = LangfuseServiceProvider::default().mask(|value| {
        assert!(
            !value.to_string().contains("4111"),
            "the mask can't handle card numbers"
        );
        value
    });
    let app = exporting_with(&stub, provider).create();
    let langfuse = app.resolve::<Langfuse>().await;

    langfuse
        .span("checkout")
        .trace_attributes(TraceAttributes::new().metadata("card", "4111 1111 1111 1111"))
        .run_infallible(async |_| ())
        .await;
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    let attributes = &named(&spans, "checkout").attributes;
    assert_eq!(string_attribute(attributes, "langfuse.trace.metadata"), None);
    assert_eq!(
        string_attribute(attributes, "langfuse.trace.metadata.masked"),
        Some(MASK_FALLBACK)
    );
    assert!(!format!("{attributes:?}").contains("4111"));
}
