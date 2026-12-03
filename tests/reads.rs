mod support;

use langfuse::{
    Error, ExperimentItemsQuery, ExperimentsQuery, Kind, MetricsQuery, ObservationV2, ObservationsQuery, ScoreRecord,
    ScoreSubject, ScoreSubjectFilter, ScoresQuery,
};
use laravel::http::client::{self, HttpFake, Request};
use laravel::time::Timestamp;
use reqwest::Url;
use serde_json::{Value, json};
use support::{in_app, openapi, with_keys};

const EXPERIMENTS: &str = "https://cloud.langfuse.com/api/public/experiments";
const EXPERIMENT_ITEMS: &str = "https://cloud.langfuse.com/api/public/experiment-items";
const OBSERVATIONS: &str = "https://cloud.langfuse.com/api/public/v2/observations";
const SCORES: &str = "https://cloud.langfuse.com/api/public/v3/scores";
const SCORE_CONFIGS: &str = "https://cloud.langfuse.com/api/public/score-configs";
const METRICS: &str = "https://cloud.langfuse.com/api/public/v2/metrics";

/// The `Authorization` header for the test keys `pk-lf-test` and `sk-lf-test`.
const BASIC_AUTH: &str = "Basic cGstbGYtdGVzdDpzay1sZi10ZXN0";

fn at(time: &str) -> Timestamp {
    time.parse().unwrap()
}

/// A cursor page answer to `GET path`, checked against the pinned spec.
fn cursor_page(path: &str, data: Value, cursor: Option<&str>) -> Value {
    let meta = cursor.map_or_else(|| json!({}), |cursor| json!({"cursor": cursor}));
    let body = json!({"data": data, "meta": meta});
    openapi::check_response("GET", path, 200, &body).unwrap_or_else(|problem| panic!("{problem}"));
    body
}

/// Each sent request's URL without its query, and its decoded query pairs, once the request is
/// checked against the pinned spec.
fn checked_requests(http: &HttpFake) -> Vec<(String, Vec<(String, String)>)> {
    http.sent()
        .iter()
        .map(|request: &Request| {
            openapi::check_request(request.method().as_str(), request.url(), request.body())
                .unwrap_or_else(|problem| panic!("{problem}"));
            assert!(request.has_header("authorization", BASIC_AUTH), "{request:?}");
            assert_eq!(request.method().as_str(), "GET");
            let mut url = Url::parse(request.url()).unwrap();
            let pairs = url.query_pairs().into_owned().collect();
            url.set_query(None);
            (url.to_string(), pairs)
        })
        .collect()
}

fn sent(url: &str, pairs: &[(&str, &str)]) -> (String, Vec<(String, String)>) {
    let pairs = pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect();
    (url.to_owned(), pairs)
}

#[laravel::test]
async fn experiments_are_listed_from_a_start_time() {
    in_app(with_keys(), async |_app, langfuse| {
        let experiment = json!({
            "id": "exp-1",
            "name": "support-qa - 2026-01-21T14:35:42.000Z",
            "description": "Prompt v2",
            "startTime": "2026-01-21T14:35:42.000Z",
            "endTime": "2026-01-21T14:36:10.500Z",
            "itemCount": 12,
            "datasetId": "cm1dataset",
            "metadata": {"model": "gpt-5"},
            "unknownField": true,
        });
        let http = client::fake()
            .with(
                &format!("{EXPERIMENTS}*"),
                cursor_page("/api/public/experiments", json!([experiment]), Some("next-page")),
            )
            .prevent_stray_requests();
        let query = ExperimentsQuery::since(at("2026-01-21T00:00:00Z"))
            .until(at("2026-01-22T00:00:00Z"))
            .name("support-qa")
            .dataset_id("cm1dataset")
            .dataset_id("cm1other")
            .fields("core")
            .fields("metadata")
            .limit(20);

        let page = langfuse.api().experiments().list(query).await.unwrap();

        assert_eq!(
            checked_requests(&http),
            [sent(
                EXPERIMENTS,
                &[
                    ("fromStartTime", "2026-01-21T00:00:00Z"),
                    ("toStartTime", "2026-01-22T00:00:00Z"),
                    ("name", "support-qa"),
                    ("datasetId", "cm1dataset,cm1other"),
                    ("fields", "core,metadata"),
                    ("limit", "20"),
                ]
            )]
        );
        assert_eq!(page.cursor(), Some("next-page"));
        let [experiment] = page.data() else {
            panic!("one experiment: {page:?}")
        };
        assert_eq!(
            (experiment.id(), experiment.name(), experiment.description()),
            ("exp-1", "support-qa - 2026-01-21T14:35:42.000Z", Some("Prompt v2"))
        );
        assert_eq!(
            (experiment.start_time(), experiment.end_time()),
            (at("2026-01-21T14:35:42Z"), at("2026-01-21T14:36:10.5Z"))
        );
        assert_eq!(experiment.item_count(), 12);
        assert_eq!(experiment.dataset_id(), Some("cm1dataset"));
        assert_eq!(experiment.metadata(), Some(&json!({"model": "gpt-5"})));
        assert_eq!(experiment.scores(), None, "scores weren't asked for");
    })
    .await;
}

