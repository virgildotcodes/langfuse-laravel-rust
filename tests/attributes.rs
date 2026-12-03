mod support;

use langfuse::{Error, Langfuse, TraceAttributes};
use opentelemetry_proto::tonic::common::v1::any_value::Value;
use opentelemetry_proto::tonic::trace::v1::Span;
use serde_json::json;
use support::stub::Stub;
use support::{exported_spans, exporting_to, named, string_attribute};

fn attribute<'a>(span: &'a Span, key: &str) -> Option<&'a str> {
    string_attribute(&span.attributes, key)
}

/// The span's `langfuse.trace.tags`, which are sent as an array.
fn tags(span: &Span) -> Vec<&str> {
    let Some(tags) = span
        .attributes
        .iter()
        .find(|attribute| attribute.key == "langfuse.trace.tags")
    else {
        return Vec::new();
    };
    match tags.value.as_ref().and_then(|value| value.value.as_ref()) {
        Some(Value::ArrayValue(tags)) => tags
            .values
            .iter()
            .map(|tag| match &tag.value {
                Some(Value::StringValue(tag)) => tag.as_str(),
                other => panic!("expected a string tag, got {other:?}"),
            })
            .collect(),
        other => panic!("expected an array of tags, got {other:?}"),
    }
}

async fn finish(langfuse: &Langfuse, name: &'static str) {
    let _ = langfuse.span(name).run(async |_| Ok::<_, Error>(())).await;
}

#[laravel::test]
async fn propagated_attributes_reach_every_nested_observation() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;
    let request = TraceAttributes::new()
        .user_id("user-1")
        .session_id("session-1")
        .tags(["support"])
        .trace_name("support request")
        .version("v2")
        .metadata("plan", "pro");

    let _ = langfuse
        .propagate(
            request,
            langfuse.agent("agent").run(async |_| {
                langfuse
                    .generation("answer")
                    .run(async |_| langfuse.tool("search").run(async |_| Ok::<_, Error>(())).await)
                    .await?;
                langfuse.event("cache miss", json!({"key": "refunds"}));
                let escalation = TraceAttributes::new()
                    .user_id("user-2")
                    .tags(["escalated"])
                    .metadata("tier", "gold");
                langfuse.propagate(escalation, finish(&langfuse, "escalation")).await;
                Ok::<_, Error>(())
            }),
        )
        .await;
    finish(&langfuse, "afterwards").await;
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    for name in ["agent", "answer", "search", "cache miss"] {
        let span = named(&spans, name);
        assert_eq!(attribute(span, "user.id"), Some("user-1"), "{name}");
        assert_eq!(attribute(span, "session.id"), Some("session-1"), "{name}");
        assert_eq!(tags(span), ["support"], "{name}");
        assert_eq!(
            attribute(span, "langfuse.trace.name"),
            Some("support request"),
            "{name}"
        );
        assert_eq!(attribute(span, "langfuse.version"), Some("v2"), "{name}");
        assert_eq!(attribute(span, "langfuse.trace.metadata.plan"), Some("pro"), "{name}");
        assert_eq!(attribute(span, "langfuse.trace.metadata.tier"), None, "{name}");
    }

    let escalation = named(&spans, "escalation");
    assert_eq!(attribute(escalation, "user.id"), Some("user-2"));
    assert_eq!(attribute(escalation, "session.id"), Some("session-1"));
    assert_eq!(tags(escalation), ["support", "escalated"]);
    assert_eq!(attribute(escalation, "langfuse.trace.metadata.plan"), Some("pro"));
    assert_eq!(attribute(escalation, "langfuse.trace.metadata.tier"), Some("gold"));

    let afterwards = named(&spans, "afterwards");
    assert_eq!(attribute(afterwards, "user.id"), None);
    assert!(tags(afterwards).is_empty());
}

#[laravel::test]
async fn propagation_built_outside_an_observation_nests_where_it_runs() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let lookup = langfuse.propagate(TraceAttributes::new().user_id("user-1"), finish(&langfuse, "lookup"));
    let _ = langfuse
        .agent("agent")
        .run(async |_| {
            lookup.await;
            Ok::<_, Error>(())
        })
        .await;
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    let (agent, lookup) = (named(&spans, "agent"), named(&spans, "lookup"));
    assert_eq!(lookup.trace_id, agent.trace_id);
    assert_eq!(lookup.parent_span_id, agent.span_id);
    assert_eq!(attribute(lookup, "user.id"), Some("user-1"));
    assert_eq!(attribute(agent, "user.id"), None);
}

