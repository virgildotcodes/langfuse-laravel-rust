mod support;

use langfuse::{ChatEntry, ChatMessage, Error, Langfuse, Prompt, PromptSelection};
use laravel::foundation::ApplicationBuilder;
use laravel::http::Method;
use laravel::http::client::{self, HttpFake, Request};
use serde_json::{Value, json};
use support::stub::{Response, Stub};
use support::{configure, with_keys};

const PROMPTS: &str = "https://cloud.langfuse.com/api/public/v2/prompts/*";

/// The `Authorization` header for the test keys `pk-lf-test` and `sk-lf-test`.
const BASIC_AUTH: &str = "Basic cGstbGYtdGVzdDpzay1sZi10ZXN0";

fn text_prompt(name: &str, template: &str) -> Value {
    json!({
        "type": "text",
        "name": name,
        "version": 4,
        "labels": ["production", "staging"],
        "tags": ["support"],
        "config": {"model": "gpt-4o", "temperature": 0.2},
        "commitMessage": null,
        "resolutionGraph": null,
        "prompt": template,
    })
}

fn chat_prompt(messages: Value) -> Value {
    json!({
        "type": "chat",
        "name": "support",
        "version": 3,
        "labels": [],
        "tags": [],
        "config": {},
        "prompt": messages,
    })
}

/// Runs `test` in `builder`'s application, where HTTP fakes apply, with its Langfuse service.
async fn in_app(builder: ApplicationBuilder, test: impl AsyncFnOnce(&Langfuse)) {
    let app = builder.create();
    let langfuse = app.resolve::<Langfuse>().await;
    app.scope(async || test(&langfuse).await).await;
}

fn the_only_request(http: &HttpFake) -> Request {
    let [request] =
        <[Request; 1]>::try_from(http.sent()).unwrap_or_else(|sent| panic!("expected one request, got {sent:?}"));
    request
}

#[laravel::test]
async fn text_prompts_are_fetched_by_label() {
    in_app(with_keys(), async |langfuse| {
        let http = client::fake()
            .with(PROMPTS, text_prompt("support", "Help {{name}}."))
            .prevent_stray_requests();

        let prompt = langfuse
            .prompts()
            .get("support")
            .label("staging")
            .fetch()
            .await
            .unwrap();

        assert_eq!(prompt.name(), "support");
        assert_eq!(prompt.version(), 4);
        assert_eq!(prompt.labels(), ["production", "staging"]);
        assert_eq!(prompt.tags(), ["support"]);
        assert_eq!(prompt.config(), &json!({"model": "gpt-4o", "temperature": 0.2}));
        let Prompt::Text(text) = &prompt else {
            panic!("expected a text prompt, got {prompt:?}");
        };
        assert_eq!(text.template(), "Help {{name}}.");

        let request = the_only_request(&http);
        assert_eq!(request.method(), Method::GET);
        assert_eq!(
            request.url(),
            "https://cloud.langfuse.com/api/public/v2/prompts/support?label=staging"
        );
        assert_eq!(request.header("authorization"), Some(BASIC_AUTH));
        assert_eq!(request.header("accept"), Some("application/json"));
    })
    .await;
}

#[laravel::test]
async fn chat_prompts_are_fetched_by_version() {
    in_app(with_keys(), async |langfuse| {
        let http = client::fake()
            .with(
                PROMPTS,
                chat_prompt(json!([
                    {"role": "system", "content": "You are {{tone}}.", "type": "chatmessage"},
                    {"type": "placeholder", "name": "history"},
                    {"role": "user", "content": "{{question}}"},
                ])),
            )
            .prevent_stray_requests();

        let prompt = langfuse
            .prompts()
            .get("support")
            .label("staging")
            .version(3)
            .fetch()
            .await
            .unwrap();

        assert_eq!(prompt.version(), 3);
        let Prompt::Chat(chat) = &prompt else {
            panic!("expected a chat prompt, got {prompt:?}");
        };
        assert_eq!(
            chat.entries(),
            [
                ChatEntry::Message(ChatMessage::new("system", "You are {{tone}}.")),
                ChatEntry::Placeholder {
                    name: "history".to_owned()
                },
                ChatEntry::Message(ChatMessage::new("user", "{{question}}")),
            ]
        );
        assert_eq!(
            the_only_request(&http).url(),
            "https://cloud.langfuse.com/api/public/v2/prompts/support?version=3"
        );
    })
    .await;
}

