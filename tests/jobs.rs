mod support;

use langfuse::{Langfuse, TraceAttributes, TraceCarrier};
use laravel::container::Inject;
use laravel::queue::{Queueable, job};
use laravel::routing::Router;
use laravel::testing::prelude::*;
use opentelemetry_proto::tonic::trace::v1::Span;
use support::host::Host;
use support::stub::Stub;
use support::{bool_attribute, exported_spans, exporting_to, named, string_attribute};

#[derive(Queueable)]
struct SummarizeTicket {
    #[serde(default)]
    carrier: Option<TraceCarrier>,
}

#[job]
impl SummarizeTicket {
    async fn handle(self, langfuse: Inject<Langfuse>) {
        langfuse
            .agent("summarize")
            .continue_from(self.carrier.as_ref())
            .run_infallible(async |_| ())
            .await;
    }
}

/// Identifies the user, captures a carrier inside the `triage` observation, then dispatches the
/// job with it on the `sync` connection from inside a later `dispatch` observation. Responds with
/// the carrier as the job's payload holds it.
async fn summarize(langfuse: Inject<Langfuse>) -> laravel::Result<String> {
    langfuse.identify("user-1");
    let carrier = langfuse
        .propagate(
            TraceAttributes::new().session_id("ticket-7"),
            langfuse.span("triage").run_infallible(async |_| langfuse.carrier()),
        )
        .await;
    let payload = serde_json::to_string(&carrier).expect("a carrier serializes");

    langfuse
        .span("dispatch")
        .run(async |_| SummarizeTicket { carrier }.dispatch().on_connection("sync").await)
        .await?;
    Ok(payload)
}

fn routes(route: &mut Router) {
    route.post("/tickets/summary", summarize);
}

async fn dispatch_from_a_request(stub: &Stub) -> Vec<Span> {
    let app = exporting_to(stub)
        .with_routing(|routing, _| {
            routing.routes(routes);
        })
        .create();
    let langfuse = app.resolve::<Langfuse>().await;

    app.post("/tickets/summary").await.assert_ok().assert_dont_see("user-1");
    langfuse.flush().await;

    exported_spans(stub)
}

#[laravel::test]
async fn job_observations_continue_the_dispatching_trace() {
    let stub = Stub::start();

    let spans = dispatch_from_a_request(&stub).await;

    let (triage, dispatch, job) = (
        named(&spans, "triage"),
        named(&spans, "dispatch"),
        named(&spans, "summarize"),
    );
    assert_eq!(job.trace_id, triage.trace_id);
    assert_eq!(job.parent_span_id, triage.span_id);
    assert_ne!(job.parent_span_id, dispatch.span_id);
    assert_eq!(bool_attribute(&job.attributes, "langfuse.internal.is_app_root"), None);
    assert_eq!(string_attribute(&job.attributes, "session.id"), Some("ticket-7"));
}

#[laravel::test]
async fn request_identity_reaches_job_observations() {
    let stub = Stub::start();

    let spans = dispatch_from_a_request(&stub).await;

    let job = named(&spans, "summarize");
    assert_eq!(string_attribute(&job.attributes, "user.id"), Some("user-1"));
}

#[laravel::test]
async fn an_explicit_carrier_wins_over_a_host_span() {
    let host = Host::start();
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;
    let carrier = langfuse
        .span("triage")
        .run_infallible(async |_| langfuse.carrier())
        .await;

    host.in_request(
        langfuse
            .agent("summarize")
            .continue_from(carrier.as_ref())
            .run_infallible(async |_| ()),
    )
    .await;
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    let (triage, job) = (named(&spans, "triage"), named(&spans, "summarize"));
    let request = host.span("request");
    assert_eq!(job.trace_id, triage.trace_id);
    assert_ne!(job.trace_id, request.span_context.trace_id().to_bytes());
    assert_eq!(job.parent_span_id, triage.span_id);
    assert_eq!(bool_attribute(&job.attributes, "langfuse.internal.is_app_root"), None);
}
