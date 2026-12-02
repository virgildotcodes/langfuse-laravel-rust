use std::sync::atomic::{AtomicUsize, Ordering};

/// How many finished observations were exported to Langfuse since the last report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FlushReport {
    /// Observations Langfuse accepted.
    pub sent: usize,
    /// Observations that couldn't be delivered, such as when Langfuse was unreachable or answered
    /// with an error.
    pub failed: usize,
    /// Observations Langfuse received but rejected.
    pub rejected: usize,
}

/// The counts the exporter records as it goes, until they're taken as a report.
#[derive(Debug, Default)]
pub(crate) struct Tally {
    sent: AtomicUsize,
    failed: AtomicUsize,
    rejected: AtomicUsize,
}

impl Tally {
    pub(crate) fn sent(&self, observations: usize) {
        self.sent.fetch_add(observations, Ordering::Relaxed);
    }

    pub(crate) fn failed(&self, observations: usize) {
        self.failed.fetch_add(observations, Ordering::Relaxed);
    }

    pub(crate) fn rejected(&self, observations: usize) {
        self.rejected.fetch_add(observations, Ordering::Relaxed);
    }

    /// The counts since the last report, starting the next report from zero.
    pub(crate) fn take(&self) -> FlushReport {
        FlushReport {
            sent: self.sent.swap(0, Ordering::Relaxed),
            failed: self.failed.swap(0, Ordering::Relaxed),
            rejected: self.rejected.swap(0, Ordering::Relaxed),
        }
    }
}
