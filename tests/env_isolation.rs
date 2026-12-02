mod support;

use std::process::Command;

use langfuse::{Error, Langfuse};
use support::stub::Stub;
use support::{exporting_to, string_attribute};

const HOSTILE_RUN: &str = "exports_under_hostile_host_otel_settings";

/// Runs this binary's ignored test in a child process with the host's OTel settings set, since
/// they're read from the process environment and setting them here would leak into other tests.
#[test]
fn host_otel_settings_do_not_reach_langfuse() {
    let output = Command::new(std::env::current_exe().unwrap())
        .args([HOSTILE_RUN, "--exact", "--ignored"])
        .env(
            "OTEL_EXPORTER_OTLP_HEADERS",
            "Authorization=Bearer apm,x-sentry-auth=secret",
        )
        .env("OTEL_RESOURCE_ATTRIBUTES", "secret.attr=1")
        .env("OTEL_BSP_MAX_EXPORT_BATCH_SIZE", "1")
        .env("OTEL_TRACES_SAMPLER", "always_off")
        .output()
        .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("test result: ok. 1 passed"), "{stdout}\n{stderr}");
}

#[laravel::test]
#[ignore = "run by `host_otel_settings_do_not_reach_langfuse` with the host's OTel settings set"]
async fn exports_under_hostile_host_otel_settings() {
    let stub = Stub::start();
    let app = exporting_to(&stub).create();
    let langfuse = app.resolve::<Langfuse>().await;

    for name in ["first", "second"] {
        let _ = langfuse.span(name).run(async |_| Ok::<_, Error>(())).await;
    }
    langfuse.flush().await;

    let requests = stub.requests();
    let [request] = &requests[..] else {
        panic!(
            "expected both observations in one request, got {} requests",
            requests.len()
        );
    };
    assert_eq!(
        request.header_values("authorization"),
        ["Basic cGstbGYtdGVzdDpzay1sZi10ZXN0"]
    );
    for (name, value) in &request.headers {
        assert!(!name.contains("sentry") && !value.contains("apm"), "{name}: {value}");
    }

    let export = request.export();
    let resource = &export.resource_spans[0].resource.as_ref().unwrap().attributes;
    assert_eq!(string_attribute(resource, "secret.attr"), None);
    let names: Vec<&str> = export.resource_spans[0].scope_spans[0]
        .spans
        .iter()
        .map(|span| span.name.as_str())
        .collect();
    assert_eq!(names, ["first", "second"]);
}
