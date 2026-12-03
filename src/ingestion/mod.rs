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
use crate::testing::Recording;
use backlog::Backlog;
use exporter::{LangfuseSpanExporter, Progress};
use report::Tally;
use scores::Scores;
use transport::Transport;

/// The OTel default queue size, raised when needed so a whole batch always fits.
const QUEUE_SIZE: usize = 2048;

/// The attribute Langfuse reads an observation's environment from.
const ENVIRONMENT: &str = "langfuse.environment";

/// How long shutting down waits for observations and scores to be sent, together.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// Where finished observations and scores go: Langfuse, from background threads started when the
/// first one is sent and shut down when it's dropped, or a fake's recording.
#[derive(Debug)]
pub(crate) struct Ingestion {
    /// The environment and release, which Langfuse reads from every observation.
    deployment: Vec<KeyValue>,
    /// What payloads are rewritten with before they're exported.
    mask: Mask,
    /// The environment scores are recorded in.
    environment: String,
    sink: Sink,
    /// Whether it has shut down, after which nothing more is sent or recorded.
    stopped: AtomicBool,
}

#[derive(Debug)]
enum Sink {
    Langfuse(Box<Workers>),
    /// [`Langfuse::fake`](crate::Langfuse::fake)'s memory, which holds each observation as soon
    /// as it ends, so tests can assert on it without flushing.
    Recording(Arc<Recording>),
}

/// The threads that send observations and scores to Langfuse.
#[derive(Debug)]
struct Workers {
    processor: BatchSpanProcessor,
    /// The observations waiting in the processor's queue, counted so the ones a full queue drops
    /// are reported.
    backlog: Arc<Backlog>,
    tally: Arc<Tally>,
    /// When shutting down gives up, shared with both transports so no request or retry starts
    /// after it.
    shutdown_deadline: Arc<OnceLock<Instant>>,
    /// How far the exporter has got through the observations queued, which a flush waits for.
    progress: Arc<Progress>,
    scores: Scores,
}

impl Ingestion {
    pub(crate) fn start(config: &LangfuseConfig, service_name: &str, mask: Mask) -> Self {
        Self::new(
            config,
            mask,
            Sink::Langfuse(Box::new(Workers::start(config, service_name))),
        )
    }

    /// Ingestion that keeps everything in `recording` instead of sending it.
    pub(crate) fn recording(config: &LangfuseConfig, recording: Arc<Recording>) -> Self {
        Self::new(config, Mask::default(), Sink::Recording(recording))
    }

    fn new(config: &LangfuseConfig, mask: Mask, sink: Sink) -> Self {
        Self {
            deployment: deployment(config).collect(),
            mask,
            environment: config.environment.clone(),
            sink,
            stopped: AtomicBool::new(false),
        }
    }

    pub(crate) fn mask(&self) -> &Mask {
        &self.mask
    }

    /// Exports `span` with the environment and release, unless it has an environment of its own,
    /// such as an experiment's, which Langfuse reads instead.
    pub(crate) fn export(&self, mut span: SpanData) {
        if self.is_stopped() {
            return;
        }
        let has_environment = span
            .attributes
            .iter()
            .any(|attribute| attribute.key.as_str() == ENVIRONMENT);
        let deployment = self
            .deployment
            .iter()
            .filter(|attribute| !(has_environment && attribute.key.as_str() == ENVIRONMENT));
        span.attributes.extend(deployment.cloned());
        match &self.sink {
            Sink::Langfuse(workers) => workers.export(span),
            Sink::Recording(recording) => recording.observation(span),
        }
    }

    pub(crate) fn environment(&self) -> &str {
        &self.environment
    }

    /// Queues `score`, a body the scores endpoint accepts, for the next batch.
    pub(crate) fn score(&self, score: Value) {
        if self.is_stopped() {
            return;
        }
        match &self.sink {
            Sink::Langfuse(workers) => workers.score(score),
            Sink::Recording(recording) => recording.score(score),
        }
    }

    /// Sends every queued observation and score, waiting for both to finish, or, once it has
    /// shut down, only reports what happened to them.
    pub(crate) fn flush(&self) -> FlushReport {
        match &self.sink {
            Sink::Langfuse(workers) if self.is_stopped() => workers.report(),
            Sink::Langfuse(workers) => workers.flush(),
            Sink::Recording(_) => FlushReport::default(),
        }
    }

    /// Sends every queued observation and score and stops sending or recording. Only the first
    /// call does anything. See [`Workers::shutdown`].
    pub(crate) fn shutdown(&self) {
        if self.stopped.swap(true, Ordering::Relaxed) {
            return;
        }
        if let Sink::Langfuse(workers) = &self.sink {
            workers.shutdown();
        }
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }
}

impl Drop for Ingestion {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Workers {
    fn start(config: &LangfuseConfig, service_name: &str) -> Self {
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
            tally,
            scores: Scores::new(config, queue_size, shutdown_deadline.clone()),
            shutdown_deadline,
            progress,
        }
    }

    fn export(&self, span: SpanData) {
        // The processor drops spans from a full queue without a word, so the backlog, which
        // counts at least as many as the queue holds, turns them away first.
        if self.backlog.admit() {
            self.processor.on_end(span);
            self.progress.queue();
        } else {
            self.tally.failed(1);
        }
    }

    fn score(&self, score: Value) {
        self.scores.push(score);
    }

    /// Sends every queued observation and score, waiting for both to finish.
    fn flush(&self) -> FlushReport {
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
    /// `SHUTDOWN_TIMEOUT` for both together.
    ///
    /// It never needs an async runtime, so it also runs when a console command drops the
    /// application after its runtime has shut down. An export still waiting for Langfuse at the
    /// deadline is left to finish on its own thread, which ends with the process.
    fn shutdown(&self) {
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

    fn report(&self) -> FlushReport {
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

    [KeyValue::new(ENVIRONMENT, config.environment.clone())]
        .into_iter()
        .chain(release)
}
