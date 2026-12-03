mod support;

use std::collections::BTreeMap;

use langfuse::{DatasetItemStatus, Error, LangfuseServiceProvider, NewDatasetItem};
use laravel::http::client::{self, HttpFake, Request};
use laravel::time::Timestamp;
use serde_json::{Value, json};
use support::{configure_with, in_app, openapi, with_keys};

const DATASETS: &str = "https://cloud.langfuse.com/api/public/v2/datasets";
const ITEMS: &str = "https://cloud.langfuse.com/api/public/dataset-items";

/// A version of a dataset, as Langfuse writes it.
const VERSION: &str = "2026-01-21T14:35:42Z";

fn checked<'a>(method: &str, path: &str, body: &'a Value) -> &'a Value {
    openapi::check_response(method, path, 200, body).unwrap_or_else(|problem| panic!("{problem}"));
    body
}

fn dataset(name: &str) -> Value {
    let body = json!({
        "id": "cm1dataset",
        "name": name,
        "description": null,
        "metadata": null,
        "inputSchema": null,
        "expectedOutputSchema": null,
        "projectId": "cm1project",
        "createdAt": "2026-01-02T03:04:05.000Z",
        "updatedAt": "2026-01-03T03:04:05.000Z",
    });
    checked("GET", "/api/public/v2/datasets/{datasetName}", &body).clone()
}

fn item(id: &str, status: &str) -> Value {
    json!({
        "id": id,
        "status": status,
        "input": {"question": format!("Question {id}")},
        "expectedOutput": format!("Answer {id}"),
        "metadata": null,
        "sourceTraceId": null,
        "sourceObservationId": null,
        "datasetId": "cm1dataset",
        "datasetName": "support-qa",
        "createdAt": "2026-01-02T03:04:05.000Z",
        "updatedAt": "2026-01-03T03:04:05.000Z",
        "version": "2026-01-03T03:04:05.000Z",
        "mediaReferences": [],
    })
}

/// A `GET /api/public/dataset-items` answer, checked against the pinned spec.
fn items_page(data: Value, page: u32, total_items: u64, total_pages: u32) -> Value {
    let body = json!({
        "data": data,
        "meta": {"page": page, "limit": 50, "totalItems": total_items, "totalPages": total_pages},
    });
    checked("GET", "/api/public/dataset-items", &body).clone()
}

fn checked_requests(http: &HttpFake) -> Vec<Request> {
    let sent = http.sent();
    for request in &sent {
        openapi::check_request(request.method().as_str(), request.url(), request.body())
            .unwrap_or_else(|problem| panic!("{problem}"));
    }
    sent
}

fn sent_urls(sent: &[Request]) -> Vec<(&str, &str)> {
    sent.iter()
        .map(|request| (request.method().as_str(), request.url()))
        .collect()
}

fn item_ids<'a>(items: impl IntoIterator<Item = &'a langfuse::DatasetItem>) -> Vec<&'a str> {
    items.into_iter().map(|item| item.id()).collect()
}

