mod support;

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use langfuse::{Error, ExperimentItem, ExperimentResult, Langfuse, LangfuseServiceProvider, TraceCarrier};
use laravel::container::Inject;
use laravel::http::client::{self, HttpFake};
use laravel::queue::{Queueable, job};
use laravel::time::Timestamp;
use opentelemetry_proto::tonic::trace::v1::Span;
use serde_json::{Value, json};
use support::datasets::{DATASET_ID, answer_dataset, dataset_item, snapshot};
use support::host::Host;
use support::stub::Stub;
use support::{
    PROJECT_ID, TRACES_PATH, answer_projects, bool_attribute, configure, exported_spans, exporting_to, exporting_with,
    in_app, in_experiment_app, openapi, string_attribute, with_keys,
};

const RUN: &str = "experiment-item-run";
const TASK: &str = "experiment-item-task";
const ROOT_OBSERVATION_ID: &str = "langfuse.experiment.item.root_observation_id";

/// The capital of the country an item names, or an error for any other input.
async fn capital(item: ExperimentItem) -> Result<&'static str, String> {
    match item.input.as_str() {
        Some("France") => Ok("Paris"),
        Some("Japan") => Ok("Tokyo"),
        _ => Err(format!("no capital is known for {}", item.input)),
    }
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

/// The one span called `name`.
fn named<'a>(spans: &'a [Span], name: &str) -> &'a Span {
    support::named(spans, name)
}

/// How many attributes of `span` are called `key`.
fn count(span: &Span, key: &str) -> usize {
    span.attributes.iter().filter(|attribute| attribute.key == key).count()
}

/// The status message of a span ended with level `ERROR`.
fn error_message(span: &Span) -> Option<&str> {
    assert_eq!(
        attribute(span, "langfuse.observation.level"),
        Some("ERROR"),
        "{}",
        span.name
    );
    attribute(span, "langfuse.observation.status_message")
}

fn is_lowercase_hex(id: &str, length: usize) -> bool {
    id.len() == length && id.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

/// How many project lookups Laravel's HTTP client sent, each checked against the pinned spec.
fn project_lookups(http: &HttpFake) -> usize {
    let sent = http.sent();
    for request in &sent {
        openapi::check_request(request.method().as_str(), request.url(), request.body())
            .unwrap_or_else(|problem| panic!("{problem}"));
    }
    sent.iter()
        .filter(|request| request.url().ends_with("/api/public/projects"))
        .count()
}

/// The project of the cross-SDK golden vectors for stable experiment ids.
const GOLDEN_PROJECT_ID: &str = "7a88fb47-b4e2-43b8-a06c-a5ce950dc53a";

/// The capital of the country an item's input names, as JSON.
async fn capital_of(item: ExperimentItem) -> Result<&'static str, String> {
    match item.input["country"].as_str() {
        Some("France") => Ok("Paris"),
        Some("Japan") => Ok("Tokyo"),
        _ => Err(format!("no capital is known for {}", item.input)),
    }
}

/// Starts its observation as a child of the observation `carrier` was captured in.
#[derive(Queueable)]
struct ContinueItem {
    #[serde(default)]
    carrier: Option<TraceCarrier>,
}

#[job]
impl ContinueItem {
    async fn handle(self, langfuse: Inject<Langfuse>) {
        langfuse
            .agent("resumed")
            .continue_from(self.carrier.as_ref())
            .run_infallible(async |_| ())
            .await;
    }
}

/// Dispatches [`ContinueItem`] with `carrier` on the `sync` connection from inside a `dispatch`
/// observation.
async fn continue_item(langfuse: &Langfuse, carrier: Option<TraceCarrier>) {
    langfuse
        .span("dispatch")
        .run(async |_| ContinueItem { carrier }.dispatch().on_connection("sync").await)
        .await
        .unwrap();
}

#[laravel::test]
async fn each_item_runs_in_its_own_trace_under_a_run_and_task_observation() {
    let stub = Stub::start();

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .on_items([ExperimentItem::new("France"), ExperimentItem::new("Japan")])
            .task(capital)
            .run()
            .await
            .unwrap();

        let spans = exported_spans(&stub);
        assert_eq!(spans.len(), 4);
        let [france, japan] = result.items() else {
            panic!("expected two results, got {:?}", result.items());
        };
        assert_eq!((france.index(), france.output()), (0, &json!("Paris")));
        assert_eq!((japan.index(), japan.output()), (1, &json!("Tokyo")));
        assert_eq!(japan.item().input, json!("Japan"));
        assert_ne!(france.trace_id(), japan.trace_id());
        for item in result.items() {
            let run = span_in(&spans, item.trace_id(), RUN);
            let task = span_in(&spans, item.trace_id(), TASK);
            assert!(run.parent_span_id.is_empty());
            assert_eq!(task.parent_span_id, run.span_id);
            assert_eq!(hex(&task.span_id), item.task_observation_id());
            assert_eq!(attribute(run, ROOT_OBSERVATION_ID), Some(item.task_observation_id()));
            assert_eq!(attribute(task, ROOT_OBSERVATION_ID), Some(item.task_observation_id()));
            assert_eq!(
                attribute(run, "langfuse.observation.input"),
                Some(item.item().input.to_string().as_str())
            );
            assert_eq!(
                attribute(run, "langfuse.observation.output"),
                Some(item.output().to_string().as_str())
            );
            assert_eq!(
                attribute(task, "langfuse.observation.output"),
                Some(item.output().to_string().as_str())
            );
        }
        assert!(result.failures().is_empty());
        assert!(
            is_lowercase_hex(result.experiment_id(), 16),
            "{}",
            result.experiment_id()
        );
    })
    .await;
}

