mod backlog;
mod exporter;
mod report;
mod scores;
mod transport;

use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use opentelemetry::KeyValue;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::error::OTelSdkError;
use opentelemetry_sdk::resource::TelemetryResourceDetector;
use opentelemetry_sdk::trace::{BatchConfigBuilder, BatchSpanProcessor, SpanData, SpanExporter, SpanProcessor};
use serde_json::Value;

pub use report::{Delivery, FlushReport};

use crate::config::LangfuseConfig;
use crate::mask::Mask;
use backlog::Backlog;
use exporter::LangfuseSpanExporter;
use report::Tally;
use scores::Scores;
use transport::Transport;

/// The OTel default queue size, raised when needed so a whole batch always fits.
const QUEUE_SIZE: usize = 2048;

/// The background delivery of finished observations and scores, started when the first one is
/// sent.
#[derive(Debug)]
pub(crate) struct Ingestion {
    processor: BatchSpanProcessor,
    /// The observations waiting in the processor's queue, counted so the ones a full queue drops
    /// are reported.
    backlog: Arc<Backlog>,
    /// The environment and release, which Langfuse reads from every observation.
    deployment: Vec<KeyValue>,
    tally: Arc<Tally>,
    timeout: Duration,
    /// What payloads are rewritten with before they're exported.
    mask: Mask,
    /// The environment scores are recorded in.
    environment: String,
    scores: Scores,
}

impl Ingestion {
    pub(crate) fn start(config: &LangfuseConfig, service_name: &str, mask: Mask) -> Self {
        let tally = Arc::new(Tally::default());
        let queue_size = QUEUE_SIZE.max(config.flush_at);
        let backlog = Arc::new(Backlog::new("observations", queue_size));
        let mut exporter =
            LangfuseSpanExporter::new(Transport::new(config), config.timeout, tally.clone(), backlog.clone());
        exporter.set_resource(&resource(config, service_name));

        // Every setting the thread-based processor reads is set explicitly, so the host's
        // `OTEL_BSP_*` variables, which `default()` reads, never apply.
        let batching = BatchConfigBuilder::default()
            .with_max_queue_size(queue_size)
            .with_max_export_batch_size(config.flush_at)
            .with_scheduled_delay(config.flush_interval)
            .build();

        Self {
            processor: BatchSpanProcessor::new(exporter, batching),
            backlog,
            deployment: deployment(config).collect(),
            tally,
            timeout: config.timeout,
            mask,
            environment: config.environment.clone(),
            scores: Scores::new(config, queue_size),
        }
    }

    pub(crate) fn mask(&self) -> &Mask {
        &self.mask
    }

    pub(crate) fn export(&self, mut span: SpanData) {
        // The processor drops spans from a full queue without a word, so the backlog, which
        // counts at least as many as the queue holds, turns them away first.
        if !self.backlog.admit() {
            self.tally.failed(1);
            return;
        }
        span.attributes.extend(self.deployment.iter().cloned());
        self.processor.on_end(span);
    }

    pub(crate) fn environment(&self) -> &str {
        &self.environment
    }

    /// Queues `score`, a body the scores endpoint accepts, for the next batch.
    pub(crate) fn score(&self, score: Value) {
        self.scores.push(score);
    }

    /// Sends every queued observation and score, waiting for both to finish.
    pub(crate) fn flush(&self) -> FlushReport {
        let deadline = Instant::now() + self.timeout;
        let scores_flushed = self.scores.flush(deadline);

        // The processor gives up waiting after a fixed 5 s, while an export may retry for up to
        // the timeout. Asking again queues another flush behind the slow one, so its answer means
        // the first has finished.
        loop {
            match self.processor.force_flush() {
                Err(OTelSdkError::Timeout(_)) if Instant::now() < deadline => continue,
                Err(error) => tracing::warn!(target: "langfuse", "pending observations couldn't be flushed: {error}"),
                Ok(()) => {}
            }
            break;
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if let Some(Err(RecvTimeoutError::Timeout)) = scores_flushed.map(|flushed| flushed.recv_timeout(remaining)) {
            tracing::warn!(target: "langfuse", "pending scores couldn't be sent in time");
        }

        FlushReport {
            observations: self.tally.take(),
            scores: self.scores.report(),
        }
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
