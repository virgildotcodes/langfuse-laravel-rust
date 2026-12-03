mod support;

use std::time::{Duration, Instant};

use langfuse::{Delivery, Error, Langfuse, Score};
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use serde_json::Value;
use support::exporting_to;
use support::stub::{Response, Stub};

/// How long dropping the application waits for Langfuse at most.
const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(5);

/// A test application whose observations and scores wait an hour for their batch, so only a
/// flush or shutdown sends them.
fn holding_work(stub: &Stub) -> ApplicationBuilder {
    exporting_to(stub).with_env("LANGFUSE_FLUSH_INTERVAL", "3600")
}

/// Records an observation and a score, both called `name`.
async fn record(langfuse: &Langfuse, name: &'static str) {
    let _ = langfuse.span(name).run(async |_| Ok::<_, Error>(())).await;
    langfuse.score(Score::numeric(name, 1.0).session("chat-42"));
}

/// The names of the observations the stub has received.
fn observation_names(stub: &Stub) -> Vec<String> {
    stub.requests()
        .iter()
        .filter(|request| request.path == "/api/public/otel/v1/traces")
        .flat_map(|request| request.export().resource_spans)
        .flat_map(|resource| resource.scope_spans)
        .flat_map(|scope| scope.spans)
        .map(|span| span.name)
        .collect()
}

/// The names of the scores the stub has received.
fn score_names(stub: &Stub) -> Vec<String> {
    stub.requests()
        .iter()
        .filter(|request| request.path == "/api/public/scores")
        .flat_map(|request| match request.json() {
            Value::Array(scores) => scores,
            body => panic!("expected an array of scores, got {body}"),
        })
        .map(|score| score["name"].as_str().unwrap().to_owned())
        .collect()
}

/// Records work in an application on a runtime of its own, then shuts the runtime down, as a
/// one-off console command does before the application is dropped.
fn application_after_its_runtime(app: ApplicationBuilder) -> Application {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let app = runtime.block_on(async {
        let app = app.create();
        record(&*app.resolve::<Langfuse>().await, "pending").await;
        app
    });
    runtime.shutdown_timeout(Duration::from_secs(1));
    app
}

