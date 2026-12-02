use std::borrow::Cow;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use opentelemetry::trace::{SpanContext, SpanId, SpanKind, Status, TraceFlags, TraceId, TraceState};
use opentelemetry::{InstrumentationScope, KeyValue};
use opentelemetry_sdk::trace::{IdGenerator, RandomIdGenerator, SpanData, SpanEvents, SpanLinks};
use serde::Serialize;
use serde_json::Value;

use super::kind::Kind;

/// An open observation, handed to the work it observes.
#[derive(Debug)]
pub struct Observation {
    state: Mutex<State>,
}

#[derive(Debug)]
struct State {
    kind: Kind,
    name: Cow<'static, str>,
    trace_id: TraceId,
    span_id: SpanId,
    parent: Option<SpanId>,
    start_time: SystemTime,
    input: Option<Value>,
    output: Option<Value>,
}

impl Observation {
    /// Starts an observation in a new trace, with the ids it's exported under.
    pub(crate) fn start(kind: Kind, name: Cow<'static, str>, input: Option<Value>) -> Self {
        let ids = RandomIdGenerator::default();

        Self {
            state: Mutex::new(State {
                kind,
                name,
                trace_id: ids.new_trace_id(),
                span_id: ids.new_span_id(),
                parent: None,
                start_time: SystemTime::now(),
                input,
                output: None,
            }),
        }
    }

    /// Records what the observed work produced, replacing any earlier output.
    pub fn output(&self, output: impl Serialize) {
        if let Some(output) = payload(output) {
            self.state().output = Some(output);
        }
    }

    /// Ends the observation now, as the span Langfuse receives.
    pub(crate) fn end(self) -> SpanData {
        let state = self.state.into_inner().unwrap_or_else(PoisonError::into_inner);

        let mut attributes = vec![KeyValue::new("langfuse.observation.type", state.kind.as_str())];
        if let Some(input) = state.input {
            attributes.push(KeyValue::new("langfuse.observation.input", input.to_string()));
        }
        if let Some(output) = state.output {
            attributes.push(KeyValue::new("langfuse.observation.output", output.to_string()));
        }

        SpanData {
            span_context: SpanContext::new(
                state.trace_id,
                state.span_id,
                TraceFlags::SAMPLED,
                false,
                TraceState::default(),
            ),
            parent_span_id: state.parent.unwrap_or(SpanId::INVALID),
            parent_span_is_remote: false,
            span_kind: SpanKind::Internal,
            name: state.name,
            start_time: state.start_time,
            end_time: SystemTime::now(),
            attributes,
            dropped_attributes_count: 0,
            events: SpanEvents::default(),
            links: SpanLinks::default(),
            status: Status::Unset,
            instrumentation_scope: InstrumentationScope::builder("langfuse-sdk")
                .with_version(env!("CARGO_PKG_VERSION"))
                .build(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `value` as JSON, or `None` with a warning when it can't be represented as JSON.
pub(crate) fn payload(value: impl Serialize) -> Option<Value> {
    serde_json::to_value(value)
        .inspect_err(|error| tracing::warn!(target: "langfuse", "an observation payload isn't valid JSON: {error}"))
        .ok()
}
