mod support;

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use langfuse::{Error, EvaluatorInput, ExperimentItem, ItemResult, Score};
use opentelemetry_proto::tonic::trace::v1::Span;
use serde_json::{Map, Value, json};
use support::datasets::{answer_dataset, dataset_item, snapshot};
use support::stub::Stub;
use support::{
    PROJECT_ID, exported_spans, exporting_to, in_app, in_experiment_app, score_requests, sent_scores, string_attribute,
};

const RUN: &str = "experiment-item-run";
const TASK: &str = "experiment-item-task";
const EVALUATION: &str = "experiment-item-evaluation";

/// The capital of the country an item names, or an error for any other input.
async fn capital(item: ExperimentItem) -> Result<&'static str, String> {
    match item.input.as_str() {
        Some("France") => Ok("Paris"),
        Some("Japan") => Ok("Tokyo"),
        _ => Err(format!("no capital is known for {}", item.input)),
    }
}

/// Whether the output is the expected output.
async fn exact(case: EvaluatorInput) -> Result<Score, Error> {
    Ok(Score::boolean("exact", case.output() == case.expected_output()))
}

fn attribute<'a>(span: &'a Span, key: &str) -> Option<&'a str> {
    string_attribute(&span.attributes, key)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The one span called `name` in the trace `trace_id`.
fn span_in<'a>(spans: &'a [Span], trace_id: &str, name: &str) -> &'a Span {
    let mut matching = spans
        .iter()
        .filter(|span| hex(&span.trace_id) == trace_id && span.name == name);
    match (matching.next(), matching.next()) {
        (Some(span), None) => span,
        _ => panic!("expected one span named {name:?} in the trace {trace_id}, got {spans:?}"),
    }
}

/// The scores the stub received for the item, by their trace and observation ids.
fn scores_of<'a>(scores: &'a [Map<String, Value>], item: &ItemResult) -> Vec<&'a Map<String, Value>> {
    scores
        .iter()
        .filter(|score| score["traceId"] == item.trace_id() && score["observationId"] == item.task_observation_id())
        .collect()
}

fn names<'a>(scores: impl IntoIterator<Item = &'a Score>) -> Vec<&'a str> {
    scores.into_iter().map(Score::name).collect()
}

/// `score`'s targets: the keys of the ids it was sent with.
fn targets(score: &Map<String, Value>) -> Vec<&str> {
    ["traceId", "observationId", "sessionId", "datasetRunId"]
        .into_iter()
        .filter(|key| score.contains_key(*key))
        .collect()
}

#[laravel::test]
async fn item_evaluations_score_the_task_observation() {
    let stub = Stub::start();

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .on_items([
                ExperimentItem::new("France").expected_output("Paris"),
                ExperimentItem::new("Japan").expected_output("Kyoto"),
            ])
            .task(capital)
            .evaluator("exact", exact)
            .run()
            .await
            .unwrap();

        let (spans, scores) = (exported_spans(&stub), sent_scores(&stub));
        assert_eq!(scores.len(), 2);
        for (item, exact) in result.items().iter().zip([1, 0]) {
            let task = span_in(&spans, item.trace_id(), TASK);
            assert_eq!(hex(&task.span_id), item.task_observation_id());
            assert_eq!(
                attribute(task, "langfuse.experiment.item.root_observation_id"),
                Some(item.task_observation_id())
            );
            let [score] = &scores_of(&scores, item)[..] else {
                panic!("expected one score of {item:?}, got {scores:?}");
            };
            assert_eq!((&score["name"], &score["value"]), (&json!("exact"), &json!(exact)));
            assert_eq!(names(item.scores()), ["exact"]);
        }
    })
    .await;
}

#[laravel::test]
async fn item_scores_are_sent_at_sample_rate_zero() {
    let stub = Stub::start();

    in_experiment_app(
        exporting_to(&stub).with_env("LANGFUSE_SAMPLE_RATE", "0"),
        async |_, langfuse| {
            let result = langfuse
                .experiment("capitals")
                .on_items([ExperimentItem::new("France").expected_output("Paris")])
                .task(capital)
                .evaluator("exact", exact)
                .run()
                .await
                .unwrap();

            let item = &result.items()[0];
            let scores = sent_scores(&stub);
            let [score] = &scores[..] else {
                panic!("expected one score, got {scores:?}");
            };
            assert_eq!(score["traceId"], item.trace_id());
            assert_eq!(score["observationId"], item.task_observation_id());
        },
    )
    .await;
}

