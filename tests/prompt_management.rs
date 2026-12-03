mod support;

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use langfuse::{ChatEntry, ChatMessage, Error, Langfuse, NewPrompt, Prompt};
use laravel::cache;
use laravel::foundation::{Application, ApplicationBuilder};
use laravel::http::Method;
use laravel::http::client::{self, HttpFake, Request};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use support::with_keys;
use tokio::sync::Notify;

/// The `Authorization` header for the test keys `pk-lf-test` and `sk-lf-test`.
const BASIC_AUTH: &str = "Basic cGstbGYtdGVzdDpzay1sZi10ZXN0";

const CREATE: &str = "https://cloud.langfuse.com/api/public/v2/prompts";

fn text_prompt(version: u32, template: &str, labels: &[&str]) -> Value {
    json!({
        "type": "text",
        "name": "support",
        "version": version,
        "labels": labels,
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

/// Runs `test` as [`in_app`] does, on a runtime with worker threads, so a fake response can hold
/// a background task's thread while the test goes on.
fn on_worker_threads(builder: ApplicationBuilder, test: impl AsyncFnOnce(&Application, &Langfuse)) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(in_app(builder, test));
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
async fn creating_a_prompt_posts_a_new_version() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with(
                CREATE,
                client::sequence()
                    .push(text_prompt(5, "Help {{name}}.", &["production", "latest"]))
                    .push(json!({
                        "type": "chat",
                        "name": "support",
                        "version": 6,
                        "labels": ["latest"],
                        "prompt": [
                            {"role": "system", "content": "You help {{name}}."},
                            {"type": "placeholder", "name": "history"},
                        ],
                    })),
            )
            .prevent_stray_requests();

        let text = langfuse
            .prompts()
            .create(
                NewPrompt::text("support", "Help {{name}}.")
                    .labels(["production"])
                    .tags(["support"])
                    .config(json!({"model": "gpt-4o"}))
                    .commit_message("Greet customers by name"),
            )
            .await
            .unwrap();
        let chat = langfuse
            .prompts()
            .create(NewPrompt::chat(
                "support",
                [
                    ChatEntry::Message(ChatMessage::new("system", "You help {{name}}.")),
                    ChatEntry::Placeholder {
                        name: "history".to_owned(),
                    },
                ],
            ))
            .await
            .unwrap();

        assert_eq!(text.version(), 5);
        assert_eq!(text.labels(), ["production", "latest"]);
        assert_eq!(chat.version(), 6);
        let [text_request, chat_request] = <[Request; 2]>::try_from(http.sent()).unwrap();
        assert_eq!(text_request.method(), Method::POST);
        assert_eq!(text_request.url(), CREATE);
        assert_eq!(text_request.header("authorization"), Some(BASIC_AUTH));
        assert_eq!(
            text_request.json::<Value>().unwrap(),
            json!({
                "type": "text",
                "name": "support",
                "prompt": "Help {{name}}.",
                "labels": ["production"],
                "tags": ["support"],
                "config": {"model": "gpt-4o"},
                "commitMessage": "Greet customers by name",
            })
        );
        assert_eq!(
            chat_request.json::<Value>().unwrap(),
            json!({
                "type": "chat",
                "name": "support",
                "prompt": [
                    {"role": "system", "content": "You help {{name}}."},
                    {"type": "placeholder", "name": "history"},
                ],
            })
        );
    })
    .await;
}

#[laravel::test]
async fn creating_a_prompt_is_not_retried() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with(
                CREATE,
                client::sequence().push(503).push(text_prompt(5, "Hello.", &["latest"])),
            )
            .prevent_stray_requests();

        let error = langfuse
            .prompts()
            .create(NewPrompt::text("support", "Hello."))
            .await
            .unwrap_err();

        assert!(
            matches!(&error, Error::Api(error) if error.response().is_some_and(|response| response.status() == 503)),
            "{error:?}"
        );
        http.assert_sent_count(1);
    })
    .await;
}

#[laravel::test]
async fn moving_labels_sends_new_labels() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with("*/versions/3", text_prompt(3, "Hello.", &["production", "staging"]))
            .prevent_stray_requests();

        let prompt = langfuse
            .prompts()
            .update_labels("support/refunds", 3, ["production", "staging"])
            .await
            .unwrap();

        assert_eq!(prompt.version(), 3);
        assert_eq!(prompt.labels(), ["production", "staging"]);
        let [request] = <[Request; 1]>::try_from(http.sent()).unwrap();
        assert_eq!(request.method(), Method::PATCH);
        assert_eq!(
            request.url(),
            "https://cloud.langfuse.com/api/public/v2/prompts/support%2Frefunds/versions/3"
        );
        assert_eq!(request.header("authorization"), Some(BASIC_AUTH));
        assert_eq!(
            request.json::<Value>().unwrap(),
            json!({"newLabels": ["production", "staging"]})
        );
    })
    .await;
}