#[laravel::test]
async fn the_production_label_is_the_default() {
    in_app(with_keys(), async |langfuse| {
        let http = client::fake()
            .with(PROMPTS, text_prompt("support", "Hello."))
            .prevent_stray_requests();

        langfuse.prompts().get("support").fetch().await.unwrap();

        assert_eq!(
            the_only_request(&http).url(),
            "https://cloud.langfuse.com/api/public/v2/prompts/support?label=production"
        );
    })
    .await;
}

#[laravel::test]
async fn folder_prompt_names_are_encoded_as_one_segment() {
    in_app(with_keys(), async |langfuse| {
        let http = client::fake()
            .with(PROMPTS, text_prompt("support/refunds", "Hello."))
            .prevent_stray_requests();

        let prompt = langfuse.prompts().get("support/refunds").fetch().await.unwrap();

        assert_eq!(prompt.name(), "support/refunds");
        assert_eq!(
            the_only_request(&http).url(),
            "https://cloud.langfuse.com/api/public/v2/prompts/support%2Frefunds?label=production"
        );
    })
    .await;
}

#[laravel::test]
async fn compile_fills_variables_and_keeps_unknown_ones() {
    in_app(with_keys(), async |langfuse| {
        let _http = client::fake()
            .with(
                "*/prompts/greeting?*",
                text_prompt(
                    "greeting",
                    "Hi {{name}}, {{ name }} asked about {{topic}} on {{day}}. {{unclosed",
                ),
            )
            .with(
                "*/prompts/support?*",
                chat_prompt(json!([
                    {"role": "system", "content": "Be {{tone}} with {{name}}."},
                    {"role": "user", "content": "{{question}}"},
                ])),
            )
            .prevent_stray_requests();
        let variables = [("name", "Ada"), ("topic", "refunds"), ("tone", "kind")];

        let Prompt::Text(greeting) = langfuse.prompts().get("greeting").fetch().await.unwrap() else {
            panic!("expected a text prompt");
        };
        let Prompt::Chat(support) = langfuse.prompts().get("support").fetch().await.unwrap() else {
            panic!("expected a chat prompt");
        };

        assert_eq!(
            greeting.compile(&variables),
            "Hi Ada, Ada asked about refunds on {{day}}. {{unclosed"
        );
        assert_eq!(
            support.compile(&variables),
            [
                ChatEntry::Message(ChatMessage::new("system", "Be kind with Ada.")),
                ChatEntry::Message(ChatMessage::new("user", "{{question}}")),
            ]
        );
    })
    .await;
}

#[laravel::test]
async fn chat_placeholders_expand_into_messages() {
    in_app(with_keys(), async |langfuse| {
        let _http = client::fake()
            .with(
                PROMPTS,
                chat_prompt(json!([
                    {"role": "system", "content": "You help {{customer}}."},
                    {"type": "placeholder", "name": "history"},
                    {"role": "user", "content": "{{question}}"},
                    {"type": "placeholder", "name": "examples"},
                ])),
            )
            .prevent_stray_requests();
        let history = [
            ChatMessage::new("user", "I'm {{customer}}."),
            ChatMessage::new("assistant", "Hello!"),
        ];

        let Prompt::Chat(chat) = langfuse.prompts().get("support").fetch().await.unwrap() else {
            panic!("expected a chat prompt");
        };

        assert_eq!(
            chat.compile_with_placeholders(
                &[("customer", "Ada"), ("question", "Where is my refund?")],
                &[("history", &history)],
            ),
            [
                ChatEntry::Message(ChatMessage::new("system", "You help Ada.")),
                ChatEntry::Message(ChatMessage::new("user", "I'm Ada.")),
                ChatEntry::Message(ChatMessage::new("assistant", "Hello!")),
                ChatEntry::Message(ChatMessage::new("user", "Where is my refund?")),
                ChatEntry::Placeholder {
                    name: "examples".to_owned()
                },
            ]
        );
    })
    .await;
}

