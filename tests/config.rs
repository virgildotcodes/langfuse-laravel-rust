use langfuse::{Langfuse, LangfuseConfig, LangfuseServiceProvider};
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;

const LANGFUSE_VARIABLES: [&str; 16] = [
    "LANGFUSE_PUBLIC_KEY",
    "LANGFUSE_SECRET_KEY",
    "LANGFUSE_BASE_URL",
    "LANGFUSE_HOST",
    "LANGFUSE_TRACING_ENABLED",
    "LANGFUSE_TRACING_ENVIRONMENT",
    "LANGFUSE_RELEASE",
    "LANGFUSE_SAMPLE_RATE",
    "LANGFUSE_TRACE_LINK",
    "LANGFUSE_FLUSH_AT",
    "LANGFUSE_FLUSH_INTERVAL",
    "LANGFUSE_TIMEOUT",
    "LANGFUSE_OTEL_COMPRESSION",
    "LANGFUSE_PROMPT_CACHE_STORE",
    "LANGFUSE_PROMPT_CACHE_TTL",
    "LANGFUSE_PROMPT_CACHE_GRACE",
];

/// A test application whose Langfuse settings come only from the test, never the developer's
/// environment.
fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(LANGFUSE_VARIABLES.map(|name| (name, "")))
        .with_providers(|providers| {
            providers.add(LangfuseServiceProvider::default());
        })
}

fn with_keys() -> ApplicationBuilder {
    configure().with_envs([
        ("LANGFUSE_PUBLIC_KEY", "pk-lf-test"),
        ("LANGFUSE_SECRET_KEY", "sk-lf-test"),
    ])
}

async fn resolve_langfuse(builder: ApplicationBuilder) -> Inject<Langfuse> {
    builder.create().resolve::<Langfuse>().await
}

async fn boot_error(builder: ApplicationBuilder) -> String {
    builder
        .create()
        .boot()
        .await
        .expect_err("booting should fail")
        .to_string()
}

#[laravel::test]
async fn missing_keys_disable_tracing_and_the_api() {
    for builder in [
        configure(),
        configure().with_env("LANGFUSE_PUBLIC_KEY", "pk-lf-test"),
        configure().with_env("LANGFUSE_SECRET_KEY", "sk-lf-test"),
    ] {
        let langfuse = resolve_langfuse(builder).await;

        assert!(!langfuse.is_tracing_enabled());
        assert!(!langfuse.is_api_enabled());
    }

    let langfuse = resolve_langfuse(with_keys()).await;
    assert!(langfuse.is_tracing_enabled());
    assert!(langfuse.is_api_enabled());
}

#[laravel::test]
async fn tracing_can_be_disabled_while_the_api_stays_on() {
    let langfuse = resolve_langfuse(with_keys().with_env("LANGFUSE_TRACING_ENABLED", "false")).await;

    assert!(!langfuse.is_tracing_enabled());
    assert!(langfuse.is_api_enabled());
}

#[laravel::test]
async fn otel_sdk_disabled_does_not_disable_langfuse() {
    let langfuse = resolve_langfuse(with_keys().with_env("OTEL_SDK_DISABLED", "true")).await;

    assert!(langfuse.is_tracing_enabled());
    assert!(langfuse.is_api_enabled());
}

#[laravel::test]
async fn base_url_falls_back_to_langfuse_host() {
    let langfuse = resolve_langfuse(with_keys().with_env("LANGFUSE_HOST", "https://eu.langfuse.test/")).await;
    assert_eq!(langfuse.base_url(), "https://eu.langfuse.test");

    let langfuse = resolve_langfuse(with_keys().with_envs([
        ("LANGFUSE_BASE_URL", "https://us.langfuse.test"),
        ("LANGFUSE_HOST", "https://eu.langfuse.test"),
    ]))
    .await;
    assert_eq!(langfuse.base_url(), "https://us.langfuse.test");
}

#[laravel::test]
async fn base_url_keeps_its_path_prefix() {
    let langfuse = resolve_langfuse(with_keys().with_env("LANGFUSE_BASE_URL", "https://proxy.test/langfuse/")).await;

    assert_eq!(langfuse.base_url(), "https://proxy.test/langfuse");
}

#[laravel::test]
async fn defaults_to_langfuse_cloud() {
    let langfuse = resolve_langfuse(with_keys()).await;

    assert_eq!(langfuse.base_url(), "https://cloud.langfuse.com");
}