#[laravel::test]
async fn experiment_attributes_reach_every_observation_in_an_item() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let result = app
        .scope(async || {
            let _projects = answer_projects(PROJECT_ID);
            langfuse
                .experiment("capitals")
                .run_name("capitals run 1")
                .experiment_id("capitals-1")
                .description("Capital cities")
                .metadata("model", "gpt-4o")
                .on_items([ExperimentItem::new("France")
                    .expected_output("Paris")
                    .metadata(json!({"region": "europe"}))])
                .task(|item: ExperimentItem| {
                    let background = langfuse.clone();
                    async move {
                        background
                            .generation("answer")
                            .run_infallible(async |answer| {
                                answer.event("cache miss", ());
                                let tool = background.clone();
                                laravel::task::spawn(
                                    background
                                        .carry(async move { tool.tool("search").run_infallible(async |_| ()).await }),
                                )
                                .await
                                .unwrap();
                            })
                            .await;
                        capital(item).await
                    }
                })
                .run()
                .await
                .unwrap()
        })
        .await;

    let spans = exported_spans(&stub);
    assert_eq!(spans.len(), 5);
    let [item] = result.items() else {
        panic!("expected one result, got {:?}", result.items());
    };
    let propagated = [
        ("langfuse.environment", "sdk-experiment"),
        ("langfuse.experiment.id", "capitals-1"),
        ("langfuse.experiment.name", "capitals run 1"),
        ("langfuse.experiment.metadata", r#"{"model":"gpt-4o"}"#),
        ("langfuse.experiment.item.id", "7a1ca4ef7515f727"),
        ("langfuse.experiment.item.metadata", r#"{"region":"europe"}"#),
        (ROOT_OBSERVATION_ID, item.task_observation_id()),
    ];
    for span in &spans {
        assert_eq!(hex(&span.trace_id), item.trace_id(), "{}", span.name);
        for (key, value) in propagated {
            assert_eq!(attribute(span, key), Some(value), "{key} on {}", span.name);
        }
    }
    for name in [RUN, TASK] {
        let span = named(&spans, name);
        assert_eq!(
            attribute(span, "langfuse.experiment.description"),
            Some("Capital cities")
        );
        assert_eq!(
            attribute(span, "langfuse.experiment.item.expected_output"),
            Some("Paris")
        );
        assert_eq!(attribute(span, "langfuse.observation.metadata.region"), Some("europe"));
        assert_eq!(attribute(span, "langfuse.observation.metadata.model"), Some("gpt-4o"));
        assert_eq!(
            attribute(span, "langfuse.observation.metadata.experiment_name"),
            Some("capitals")
        );
        assert_eq!(
            attribute(span, "langfuse.observation.metadata.experiment_run_name"),
            Some("capitals run 1")
        );
    }
    for name in ["answer", "cache miss", "search"] {
        let span = named(&spans, name);
        assert_eq!(attribute(span, "langfuse.experiment.description"), None, "{name}");
        assert_eq!(
            attribute(span, "langfuse.experiment.item.expected_output"),
            None,
            "{name}"
        );
        assert_eq!(
            attribute(span, "langfuse.observation.metadata.experiment_name"),
            None,
            "{name}"
        );
    }
    let (task, answer) = (named(&spans, TASK), named(&spans, "answer"));
    assert_eq!(answer.parent_span_id, task.span_id);
    assert_eq!(named(&spans, "cache miss").parent_span_id, answer.span_id);
    assert_eq!(named(&spans, "search").parent_span_id, answer.span_id);
}

#[laravel::test]
async fn experiment_observations_carry_one_sdk_experiment_environment() {
    let stub = Stub::start();
    let builder = exporting_to(&stub).with_envs([
        ("LANGFUSE_TRACING_ENVIRONMENT", "staging"),
        ("LANGFUSE_RELEASE", "v1.2.3"),
    ]);

    in_experiment_app(builder, async |_, langfuse| {
        langfuse
            .experiment("capitals")
            .on_items([ExperimentItem::new("France")])
            .task(|item| async move {
                langfuse.generation("answer").run_infallible(async |_| ()).await;
                capital(item).await
            })
            .run()
            .await
            .unwrap();
        langfuse.span("outside").run_infallible(async |_| ()).await;
        langfuse.flush().await;
    })
    .await;

    let spans = exported_spans(&stub);
    assert_eq!(spans.len(), 4);
    for span in &spans {
        let expected = if span.name == "outside" {
            "staging"
        } else {
            "sdk-experiment"
        };
        assert_eq!(count(span, "langfuse.environment"), 1, "{}", span.name);
        assert_eq!(attribute(span, "langfuse.environment"), Some(expected), "{}", span.name);
        assert_eq!(count(span, "langfuse.release"), 1, "{}", span.name);
        assert_eq!(attribute(span, "langfuse.release"), Some("v1.2.3"), "{}", span.name);
    }
    for request in stub.requests().iter().filter(|request| request.path == TRACES_PATH) {
        for resource_spans in request.export().resource_spans {
            let resource = resource_spans.resource.expect("every export describes its resource");
            assert_eq!(
                string_attribute(&resource.attributes, "langfuse.environment"),
                Some("staging")
            );
            assert_eq!(
                string_attribute(&resource.attributes, "langfuse.release"),
                Some("v1.2.3")
            );
        }
    }
}

#[laravel::test]
async fn items_leave_the_host_trace_and_record_its_id() {
    let host = Host::start();
    let stub = Stub::start();

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        host.in_request(
            langfuse
                .experiment("capitals")
                .on_items([ExperimentItem::new("France")])
                .task(capital)
                .run(),
        )
        .await
        .unwrap();
    })
    .await;

    let host_trace_id = host.span("request").span_context.trace_id().to_string();
    let spans = exported_spans(&stub);
    let (run, task) = (named(&spans, RUN), named(&spans, TASK));
    assert_ne!(hex(&run.trace_id), host_trace_id);
    assert!(run.parent_span_id.is_empty());
    assert_eq!(
        bool_attribute(&run.attributes, "langfuse.internal.is_app_root"),
        Some(true)
    );
    for span in [run, task] {
        assert_eq!(
            attribute(span, "langfuse.trace.metadata.laravel_trace_id"),
            Some(host_trace_id.as_str()),
            "{}",
            span.name
        );
    }
}