#[laravel::test]
async fn the_flush_tick_delivers_pending_work_and_keeps_the_client_usable() {
    let stub = Stub::start();
    let app = holding_work(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    record(&langfuse, "before").await;
    app.tick("langfuse:flush").await.unwrap();

    assert_eq!(observation_names(&stub), ["before"]);
    assert_eq!(score_names(&stub), ["before"]);

    record(&langfuse, "after").await;
    app.tick("langfuse:flush").await.unwrap();

    assert_eq!(observation_names(&stub), ["before", "after"]);
    assert_eq!(score_names(&stub), ["before", "after"]);
}

#[laravel::test]
async fn the_flush_tick_does_not_start_unused_ingestion() {
    let stub = Stub::start();
    let app = holding_work(&stub).create();

    app.tick("langfuse:flush").await.unwrap();

    assert!(stub.requests().is_empty());
    let langfuse = app.resolve::<Langfuse>().await;
    assert_eq!(langfuse.flush().await, Default::default());

    record(&langfuse, "first").await;
    langfuse.flush().await;

    assert_eq!(observation_names(&stub), ["first"]);
    assert_eq!(score_names(&stub), ["first"]);
}

#[laravel::test]
async fn shutting_down_delivers_pending_work() {
    let stub = Stub::start();
    let app = holding_work(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    record(&langfuse, "pending").await;
    langfuse.shutdown().await;

    assert_eq!(observation_names(&stub), ["pending"]);
    assert_eq!(score_names(&stub), ["pending"]);
}

#[laravel::test]
async fn shutting_down_before_recording_anything_stops_sending() {
    let stub = Stub::start();
    let app = holding_work(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    langfuse.shutdown().await;
    record(&langfuse, "late").await;
    let report = langfuse.flush().await;

    assert_eq!(report, Default::default());
    assert!(stub.requests().is_empty());
}

#[test]
fn dropping_the_application_delivers_pending_work() {
    let stub = Stub::start();
    let app = application_after_its_runtime(holding_work(&stub));
    assert!(stub.requests().is_empty());

    drop(app);

    assert_eq!(observation_names(&stub), ["pending"]);
    assert_eq!(score_names(&stub), ["pending"]);
}

#[test]
fn shutdown_gives_up_after_its_deadline() {
    let stub = Stub::responding([Response::stalled(), Response::stalled()]);
    let app = application_after_its_runtime(holding_work(&stub).with_env("LANGFUSE_TIMEOUT", "60"));

    let dropping = Instant::now();
    drop(app);
    let waited = dropping.elapsed();

    let mut sent: Vec<_> = stub.wait_for(2).into_iter().map(|request| request.path).collect();
    sent.sort();
    assert_eq!(sent, ["/api/public/otel/v1/traces", "/api/public/scores"]);
    assert!(
        waited < SHUTDOWN_DEADLINE + Duration::from_millis(1500),
        "dropping the application took {waited:?}"
    );
}

#[laravel::test]
async fn shutting_down_gives_a_request_no_more_than_the_timeout() {
    let stub = Stub::responding([Response::status(200).after(Duration::from_secs(2))]);
    let app = holding_work(&stub).with_env("LANGFUSE_TIMEOUT", "1").create();
    let langfuse = app.resolve::<Langfuse>().await;

    langfuse.score(Score::numeric("pending", 1.0).session("chat-42"));
    langfuse.shutdown().await;

    assert_eq!(
        langfuse.flush().await.scores,
        Delivery {
            sent: 0,
            failed: 1,
            rejected: 0
        }
    );
}

#[laravel::test]
async fn shutting_down_gives_up_on_observations_at_its_deadline() {
    let stub = Stub::responding([Response::stalled()]);
    let app = holding_work(&stub).with_env("LANGFUSE_TIMEOUT", "60").create();
    let langfuse = app.resolve::<Langfuse>().await;

    let _ = langfuse.span("pending").run(async |_| Ok::<_, Error>(())).await;
    langfuse.shutdown().await;
    tokio::time::sleep(Duration::from_millis(500)).await;

    assert_eq!(
        langfuse.flush().await.observations,
        Delivery {
            sent: 0,
            failed: 1,
            rejected: 0
        }
    );
}

/// The requests the stub received after `deadline`.
fn received_after(stub: &Stub, deadline: Instant) -> Vec<String> {
    stub.requests()
        .into_iter()
        .filter(|request| request.received_at > deadline)
        .map(|request| request.path)
        .collect()
}

#[laravel::test]
async fn shutting_down_starts_no_batch_of_scores_after_its_deadline() {
    let stub = Stub::responding([
        Response::status(200).after(SHUTDOWN_DEADLINE + Duration::from_secs(1)),
        Response::stalled(),
        Response::stalled(),
    ]);
    let app = exporting_to(&stub)
        .with_env("LANGFUSE_TIMEOUT", "60")
        .with_env("LANGFUSE_FLUSH_AT", "1")
        .create();
    let langfuse = app.resolve::<Langfuse>().await;

    for name in ["first", "second", "third"] {
        langfuse.score(Score::numeric(name, 1.0).session("chat-42"));
    }
    stub.wait_for(1);
    let shutting_down = Instant::now();
    langfuse.shutdown().await;
    let waited = shutting_down.elapsed();
    tokio::time::sleep_until((shutting_down + SHUTDOWN_DEADLINE + Duration::from_millis(2500)).into()).await;

    assert!(
        waited < SHUTDOWN_DEADLINE + Duration::from_millis(1500),
        "shutting down took {waited:?}"
    );
    assert_eq!(
        received_after(&stub, shutting_down + SHUTDOWN_DEADLINE),
        Vec::<String>::new()
    );
}

#[laravel::test]
async fn shutting_down_starts_no_retry_after_its_deadline() {
    let stub = Stub::responding([Response::status(503).header("retry-after", "7")]);
    let app = exporting_to(&stub)
        .with_env("LANGFUSE_TIMEOUT", "60")
        .with_env("LANGFUSE_FLUSH_AT", "1")
        .create();
    let langfuse = app.resolve::<Langfuse>().await;

    let _ = langfuse.span("refused").run(async |_| Ok::<_, Error>(())).await;
    stub.wait_for(1);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let shutting_down = Instant::now();
    langfuse.shutdown().await;
    tokio::time::sleep_until((shutting_down + SHUTDOWN_DEADLINE + Duration::from_millis(2500)).into()).await;

    assert_eq!(
        received_after(&stub, shutting_down + SHUTDOWN_DEADLINE),
        Vec::<String>::new()
    );
}