#[laravel::test]
async fn boot_fails_for_an_out_of_range_sample_rate() {
    for rate in ["-0.1", "1.5", "NaN"] {
        let error = boot_error(with_keys().with_env("LANGFUSE_SAMPLE_RATE", rate)).await;

        assert!(error.contains("LANGFUSE_SAMPLE_RATE"), "{rate}: {error}");
    }

    for rate in ["0", "0.25", "1"] {
        let result = with_keys().with_env("LANGFUSE_SAMPLE_RATE", rate).create().boot().await;

        assert!(result.is_ok(), "{rate}: {result:?}");
    }
}

#[laravel::test]
async fn boot_fails_for_invalid_environment_names() {
    let too_long = "a".repeat(41);

    for environment in ["PROD", "langfuse-eu", "pro duction", too_long.as_str()] {
        let error = boot_error(with_keys().with_env("LANGFUSE_TRACING_ENVIRONMENT", environment)).await;

        assert!(error.contains(&format!("`{environment}`")), "{environment}: {error}");
    }

    let forty = "a".repeat(40);
    for environment in ["staging", "eu-west_2", forty.as_str()] {
        let langfuse = resolve_langfuse(with_keys().with_env("LANGFUSE_TRACING_ENVIRONMENT", environment)).await;

        assert_eq!(langfuse.environment(), environment);
    }
}

#[laravel::test]
async fn an_empty_environment_falls_back_to_app_env() {
    let langfuse = resolve_langfuse(with_keys().with_env("LANGFUSE_TRACING_ENVIRONMENT", "")).await;

    assert_eq!(langfuse.environment(), "testing");
}

#[laravel::test]
async fn boot_fails_for_zero_intervals_and_timeouts() {
    for variable in ["LANGFUSE_FLUSH_INTERVAL", "LANGFUSE_TIMEOUT", "LANGFUSE_FLUSH_AT"] {
        let error = boot_error(with_keys().with_env(variable, "0")).await;

        assert!(error.contains(variable), "{variable}: {error}");
    }
}

#[laravel::test]
async fn boot_fails_for_intervals_and_timeouts_over_a_day() {
    for variable in ["LANGFUSE_FLUSH_INTERVAL", "LANGFUSE_TIMEOUT"] {
        let error = boot_error(with_keys().with_env(variable, "86401")).await;
        assert!(error.contains(variable), "{variable}: {error}");

        let result = with_keys().with_env(variable, "86400").create().boot().await;
        assert!(result.is_ok(), "{variable}: {result:?}");
    }
}

#[laravel::test]
async fn boot_fails_for_an_unknown_prompt_cache_store() {
    let error = boot_error(with_keys().with_env("LANGFUSE_PROMPT_CACHE_STORE", "missing")).await;
    assert!(error.contains("`missing`"), "{error}");

    let result = with_keys()
        .with_env("LANGFUSE_PROMPT_CACHE_STORE", "discard")
        .create()
        .boot()
        .await;
    assert!(result.is_ok(), "{result:?}");
}

#[laravel::test]
async fn an_unconfigured_langfuse_skips_validation() {
    let app = configure()
        .with_envs([
            ("APP_ENV", "Local"),
            ("LANGFUSE_SAMPLE_RATE", "2"),
            ("LANGFUSE_PROMPT_CACHE_STORE", "missing"),
        ])
        .create();

    let result = app.boot().await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(app.resolve::<Langfuse>().await.environment(), "Local");
}

#[test]
fn unknown_trace_link_and_compression_values_stop_the_application() {
    for (variable, value) in [
        ("LANGFUSE_TRACE_LINK", "attached"),
        ("LANGFUSE_OTEL_COMPRESSION", "zstd"),
    ] {
        let Err(error) = with_keys().with_env(variable, value).try_create() else {
            panic!("{variable}={value} should stop the application");
        };

        assert!(error.to_string().contains(variable), "{variable}: {error}");
    }
}

#[laravel::test]
async fn debug_output_redacts_the_secret_key() {
    let app = with_keys()
        .with_env("LANGFUSE_SECRET_KEY", "sk-lf-very-secret")
        .create();
    let langfuse = app.resolve::<Langfuse>().await;

    for output in [
        format!("{:?}", app.config().section::<LangfuseConfig>()),
        format!("{:?}", *langfuse),
    ] {
        assert!(!output.contains("sk-lf-very-secret"), "{output}");
        assert!(output.contains("pk-lf-test"), "{output}");
    }
}
