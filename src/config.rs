use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use laravel::config::Section;
use laravel::config::cache::Cache;

/// The longest flush interval or timeout, far beyond any useful value, so the deadlines built from
/// them can't overflow.
const MAX_DURATION: Duration = Duration::from_secs(24 * 60 * 60);

/// Langfuse settings, read from the environment.
#[derive(Clone, Section)]
pub struct LangfuseConfig {
    /// The project's public key. Without both keys, tracing and the API are off.
    #[env("LANGFUSE_PUBLIC_KEY")]
    pub public_key: Option<String>,

    /// The project's secret key, redacted from `Debug` output.
    #[env("LANGFUSE_SECRET_KEY")]
    pub secret_key: Option<String>,

    /// The Langfuse server, including any path prefix.
    #[env("LANGFUSE_BASE_URL", "LANGFUSE_HOST", default = "https://cloud.langfuse.com")]
    pub base_url: String,

    /// Whether observations are exported. The prompt API keeps working when this is off.
    #[env("LANGFUSE_TRACING_ENABLED", default = true)]
    pub tracing_enabled: bool,

    /// The environment every observation is recorded in: 1–40 characters of `a-z`, `0-9`, `_`
    /// and `-`, not starting with `langfuse`.
    #[env("LANGFUSE_TRACING_ENVIRONMENT", "APP_ENV", default = "production")]
    pub environment: String,

    /// The release every observation is recorded with.
    #[env("LANGFUSE_RELEASE")]
    pub release: Option<String>,

    /// The share of traces exported, from 0 to 1.
    #[env("LANGFUSE_SAMPLE_RATE", default = 1.0)]
    pub sample_rate: f64,

    /// Whether top-level observations continue the host application's trace.
    #[env("LANGFUSE_TRACE_LINK", default = TraceLink::Continue)]
    pub trace_link: TraceLink,

    /// How many finished observations are exported in one batch.
    #[env("LANGFUSE_FLUSH_AT", default = 512)]
    pub flush_at: usize,

    /// How often pending observations are exported, as a whole number of seconds.
    #[env("LANGFUSE_FLUSH_INTERVAL", seconds, default = 5)]
    pub flush_interval: Duration,

    /// How long a request to Langfuse may take, as a whole number of seconds.
    #[env("LANGFUSE_TIMEOUT", seconds, default = 15)]
    pub timeout: Duration,

    /// How span exports are compressed.
    #[env("LANGFUSE_OTEL_COMPRESSION", default = Compression::Gzip)]
    pub compression: Compression,

    /// The cache store that holds fetched prompts.
    #[env("LANGFUSE_PROMPT_CACHE_STORE", default = "memory")]
    pub prompt_cache_store: String,

    /// How long a cached prompt is fresh, as a whole number of seconds.
    #[env("LANGFUSE_PROMPT_CACHE_TTL", seconds, default = 60)]
    pub prompt_cache_ttl: Duration,

    /// How long a stale prompt is served while it's refreshed, as a whole number of seconds.
    #[env("LANGFUSE_PROMPT_CACHE_GRACE", seconds, default = 3600)]
    pub prompt_cache_grace: Duration,
}

/// How a top-level observation relates to the host application's trace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceLink {
    /// Continue the host application's trace when there is one.
    Continue,
    /// Always start a new trace.
    Detached,
}

impl FromStr for TraceLink {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "continue" => Ok(Self::Continue),
            "detached" => Ok(Self::Detached),
            _ => Err("expected `continue` or `detached`"),
        }
    }
}

/// How span exports are compressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    /// Gzip every export, as `LANGFUSE_OTEL_COMPRESSION=gzip` does by default.
    Gzip,
    /// Send exports uncompressed, with `LANGFUSE_OTEL_COMPRESSION=none`.
    None,
}

impl FromStr for Compression {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "gzip" => Ok(Self::Gzip),
            "none" => Ok(Self::None),
            _ => Err("expected `gzip` or `none`"),
        }
    }
}

impl LangfuseConfig {
    /// Whether both keys are set, without which Langfuse stays off.
    pub(crate) fn has_keys(&self) -> bool {
        self.public_key.is_some() && self.secret_key.is_some()
    }

    /// Whether observations are exported: both keys are set and tracing isn't switched off.
    pub(crate) fn is_tracing_enabled(&self) -> bool {
        self.has_keys() && self.tracing_enabled
    }

    /// The Langfuse server, without a trailing slash.
    pub(crate) fn base_url(&self) -> &str {
        self.base_url.trim_end_matches('/')
    }

    /// Every setting that can't work, described for a startup error.
    pub(crate) fn problems(&self, cache: &Cache) -> Vec<String> {
        let mut problems = Vec::new();

        if !(0.0..=1.0).contains(&self.sample_rate) {
            problems.push(format!(
                "`LANGFUSE_SAMPLE_RATE` is {}, but must be between 0 and 1",
                self.sample_rate
            ));
        }
        if self.flush_at == 0 {
            problems.push("`LANGFUSE_FLUSH_AT` must be at least 1".to_owned());
        }
        if !(Duration::from_secs(1)..=MAX_DURATION).contains(&self.flush_interval) {
            problems.push("`LANGFUSE_FLUSH_INTERVAL` must be between 1 second and 1 day".to_owned());
        }
        if !(Duration::from_secs(1)..=MAX_DURATION).contains(&self.timeout) {
            problems.push("`LANGFUSE_TIMEOUT` must be between 1 second and 1 day".to_owned());
        }
        if !is_valid_environment(&self.environment) {
            problems.push(format!(
                "the environment `{}` must be 1 to 40 characters of a-z, 0-9, `_` and `-`, not starting with `langfuse`",
                self.environment
            ));
        }
        if !cache.stores.contains_key(&self.prompt_cache_store) {
            problems.push(format!(
                "`LANGFUSE_PROMPT_CACHE_STORE` names the cache store `{}`, which isn't defined",
                self.prompt_cache_store
            ));
        }

        problems
    }
}

fn is_valid_environment(environment: &str) -> bool {
    (1..=40).contains(&environment.len())
        && !environment.starts_with("langfuse")
        && environment
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-')
}

impl fmt::Debug for LangfuseConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LangfuseConfig")
            .field("public_key", &self.public_key)
            .field("secret_key", &self.secret_key.as_ref().map(|_| "[redacted]"))
            .field("base_url", &self.base_url)
            .field("tracing_enabled", &self.tracing_enabled)
            .field("environment", &self.environment)
            .field("release", &self.release)
            .field("sample_rate", &self.sample_rate)
            .field("trace_link", &self.trace_link)
            .field("flush_at", &self.flush_at)
            .field("flush_interval", &self.flush_interval)
            .field("timeout", &self.timeout)
            .field("compression", &self.compression)
            .field("prompt_cache_store", &self.prompt_cache_store)
            .field("prompt_cache_ttl", &self.prompt_cache_ttl)
            .field("prompt_cache_grace", &self.prompt_cache_grace)
            .finish()
    }
}
