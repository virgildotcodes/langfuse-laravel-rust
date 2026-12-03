mod support;

use langfuse::{Error, Langfuse};
use laravel::foundation::ApplicationBuilder;
use laravel::http::client;
use serde_json::json;
use support::stub::Stub;
use support::{exported_spans, exporting_to, int_attribute, named, string_attribute};

const PROMPTS: &str = "*/api/public/v2/prompts/*";

/// Runs `test` in `builder`'s application, where HTTP fakes apply, with its Langfuse service.
async fn in_app(builder: ApplicationBuilder, test: impl AsyncFnOnce(&Langfuse)) {
    let app = builder.create();
    let langfuse = app.resolve::<Langfuse>().await;
    app.scope(async || test(&langfuse).await).await;
}

#[laravel::test]
async fn generations_link_the_prompt_version_they_used() {
    let stub = Stub::start();
    in_app(exporting_to(&stub), async |langfuse| {
        let _http = client::fake().with(
            PROMPTS,
            json!({
                "type": "text",
                "name": "support/refunds",
                "version": 4,
                "labels": ["production"],
                "prompt": "Help {{name}}.",
            }),
        );
        let prompt = langfuse.prompts().get("support/refunds").fetch().await.unwrap();

        let _ = langfuse
            .generation("planned")
            .prompt(&prompt)
            .run(async |_| Ok::<_, Error>(()))
            .await;
        let _ = langfuse
            .generation("answered")
            .run(async |generation| {
                generation.prompt(&prompt);
                Ok::<_, Error>(())
            })
            .await;
        langfuse.flush().await;
    })
    .await;

    let spans = exported_spans(&stub);
    for name in ["planned", "answered"] {
        let span = named(&spans, name);
        assert_eq!(
            string_attribute(&span.attributes, "langfuse.observation.prompt.name"),
            Some("support/refunds"),
            "{name}"
        );
        assert_eq!(
            int_attribute(&span.attributes, "langfuse.observation.prompt.version"),
            Some(4),
            "{name}"
        );
    }
}

#[laravel::test]
async fn fallback_prompts_are_not_linked() {
    let stub = Stub::start();
    in_app(exporting_to(&stub), async |langfuse| {
        let _http = client::fake().with(PROMPTS, 404);
        let fallback = langfuse
            .prompts()
            .get("support")
            .fallback("Help {{name}}.")
            .fetch()
            .await
            .unwrap();
        assert!(fallback.is_fallback());

        let _ = langfuse
            .generation("answer")
            .prompt(&fallback)
            .run(async |generation| {
                generation.prompt(&fallback);
                Ok::<_, Error>(())
            })
            .await;
        langfuse.flush().await;
    })
    .await;

    let spans = exported_spans(&stub);
    let span = named(&spans, "answer");
    let keys: Vec<&str> = span.attributes.iter().map(|attribute| attribute.key.as_str()).collect();
    assert!(
        !keys.iter().any(|key| key.starts_with("langfuse.observation.prompt")),
        "{keys:?}"
    );
}