#[laravel::test]
async fn items_ignore_an_enclosing_observation() {
    let stub = Stub::start();

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        langfuse
            .agent("operator")
            .run(async |_| {
                langfuse
                    .experiment("capitals")
                    .on_items([ExperimentItem::new("France")])
                    .task(capital)
                    .run()
                    .await
            })
            .await
            .unwrap();
        langfuse.flush().await;
    })
    .await;

    let spans = exported_spans(&stub);
    let (operator, run) = (named(&spans, "operator"), named(&spans, RUN));
    assert_ne!(run.trace_id, operator.trace_id);
    assert!(run.parent_span_id.is_empty());
    assert_eq!(attribute(run, "langfuse.trace.metadata.laravel_trace_id"), None);
}

#[laravel::test]
async fn items_do_not_inherit_request_identity() {
    let stub = Stub::start();

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        langfuse.identify("operator");
        let result = langfuse
            .experiment("capitals")
            .on_items([ExperimentItem::new("France")])
            .task(|_| async move {
                let carrier = langfuse
                    .generation("answer")
                    .run_infallible(async |answer| {
                        answer.event("cache miss", ());
                        langfuse.carrier()
                    })
                    .await;
                Ok::<_, Error>(carrier)
            })
            .run()
            .await
            .unwrap();
        let carrier = serde_json::from_value(result.items()[0].output().clone()).unwrap();
        continue_item(langfuse, carrier).await;
        langfuse.flush().await;
    })
    .await;

    let spans = exported_spans(&stub);
    assert_eq!(attribute(named(&spans, "dispatch"), "user.id"), Some("operator"));
    for name in [RUN, TASK, "answer", "cache miss", "resumed"] {
        assert_eq!(attribute(named(&spans, name), "user.id"), None, "{name}");
    }
}

#[laravel::test]
async fn items_are_exported_whatever_the_sample_rate() {
    let stub = Stub::start();

    in_experiment_app(
        exporting_to(&stub).with_env("LANGFUSE_SAMPLE_RATE", "0"),
        async |_, langfuse| {
            langfuse.span("outside").run_infallible(async |_| ()).await;
            langfuse
                .experiment("capitals")
                .on_items([ExperimentItem::new("France")])
                .task(|item| async move {
                    langfuse.generation("answer").run_infallible(async |_| ()).await;
                    capital(item).await
                })
                .run()
                .await
                .unwrap();
        },
    )
    .await;

    let mut names: Vec<String> = exported_spans(&stub).into_iter().map(|span| span.name).collect();
    names.sort_unstable();
    assert_eq!(names, ["answer", RUN, TASK]);
}

#[laravel::test]
async fn a_failed_task_is_reported_and_other_items_continue() {
    let stub = Stub::start();

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .on_items([
                ExperimentItem::new("Atlantis").id("atlantis"),
                ExperimentItem::new("France"),
            ])
            .task(capital)
            .run()
            .await
            .unwrap();

        let [france] = result.items() else {
            panic!("expected one result, got {:?}", result.items());
        };
        assert_eq!((france.index(), france.output()), (1, &json!("Paris")));
        let [atlantis] = result.failures() else {
            panic!("expected one failure, got {:?}", result.failures());
        };
        assert_eq!(atlantis.index(), 0);
        assert_eq!(atlantis.item_id(), "atlantis");
        assert_eq!(atlantis.message(), r#"no capital is known for "Atlantis""#);

        let spans = exported_spans(&stub);
        for name in [RUN, TASK] {
            let span = span_in(&spans, atlantis.trace_id(), name);
            assert_eq!(error_message(span), Some(atlantis.message()), "{name}");
        }
        assert_eq!(
            attribute(span_in(&spans, france.trace_id(), RUN), "langfuse.observation.level"),
            None
        );
    })
    .await;
}