#[laravel::test]
async fn experiment_items_are_filtered_by_experiment() {
    in_app(with_keys(), async |_app, langfuse| {
        let score = json!({
            "id": "score-1",
            "projectId": "cm1project",
            "name": "exact",
            "source": "API",
            "dataType": "NUMERIC",
            "value": 1.0,
            "timestamp": "2026-01-21T14:35:43.000Z",
            "environment": "sdk-experiment",
            "createdAt": "2026-01-21T14:35:43.000Z",
            "updatedAt": "2026-01-21T14:35:43.000Z",
        });
        let item = json!({
            "id": "obs-run",
            "traceId": "trace-1",
            "startTime": "2026-01-21T14:35:42.000Z",
            "endTime": null,
            "level": "ERROR",
            "environment": "sdk-experiment",
            "experimentId": "exp-1",
            "experimentName": "support-qa",
            "experimentItemId": "item-1",
            "input": "\"Where is my refund?\"",
            "output": "{\"answer\":\"In 3 days.\"}",
            "expectedOutput": null,
            "scores": [score.clone()],
        });
        let http = client::fake()
            .with(
                &format!("{EXPERIMENT_ITEMS}*"),
                cursor_page("/api/public/experiment-items", json!([item]), None),
            )
            .prevent_stray_requests();
        let filter = json!([{"type": "string", "column": "experimentName", "operator": "=", "value": "support-qa"}]);
        let query = ExperimentItemsQuery::since(at("2026-01-21T00:00:00Z"))
            .experiment_id("exp-1")
            .experiment_item_id("item-1")
            .experiment_item_id("item-2")
            .fields("core")
            .fields("io")
            .fields("scores")
            .score_limit(5)
            .filter(filter.clone());

        let page = langfuse.api().experiments().items(query).await.unwrap();

        let filter = filter.to_string();
        assert_eq!(
            checked_requests(&http),
            [sent(
                EXPERIMENT_ITEMS,
                &[
                    ("fromStartTime", "2026-01-21T00:00:00Z"),
                    ("experimentId", "exp-1"),
                    ("experimentItemId", "item-1,item-2"),
                    ("fields", "core,io,scores"),
                    ("scoreLimit", "5"),
                    ("filter", filter.as_str()),
                ]
            )]
        );
        assert_eq!(page.cursor(), None);
        let [item] = page.data() else {
            panic!("one item: {page:?}")
        };
        assert_eq!((item.id(), item.trace_id()), ("obs-run", "trace-1"));
        assert_eq!((item.start_time(), item.end_time()), (at("2026-01-21T14:35:42Z"), None));
        assert_eq!((item.level(), item.environment()), ("ERROR", "sdk-experiment"));
        assert_eq!(
            (item.experiment_id(), item.experiment_name(), item.experiment_item_id()),
            ("exp-1", "support-qa", "item-1")
        );
        assert_eq!(
            item.input(),
            Some("\"Where is my refund?\""),
            "kept as the JSON text sent"
        );
        assert_eq!(item.output(), Some("{\"answer\":\"In 3 days.\"}"));
        assert_eq!(item.expected_output(), None);
        assert_eq!(item.scores(), Some([score].as_slice()));
        assert_eq!(
            (
                item.experiment_dataset_id(),
                item.experiment_item_version(),
                item.metadata()
            ),
            (None, None, None),
            "field groups that weren't asked for are absent"
        );
    })
    .await;
}