#[laravel::test]
async fn evaluator_targets_are_replaced_by_the_task_observation() {
    let stub = Stub::start();

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .on_items([ExperimentItem::new("France")])
            .task(capital)
            .evaluator("helpfulness", |_| async {
                Ok::<_, Error>(Score::numeric("helpfulness", 0.9).session("chat-42"))
            })
            .run()
            .await
            .unwrap();

        let item = &result.items()[0];
        let scores = sent_scores(&stub);
        assert_eq!(
            scores.iter().map(targets).collect::<Vec<_>>(),
            [["traceId", "observationId"]]
        );
        assert_eq!(scores_of(&scores, item).len(), 1);
    })
    .await;
}

#[laravel::test]
async fn each_evaluator_is_an_evaluator_observation_under_the_evaluation() {
    let stub = Stub::start();

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .experiment_id("capitals-1")
            .on_items([ExperimentItem::new("France").expected_output("Paris")])
            .task(capital)
            .evaluator("exact", exact)
            .evaluator("brevity", |case| async move {
                let words = case.output().as_str().unwrap_or_default().split_whitespace().count();
                Ok::<_, Error>(Score::numeric("brevity", words as f64))
            })
            .run()
            .await
            .unwrap();

        let item = &result.items()[0];
        let spans = exported_spans(&stub);
        let (run, evaluation) = (
            span_in(&spans, item.trace_id(), RUN),
            span_in(&spans, item.trace_id(), EVALUATION),
        );
        assert_eq!(evaluation.parent_span_id, run.span_id);
        for span in [
            evaluation,
            span_in(&spans, item.trace_id(), "exact"),
            span_in(&spans, item.trace_id(), "brevity"),
        ] {
            assert_eq!(
                attribute(span, "langfuse.environment"),
                Some("sdk-experiment"),
                "{}",
                span.name
            );
            assert_eq!(
                attribute(span, "langfuse.experiment.id"),
                Some("capitals-1"),
                "{}",
                span.name
            );
            assert_eq!(
                attribute(span, "langfuse.experiment.item.root_observation_id"),
                Some(item.task_observation_id()),
                "{}",
                span.name
            );
        }
        for name in ["exact", "brevity"] {
            let evaluator = span_in(&spans, item.trace_id(), name);
            assert_eq!(evaluator.parent_span_id, evaluation.span_id, "{name}");
            assert_eq!(
                attribute(evaluator, "langfuse.observation.type"),
                Some("evaluator"),
                "{name}"
            );
            assert_eq!(
                attribute(evaluator, "langfuse.observation.input"),
                Some(r#"{"input":"France","output":"Paris","expected_output":"Paris","metadata":null}"#),
                "{name}"
            );
        }
        assert_eq!(
            attribute(span_in(&spans, item.trace_id(), "exact"), "langfuse.observation.output"),
            Some(r#"[{"name":"exact","value":true}]"#)
        );
        assert_eq!(names(item.scores()), ["exact", "brevity"]);
    })
    .await;
}

#[laravel::test]
async fn an_evaluator_may_return_several_scores_or_none() {
    let stub = Stub::start();

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .on_items([ExperimentItem::new("France")])
            .task(capital)
            .evaluator("review", |_| async {
                Ok::<_, Error>(vec![
                    Score::numeric("accuracy", 1.0),
                    Score::categorical("tone", "neutral").comment("Plain"),
                ])
            })
            .evaluator("silent", |_| async { Ok::<_, Error>(Vec::new()) })
            .run()
            .await
            .unwrap();

        assert_eq!(names(result.items()[0].scores()), ["accuracy", "tone"]);
        let scores = sent_scores(&stub);
        let sent: Vec<&Value> = scores.iter().map(|score| &score["name"]).collect();
        assert_eq!(sent, [&json!("accuracy"), &json!("tone")]);
        assert!(result.evaluator_failures().is_empty());
    })
    .await;
}

