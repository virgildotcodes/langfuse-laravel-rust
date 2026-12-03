use std::future::{self, Future};
use std::mem;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use opentelemetry_proto::tonic::trace::v1::{ResourceSpans, ScopeSpans, Span};
use opentelemetry_proto::transform::common::tonic::ResourceAttributesWithSchema;
use opentelemetry_proto::transform::trace::tonic::group_spans_by_resource_and_scope;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::trace::{SpanData, SpanExporter};
use prost::Message;

use super::backlog::Backlog;
use super::report::Tally;
use super::transport::Transport;

/// The most protobuf one export request carries, as Langfuse refuses much larger bodies. A single
/// observation above it is still sent, alone.
const MAX_REQUEST_BYTES: usize = 4_000_000;

/// Sends batches of finished observations to Langfuse as OTLP/HTTP protobuf.
#[derive(Debug)]
pub(crate) struct LangfuseSpanExporter {
    transport: Transport,
    resource: ResourceAttributesWithSchema,
    tally: Arc<Tally>,
    /// The observations waiting in the processor's queue, which leave it as their batch is
    /// exported.
    backlog: Arc<Backlog>,
    progress: Arc<Progress>,
}

impl LangfuseSpanExporter {
    pub(crate) fn new(transport: Transport, tally: Arc<Tally>, backlog: Arc<Backlog>, progress: Arc<Progress>) -> Self {
        Self {
            transport,
            resource: ResourceAttributesWithSchema::default(),
            tally,
            backlog,
            progress,
        }
    }

    fn send(&self, request: Request) {
        let observations = request.observations;
        match self.transport.send_traces(request.export.encode_to_vec()) {
            Ok(accepted) => {
                let rejected = accepted.rejected.min(observations);
                if rejected > 0 {
                    tracing::warn!(
                        target: "langfuse",
                        "Langfuse rejected {rejected} of {observations} observations: {}",
                        accepted.reason
                    );
                } else if !accepted.reason.is_empty() {
                    tracing::warn!(
                        target: "langfuse",
                        "Langfuse accepted {observations} observations with a warning: {}",
                        accepted.reason
                    );
                }
                self.tally.sent(observations - rejected);
                self.tally.rejected(rejected);
            }
            Err(error) => {
                tracing::warn!(target: "langfuse", "{observations} observations couldn't be exported to Langfuse: {error}");
                self.tally.failed(observations);
            }
        }
    }
}

impl SpanExporter for LangfuseSpanExporter {
    fn export(&self, batch: Vec<SpanData>) -> impl Future<Output = OTelSdkResult> + Send {
        let observations = batch.len();
        self.backlog.release(observations);
        for request in requests(group_spans_by_resource_and_scope(batch, &self.resource)) {
            self.send(request);
        }
        self.progress.exported(observations);

        // Failures are logged and counted above; an error here would only make the processor log
        // them again, at error level.
        future::ready(Ok(()))
    }

    fn set_resource(&mut self, resource: &Resource) {
        self.resource = resource.into();
    }
}

/// How many observations were handed to the processor and how many of those the exporter has
/// finished with, so a flush can wait for the ones queued before it.
#[derive(Debug, Default)]
pub(crate) struct Progress {
    counts: Mutex<Counts>,
    exported: Condvar,
}

#[derive(Debug, Default)]
struct Counts {
    queued: usize,
    exported: usize,
}

impl Progress {
    /// Counts an observation the processor has queued.
    pub(crate) fn queue(&self) {
        self.counts().queued += 1;
    }

    /// How many observations the processor has queued so far.
    pub(crate) fn queued(&self) -> usize {
        self.counts().queued
    }

    /// Waits until the first `queued` observations were sent, rejected or given up on.
    pub(crate) fn wait_for(&self, queued: usize) {
        let counts = self
            .exported
            .wait_while(self.counts(), |counts| counts.exported < queued);
        drop(counts.unwrap_or_else(PoisonError::into_inner));
    }

    fn exported(&self, observations: usize) {
        self.counts().exported += observations;
        self.exported.notify_all();
    }

    fn counts(&self) -> MutexGuard<'_, Counts> {
        self.counts.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One export request, with how many observations it carries and roughly how large it is.
struct Request {
    export: ExportTraceServiceRequest,
    observations: usize,
    size: usize,
}

impl Request {
    fn new(resource: &ResourceSpans) -> Self {
        Self {
            export: ExportTraceServiceRequest {
                resource_spans: vec![resource.clone()],
            },
            observations: 0,
            size: resource.encoded_len(),
        }
    }

    fn start_scope(&mut self, scope: &ScopeSpans) {
        self.size += scope.encoded_len();
        self.resource_spans().scope_spans.push(scope.clone());
    }

    fn push(&mut self, span: Span) {
        self.size += encoded_size(&span);
        self.observations += 1;
        let scope_spans = self.resource_spans().scope_spans.last_mut();
        scope_spans.expect("a scope is started first").spans.push(span);
    }

    fn fits(&self, span: &Span) -> bool {
        self.size + encoded_size(span) <= MAX_REQUEST_BYTES
    }

    fn resource_spans(&mut self) -> &mut ResourceSpans {
        self.export.resource_spans.last_mut().expect("a request has a resource")
    }
}

/// Packs the spans, in order, into requests of at most `MAX_REQUEST_BYTES`.
fn requests(batch: Vec<ResourceSpans>) -> Vec<Request> {
    let mut requests = Vec::new();

    for ResourceSpans {
        resource,
        scope_spans,
        schema_url,
    } in batch
    {
        let resource = ResourceSpans {
            resource,
            scope_spans: Vec::new(),
            schema_url,
        };
        let mut request = Request::new(&resource);

        for ScopeSpans {
            scope,
            spans,
            schema_url,
        } in scope_spans
        {
            let scope = ScopeSpans {
                scope,
                spans: Vec::new(),
                schema_url,
            };
            let mut scope_started = false;

            for span in spans {
                if request.observations > 0 && !request.fits(&span) {
                    requests.push(mem::replace(&mut request, Request::new(&resource)));
                    scope_started = false;
                }
                if !scope_started {
                    request.start_scope(&scope);
                    scope_started = true;
                }
                request.push(span);
            }
        }

        if request.observations > 0 {
            requests.push(request);
        }
    }

    requests
}

/// A span's size inside its request: its encoding plus the field tag and length in front of it.
fn encoded_size(span: &Span) -> usize {
    let length = span.encoded_len();
    1 + prost::length_delimiter_len(length) + length
}