#[laravel::test]
async fn request_wide_identity_applies_until_overridden() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    app.scope(async || {
        langfuse.identify("user-1");
        langfuse.session("session-1");
        langfuse.tags(["web"]);
        finish(&langfuse, "identified").await;

        langfuse
            .propagate(TraceAttributes::new().user_id("user-2"), async {
                finish(&langfuse, "propagated").await;
                let _ = langfuse
                    .span("overridden")
                    .trace_attributes(TraceAttributes::new().user_id("user-3"))
                    .run(async |_| Ok::<_, Error>(()))
                    .await;
            })
            .await;

        langfuse.identify("user-4");
        finish(&langfuse, "reidentified").await;
    })
    .await;
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    let user = |name| attribute(named(&spans, name), "user.id");
    assert_eq!(user("identified"), Some("user-1"));
    assert_eq!(user("propagated"), Some("user-2"));
    assert_eq!(user("overridden"), Some("user-3"));
    assert_eq!(user("reidentified"), Some("user-4"));
    for name in ["identified", "propagated", "overridden", "reidentified"] {
        let span = named(&spans, name);
        assert_eq!(attribute(span, "session.id"), Some("session-1"), "{name}");
        assert_eq!(tags(span), ["web"], "{name}");
    }
}

#[laravel::test]
async fn environment_and_release_are_on_every_observation() {
    let stub = Stub::start();
    let app = exporting_to(&stub)
        .with_envs([
            ("LANGFUSE_TRACING_ENVIRONMENT", "staging"),
            ("LANGFUSE_RELEASE", "v1.2.3"),
        ])
        .create();
    let langfuse = app.resolve::<Langfuse>().await;

    let _ = langfuse
        .agent("agent")
        .run(async |agent| {
            agent.event("started", json!({}));
            langfuse.tool("search").run(async |_| Ok::<_, Error>(())).await
        })
        .await;
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    assert_eq!(spans.len(), 3);
    for span in &spans {
        assert_eq!(
            attribute(span, "langfuse.environment"),
            Some("staging"),
            "{}",
            span.name
        );
        assert_eq!(attribute(span, "langfuse.release"), Some("v1.2.3"), "{}", span.name);
    }
}

#[laravel::test]
async fn metadata_values_are_sent_as_plain_strings() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let _ = langfuse
        .span("lookup")
        .metadata("plan", "pro")
        .metadata("limits", json!({"daily": 10}))
        .trace_attributes(TraceAttributes::new().metadata("tier", "gold").metadata("ids", [1, 2]))
        .run(async |lookup| {
            lookup.metadata("count", 3);
            lookup.metadata("cached", true);
            Ok::<_, Error>(())
        })
        .await;
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    let lookup = named(&spans, "lookup");
    assert_eq!(attribute(lookup, "langfuse.observation.metadata.plan"), Some("pro"));
    assert_eq!(
        attribute(lookup, "langfuse.observation.metadata.limits"),
        Some(r#"{"daily":10}"#)
    );
    assert_eq!(attribute(lookup, "langfuse.observation.metadata.count"), Some("3"));
    assert_eq!(attribute(lookup, "langfuse.observation.metadata.cached"), Some("true"));
    assert_eq!(attribute(lookup, "langfuse.trace.metadata.tier"), Some("gold"));
    assert_eq!(attribute(lookup, "langfuse.trace.metadata.ids"), Some("[1,2]"));
}

#[laravel::test]
async fn overlong_propagated_values_are_dropped() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;
    let (longest, too_long) = ("a".repeat(200), "b".repeat(201));

    app.scope(async || {
        langfuse.identify(&too_long);
        langfuse.session("session-1");
        let propagated = TraceAttributes::new()
            .session_id(&too_long)
            .trace_name(&longest)
            .tags(["kept", &too_long])
            .metadata("note", &too_long)
            .metadata("plan", "pro");

        langfuse
            .propagate(propagated, async {
                let _ = langfuse
                    .span("lookup")
                    .trace_attributes(TraceAttributes::new().version(&too_long))
                    .run(async |_| Ok::<_, Error>(()))
                    .await;
            })
            .await;
    })
    .await;
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    let lookup = named(&spans, "lookup");
    assert_eq!(attribute(lookup, "user.id"), None);
    assert_eq!(attribute(lookup, "session.id"), Some("session-1"));
    assert_eq!(attribute(lookup, "langfuse.trace.name"), Some(longest.as_str()));
    assert_eq!(tags(lookup), ["kept"]);
    assert_eq!(attribute(lookup, "langfuse.trace.metadata.note"), None);
    assert_eq!(attribute(lookup, "langfuse.trace.metadata.plan"), Some("pro"));
    // Values set on one observation aren't limited.
    assert_eq!(attribute(lookup, "langfuse.version"), Some(too_long.as_str()));
}

