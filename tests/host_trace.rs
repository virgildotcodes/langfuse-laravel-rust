mod support;

use langfuse::{Error, Langfuse, TraceAttributes};
use opentelemetry::trace::{SpanContext, TraceContextExt};
use opentelemetry_proto::tonic::trace::v1::Span;
use opentelemetry_sdk::trace::SpanData;
use serde_json::json;
use support::host::Host;
use support::stub::Stub;
use support::{bool_attribute, exported_spans, exporting_to, named, string_attribute};
use tracing::Instrument;
use tracing_opentelemetry::OpenTelemetrySpanExt;

const APP_ROOT: &str = "langfuse.internal.is_app_root";

fn assert_continues(span: &Span, host: &SpanData) {
    assert_eq!(
        span.trace_id,
        host.span_context.trace_id().to_bytes(),
        "{} isn't in the host's trace",
        span.name
    );
    assert_eq!(
        span.parent_span_id,
        host.span_context.span_id().to_bytes(),
        "{} isn't a child of the host's {} span",
        span.name,
        host.name
    );
}

fn is_app_root(span: &Span) -> Option<bool> {
    bool_attribute(&span.attributes, APP_ROOT)
}

/// The span the OTel context the host's own instrumentation reads is in, and the span the
/// current `tracing` span is bridged to.
fn host_contexts() -> (SpanContext, SpanContext) {
    (
        opentelemetry::Context::current().span().span_context().clone(),
        tracing::Span::current().context().span().span_context().clone(),
    )
}

#[laravel::test]
async fn a_top_level_observation_continues_the_host_trace() {
    let host = Host::start();
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    host.in_request(async {
        let _ = langfuse.generation("answer").run(async |_| Ok::<_, Error>(())).await;
        let _ = langfuse
            .generation("named")
            .trace_attributes(TraceAttributes::new().trace_name("support"))
            .run(async |_| Ok::<_, Error>(()))
            .await;
    })
    .await;
    langfuse.flush().await;

    let request = host.span("request");
    let spans = exported_spans(&stub);
    let (answer, named_trace) = (named(&spans, "answer"), named(&spans, "named"));
    assert_continues(answer, &request);
    assert_eq!(is_app_root(answer), Some(true));
    assert_eq!(
        string_attribute(&answer.attributes, "langfuse.trace.name"),
        Some("answer")
    );
    assert_continues(named_trace, &request);
    assert_eq!(
        string_attribute(&named_trace.attributes, "langfuse.trace.name"),
        Some("support")
    );
}

#[laravel::test]
async fn only_top_level_observations_are_app_roots() {
    let host = Host::start();
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    host.in_request(async {
        let _ = langfuse
            .agent("first")
            .run(async |_| langfuse.tool("lookup").run(async |_| Ok::<_, Error>(())).await)
            .await;
        let _ = langfuse.generation("second").run(async |_| Ok::<_, Error>(())).await;
    })
    .await;
    langfuse.flush().await;

    let request = host.span("request");
    let spans = exported_spans(&stub);
    for top_level in [named(&spans, "first"), named(&spans, "second")] {
        assert_continues(top_level, &request);
        assert_eq!(
            is_app_root(top_level),
            Some(true),
            "{} isn't an app root",
            top_level.name
        );
    }
    let lookup = named(&spans, "lookup");
    assert_eq!(lookup.parent_span_id, named(&spans, "first").span_id);
    assert!(lookup.attributes.iter().all(|attribute| attribute.key != APP_ROOT));
}

#[laravel::test]
async fn the_host_trace_is_found_inside_untraced_spans() {
    let host = Host::start();
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    host.in_request(async {
        async {
            let _ = langfuse.span("lookup").run(async |_| Ok::<_, Error>(())).await;
        }
        .instrument(tracing::trace_span!("untraced"))
        .await;
    })
    .await;
    langfuse.flush().await;

    assert!(host.spans().iter().all(|span| span.name != "untraced"));
    assert_continues(named(&exported_spans(&stub), "lookup"), &host.span("request"));
}

#[laravel::test]
async fn the_host_context_is_left_unchanged() {
    let host = Host::start();
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    host.in_request(async {
        let before = host_contexts();
        let during = langfuse
            .generation("answer")
            .run_infallible(async |_| host_contexts())
            .await;
        let after = host_contexts();

        assert!(before.0.is_valid());
        assert_eq!(before.0, before.1);
        assert_eq!(during, before);
        assert_eq!(after, before);
    })
    .await;
    langfuse.flush().await;

    assert!(!opentelemetry::Context::current().span().span_context().is_valid());
}

#[laravel::test]
async fn without_a_host_span_each_top_level_observation_starts_a_trace() {
    let host = Host::start();
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    host.run(async {
        let _ = langfuse.generation("first").run(async |_| Ok::<_, Error>(())).await;
        let _ = langfuse.generation("second").run(async |_| Ok::<_, Error>(())).await;
    })
    .await;
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    let (first, second) = (named(&spans, "first"), named(&spans, "second"));
    assert_ne!(first.trace_id, second.trace_id);
    for top_level in [first, second] {
        assert!(top_level.parent_span_id.is_empty());
        assert_eq!(is_app_root(top_level), Some(true));
    }
}

