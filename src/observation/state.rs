use std::borrow::Cow;
use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use laravel::time::Timestamp;
use opentelemetry::trace::{SpanContext, SpanId, SpanKind, Status, TraceFlags, TraceId, TraceState};
use opentelemetry::{InstrumentationScope, KeyValue};
use opentelemetry_sdk::trace::{IdGenerator, RandomIdGenerator, SpanData, SpanEvents, SpanLinks};
use serde::Serialize;
use serde_json::{Map, Value};

use super::kind::{Generation, Kind};
use super::scope::Scope;
use crate::ingestion::Ingestion;

/// An open observation, handed to the work it observes.
///
/// `T` is [`Generation`] for generations and embeddings, which can also record model details.
#[derive(Debug)]
pub struct Observation<T = ()> {
    state: Mutex<State>,
    ingestion: Option<Arc<Ingestion>>,
    marker: PhantomData<T>,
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
    model: Model,
}

/// What a generation or embedding records about the model it calls.
#[derive(Debug, Default)]
pub(crate) struct Model {
    pub(crate) name: Option<String>,
    parameters: Option<Map<String, Value>>,
    usage: Option<BTreeMap<String, u64>>,
    cost: Option<BTreeMap<String, f64>>,
    completion_start_time: Option<SystemTime>,
}

impl Model {
    fn attributes(self) -> impl Iterator<Item = KeyValue> {
        [
            self.name
                .map(|name| KeyValue::new("langfuse.observation.model.name", name)),
            self.parameters.map(|parameters| {
                KeyValue::new(
                    "langfuse.observation.model.parameters",
                    Value::Object(parameters).to_string(),
                )
            }),
            self.usage
                .map(|usage| KeyValue::new("langfuse.observation.usage_details", details(usage))),
            self.cost
                .map(|cost| KeyValue::new("langfuse.observation.cost_details", details(cost))),
            self.completion_start_time
                .and_then(iso_8601)
                .map(|time| KeyValue::new("langfuse.observation.completion_start_time", time)),
        ]
        .into_iter()
        .flatten()
    }

    pub(crate) fn set_parameters(&mut self, parameters: impl Serialize) {
        match payload(parameters) {
            Some(Value::Object(parameters)) => self.parameters = Some(parameters),
            Some(_) => tracing::warn!(target: "langfuse", "model parameters must be a JSON object"),
            None => {}
        }
    }
}

impl<T> Observation<T> {
    /// Starts an observation under `parent`, or in a new trace, with the ids it's exported under.
    /// Without `ingestion` nothing it records is exported.
    pub(crate) fn start(
        ingestion: Option<Arc<Ingestion>>,
        parent: Option<Scope>,
        kind: Kind,
        name: Cow<'static, str>,
        input: Option<Value>,
        model: Model,
    ) -> Self {
        Self {
            state: Mutex::new(State::new(parent, kind, name, input, model)),
            ingestion,
            marker: PhantomData,
        }
    }

    /// Records what the observed work produced, replacing any earlier output.
    pub fn output(&self, output: impl Serialize) {
        if let Some(output) = payload(output) {
            self.state().output = Some(output);
        }
    }

    /// Records that something happened, such as a cache miss, as a child of this observation.
    pub fn event(&self, name: impl Into<Cow<'static, str>>, input: impl Serialize) {
        if let Some(ingestion) = &self.ingestion {
            event(ingestion, Some(self.scope()), name.into(), input);
        }
    }

    /// The scope observations started inside this one nest under.
    pub(crate) fn scope(&self) -> Scope {
        let state = self.state();
        Scope {
            trace_id: state.trace_id,
            span_id: state.span_id,
        }
    }

