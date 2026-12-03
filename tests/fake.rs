mod support;

use langfuse::{
    ChatEntry, ChatMessage, DatasetItemStatus, DatasetSnapshot, Error, EvaluatorInput, ExperimentItem, ItemResult,
    Kind, Langfuse, NewDataset, NewDatasetItem, Prompt, PromptSelection, RecordedObservation, Score, ScoreValue,
};
use laravel::container::Inject;
use laravel::routing::Router;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::json;
use support::{configure, in_app, logs};

const TRACE_ID: &str = "0af7651916cd43dd8448eb211c80319c";

/// Answers a support question with a generation inside a `support` agent, scoring both.
async fn answer(langfuse: Inject<Langfuse>) -> String {
    langfuse.identify("user-1");
    langfuse
        .agent("support")
        .run_infallible(async |agent| {
            let answer = langfuse
                .generation("answer")
                .model("gpt-4o")
                .input(json!({"question": "Where is my refund?"}))
                .metadata("plan", "pro")
                .run_infallible(async |generation| {
                    generation.output("It's on its way.");
                    generation.score(Score::boolean("correct", true));
                    "It's on its way.".to_owned()
                })
                .await;
            agent.score_trace(Score::numeric("helpfulness", 0.9));
            answer
        })
        .await
}

/// The `capitals` dataset's id, which, with [`PROJECT_ID`] and the run name `my-run`, gives the
/// stable experiment id of the cross-SDK golden vectors.
const DATASET_ID: &str = "cm9x1dataset0000000000001";

const PROJECT_ID: &str = "7a88fb47-b4e2-43b8-a06c-a5ce950dc53a";

/// The `capitals` dataset: France, with an id, expected output and metadata, and Japan, with only
/// an input and the wrong expected output.
fn capitals() -> DatasetSnapshot {
    DatasetSnapshot::stub(
        "capitals",
        [
            NewDatasetItem::new("capitals")
                .id("france")
                .input("France")
                .expected_output("Paris")
                .metadata(json!({"continent": "Europe"})),
            NewDatasetItem::new("capitals").input("Japan").expected_output("Kyoto"),
        ],
    )
    .with_id(DATASET_ID)
}

/// The capital of the country an item names.
async fn capital(item: ExperimentItem) -> Result<&'static str, String> {
    match item.input.as_str() {
        Some("France") => Ok("Paris"),
        Some("Japan") => Ok("Tokyo"),
        _ => Err(format!("no capital is known for {}", item.input)),
    }
}

/// Runs the `capitals` experiment on the stubbed dataset, scoring each item and the run, and
/// answers with its id and link.
async fn evaluate(langfuse: Inject<Langfuse>) -> String {
    let capitals = langfuse.datasets().get("capitals").fetch().await.unwrap();
    let result = langfuse
        .experiment("capitals")
        .run_name("my-run")
        .on(&capitals)
        .task(capital)
        .evaluator("exact", |case: EvaluatorInput| async move {
            Ok::<_, Error>(Score::boolean("exact", case.output() == case.expected_output()))
        })
        .run_evaluator("coverage", |items: Vec<ItemResult>| async move {
            Ok::<_, Error>(Score::numeric("coverage", items.len() as f64))
        })
        .run()
        .await
        .unwrap();
    format!(
        "{} {}",
        result.experiment_id(),
        result.experiment_url().unwrap_or("unlinked")
    )
}

fn routes(route: &mut Router) {
    route.post("/answers", answer);
    route.post("/evaluations", evaluate);
}

/// A test application without Langfuse keys, as a host application's tests run.
fn app() -> Application {
    configure()
        .with_routing(|routing, _| {
            routing.routes(routes);
        })
        .create()
}

#[laravel::test]
async fn the_fake_records_observations_from_a_route() {
    let app = app();
    let langfuse = app.swap(Langfuse::fake());

    app.post("/answers").await.assert_ok().assert_see("It's on its way.");

    let agent = langfuse
        .observations()
        .into_iter()
        .find(|observation| observation.name() == "support")
        .expect("the agent was recorded");
    assert_eq!(agent.kind(), Kind::Agent);
    assert_eq!(agent.parent_id(), None);
    langfuse.assert_observed("support").assert_observed_where(|generation| {
        generation.name() == "answer"
            && generation.kind() == Kind::Generation
            && generation.model() == Some("gpt-4o")
            && generation.input() == Some(&json!({"question": "Where is my refund?"}))
            && generation.output() == Some(&json!("It's on its way."))
            && generation.metadata("plan") == Some("pro")
            && generation.user_id() == Some("user-1")
            && generation.trace_id() == agent.trace_id()
            && generation.parent_id() == Some(agent.id())
    });
}

