mod support;

use std::fs;

use langfuse::{ChatEntry, ChatMessage, NewPrompt, Score};
use laravel::http::client;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use support::stub::Stub;
use support::{exporting_to, in_app, openapi, with_keys};

const PROMPT: &str = "/api/public/v2/prompts/{promptName}";
const PROMPTS: &str = "/api/public/v2/prompts";
const PROMPT_VERSION: &str = "/api/public/v2/prompts/{name}/versions/{version}";
const SCORES: &str = "/api/public/scores";

fn text_prompt(name: &str, version: u32) -> Value {
    json!({
        "type": "text",
        "name": name,
        "version": version,
        "labels": ["production"],
        "tags": [],
        "config": {},
        "prompt": "Help {{name}}.",
    })
}

fn checked(method: &str, path: &str, status: u16, body: Value) -> Value {
    openapi::check_response(method, path, status, &body).unwrap_or_else(|problem| panic!("{problem}"));
    body
}

#[test]
fn the_pinned_spec_matches_its_recorded_checksum() {
    let provenance = fs::read_to_string(openapi::PROVENANCE).unwrap();
    let recorded = provenance
        .lines()
        .find_map(|line| line.strip_prefix("sha256: "))
        .expect("PROVENANCE.md records a sha256 line");

    let digest = Sha256::digest(fs::read(openapi::SPEC).unwrap());
    let actual: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();

    assert_eq!(actual, recorded.trim());
}

#[laravel::test]
async fn prompt_requests_match_the_pinned_spec() {
    in_app(with_keys(), async |_app, langfuse| {
        let http = client::fake()
            .with("*/v2/prompts", checked("POST", PROMPTS, 200, text_prompt("support", 5)))
            .with(
                "*/versions/3",
                checked("PATCH", PROMPT_VERSION, 200, text_prompt("support/refunds", 3)),
            )
            .with("*/v2/prompts/*", checked("GET", PROMPT, 200, text_prompt("support", 4)))
            .prevent_stray_requests();
        let prompts = langfuse.prompts();

        prompts.get("support").label("staging").fetch().await.unwrap();
        prompts.get("support").version(2).fetch().await.unwrap();
        prompts.get("support/refunds").fetch().await.unwrap();
        prompts
            .create(
                NewPrompt::text("support", "Help {{name}}.")
                    .labels(["production"])
                    .tags(["support"])
                    .config(json!({"model": "gpt-4o"}))
                    .commit_message("Greet customers by name"),
            )
            .await
            .unwrap();
        prompts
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
        prompts
            .update_labels("support/refunds", 3, ["production", "staging"])
            .await
            .unwrap();

        let sent = http.sent();
        assert_eq!(sent.len(), 6, "{sent:?}");
        for request in sent {
            openapi::check_request(request.method().as_str(), request.url(), request.body())
                .unwrap_or_else(|problem| panic!("{problem}"));
        }
    })
    .await;
}

#[laravel::test]
async fn score_batches_match_the_pinned_spec() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<langfuse::Langfuse>().await;
    let trace_id = "4bf92f3577b34da6a3ce929d0e0e4736";

    langfuse.score(
        Score::numeric("helpfulness", 0.9)
            .trace(trace_id)
            .comment("Clear and correct")
            .metadata("reviewer", "qa"),
    );
    langfuse.score(Score::boolean("resolved", true).trace(trace_id));
    langfuse.score(Score::categorical("outcome", "resolved").session("chat-42"));
    langfuse.score(Score::text("notes", "Could be shorter.").observation(trace_id, "00f067aa0ba902b7"));
    langfuse.flush().await;

    let scores: Vec<_> = stub
        .requests()
        .into_iter()
        .filter(|request| request.path == SCORES)
        .collect();
    assert!(!scores.is_empty(), "{:?}", stub.requests());
    for request in scores {
        openapi::check_request(&request.method, &request.path, &request.body)
            .unwrap_or_else(|problem| panic!("{problem}"));
    }
    openapi::check_response("POST", SCORES, 202, &json!({"message": "Accepted"})).unwrap();
}

#[test]
fn undeclared_requests_are_rejected() {
    let unknown = openapi::check_request("GET", "https://cloud.langfuse.com/api/public/nope", b"").unwrap_err();
    let undeclared_query = openapi::check_request(
        "GET",
        "https://cloud.langfuse.com/api/public/v2/prompts/support?colour=red",
        b"",
    )
    .unwrap_err();

    let undeclared_property = openapi::check_request(
        "POST",
        "https://cloud.langfuse.com/api/public/scores",
        br#"[{"name": "helpfulness", "value": 1, "traceID": "abc"}]"#,
    )
    .unwrap_err();
    let missing_property = openapi::check_response("POST", SCORES, 207, &json!({"accepted": 1})).unwrap_err();

    assert!(unknown.contains("/api/public/nope"), "{unknown}");
    assert!(undeclared_query.contains("colour"), "{undeclared_query}");
    assert!(undeclared_property.contains("traceID"), "{undeclared_property}");
    assert!(missing_property.contains("rejected"), "{missing_property}");
}