#[laravel::test]
async fn an_invalid_evaluator_score_is_reported_not_sent() {
    let stub = Stub::start();

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .on_items([ExperimentItem::new("France")])
            .task(capital)
            .evaluator("review", |_| async {
                Ok::<_, Error>(vec![
                    Score::numeric("accuracy", f64::NAN),
                    Score::numeric("brevity", 1.0),
                ])
            })
            .run()
            .await
            .unwrap();

        assert_eq!(names(result.items()[0].scores()), ["brevity"]);
        let [failure] = result.evaluator_failures() else {
            panic!("expected one failure, got {:?}", result.evaluator_failures());
        };
        assert_eq!((failure.evaluator(), failure.item_index()), ("review", Some(0)));
        assert_eq!(
            failure.message(),
            r#"the score "accuracy" can't be sent: its value isn't a finite number"#
        );
        let scores = sent_scores(&stub);
        let sent: Vec<&Value> = scores.iter().map(|score| &score["name"]).collect();
        assert_eq!(sent, [&json!("brevity")]);
    })
    .await;
}

#[laravel::test]
async fn a_failing_evaluator_is_reported_and_its_siblings_still_score() {
    let stub = Stub::start();

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .on_items([ExperimentItem::new("France").expected_output("Paris")])
            .task(capital)
            .evaluator("judge", |_| async { Err::<Score, _>("no judge is available") })
            .evaluator("exact", exact)
            .run()
            .await
            .unwrap();

        let item = &result.items()[0];
        assert_eq!(names(item.scores()), ["exact"]);
        let [failure] = result.evaluator_failures() else {
            panic!("expected one failure, got {:?}", result.evaluator_failures());
        };
        assert_eq!(
            (failure.evaluator(), failure.item_index(), failure.message()),
            ("judge", Some(0), "no judge is available")
        );
        let judge = span_in(&exported_spans(&stub), item.trace_id(), "judge").clone();
        assert_eq!(attribute(&judge, "langfuse.observation.level"), Some("ERROR"));
        assert_eq!(
            attribute(&judge, "langfuse.observation.status_message"),
            Some("no judge is available")
        );
        assert_eq!(sent_scores(&stub).len(), 1);
    })
    .await;
}

#[laravel::test]
async fn failed_tasks_are_not_evaluated() {
    let stub = Stub::start();
    let evaluated = Mutex::new(Vec::new());

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .on_items([ExperimentItem::new("Atlantis"), ExperimentItem::new("France")])
            .task(capital)
            .evaluator("exact", |case| {
                evaluated.lock().unwrap().push(case.input().clone());
                exact(case)
            })
            .run()
            .await
            .unwrap();

        let atlantis = &result.failures()[0];
        let spans = exported_spans(&stub);
        let mut atlantis_spans: Vec<&str> = spans
            .iter()
            .filter(|span| hex(&span.trace_id) == atlantis.trace_id())
            .map(|span| span.name.as_str())
            .collect();
        atlantis_spans.sort_unstable();
        assert_eq!(atlantis_spans, [RUN, TASK]);
        assert_eq!(sent_scores(&stub).len(), 1);
    })
    .await;
    assert_eq!(*evaluated.lock().unwrap(), [json!("France")]);
}

#[laravel::test]
async fn an_output_that_is_not_json_fails_the_item_unevaluated() {
    let stub = Stub::start();
    let evaluations = AtomicUsize::new(0);

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("grid")
            .on_items([ExperimentItem::new("origin").id("origin")])
            .task(|_| async { Ok::<_, Error>(BTreeMap::from([((0, 0), 1)])) })
            .evaluator("exact", |case| {
                evaluations.fetch_add(1, Ordering::Relaxed);
                exact(case)
            })
            .run()
            .await
            .unwrap();

        assert!(result.items().is_empty());
        let [origin] = result.failures() else {
            panic!("expected one failure, got {:?}", result.failures());
        };
        assert_eq!(origin.item_id(), "origin");
        assert_eq!(
            origin.message(),
            "the task's output can't be represented as JSON: key must be a string"
        );
        let spans = exported_spans(&stub);
        assert_eq!(spans.len(), 2);
        for name in [RUN, TASK] {
            let span = span_in(&spans, origin.trace_id(), name);
            assert_eq!(attribute(span, "langfuse.observation.level"), Some("ERROR"), "{name}");
            assert_eq!(
                attribute(span, "langfuse.observation.status_message"),
                Some(origin.message()),
                "{name}"
            );
        }
        assert!(sent_scores(&stub).is_empty());
    })
    .await;
    assert_eq!(evaluations.load(Ordering::Relaxed), 0);
}