#[laravel::test]
async fn the_fake_records_scores() {
    let app = app();
    let langfuse = app.swap(Langfuse::fake());

    app.post("/answers").await.assert_ok();
    langfuse.score(Score::categorical("outcome", "resolved").trace(TRACE_ID));

    langfuse
        .assert_scored("correct")
        .assert_scored("helpfulness")
        .assert_scored("outcome");
}

#[laravel::test]
#[should_panic(expected = "no observation named \"refund\" was recorded; recorded observations: [\"support\"")]
async fn failed_assertions_list_what_was_recorded() {
    let langfuse = Langfuse::fake();

    langfuse.agent("support").run_infallible(async |_| ()).await;

    langfuse.assert_observed("refund");
}

#[laravel::test]
async fn the_fake_serves_stubbed_prompts() {
    let app = configure().create();
    app.swap(
        Langfuse::fake()
            .with_prompt("support", "You are helpful.")
            .with_chat_prompt(
                "triage",
                [ChatEntry::Message(ChatMessage::new("system", "Sort {{ticket}}."))],
            ),
    );
    let langfuse = app.resolve::<Langfuse>().await;

    let support = langfuse
        .prompts()
        .get("support")
        .fetch()
        .await
        .expect("support is stubbed");
    let Prompt::Text(text) = &support else {
        panic!("expected a text prompt, got {support:?}");
    };
    assert_eq!(text.template(), "You are helpful.");
    assert_eq!(
        (support.version(), support.labels()),
        (1, &["production".to_owned()][..])
    );
    assert!(!support.is_fallback());

    let triage = langfuse
        .prompts()
        .get("triage")
        .version(1)
        .fetch()
        .await
        .expect("triage is stubbed");
    let Prompt::Chat(chat) = &triage else {
        panic!("expected a chat prompt, got {triage:?}");
    };
    assert_eq!(
        chat.entries(),
        [ChatEntry::Message(ChatMessage::new("system", "Sort {{ticket}}."))]
    );

    let missing = langfuse.prompts().get("refunds").fetch().await;
    assert!(
        matches!(
            &missing,
            Err(Error::PromptNotFound { name, selection: PromptSelection::Label(label) })
                if name == "refunds" && label == "production"
        ),
        "expected the prompt not to be found, got {missing:?}"
    );
}

#[laravel::test]
async fn open_observations_are_not_reported() {
    let langfuse = Langfuse::fake();

    let support = langfuse.agent("support").start();
    langfuse.assert_nothing_observed();

    support.child(langfuse.tool("lookup")).end();
    langfuse.assert_observed("lookup");
    assert!(
        langfuse
            .observations()
            .iter()
            .all(|observation| observation.name() != "support"),
        "the open agent was reported: {:?}",
        langfuse.observations()
    );

    support.end();
    langfuse.assert_observed("support");
}

#[laravel::test]
async fn the_fake_serves_stubbed_dataset_snapshots() {
    let app = configure().create();
    app.swap(Langfuse::fake().with_dataset(capitals()));
    let langfuse = app.resolve::<Langfuse>().await;

    let latest = langfuse.datasets().get("capitals").fetch().await.unwrap();
    assert_eq!(
        (latest.dataset().id(), latest.dataset().name()),
        (DATASET_ID, "capitals")
    );
    assert_eq!(latest.version(), None);
    let [france, japan] = latest.items() else {
        panic!("expected two items, got {:?}", latest.items());
    };
    assert_eq!(
        (france.id(), france.input(), france.expected_output(), france.metadata()),
        (
            "france",
            Some(&json!("France")),
            Some(&json!("Paris")),
            Some(&json!({"continent": "Europe"}))
        )
    );
    assert_eq!((japan.id(), japan.input()), ("item-2", Some(&json!("Japan"))));
    for item in latest.items() {
        assert_eq!(
            (item.dataset_id(), item.dataset_name(), item.status()),
            (DATASET_ID, "capitals", DatasetItemStatus::Active)
        );
    }

    let version: Timestamp = "2026-01-03T03:04:05Z".parse().unwrap();
    let versioned = langfuse
        .datasets()
        .get("capitals")
        .version(version)
        .fetch()
        .await
        .unwrap();
    assert_eq!(versioned.version(), Some(version));
    assert_eq!(versioned.items(), latest.items());

    let missing = langfuse.datasets().get("refunds").fetch().await;
    assert!(
        matches!(&missing, Err(Error::NotFound { resource: "dataset", name }) if name == "refunds"),
        "expected the dataset not to be found, got {missing:?}"
    );
}

fn named(observations: &[RecordedObservation], name: &str) -> Vec<RecordedObservation> {
    observations
        .iter()
        .filter(|observation| observation.name() == name)
        .cloned()
        .collect()
}

