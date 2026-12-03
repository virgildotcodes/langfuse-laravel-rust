mod support;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use langfuse::{Delivery, Error, Langfuse, LangfuseServiceProvider, Score, ScoreValue, TraceCarrier};
use laravel::time::Timestamp;
use opentelemetry::trace::{SpanId, TraceId};
use opentelemetry_proto::tonic::trace::v1::Span;
use serde_json::{Map, Value, json};
use support::stub::{Request, Response, Stub};
use support::{exporting_to, exporting_with, openapi};

const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
const OBSERVATION_ID: &str = "00f067aa0ba902b7";

fn score_requests(stub: &Stub) -> Vec<Request> {
    stub.requests()
        .into_iter()
        .filter(|request| request.path == "/api/public/scores")
        .collect()
}

/// Every score the stub received, in the order it received them, each request checked against the
/// pinned OpenAPI spec.
fn sent_scores(stub: &Stub) -> Vec<Map<String, Value>> {
    score_requests(stub)
        .iter()
        .inspect(|request| {
            openapi::check_request(&request.method, &request.path, &request.body)
                .unwrap_or_else(|problem| panic!("{problem}"));
        })
        .flat_map(|request| match request.json() {
            Value::Array(scores) => scores,
            body => panic!("expected an array of scores, got {body}"),
        })
        .map(|score| match score {
            Value::Object(score) => score,
            score => panic!("expected a score object, got {score}"),
        })
        .collect()
}

/// `score` without its generated id and timestamp.
fn described(score: &Map<String, Value>) -> Value {
    let mut score = score.clone();
    score.remove("id");
    score.remove("timestamp");
    Value::Object(score)
}

fn names(scores: &[Map<String, Value>]) -> Vec<&str> {
    scores.iter().map(|score| score["name"].as_str().unwrap()).collect()
}

fn exported_spans(stub: &Stub) -> Vec<Span> {
    stub.requests()
        .iter()
        .filter(|request| request.path == "/api/public/otel/v1/traces")
        .flat_map(|request| request.export().resource_spans)
        .flat_map(|resource| resource.scope_spans)
        .flat_map(|scope| scope.spans)
        .collect()
}

#[laravel::test]
async fn scores_are_sent_to_the_scores_endpoint() {
    let stub = Stub::answering([202]);
    let app = exporting_to(&stub)
        .with_env("LANGFUSE_TRACING_ENVIRONMENT", "staging")
        .create();
    let langfuse = app.resolve::<Langfuse>().await;
    let before = SystemTime::now();

    langfuse.score(
        Score::numeric("helpfulness", 0.9)
            .trace(TRACE_ID)
            .comment("Clear and correct")
            .metadata("reviewer", "qa"),
    );
    langfuse.score(Score::categorical("outcome", "resolved").session("chat-42"));
    langfuse.score(Score::text("notes", "Could be shorter.").observation(TRACE_ID, OBSERVATION_ID));
    let report = langfuse.flush().await;

    assert_eq!(
        report.scores,
        Delivery {
            sent: 3,
            failed: 0,
            rejected: 0
        }
    );
    let [request] = &score_requests(&stub)[..] else {
        panic!("expected one request, got {:?}", stub.requests());
    };
    assert_eq!(request.method, "POST");
    assert_eq!(
        request.header_values("authorization"),
        ["Basic cGstbGYtdGVzdDpzay1sZi10ZXN0"]
    );
    assert_eq!(request.header("content-type"), Some("application/json"));

    let scores = sent_scores(&stub);
    assert_eq!(
        scores.iter().map(described).collect::<Vec<_>>(),
        [
            json!({
                "traceId": TRACE_ID,
                "name": "helpfulness",
                "value": 0.9,
                "dataType": "NUMERIC",
                "comment": "Clear and correct",
                "metadata": {"reviewer": "qa"},
                "environment": "staging",
            }),
            json!({
                "sessionId": "chat-42",
                "name": "outcome",
                "value": "resolved",
                "dataType": "CATEGORICAL",
                "environment": "staging",
            }),
            json!({
                "traceId": TRACE_ID,
                "observationId": OBSERVATION_ID,
                "name": "notes",
                "value": "Could be shorter.",
                "dataType": "TEXT",
                "environment": "staging",
            }),
        ]
    );

    let mut ids: Vec<_> = scores.iter().map(|score| score["id"].as_str().unwrap()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 3);
    assert!(ids.iter().all(|id| !id.is_empty()));
    for score in &scores {
        let timestamp: Timestamp = score["timestamp"].as_str().unwrap().parse().unwrap();
        let timestamp = UNIX_EPOCH + Duration::from_millis(timestamp.as_millisecond().try_into().unwrap());
        assert!(timestamp + Duration::from_millis(1) >= before);
        assert!(timestamp <= SystemTime::now());
    }
}