#[laravel::test]
async fn items_are_upserted_by_id() {
    in_app(with_keys(), async |_app, langfuse| {
        let mut stored = item("item-1", "ACTIVE");
        stored["sourceTraceId"] = json!("trace-1");
        stored["sourceObservationId"] = json!("observation-1");
        stored["metadata"] = json!({"source": "ticket"});
        let http = client::fake()
            .with(ITEMS, checked("POST", "/api/public/dataset-items", &stored).clone())
            .prevent_stray_requests();

        let upserted = langfuse
            .datasets()
            .upsert_item(
                NewDatasetItem::new("support-qa")
                    .id("item-1")
                    .input(json!({"question": "Question item-1"}))
                    .expected_output("Answer item-1")
                    .metadata(json!({"source": "ticket"}))
                    .source_trace_id("trace-1")
                    .source_observation_id("observation-1")
                    .status(DatasetItemStatus::Active),
            )
            .await
            .unwrap();

        assert_eq!((upserted.id(), upserted.dataset_name()), ("item-1", "support-qa"));
        assert_eq!(upserted.dataset_id(), "cm1dataset");
        assert_eq!(upserted.status(), DatasetItemStatus::Active);
        assert_eq!(upserted.input(), Some(&json!({"question": "Question item-1"})));
        assert_eq!(upserted.expected_output(), Some(&json!("Answer item-1")));
        assert_eq!(upserted.metadata(), Some(&json!({"source": "ticket"})));
        assert_eq!(
            (upserted.source_trace_id(), upserted.source_observation_id()),
            (Some("trace-1"), Some("observation-1"))
        );
        assert_eq!(
            upserted.created_at(),
            "2026-01-02T03:04:05Z".parse::<Timestamp>().unwrap()
        );
        assert_eq!(
            upserted.updated_at(),
            "2026-01-03T03:04:05Z".parse::<Timestamp>().unwrap()
        );
        assert_eq!(upserted.version(), Some("2026-01-03T03:04:05Z".parse().unwrap()));
        let sent = checked_requests(&http);
        assert_eq!(sent_urls(&sent), [("POST", ITEMS)]);
        assert_eq!(
            sent[0].json::<Value>().unwrap(),
            json!({
                "datasetName": "support-qa",
                "id": "item-1",
                "input": {"question": "Question item-1"},
                "expectedOutput": "Answer item-1",
                "metadata": {"source": "ticket"},
                "sourceTraceId": "trace-1",
                "sourceObservationId": "observation-1",
                "status": "ACTIVE",
            })
        );
    })
    .await;
}

#[laravel::test]
async fn items_are_fetched_and_deleted_by_id() {
    in_app(with_keys(), async |_app, langfuse| {
        let url = format!("{ITEMS}/item-1");
        let deleted = json!({"message": "Dataset item successfully deleted"});
        let http = client::fake()
            .with(
                &url,
                client::sequence()
                    .push(checked("GET", "/api/public/dataset-items/{id}", &item("item-1", "ACTIVE")).clone())
                    .push(checked("DELETE", "/api/public/dataset-items/{id}", &deleted).clone()),
            )
            .prevent_stray_requests();

        let fetched = langfuse.datasets().item("item-1").await.unwrap();
        langfuse.datasets().delete_item("item-1").await.unwrap();

        assert_eq!(fetched.id(), "item-1");
        assert_eq!(fetched.input(), Some(&json!({"question": "Question item-1"})));
        let sent = checked_requests(&http);
        assert_eq!(sent_urls(&sent), [("GET", url.as_str()), ("DELETE", url.as_str())]);
    })
    .await;
}

#[laravel::test]
async fn deleting_an_item_is_not_retried() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with(
                &format!("{ITEMS}/item-1"),
                client::sequence()
                    .push(503)
                    .push(json!({"message": "Dataset item successfully deleted"})),
            )
            .prevent_stray_requests();

        let error = langfuse.datasets().delete_item("item-1").await.unwrap_err();

        assert!(
            matches!(&error, Error::Api(error) if error.response().is_some_and(|response| response.status() == 503)),
            "{error:?}"
        );
        assert_eq!(checked_requests(&http).len(), 1);
    })
    .await;
}

#[laravel::test]
async fn a_delete_without_an_acknowledgement_is_an_error() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with(
                &format!("{ITEMS}/item-1"),
                client::response()
                    .header("content-type", "text/html")
                    .body("<html><body>Welcome to the proxy</body></html>"),
            )
            .prevent_stray_requests();

        let error = langfuse.datasets().delete_item("item-1").await.unwrap_err();

        assert!(matches!(&error, Error::Api(_)), "{error:?}");
        assert_eq!(checked_requests(&http).len(), 1);
    })
    .await;
}

#[laravel::test]
async fn snapshots_fetch_the_dataset_by_name_as_one_path_segment() {
    in_app(with_keys(), async |_app, langfuse| {
        let url = format!("{DATASETS}/evals%2Fqa%20v2");
        let http = client::fake()
            .with(&url, dataset("evals/qa v2"))
            .with(&format!("{ITEMS}*"), items_page(json!([]), 1, 0, 0))
            .prevent_stray_requests();

        let snapshot = langfuse.datasets().get("evals/qa v2").fetch().await.unwrap();

        assert_eq!(snapshot.dataset().name(), "evals/qa v2");
        assert!(snapshot.items().is_empty());
        let sent = checked_requests(&http);
        assert_eq!(sent.len(), 2, "an empty dataset has one page of items: {sent:?}");
        assert_eq!(sent_urls(&sent)[0], ("GET", url.as_str()));
    })
    .await;
}