#[laravel::test]
async fn an_empty_page_still_returns_its_cursor() {
    in_app(with_keys(), async |_app, langfuse| {
        let experiment = json!({
            "id": "exp-1",
            "name": "support-qa",
            "description": null,
            "startTime": "2026-01-21T14:35:42.000Z",
            "endTime": "2026-01-21T14:36:10.000Z",
            "itemCount": 1,
            "datasetId": null,
        });
        let http = client::fake()
            .with(
                &format!("{EXPERIMENTS}*"),
                client::sequence()
                    .push(cursor_page("/api/public/experiments", json!([]), Some("eyJ2IjoxfQ==")))
                    .push(cursor_page("/api/public/experiments", json!([experiment]), None)),
            )
            .prevent_stray_requests();
        let since = at("2026-01-21T00:00:00Z");

        let first = langfuse
            .api()
            .experiments()
            .list(ExperimentsQuery::since(since))
            .await
            .unwrap();
        let cursor = first.cursor().expect("an empty page can still have more pages");
        let second = langfuse
            .api()
            .experiments()
            .list(ExperimentsQuery::since(since).cursor(cursor))
            .await
            .unwrap();

        assert!(first.data().is_empty());
        assert_eq!(cursor, "eyJ2IjoxfQ==");
        assert_eq!(
            checked_requests(&http),
            [
                sent(EXPERIMENTS, &[("fromStartTime", "2026-01-21T00:00:00Z")]),
                sent(
                    EXPERIMENTS,
                    &[("fromStartTime", "2026-01-21T00:00:00Z"), ("cursor", "eyJ2IjoxfQ==")]
                ),
            ]
        );
        let ids: Vec<&str> = second.data().iter().map(|experiment| experiment.id()).collect();
        assert_eq!(ids, ["exp-1"]);
        assert_eq!(second.data()[0].description(), None);
        assert_eq!(second.data()[0].dataset_id(), None);
        assert_eq!(second.cursor(), None);
    })
    .await;
}

/// An observation with only the `core` field group and the enrichment fields that are always
/// present, as Langfuse sends it, with `fields` merged over it.
fn observation(fields: Value) -> Value {
    let mut observation = json!({
        "id": "obs-1",
        "traceId": "trace-1",
        "startTime": "2026-01-21T14:35:42.000Z",
        "endTime": null,
        "projectId": "cm1project",
        "parentObservationId": null,
        "type": "GENERATION",
        "modelId": null,
        "inputPrice": null,
        "outputPrice": null,
        "totalPrice": null,
    });
    observation
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    observation
}

/// Reads one page of observations for `query`, answered with `observations`, and returns the page's
/// only observation with the request that was sent.
async fn read_one(
    langfuse: &langfuse::Langfuse,
    query: ObservationsQuery,
    observation: Value,
) -> (ObservationV2, (String, Vec<(String, String)>)) {
    let http = client::fake()
        .with(
            &format!("{OBSERVATIONS}*"),
            cursor_page("/api/public/v2/observations", json!([observation]), None),
        )
        .prevent_stray_requests();

    let page = langfuse.api().observations().get_many(query).await.unwrap();

    assert_eq!(page.cursor(), None);
    let [observation] = page.into_data().try_into().expect("one observation");
    let [request] = checked_requests(&http).try_into().expect("one request");
    (observation, request)
}

#[laravel::test]
async fn observations_are_read_with_field_groups_and_filters() {
    in_app(with_keys(), async |_app, langfuse| {
        let filter = json!([{"type": "number", "column": "latency", "operator": ">=", "value": 2.5}]);
        let query = ObservationsQuery::new()
            .fields("core")
            .fields("basic")
            .fields("io")
            .expand_metadata("prompt")
            .expand_metadata("context")
            .limit(100)
            .name("answer")
            .user_id("user-1")
            .session_id("session-1")
            .kind(Kind::Generation)
            .trace_id("trace-1")
            .level("ERROR")
            .environment("production")
            .environment("staging")
            .from_start_time(at("2026-01-21T00:00:00Z"))
            .to_start_time(at("2026-01-22T00:00:00Z"))
            .version("v2")
            .filter(filter.clone());
        let answer = observation(json!({
            "name": "answer",
            "level": "ERROR",
            "statusMessage": "rate limited",
            "environment": "production",
            "userId": "user-1",
            "sessionId": "session-1",
            "version": "v2",
            "isRootObservation": false,
            "bookmarked": false,
            "public": false,
        }));

        let (observation, request) = read_one(langfuse, query, answer).await;

        let filter = filter.to_string();
        assert_eq!(
            request,
            sent(
                OBSERVATIONS,
                &[
                    ("fields", "core,basic,io"),
                    ("expandMetadata", "prompt,context"),
                    ("limit", "100"),
                    ("name", "answer"),
                    ("userId", "user-1"),
                    ("sessionId", "session-1"),
                    ("type", "GENERATION"),
                    ("traceId", "trace-1"),
                    ("level", "ERROR"),
                    ("fromStartTime", "2026-01-21T00:00:00Z"),
                    ("toStartTime", "2026-01-22T00:00:00Z"),
                    ("version", "v2"),
                    ("filter", filter.as_str()),
                    ("environment", "production"),
                    ("environment", "staging"),
                ]
            )
        );
        assert_eq!((observation.id(), observation.kind()), ("obs-1", "GENERATION"));
        assert_eq!(
            (observation.name(), observation.level(), observation.status_message()),
            (Some("answer"), Some("ERROR"), Some("rate limited"))
        );
        assert_eq!(
            (observation.environment(), observation.version()),
            (Some("production"), Some("v2"))
        );
        assert_eq!(
            (observation.user_id(), observation.session_id()),
            (Some("user-1"), Some("session-1"))
        );
        assert_eq!(
            (observation.bookmarked(), observation.public()),
            (Some(false), Some(false))
        );
    })
    .await;
}