#[laravel::test]
async fn changes_make_cached_versions_unreachable() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with(CREATE, text_prompt(2, "Hi.", &["production"]))
            .with("*/versions/1", text_prompt(1, "Hello.", &["production"]))
            .with(
                "*?label=production",
                client::sequence()
                    .push(text_prompt(1, "Hello.", &["production"]))
                    .push(text_prompt(2, "Hi.", &["production"]))
                    .push(text_prompt(1, "Hello.", &["production"])),
            )
            .with("*?version=1", text_prompt(1, "Hello.", &["production"]))
            .prevent_stray_requests();
        let production = async || langfuse.prompts().get("support").fetch().await.unwrap();
        let first = async || langfuse.prompts().get("support").version(1).fetch().await.unwrap();
        assert_eq!(template(&production().await), "Hello.");
        assert_eq!(template(&first().await), "Hello.");
        http.assert_sent_count(2);

        langfuse
            .prompts()
            .create(NewPrompt::text("support", "Hi.").labels(["production"]))
            .await
            .unwrap();

        assert_eq!(template(&production().await), "Hi.");
        assert_eq!(template(&first().await), "Hello.");
        http.assert_sent_count(5);

        langfuse
            .prompts()
            .update_labels("support", 1, ["production"])
            .await
            .unwrap();

        assert_eq!(template(&production().await), "Hello.");
        http.assert_sent_count(7);
    })
    .await;
}

#[test]
fn an_in_flight_refresh_cannot_restore_an_old_version() {
    on_worker_threads(with_keys(), async |app, langfuse| {
        let refreshing = Arc::new(Notify::new());
        let (release, released) = mpsc::channel::<()>();
        let held_refresh = {
            let (refreshing, released) = (refreshing.clone(), Mutex::new(released));
            move |_: &Request| {
                refreshing.notify_one();
                let _ = released.lock().unwrap().recv();
                text_prompt(1, "Hello.", &["production"])
            }
        };
        let http = client::fake()
            .with("*/versions/2", text_prompt(2, "Hi.", &["production"]))
            .with(
                "*/prompts/support?*",
                client::sequence()
                    .push(text_prompt(1, "Hello.", &["production"]))
                    .push(held_refresh)
                    .push(text_prompt(2, "Hi.", &["production"])),
            )
            .prevent_stray_requests();
        langfuse.prompts().get("support").fetch().await.unwrap();
        app.travel(Duration::from_secs(61));
        let stale = langfuse.prompts().get("support").fetch().await.unwrap();
        assert_eq!(template(&stale), "Hello.");
        refreshing.notified().await;

        langfuse
            .prompts()
            .update_labels("support", 2, ["production"])
            .await
            .unwrap();
        release.send(()).unwrap();
        wait_for_requests(&http, 3).await;
        // Lets the released refresh store the old version it fetched.
        tokio::time::sleep(Duration::from_millis(100)).await;

        assert_eq!(
            template(&langfuse.prompts().get("support").fetch().await.unwrap()),
            "Hi."
        );
        http.assert_sent_count(4);
    });
}

#[laravel::test]
async fn an_evicted_revision_token_cannot_revive_old_entries() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with(
                "*/prompts/support?*",
                client::sequence()
                    .push(text_prompt(1, "Hello.", &["production"]))
                    .push(text_prompt(2, "Hi.", &["production"])),
            )
            .prevent_stray_requests();
        langfuse.prompts().get("support").fetch().await.unwrap();

        let digest =
            Sha256::digest(serde_json::to_vec(&("https://cloud.langfuse.com", "pk-lf-test", "support")).unwrap());
        let revision_key = format!(
            "langfuse:prompt-rev:{}",
            digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>()
        );
        assert!(cache::store("memory").unwrap().forget(&revision_key).await.unwrap());

        assert_eq!(
            template(&langfuse.prompts().get("support").fetch().await.unwrap()),
            "Hi."
        );
        http.assert_sent_count(2);
    })
    .await;
}
