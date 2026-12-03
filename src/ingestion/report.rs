use std::sync::atomic::{AtomicUsize, Ordering};

/// What happened to the observations and scores sent to Langfuse since the last report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FlushReport {
    /// Finished observations.
    pub observations: Delivery,
    /// Scores.
    pub scores: Delivery,
}

/// How many items of one kind reached Langfuse.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Delivery {
    /// Items Langfuse accepted.
    pub sent: usize,
    /// Items that couldn't be delivered, such as when Langfuse was unreachable or answered with an
    /// error.
    pub failed: usize,
    /// Items Langfuse received but rejected.
    pub rejected: usize,
}

/// The counts a sender records as it goes, until they're taken for a report.
#[derive(Debug, Default)]
pub(crate) struct Tally {
    sent: AtomicUsize,
    failed: AtomicUsize,
    rejected: AtomicUsize,
}

impl Tally {
    pub(crate) fn sent(&self, items: usize) {
        self.sent.fetch_add(items, Ordering::Relaxed);
    }

    pub(crate) fn failed(&self, items: usize) {
        self.failed.fetch_add(items, Ordering::Relaxed);
    }

    pub(crate) fn rejected(&self, items: usize) {
        self.rejected.fetch_add(items, Ordering::Relaxed);
    }

    /// The counts since the last report, starting the next report from zero.
    pub(crate) fn take(&self) -> Delivery {
        Delivery {
            sent: self.sent.swap(0, Ordering::Relaxed),
            failed: self.failed.swap(0, Ordering::Relaxed),
            rejected: self.rejected.swap(0, Ordering::Relaxed),
        }
    }
}
