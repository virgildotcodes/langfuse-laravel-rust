use std::future::Future;
use std::sync::Arc;

use opentelemetry::trace::{SpanContext, SpanId, TraceContextExt, TraceId};
use serde::{Deserialize, Serialize};

use super::attributes::TraceAttributes;
use crate::experiment::ExperimentContext;

tokio::task_local! {
    static CURRENT: Scope;
}

/// What new observations inherit while a future runs: the observation they nest under, the
/// trace attributes propagated to them and the experiment item they belong to.
///
/// It lives in a task-local rather than the ambient OTel context, which the host's log lines read
/// for their trace ids, or the Laravel context, whose clones share their values with the tasks
/// they're spawned into.
#[derive(Debug, Clone, Default)]
pub(crate) struct Scope {
    pub(crate) parent: Option<Parent>,
    pub(crate) attributes: Arc<TraceAttributes>,
    pub(crate) experiment: Option<Arc<ExperimentContext>>,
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

    /// This scope with the attributes the current task's scope propagates on top, when the current
    /// task runs in the same trace, such as inside a `propagate` block entered after this scope's
    /// observation opened. Its parent stays the same.
    pub(crate) fn with_current_propagation(self) -> Self {
        let current = Self::current();
        match (self.parent, current.parent) {
            (Some(own), Some(theirs)) if own.trace_id == theirs.trace_id => {
                self.propagating(Arc::unwrap_or_clone(current.attributes))
            }
            _ => self,
        }
    }

    /// This scope with `attributes` propagated on top of the ones it already propagates.
    pub(crate) fn propagating(self, attributes: TraceAttributes) -> Self {
        Self {
            attributes: Arc::new(Arc::unwrap_or_clone(self.attributes).merge(attributes)),
            ..self
        }
    }

    /// This scope as part of the experiment item `experiment`.
    pub(crate) fn in_experiment(self, experiment: Arc<ExperimentContext>) -> Self {
        Self {
            experiment: Some(experiment),
            ..self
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

/// The current observation's place in its trace, to continue the trace elsewhere, such as in a
/// queued job, with [`ObservationBuilder::continue_from`](crate::ObservationBuilder::continue_from).
///
/// It holds the trace and observation ids, whether the trace is exported, the trace attributes
/// propagated to the observation and the experiment item it belongs to, if any. The request-wide
/// ones set with [`Langfuse::identify`](crate::Langfuse::identify) and its siblings travel with
/// queued jobs by themselves.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceCarrier {
    trace_id: String,
    parent_span_id: String,
    sampled: bool,
    #[serde(default)]
    attributes: TraceAttributes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    experiment: Option<ExperimentContext>,
}

impl TraceCarrier {
    /// The carrier of the observation the current task runs inside, if any.
    pub(crate) fn current() -> Option<Self> {
        let scope = Scope::current();
        let parent = scope.parent?;
        Some(Self {
            trace_id: parent.trace_id.to_string(),
            parent_span_id: parent.span_id.to_string(),
            sampled: parent.sampled,
            attributes: Arc::unwrap_or_clone(scope.attributes),
            experiment: scope.experiment.map(Arc::unwrap_or_clone),
        })
    }

    /// The scope of the observation it was captured in, or `None`, with a warning, when its ids
    /// aren't valid, so a corrupted carrier never fails the work it's passed to.
    pub(crate) fn scope(&self) -> Option<Scope> {
        let trace_id = TraceId::from_hex(&self.trace_id).unwrap_or(TraceId::INVALID);
        let span_id = SpanId::from_hex(&self.parent_span_id).unwrap_or(SpanId::INVALID);
        if trace_id == TraceId::INVALID || span_id == SpanId::INVALID {
            tracing::warn!(target: "langfuse", "a trace carrier has invalid ids, so it's ignored");
            return None;
        }

        Some(Scope {
            parent: Some(Parent {
                trace_id,
                span_id,
                sampled: self.sampled,
            }),
            attributes: Arc::new(self.attributes.clone()),
            experiment: self.experiment.clone().map(Arc::new),
        })
    }
}