#[laravel::test]
async fn run_evaluators_score_the_dataset_run() {
    let stub = Stub::start();

    in_app(
        exporting_to(&stub).with_env("LANGFUSE_SAMPLE_RATE", "0"),
        async |_, langfuse| {
            let items = json!([dataset_item("item-1", json!("France"), json!("Paris"), json!(null))]);
            let _langfuse_api = answer_dataset(PROJECT_ID, items);
            let capitals = snapshot(langfuse, None).await;
            let local = langfuse
                .experiment("local capitals")
                .on_items([ExperimentItem::new("Japan")])
                .task(capital)
                .run_evaluator("coverage", |items: Vec<ItemResult>| async move {
                    Ok::<_, Error>(Score::numeric("coverage", items.len() as f64).trace("ignored"))
                })
                .run()
                .await
                .unwrap();
            let hosted = langfuse
                .experiment("hosted capitals")
                .on(&capitals)
                .task(capital)
                .run_evaluator("coverage", |items: Vec<ItemResult>| async move {
                    Ok::<_, Error>(Score::numeric("coverage", items.len() as f64))
                })
                .run()
                .await
                .unwrap();

            let scores = sent_scores(&stub);
            let runs: Vec<(&Value, Vec<&str>)> = scores
                .iter()
                .map(|score| (&score["datasetRunId"], targets(score)))
                .collect();
            assert_eq!(
                runs,
                [
                    (&json!(local.experiment_id()), vec!["datasetRunId"]),
                    (&json!(hosted.experiment_id()), vec!["datasetRunId"]),
                ]
            );
            assert_eq!(names(local.run_scores()), ["coverage"]);
            assert_eq!(names(hosted.run_scores()), ["coverage"]);
        },
    )
    .await;
}

#[laravel::test]
async fn run_evaluators_see_only_successful_items() {
    let stub = Stub::start();
    let seen = Mutex::new(Vec::new());

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        langfuse
            .experiment("capitals")
            .on_items([
                ExperimentItem::new("France"),
                ExperimentItem::new("Atlantis"),
                ExperimentItem::new("Japan"),
            ])
            .task(capital)
            .run_evaluator("coverage", |items: Vec<ItemResult>| {
                seen.lock()
                    .unwrap()
                    .extend(items.iter().map(|item| (item.index(), item.output().clone())));
                async { Ok::<_, Error>(Vec::<Score>::new()) }
            })
            .run()
            .await
            .unwrap();
    })
    .await;
    assert_eq!(*seen.lock().unwrap(), [(0, json!("Paris")), (2, json!("Tokyo"))]);
}

#[laravel::test]
async fn a_failing_run_evaluator_is_reported() {
    let stub = Stub::start();

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .on_items([ExperimentItem::new("France")])
            .task(capital)
            .run_evaluator("judge", |_| async { Err::<Score, _>("the judge is offline") })
            .run_evaluator("coverage", |items: Vec<ItemResult>| async move {
                Ok::<_, Error>(Score::numeric("coverage", items.len() as f64))
            })
            .run()
            .await
            .unwrap();

        let [failure] = result.evaluator_failures() else {
            panic!("expected one failure, got {:?}", result.evaluator_failures());
        };
        assert_eq!(
            (failure.evaluator(), failure.item_index(), failure.message()),
            ("judge", None, "the judge is offline")
        );
        assert_eq!(names(result.run_scores()), ["coverage"]);
    })
    .await;
}

#[laravel::test]
async fn scores_are_delivered_before_run_returns() {
    let stub = Stub::start();
    let calls = AtomicUsize::new(0);

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .on_items([ExperimentItem::new("France"), ExperimentItem::new("Japan")])
            .task(capital)
            .evaluator("exact", |case| {
                calls.fetch_add(1, Ordering::Relaxed);
                exact(case)
            })
            .run_evaluator("coverage", |items: Vec<ItemResult>| async move {
                Ok::<_, Error>(Score::numeric("coverage", items.len() as f64))
            })
            .run()
            .await
            .unwrap();

        assert!(!score_requests(&stub).is_empty());
        assert_eq!(sent_scores(&stub).len(), 3);
        assert_eq!(result.delivery().scores.sent, 3);
    })
    .await;
    assert_eq!(calls.load(Ordering::Relaxed), 2);
}
