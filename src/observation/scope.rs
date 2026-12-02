use std::future::Future;

use opentelemetry::trace::{SpanId, TraceId};

tokio::task_local! {
    static CURRENT: Scope;
}

/// The observation that new observations nest under while a future runs inside it.
///
/// It lives in a task-local rather than the ambient OTel context, which the host's log lines read
/// for their trace ids, or the Laravel context, whose clones share their values with the tasks
/// they're spawned into.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Scope {
    pub(crate) trace_id: TraceId,
    pub(crate) span_id: SpanId,
}

impl Scope {
    /// The scope of the observation the current task is running inside, if any.
    pub(crate) fn current() -> Option<Self> {
        CURRENT.try_with(|scope| *scope).ok()
    }

    /// Runs `future` with this scope as the current one.
    pub(crate) async fn enter<F: Future>(self, future: F) -> F::Output {
        CURRENT.scope(self, future).await
    }
}

/// `future` running inside the current scope wherever it's polled, such as a spawned task.
pub(crate) fn carry<F: Future>(future: F) -> impl Future<Output = F::Output> {
    let scope = Scope::current();

    async move {
        match scope {
            Some(scope) => scope.enter(future).await,
            None => future.await,
        }
    }
}
