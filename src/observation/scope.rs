use std::future::Future;
use std::sync::Arc;

use opentelemetry::trace::{SpanId, TraceId};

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
