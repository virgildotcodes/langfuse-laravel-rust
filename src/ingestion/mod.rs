mod exporter;
mod report;
mod transport;

use std::sync::Arc;
use std::time::{Duration, Instant};

use opentelemetry::KeyValue;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::error::OTelSdkError;
use opentelemetry_sdk::resource::TelemetryResourceDetector;
use opentelemetry_sdk::trace::{BatchConfigBuilder, BatchSpanProcessor, SpanData, SpanExporter, SpanProcessor};

pub use report::FlushReport;

use crate::config::LangfuseConfig;
use crate::mask::Mask;
use exporter::LangfuseSpanExporter;
use report::Tally;
use transport::Transport;

/// The OTel default queue size, raised when needed so a whole batch always fits.
const QUEUE_SIZE: usize = 2048;

/// The background export of finished observations, started when the first one is exported.
#[derive(Debug)]
pub(crate) struct Ingestion {
    processor: BatchSpanProcessor,
    /// The environment and release, which Langfuse reads from every observation.
    deployment: Vec<KeyValue>,
    tally: Arc<Tally>,
    timeout: Duration,
    /// What payloads are rewritten with before they're exported.
    mask: Mask,
}

impl Ingestion {
    pub(crate) fn start(config: &LangfuseConfig, service_name: &str, mask: Mask) -> Self {
        let tally = Arc::new(Tally::default());
        let mut exporter = LangfuseSpanExporter::new(Transport::new(config), config.timeout, tally.clone());
        exporter.set_resource(&resource(config, service_name));

        // Every setting the thread-based processor reads is set explicitly, so the host's
        // `OTEL_BSP_*` variables, which `default()` reads, never apply.
        let batching = BatchConfigBuilder::default()
            .with_max_queue_size(QUEUE_SIZE.max(config.flush_at))
            .with_max_export_batch_size(config.flush_at)
            .with_scheduled_delay(config.flush_interval)
            .build();

        Self {
            processor: BatchSpanProcessor::new(exporter, batching),
            deployment: deployment(config).collect(),
            tally,
            timeout: config.timeout,
            mask,
        }
    }

    pub(crate) fn mask(&self) -> &Mask {
        &self.mask
    }

    pub(crate) fn export(&self, mut span: SpanData) {
        span.attributes.extend(self.deployment.iter().cloned());
        self.processor.on_end(span);
    }

    /// Exports every queued observation, waiting for the export to finish.
    pub(crate) fn flush(&self) -> FlushReport {
        // The processor gives up waiting after a fixed 5 s, while an export may retry for up to
        // the timeout. Asking again queues another flush behind the slow one, so its answer means
        // the first has finished.
        let deadline = Instant::now() + self.timeout;
        loop {
            match self.processor.force_flush() {
                Err(OTelSdkError::Timeout(_)) if Instant::now() < deadline => continue,
                Err(error) => tracing::warn!(target: "langfuse", "pending observations couldn't be flushed: {error}"),
                Ok(()) => {}
            }
            break;
        }
        self.tally.take()
    }
}

/// The resource every export describes itself with, built only from the Langfuse settings so the
/// host's `OTEL_RESOURCE_ATTRIBUTES` never leak into Langfuse.
fn resource(config: &LangfuseConfig, service_name: &str) -> Resource {
    Resource::builder_empty()
        .with_service_name(service_name.to_owned())
        .with_detector(Box::new(TelemetryResourceDetector))
        .with_attributes(deployment(config))
        .build()
}

/// The `langfuse.environment` and `langfuse.release` attributes.
fn deployment(config: &LangfuseConfig) -> impl Iterator<Item = KeyValue> {
    let release = config
        .release
        .clone()
        .map(|release| KeyValue::new("langfuse.release", release));

    [KeyValue::new("langfuse.environment", config.environment.clone())]
        .into_iter()
        .chain(release)
}