#[laravel::test]
async fn items_without_input_fail() {
    let stub = Stub::start();
    let calls = AtomicUsize::new(0);

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .on_items([ExperimentItem::new(Value::Null).id("empty")])
            .task(|item| {
                calls.fetch_add(1, Ordering::Relaxed);
                capital(item)
            })
            .run()
            .await
            .unwrap();

        assert!(result.items().is_empty());
        let [empty] = result.failures() else {
            panic!("expected one failure, got {:?}", result.failures());
        };
        assert_eq!(empty.item_id(), "empty");
        assert_eq!(empty.message(), "the experiment item has no input");
        let spans = exported_spans(&stub);
        let [run] = &spans[..] else {
            panic!("expected only the run observation, got {spans:?}");
        };
        assert_eq!(hex(&run.trace_id), empty.trace_id());
        assert_eq!(error_message(run), Some("the experiment item has no input"));
    })
    .await;
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[laravel::test]
async fn items_with_a_value_that_is_not_json_fail() {
    let stub = Stub::start();
    let calls = AtomicUsize::new(0);
    let grid = || std::collections::BTreeMap::from([((0, 0), 1)]);

    in_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .on_items([
                ExperimentItem::new(grid()).id("input"),
                ExperimentItem::new("France").expected_output(grid()).id("expected"),
                ExperimentItem::new("France").metadata(grid()).id("metadata"),
            ])
            .task(|item| {
                calls.fetch_add(1, Ordering::Relaxed);
                capital(item)
            })
            .run()
            .await
            .unwrap();

        assert!(result.items().is_empty());
        let failures: Vec<(&str, &str)> = result
            .failures()
            .iter()
            .map(|failure| (failure.item_id(), failure.message()))
            .collect();
        assert_eq!(
            failures,
            [
                (
                    "input",
                    "the experiment item's input can't be represented as JSON: key must be a string"
                ),
                (
                    "expected",
                    "the experiment item's expected output can't be represented as JSON: key must be a string"
                ),
                (
                    "metadata",
                    "the experiment item's metadata can't be represented as JSON: key must be a string"
                ),
            ]
        );
        let spans = exported_spans(&stub);
        for failure in result.failures() {
            let run = span_in(&spans, failure.trace_id(), RUN);
            assert_eq!(error_message(run), Some(failure.message()));
        }
    })
    .await;
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[laravel::test]
async fn items_with_a_blank_id_fail() {
    let stub = Stub::start();
    let tasks = Mutex::new(Vec::new());

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .on_items([ExperimentItem::new("France").id(" "), ExperimentItem::new("Japan")])
            .task(|item| {
                tasks.lock().unwrap().push(item.input.clone());
                capital(item)
            })
            .run()
            .await
            .unwrap();

        let [japan] = result.items() else {
            panic!("expected one result, got {:?}", result.items());
        };
        assert_eq!(japan.index(), 1);
        let [blank] = result.failures() else {
            panic!("expected one failure, got {:?}", result.failures());
        };
        assert_eq!((blank.index(), blank.item_id()), (0, " "));
        assert_eq!(blank.message(), "the experiment item's id is blank");
        let spans = exported_spans(&stub);
        let run = span_in(&spans, blank.trace_id(), RUN);
        assert_eq!(error_message(run), Some("the experiment item's id is blank"));
    })
    .await;
    assert_eq!(*tasks.lock().unwrap(), [json!("Japan")]);
}

#[laravel::test]
async fn local_item_ids_hash_their_input() {
    let stub = Stub::start();

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .on_items([
                ExperimentItem::new("France"),
                ExperimentItem::new(json!({"country": "France"})),
                ExperimentItem::new("France").id("fr"),
            ])
            .task(|_| async { Ok::<_, Error>("Paris") })
            .run()
            .await
            .unwrap();

        let spans = exported_spans(&stub);
        let ids: Vec<(&str, Option<&str>)> = result
            .items()
            .iter()
            .map(|item| {
                let run = span_in(&spans, item.trace_id(), RUN);
                (item.item_id(), attribute(run, "langfuse.experiment.item.id"))
            })
            .collect();
        assert_eq!(
            ids,
            [
                ("7a1ca4ef7515f727", Some("7a1ca4ef7515f727")),
                ("c49827a28217f616", Some("c49827a28217f616")),
                ("fr", Some("fr")),
            ]
        );
    })
    .await;
}

/// A card number the mask redacts, spaced so it can't appear in a hex id.
const CARD: &str = "4111 1111 1111 1111";

/// `value` with every string that mentions [`CARD`] replaced.
fn redact(value: Value) -> Value {
    match value {
        Value::String(text) if text.contains(CARD) => json!("<card>"),
        Value::Array(values) => values.into_iter().map(redact).collect(),
        Value::Object(fields) => fields.into_iter().map(|(key, value)| (key, redact(value))).collect(),
        value => value,
    }
}

#[laravel::test]
async fn expected_output_and_experiment_metadata_are_masked() {
    let stub = Stub::start();
    let provider = LangfuseServiceProvider::default().mask(redact);

    in_experiment_app(exporting_with(&stub, provider), async |_, langfuse| {
        langfuse
            .experiment("checkout")
            .metadata("card", CARD)
            .on_items([ExperimentItem::new("charge")
                .expected_output(CARD)
                .metadata(json!({"card": CARD}))])
            .task(|_| async { Ok::<_, Error>("charged") })
            .run()
            .await
            .unwrap();
    })
    .await;

    let spans = exported_spans(&stub);
    for name in [RUN, TASK] {
        let span = named(&spans, name);
        assert_eq!(
            attribute(span, "langfuse.experiment.item.expected_output"),
            Some("<card>")
        );
        assert_eq!(
            attribute(span, "langfuse.experiment.metadata"),
            Some(r#"{"card":"<card>"}"#)
        );
        assert_eq!(
            attribute(span, "langfuse.experiment.item.metadata"),
            Some(r#"{"card":"<card>"}"#)
        );
        let attributes = format!("{:?}", span.attributes);
        assert!(!attributes.contains(CARD), "{name} leaks the card: {attributes}");
    }
}

#[laravel::test]
async fn a_job_dispatched_from_a_task_joins_the_item() {
    let stub = Stub::start();

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .experiment_id("capitals-1")
            .on_items([ExperimentItem::new("France")])
            .task(|_| async move { Ok::<_, Error>(langfuse.carrier()) })
            .run()
            .await
            .unwrap();
        let payload = serde_json::to_string(result.items()[0].output()).unwrap();
        let carrier: Option<TraceCarrier> = serde_json::from_str(&payload).unwrap();
        continue_item(langfuse, carrier).await;
        langfuse.flush().await;
    })
    .await;

    let spans = exported_spans(&stub);
    let (task, resumed) = (named(&spans, TASK), named(&spans, "resumed"));
    assert_eq!(resumed.trace_id, task.trace_id);
    assert_eq!(resumed.parent_span_id, task.span_id);
    assert_eq!(attribute(resumed, "langfuse.environment"), Some("sdk-experiment"));
    assert_eq!(attribute(resumed, "langfuse.experiment.id"), Some("capitals-1"));
    assert_eq!(
        attribute(resumed, "langfuse.experiment.item.id"),
        Some("7a1ca4ef7515f727")
    );
    assert_eq!(
        attribute(resumed, ROOT_OBSERVATION_ID),
        Some(hex(&task.span_id).as_str())
    );
    assert_eq!(attribute(named(&spans, "dispatch"), "langfuse.experiment.id"), None);

    let from_before_experiments = json!({
        "trace_id": "4bf92f3577b34da6a3ce929d0e0e4736",
        "parent_span_id": "00f067aa0ba902b7",
        "sampled": true,
        "attributes": {"user_id": "user-1"},
    });
    serde_json::from_value::<TraceCarrier>(from_before_experiments).unwrap();
}

