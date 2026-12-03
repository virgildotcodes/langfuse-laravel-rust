//! An opt-in check of what a real Langfuse server makes of what this crate sends. It needs a
//! disposable project and runs only when asked for:
//!
//! ```sh
//! LANGFUSE_E2E_BASE_URL=.. LANGFUSE_E2E_PUBLIC_KEY=.. LANGFUSE_E2E_SECRET_KEY=.. cargo test --test e2e -- --ignored
//! ```

mod support;

use std::convert::Infallible;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use langfuse::{
    CursorPage, Delivery, Error, EvaluatorInput, ExperimentItem, ExperimentItemsQuery, ExperimentRunItem, FlushReport,
    ItemResult, Langfuse, NewDataset, NewDatasetItem, ObservationV2, ObservationsQuery, Score, ScoreRecord,
    ScoreSubject, ScoreSubjectFilter, ScoreValue, ScoresQuery, TraceAttributes,
};
use laravel::foundation::ApplicationBuilder;
use laravel::time::Timestamp;
use serde_json::{Value, json};
use support::host::Host;
use tokio::time::Instant;

const VARIABLES: [&str; 3] = [
    "LANGFUSE_E2E_BASE_URL",
    "LANGFUSE_E2E_PUBLIC_KEY",
    "LANGFUSE_E2E_SECRET_KEY",
];

const TRACE_NAME: &str = "langfuse-laravel-rust e2e";
const USER_ID: &str = "e2e-user";
const SCORE_NAME: &str = "e2e-helpfulness";

const CAPITALS: [(&str, &str, &str); 2] = [("France", "Paris", "Europe"), ("Japan", "Tokyo", "Asia")];
const ITEM_SCORE: &str = "e2e-exact";
const RUN_SCORE: &str = "e2e-accuracy";

/// How long to wait for Langfuse to make the observations and experiment items it ingested
/// readable.
const PATIENCE: Duration = Duration::from_secs(60);

/// How long to wait for scores, which Langfuse's score reads may show minutes after it stored
/// them.
const SCORE_PATIENCE: Duration = Duration::from_secs(10 * 60);

/// The server's base URL and keys, from the `LANGFUSE_E2E_*` variables.
fn server_settings() -> [String; 3] {
    let values = VARIABLES.map(|name| std::env::var(name).unwrap_or_default());
    let missing: Vec<_> = VARIABLES
        .iter()
        .zip(&values)
        .filter(|(_, value)| value.is_empty())
        .map(|(name, _)| *name)
        .collect();
    assert!(
        missing.is_empty(),
        "the end-to-end check needs a disposable Langfuse project: set {} (missing: {})",
        VARIABLES.join(", "),
        missing.join(", ")
    );
    values
}

/// A test application that sends to and reads from the server in `settings`.
fn server([base_url, public_key, secret_key]: &[String; 3]) -> ApplicationBuilder {
    support::configure().with_envs([
        ("LANGFUSE_BASE_URL", base_url.as_str()),
        ("LANGFUSE_PUBLIC_KEY", public_key.as_str()),
        ("LANGFUSE_SECRET_KEY", secret_key.as_str()),
    ])
}

/// What `read` returns once it has at least `expected` items, or as it is when `patience` runs
/// out, since Langfuse ingests asynchronously. A read still waiting at the deadline is given up
/// on, so a stalled response can't hang the check.
async fn eventually<T>(
    patience: Duration,
    expected: usize,
    mut read: impl AsyncFnMut() -> Result<Vec<T>, Error>,
) -> Vec<T> {
    let deadline = Instant::now() + patience;
    let mut delay = Duration::from_millis(500);
    let mut items = Vec::new();
    loop {
        match tokio::time::timeout_at(deadline, read()).await {
            Ok(read) => items = read.unwrap_or_else(|error| panic!("reading from Langfuse failed: {error}")),
            Err(_) => return items,
        }
        let now = Instant::now();
        if items.len() >= expected || now >= deadline {
            return items;
        }
        tokio::time::sleep(delay.min(deadline - now)).await;
        delay = (delay * 2).min(Duration::from_secs(8));
    }
}

/// Every item of the cursor pages `page` reads, from the first page on.
async fn every<T>(mut page: impl AsyncFnMut(Option<String>) -> Result<CursorPage<T>, Error>) -> Result<Vec<T>, Error> {
    let mut items = Vec::new();
    let mut cursor = None;
    loop {
        let page = page(cursor).await?;
        cursor = page.cursor().map(str::to_owned);
        items.extend(page.into_data());
        if cursor.is_none() {
            return Ok(items);
        }
    }
}