#[laravel::test]
async fn detached_observations_start_their_own_trace() {
    let host = Host::start();
    let (per_call, configured) = (Stub::start(), Stub::start());
    let per_call_app = exporting_to(&per_call).create();
    let configured_app = exporting_to(&configured)
        .with_env("LANGFUSE_TRACE_LINK", "detached")
        .create();
    let per_call_langfuse = per_call_app.resolve::<Langfuse>().await;
    let configured_langfuse = configured_app.resolve::<Langfuse>().await;

    host.in_request(async {
        let _ = per_call_langfuse
            .generation("answer")
            .detached()
            .run(async |_| Ok::<_, Error>(()))
            .await;
        let _ = configured_langfuse
            .generation("answer")
            .run(async |_| Ok::<_, Error>(()))
            .await;
    })
    .await;
    per_call_langfuse.flush().await;
    configured_langfuse.flush().await;

    let host_trace_id = host.span("request").span_context.trace_id();
    for stub in [&per_call, &configured] {
        let spans = exported_spans(stub);
        let answer = named(&spans, "answer");
        assert_ne!(answer.trace_id, host_trace_id.to_bytes());
        assert!(answer.parent_span_id.is_empty());
        assert_eq!(is_app_root(answer), Some(true));
        assert_eq!(
            string_attribute(&answer.attributes, "langfuse.trace.metadata.laravel_trace_id"),
            Some(host_trace_id.to_string().as_str())
        );
    }
}

#[laravel::test]
async fn nested_observations_carry_the_trace_defaults() {
    let host = Host::start();
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    host.in_request(async {
        let _ = langfuse
            .agent("support agent")
            .run(async |agent| {
                agent.event("cache miss", json!({"key": "paris"}));
                let review = langfuse.span("review").start();
                review.child(langfuse.evaluator("grade")).end();
                review.end();
                langfuse.generation("answer").run(async |_| Ok::<_, Error>(())).await
            })
            .await;
        let _ = langfuse
            .agent("named agent")
            .trace_attributes(TraceAttributes::new().trace_name("support"))
            .run(async |_| langfuse.tool("search").run(async |_| Ok::<_, Error>(())).await)
            .await;
        let _ = langfuse
            .propagate(
                TraceAttributes::new().trace_name("propagated"),
                langfuse
                    .agent("propagating agent")
                    .run(async |_| langfuse.tool("fetch").run(async |_| Ok::<_, Error>(())).await),
            )
            .await;
        let _ = langfuse
            .agent("detached agent")
            .detached()
            .run(async |_| langfuse.tool("lookup").run(async |_| Ok::<_, Error>(())).await)
            .await;
    })
    .await;
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    let trace_name = |name| string_attribute(&named(&spans, name).attributes, "langfuse.trace.name");
    for name in ["support agent", "cache miss", "review", "grade", "answer"] {
        assert_eq!(trace_name(name), Some("support agent"), "{name}");
    }
    for name in ["named agent", "search"] {
        assert_eq!(trace_name(name), Some("support"), "{name}");
    }
    for name in ["propagating agent", "fetch"] {
        assert_eq!(trace_name(name), Some("propagated"), "{name}");
    }
    let host_trace_id = host.span("request").span_context.trace_id().to_string();
    for name in ["detached agent", "lookup"] {
        assert_eq!(trace_name(name), None, "{name}");
        assert_eq!(
            string_attribute(
                &named(&spans, name).attributes,
                "langfuse.trace.metadata.laravel_trace_id"
            ),
            Some(host_trace_id.as_str()),
            "{name}"
        );
    }
}

#[laravel::test]
async fn host_spans_are_never_exported_to_langfuse() {
    let host = Host::start();
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    host.in_request(async {
        let _ = langfuse
            .agent("support agent")
            .run(async |_| {
                async { langfuse.generation("answer").run(async |_| Ok::<_, Error>(())).await }
                    .instrument(tracing::info_span!("database query"))
                    .await
            })
            .await;
    })
    .await;
    langfuse.flush().await;

    let mut host_spans: Vec<_> = host.spans().into_iter().map(|span| span.name.into_owned()).collect();
    host_spans.sort_unstable();
    assert_eq!(host_spans, ["database query", "request"]);
    let mut exported: Vec<_> = exported_spans(&stub).into_iter().map(|span| span.name).collect();
    exported.sort_unstable();
    assert_eq!(exported, ["answer", "support agent"]);
}

#[laravel::test]
async fn carriers_carry_the_trace_defaults() {
    let host = Host::start();
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let carrier = host
        .in_request(
            langfuse
                .agent("support agent")
                .run_infallible(async |_| langfuse.carrier()),
        )
        .await
        .expect("a carrier inside an observation");
    langfuse
        .span("queued work")
        .continue_from(&carrier)
        .run_infallible(async |_| ())
        .await;
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    assert_eq!(
        string_attribute(&named(&spans, "queued work").attributes, "langfuse.trace.name"),
        Some("support agent")
    );
}
