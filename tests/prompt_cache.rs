mod support;

use std::time::{Duration, Instant};

use langfuse::{ChatEntry, ChatMessage, Langfuse, Prompt};
use laravel::foundation::{Application, ApplicationBuilder};
use laravel::http::client::{self, HttpFake};
use serde_json::{Value, json};
use support::with_keys;

const PROMPTS: &str = "https://cloud.langfuse.com/api/public/v2/prompts/*";

fn text_prompt(version: u32, template: &str) -> Value {
    json!({
        "type": "text",
        "name": "support",
        "version": version,
        "labels": ["production"],
        "tags": [],
        "config": {},
        "prompt": template,
    })
}

/// Runs `test` in `builder`'s application, where HTTP fakes and the cache apply.
async fn in_app(builder: ApplicationBuilder, test: impl AsyncFnOnce(&Application, &Langfuse)) {
    let app = builder.create();
    let langfuse = app.resolve::<Langfuse>().await;
    app.scope(async || test(&app, &langfuse).await).await;
}

/// Waits up to 5 seconds for the fake to have recorded `count` requests.
async fn wait_for_requests(http: &HttpFake, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while http.sent().len() < count {
        assert!(
            Instant::now() < deadline,
            "expected {count} requests, got {:?}",
            http.sent()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn template(prompt: &Prompt) -> &str {
    match prompt {
        Prompt::Text(text) => text.template(),
        Prompt::Chat(_) => panic!("expected a text prompt, got {prompt:?}"),
    }
}

#[laravel::test]
async fn cached_prompts_are_served_without_a_request() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with(
                "*/prompts/support?*",
                client::sequence()
                    .push(text_prompt(1, "Hello."))
                    .push(text_prompt(2, "Hi.")),
            )
            .with(
                "*/prompts/chat?*",
                client::sequence().push(json!({
                    "type": "chat",
                    "name": "chat",
                    "version": 1,
                    "labels": ["production"],
                    "prompt": [
                        {"role": "system", "content": "Be {{tone}}."},
                        {"type": "placeholder", "name": "history"},
                    ],
                })),
            )
            .prevent_stray_requests();

        let text = langfuse.prompts().get("support").fetch().await.unwrap();
        let chat = langfuse.prompts().get("chat").fetch().await.unwrap();

        assert_eq!(text.version(), 1);
        assert_eq!(langfuse.prompts().get("support").fetch().await.unwrap(), text);
        assert_eq!(langfuse.prompts().get("chat").fetch().await.unwrap(), chat);
        http.assert_sent_count(2);
    })
    .await;
}

#[laravel::test]
async fn stale_prompts_are_served_while_refreshing() {
    in_app(with_keys(), async |app, langfuse| {
        let http = client::fake()
            .with(
                PROMPTS,
                client::sequence()
                    .push(text_prompt(1, "Hello."))
                    .push(text_prompt(2, "Hi.")),
            )
            .prevent_stray_requests();
        langfuse.prompts().get("support").fetch().await.unwrap();

        app.travel(Duration::from_secs(61));
        let stale = langfuse.prompts().get("support").fetch().await.unwrap();

        assert_eq!(stale.version(), 1);
        wait_for_requests(&http, 2).await;

        let deadline = Instant::now() + Duration::from_secs(5);
        while langfuse.prompts().get("support").fetch().await.unwrap().version() != 2 {
            assert!(Instant::now() < deadline, "the refreshed prompt was never cached");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        http.assert_sent_count(2);
    })
    .await;
}

#[laravel::test]
async fn a_zero_ttl_always_fetches() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with(PROMPTS, text_prompt(1, "Hello."))
            .prevent_stray_requests();

        for _ in 0..2 {
            langfuse
                .prompts()
                .get("support")
                .cache_ttl(Duration::ZERO)
                .fetch()
                .await
                .unwrap();
        }
        http.assert_sent_count(2);

        langfuse.prompts().get("support").fetch().await.unwrap();
        http.assert_sent_count(3);
    })
    .await;
}

#[laravel::test]
async fn labels_and_versions_are_cached_separately() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with("*?label=production", text_prompt(3, "Production."))
            .with("*?label=staging", text_prompt(4, "Staging."))
            .with("*?version=2", text_prompt(2, "Second."))
            .prevent_stray_requests();

        for _ in 0..2 {
            let production = langfuse.prompts().get("support").fetch().await.unwrap();
            let staging = langfuse
                .prompts()
                .get("support")
                .label("staging")
                .fetch()
                .await
                .unwrap();
            let second = langfuse.prompts().get("support").version(2).fetch().await.unwrap();

            assert_eq!(template(&production), "Production.");
            assert_eq!(template(&staging), "Staging.");
            assert_eq!(template(&second), "Second.");
        }
        http.assert_sent_count(3);
    })
    .await;
}

#[laravel::test]
async fn a_fallback_is_used_when_langfuse_is_unreachable() {
    in_app(with_keys(), async |_app, langfuse| {
        let _http = client::fake()
            .with(PROMPTS, client::failed_connection())
            .prevent_stray_requests();

        let text = langfuse
            .prompts()
            .get("support")
            .fallback("Help {{name}}.")
            .fetch()
            .await
            .unwrap();
        let chat = langfuse
            .prompts()
            .get("support")
            .fallback_chat([ChatMessage::new("system", "Help {{name}}.")])
            .fetch()
            .await
            .unwrap();

        assert!(text.is_fallback());
        assert_eq!(text.name(), "support");
        assert_eq!(text.version(), 0);
        let Prompt::Text(text) = &text else {
            panic!("expected a text prompt, got {text:?}");
        };
        assert_eq!(text.compile(&[("name", "Ada")]), "Help Ada.");
        assert!(chat.is_fallback());
        let Prompt::Chat(chat) = &chat else {
            panic!("expected a chat prompt, got {chat:?}");
        };
        assert_eq!(
            chat.compile(&[("name", "Ada")]),
            [ChatEntry::Message(ChatMessage::new("system", "Help Ada."))]
        );
    })
    .await;
}

#[laravel::test]
async fn fallbacks_are_not_cached() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with(PROMPTS, client::sequence().push(404).push(text_prompt(1, "Hello.")))
            .prevent_stray_requests();

        let fallback = langfuse.prompts().get("support").fallback("Hi.").fetch().await.unwrap();
        let fetched = langfuse.prompts().get("support").fallback("Hi.").fetch().await.unwrap();

        assert!(fallback.is_fallback());
        assert!(!fetched.is_fallback());
        assert_eq!(template(&fetched), "Hello.");
        http.assert_sent_count(2);
    })
    .await;
}
