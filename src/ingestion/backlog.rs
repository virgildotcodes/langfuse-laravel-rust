use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// How many items of one kind wait to be sent, up to a capacity, so a Langfuse outage can't make
/// them pile up without bound.
#[derive(Debug)]
pub(crate) struct Backlog {
    what: &'static str,
    capacity: usize,
    waiting: AtomicUsize,
    /// Whether items are being dropped, so only the first drop of a run is logged.
    dropping: AtomicBool,
}

impl Backlog {
    /// A backlog of at most `capacity` items, called `what` in its warning.
    pub(crate) fn new(what: &'static str, capacity: usize) -> Self {
        Self {
            what,
            capacity,
            waiting: AtomicUsize::new(0),
            dropping: AtomicBool::new(false),
        }
    }

    /// Counts one more waiting item, or returns `false`, with a warning, when the backlog is full
    /// and the item must be dropped.
    pub(crate) fn admit(&self) -> bool {
        let admitted = self
            .waiting
            .try_update(Ordering::AcqRel, Ordering::Acquire, |waiting| {
                (waiting < self.capacity).then_some(waiting + 1)
            })
            .is_ok();

        if admitted {
            self.dropping.store(false, Ordering::Relaxed);
        } else if !self.dropping.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                target: "langfuse",
                "{} {} are waiting to be sent to Langfuse, so new ones are dropped until there's room",
                self.capacity,
                self.what
            );
        }
        admitted
    }

    /// Stops counting `items` that are no longer waiting, such as when they're being sent.
    pub(crate) fn release(&self, items: usize) {
        self.waiting.fetch_sub(items, Ordering::AcqRel);
    }
}
