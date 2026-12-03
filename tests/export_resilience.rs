mod support;

use std::time::Duration;

use langfuse::{Delivery, Error, Langfuse};
use opentelemetry_proto::tonic::collector::trace::v1::{ExportTracePartialSuccess, ExportTraceServiceResponse};
use prost::Message;
use support::stub::{Request, Response, Stub};
use support::{exporting_to, logs};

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
        report.observations,
        Delivery {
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
        report.observations,
        Delivery {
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
        report.observations,
        Delivery {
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
async fn an_undecodable_protobuf_acknowledgement_counts_as_failed() {
    let partial_success = ExportTraceServiceResponse {
        partial_success: Some(ExportTracePartialSuccess {
            rejected_spans: 1,
            error_message: "one observation is invalid".to_owned(),
        }),
    };
    let mut truncated = partial_success.encode_to_vec();
    truncated.pop();
    let stub = Stub::responding([Response::status(200).body("application/x-protobuf", truncated)]);
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    finish_span(&langfuse, "lookup", "question".to_owned()).await;
    let report = langfuse.flush().await;

    assert_eq!(
        report.observations,
        Delivery {
            sent: 0,
            failed: 1,
            rejected: 0
        }
    );
    assert_eq!(stub.requests().len(), 1);
}

#[laravel::test]
async fn a_differently_cased_protobuf_content_type_is_decoded() {
    let partial_success = ExportTraceServiceResponse {
        partial_success: Some(ExportTracePartialSuccess {
            rejected_spans: 1,
            error_message: "one observation is invalid".to_owned(),
        }),
    };
    let stub =
        Stub::responding([Response::status(200).body("Application/X-Protobuf", partial_success.encode_to_vec())]);
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    finish_span(&langfuse, "valid", "question".to_owned()).await;
    finish_span(&langfuse, "invalid", "question".to_owned()).await;
    let report = langfuse.flush().await;

    assert_eq!(
        report.observations,
        Delivery {
            sent: 1,
            failed: 0,
            rejected: 1
        }
    );
}

#[laravel::test]
async fn a_partial_success_warning_without_rejections_is_logged() {
    const REASON: &str = "observation timestamps were adjusted for a skewed clock";
    logs::capture();
    let warning = ExportTraceServiceResponse {
        partial_success: Some(ExportTracePartialSuccess {
            rejected_spans: 0,
            error_message: REASON.to_owned(),
        }),
    };
    let stub = Stub::responding([Response::status(200).body("application/x-protobuf", warning.encode_to_vec())]);
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    finish_span(&langfuse, "lookup", "question".to_owned()).await;
    let report = langfuse.flush().await;

    assert_eq!(
        report.observations,
        Delivery {
            sent: 1,
            failed: 0,
            rejected: 0
        }
    );
    let warnings = logs::warnings();
    assert!(
        warnings.iter().any(|warning| warning.contains(REASON)),
        "expected a warning with {REASON:?}, got {warnings:?}"
    );
}

#[laravel::test]
async fn an_empty_protobuf_acknowledgement_is_accepted() {
    let stub = Stub::responding([Response::status(200).body("application/x-protobuf", Vec::new())]);
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    finish_span(&langfuse, "lookup", "question".to_owned()).await;
    let report = langfuse.flush().await;

    assert_eq!(
        report.observations,
        Delivery {
            sent: 1,
            failed: 0,
            rejected: 0
        }
    );
    assert_eq!(stub.requests().len(), 1);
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
        report.observations,
        Delivery {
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
        report.observations,
        Delivery {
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

#[laravel::test]
async fn an_absurd_retry_after_fails_the_export_and_keeps_exporting() {
    let stub = Stub::responding([Response::status(503).header("retry-after", &u64::MAX.to_string())]);
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    finish_span(&langfuse, "refused", "question".to_owned()).await;
    let refused = langfuse.flush().await;
    finish_span(&langfuse, "accepted", "question".to_owned()).await;
    let accepted = langfuse.flush().await;

    assert_eq!(
        (refused.observations, accepted.observations),
        (
            Delivery {
                sent: 0,
                failed: 1,
                rejected: 0
            },
            Delivery {
                sent: 1,
                failed: 0,
                rejected: 0
            }
        )
    );
    let requests = stub.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(span_names(&requests[1]), ["accepted"]);
}

#[laravel::test]
async fn many_immediate_retries_keep_exporting() {
    let unavailable = Response::status(503).header("retry-after", "0");
    let stub = Stub::responding(std::iter::repeat_n(unavailable, 70));
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    finish_span(&langfuse, "lookup", "question".to_owned()).await;
    let report = langfuse.flush().await;

    assert_eq!(
        report.observations,
        Delivery {
            sent: 1,
            failed: 0,
            rejected: 0
        }
    );
    assert_eq!(stub.requests().len(), 71);
}

#[laravel::test]
async fn observations_dropped_from_a_full_queue_are_reported_as_failed() {
    // A batch of 1024 is held while the queue's 2048 places fill up and 10 more are dropped.
    let stub = Stub::responding([Response::status(200).after(Duration::from_secs(1))]);
    let app = exporting_to(&stub)
        .with_env("LANGFUSE_FLUSH_AT", "1024")
        .with_env("LANGFUSE_FLUSH_INTERVAL", "3600")
        .with_env("LANGFUSE_TIMEOUT", "5")
        .create();
    let langfuse = app.resolve::<Langfuse>().await;

    for _ in 0..1024 {
        finish_span(&langfuse, "held", "question".to_owned()).await;
    }
    stub.wait_for(1);
    for _ in 0..2048 + 10 {
        finish_span(&langfuse, "queued", "question".to_owned()).await;
    }
    let report = langfuse.flush().await;

    assert_eq!(
        report.observations,
        Delivery {
            sent: 1024 + 2048,
            failed: 10,
            rejected: 0
        }
    );
    let delivered: usize = stub.requests().iter().map(|request| span_names(request).len()).sum();
    assert_eq!(delivered, 1024 + 2048);
}

#[laravel::test]
async fn every_request_of_a_split_batch_has_the_whole_timeout_when_langfuse_is_slow() {
    let slow = Response::status(200).after(Duration::from_millis(600));
    let stub = Stub::responding(std::iter::repeat_n(slow, 3));
    let app = exporting_to(&stub)
        .with_env("LANGFUSE_FLUSH_INTERVAL", "3600")
        .with_env("LANGFUSE_TIMEOUT", "1")
        .create();
    let langfuse = app.resolve::<Langfuse>().await;

    for name in ["first", "second", "third"] {
        finish_span(&langfuse, name, "x".repeat(2_000_000)).await;
    }
    let report = langfuse.flush().await;

    assert_eq!(
        report.observations,
        Delivery {
            sent: 3,
            failed: 0,
            rejected: 0
        }
    );
    let sent: Vec<_> = stub.requests().iter().flat_map(span_names).collect();
    assert_eq!(sent, ["first", "second", "third"]);
}

#[laravel::test]
async fn flushing_waits_for_every_queued_observation_when_langfuse_is_slow() {
    // Eight requests of 700 ms each outlast both the timeout and the processor's own 5 s wait.
    let slow = Response::status(200).after(Duration::from_millis(700));
    let stub = Stub::responding(std::iter::repeat_n(slow, 8));
    let app = exporting_to(&stub)
        .with_env("LANGFUSE_FLUSH_AT", "1")
        .with_env("LANGFUSE_TIMEOUT", "1")
        .create();
    let langfuse = app.resolve::<Langfuse>().await;

    for _ in 0..8 {
        finish_span(&langfuse, "lookup", "question".to_owned()).await;
    }
    let report = langfuse.flush().await;

    assert_eq!(
        report.observations,
        Delivery {
            sent: 8,
            failed: 0,
            rejected: 0
        }
    );
    assert_eq!(stub.requests().len(), 8);
}
