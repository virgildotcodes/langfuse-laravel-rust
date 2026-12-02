//! An opt-in check of what a real Langfuse server makes of what this crate sends. It needs a
//! disposable project and runs only when asked for:
//!
//! ```sh
//! LANGFUSE_E2E_BASE_URL=.. LANGFUSE_E2E_PUBLIC_KEY=.. LANGFUSE_E2E_SECRET_KEY=.. cargo test --test e2e -- --ignored
//! ```

mod support;

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use langfuse::{Delivery, Error, FlushReport, Langfuse, Score, TraceAttributes};
use serde_json::{Value, json};
use support::host::Host;

const VARIABLES: [&str; 3] = [
    "LANGFUSE_E2E_BASE_URL",
    "LANGFUSE_E2E_PUBLIC_KEY",
    "LANGFUSE_E2E_SECRET_KEY",
];

const TRACE_NAME: &str = "langfuse-laravel-rust e2e";
const USER_ID: &str = "e2e-user";
const SCORE_NAME: &str = "e2e-helpfulness";

/// How long to wait for Langfuse to make what it ingested readable.
const PATIENCE: Duration = Duration::from_secs(60);

/// The server's base URL and keys, from the `LANGFUSE_E2E_*` variables.
fn server_settings() -> [String; 3] {
    let values = VARIABLES.map(|name| std::env::var(name).unwrap_or_default());
    let missing: Vec<_> = VARIABLES
        .iter()
        .zip(&values)
        .filter(|(_, value)| value.is_empty())
        .map(|(name, _)| *name)
        .collect();
    assert!(
        missing.is_empty(),
        "the end-to-end check needs a disposable Langfuse project: set {} (missing: {})",
        VARIABLES.join(", "),
        missing.join(", ")
    );
    values
}

/// Langfuse's public read API.
struct Api {
    base_url: String,
    public_key: String,
    secret_key: String,
    http: reqwest::Client,
}

impl Api {
    /// Must be created after an application, which installs the TLS provider reqwest needs.
    fn new([base_url, public_key, secret_key]: [String; 3]) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            public_key,
            secret_key,
            http: reqwest::Client::new(),
        }
    }

    /// Every item of the paginated list at `path` matching `query`.
    async fn list(&self, path: &str, query: &[(&str, &str)]) -> Vec<Value> {
        let mut items = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut url = reqwest::Url::parse(&format!("{}{path}", self.base_url)).expect("a valid base URL");
            url.query_pairs_mut().extend_pairs(query);
            if let Some(cursor) = &cursor {
                url.query_pairs_mut().append_pair("cursor", cursor);
            }
            let response = self
                .http
                .get(url)
                .basic_auth(&self.public_key, Some(&self.secret_key))
                .send()
                .await
                .unwrap_or_else(|error| panic!("GET {path} failed: {error}"));
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            assert!(status.is_success(), "GET {path} answered {status}: {body}");
            let page: Value = serde_json::from_str(&body).unwrap_or_else(|error| panic!("GET {path}: {error}: {body}"));
            items.extend(page["data"].as_array().cloned().unwrap_or_default());
            match page["meta"]["cursor"].as_str() {
                Some(next) => cursor = Some(next.to_owned()),
                None => return items,
            }
        }
    }

    /// The list at `path` once it has at least `expected` items, or as it is when Langfuse takes
    /// too long, since Langfuse ingests asynchronously.
    async fn eventually(&self, path: &str, query: &[(&str, &str)], expected: usize) -> Vec<Value> {
        let deadline = Instant::now() + PATIENCE;
        let mut delay = Duration::from_millis(500);
        loop {
            let items = self.list(path, query).await;
            let now = Instant::now();
            if items.len() >= expected || now >= deadline {
                return items;
            }
            tokio::time::sleep(delay.min(deadline - now)).await;
            delay = (delay * 2).min(Duration::from_secs(8));
        }
    }
}

/// The one observation called `name`.
fn observation<'a>(observations: &'a [Value], name: &str) -> &'a Value {
    let mut matching = observations.iter().filter(|observation| observation["name"] == name);
    match (matching.next(), matching.next()) {
        (Some(observation), None) => observation,
        _ => panic!("expected one observation named {name:?}, got {observations:#?}"),
    }
}

/// An observation's input or output, which the v2 API returns as the JSON text that was sent.
fn io(value: &Value) -> Value {
    let text = value
        .as_str()
        .unwrap_or_else(|| panic!("expected input or output as JSON text, got {value}"));
    serde_json::from_str(text).unwrap_or_else(|error| panic!("input or output isn't JSON ({error}): {text}"))
}