#[laravel::test]
async fn a_missing_prompt_is_an_error() {
    in_app(with_keys(), async |langfuse| {
        let http = client::fake()
            .with(
                PROMPTS,
                client::response()
                    .status(404)
                    .json(json!({"message": "Prompt not found"})),
            )
            .prevent_stray_requests();

        let error = langfuse.prompts().get("support").version(9).fetch().await.unwrap_err();

        assert!(
            matches!(
                &error,
                Error::PromptNotFound { name, selection: PromptSelection::Version(9) } if name == "support"
            ),
            "{error:?}"
        );
        assert_eq!(error.to_string(), "Langfuse has no prompt `support` at version 9");
        http.assert_sent_count(1);
    })
    .await;
}

#[laravel::test]
async fn prompts_are_fetched_while_tracing_is_disabled() {
    in_app(
        with_keys().with_env("LANGFUSE_TRACING_ENABLED", "false"),
        async |langfuse| {
            let http = client::fake()
                .with(PROMPTS, text_prompt("support", "Hello."))
                .prevent_stray_requests();

            let prompt = langfuse.prompts().get("support").fetch().await.unwrap();

            assert_eq!(prompt.name(), "support");
            assert_eq!(the_only_request(&http).header("authorization"), Some(BASIC_AUTH));
        },
    )
    .await;
}

#[laravel::test]
async fn prompts_need_both_keys() {
    in_app(
        configure().with_env("LANGFUSE_PUBLIC_KEY", "pk-lf-test"),
        async |langfuse| {
            let http = client::fake();

            let error = langfuse.prompts().get("support").fetch().await.unwrap_err();

            assert!(matches!(error, Error::ApiDisabled), "{error:?}");
            http.assert_nothing_sent();
        },
    )
    .await;
}

#[laravel::test]
async fn an_unavailable_prompt_fetch_is_retried() {
    in_app(with_keys(), async |langfuse| {
        let http = client::fake()
            .with(
                PROMPTS,
                client::sequence().push(503).push(text_prompt("support", "Hello.")),
            )
            .prevent_stray_requests();

        let prompt = langfuse.prompts().get("support").fetch().await.unwrap();

        assert_eq!(prompt.version(), 4);
        let sent = http.sent();
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert!(
            sent.iter()
                .all(|request| request.has_header("authorization", BASIC_AUTH))
        );
    })
    .await;
}

#[laravel::test]
async fn a_rejected_prompt_fetch_is_not_retried() {
    in_app(with_keys(), async |langfuse| {
        let http = client::fake()
            .with(
                PROMPTS,
                client::sequence().push(401).push(text_prompt("support", "Hello.")),
            )
            .prevent_stray_requests();

        let error = langfuse.prompts().get("support").fetch().await.unwrap_err();

        assert!(
            matches!(&error, Error::Api(error) if error.response().is_some_and(|response| response.status() == 401)),
            "{error:?}"
        );
        http.assert_sent_count(1);
    })
    .await;
}

#[laravel::test]
async fn prompt_requests_do_not_follow_redirects() {
    let elsewhere = Stub::start();
    let stub = Stub::responding([Response::status(307).header(
        "location",
        &format!("{}/api/public/v2/prompts/support", elsewhere.url()),
    )]);

    // No HTTP fake, so the request reaches the stub.
    in_app(
        with_keys().with_env("LANGFUSE_BASE_URL", stub.url()),
        async |langfuse| {
            let result = langfuse.prompts().get("support").fetch().await;

            assert!(result.is_err(), "{result:?}");
        },
    )
    .await;

    assert_eq!(stub.requests().len(), 1);
    assert!(elsewhere.requests().is_empty());
}