#[laravel::test]
async fn observation_scores_target_their_observation() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let ids = langfuse
        .generation("answer")
        .run(async |generation| {
            generation.score(Score::numeric("relevance", 0.5));
            generation.score_trace(Score::categorical("outcome", "resolved"));
            Ok::<_, Error>((generation.trace_id(), generation.id()))
        })
        .await
        .unwrap();
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    let [answer] = &spans[..] else {
        panic!("expected one span, got {spans:?}");
    };
    let trace_id = TraceId::from_bytes(answer.trace_id.clone().try_into().unwrap()).to_string();
    let observation_id = SpanId::from_bytes(answer.span_id.clone().try_into().unwrap()).to_string();
    assert_eq!(ids, (trace_id.clone(), observation_id.clone()));

    let scores = sent_scores(&stub);
    assert_eq!(names(&scores), ["relevance", "outcome"]);
    assert_eq!(scores[0]["traceId"], json!(trace_id));
    assert_eq!(scores[0]["observationId"], json!(observation_id));
    assert_eq!(scores[1]["traceId"], json!(trace_id));
    assert_eq!(scores[1].get("observationId"), None);
}

#[laravel::test]
async fn boolean_scores_are_sent_as_numbers() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    langfuse.score(Score::boolean("correct", true).trace(TRACE_ID));
    langfuse.score(Score::boolean("toxic", false).trace(TRACE_ID));
    langfuse.flush().await;

    let scores = sent_scores(&stub);
    assert_eq!(names(&scores), ["correct", "toxic"]);
    assert_eq!(scores[0]["value"], json!(1));
    assert_eq!(scores[0]["dataType"], json!("BOOLEAN"));
    assert_eq!(scores[1]["value"], json!(0));
    assert_eq!(scores[1]["dataType"], json!("BOOLEAN"));
}

#[laravel::test]
async fn retried_scores_keep_their_id_and_timestamp() {
    let stub = Stub::answering([503, 202]);
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    langfuse.score(Score::numeric("helpfulness", 0.9).trace(TRACE_ID));
    let report = langfuse.flush().await;

    assert_eq!(
        report.scores,
        Delivery {
            sent: 1,
            failed: 0,
            rejected: 0
        }
    );
    let requests = score_requests(&stub);
    assert_eq!(requests.len(), 2);
    let (first, retry) = (requests[0].json(), requests[1].json());
    assert_eq!(first[0]["name"], json!("helpfulness"));
    assert_eq!(retry[0]["id"], first[0]["id"]);
    assert_eq!(retry[0]["timestamp"], first[0]["timestamp"]);
}

#[laravel::test]
async fn partially_accepted_batches_are_reported_not_retried() {
    let stub = Stub::responding([Response::status(207).body(
        "application/json",
        r#"{"accepted":1,"rejected":1,"errors":[{"message":"score config mismatch"}]}"#,
    )]);
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    langfuse.score(Score::numeric("helpfulness", 0.9).trace(TRACE_ID));
    langfuse.score(Score::categorical("outcome", "resolved").trace(TRACE_ID));
    let report = langfuse.flush().await;

    assert_eq!(
        report.scores,
        Delivery {
            sent: 1,
            failed: 0,
            rejected: 1
        }
    );
    assert_eq!(score_requests(&stub).len(), 1);
}

#[laravel::test]
async fn a_success_without_a_json_acknowledgement_counts_as_failed() {
    let stub =
        Stub::responding([Response::status(200).body("text/html", "<html><body>Sign in to continue</body></html>")]);
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    langfuse.score(Score::numeric("helpfulness", 0.9).trace(TRACE_ID));
    langfuse.score(Score::categorical("outcome", "resolved").trace(TRACE_ID));
    let report = langfuse.flush().await;

    assert_eq!(
        report.scores,
        Delivery {
            sent: 0,
            failed: 2,
            rejected: 0
        }
    );
    assert_eq!(score_requests(&stub).len(), 1);
}

