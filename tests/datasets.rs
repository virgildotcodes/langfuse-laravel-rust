mod support;

use std::collections::BTreeMap;

use langfuse::{Error, NewDataset};
use laravel::http::client::{self, HttpFake, Request};
use laravel::time::Timestamp;
use serde_json::{Value, json};
use support::{in_app, openapi, with_keys};

const DATASETS: &str = "https://cloud.langfuse.com/api/public/v2/datasets";

/// The `Authorization` header for the test keys `pk-lf-test` and `sk-lf-test`.
const BASIC_AUTH: &str = "Basic cGstbGYtdGVzdDpzay1sZi10ZXN0";

fn dataset(name: &str) -> Value {
    json!({
        "id": format!("cm1{name}"),
        "name": name,
        "description": "Questions customers asked support",
        "metadata": {"team": "support"},
        "inputSchema": {"type": "object"},
        "expectedOutputSchema": null,
        "projectId": "cm1project",
        "createdAt": "2026-01-02T03:04:05.000Z",
        "updatedAt": "2026-01-03T03:04:05.000Z",
    })
}

/// A `POST /api/public/v2/datasets` answer, checked against the pinned spec.
fn created(dataset: Value) -> Value {
    openapi::check_response("POST", "/api/public/v2/datasets", 200, &dataset)
        .unwrap_or_else(|problem| panic!("{problem}"));
    dataset
}

/// A `GET /api/public/v2/datasets` answer, checked against the pinned spec.
fn page(data: Value, page: u32, limit: u32, total_items: u64, total_pages: u32) -> Value {
    let body = json!({
        "data": data,
        "meta": {"page": page, "limit": limit, "totalItems": total_items, "totalPages": total_pages},
    });
    openapi::check_response("GET", "/api/public/v2/datasets", 200, &body).unwrap_or_else(|problem| panic!("{problem}"));
    body
}

fn checked_requests(http: &HttpFake) -> Vec<Request> {
    let sent = http.sent();
    for request in &sent {
        openapi::check_request(request.method().as_str(), request.url(), request.body())
            .unwrap_or_else(|problem| panic!("{problem}"));
        assert!(request.has_header("authorization", BASIC_AUTH), "{request:?}");
    }
    sent
}

#[laravel::test]
async fn creating_a_dataset_posts_it_once() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with(
                DATASETS,
                client::sequence().push(500).push(created(dataset("support-qa"))),
            )
            .prevent_stray_requests();
        let new_dataset = NewDataset::new("support-qa")
            .description("Questions customers asked support")
            .metadata(json!({"team": "support"}))
            .input_schema(json!({"type": "object"}))
            .expected_output_schema(json!({"type": "string"}));

        let error = langfuse.datasets().create(new_dataset.clone()).await.unwrap_err();

        assert!(
            matches!(&error, Error::Api(error) if error.response().is_some_and(|response| response.status() == 500)),
            "{error:?}"
        );
        assert_eq!(checked_requests(&http).len(), 1, "a failed create isn't retried");

        let created = langfuse.datasets().create(new_dataset).await.unwrap();

        assert_eq!((created.id(), created.name()), ("cm1support-qa", "support-qa"));
        assert_eq!(created.description(), Some("Questions customers asked support"));
        assert_eq!(created.metadata(), Some(&json!({"team": "support"})));
        assert_eq!(created.input_schema(), Some(&json!({"type": "object"})));
        assert_eq!(created.expected_output_schema(), None);
        assert_eq!(created.project_id(), "cm1project");
        assert_eq!(
            created.created_at(),
            "2026-01-02T03:04:05Z".parse::<Timestamp>().unwrap()
        );
        assert_eq!(
            created.updated_at(),
            "2026-01-03T03:04:05Z".parse::<Timestamp>().unwrap()
        );
        let sent = checked_requests(&http);
        assert_eq!(sent.len(), 2);
        for request in &sent {
            assert_eq!((request.method().as_str(), request.url()), ("POST", DATASETS));
            assert_eq!(
                request.json::<Value>().unwrap(),
                json!({
                    "name": "support-qa",
                    "description": "Questions customers asked support",
                    "metadata": {"team": "support"},
                    "inputSchema": {"type": "object"},
                    "expectedOutputSchema": {"type": "string"},
                })
            );
        }
    })
    .await;
}

#[laravel::test]
async fn datasets_are_listed_by_page() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with(
                &format!("{DATASETS}*"),
                page(json!([dataset("support-qa"), dataset("refunds")]), 2, 2, 5, 3),
            )
            .prevent_stray_requests();

        let datasets = langfuse.datasets().list().page(2).limit(2).fetch().await.unwrap();

        assert_eq!(
            datasets.data().iter().map(|dataset| dataset.name()).collect::<Vec<_>>(),
            ["support-qa", "refunds"]
        );
        assert_eq!(
            (
                datasets.page(),
                datasets.limit(),
                datasets.total_items(),
                datasets.total_pages()
            ),
            (2, 2, 5, 3)
        );
        let sent = checked_requests(&http);
        assert_eq!(
            sent.iter()
                .map(|request| (request.method().as_str(), request.url()))
                .collect::<Vec<_>>(),
            [("GET", format!("{DATASETS}?page=2&limit=2").as_str())]
        );
    })
    .await;
}

#[laravel::test]
async fn dataset_lists_are_retried_when_unavailable() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with(
                &format!("{DATASETS}*"),
                client::sequence()
                    .push(503)
                    .push(page(json!([dataset("support-qa")]), 1, 50, 1, 1)),
            )
            .prevent_stray_requests();

        let datasets = langfuse.datasets().list().fetch().await.unwrap();

        assert_eq!(
            datasets.data().iter().map(|dataset| dataset.name()).collect::<Vec<_>>(),
            ["support-qa"]
        );
        let sent = checked_requests(&http);
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert!(sent.iter().all(|request| request.url() == DATASETS), "{sent:?}");
    })
    .await;
}

#[laravel::test]
async fn an_unserializable_payload_fails_the_create_before_sending() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake().prevent_stray_requests();
        let new_dataset = NewDataset::new("support-qa")
            .metadata(BTreeMap::from([((1, 2), 3)]))
            .input_schema(json!({"type": "object"}));

        let error = langfuse.datasets().create(new_dataset).await.unwrap_err();

        assert!(
            matches!(&error, Error::InvalidPayload(problem) if problem.contains("metadata")),
            "{error:?}"
        );
        assert!(http.sent().is_empty(), "nothing is sent");
    })
    .await;
}
