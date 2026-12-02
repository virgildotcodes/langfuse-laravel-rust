use crate::config::LangfuseConfig;

/// The Langfuse service, resolved from the container with `Inject<Langfuse>`.
#[derive(Debug)]
pub struct Langfuse {
    config: LangfuseConfig,
}

impl Langfuse {
    pub(crate) fn new(config: LangfuseConfig) -> Self {
        Self { config }
    }

    /// Whether observations are exported to Langfuse: both keys are set and
    /// `LANGFUSE_TRACING_ENABLED` isn't `false`.
    pub fn is_tracing_enabled(&self) -> bool {
        self.is_api_enabled() && self.config.tracing_enabled
    }

    /// Whether the Langfuse API, such as prompt management, can be called: both keys are set.
    pub fn is_api_enabled(&self) -> bool {
        self.config.has_keys()
    }

    /// The Langfuse server, without a trailing slash.
    pub fn base_url(&self) -> &str {
        self.config.base_url.trim_end_matches('/')
    }

    /// The environment every observation is recorded in.
    pub fn environment(&self) -> &str {
        &self.config.environment
    }
}