#[laravel::test]
async fn observation_io_and_prices_are_kept_as_sent() {
    in_app(with_keys(), async |_app, langfuse| {
        let generation = observation(json!({
            "input": "{\"question\": \"Where is my refund?\"}",
            "output": "Refunds arrive within 3 business days.",
            "metadata": {"prompt": "support"},
            "model": "gpt-5",
            "internalModelId": "cm1model",
            "modelParameters": {"temperature": 0.2},
            "usageDetails": {"input": 12, "output": 30},
            "costDetails": {"input": 0.00003, "output": 0.0003},
            "totalCost": 0.00033,
            "usagePricingTierName": "standard",
            "modelId": "cm1model",
            "inputPrice": "0.0000025",
            "outputPrice": "0.00001",
            "totalPrice": null,
        }));
        let query = ObservationsQuery::new()
            .fields("io")
            .fields("metadata")
            .fields("model")
            .fields("usage");

        let (observation, _request) = read_one(langfuse, query, generation).await;

        assert_eq!(observation.input(), Some("{\"question\": \"Where is my refund?\"}"));
        assert_eq!(observation.output(), Some("Refunds arrive within 3 business days."));
        assert_eq!(
            (
                observation.input_price(),
                observation.output_price(),
                observation.total_price()
            ),
            (Some("0.0000025"), Some("0.00001"), None)
        );
        assert_eq!(observation.metadata(), Some(&json!({"prompt": "support"})));
        assert_eq!(
            (
                observation.model(),
                observation.internal_model_id(),
                observation.model_id()
            ),
            (Some("gpt-5"), Some("cm1model"), Some("cm1model"))
        );
        assert_eq!(observation.model_parameters(), Some(&json!({"temperature": 0.2})));
        let usage = observation.usage_details().expect("usage was asked for");
        assert_eq!((usage["input"], usage["output"]), (12, 30));
        let costs = observation.cost_details().expect("costs come with usage");
        assert_eq!((costs["input"], costs["output"]), (0.00003, 0.0003));
        assert_eq!(observation.total_cost(), Some(0.00033));
        assert_eq!(observation.usage_pricing_tier_name(), Some("standard"));
    })
    .await;
}

#[laravel::test]
async fn missing_field_groups_read_as_absent() {
    in_app(with_keys(), async |_app, langfuse| {
        let query = ObservationsQuery::new().fields("core");

        let (observation, _request) = read_one(langfuse, query, observation(json!({}))).await;

        assert_eq!(
            (observation.id(), observation.trace_id(), observation.project_id()),
            ("obs-1", Some("trace-1"), "cm1project")
        );
        assert_eq!(observation.start_time(), at("2026-01-21T14:35:42Z"));
        assert_eq!(
            (observation.end_time(), observation.parent_observation_id()),
            (None, None)
        );
        assert_eq!(
            (
                observation.name(),
                observation.level(),
                observation.is_root_observation()
            ),
            (None, None, None)
        );
        assert_eq!(
            (observation.completion_start_time(), observation.created_at()),
            (None, None)
        );
        assert_eq!((observation.input(), observation.output()), (None, None));
        assert_eq!(observation.metadata(), None);
        assert_eq!((observation.model(), observation.model_parameters()), (None, None));
        assert_eq!((observation.usage_details(), observation.total_cost()), (None, None));
        assert_eq!((observation.prompt_name(), observation.prompt_version()), (None, None));
        assert_eq!((observation.latency(), observation.time_to_first_token()), (None, None));
        assert_eq!((observation.input_price(), observation.model_id()), (None, None));
        assert_eq!((observation.trace_name(), observation.tags()), (None, None));
    })
    .await;
}

#[laravel::test]
async fn an_empty_parent_filter_selects_observations_without_a_physical_parent() {
    in_app(with_keys(), async |_app, langfuse| {
        let query = ObservationsQuery::new().trace_id("trace-1").parent_observation_id("");

        let (observation, request) = read_one(langfuse, query, observation(json!({}))).await;

        assert_eq!(
            request,
            sent(OBSERVATIONS, &[("traceId", "trace-1"), ("parentObservationId", "")])
        );
        assert_eq!(observation.parent_observation_id(), None);
    })
    .await;
}