    /// Ends the observation now and exports it.
    pub(crate) fn end(self) {
        let state = self.state.into_inner().unwrap_or_else(PoisonError::into_inner);
        if let Some(ingestion) = self.ingestion {
            ingestion.export(state.into_span(SystemTime::now()));
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    fn new(parent: Option<Scope>, kind: Kind, name: Cow<'static, str>, input: Option<Value>, model: Model) -> Self {
        let ids = RandomIdGenerator::default();

        Self {
            kind,
            name,
            trace_id: parent.map_or_else(|| ids.new_trace_id(), |parent| parent.trace_id),
            span_id: ids.new_span_id(),
            parent: parent.map(|parent| parent.span_id),
            start_time: SystemTime::now(),
            input,
            output: None,
            model,
        }
    }

    /// The span Langfuse receives for the observation, ended at `end_time`.
    fn into_span(self, end_time: SystemTime) -> SpanData {
        let mut attributes = vec![KeyValue::new("langfuse.observation.type", self.kind.as_str())];
        if let Some(input) = self.input {
            attributes.push(KeyValue::new("langfuse.observation.input", input.to_string()));
        }
        if let Some(output) = self.output {
            attributes.push(KeyValue::new("langfuse.observation.output", output.to_string()));
        }
        attributes.extend(self.model.attributes());

        SpanData {
            span_context: SpanContext::new(
                self.trace_id,
                self.span_id,
                TraceFlags::SAMPLED,
                false,
                TraceState::default(),
            ),
            parent_span_id: self.parent.unwrap_or(SpanId::INVALID),
            parent_span_is_remote: false,
            span_kind: SpanKind::Internal,
            name: self.name,
            start_time: self.start_time,
            end_time,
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
}

/// Exports an event, which happens at one instant, under `parent` or in a new trace.
pub(crate) fn event(ingestion: &Ingestion, parent: Option<Scope>, name: Cow<'static, str>, input: impl Serialize) {
    let event = State::new(parent, Kind::Event, name, payload(input), Model::default());
    let time = event.start_time;
    ingestion.export(event.into_span(time));
}

impl Observation<Generation> {
    /// Records the model that answered, replacing the one the generation started with.
    pub fn model(&self, name: impl Into<String>) {
        self.state().model.name = Some(name.into());
    }

    /// Records the parameters the model was called with, such as `json!({"temperature": 0.2})`.
    /// They must serialize to a JSON object.
    pub fn model_parameters(&self, parameters: impl Serialize) {
        self.state().model.set_parameters(parameters);
    }

    /// Records the units the call used under Langfuse's usage keys, such as
    /// `[("input", 120), ("output", 30)]`, replacing any earlier usage. Keys are sent unchanged,
    /// so pass non-overlapping buckets (`input` excluding `input_cached_tokens`) as Langfuse's
    /// pricing expects.
    pub fn usage<K: Into<String>>(&self, usage: impl IntoIterator<Item = (K, u64)>) {
        self.state().model.usage = Some(usage.into_iter().map(|(key, units)| (key.into(), units)).collect());
    }

    /// Records what the call cost, in USD, per usage key, replacing any earlier cost. Without it
    /// Langfuse infers the cost from the model and usage.
    pub fn cost<K: Into<String>>(&self, cost: impl IntoIterator<Item = (K, f64)>) {
        self.state().model.cost = Some(cost.into_iter().map(|(key, amount)| (key.into(), amount)).collect());
    }

    /// Records when the model started returning its answer, such as the first streamed chunk.
    pub fn completion_start_time(&self, time: SystemTime) {
        self.state().model.completion_start_time = Some(time);
    }
}

/// `pairs` as a JSON object, keys in order.
fn details<V: Into<Value>>(pairs: BTreeMap<String, V>) -> String {
    Value::from_iter(pairs).to_string()
}

/// `time` in the format of JavaScript's `Date.toISOString()`, which Langfuse parses.
fn iso_8601(time: SystemTime) -> Option<String> {
    Timestamp::try_from(time)
        .inspect_err(|error| tracing::warn!(target: "langfuse", "a completion start time is out of range: {error}"))
        .ok()
        .map(|time| format!("{time:.3}"))
}

/// `value` as JSON, or `None` with a warning when it can't be represented as JSON.
pub(crate) fn payload(value: impl Serialize) -> Option<Value> {
    serde_json::to_value(value)
        .inspect_err(|error| tracing::warn!(target: "langfuse", "an observation payload isn't valid JSON: {error}"))
        .ok()
}
