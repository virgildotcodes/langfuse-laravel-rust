mod support;

use langfuse::{ChatEntry, ChatMessage, Error, Kind, Langfuse, Prompt, PromptSelection, Score};
use laravel::container::Inject;
use laravel::routing::Router;
use laravel::testing::prelude::*;
use serde_json::json;
use support::configure;

const TRACE_ID: &str = "0af7651916cd43dd8448eb211c80319c";

/// Answers a support question with a generation inside a `support` agent, scoring both.
async fn answer(langfuse: Inject<Langfuse>) -> String {
    langfuse.identify("user-1");
    langfuse
        .agent("support")
        .run_infallible(async |agent| {
            let answer = langfuse
                .generation("answer")
                .model("gpt-4o")
                .input(json!({"question": "Where is my refund?"}))
                .metadata("plan", "pro")
                .run_infallible(async |generation| {
                    generation.output("It's on its way.");
                    generation.score(Score::boolean("correct", true));
                    "It's on its way.".to_owned()
                })
                .await;
            agent.score_trace(Score::numeric("helpfulness", 0.9));
            answer
        })
        .await
}

fn routes(route: &mut Router) {
    route.post("/answers", answer);
}

/// A test application without Langfuse keys, as a host application's tests run.
fn app() -> Application {
    configure()
        .with_routing(|routing, _| {
            routing.routes(routes);
        })
        .create()
}

#[laravel::test]
async fn the_fake_records_observations_from_a_route() {
    let app = app();
    let langfuse = app.swap(Langfuse::fake());

    app.post("/answers").await.assert_ok().assert_see("It's on its way.");

    let agent = langfuse
        .observations()
        .into_iter()
        .find(|observation| observation.name() == "support")
        .expect("the agent was recorded");
    assert_eq!(agent.kind(), Kind::Agent);
    assert_eq!(agent.parent_id(), None);
    langfuse.assert_observed("support").assert_observed_where(|generation| {
        generation.name() == "answer"
            && generation.kind() == Kind::Generation
            && generation.model() == Some("gpt-4o")
            && generation.input() == Some(&json!({"question": "Where is my refund?"}))
            && generation.output() == Some(&json!("It's on its way."))
            && generation.metadata("plan") == Some("pro")
            && generation.user_id() == Some("user-1")
            && generation.trace_id() == agent.trace_id()
            && generation.parent_id() == Some(agent.id())
    });
}

#[laravel::test]
async fn the_fake_records_scores() {
    let app = app();
    let langfuse = app.swap(Langfuse::fake());

    app.post("/answers").await.assert_ok();
    langfuse.score(Score::categorical("outcome", "resolved").trace(TRACE_ID));

    langfuse
        .assert_scored("correct")
        .assert_scored("helpfulness")
        .assert_scored("outcome");
}

#[laravel::test]
#[should_panic(expected = "no observation named \"refund\" was recorded; recorded observations: [\"support\"")]
async fn failed_assertions_list_what_was_recorded() {
    let langfuse = Langfuse::fake();

    langfuse.agent("support").run_infallible(async |_| ()).await;

    langfuse.assert_observed("refund");
}

#[laravel::test]
async fn the_fake_serves_stubbed_prompts() {
    let app = configure().create();
    app.swap(
        Langfuse::fake()
            .with_prompt("support", "You are helpful.")
            .with_chat_prompt(
                "triage",
                [ChatEntry::Message(ChatMessage::new("system", "Sort {{ticket}}."))],
            ),
    );
    let langfuse = app.resolve::<Langfuse>().await;

    let support = langfuse
        .prompts()
        .get("support")
        .fetch()
        .await
        .expect("support is stubbed");
    let Prompt::Text(text) = &support else {
        panic!("expected a text prompt, got {support:?}");
    };
    assert_eq!(text.template(), "You are helpful.");
    assert_eq!(
        (support.version(), support.labels()),
        (1, &["production".to_owned()][..])
    );
    assert!(!support.is_fallback());

    let triage = langfuse
        .prompts()
        .get("triage")
        .version(1)
        .fetch()
        .await
        .expect("triage is stubbed");
    let Prompt::Chat(chat) = &triage else {
        panic!("expected a chat prompt, got {triage:?}");
    };
    assert_eq!(
        chat.entries(),
        [ChatEntry::Message(ChatMessage::new("system", "Sort {{ticket}}."))]
    );

    let missing = langfuse.prompts().get("refunds").fetch().await;
    assert!(
        matches!(
            &missing,
            Err(Error::PromptNotFound { name, selection: PromptSelection::Label(label) })
                if name == "refunds" && label == "production"
        ),
        "expected the prompt not to be found, got {missing:?}"
    );
}

#[laravel::test]
async fn open_observations_are_not_reported() {
    let langfuse = Langfuse::fake();

    let support = langfuse.agent("support").start();
    langfuse.assert_nothing_observed();

    support.child(langfuse.tool("lookup")).end();
    langfuse.assert_observed("lookup");
    assert!(
        langfuse
            .observations()
            .iter()
            .all(|observation| observation.name() != "support"),
        "the open agent was reported: {:?}",
        langfuse.observations()
    );

    support.end();
    langfuse.assert_observed("support");
}