#[laravel::test]
async fn a_task_closure_records_its_preamble_inside_the_task() {
    let stub = Stub::start();

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .on_items([ExperimentItem::new("France")])
            .task(|_| {
                let carrier = langfuse.carrier();
                langfuse.event("prep", ());
                async move { Ok::<_, Error>(carrier) }
            })
            .run()
            .await
            .unwrap();
        let carrier = serde_json::from_value(result.items()[0].output().clone()).unwrap();
        continue_item(langfuse, carrier).await;
        langfuse.flush().await;
    })
    .await;

    let spans = exported_spans(&stub);
    let task_id = hex(&named(&spans, TASK).span_id);
    for name in ["prep", "resumed"] {
        assert_eq!(
            attribute(named(&spans, name), ROOT_OBSERVATION_ID),
            Some(task_id.as_str()),
            "{name}"
        );
    }
}

#[laravel::test]
async fn run_returns_after_delivering_the_items() {
    let stub = Stub::start();

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .on_items([ExperimentItem::new("France"), ExperimentItem::new("Japan")])
            .task(capital)
            .run()
            .await
            .unwrap();

        let delivered: Vec<Span> = stub
            .requests()
            .iter()
            .filter(|request| request.path == TRACES_PATH)
            .flat_map(|request| request.export().resource_spans)
            .flat_map(|resource| resource.scope_spans)
            .flat_map(|scope| scope.spans)
            .collect();
        assert_eq!(delivered.len(), 4);
        assert_eq!(result.delivery().observations.sent, 4);
    })
    .await;
}

#[laravel::test]
async fn without_keys_the_experiment_runs_locally() {
    let stub = Stub::start();
    let builder = configure().with_env("LANGFUSE_BASE_URL", stub.url());

    in_app(builder, async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .on_items([ExperimentItem::new("France")])
            .task(capital)
            .run()
            .await
            .unwrap();

        assert_eq!(result.items()[0].output(), &json!("Paris"));
        assert_eq!(result.delivery().observations.sent, 0);
    })
    .await;
    assert!(stub.requests().is_empty());
}

#[laravel::test]
async fn a_blank_experiment_id_is_rejected_before_any_task_runs() {
    let stub = Stub::start();
    let calls = AtomicUsize::new(0);

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .experiment_id(" ")
            .on_items([ExperimentItem::new("France")])
            .task(|item| {
                calls.fetch_add(1, Ordering::Relaxed);
                capital(item)
            })
            .run()
            .await;

        assert!(matches!(result, Err(Error::InvalidExperiment(_))), "{result:?}");
        langfuse.flush().await;
    })
    .await;
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert!(stub.requests().is_empty());
}

#[laravel::test]
async fn an_experiment_id_with_a_comma_is_rejected() {
    let stub = Stub::start();
    let calls = AtomicUsize::new(0);

    in_app(exporting_to(&stub), async |_, langfuse| {
        for experiment_id in ["east,west", ","] {
            let result = langfuse
                .experiment("capitals")
                .experiment_id(experiment_id)
                .on_items([ExperimentItem::new("France")])
                .task(|item| {
                    calls.fetch_add(1, Ordering::Relaxed);
                    capital(item)
                })
                .run()
                .await;

            assert!(
                matches!(&result, Err(Error::InvalidExperiment(problem)) if problem.contains("comma")),
                "{experiment_id:?}: {result:?}"
            );
        }
        langfuse.flush().await;
    })
    .await;
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert!(stub.requests().is_empty());
}

#[laravel::test]
async fn an_explicit_experiment_id_and_run_name_are_used_verbatim() {
    let stub = Stub::start();

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("capitals")
            .experiment_id("capitals-2026")
            .run_name("nightly")
            .on_items([ExperimentItem::new("France")])
            .task(capital)
            .run()
            .await
            .unwrap();

        assert_eq!(result.name(), "capitals");
        assert_eq!(result.experiment_id(), "capitals-2026");
        assert_eq!(result.run_name(), "nightly");
        assert_eq!(result.description(), None);
    })
    .await;

    let spans = exported_spans(&stub);
    for name in [RUN, TASK] {
        let span = named(&spans, name);
        assert_eq!(attribute(span, "langfuse.experiment.id"), Some("capitals-2026"));
        assert_eq!(attribute(span, "langfuse.experiment.name"), Some("nightly"));
    }
}

#[laravel::test]
async fn the_run_name_defaults_to_the_name_and_start_time() {
    let stub = Stub::start();

    in_experiment_app(exporting_to(&stub), async |app, langfuse| {
        app.travel_to("2026-03-04T05:06:07.089Z".parse::<Timestamp>().unwrap());
        let result = langfuse
            .experiment("capitals")
            .on_items([ExperimentItem::new("France")])
            .task(capital)
            .run()
            .await
            .unwrap();

        assert_eq!(result.run_name(), "capitals - 2026-03-04T05:06:07.089Z");
    })
    .await;

    let spans = exported_spans(&stub);
    assert_eq!(
        attribute(named(&spans, RUN), "langfuse.experiment.name"),
        Some("capitals - 2026-03-04T05:06:07.089Z")
    );
}

