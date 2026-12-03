mod support;

use std::time::Duration;

use langfuse::{Error, Langfuse, NewPrompt, Prompt};
use laravel::http::client::{self, HttpFake, Request};
use serde_json::{Value, json};
use support::{configure, in_app, openapi, with_keys};

const PROJECTS: &str = "https://cloud.langfuse.com/api/public/projects";

/// The `Authorization` header for the test keys `pk-lf-test` and `sk-lf-test`.
const BASIC_AUTH: &str = "Basic cGstbGYtdGVzdDpzay1sZi10ZXN0";

/// A `GET /api/public/projects` answer, checked against the pinned spec.
fn projects(data: Value) -> Value {
    let body = json!({"data": data});
    openapi::check_response("GET", "/api/public/projects", 200, &body).unwrap_or_else(|problem| panic!("{problem}"));
    body
}

fn support_project() -> Value {
    json!({
        "id": "cm1project",
        "name": "Support",
        "organization": {"id": "cm1org", "name": "Acme"},
        "metadata": {"team": "support"},
        "retentionDays": 30,
        "createdAt": "2026-01-01T00:00:00.000Z",
    })
}

fn checked_requests(http: &HttpFake) -> Vec<Request> {
    let sent = http.sent();
    for request in &sent {
        openapi::check_request(request.method().as_str(), request.url(), request.body())
            .unwrap_or_else(|problem| panic!("{problem}"));
    }
    sent
}

#[laravel::test]
async fn auth_check_returns_the_keys_project() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with(PROJECTS, projects(json!([support_project()])))
            .prevent_stray_requests();

        let project = langfuse.auth_check().await.unwrap();
        langfuse.auth_check().await.unwrap();

        assert_eq!((project.id(), project.name()), ("cm1project", "Support"));
        assert_eq!(
            (project.organization_id(), project.organization_name()),
            ("cm1org", "Acme")
        );
        assert_eq!(project.metadata()["team"], "support");
        assert_eq!(project.retention_days(), Some(30));
        let sent = checked_requests(&http);
        assert_eq!(sent.len(), 2, "each check asks Langfuse again: {sent:?}");
        assert!(
            sent.iter()
                .all(|request| request.url() == PROJECTS && request.has_header("authorization", BASIC_AUTH))
        );
    })
    .await;
}

#[laravel::test]
async fn auth_check_reports_rejected_keys() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake().with(PROJECTS, 401).prevent_stray_requests();

        let error = langfuse.auth_check().await.unwrap_err();

        assert!(
            matches!(&error, Error::Api(error) if error.response().is_some_and(|response| response.status() == 401)),
            "{error:?}"
        );
        assert_eq!(checked_requests(&http).len(), 1);
    })
    .await;
}

#[laravel::test]
async fn auth_check_reports_keys_without_a_project() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with(PROJECTS, projects(json!([])))
            .prevent_stray_requests();

        let error = langfuse.auth_check().await.unwrap_err();

        assert!(matches!(error, Error::NoProject), "{error:?}");
        assert_eq!(checked_requests(&http).len(), 1);
    })
    .await;
}

#[laravel::test]
async fn auth_check_without_keys_is_disabled() {
    in_app(configure(), async |_app, langfuse| {
        let http = client::fake().prevent_stray_requests();

        let error = langfuse.auth_check().await.unwrap_err();

        assert!(matches!(error, Error::ApiDisabled), "{error:?}");
        http.assert_nothing_sent();
    })
    .await;
}

#[laravel::test]
async fn project_requests_keep_the_base_url_prefix() {
    let builder = with_keys().with_env("LANGFUSE_BASE_URL", "https://example.test/langfuse");
    in_app(builder, async |_app, langfuse| {
        let url = "https://example.test/langfuse/api/public/projects";
        let http = client::fake()
            .with(url, projects(json!([support_project()])))
            .prevent_stray_requests();

        let projects = langfuse.api().projects().get().await.unwrap();

        assert_eq!(
            projects.iter().map(|project| project.id()).collect::<Vec<_>>(),
            ["cm1project"]
        );
        let sent = checked_requests(&http);
        assert_eq!(sent.iter().map(Request::url).collect::<Vec<_>>(), [url]);
    })
    .await;
}

#[laravel::test]
async fn api_calls_outside_the_application_return_an_error() {
    let app = with_keys().create();
    let langfuse = app.resolve::<Langfuse>().await;
    let outside = langfuse.clone();

    let errors = tokio::spawn(async move {
        let prompts = outside.prompts();
        [
            outside.auth_check().await.map(drop),
            outside.api().projects().get().await.map(drop),
            prompts.get("support").fetch().await.map(drop),
            prompts.create(NewPrompt::text("support", "Hi")).await.map(drop),
            prompts.update_labels("support", 2, ["production"]).await.map(drop),
        ]
    })
    .await
    .expect("calls outside the application don't panic");

    for error in errors {
        assert!(matches!(error, Err(Error::OutsideApplication)), "{error:?}");
    }
}

#[laravel::test]
async fn prompt_fallbacks_are_served_outside_the_application() {
    let app = with_keys().create();
    let langfuse = app.resolve::<Langfuse>().await;
    let outside = langfuse.clone();

    let fetched = tokio::spawn(async move {
        let prompts = outside.prompts();
        [
            prompts.get("support").fallback("Hi {{name}}.").fetch().await,
            prompts
                .get("support")
                .cache_ttl(Duration::ZERO)
                .fallback("Hi {{name}}.")
                .fetch()
                .await,
        ]
    })
    .await
    .expect("fetches outside the application don't panic");

    for prompt in fetched {
        let prompt = prompt.expect("the fallback is served");
        assert!(prompt.is_fallback());
        assert!(
            matches!(&prompt, Prompt::Text(text) if text.template() == "Hi {{name}}."),
            "{prompt:?}"
        );
    }
}