#[laravel::test]
async fn root_observations_are_selected_with_is_root_observation() {
    in_app(with_keys(), async |_app, langfuse| {
        let app_root = observation(json!({
            "parentObservationId": "host-span",
            "isRootObservation": true,
            "traceName": "support",
            "tags": ["refunds"],
            "release": "2026.01",
            "promptName": "support",
            "promptVersion": 3,
            "latency": 1.25,
        }));
        let query = ObservationsQuery::new()
            .is_root_observation(true)
            .fields("core")
            .fields("basic")
            .fields("trace_context");

        let (observation, request) = read_one(langfuse, query, app_root).await;

        assert_eq!(
            request,
            sent(
                OBSERVATIONS,
                &[("fields", "core,basic,trace_context"), ("isRootObservation", "true")]
            )
        );
        assert_eq!(
            (observation.is_root_observation(), observation.parent_observation_id()),
            (Some(true), Some("host-span")),
            "an app root may keep its physical parent"
        );
        assert_eq!(
            (observation.trace_name(), observation.tags(), observation.release()),
            (
                Some("support"),
                Some(["refunds".to_owned()].as_slice()),
                Some("2026.01")
            )
        );
        assert_eq!(
            (observation.prompt_name(), observation.prompt_version()),
            (Some("support"), Some(3))
        );
        assert_eq!(observation.latency(), Some(1.25));
    })
    .await;
}

/// A score with the core fields Langfuse always sends, with `fields` merged over it.
fn score(id: &str, data_type: &str, value: Value, fields: Value) -> Value {
    let mut score = json!({
        "id": id,
        "projectId": "cm1project",
        "name": "exact",
        "dataType": data_type,
        "value": value,
        "source": "API",
        "timestamp": "2026-01-21T14:35:43.000Z",
        "environment": "sdk-experiment",
        "createdAt": "2026-01-21T14:35:44.000Z",
        "updatedAt": "2026-01-21T14:35:45.000Z",
    });
    score
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    score
}

/// A `GET /api/public/v3/scores` answer, checked against the pinned spec.
fn scores_page(data: Value) -> Value {
    let body = json!({"data": data, "meta": {"limit": 50}});
    openapi::check_response("GET", "/api/public/v3/scores", 200, &body).unwrap_or_else(|problem| panic!("{problem}"));
    body
}

/// Reads one page of scores for `query`, answered with `body`, and returns its scores with the
/// request that was sent.
async fn read_scores(
    langfuse: &langfuse::Langfuse,
    query: ScoresQuery,
    body: Value,
) -> (Vec<ScoreRecord>, (String, Vec<(String, String)>)) {
    let http = client::fake()
        .with(&format!("{SCORES}*"), body)
        .prevent_stray_requests();

    let page = langfuse.api().scores().get_many(query).await.unwrap();

    let [request] = checked_requests(&http).try_into().expect("one request");
    (page.into_data(), request)
}

#[laravel::test]
async fn scores_are_read_by_experiment_and_id() {
    in_app(with_keys(), async |_app, langfuse| {
        let query = ScoresQuery::new()
            .limit(10)
            .cursor("c1")
            .fields("subject")
            .id("score-1")
            .id("score-2")
            .name("exact")
            .source("API")
            .source("EVAL")
            .data_type("NUMERIC")
            .environment("production")
            .environment("sdk-experiment")
            .config_id("cfg-1")
            .value_min(0.5)
            .value_max(1.0)
            .from_timestamp(at("2026-01-21T00:00:00Z"))
            .to_timestamp(at("2026-01-22T00:00:00Z"))
            .subject(ScoreSubjectFilter::Experiment("exp-1".into()));
        let body = scores_page(json!([score(
            "score-1",
            "NUMERIC",
            json!(0.9),
            json!({"subject": {"kind": "experiment", "id": "exp-1"}})
        )]));

        let (scores, request) = read_scores(langfuse, query, body).await;

        assert_eq!(
            request,
            sent(
                SCORES,
                &[
                    ("limit", "10"),
                    ("cursor", "c1"),
                    ("fields", "subject"),
                    ("id", "score-1,score-2"),
                    ("name", "exact"),
                    ("source", "API,EVAL"),
                    ("dataType", "NUMERIC"),
                    ("environment", "production,sdk-experiment"),
                    ("configId", "cfg-1"),
                    ("valueMin", "0.5"),
                    ("valueMax", "1.0"),
                    ("fromTimestamp", "2026-01-21T00:00:00Z"),
                    ("toTimestamp", "2026-01-22T00:00:00Z"),
                    ("experimentId", "exp-1"),
                ]
            )
        );
        let [score] = scores.as_slice() else {
            panic!("one score: {scores:?}")
        };
        assert_eq!(
            (score.id(), score.name(), score.project_id()),
            ("score-1", "exact", "cm1project")
        );
        assert_eq!((score.source(), score.environment()), ("API", "sdk-experiment"));
        assert_eq!(
            (score.timestamp(), score.created_at(), score.updated_at()),
            (
                at("2026-01-21T14:35:43Z"),
                at("2026-01-21T14:35:44Z"),
                at("2026-01-21T14:35:45Z")
            )
        );
        assert_eq!(score.subject(), Some(&ScoreSubject::Experiment { id: "exp-1".into() }));
    })
    .await;
}