async fn observations(langfuse: &Langfuse, query: &ObservationsQuery) -> Result<Vec<ObservationV2>, Error> {
    every(async |cursor| {
        let query = cursor.map_or_else(|| query.clone(), |cursor| query.clone().cursor(cursor));
        langfuse.api().observations().get_many(query).await
    })
    .await
}

async fn scores(langfuse: &Langfuse, query: &ScoresQuery) -> Result<Vec<ScoreRecord>, Error> {
    every(async |cursor| {
        let query = cursor.map_or_else(|| query.clone(), |cursor| query.clone().cursor(cursor));
        langfuse.api().scores().get_many(query).await
    })
    .await
}

async fn experiment_items(langfuse: &Langfuse, query: &ExperimentItemsQuery) -> Result<Vec<ExperimentRunItem>, Error> {
    every(async |cursor| {
        let query = cursor.map_or_else(|| query.clone(), |cursor| query.clone().cursor(cursor));
        langfuse.api().experiments().items(query).await
    })
    .await
}

/// The one observation called `name`.
fn observation<'a>(observations: &'a [ObservationV2], name: &str) -> &'a ObservationV2 {
    let mut matching = observations
        .iter()
        .filter(|observation| observation.name() == Some(name));
    match (matching.next(), matching.next()) {
        (Some(observation), None) => observation,
        _ => panic!("expected one observation named {name:?}, got {observations:#?}"),
    }
}

/// An input or output read back, which the observations and experiment item APIs return as the
/// JSON text that was sent.
fn io(text: Option<&str>) -> Value {
    let text = text.unwrap_or_else(|| panic!("expected input or output as JSON text"));
    serde_json::from_str(text).unwrap_or_else(|error| panic!("input or output isn't JSON ({error}): {text}"))
}

/// `time` without what's finer than milliseconds, which Langfuse doesn't keep.
fn in_milliseconds(time: Timestamp) -> Timestamp {
    Timestamp::from_millisecond(time.as_millisecond()).expect("a time Langfuse can store")
}

#[laravel::test]
#[ignore = "sends to a real Langfuse project; run with LANGFUSE_E2E_* set and --ignored"]
async fn a_continued_host_trace_reaches_langfuse_as_sent() {
    let settings = server_settings();
    let host = Host::start();

    support::in_app(server(&settings), async |_, langfuse| {
        let started = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis();
        let session_id = format!("e2e-session-{started}");
        let attributes = TraceAttributes::new()
            .trace_name(TRACE_NAME)
            .user_id(USER_ID)
            .session_id(&session_id);

        // Boxed, as the request's future is large enough unoptimized to overflow a test thread's
        // stack inside the application's scope.
        let (trace_id, agent_id) = Box::pin(
            host.in_request(
                langfuse.propagate(
                    attributes,
                    langfuse
                        .agent("support agent")
                        .input(json!({"question": "Which plan am I on?"}))
                        .metadata("plan", "pro")
                        .metadata("flag", "true")
                        .metadata("count", "3")
                        .run_infallible(async |agent| {
                            let _ = langfuse
                                .generation("answer")
                                .model("gpt-4o")
                                .input("Which plan am I on?")
                                .run(async |generation| {
                                    langfuse
                                        .tool("lookup plan")
                                        .input(json!({"user": USER_ID}))
                                        .run_infallible(async |tool| tool.output(json!({"plan": "pro"})))
                                        .await;
                                    generation.output("You're on the Pro plan.");
                                    Ok::<_, Error>(())
                                })
                                .await;
                            agent.output(json!({"answer": "You're on the Pro plan."}));
                            agent.score(Score::numeric(SCORE_NAME, 0.75));
                            (agent.trace_id(), agent.id())
                        }),
                ),
            ),
        )
        .await;
        let delivered = |sent| Delivery {
            sent,
            ..Delivery::default()
        };
        assert_eq!(
            langfuse.flush().await,
            FlushReport {
                observations: delivered(3),
                scores: delivered(1),
            }
        );
        let request = host.span("request").span_context;
        assert_eq!(trace_id, request.trace_id().to_string());

        let query = ObservationsQuery::new()
            .trace_id(&trace_id)
            .fields("core")
            .fields("basic")
            .fields("io")
            .fields("metadata")
            .fields("trace_context");
        let observations = eventually(PATIENCE, 3, async || observations(langfuse, &query).await).await;
        let mut names: Vec<_> = observations
            .iter()
            .map(|observation| observation.name().unwrap_or_default())
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["answer", "lookup plan", "support agent"], "{observations:#?}");
        let agent = observation(&observations, "support agent");
        let generation = observation(&observations, "answer");
        let tool = observation(&observations, "lookup plan");
        assert_eq!(agent.id(), agent_id);
        assert_eq!(
            (agent.kind(), generation.kind(), tool.kind()),
            ("AGENT", "GENERATION", "TOOL")
        );
        assert_eq!(generation.parent_observation_id(), Some(agent.id()));
        assert_eq!(tool.parent_observation_id(), Some(generation.id()));

        // OQ1: the app root keeps its physical parent, the host span Langfuse never received, and
        // is still the trace's logical root.
        assert_eq!(
            agent.parent_observation_id(),
            Some(request.span_id().to_string().as_str())
        );
        assert_eq!(agent.is_root_observation(), Some(true));

        // OQ2: a continued host trace still shows the root's input and output and the trace
        // attributes every observation carries.
        assert_eq!(io(agent.input()), json!({"question": "Which plan am I on?"}));
        assert_eq!(io(agent.output()), json!({"answer": "You're on the Pro plan."}));
        for observation in [agent, generation, tool] {
            assert_eq!(
                (
                    observation.trace_name(),
                    observation.user_id(),
                    observation.session_id()
                ),
                (Some(TRACE_NAME), Some(USER_ID), Some(session_id.as_str())),
                "{:?} lacks the trace attributes",
                observation.name()
            );
        }

        // OQ2: metadata values are sent as plain strings (D8), as tests/attributes.rs checks, but
        // the observations API decodes each stored value as JSON when it can, falling back to the
        // string (`parseMetadataCHRecordToDomain` and `parseJsonPrioritised` in Langfuse 4.59.0),
        // so "true" and "3" come back as a boolean and a number.
        let metadata = agent.metadata().cloned().unwrap_or_default();
        assert_eq!(
            (&metadata["plan"], &metadata["flag"], &metadata["count"]),
            (&json!("pro"), &json!(true), &json!(3)),
            "{metadata:#}"
        );

        let query = ScoresQuery::new()
            .subject(ScoreSubjectFilter::Observation {
                trace_id: trace_id.clone(),
                observation_id: agent_id.clone(),
            })
            .name(SCORE_NAME)
            .fields("subject");
        let scores = eventually(SCORE_PATIENCE, 1, async || scores(langfuse, &query).await).await;
        let [score] = scores.as_slice() else {
            panic!("expected one score, got {scores:#?}");
        };
        assert_eq!(
            (score.name(), score.data_type(), score.value().as_f64()),
            (SCORE_NAME, "NUMERIC", Some(0.75))
        );
        assert_eq!(
            score.subject(),
            Some(&ScoreSubject::Observation {
                id: agent_id,
                trace_id: Some(trace_id),
            })
        );
    })
    .await;
}

