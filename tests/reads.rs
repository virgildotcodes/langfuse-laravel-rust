mod support;

use langfuse::{ExperimentItemsQuery, ExperimentsQuery, Kind, ObservationV2, ObservationsQuery};
use laravel::http::client::{self, HttpFake, Request};
use laravel::time::Timestamp;
use reqwest::Url;
use serde_json::{Value, json};
use support::{in_app, openapi, with_keys};

const EXPERIMENTS: &str = "https://cloud.langfuse.com/api/public/experiments";
const EXPERIMENT_ITEMS: &str = "https://cloud.langfuse.com/api/public/experiment-items";
const OBSERVATIONS: &str = "https://cloud.langfuse.com/api/public/v2/observations";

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