#[laravel::test]
async fn observation_score_reads_send_their_trace() {
    in_app(with_keys(), async |_app, langfuse| {
        let query = ScoresQuery::new()
            .data_type("BOOLEAN")
            .value("true")
            .value("false")
            .queue_id("queue-1")
            .author_user_id("user-1")
            .fields("annotation")
            .subject(ScoreSubjectFilter::Observation {
                trace_id: "trace-1".into(),
                observation_id: "obs-1".into(),
            });
        let body = scores_page(json!([score(
            "score-1",
            "BOOLEAN",
            json!(true),
            json!({"queueId": "queue-1", "authorUserId": "user-1"})
        )]));

        let (scores, request) = read_scores(langfuse, query, body).await;

        assert_eq!(
            request,
            sent(
                SCORES,
                &[
                    ("fields", "annotation"),
                    ("dataType", "BOOLEAN"),
                    ("queueId", "queue-1"),
                    ("authorUserId", "user-1"),
                    ("value", "true,false"),
                    ("traceId", "trace-1"),
                    ("observationId", "obs-1"),
                ]
            )
        );
        assert_eq!(
            (scores[0].queue_id(), scores[0].author_user_id()),
            (Some("queue-1"), Some("user-1"))
        );
        assert_eq!(scores[0].subject(), None, "the subject wasn't asked for");
    })
    .await;
}

#[laravel::test]
async fn score_values_decode_by_data_type() {
    in_app(with_keys(), async |_app, langfuse| {
        let details = json!({"comment": "Matches exactly", "configId": "cfg-1", "metadata": {"evaluator": "exact"}});
        let body = scores_page(json!([
            score("numeric", "NUMERIC", json!(0.9), details),
            score("boolean", "BOOLEAN", json!(true), json!({})),
            score("categorical", "CATEGORICAL", json!("resolved"), json!({})),
            score("text", "TEXT", json!("Clear and friendly."), json!({})),
            score("correction", "CORRECTION", json!("Refunds take 5 days."), json!({})),
        ]));

        let (scores, _request) = read_scores(langfuse, ScoresQuery::new().fields("details"), body).await;

        let decoded: Vec<(&str, &str, &Value)> = scores
            .iter()
            .map(|score| (score.id(), score.data_type(), score.value()))
            .collect();
        assert_eq!(
            decoded,
            [
                ("numeric", "NUMERIC", &json!(0.9)),
                ("boolean", "BOOLEAN", &json!(true)),
                ("categorical", "CATEGORICAL", &json!("resolved")),
                ("text", "TEXT", &json!("Clear and friendly.")),
                ("correction", "CORRECTION", &json!("Refunds take 5 days.")),
            ]
        );
        assert_eq!(scores[0].value().as_f64(), Some(0.9));
        assert_eq!(
            scores[1].value().as_bool(),
            Some(true),
            "booleans read back as JSON booleans"
        );
        assert_eq!(scores[2].value().as_str(), Some("resolved"));
        assert_eq!(
            (scores[0].comment(), scores[0].config_id(), scores[0].metadata()),
            (
                Some("Matches exactly"),
                Some("cfg-1"),
                Some(&json!({"evaluator": "exact"}))
            )
        );
        assert_eq!(
            (scores[1].comment(), scores[1].config_id(), scores[1].metadata()),
            (None, None, None)
        );
    })
    .await;
}

#[laravel::test]
async fn score_subjects_decode_by_kind() {
    in_app(with_keys(), async |_app, langfuse| {
        let subject = |id: &str, subject: Value| score(id, "NUMERIC", json!(1), json!({"subject": subject}));
        let mut body = scores_page(json!([
            subject("trace", json!({"kind": "trace", "id": "trace-1"})),
            subject(
                "observation",
                json!({"kind": "observation", "id": "obs-1", "traceId": "trace-1"})
            ),
            subject("session", json!({"kind": "session", "id": "session-1"})),
            subject("experiment", json!({"kind": "experiment", "id": "exp-1"})),
        ]));
        // A kind Langfuse may add later, which the pinned spec can't describe, so it's added after
        // the page is checked.
        body["data"]
            .as_array_mut()
            .unwrap()
            .push(subject("future", json!({"kind": "dataset", "id": "dataset-1"})));

        let (scores, _request) = read_scores(langfuse, ScoresQuery::new().fields("subject"), body).await;

        let subjects: Vec<Option<&ScoreSubject>> = scores.iter().map(ScoreRecord::subject).collect();
        assert_eq!(
            subjects,
            [
                Some(&ScoreSubject::Trace { id: "trace-1".into() }),
                Some(&ScoreSubject::Observation {
                    id: "obs-1".into(),
                    trace_id: Some("trace-1".into())
                }),
                Some(&ScoreSubject::Session { id: "session-1".into() }),
                Some(&ScoreSubject::Experiment { id: "exp-1".into() }),
                Some(&ScoreSubject::Unknown),
            ]
        );
    })
    .await;
}

