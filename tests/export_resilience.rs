mod support;

use std::time::Duration;

use langfuse::{Error, FlushReport, Langfuse};
use opentelemetry_proto::tonic::collector::trace::v1::{ExportTracePartialSuccess, ExportTraceServiceResponse};
use prost::Message;
use support::exporting_to;
use support::stub::{Request, Response, Stub};

/// Roughly the most an export request may carry before it's split.
const REQUEST_LIMIT: usize = 4_000_000;

async fn finish_span(langfuse: &Langfuse, name: &'static str, input: String) {
    let _ = langfuse.span(name).input(input).run(async |_| Ok::<_, Error>(())).await;
}

fn span_names(request: &Request) -> Vec<String> {
    request
        .export()
        .resource_spans
        .iter()
        .flat_map(|resource_spans| &resource_spans.scope_spans)
        .flat_map(|scope_spans| &scope_spans.spans)
        .map(|span| span.name.clone())
        .collect()
}

#[laravel::test]
async fn unavailable_langfuse_is_retried_once_per_failure() {
    let stub = Stub::responding([
        Response::status(503).header("retry-after", "1"),
        Response::status(200).body("application/json", ""),
    ]);
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    finish_span(&langfuse, "lookup", "question".to_owned()).await;
    let report = langfuse.flush().await;

    assert_eq!(
        report,
        FlushReport {
            sent: 1,
            failed: 0,
            rejected: 0
        }
    );
    let requests = stub.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(span_names(&requests[0]), ["lookup"]);
    assert_eq!(span_names(&requests[1]), ["lookup"]);
    assert!(requests[1].received_at - requests[0].received_at >= Duration::from_secs(1));
}

#[laravel::test]
async fn client_errors_are_not_retried() {
    let stub = Stub::answering([400]);
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    finish_span(&langfuse, "lookup", "question".to_owned()).await;
    let report = langfuse.flush().await;

    assert_eq!(
        report,
        FlushReport {
            sent: 0,
            failed: 1,
            rejected: 0
        }
    );
    assert_eq!(stub.requests().len(), 1);
}

#[laravel::test]
async fn partial_success_is_reported_not_retried() {
    let partial_success = ExportTraceServiceResponse {
        partial_success: Some(ExportTracePartialSuccess {
            rejected_spans: 1,
            error_message: "one observation is invalid".to_owned(),
        }),
    };
    let stub =
        Stub::responding([Response::status(200).body("application/x-protobuf", partial_success.encode_to_vec())]);
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    finish_span(&langfuse, "valid", "question".to_owned()).await;
    finish_span(&langfuse, "invalid", "question".to_owned()).await;
    let report = langfuse.flush().await;

    assert_eq!(
        report,
        FlushReport {
            sent: 1,
            failed: 0,
            rejected: 1
        }
    );
    let requests = stub.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(span_names(&requests[0]), ["valid", "invalid"]);
}

#[laravel::test]
async fn large_batches_are_split() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    for name in ["first", "second", "third"] {
        finish_span(&langfuse, name, "x".repeat(1_500_000)).await;
    }
    let report = langfuse.flush().await;

    assert_eq!(
        report,
        FlushReport {
            sent: 3,
            failed: 0,
            rejected: 0
        }
    );
    let requests = stub.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(span_names(&requests[0]), ["first", "second"]);
    assert_eq!(span_names(&requests[1]), ["third"]);
    for request in &requests {
        assert!(request.export().encoded_len() <= REQUEST_LIMIT);
    }
}

#[laravel::test]
async fn an_oversized_span_is_sent_alone() {
    let stub = Stub::answering([200, 413, 200]);
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    finish_span(&langfuse, "before", "question".to_owned()).await;
    finish_span(&langfuse, "oversized", "x".repeat(5_000_000)).await;
    finish_span(&langfuse, "after", "question".to_owned()).await;
    let report = langfuse.flush().await;

    assert_eq!(
        report,
        FlushReport {
            sent: 2,
            failed: 1,
            rejected: 0
        }
    );
    let requests = stub.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(span_names(&requests[0]), ["before"]);
    assert_eq!(span_names(&requests[1]), ["oversized"]);
    assert_eq!(span_names(&requests[2]), ["after"]);
}
