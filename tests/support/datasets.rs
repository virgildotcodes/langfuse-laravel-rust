//! A Langfuse dataset, `capitals`, answered through Laravel's HTTP fake.

use langfuse::{DatasetSnapshot, Langfuse};
use laravel::http::client::HttpFake;
use laravel::time::Timestamp;
use serde_json::{Value, json};

use super::{answer_projects, openapi};

/// The id of the `capitals` dataset, which is the dataset of the cross-SDK golden vectors for stable
/// experiment ids.
pub const DATASET_ID: &str = "cm9x1dataset0000000000001";

/// A dataset item of the `capitals` dataset, as Langfuse sends it.
pub fn dataset_item(id: &str, input: Value, expected_output: Value, metadata: Value) -> Value {
    json!({
        "id": id,
        "status": "ACTIVE",
        "input": input,
        "expectedOutput": expected_output,
        "metadata": metadata,
        "sourceTraceId": null,
        "sourceObservationId": null,
        "datasetId": DATASET_ID,
        "datasetName": "capitals",
        "createdAt": "2026-01-02T03:04:05.000Z",
        "updatedAt": "2026-01-03T03:04:05.000Z",
        "version": "2026-01-03T03:04:05.000Z",
        "mediaReferences": null,
    })
}

/// Answers the project lookup with `project_id` and the `capitals` dataset with `items` in the
/// current application scope, every answer checked against the pinned spec, for as long as the
/// returned fake is kept.
pub fn answer_dataset(project_id: &str, items: Value) -> HttpFake {
    let dataset = json!({
        "id": DATASET_ID,
        "name": "capitals",
        "description": null,
        "metadata": null,
        "inputSchema": null,
        "expectedOutputSchema": null,
        "projectId": project_id,
        "createdAt": "2026-01-02T03:04:05.000Z",
        "updatedAt": "2026-01-03T03:04:05.000Z",
    });
    let page = json!({
        "data": items,
        "meta": {"page": 1, "limit": 50, "totalItems": items.as_array().unwrap().len(), "totalPages": 1},
    });
    for (path, body) in [
        ("/api/public/v2/datasets/{datasetName}", &dataset),
        ("/api/public/dataset-items", &page),
    ] {
        openapi::check_response("GET", path, 200, body).unwrap_or_else(|problem| panic!("{problem}"));
    }

    answer_projects(project_id)
        .with("*/api/public/v2/datasets/capitals", dataset)
        .with("*/api/public/dataset-items*", page)
}

/// The `capitals` dataset at `version`, or its latest items.
pub async fn snapshot(langfuse: &Langfuse, version: Option<Timestamp>) -> DatasetSnapshot {
    let request = langfuse.datasets().get("capitals");
    let request = match version {
        Some(version) => request.version(version),
        None => request,
    };
    request.fetch().await.unwrap()
}