#[laravel::test]
async fn a_partial_result_is_honoured_whatever_the_success_status() {
    let stub = Stub::responding([Response::status(200).body(
        "application/json",
        r#"{"accepted":1,"rejected":1,"errors":[{"message":"score config mismatch"}]}"#,
    )]);
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    langfuse.score(Score::numeric("helpfulness", 0.9).trace(TRACE_ID));
    langfuse.score(Score::categorical("outcome", "resolved").trace(TRACE_ID));
    let report = langfuse.flush().await;

    assert_eq!(
        report.scores,
        Delivery {
            sent: 1,
            failed: 0,
            rejected: 1
        }
    );
    assert_eq!(score_requests(&stub).len(), 1);
}

#[laravel::test]
async fn a_non_object_json_acknowledgement_accepts_every_score() {
    let stub = Stub::responding([Response::status(200).body("application/json", r#""ok""#)]);
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    langfuse.score(Score::numeric("helpfulness", 0.9).trace(TRACE_ID));
    langfuse.score(Score::categorical("outcome", "resolved").trace(TRACE_ID));
    let report = langfuse.flush().await;

    assert_eq!(
        report.scores,
        Delivery {
            sent: 2,
            failed: 0,
            rejected: 0
        }
    );
    assert_eq!(score_requests(&stub).len(), 1);
}

#[laravel::test]
async fn partial_results_with_unexpected_errors_are_still_counted() {
    let stub = Stub::responding([
        Response::status(207).body("application/json", r#"{"accepted":1,"rejected":1,"errors":[{}]}"#)
    ]);
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    langfuse.score(Score::numeric("helpfulness", 0.9).trace(TRACE_ID));
    langfuse.score(Score::categorical("outcome", "resolved").trace(TRACE_ID));
    let report = langfuse.flush().await;

    assert_eq!(
        report.scores,
        Delivery {
            sent: 1,
            failed: 0,
            rejected: 1
        }
    );
    assert_eq!(score_requests(&stub).len(), 1);
}

#[laravel::test]
async fn invalid_scores_are_dropped() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    for invalid in [
        Score::numeric("", 0.9).trace(TRACE_ID),
        Score::numeric("not a number", f64::NAN).trace(TRACE_ID),
        Score::numeric("infinite", f64::INFINITY).trace(TRACE_ID),
        Score::text("empty notes", "").trace(TRACE_ID),
        Score::text("long notes", "x".repeat(501)).trace(TRACE_ID),
        Score::categorical("no category", "").trace(TRACE_ID),
        Score::numeric("no target", 0.9),
        Score::numeric("empty session", 0.9).session(""),
    ] {
        langfuse.score(invalid);
    }
    langfuse.score(Score::text("longest notes", "x".repeat(500)).trace(TRACE_ID));
    let report = langfuse.flush().await;

    assert_eq!(names(&sent_scores(&stub)), ["longest notes"]);
    assert_eq!(
        report.scores,
        Delivery {
            sent: 1,
            failed: 0,
            rejected: 0
        }
    );
}

#[laravel::test]
async fn text_scores_are_limited_in_utf16_units() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    langfuse.score(Score::text("too long", format!("{}😀", "x".repeat(499))).trace(TRACE_ID));
    langfuse.score(Score::text("longest", "é".repeat(500)).trace(TRACE_ID));
    langfuse.flush().await;

    assert_eq!(names(&sent_scores(&stub)), ["longest"]);
}

#[laravel::test]
async fn dataset_run_scores_target_only_the_run() {
    let stub = Stub::start();
    let app = exporting_to(&stub)
        .with_env("LANGFUSE_TRACING_ENVIRONMENT", "staging")
        .create();
    let langfuse = app.resolve::<Langfuse>().await;
    let score = Score::numeric("accuracy", 0.75)
        .dataset_run("run-1")
        .comment("3 of 4 correct")
        .metadata("evaluator", json!({"kind": "exact match"}));

    assert_eq!(score.name(), "accuracy");
    assert_eq!(score.value(), &ScoreValue::Numeric(0.75));
    assert_eq!(score.comment_text(), Some("3 of 4 correct"));
    assert_eq!(
        Value::Object(score.metadata_map().clone()),
        json!({"evaluator": {"kind": "exact match"}})
    );
    langfuse.score(score);
    langfuse.score(Score::numeric("no run", 1.0).dataset_run(""));
    langfuse.flush().await;

    let scores = sent_scores(&stub);
    assert_eq!(
        scores.iter().map(described).collect::<Vec<_>>(),
        [json!({
            "datasetRunId": "run-1",
            "name": "accuracy",
            "value": 0.75,
            "dataType": "NUMERIC",
            "comment": "3 of 4 correct",
            "metadata": {"evaluator": {"kind": "exact match"}},
            "environment": "staging",
        })]
    );
}

#[laravel::test]
async fn dataset_run_scores_are_never_sampled_out() {
    let stub = Stub::start();
    let app = exporting_to(&stub).with_env("LANGFUSE_SAMPLE_RATE", "0").create();
    let langfuse = app.resolve::<Langfuse>().await;

    langfuse.score(Score::numeric("accuracy", 0.75).dataset_run("run-1"));
    langfuse.score(Score::numeric("dropped", 1.0).trace(TRACE_ID));
    langfuse.flush().await;

    assert_eq!(names(&sent_scores(&stub)), ["accuracy"]);
}

#[laravel::test]
async fn scores_carry_their_config_id() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    langfuse.score(
        Score::categorical("outcome", "resolved")
            .trace(TRACE_ID)
            .config_id("config-7"),
    );
    langfuse.score(Score::categorical("unconfigured", "resolved").trace(TRACE_ID));
    langfuse.flush().await;

    let scores = sent_scores(&stub);
    assert_eq!(names(&scores), ["outcome", "unconfigured"]);
    assert_eq!(scores[0]["configId"], json!("config-7"));
    assert_eq!(scores[1].get("configId"), None);
}

#[laravel::test]
async fn trace_scores_follow_the_current_traces_sampling_decision() {
    // At any rate below 1 this trace isn't sampled by its id.
    const UNRELATED_TRACE_ID: &str = "0000000000000001ffffffffffffffff";
    let carrier = |sampled: bool| -> TraceCarrier {
        serde_json::from_value(json!({
            "trace_id": TRACE_ID,
            "parent_span_id": OBSERVATION_ID,
            "sampled": sampled,
        }))
        .unwrap()
    };
    let (everything, nothing) = (Stub::start(), Stub::start());
    let everything_app = exporting_to(&everything).create();
    let nothing_app = exporting_to(&nothing).with_env("LANGFUSE_SAMPLE_RATE", "0").create();
    let all_sampled = everything_app.resolve::<Langfuse>().await;
    let none_sampled = nothing_app.resolve::<Langfuse>().await;

    all_sampled
        .span("job")
        .continue_from(&carrier(false))
        .run(async |job| {
            all_sampled.score(Score::numeric("unsampled trace", 1.0).trace(job.trace_id()));
            Ok::<_, Error>(())
        })
        .await
        .unwrap();
    none_sampled
        .span("job")
        .continue_from(&carrier(true))
        .run(async |job| {
            none_sampled.score(Score::numeric("sampled trace", 1.0).trace(job.trace_id()));
            none_sampled.score(Score::numeric("sampled observation", 1.0).observation(job.trace_id(), job.id()));
            none_sampled.score(Score::numeric("unrelated trace", 1.0).trace(UNRELATED_TRACE_ID));
            Ok::<_, Error>(())
        })
        .await
        .unwrap();
    all_sampled.flush().await;
    none_sampled.flush().await;

    assert!(sent_scores(&everything).is_empty());
    assert_eq!(names(&sent_scores(&nothing)), ["sampled trace", "sampled observation"]);
}

#[laravel::test]
async fn sampled_out_trace_scores_are_dropped_but_session_scores_are_sent() {
    // At a rate of 0.5 a trace is sampled when the low 64 bits of its id are below 2^63, as the
    // trace's observations are.
    const SAMPLED_TRACE_ID: &str = "00000000000000017fffffffffffffff";
    const UNSAMPLED_TRACE_ID: &str = "00000000000000018000000000000000";
    let (unsampled, halved) = (Stub::start(), Stub::start());
    let unsampled_app = exporting_to(&unsampled).with_env("LANGFUSE_SAMPLE_RATE", "0").create();
    let halved_app = exporting_to(&halved).with_env("LANGFUSE_SAMPLE_RATE", "0.5").create();
    let nothing_sampled = unsampled_app.resolve::<Langfuse>().await;
    let half_sampled = halved_app.resolve::<Langfuse>().await;

    nothing_sampled
        .agent("support agent")
        .run(async |agent| {
            agent.score(Score::numeric("relevance", 0.5));
            agent.score_trace(Score::numeric("helpfulness", 0.9));
            nothing_sampled.score(Score::numeric("feedback", 1.0).trace(agent.trace_id()));
            Ok::<_, Error>(())
        })
        .await
        .unwrap();
    nothing_sampled.score(Score::categorical("satisfaction", "high").session("chat-42"));
    half_sampled.score(Score::numeric("kept", 1.0).trace(SAMPLED_TRACE_ID));
    half_sampled.score(Score::numeric("dropped", 1.0).trace(UNSAMPLED_TRACE_ID));
    half_sampled.score(Score::numeric("dropped observation", 1.0).observation(UNSAMPLED_TRACE_ID, OBSERVATION_ID));
    nothing_sampled.flush().await;
    half_sampled.flush().await;

    assert!(exported_spans(&unsampled).is_empty());
    assert_eq!(names(&sent_scores(&unsampled)), ["satisfaction"]);
    assert_eq!(names(&sent_scores(&halved)), ["kept"]);
}

#[laravel::test]
async fn scores_dropped_from_a_full_queue_are_reported_as_failed() {
    // A batch of 1024 is held while 2048 more queue up and 10 more are dropped.
    let stub = Stub::responding([Response::status(202).after(Duration::from_secs(1))]);
    let app = exporting_to(&stub)
        .with_env("LANGFUSE_FLUSH_AT", "1024")
        .with_env("LANGFUSE_FLUSH_INTERVAL", "3600")
        .with_env("LANGFUSE_TIMEOUT", "5")
        .create();
    let langfuse = app.resolve::<Langfuse>().await;

    for _ in 0..1024 {
        langfuse.score(Score::numeric("held", 1.0).trace(TRACE_ID));
    }
    stub.wait_for(1);
    for _ in 0..2048 + 10 {
        langfuse.score(Score::numeric("queued", 1.0).trace(TRACE_ID));
    }
    let report = langfuse.flush().await;

    assert_eq!(
        report.scores,
        Delivery {
            sent: 1024 + 2048,
            failed: 10,
            rejected: 0
        }
    );
    assert_eq!(sent_scores(&stub).len(), 1024 + 2048);
}

/// How many scores each request to the scores endpoint carried.
fn batch_sizes(stub: &Stub) -> Vec<usize> {
    score_requests(stub)
        .iter()
        .map(|request| request.json().as_array().map_or(0, Vec::len))
        .collect()
}

#[laravel::test]
async fn more_than_100_scores_are_split_into_requests_of_100() {
    let stub = Stub::start();
    let app = exporting_to(&stub).with_env("LANGFUSE_FLUSH_INTERVAL", "3600").create();
    let langfuse = app.resolve::<Langfuse>().await;

    let expected: Vec<_> = (0..250).map(|index| format!("score {index}")).collect();
    for name in &expected {
        langfuse.score(Score::numeric(name, 1.0).trace(TRACE_ID));
    }
    let report = langfuse.flush().await;

    assert_eq!(
        report.scores,
        Delivery {
            sent: 250,
            failed: 0,
            rejected: 0
        }
    );
    assert_eq!(batch_sizes(&stub), [100, 100, 50]);
    assert_eq!(names(&sent_scores(&stub)), expected);
}

#[laravel::test]
async fn scores_over_4_mb_are_split_into_smaller_requests() {
    let stub = Stub::start();
    let app = exporting_to(&stub).with_env("LANGFUSE_FLUSH_INTERVAL", "3600").create();
    let langfuse = app.resolve::<Langfuse>().await;

    for name in ["first", "second", "third", "fourth", "fifth"] {
        langfuse.score(
            Score::numeric(name, 1.0)
                .trace(TRACE_ID)
                .metadata("notes", "x".repeat(1_500_000)),
        );
    }
    let report = langfuse.flush().await;

    assert_eq!(
        report.scores,
        Delivery {
            sent: 5,
            failed: 0,
            rejected: 0
        }
    );
    assert_eq!(batch_sizes(&stub), [2, 2, 1]);
    assert_eq!(
        names(&sent_scores(&stub)),
        ["first", "second", "third", "fourth", "fifth"]
    );
    for request in score_requests(&stub) {
        assert!(
            request.body.len() <= 4_000_000,
            "a request carried {} bytes",
            request.body.len()
        );
    }
}

#[laravel::test]
async fn the_mask_rewrites_score_metadata_but_not_comments_or_values() {
    let stub = Stub::start();
    let provider = LangfuseServiceProvider::default().mask(|metadata| match metadata {
        Value::Object(mut metadata) => {
            metadata.insert("email".into(), json!("[redacted]"));
            Value::Object(metadata)
        }
        other => other,
    });
    let app = exporting_with(&stub, provider).create();
    let langfuse = app.resolve::<Langfuse>().await;

    langfuse.score(
        Score::text("notes", "Wrote to ada@example.com")
            .trace(TRACE_ID)
            .comment("Reviewed by ada@example.com")
            .metadata("email", "ada@example.com")
            .metadata("attempt", 2),
    );
    langfuse.flush().await;

    let [score] = &sent_scores(&stub)[..] else {
        panic!("expected one score, got {:?}", stub.requests());
    };
    assert_eq!(score["metadata"], json!({"email": "[redacted]", "attempt": 2}));
    assert_eq!(score["value"], json!("Wrote to ada@example.com"));
    assert_eq!(score["comment"], json!("Reviewed by ada@example.com"));
}

#[laravel::test]
async fn a_failing_mask_replaces_all_score_metadata() {
    let stub = Stub::start();
    let provider = LangfuseServiceProvider::default().mask(|metadata| {
        assert!(
            !metadata.to_string().contains("4111"),
            "the mask can't handle card numbers"
        );
        metadata
    });
    let app = exporting_with(&stub, provider).create();
    let langfuse = app.resolve::<Langfuse>().await;

    langfuse.score(
        Score::numeric("charged", 1.0)
            .trace(TRACE_ID)
            .metadata("card", "4111 1111 1111 1111"),
    );
    langfuse.flush().await;

    let [score] = &sent_scores(&stub)[..] else {
        panic!("expected one score, got {:?}", stub.requests());
    };
    assert_eq!(
        score["metadata"],
        json!({"masked": "<fully masked due to failed mask function>"})
    );
    assert_eq!(score["value"], json!(1.0));
}

#[laravel::test]
async fn scores_do_not_follow_redirects() {
    let elsewhere = Stub::start();
    let stub =
        Stub::responding([Response::status(307).header("location", &format!("{}/api/public/scores", elsewhere.url()))]);
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    langfuse.score(Score::numeric("helpfulness", 0.9).trace(TRACE_ID));
    let report = langfuse.flush().await;

    assert_eq!(
        report.scores,
        Delivery {
            sent: 0,
            failed: 1,
            rejected: 0
        }
    );
    assert_eq!(score_requests(&stub).len(), 1);
    assert!(elsewhere.requests().is_empty());
}

#[laravel::test]
async fn every_batch_has_the_whole_timeout_when_langfuse_is_slow() {
    // Batches of 100 sent as they fill up, then by the flush, or all three by the flush.
    for flush_at in ["100", "512"] {
        let slow = Response::status(202).after(Duration::from_millis(600));
        let stub = Stub::responding(std::iter::repeat_n(slow, 3));
        let app = exporting_to(&stub)
            .with_env("LANGFUSE_FLUSH_AT", flush_at)
            .with_env("LANGFUSE_FLUSH_INTERVAL", "3600")
            .with_env("LANGFUSE_TIMEOUT", "1")
            .create();
        let langfuse = app.resolve::<Langfuse>().await;

        for _ in 0..250 {
            langfuse.score(Score::numeric("helpfulness", 0.9).trace(TRACE_ID));
        }
        let report = langfuse.flush().await;

        assert_eq!(
            report.scores,
            Delivery {
                sent: 250,
                failed: 0,
                rejected: 0
            },
            "LANGFUSE_FLUSH_AT={flush_at}"
        );
        assert_eq!(batch_sizes(&stub), [100, 100, 50], "LANGFUSE_FLUSH_AT={flush_at}");
    }
}