#[laravel::test]
async fn score_configs_are_listed_by_page_and_fetched_by_id() {
    in_app(with_keys(), async |_app, langfuse| {
        let config = json!({
            "id": "cfg-1",
            "name": "resolution",
            "dataType": "CATEGORICAL",
            "isArchived": false,
            "minValue": null,
            "maxValue": null,
            "categories": [{"value": 0, "label": "unresolved"}, {"value": 1, "label": "resolved"}],
            "description": "Whether the answer resolved the question",
            "projectId": "cm1project",
            "createdAt": "2026-01-02T03:04:05.000Z",
            "updatedAt": "2026-01-03T03:04:05.000Z",
        });
        let accuracy = json!({
            "id": "cfg-2",
            "name": "accuracy",
            "dataType": "NUMERIC",
            "isArchived": true,
            "minValue": 0,
            "maxValue": 1,
            "projectId": "cm1project",
            "createdAt": "2026-01-02T03:04:05.000Z",
            "updatedAt": "2026-01-02T03:04:05.000Z",
        });
        let page = json!({
            "data": [config.clone(), accuracy],
            "meta": {"page": 2, "limit": 2, "totalItems": 4, "totalPages": 2},
        });
        openapi::check_response("GET", "/api/public/score-configs", 200, &page)
            .unwrap_or_else(|problem| panic!("{problem}"));
        openapi::check_response("GET", "/api/public/score-configs/{configId}", 200, &config)
            .unwrap_or_else(|problem| panic!("{problem}"));
        let http = client::fake()
            .with(&format!("{SCORE_CONFIGS}/cfg-1"), config)
            .with(&format!("{SCORE_CONFIGS}/missing"), 404)
            .with(&format!("{SCORE_CONFIGS}*"), page)
            .prevent_stray_requests();

        let listed = langfuse
            .api()
            .score_configs()
            .list()
            .page(2)
            .limit(2)
            .fetch()
            .await
            .unwrap();
        let fetched = langfuse.api().score_configs().get("cfg-1").await.unwrap();
        let missing = langfuse.api().score_configs().get("missing").await.unwrap_err();

        assert_eq!(
            checked_requests(&http),
            [
                sent(SCORE_CONFIGS, &[("page", "2"), ("limit", "2")]),
                sent(&format!("{SCORE_CONFIGS}/cfg-1"), &[]),
                sent(&format!("{SCORE_CONFIGS}/missing"), &[]),
            ]
        );
        assert_eq!((listed.page(), listed.total_items(), listed.total_pages()), (2, 4, 2));
        let [resolution, accuracy] = listed.data() else {
            panic!("two configs: {listed:?}")
        };
        assert_eq!(resolution, &fetched);
        assert_eq!(
            (fetched.id(), fetched.name(), fetched.data_type(), fetched.is_archived()),
            ("cfg-1", "resolution", "CATEGORICAL", false)
        );
        let categories: Vec<(f64, &str)> = fetched
            .categories()
            .iter()
            .map(|category| (category.value(), category.label()))
            .collect();
        assert_eq!(categories, [(0.0, "unresolved"), (1.0, "resolved")]);
        assert_eq!(fetched.description(), Some("Whether the answer resolved the question"));
        assert_eq!((fetched.min_value(), fetched.max_value()), (None, None));
        assert_eq!(fetched.project_id(), "cm1project");
        assert_eq!(
            (fetched.created_at(), fetched.updated_at()),
            (at("2026-01-02T03:04:05Z"), at("2026-01-03T03:04:05Z"))
        );
        assert_eq!(
            (accuracy.min_value(), accuracy.max_value(), accuracy.is_archived()),
            (Some(0.0), Some(1.0), true)
        );
        assert!(accuracy.categories().is_empty());
        assert_eq!(accuracy.description(), None);
        assert!(
            matches!(&missing, Error::NotFound { resource: "score config", name } if name == "missing"),
            "{missing:?}"
        );
    })
    .await;
}

/// A `GET /api/public/v2/metrics` answer, checked against the pinned spec.
fn metric_rows(rows: Value) -> Value {
    let body = json!({"data": rows});
    openapi::check_response("GET", "/api/public/v2/metrics", 200, &body).unwrap_or_else(|problem| panic!("{problem}"));
    body
}