#[laravel::test]
async fn a_keyless_run_outside_the_application_names_itself_without_panicking() {
    let app = configure().create();
    let langfuse = app.resolve::<Langfuse>().await;

    let result: ExperimentResult = tokio::spawn(async move {
        langfuse
            .experiment("capitals")
            .on_items([ExperimentItem::new("France")])
            .task(capital)
            .run()
            .await
    })
    .await
    .unwrap()
    .unwrap();

    let started = result.run_name().strip_prefix("capitals - ").unwrap();
    assert!(started.ends_with('Z'), "{started}");
    started.parse::<Timestamp>().unwrap();
    assert_eq!(result.items()[0].output(), &json!("Paris"));
}

#[laravel::test]
async fn experiment_urls_use_the_project() {
    let stub = Stub::start();

    in_app(exporting_to(&stub), async |_, langfuse| {
        let http = answer_projects(PROJECT_ID);
        let result = langfuse
            .experiment("capitals")
            .experiment_id("capitals/2026 run")
            .on_items([ExperimentItem::new("France")])
            .task(capital)
            .run()
            .await
            .unwrap();

        let expected = format!(
            "{}/project/{PROJECT_ID}/experiments/results?baseline=capitals%2F2026%20run",
            stub.url()
        );
        assert_eq!(result.experiment_url(), Some(expected.as_str()));
        assert_eq!(project_lookups(&http), 1);
    })
    .await;
    assert!(stub.requests().iter().all(|request| request.path == TRACES_PATH));
}

#[laravel::test]
async fn the_project_is_looked_up_once_per_service() {
    let stub = Stub::start();

    in_app(exporting_to(&stub), async |_, langfuse| {
        let http = answer_projects(PROJECT_ID);
        for _ in 0..2 {
            let result = langfuse
                .experiment("capitals")
                .on_items([ExperimentItem::new("France")])
                .task(capital)
                .run()
                .await
                .unwrap();
            assert!(result.experiment_url().is_some());
        }

        assert_eq!(project_lookups(&http), 1);
    })
    .await;
}

#[laravel::test]
async fn a_failed_project_lookup_gives_a_random_id_and_no_url() {
    let stub = Stub::start();

    in_app(exporting_to(&stub), async |_, langfuse| {
        let http = client::fake()
            .with("*/api/public/projects", 500)
            .prevent_stray_requests();
        let result = langfuse
            .experiment("capitals")
            .on_items([ExperimentItem::new("France")])
            .task(capital)
            .run()
            .await
            .unwrap();

        assert!(
            is_lowercase_hex(result.experiment_id(), 16),
            "{}",
            result.experiment_id()
        );
        assert_eq!(result.experiment_url(), None);
        assert_eq!(result.items()[0].output(), &json!("Paris"));
        assert!(project_lookups(&http) >= 1);
    })
    .await;
    assert!(stub.requests().iter().all(|request| request.path == TRACES_PATH));
}

#[laravel::test]
async fn an_explicit_experiment_id_survives_a_failed_lookup_and_disabled_export() {
    let stub = Stub::start();
    let disabled = with_keys().with_env("LANGFUSE_TRACING_ENABLED", "false");

    for (builder, failing) in [(exporting_to(&stub), true), (disabled, false)] {
        in_app(builder, async |_, langfuse| {
            if failing {
                let _projects = client::fake()
                    .with("*/api/public/projects", 500)
                    .prevent_stray_requests();
            }
            let result = langfuse
                .experiment("capitals")
                .experiment_id("capitals-2026")
                .on_items([ExperimentItem::new("France")])
                .task(capital)
                .run()
                .await
                .unwrap();

            assert_eq!(result.experiment_id(), "capitals-2026");
            assert_eq!(result.experiment_url(), None);
        })
        .await;
    }
}

#[laravel::test]
async fn the_project_is_not_looked_up_when_nothing_can_be_exported() {
    in_app(
        with_keys().with_env("LANGFUSE_TRACING_ENABLED", "false"),
        async |_, langfuse| {
            let http = answer_projects(PROJECT_ID);
            let result = langfuse
                .experiment("capitals")
                .on_items([ExperimentItem::new("France")])
                .task(capital)
                .run()
                .await
                .unwrap();

            assert_eq!(result.items()[0].output(), &json!("Paris"));
            assert_eq!(result.experiment_url(), None);
            assert_eq!(project_lookups(&http), 0);
        },
    )
    .await;
}

#[laravel::test]
async fn dataset_experiments_have_a_stable_id_per_project_dataset_and_run() {
    let stub = Stub::start();

    in_app(exporting_to(&stub), async |_, langfuse| {
        let items = json!([dataset_item(
            "item-1",
            json!({"country": "France"}),
            json!("Paris"),
            json!(null)
        )]);
        let _langfuse_api = answer_dataset(GOLDEN_PROJECT_ID, items);
        let capitals = snapshot(langfuse, None).await;

        let mut ids = Vec::new();
        for run_name in ["my-run", "Läufe \"v2\" 🚀 – 2026-10-06T12:00:00.000Z"] {
            let result = langfuse
                .experiment("capitals")
                .run_name(run_name)
                .on(&capitals)
                .task(capital_of)
                .run()
                .await
                .unwrap();
            ids.push(result.experiment_id().to_owned());
        }

        assert_eq!(ids, ["a1164c0f238e4173", "dce21641128b88a8"]);
    })
    .await;
}

