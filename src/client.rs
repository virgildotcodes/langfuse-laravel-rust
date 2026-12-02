use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

use crate::config::LangfuseConfig;
use crate::ingestion::{FlushReport, Ingestion};
use crate::observation::{Generation, Kind, Observation, ObservationBuilder};

/// The Langfuse service, resolved from the container with `Inject<Langfuse>`.
#[derive(Debug)]
pub struct Langfuse {
    config: LangfuseConfig,
    service_name: String,
    ingestion: OnceLock<Arc<Ingestion>>,
}

impl Langfuse {
    pub(crate) fn new(config: LangfuseConfig, service_name: String) -> Self {
        Self {
            config,
            service_name,
            ingestion: OnceLock::new(),
        }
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
        self.config.base_url()
    }

    /// The environment every observation is recorded in.
    pub fn environment(&self) -> &str {
        &self.config.environment
    }

    /// An observation of a unit of work: `langfuse.span("lookup").input(..).run(async |observation| ..)`.
    pub fn span(&self, name: impl Into<Cow<'static, str>>) -> ObservationBuilder<'_> {
        ObservationBuilder::new(self, Kind::Span, name.into())
    }

    /// An observation of a call to a language model, which also records the model, its usage and
    /// cost: `langfuse.generation("answer").model("gpt-4o").run(async |generation| ..)`.
    pub fn generation(&self, name: impl Into<Cow<'static, str>>) -> ObservationBuilder<'_, Generation> {
        ObservationBuilder::new(self, Kind::Generation, name.into())
    }

    /// An observation of a call to an embedding model, which records the same model details as a
    /// generation.
    pub fn embedding(&self, name: impl Into<Cow<'static, str>>) -> ObservationBuilder<'_, Generation> {
        ObservationBuilder::new(self, Kind::Embedding, name.into())
    }

    /// Exports every finished observation now and reports what happened to the observations
    /// exported since the last report.
    pub async fn flush(&self) -> FlushReport {
        let Some(ingestion) = self.ingestion.get().cloned() else {
            return FlushReport::default();
        };

        tokio::task::spawn_blocking(move || ingestion.flush())
            .await
            .unwrap_or_default()
    }

    /// Ends `observation` and exports it when tracing is enabled.
    pub(crate) fn finish<T>(&self, observation: Observation<T>) {
        if self.is_tracing_enabled() {
            self.ingestion().export(observation.end());
        }
    }

    fn ingestion(&self) -> &Ingestion {
        self.ingestion
            .get_or_init(|| Arc::new(Ingestion::start(&self.config, &self.service_name)))
    }
}