#[laravel::test]
async fn a_missing_dataset_is_an_error() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with(&format!("{DATASETS}/*"), 404)
            .with(&format!("{ITEMS}/*"), 404)
            .prevent_stray_requests();

        let dataset = langfuse.datasets().get("missing").fetch().await.unwrap_err();
        let item = langfuse.datasets().item("gone").await.unwrap_err();

        assert!(
            matches!(&dataset, Error::NotFound { resource: "dataset", name } if name == "missing"),
            "{dataset:?}"
        );
        assert!(
            matches!(&item, Error::NotFound { resource: "dataset item", name } if name == "gone"),
            "{item:?}"
        );
        assert_eq!(
            checked_requests(&http).len(),
            2,
            "a missing dataset or item isn't asked for again"
        );
    })
    .await;
}

#[laravel::test]
async fn upserting_into_a_missing_dataset_is_not_found() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake().with(ITEMS, 404).prevent_stray_requests();

        let error = langfuse
            .datasets()
            .upsert_item(NewDatasetItem::new("missing").input("Where is my refund?"))
            .await
            .unwrap_err();

        assert!(
            matches!(&error, Error::NotFound { resource: "dataset", name } if name == "missing"),
            "{error:?}"
        );
        assert_eq!(checked_requests(&http).len(), 1);
    })
    .await;
}

#[laravel::test]
async fn a_snapshot_loads_every_page_at_one_version() {
    in_app(with_keys(), async |_app, langfuse| {
        let version: Timestamp = VERSION.parse().unwrap();
        let http = client::fake()
            .with(&format!("{DATASETS}/support-qa"), dataset("support-qa"))
            .with(
                &format!("{ITEMS}*"),
                client::sequence()
                    .push(items_page(json!([item("b", "ACTIVE"), item("a", "ACTIVE")]), 1, 3, 2))
                    .push(items_page(json!([item("c", "ARCHIVED")]), 2, 3, 2)),
            )
            .prevent_stray_requests();

        let snapshot = langfuse
            .datasets()
            .get("support-qa")
            .version(version)
            .fetch()
            .await
            .unwrap();

        assert_eq!(snapshot.dataset().id(), "cm1dataset");
        assert_eq!(snapshot.version(), Some(version));
        assert_eq!(item_ids(snapshot.items()), ["b", "a", "c"]);
        let sent = checked_requests(&http);
        assert_eq!(
            sent_urls(&sent)[1..],
            [
                (
                    "GET",
                    format!("{ITEMS}?datasetName=support-qa&version=2026-01-21T14%3A35%3A42Z&page=1&limit=50").as_str()
                ),
                (
                    "GET",
                    format!("{ITEMS}?datasetName=support-qa&version=2026-01-21T14%3A35%3A42Z&page=2&limit=50").as_str()
                ),
            ]
        );
    })
    .await;
}

#[laravel::test]
async fn a_snapshot_without_a_version_loads_the_latest_items() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with(&format!("{DATASETS}/support-qa"), dataset("support-qa"))
            .with(&format!("{ITEMS}*"), items_page(json!([item("a", "ACTIVE")]), 1, 1, 1))
            .prevent_stray_requests();

        let snapshot = langfuse.datasets().get("support-qa").fetch().await.unwrap();

        assert_eq!(snapshot.version(), None);
        assert_eq!(item_ids(snapshot.items()), ["a"]);
        let sent = checked_requests(&http);
        assert_eq!(
            sent_urls(&sent)[1..],
            [(
                "GET",
                format!("{ITEMS}?datasetName=support-qa&page=1&limit=50").as_str()
            )]
        );
    })
    .await;
}

#[laravel::test]
async fn a_failed_page_fails_the_whole_snapshot() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with(&format!("{DATASETS}/support-qa"), dataset("support-qa"))
            .with(
                &format!("{ITEMS}*"),
                client::sequence()
                    .push(items_page(json!([item("a", "ACTIVE")]), 1, 2, 2))
                    .push(400),
            )
            .prevent_stray_requests();

        let error = langfuse.datasets().get("support-qa").fetch().await.unwrap_err();

        assert!(
            matches!(&error, Error::Api(error) if error.response().is_some_and(|response| response.status() == 400)),
            "{error:?}"
        );
        assert_eq!(checked_requests(&http).len(), 3);
    })
    .await;
}

