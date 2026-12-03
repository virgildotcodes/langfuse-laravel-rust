//! Langfuse's warnings, captured from every thread of the test binary.
//!
//! Exporting happens on threads of its own, which a subscriber scoped to a test's future can't
//! see, so one global subscriber records every warning. Tests run side by side, so they look for
//! a reason string only they produce.

use std::fmt;
use std::sync::{Mutex, OnceLock};

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::prelude::*;

static WARNINGS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

/// Starts recording Langfuse's warnings, if no earlier test in the binary already has.
pub fn capture() {
    WARNINGS.get_or_init(|| {
        tracing::subscriber::set_global_default(tracing_subscriber::registry().with(Capture))
            .expect("another subscriber was installed for the test binary");
        Mutex::default()
    });
}

/// Every warning Langfuse has logged since [`capture`] started.
pub fn warnings() -> Vec<String> {
    WARNINGS
        .get()
        .map(|warnings| warnings.lock().unwrap().clone())
        .unwrap_or_default()
}

struct Capture;

impl<S: Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let metadata = event.metadata();
        if metadata.target() != "langfuse" || *metadata.level() != Level::WARN {
            return;
        }
        let mut message = Message(String::new());
        event.record(&mut message);
        if let Some(warnings) = WARNINGS.get() {
            warnings.lock().unwrap().push(message.0);
        }
    }
}

struct Message(String);

impl Visit for Message {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        }
    }
}