/// The JSON query sent in the only request's one `query` parameter.
fn sent_metrics_query(http: &HttpFake) -> Value {
    let [(url, pairs)] = checked_requests(http).try_into().expect("one request");
    assert_eq!(url, METRICS);
    let [(name, query)] = pairs.try_into().expect("one query parameter");
    assert_eq!(name, "query");
    serde_json::from_str(&query).unwrap()
}

#[laravel::test]
async fn metrics_queries_are_sent_as_one_json_parameter() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with(&format!("{METRICS}*"), metric_rows(json!([])))
            .prevent_stray_requests();
        let filters = json!([{"column": "environment", "operator": "=", "value": "production", "type": "string"}]);
        let query = MetricsQuery::new("observations", at("2026-01-01T00:00:00Z"), at("2026-02-01T00:00:00Z"))
            .metric("totalCost", "sum")
            .metric("latency", "p95")
            .dimension("providedModelName")
            .dimension("environment")
            .filters(filters.clone())
            .time_dimension("day")
            .order_by("sum_totalCost", "desc")
            .bins(20)
            .row_limit(100);

        langfuse.api().metrics().query(query).await.unwrap();

        assert_eq!(
            sent_metrics_query(&http),
            json!({
                "view": "observations",
                "metrics": [
                    {"measure": "totalCost", "aggregation": "sum"},
                    {"measure": "latency", "aggregation": "p95"},
                ],
                "dimensions": [{"field": "providedModelName"}, {"field": "environment"}],
                "filters": filters,
                "timeDimension": {"granularity": "day"},
                "fromTimestamp": "2026-01-01T00:00:00Z",
                "toTimestamp": "2026-02-01T00:00:00Z",
                "orderBy": [{"field": "sum_totalCost", "direction": "desc"}],
                "config": {"bins": 20, "row_limit": 100},
            })
        );

        let http = client::fake()
            .with(&format!("{METRICS}*"), metric_rows(json!([])))
            .prevent_stray_requests();
        let minimal = MetricsQuery::new("scores-numeric", at("2026-01-01T00:00:00Z"), at("2026-02-01T00:00:00Z"))
            .metric("count", "count");

        langfuse.api().metrics().query(minimal).await.unwrap();

        assert_eq!(
            sent_metrics_query(&http),
            json!({
                "view": "scores-numeric",
                "metrics": [{"measure": "count", "aggregation": "count"}],
                "fromTimestamp": "2026-01-01T00:00:00Z",
                "toTimestamp": "2026-02-01T00:00:00Z",
            }),
            "unset parts are left to the server's defaults"
        );
    })
    .await;
}

#[laravel::test]
async fn metric_rows_keep_their_requested_columns() {
    in_app(with_keys(), async |_app, langfuse| {
        let rows = json!([
            {
                "providedModelName": "gpt-5",
                "time_dimension": "2026-01-21T00:00:00.000Z",
                "sum_totalCost": 1.25,
                "count_count": "42",
                "histogram_latency": [[0.0, 100.0, 3], [100.0, 200.0, 5]],
            },
            {
                "providedModelName": null,
                "time_dimension": "2026-01-22T00:00:00.000Z",
                "sum_totalCost": 0,
                "count_count": "0",
                "histogram_latency": [],
            },
        ]);
        let _http = client::fake()
            .with(&format!("{METRICS}*"), metric_rows(rows.clone()))
            .prevent_stray_requests();
        let query = MetricsQuery::new("observations", at("2026-01-21T00:00:00Z"), at("2026-01-23T00:00:00Z"))
            .metric("totalCost", "sum")
            .metric("count", "count")
            .metric("latency", "histogram")
            .dimension("providedModelName")
            .time_dimension("day");

        let returned = langfuse.api().metrics().query(query).await.unwrap();

        assert_eq!(Value::Array(returned.into_iter().map(Value::Object).collect()), rows);
    })
    .await;
}

#[laravel::test]
async fn a_rejected_metrics_query_is_an_error() {
    in_app(with_keys(), async |_app, langfuse| {
        let rejection = json!({"message": "Invalid request data", "error": "bins must be at most 100"});
        openapi::check_response("GET", "/api/public/v2/metrics", 400, &rejection)
            .unwrap_or_else(|problem| panic!("{problem}"));
        let http = client::fake()
            .with(&format!("{METRICS}*"), client::response().status(400).json(rejection))
            .prevent_stray_requests();
        let query = MetricsQuery::new("observations", at("2026-01-01T00:00:00Z"), at("2026-02-01T00:00:00Z"))
            .metric("latency", "histogram")
            .bins(500);

        let error = langfuse.api().metrics().query(query).await.unwrap_err();

        assert!(
            matches!(&error, Error::Api(error) if error.response().is_some_and(|response| response.status() == 400)),
            "{error:?}"
        );
        assert_eq!(checked_requests(&http).len(), 1, "a rejected query isn't retried");
    })
    .await;
}