#[laravel::test]
async fn items_keep_their_payloads_and_media_references_unmasked() {
    let builder = configure_with(LangfuseServiceProvider::default().mask(|_| json!("<masked>")))
        .with_env("LANGFUSE_PUBLIC_KEY", "pk-lf-test")
        .with_env("LANGFUSE_SECRET_KEY", "sk-lf-test");
    in_app(builder, async |_app, langfuse| {
        let reference = "@@@langfuseMedia:type=image/png|id=cm1media|source=bytes@@@";
        let media_references = json!([{
            "field": "input",
            "referenceString": reference,
            "jsonPath": "$['image']",
            "media": {
                "mediaId": "cm1media",
                "contentType": "image/png",
                "contentLength": 1024,
                "url": "https://media.example.test/cm1media.png",
                "urlExpiry": "2026-01-03T04:04:05.000Z",
            },
        }]);
        let mut stored = item("item-1", "ACTIVE");
        stored["input"] = json!({"image": reference, "email": "jane@example.test"});
        stored["mediaReferences"] = media_references.clone();
        let http = client::fake()
            .with(ITEMS, checked("POST", "/api/public/dataset-items", &stored).clone())
            .prevent_stray_requests();

        let upserted = langfuse
            .datasets()
            .upsert_item(
                NewDatasetItem::new("support-qa")
                    .input(json!({"image": reference, "email": "jane@example.test"}))
                    .metadata(json!({"customer": "jane@example.test"})),
            )
            .await
            .unwrap();

        assert_eq!(
            upserted.input(),
            Some(&json!({"image": reference, "email": "jane@example.test"}))
        );
        assert_eq!(upserted.media_references(), Some(&media_references));
        let sent = checked_requests(&http);
        assert_eq!(
            sent[0].json::<Value>().unwrap(),
            json!({
                "datasetName": "support-qa",
                "input": {"image": reference, "email": "jane@example.test"},
                "metadata": {"customer": "jane@example.test"},
            })
        );
    })
    .await;
}

#[laravel::test]
async fn item_statuses_use_the_wire_names() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with(
                ITEMS,
                checked("POST", "/api/public/dataset-items", &item("item-1", "ARCHIVED")).clone(),
            )
            .with(
                &format!("{ITEMS}?*"),
                items_page(json!([item("a", "ACTIVE"), item("b", "ARCHIVED")]), 1, 2, 1),
            )
            .prevent_stray_requests();

        let archived = langfuse
            .datasets()
            .upsert_item(
                NewDatasetItem::new("support-qa")
                    .id("item-1")
                    .status(DatasetItemStatus::Archived),
            )
            .await
            .unwrap();
        let page = langfuse
            .datasets()
            .items("support-qa")
            .page(1)
            .limit(50)
            .fetch()
            .await
            .unwrap();

        assert_eq!(archived.status(), DatasetItemStatus::Archived);
        assert_eq!(
            page.data().iter().map(|item| item.status()).collect::<Vec<_>>(),
            [DatasetItemStatus::Active, DatasetItemStatus::Archived]
        );
        let sent = checked_requests(&http);
        assert_eq!(sent[0].json::<Value>().unwrap()["status"], "ARCHIVED");
        assert_eq!(
            sent_urls(&sent)[1],
            (
                "GET",
                format!("{ITEMS}?datasetName=support-qa&page=1&limit=50").as_str()
            )
        );
    })
    .await;
}

#[laravel::test]
async fn an_unserializable_payload_fails_the_upsert_before_sending() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake().prevent_stray_requests();
        let item = NewDatasetItem::new("support-qa")
            .id("item-1")
            .input(BTreeMap::from([((1, 2), 3)]))
            .expected_output("A new answer");

        let error = langfuse.datasets().upsert_item(item).await.unwrap_err();

        assert!(
            matches!(&error, Error::InvalidPayload(problem) if problem.contains("input")),
            "{error:?}"
        );
        assert!(http.sent().is_empty(), "nothing is sent");
    })
    .await;
}
