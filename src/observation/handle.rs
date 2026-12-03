use std::ops::Deref;

use super::builder::ObservationBuilder;
use super::state::{Ending, Observation};

/// An observation started with [`ObservationBuilder::start`], which stays open until
/// [`end`](Self::end) is called or the handle is dropped. It records the same details as the
/// [`Observation`] it dereferences to, and can be shared with and ended from other tasks.
#[derive(Debug)]
#[must_use = "an observation ends, as abandoned, when its handle is dropped"]
pub struct ObservationHandle<T = ()> {
    observation: Observation<T>,
}

impl<T> ObservationHandle<T> {
    pub(super) fn new(observation: Observation<T>) -> Self {
        Self { observation }
    }

    /// Ends the observation now and exports it. Only the first call ends it.
    pub fn end(&self) {
        self.observation.end(Ending::Finished);
    }

    /// Starts `child` as a child of this observation, whatever observation the current task runs
    /// inside, such as `handle.child(langfuse.tool("search"))`. Inside this observation's trace,
    /// it carries the trace attributes propagated where it starts, too.
    pub fn child<C>(&self, child: ObservationBuilder<'_, C>) -> ObservationHandle<C> {
        child.under(self.observation.child_scope()).start()
    }
}

impl<T> Deref for ObservationHandle<T> {
    type Target = Observation<T>;

    fn deref(&self) -> &Observation<T> {
        &self.observation
    }
}
