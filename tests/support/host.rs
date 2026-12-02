use std::future::{self, Future};
use std::sync::{Arc, Mutex};

use opentelemetry::trace::TracerProvider;
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::trace::{SdkTracerProvider, SimpleSpanProcessor, SpanData, SpanExporter, TracerProviderBuilder};
use tracing::instrument::{WithDispatch, WithSubscriber};
use tracing::{Dispatch, Instrument};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::prelude::*;

/// A host application's own OpenTelemetry tracing, which turns `tracing` spans at DEBUG and above
/// into OTel spans, as Laravel's `opentelemetry` feature does, and records them in memory.
pub struct Host {
    dispatch: Dispatch,
    spans: Arc<Mutex<Vec<SpanData>>>,
    // Keeps the spans exporting until the host is dropped.
    _provider: SdkTracerProvider,
}

impl Host {
    pub fn start() -> Self {
        Self::configured(|provider| provider)
    }

    /// A host whose tracer provider `configure` adjusts, such as with its own sampler or ids.
    pub fn configured(configure: impl FnOnce(TracerProviderBuilder) -> TracerProviderBuilder) -> Self {
        let spans = Arc::new(Mutex::new(Vec::new()));
        let provider = configure(SdkTracerProvider::builder())
            .with_span_processor(SimpleSpanProcessor::new(Recorder(spans.clone())))
            .build();
        let subscriber = tracing_subscriber::registry().with(
            tracing_opentelemetry::layer()
                .with_tracer(provider.tracer("host"))
                .with_filter(LevelFilter::DEBUG),
        );

        Self {
            dispatch: Dispatch::new(subscriber),
            spans,
            _provider: provider,
        }
    }

    /// `future` running inside the host's tracing, without touching any other test's.
    pub fn run<F: Future>(&self, future: F) -> WithDispatch<F> {
        future.with_subscriber(self.dispatch.clone())
    }

    /// `future` running inside the host's `request` span, as a request handler does.
    pub async fn in_request<F: Future>(&self, future: F) -> F::Output {
        self.run(async { future.instrument(tracing::info_span!("request")).await })
            .await
    }

    /// Every span the host has finished.
    pub fn spans(&self) -> Vec<SpanData> {
        self.spans.lock().unwrap().clone()
    }

    /// The one finished span called `name`.
    pub fn span(&self, name: &str) -> SpanData {
        let spans = self.spans();
        let mut matching = spans.iter().filter(|span| span.name == name);
        match (matching.next(), matching.next()) {
            (Some(span), None) => span.clone(),
            _ => panic!("expected the host to record one span named {name:?}, got {spans:?}"),
        }
    }
}

#[derive(Debug)]
struct Recorder(Arc<Mutex<Vec<SpanData>>>);

impl SpanExporter for Recorder {
    fn export(&self, batch: Vec<SpanData>) -> impl Future<Output = OTelSdkResult> + Send {
        self.0.lock().unwrap().extend(batch);
        future::ready(Ok(()))
    }
}
