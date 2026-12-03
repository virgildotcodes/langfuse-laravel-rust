mod support;

use std::time::{Duration, SystemTime};

use langfuse::{Delivery, Error, FlushReport, Langfuse, Score};
use serde_json::json;
use support::stub::{Response, Stub};
use support::{configure, exporting_to, string_attribute, with_keys};

#[laravel::test]
async fn a_finished_span_is_exported_with_its_input_and_output() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;
    let before = SystemTime::now();

    let answer = langfuse
        .span("lookup")
        .input(json!({"city": "Paris"}))
        .run(async |observation| {
            observation.output(json!({"temperature": 21}));
            Ok::<_, Error>(21)
        })
        .await;
    langfuse.flush().await;

    assert_eq!(answer.unwrap(), 21);
    let request = &stub.wait_for(1)[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/api/public/otel/v1/traces");

    let export = request.export();
    let scope_spans = &export.resource_spans[0].scope_spans;
    assert_eq!(scope_spans.len(), 1);
    let scope = scope_spans[0].scope.as_ref().unwrap();
    assert_eq!(scope.name, "langfuse-sdk");
    assert_eq!(scope.version, env!("CARGO_PKG_VERSION"));

    let [span] = &scope_spans[0].spans[..] else {
        panic!("expected one span, got {:?}", scope_spans[0].spans);
    };
    assert_eq!(span.name, "lookup");
    assert_eq!(span.trace_id.len(), 16);
    assert_eq!(span.span_id.len(), 8);
    assert!(span.parent_span_id.is_empty());
    assert_eq!(
        string_attribute(&span.attributes, "langfuse.observation.type"),
        Some("span")
    );
    assert_eq!(
        string_attribute(&span.attributes, "langfuse.observation.input"),
        Some(r#"{"city":"Paris"}"#)
    );
    assert_eq!(
        string_attribute(&span.attributes, "langfuse.observation.output"),
        Some(r#"{"temperature":21}"#)
    );

    let since_epoch = |time: SystemTime| time.duration_since(SystemTime::UNIX_EPOCH).unwrap();
    assert!(Duration::from_nanos(span.start_time_unix_nano) >= since_epoch(before));
    assert!(span.start_time_unix_nano <= span.end_time_unix_nano);
}

async fn export_one_span(langfuse: &Langfuse) {
    let _ = langfuse.span("lookup").run(async |_| Ok::<_, Error>(())).await;
    langfuse.flush().await;
}

#[laravel::test]
async fn exports_authenticate_with_the_langfuse_keys() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    export_one_span(&*app.resolve::<Langfuse>().await).await;

    let request = &stub.wait_for(1)[0];
    assert_eq!(
        request.header_values("authorization"),
        ["Basic cGstbGYtdGVzdDpzay1sZi10ZXN0"]
    );
    assert_eq!(request.header("content-type"), Some("application/x-protobuf"));
    assert_eq!(request.header("x-langfuse-ingestion-version"), Some("4"));
    assert_eq!(request.header("x-langfuse-sdk-name"), Some("langfuse-laravel-rust"));
    assert_eq!(
        request.header("x-langfuse-sdk-version"),
        Some(env!("CARGO_PKG_VERSION"))
    );
}

#[laravel::test]
async fn exports_are_gzipped_unless_compression_is_disabled() {
    let gzipped = Stub::start();
    let app = exporting_to(&gzipped).create();
    export_one_span(&*app.resolve::<Langfuse>().await).await;

    let request = &gzipped.wait_for(1)[0];
    assert_eq!(request.header("content-encoding"), Some("gzip"));
    assert_eq!(request.body[..2], [0x1f, 0x8b]);
    assert_eq!(
        request.export().resource_spans[0].scope_spans[0].spans[0].name,
        "lookup"
    );

    let raw = Stub::start();
    let app = exporting_to(&raw)
        .with_env("LANGFUSE_OTEL_COMPRESSION", "none")
        .create();
    export_one_span(&*app.resolve::<Langfuse>().await).await;

    let request = &raw.wait_for(1)[0];
    assert_eq!(request.header("content-encoding"), None);
    assert_eq!(
        request.export().resource_spans[0].scope_spans[0].spans[0].name,
        "lookup"
    );
}

#[laravel::test]
async fn the_resource_carries_only_langfuse_attributes() {
    let stub = Stub::start();
    let app = exporting_to(&stub)
        .with_envs([
            ("APP_NAME", "Support Desk"),
            ("LANGFUSE_TRACING_ENVIRONMENT", "staging"),
            ("LANGFUSE_RELEASE", "v1.2.3"),
        ])
        .create();
    export_one_span(&*app.resolve::<Langfuse>().await).await;

    let export = stub.wait_for(1)[0].export();
    let attributes = &export.resource_spans[0].resource.as_ref().unwrap().attributes;
    let mut keys: Vec<&str> = attributes.iter().map(|attribute| attribute.key.as_str()).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "langfuse.environment",
            "langfuse.release",
            "service.name",
            "telemetry.sdk.language",
            "telemetry.sdk.name",
            "telemetry.sdk.version",
        ]
    );
    assert_eq!(string_attribute(attributes, "service.name"), Some("Support Desk"));
    assert_eq!(string_attribute(attributes, "langfuse.environment"), Some("staging"));
    assert_eq!(string_attribute(attributes, "langfuse.release"), Some("v1.2.3"));
    assert_eq!(
        string_attribute(attributes, "telemetry.sdk.name"),
        Some("opentelemetry")
    );
    assert_eq!(string_attribute(attributes, "telemetry.sdk.language"), Some("rust"));

    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    export_one_span(&*app.resolve::<Langfuse>().await).await;

    let export = stub.wait_for(1)[0].export();
    let attributes = &export.resource_spans[0].resource.as_ref().unwrap().attributes;
    assert_eq!(string_attribute(attributes, "langfuse.environment"), Some("testing"));
    assert_eq!(string_attribute(attributes, "langfuse.release"), None);
}

