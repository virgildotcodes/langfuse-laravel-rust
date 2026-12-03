mod support;

use langfuse::{ExperimentItemsQuery, ExperimentsQuery};
use laravel::http::client::{self, HttpFake, Request};
use laravel::time::Timestamp;
use reqwest::Url;
use serde_json::{Value, json};
use support::{in_app, openapi, with_keys};

const EXPERIMENTS: &str = "https://cloud.langfuse.com/api/public/experiments";
const EXPERIMENT_ITEMS: &str = "https://cloud.langfuse.com/api/public/experiment-items";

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