#[laravel::test]
async fn experiments_run_against_the_fake() {
    logs::capture();
    let app = app();
    let langfuse = app.swap(Langfuse::fake().with_dataset(capitals()).with_project_id(PROJECT_ID));

    app.post("/evaluations").await.assert_ok().assert_see(
        "a1164c0f238e4173 https://cloud.langfuse.com/project/7a88fb47-b4e2-43b8-a06c-a5ce950dc53a\
         /experiments/results?baseline=a1164c0f238e4173",
    );

    let observations = langfuse.observations();
    let tasks = named(&observations, "experiment-item-task");
    assert_eq!(tasks.len(), 2);
    for (task, item_id) in tasks.iter().zip(["france", "item-2"]) {
        let in_item = |name: &str| {
            let [observation] = &named(&observations, name)
                .into_iter()
                .filter(|observation| observation.trace_id() == task.trace_id())
                .collect::<Vec<_>>()[..]
            else {
                panic!("expected one {name:?} in the trace of {task:?}, got {observations:#?}");
            };
            observation.clone()
        };
        let exact = in_item("exact");
        assert_eq!(exact.kind(), Kind::Evaluator);
        assert_eq!(exact.parent_id(), Some(in_item("experiment-item-evaluation").id()));
        for observation in [in_item("experiment-item-run"), task.clone(), exact] {
            assert_eq!(
                (
                    observation.experiment_id(),
                    observation.experiment_item_id(),
                    observation.environment(),
                    observation.attribute("langfuse.experiment.dataset.id"),
                ),
                (
                    Some("a1164c0f238e4173"),
                    Some(item_id),
                    Some("sdk-experiment"),
                    Some(DATASET_ID)
                ),
                "{observation:?}"
            );
        }
    }

    let scores = langfuse.scores();
    let exact: Vec<_> = scores.iter().filter(|score| score.name() == "exact").collect();
    assert_eq!(exact.len(), 2);
    for (task, correct) in tasks.iter().zip([true, false]) {
        assert!(
            exact.iter().any(|score| score.value() == &ScoreValue::Boolean(correct)
                && score.trace_id() == Some(task.trace_id())
                && score.observation_id() == Some(task.id())
                && score.dataset_run_id().is_none()),
            "no exact score of {task:?} is {correct}: {scores:#?}"
        );
    }
    let [coverage] = &scores
        .iter()
        .filter(|score| score.name() == "coverage")
        .collect::<Vec<_>>()[..]
    else {
        panic!("expected one coverage score, got {scores:#?}");
    };
    assert_eq!(coverage.value(), &ScoreValue::Numeric(2.0));
    assert_eq!(
        (coverage.dataset_run_id(), coverage.trace_id(), coverage.config_id()),
        (Some("a1164c0f238e4173"), None, None)
    );
    langfuse.assert_scored("exact").assert_scored("coverage");

    // Without a stubbed project, the run gets a random id and no link, without looking for one.
    let unlinked = app.swap(Langfuse::fake().with_dataset(capitals()));
    let text = app.post("/evaluations").await.assert_ok().text();
    let Some((id, url)) = text.split_once(' ') else {
        panic!("expected an id and a link, got {text:?}");
    };
    assert_eq!(url, "unlinked");
    assert!(
        id.len() == 16 && id != "a1164c0f238e4173",
        "unexpected experiment id {id:?}"
    );
    unlinked.assert_observed("experiment-item-task");
    let warnings = logs::warnings();
    assert!(
        warnings
            .iter()
            .all(|warning| !warning.contains("its project is unknown")),
        "unexpected warnings: {warnings:?}"
    );
}

#[laravel::test]
async fn the_fake_stops_recording_after_shutdown() {
    let langfuse = Langfuse::fake();

    let lookup = langfuse.span("lookup").start();
    langfuse.shutdown().await;
    lookup.score(Score::numeric("quality", 1.0));
    lookup.end();

    langfuse.assert_nothing_observed();
    assert_eq!(langfuse.scores(), []);
}

#[laravel::test]
async fn dataset_writes_and_reads_are_unavailable_in_the_fake() {
    in_app(configure(), async |app, _| {
        let langfuse = app.swap(Langfuse::fake().with_dataset(capitals()).with_project_id(PROJECT_ID));
        let datasets = langfuse.datasets();

        let outcomes = [
            datasets.create(NewDataset::new("capitals")).await.err(),
            datasets.list().fetch().await.err(),
            datasets
                .upsert_item(NewDatasetItem::new("capitals").input("Spain"))
                .await
                .err(),
            datasets.item("france").await.err(),
            datasets.items("capitals").fetch().await.err(),
            datasets.delete_item("france").await.err(),
            langfuse.api().projects().get().await.err(),
            langfuse.auth_check().await.err(),
        ];

        for outcome in outcomes {
            assert!(
                matches!(outcome, Some(Error::ApiDisabled)),
                "expected the API to be disabled, got {outcome:?}"
            );
        }
    })
    .await;
}