#[laravel::test]
async fn disabled_tracing_still_runs_the_work() {
    let stub = Stub::start();

    for builder in [
        exporting_to(&stub).with_env("LANGFUSE_TRACING_ENABLED", "false"),
        configure().with_env("LANGFUSE_BASE_URL", stub.url()),
    ] {
        let app = builder.create();
        let langfuse = app.resolve::<Langfuse>().await;

        let answer = langfuse
            .span("lookup")
            .input("question")
            .run(async |observation| {
                observation.output("answer");
                Ok::<_, Error>(42)
            })
            .await;

        assert_eq!(answer.unwrap(), 42);
        assert_eq!(langfuse.flush().await, FlushReport::default());
    }

    assert!(stub.requests().is_empty());
}

#[laravel::test]
async fn a_failed_export_is_reported_not_raised() {
    let stub = Stub::answering([500]);
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let answer = langfuse.span("lookup").run(async |_| Ok::<_, Error>(7)).await;
    let report = langfuse.flush().await;

    assert_eq!(answer.unwrap(), 7);
    assert_eq!(
        report.observations,
        Delivery {
            sent: 0,
            failed: 1,
            rejected: 0
        }
    );

    let _ = langfuse.span("lookup").run(async |_| Ok::<_, Error>(())).await;
    assert_eq!(
        langfuse.flush().await.observations,
        Delivery {
            sent: 1,
            failed: 0,
            rejected: 0
        }
    );
    assert_eq!(stub.wait_for(2).len(), 2);
}

#[laravel::test]
async fn exports_do_not_follow_redirects() {
    let elsewhere = Stub::start();
    let stub = Stub::responding([
        Response::status(307).header("location", &format!("{}/api/public/otel/v1/traces", elsewhere.url()))
    ]);
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    let _ = langfuse.span("lookup").run(async |_| Ok::<_, Error>(())).await;
    let report = langfuse.flush().await;

    assert_eq!(
        report.observations,
        Delivery {
            sent: 0,
            failed: 1,
            rejected: 0
        }
    );
    assert_eq!(stub.requests().len(), 1);
    assert!(elsewhere.requests().is_empty());
}

#[laravel::test]
async fn exports_and_scores_keep_the_base_url_prefix() {
    let stub = Stub::start();
    let app = with_keys()
        .with_env("LANGFUSE_BASE_URL", format!("{}/langfuse/", stub.url()))
        .create();
    let langfuse = app.resolve::<Langfuse>().await;

    let _ = langfuse
        .span("lookup")
        .run(async |observation| {
            observation.score(Score::numeric("quality", 1.0));
            Ok::<_, Error>(())
        })
        .await;
    langfuse.flush().await;

    let mut paths: Vec<String> = stub.wait_for(2).into_iter().map(|request| request.path).collect();
    paths.sort_unstable();
    assert_eq!(
        paths,
        ["/langfuse/api/public/otel/v1/traces", "/langfuse/api/public/scores"]
    );
}