#[laravel::test]
#[ignore = "sends to a real Langfuse project; run with LANGFUSE_E2E_* set and --ignored"]
async fn a_continued_host_trace_reaches_langfuse_as_sent() {
    let settings = server_settings();
    let host = Host::start();
    let app = support::configure()
        .with_envs([
            ("LANGFUSE_BASE_URL", settings[0].as_str()),
            ("LANGFUSE_PUBLIC_KEY", settings[1].as_str()),
            ("LANGFUSE_SECRET_KEY", settings[2].as_str()),
        ])
        .create();
    let api = Api::new(settings);
    let langfuse = app.resolve::<Langfuse>().await;
    let started = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis();
    let session_id = format!("e2e-session-{started}");
    let attributes = TraceAttributes::new()
        .trace_name(TRACE_NAME)
        .user_id(USER_ID)
        .session_id(&session_id);

    let (trace_id, agent_id) = host
        .in_request(
            langfuse.propagate(
                attributes,
                langfuse
                    .agent("support agent")
                    .input(json!({"question": "Which plan am I on?"}))
                    .metadata("plan", "pro")
                    .metadata("flag", "true")
                    .metadata("count", "3")
                    .run_infallible(async |agent| {
                        let _ = langfuse
                            .generation("answer")
                            .model("gpt-4o")
                            .input("Which plan am I on?")
                            .run(async |generation| {
                                langfuse
                                    .tool("lookup plan")
                                    .input(json!({"user": USER_ID}))
                                    .run_infallible(async |tool| tool.output(json!({"plan": "pro"})))
                                    .await;
                                generation.output("You're on the Pro plan.");
                                Ok::<_, Error>(())
                            })
                            .await;
                        agent.output(json!({"answer": "You're on the Pro plan."}));
                        agent.score(Score::numeric(SCORE_NAME, 0.75));
                        (agent.trace_id(), agent.id())
                    }),
            ),
        )
        .await;
    let delivered = |sent| Delivery {
        sent,
        ..Delivery::default()
    };
    assert_eq!(
        langfuse.flush().await,
        FlushReport {
            observations: delivered(3),
            scores: delivered(1),
        }
    );
    let request = host.span("request").span_context;
    assert_eq!(trace_id, request.trace_id().to_string());

    let observations = api
        .eventually(
            "/api/public/v2/observations",
            &[
                ("traceId", &trace_id),
                ("fields", "core,basic,io,metadata,trace_context"),
            ],
            3,
        )
        .await;
    let mut names: Vec<_> = observations
        .iter()
        .map(|observation| observation["name"].as_str().unwrap_or_default())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["answer", "lookup plan", "support agent"], "{observations:#?}");
    let agent = observation(&observations, "support agent");
    let generation = observation(&observations, "answer");
    let tool = observation(&observations, "lookup plan");
    assert_eq!(agent["id"], agent_id);
    assert_eq!(
        (&agent["type"], &generation["type"], &tool["type"]),
        (&json!("AGENT"), &json!("GENERATION"), &json!("TOOL"))
    );
    assert_eq!(generation["parentObservationId"], agent["id"]);
    assert_eq!(tool["parentObservationId"], generation["id"]);

    // OQ1: the app root keeps its physical parent, the host span Langfuse never received, and is
    // still the trace's logical root.
    assert_eq!(agent["parentObservationId"], request.span_id().to_string());
    assert_eq!(agent["isRootObservation"], true);

    // OQ2: a continued host trace still shows the root's input and output and the trace
    // attributes every observation carries.
    assert_eq!(io(&agent["input"]), json!({"question": "Which plan am I on?"}));
    assert_eq!(io(&agent["output"]), json!({"answer": "You're on the Pro plan."}));
    for observation in [agent, generation, tool] {
        assert_eq!(
            (
                &observation["traceName"],
                &observation["userId"],
                &observation["sessionId"]
            ),
            (&json!(TRACE_NAME), &json!(USER_ID), &json!(session_id)),
            "{} lacks the trace attributes",
            observation["name"]
        );
    }

    // OQ2: metadata values are sent as plain strings (D8), as tests/attributes.rs checks, but the
    // observations API decodes each stored value as JSON when it can, falling back to the string
    // (`parseMetadataCHRecordToDomain` and `parseJsonPrioritised` in Langfuse 4.59.0), so "true"
    // and "3" come back as a boolean and a number.
    assert_eq!(
        (
            &agent["metadata"]["plan"],
            &agent["metadata"]["flag"],
            &agent["metadata"]["count"]
        ),
        (&json!("pro"), &json!(true), &json!(3)),
        "{:#}",
        agent["metadata"]
    );

    let scores = api
        .eventually(
            "/api/public/v3/scores",
            &[
                ("traceId", &trace_id),
                ("observationId", &agent_id),
                ("name", SCORE_NAME),
                ("fields", "subject"),
            ],
            1,
        )
        .await;
    let [score] = scores.as_slice() else {
        panic!("expected one score, got {scores:#?}");
    };
    assert_eq!(
        (&score["name"], &score["dataType"], &score["value"]),
        (&json!(SCORE_NAME), &json!("NUMERIC"), &json!(0.75))
    );
    assert_eq!(
        score["subject"],
        json!({"kind": "observation", "id": agent_id, "traceId": trace_id})
    );
}
