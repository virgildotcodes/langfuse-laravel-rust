mod backlog;
mod exporter;
mod report;
mod scores;
mod transport;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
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
use exporter::{LangfuseSpanExporter, Progress};
use report::Tally;
use scores::Scores;
use transport::Transport;

/// The OTel default queue size, raised when needed so a whole batch always fits.
const QUEUE_SIZE: usize = 2048;

/// How long shutting down waits for observations and scores to be sent, together.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// The background delivery of finished observations and scores, started when the first one is
/// sent and shut down when it's dropped.
#[derive(Debug)]
pub(crate) struct Ingestion {
    processor: BatchSpanProcessor,
    /// The observations waiting in the processor's queue, counted so the ones a full queue drops
    /// are reported.
    backlog: Arc<Backlog>,
    /// The environment and release, which Langfuse reads from every observation.
    deployment: Vec<KeyValue>,
    tally: Arc<Tally>,
    /// What payloads are rewritten with before they're exported.
    mask: Mask,
    /// The environment scores are recorded in.
    environment: String,
    /// When shutting down gives up, shared with both transports so no request or retry starts
    /// after it.
    shutdown_deadline: Arc<OnceLock<Instant>>,
    /// How far the exporter has got through the observations queued, which a flush waits for.
    progress: Arc<Progress>,
    scores: Scores,
    /// Whether it has shut down, after which nothing more is sent.
    stopped: AtomicBool,
}

impl Ingestion {
    pub(crate) fn start(config: &LangfuseConfig, service_name: &str, mask: Mask) -> Self {
        let tally = Arc::new(Tally::default());
        let queue_size = QUEUE_SIZE.max(config.flush_at);
        let backlog = Arc::new(Backlog::new("observations", queue_size));
        let shutdown_deadline = Arc::new(OnceLock::new());
        let progress = Arc::new(Progress::default());
        let mut exporter = LangfuseSpanExporter::new(
            Transport::new(config, shutdown_deadline.clone()),
            tally.clone(),
            backlog.clone(),
            progress.clone(),
        );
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
            mask,
            environment: config.environment.clone(),
            scores: Scores::new(config, queue_size, shutdown_deadline.clone()),
            shutdown_deadline,
            progress,
            stopped: AtomicBool::new(false),
        }
    }

    pub(crate) fn mask(&self) -> &Mask {
        &self.mask
    }

    pub(crate) fn export(&self, mut span: SpanData) {
        if self.is_stopped() {
            return;
        }
        // The processor drops spans from a full queue without a word, so the backlog, which
        // counts at least as many as the queue holds, turns them away first.
        if !self.backlog.admit() {
            self.tally.failed(1);
            return;
        }
        span.attributes.extend(self.deployment.iter().cloned());
        self.processor.on_end(span);
        self.progress.queue();
    }

    pub(crate) fn environment(&self) -> &str {
        &self.environment
    }

    /// Queues `score`, a body the scores endpoint accepts, for the next batch.
    pub(crate) fn score(&self, score: Value) {
        if self.is_stopped() {
            return;
        }
        self.scores.push(score);
    }

    /// Sends every queued observation and score, waiting for both to finish.
    pub(crate) fn flush(&self) -> FlushReport {
        if self.is_stopped() {
            return self.report();
        }

        let queued = self.progress.queued();
        let scores_flushed = self.scores.flush();

        // The processor stops waiting for its flush after a fixed 5 s, while the flush goes on
        // exporting every observation queued before it, each request within the timeout.
        match self.processor.force_flush() {
            Ok(()) | Err(OTelSdkError::Timeout(_)) => self.progress.wait_for(queued),
            Err(error) => tracing::warn!(target: "langfuse", "pending observations couldn't be flushed: {error}"),
        }

        // Every batch of scores gets the whole timeout, so the worker answers once each batch
        // queued ahead of the flush was sent or given up on.
        if let Some(flushed) = scores_flushed {
            let _ = flushed.recv();
        }

        self.report()
    }

    /// Sends every queued observation and score and stops both threads, waiting no longer than
    /// `SHUTDOWN_TIMEOUT` for both together. Only the first call does anything.
    ///
    /// It never needs an async runtime, so it also runs when a console command drops the
    /// application after its runtime has shut down. An export still waiting for Langfuse at the
    /// deadline is left to finish on its own thread, which ends with the process.
    pub(crate) fn shutdown(&self) {
        if self.stopped.swap(true, Ordering::Relaxed) {
            return;
        }

        let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
        let _ = self.shutdown_deadline.set(deadline);
        let scores_stopped = self.scores.shutdown();

        let remaining = deadline.saturating_duration_since(Instant::now());
        if let Err(error) = self.processor.shutdown_with_timeout(remaining) {
            tracing::warn!(target: "langfuse", "pending observations couldn't be exported before shutting down: {error}");
        }

        if let Some(stopped) = scores_stopped {
            self.scores.join(stopped, deadline);
        }
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    fn report(&self) -> FlushReport {
        FlushReport {
            observations: self.tally.take(),
            scores: self.scores.report(),
        }
    }
}

impl Drop for Ingestion {
    fn drop(&mut self) {
        self.shutdown();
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
