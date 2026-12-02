mod support;

use langfuse::{Error, Langfuse};
use opentelemetry_proto::tonic::trace::v1::Span;
use serde_json::json;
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

fn named<'a>(spans: &'a [Span], name: &str) -> &'a Span {
    let mut matching = spans.iter().filter(|span| span.name == name);
    match (matching.next(), matching.next()) {
        (Some(span), None) => span,
        _ => panic!("expected one span named {name:?}, got {spans:?}"),
    }
}

fn assert_child_of(child: &Span, parent: &Span) {
    assert_eq!(
        child.trace_id, parent.trace_id,
        "{} isn't in {}'s trace",
        child.name, parent.name
    );
    assert_eq!(
        child.parent_span_id, parent.span_id,
        "{} isn't a child of {}",
        child.name, parent.name
    );
}

#[laravel::test]
async fn child_observations_share_the_trace_and_parent() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let _ = langfuse
        .agent("support agent")
        .run(async |_| {
            langfuse.generation("answer").run(async |_| Ok::<_, Error>(())).await?;
            langfuse.tool("search").run(async |_| Ok::<_, Error>(())).await
        })
        .await;
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    assert_eq!(spans.len(), 3);
    let agent = named(&spans, "support agent");
    assert!(agent.parent_span_id.is_empty());
    for child in [named(&spans, "answer"), named(&spans, "search")] {
        assert_child_of(child, agent);
        assert_ne!(child.span_id, agent.span_id);
        assert!(child.start_time_unix_nano >= agent.start_time_unix_nano);
        assert!(child.end_time_unix_nano <= agent.end_time_unix_nano);
    }
}

async fn branch(langfuse: &Langfuse, name: &'static str, leaf: &'static str) -> Result<(), Error> {
    langfuse
        .chain(name)
        .run(async |_| {
            // Lets the other branch start before this one creates its leaf.
            tokio::task::yield_now().await;
            langfuse.tool(leaf).run(async |_| Ok::<_, Error>(())).await
        })
        .await
}

#[laravel::test]
async fn interleaved_siblings_keep_their_own_parent() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let _ = langfuse
        .agent("planner")
        .run(async |_| {
            let (left, right) = tokio::join!(
                branch(&langfuse, "left", "left leaf"),
                branch(&langfuse, "right", "right leaf")
            );
            left.and(right)
        })
        .await;
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    assert_eq!(spans.len(), 5);
    let planner = named(&spans, "planner");
    assert_child_of(named(&spans, "left"), planner);
    assert_child_of(named(&spans, "right"), planner);
    assert_child_of(named(&spans, "left leaf"), named(&spans, "left"));
    assert_child_of(named(&spans, "right leaf"), named(&spans, "right"));
}

#[laravel::test]
async fn carried_spawns_keep_the_parent() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    app.scope(async || {
        langfuse
            .span("request")
            .run(async |_| {
                let background = langfuse.clone();
                laravel::task::spawn(
                    langfuse.carry(async move { background.tool("enrich").run(async |_| Ok::<_, Error>(())).await }),
                )
                .await
                .unwrap()
            })
            .await
    })
    .await
    .unwrap();
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    assert_eq!(spans.len(), 2);
    assert_child_of(named(&spans, "enrich"), named(&spans, "request"));
}

#[laravel::test]
async fn uncarried_tokio_spawns_start_a_new_trace() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    langfuse
        .span("request")
        .run(async |_| {
            let background = langfuse.clone();
            tokio::spawn(async move { background.tool("enrich").run(async |_| Ok::<_, Error>(())).await })
                .await
                .unwrap()
        })
        .await
        .unwrap();
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    let (request, enrich) = (named(&spans, "request"), named(&spans, "enrich"));
    assert!(enrich.parent_span_id.is_empty());
    assert_ne!(enrich.trace_id, request.trace_id);
}

#[laravel::test]
async fn every_kind_exports_its_type() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let _ = langfuse.span("span").run(async |_| Ok::<_, Error>(())).await;
    let _ = langfuse
        .generation("generation")
        .run(async |_| Ok::<_, Error>(()))
        .await;
    langfuse.event("event", json!({"step": 1}));
    let _ = langfuse.embedding("embedding").run(async |_| Ok::<_, Error>(())).await;
    let _ = langfuse.agent("agent").run(async |_| Ok::<_, Error>(())).await;
    let _ = langfuse.tool("tool").run(async |_| Ok::<_, Error>(())).await;
    let _ = langfuse.chain("chain").run(async |_| Ok::<_, Error>(())).await;
    let _ = langfuse.retriever("retriever").run(async |_| Ok::<_, Error>(())).await;
    let _ = langfuse.guardrail("guardrail").run(async |_| Ok::<_, Error>(())).await;
    let _ = langfuse.evaluator("evaluator").run(async |_| Ok::<_, Error>(())).await;
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    let mut types: Vec<(&str, &str)> = spans
        .iter()
        .map(|span| {
            let kind = string_attribute(&span.attributes, "langfuse.observation.type").unwrap();
            (span.name.as_str(), kind)
        })
        .collect();
    types.sort_unstable();
    assert_eq!(
        types,
        [
            ("agent", "agent"),
            ("chain", "chain"),
            ("embedding", "embedding"),
            ("evaluator", "evaluator"),
            ("event", "event"),
            ("generation", "generation"),
            ("guardrail", "guardrail"),
            ("retriever", "retriever"),
            ("span", "span"),
            ("tool", "tool"),
        ]
    );
}

#[laravel::test]
async fn events_are_zero_duration_children() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let _ = langfuse
        .span("lookup")
        .run(async |lookup| {
            lookup.event("cache miss", json!({"key": "paris"}));
            // The event is exported without waiting for the lookup to end.
            langfuse.flush().await;
            assert_eq!(exported_spans(&stub).len(), 1);
            Ok::<_, Error>(())
        })
        .await;
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    let event = named(&spans, "cache miss");
    assert_child_of(event, named(&spans, "lookup"));
    assert_eq!(
        string_attribute(&event.attributes, "langfuse.observation.type"),
        Some("event")
    );
    assert_eq!(
        string_attribute(&event.attributes, "langfuse.observation.input"),
        Some(r#"{"key":"paris"}"#)
    );
    assert_eq!(event.start_time_unix_nano, event.end_time_unix_nano);
}