#[laravel::test]
async fn dataset_items_are_identified_by_their_ids() {
    let stub = Stub::start();

    in_app(exporting_to(&stub), async |_, langfuse| {
        let items = json!([
            dataset_item("item-1", json!({"country": "France"}), json!("Paris"), json!(null)),
            dataset_item("item-2", json!({"country": "Japan"}), json!("Tokyo"), json!(null)),
        ]);
        let _langfuse_api = answer_dataset(PROJECT_ID, items);
        let capitals = snapshot(langfuse, None).await;
        let result = langfuse
            .experiment("capitals")
            .on(&capitals)
            .task(|item| async move {
                langfuse.generation("answer").run_infallible(async |_| ()).await;
                capital_of(item).await
            })
            .run()
            .await
            .unwrap();

        let spans = exported_spans(&stub);
        assert_eq!(spans.len(), 6);
        let ids: Vec<&str> = result.items().iter().map(|item| item.item_id()).collect();
        assert_eq!(ids, ["item-1", "item-2"]);
        assert_eq!(result.items()[1].output(), &json!("Tokyo"));
        for item in result.items() {
            for name in [RUN, TASK, "answer"] {
                let span = span_in(&spans, item.trace_id(), name);
                assert_eq!(
                    attribute(span, "langfuse.experiment.item.id"),
                    Some(item.item_id()),
                    "{name}"
                );
                assert_eq!(
                    attribute(span, "langfuse.experiment.dataset.id"),
                    Some(DATASET_ID),
                    "{name}"
                );
            }
        }
    })
    .await;
}

#[laravel::test]
async fn items_of_a_versioned_snapshot_record_the_version() {
    let stub = Stub::start();

    in_app(exporting_to(&stub), async |_, langfuse| {
        let items = json!([dataset_item(
            "item-1",
            json!({"country": "France"}),
            json!("Paris"),
            json!(null)
        )]);
        let version: Timestamp = "2026-01-21T14:35:42.125Z".parse().unwrap();
        let _langfuse_api = answer_dataset(PROJECT_ID, items);
        let versioned = snapshot(langfuse, Some(version)).await;
        let latest = snapshot(langfuse, None).await;
        let mut traces = Vec::new();
        for capitals in [&versioned, &latest] {
            let result = langfuse
                .experiment("capitals")
                .on(capitals)
                .task(|item| async move {
                    langfuse.generation("answer").run_infallible(async |_| ()).await;
                    capital_of(item).await
                })
                .run()
                .await
                .unwrap();
            traces.push(result.items()[0].trace_id().to_owned());
        }

        let spans = exported_spans(&stub);
        let version_of =
            |trace: &str, name: &str| attribute(span_in(&spans, trace, name), "langfuse.experiment.item.version");
        assert_eq!(version_of(&traces[0], RUN), Some("2026-01-21T14:35:42.125Z"));
        assert_eq!(version_of(&traces[0], TASK), Some("2026-01-21T14:35:42.125Z"));
        assert_eq!(version_of(&traces[0], "answer"), None);
        assert_eq!(version_of(&traces[1], RUN), None);
        assert_eq!(version_of(&traces[1], TASK), None);
    })
    .await;
}

#[laravel::test]
async fn dataset_items_added_as_items_run_as_local_items_with_their_ids() {
    let stub = Stub::start();

    in_app(exporting_to(&stub), async |_, langfuse| {
        let items = json!([dataset_item(
            "item-1",
            json!({"country": "France"}),
            json!("Paris"),
            json!(null)
        )]);
        let version: Timestamp = "2026-01-21T14:35:42.125Z".parse().unwrap();
        let _langfuse_api = answer_dataset(PROJECT_ID, items);
        let capitals = snapshot(langfuse, Some(version)).await;
        let first = langfuse
            .experiment("capitals")
            .on(&capitals)
            .task(capital_of)
            .run()
            .await
            .unwrap();
        let rerun = first.items()[0].item().clone();
        let result = langfuse
            .experiment("capitals")
            .on(&capitals)
            .on_items([rerun])
            .task(capital_of)
            .run()
            .await
            .unwrap();

        let spans = exported_spans(&stub);
        let [hosted, local] = result.items() else {
            panic!("expected two results, got {:?}", result.items());
        };
        assert_eq!(local.item_id(), "item-1");
        assert_eq!(
            attribute(
                span_in(&spans, hosted.trace_id(), RUN),
                "langfuse.experiment.dataset.id"
            ),
            Some(DATASET_ID)
        );
        for name in [RUN, TASK] {
            let span = span_in(&spans, local.trace_id(), name);
            assert_eq!(attribute(span, "langfuse.experiment.item.id"), Some("item-1"), "{name}");
            for key in [
                "langfuse.experiment.dataset.id",
                "langfuse.experiment.item.version",
                "langfuse.observation.metadata.dataset_id",
                "langfuse.observation.metadata.dataset_item_id",
            ] {
                assert_eq!(attribute(span, key), None, "{name} {key}");
            }
        }
    })
    .await;
}

