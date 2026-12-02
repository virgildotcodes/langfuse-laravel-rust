use std::future::Future;
use std::sync::Arc;

use opentelemetry::trace::{SpanContext, SpanId, TraceContextExt, TraceId};

use super::attributes::TraceAttributes;

tokio::task_local! {
    static CURRENT: Scope;
}

/// What new observations inherit while a future runs: the observation they nest under and the
/// trace attributes propagated to them.
///
/// It lives in a task-local rather than the ambient OTel context, which the host's log lines read
/// for their trace ids, or the Laravel context, whose clones share their values with the tasks
/// they're spawned into.
#[derive(Debug, Clone, Default)]
pub(crate) struct Scope {
    pub(crate) parent: Option<Parent>,
    pub(crate) attributes: Arc<TraceAttributes>,
}

/// The observation new observations nest under.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Parent {
    pub(crate) trace_id: TraceId,
    pub(crate) span_id: SpanId,
    /// Whether its trace is exported, which its top-level observation decided for the whole trace.
    pub(crate) sampled: bool,
}

impl Scope {
    /// The scope the current task is running inside, which is empty outside any observation.
    pub(crate) fn current() -> Self {
        CURRENT.try_with(Self::clone).unwrap_or_default()
    }

    /// Runs `future` with this scope as the current one.
    pub(crate) async fn enter<F: Future>(self, future: F) -> F::Output {
        CURRENT.scope(self, future).await
    }

    /// This scope with `attributes` propagated on top of the ones it already propagates.
    pub(crate) fn propagating(self, attributes: TraceAttributes) -> Self {
        Self {
            parent: self.parent,
            attributes: Arc::new(Arc::unwrap_or_clone(self.attributes).merge(attributes)),
        }
    }
}

/// `future` running inside the current scope wherever it's polled, such as a spawned task.
pub(crate) fn carry<F: Future>(future: F) -> impl Future<Output = F::Output> {
    Scope::current().enter(future)
}

/// The span the host application's own OpenTelemetry tracing is in, if any, which top-level
/// observations continue the trace of.
///
/// `tracing-opentelemetry` attaches every span it exports to the current OTel context while the
/// span is entered, so the context holds the nearest exported span, even inside `tracing` spans
/// its filter leaves out. The context is only read, so the host's own instrumentation never sees
/// an observation as its current span.
pub(crate) fn host_span() -> Option<SpanContext> {
    let context = opentelemetry::Context::current();
    if context.is_telemetry_suppressed() {
        return None;
    }
    let span = context.span().span_context().clone();
    span.is_valid().then_some(span)
}