#[laravel::test]
async fn identity_outside_an_application_is_ignored() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    // A test without an `Application` argument runs outside the application's context.
    langfuse.identify("user-1");
    langfuse.session("session-1");
    langfuse.tags(["web"]);
    finish(&langfuse, "lookup").await;
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    let lookup = named(&spans, "lookup");
    assert_eq!(attribute(lookup, "user.id"), None);
    assert_eq!(attribute(lookup, "session.id"), None);
    assert!(tags(lookup).is_empty());
}

#[laravel::test]
async fn each_attribute_is_sent_once() {
    let stub = Stub::start();
    let app = exporting_to(&stub).with_env("LANGFUSE_RELEASE", "v1.2.3").create();
    let langfuse = app.resolve::<Langfuse>().await;

    app.scope(async || {
        langfuse.identify("user-1");
        langfuse.session("session-1");
        langfuse.tags(["web"]);
        let propagated = TraceAttributes::new()
            .user_id("user-2")
            .session_id("session-2")
            .tags(["support", "web"])
            .trace_name("propagated")
            .version("v1")
            .metadata("plan", "pro");
        let own = TraceAttributes::new()
            .user_id("user-3")
            .tags(["support"])
            .trace_name("own")
            .version("v2")
            .metadata("plan", "team")
            .public();

        langfuse
            .propagate(
                propagated,
                langfuse
                    .generation("answer")
                    .model("gpt-4o")
                    .input(json!({"question": "refunds?"}))
                    .metadata("step", 1)
                    .trace_attributes(own)
                    .run(async |answer| {
                        answer.output("Within 30 days.");
                        answer.metadata("step", 2);
                        answer.trace_attributes(TraceAttributes::new().version("v3"));
                        Ok::<_, Error>(())
                    }),
            )
            .await
    })
    .await
    .unwrap();
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    let answer = named(&spans, "answer");
    let mut keys: Vec<&str> = answer
        .attributes
        .iter()
        .map(|attribute| attribute.key.as_str())
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "langfuse.environment",
            "langfuse.internal.is_app_root",
            "langfuse.observation.input",
            "langfuse.observation.metadata.step",
            "langfuse.observation.model.name",
            "langfuse.observation.output",
            "langfuse.observation.type",
            "langfuse.release",
            "langfuse.trace.metadata.plan",
            "langfuse.trace.name",
            "langfuse.trace.public",
            "langfuse.trace.tags",
            "langfuse.version",
            "session.id",
            "user.id",
        ]
    );
    assert_eq!(attribute(answer, "user.id"), Some("user-3"));
    assert_eq!(attribute(answer, "session.id"), Some("session-2"));
    assert_eq!(tags(answer), ["web", "support"]);
    assert_eq!(attribute(answer, "langfuse.trace.name"), Some("own"));
    assert_eq!(attribute(answer, "langfuse.version"), Some("v3"));
    assert_eq!(attribute(answer, "langfuse.trace.metadata.plan"), Some("team"));
    assert_eq!(attribute(answer, "langfuse.observation.metadata.step"), Some("2"));
    let public = answer
        .attributes
        .iter()
        .find(|attribute| attribute.key == "langfuse.trace.public")
        .and_then(|attribute| attribute.value.as_ref()?.value.as_ref());
    assert_eq!(public, Some(&Value::BoolValue(true)));
}

#[laravel::test]
async fn events_and_handle_children_pick_up_later_propagation() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let _ = langfuse
        .agent("support")
        .run(async |agent| {
            let lookup = langfuse.tool("lookup").start();
            langfuse
                .propagate(TraceAttributes::new().session_id("s2"), async {
                    agent.event("cache miss", ());
                    lookup.child(langfuse.tool("search")).end();
                })
                .await;
            lookup.end();
            Ok::<_, Error>(())
        })
        .await;
    langfuse.flush().await;

    let spans = exported_spans(&stub);
    let (agent, lookup) = (named(&spans, "support"), named(&spans, "lookup"));
    let (event, search) = (named(&spans, "cache miss"), named(&spans, "search"));
    assert_eq!(event.parent_span_id, agent.span_id);
    assert_eq!(search.parent_span_id, lookup.span_id);
    assert_eq!(attribute(event, "session.id"), Some("s2"));
    assert_eq!(attribute(search, "session.id"), Some("s2"));
    assert_eq!(attribute(lookup, "session.id"), None);
}