#[laravel::test]
#[ignore = "sends to a real Langfuse project; run with LANGFUSE_E2E_* set and --ignored"]
async fn an_experiment_on_a_versioned_dataset_reaches_langfuse_as_sent() {
    let settings = server_settings();
    let base_url = settings[0].trim_end_matches('/').to_owned();
    let host = Host::start();

    support::in_app(server(&settings), async |_, langfuse| {
        let project = langfuse.auth_check().await.expect("Langfuse accepts the keys");
        let datasets = langfuse.datasets();
        let name = format!("langfuse-laravel-rust-e2e-{:032x}", rand::random::<u128>());
        let dataset = datasets
            .create(NewDataset::new(&name).description("langfuse-laravel-rust end-to-end check"))
            .await
            .expect("Langfuse creates the dataset");
        let mut item_ids = Vec::new();
        for (country, capital, continent) in CAPITALS {
            let item = NewDatasetItem::new(&name)
                .input(json!({"country": country}))
                .expected_output(json!({"capital": capital}))
                .metadata(json!({"continent": continent}));
            let item = datasets.upsert_item(item).await.expect("Langfuse adds the item");
            item_ids.push(item.id().to_owned());
        }
        let version = in_milliseconds(laravel::now().timestamp());
        let snapshot = datasets
            .get(&name)
            .version(version)
            .fetch()
            .await
            .expect("Langfuse has the dataset");
        assert_eq!(snapshot.version(), Some(version));
        assert_eq!(snapshot.items().len(), 2, "{snapshot:#?}");

        let result = Box::pin(
            host.in_request(
                langfuse
                    .experiment("capitals e2e")
                    .on(&snapshot)
                    .task(|item: ExperimentItem| async move {
                        let capital = CAPITALS
                            .iter()
                            .find(|(country, ..)| item.input["country"] == *country)
                            .map(|(_, capital, _)| *capital);
                        let answer = langfuse
                            .generation("answer")
                            .model("gpt-4o")
                            .input(&item.input)
                            .run_infallible(async |generation| {
                                let answer = json!({"capital": capital});
                                generation.output(&answer);
                                answer
                            })
                            .await;
                        Ok::<_, Infallible>(answer)
                    })
                    .evaluator("exact", |case: EvaluatorInput| async move {
                        Ok::<_, Infallible>(Score::boolean(ITEM_SCORE, case.output() == case.expected_output()))
                    })
                    .run_evaluator("accuracy", |items: Vec<ItemResult>| async move {
                        let exact = ScoreValue::Boolean(true);
                        let correct = items
                            .iter()
                            .filter(|item| item.scores().iter().any(|score| score.value() == &exact))
                            .count();
                        Ok::<_, Infallible>(Score::numeric(RUN_SCORE, correct as f64 / items.len().max(1) as f64))
                    })
                    .run(),
            ),
        )
        .await
        .expect("the experiment runs");
        assert!(
            result.failures().is_empty() && result.evaluator_failures().is_empty(),
            "{result:#?}"
        );
        assert_eq!(result.items().len(), 2, "{result:#?}");
        let experiment_id = result.experiment_id();
        let results_page = format!("{base_url}/project/{}/experiments/results?baseline=", project.id());
        assert!(
            result
                .experiment_url()
                .is_some_and(|url| url.starts_with(&results_page)),
            "{:?} doesn't link to {results_page}",
            result.experiment_url()
        );
        let host_trace_id = host.span("request").span_context.trace_id().to_string();

        let query = ExperimentItemsQuery::since(version)
            .experiment_id(experiment_id)
            .fields("core")
            .fields("dataset")
            .fields("io");
        let runs = eventually(PATIENCE, 2, async || experiment_items(langfuse, &query).await).await;
        assert_eq!(runs.len(), 2, "{runs:#?}");
        for item in result.items() {
            let run = runs
                .iter()
                .find(|run| run.experiment_item_id() == item.item_id())
                .unwrap_or_else(|| panic!("no run of item {} in {runs:#?}", item.item_id()));
            assert_eq!(run.id(), item.task_observation_id(), "{run:#?}");
            assert_eq!(run.trace_id(), item.trace_id(), "{run:#?}");
            assert_eq!(run.experiment_dataset_id(), Some(dataset.id()), "{run:#?}");
            assert_eq!(run.experiment_item_version(), Some(version), "{run:#?}");
            assert_eq!(Some(io(run.expected_output())), item.item().expected_output, "{run:#?}");
            assert_ne!(item.trace_id(), host_trace_id);

            let query = ObservationsQuery::new()
                .trace_id(item.trace_id())
                .fields("core")
                .fields("basic")
                .fields("metadata");
            let observations = eventually(PATIENCE, 5, async || observations(langfuse, &query).await).await;
            for observation in &observations {
                assert_eq!(observation.environment(), Some("sdk-experiment"), "{observation:#?}");
            }
            let generation = observation(&observations, "answer");
            assert_eq!(generation.kind(), "GENERATION");
            assert_eq!(generation.trace_id(), Some(item.trace_id()));
            assert_eq!(generation.parent_observation_id(), Some(item.task_observation_id()));
        }

        let query = ScoresQuery::new()
            .subject(ScoreSubjectFilter::Experiment(experiment_id.to_owned()))
            .fields("subject");
        let run_scores = eventually(SCORE_PATIENCE, 1, async || scores(langfuse, &query).await).await;
        let [run_score] = run_scores.as_slice() else {
            panic!("expected one run score, got {run_scores:#?}");
        };
        assert_eq!(
            (run_score.name(), run_score.data_type(), run_score.value().as_f64()),
            (RUN_SCORE, "NUMERIC", Some(1.0))
        );
        assert_eq!(
            run_score.subject(),
            Some(&ScoreSubject::Experiment {
                id: experiment_id.to_owned(),
            })
        );
        for item in result.items() {
            let query = ScoresQuery::new()
                .subject(ScoreSubjectFilter::Observation {
                    trace_id: item.trace_id().to_owned(),
                    observation_id: item.task_observation_id().to_owned(),
                })
                .fields("subject");
            let item_scores = eventually(SCORE_PATIENCE, 1, async || scores(langfuse, &query).await).await;
            let [score] = item_scores.as_slice() else {
                panic!("expected one score of item {}, got {item_scores:#?}", item.item_id());
            };
            assert_eq!(
                (score.name(), score.data_type(), score.value().as_bool()),
                (ITEM_SCORE, "BOOLEAN", Some(true))
            );
            assert_eq!(
                score.subject(),
                Some(&ScoreSubject::Observation {
                    id: item.task_observation_id().to_owned(),
                    trace_id: Some(item.trace_id().to_owned()),
                })
            );
        }

        // Langfuse has no API to delete a dataset, so the emptied, uniquely named dataset stays.
        for id in &item_ids {
            datasets.delete_item(id).await.expect("Langfuse deletes the item");
        }
    })
    .await;
}