#[laravel::test]
async fn dataset_item_metadata_and_expected_output_are_recorded() {
    let stub = Stub::start();

    in_app(exporting_to(&stub), async |_, langfuse| {
        let items = json!([dataset_item(
            "item-1",
            json!({"country": "France"}),
            json!({"capital": "Paris"}),
            json!({"region": "europe"}),
        )]);
        let _langfuse_api = answer_dataset(PROJECT_ID, items);
        let capitals = snapshot(langfuse, None).await;
        let result = langfuse
            .experiment("capitals")
            .on(&capitals)
            .task(capital_of)
            .run()
            .await
            .unwrap();

        let item = result.items()[0].item();
        assert_eq!(item.input, json!({"country": "France"}));
        assert_eq!(item.expected_output, Some(json!({"capital": "Paris"})));
        assert_eq!(item.metadata, Some(json!({"region": "europe"})));
        let spans = exported_spans(&stub);
        for name in [RUN, TASK] {
            let span = named(&spans, name);
            assert_eq!(
                attribute(span, "langfuse.observation.input"),
                Some(r#"{"country":"France"}"#)
            );
            assert_eq!(
                attribute(span, "langfuse.experiment.item.expected_output"),
                Some(r#"{"capital":"Paris"}"#)
            );
            assert_eq!(
                attribute(span, "langfuse.experiment.item.metadata"),
                Some(r#"{"region":"europe"}"#)
            );
            assert_eq!(attribute(span, "langfuse.observation.metadata.region"), Some("europe"));
        }
    })
    .await;
}

#[laravel::test]
async fn the_run_and_task_record_the_experiment_run_metadata() {
    let stub = Stub::start();

    in_app(exporting_to(&stub), async |_, langfuse| {
        let items = json!([dataset_item(
            "item-1",
            json!({"country": "France"}),
            json!("Paris"),
            json!({
                "experiment_name": "theirs",
                "experiment_run_name": "theirs",
                "dataset_id": "theirs",
                "dataset_item_id": "theirs",
                "region": "europe",
            }),
        )]);
        let _langfuse_api = answer_dataset(PROJECT_ID, items);
        let capitals = snapshot(langfuse, None).await;
        langfuse
            .experiment("capitals")
            .run_name("nightly")
            .on(&capitals)
            .task(capital_of)
            .run()
            .await
            .unwrap();
    })
    .await;

    let spans = exported_spans(&stub);
    for name in [RUN, TASK] {
        let span = named(&spans, name);
        let metadata = |key: &str| attribute(span, &format!("langfuse.observation.metadata.{key}"));
        assert_eq!(metadata("experiment_name"), Some("capitals"), "{name}");
        assert_eq!(metadata("experiment_run_name"), Some("nightly"), "{name}");
        assert_eq!(metadata("dataset_id"), Some(DATASET_ID), "{name}");
        assert_eq!(metadata("dataset_item_id"), Some("item-1"), "{name}");
        assert_eq!(metadata("region"), Some("europe"), "{name}");
    }
}

#[laravel::test]
async fn exactly_the_maximum_items_run_at_once() {
    let stub = Stub::start();
    let (in_flight, peak, entered) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
    let (open, gate) = tokio::sync::watch::channel(false);

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let experiment = langfuse
            .experiment("capitals")
            .max_concurrency(2)
            .on_items((0..5).map(ExperimentItem::new))
            .task(|item| {
                let mut gate = gate.clone();
                let (in_flight, peak, entered, open) = (&in_flight, &peak, &entered, &open);
                async move {
                    peak.fetch_max(in_flight.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    if entered.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
                        open.send_replace(true);
                    }
                    gate.wait_for(|open| *open).await.unwrap();
                    tokio::task::yield_now().await;
                    in_flight.fetch_sub(1, Ordering::SeqCst);
                    Ok::<_, Error>(item.input)
                }
            })
            .run();
        let result = tokio::time::timeout(Duration::from_secs(5), experiment)
            .await
            .expect("fewer than 2 items ran at once")
            .unwrap();

        assert_eq!(result.items().len(), 5);
    })
    .await;
    assert_eq!(peak.load(Ordering::SeqCst), 2);
}

#[laravel::test]
async fn results_keep_the_input_order() {
    let stub = Stub::start();
    let finished = Mutex::new(Vec::new());

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let result = langfuse
            .experiment("countdown")
            .on_items((0..4_u64).map(ExperimentItem::new))
            .task(|item| {
                let finished = &finished;
                async move {
                    let index = item.input.as_u64().unwrap();
                    tokio::time::sleep(Duration::from_millis(40 - 10 * index)).await;
                    finished.lock().unwrap().push(index);
                    Ok::<_, Error>(index)
                }
            })
            .run()
            .await
            .unwrap();

        let outputs: Vec<(usize, &Value)> = result
            .items()
            .iter()
            .map(|item| (item.index(), item.output()))
            .collect();
        assert_eq!(
            outputs,
            [(0, &json!(0)), (1, &json!(1)), (2, &json!(2)), (3, &json!(3))]
        );
    })
    .await;
    assert_eq!(*finished.lock().unwrap(), [3, 2, 1, 0]);
}

#[laravel::test]
async fn a_zero_concurrency_is_rejected() {
    let stub = Stub::start();
    let calls = AtomicUsize::new(0);

    in_app(exporting_to(&stub), async |_, langfuse| {
        let http = answer_projects(PROJECT_ID);
        let result = langfuse
            .experiment("capitals")
            .max_concurrency(0)
            .on_items([ExperimentItem::new("France")])
            .task(|item| {
                calls.fetch_add(1, Ordering::Relaxed);
                capital(item)
            })
            .run()
            .await;

        assert!(matches!(result, Err(Error::InvalidExperiment(_))), "{result:?}");
        assert_eq!(project_lookups(&http), 0);
        langfuse.flush().await;
    })
    .await;
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert!(stub.requests().is_empty());
}

#[laravel::test]
async fn dropping_the_run_cancels_in_flight_items() {
    let stub = Stub::start();
    let started = AtomicUsize::new(0);

    in_experiment_app(exporting_to(&stub), async |_, langfuse| {
        let experiment = langfuse
            .experiment("capitals")
            .max_concurrency(2)
            .on_items([
                ExperimentItem::new("France"),
                ExperimentItem::new("Japan"),
                ExperimentItem::new("Peru"),
            ])
            .task(|_| {
                started.fetch_add(1, Ordering::SeqCst);
                std::future::pending::<Result<Value, Error>>()
            })
            .run();

        assert!(
            tokio::time::timeout(Duration::from_millis(50), experiment)
                .await
                .is_err()
        );
        tokio::task::yield_now().await;
        assert_eq!(started.load(Ordering::SeqCst), 2);
        langfuse.flush().await;
    })
    .await;

    let spans = exported_spans(&stub);
    assert_eq!(spans.len(), 4);
    for span in &spans {
        assert_eq!(
            attribute(span, "langfuse.observation.level"),
            Some("WARNING"),
            "{}",
            span.name
        );
        assert_eq!(
            attribute(span, "langfuse.observation.status_message"),
            Some("cancelled"),
            "{}",
            span.name
        );
    }
    let mut names: Vec<&str> = spans.iter().map(|span| span.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, [RUN, RUN, TASK, TASK]);
}
