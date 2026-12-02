use std::borrow::Cow;
use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use laravel::time::Timestamp;
use opentelemetry::trace::{SpanContext, SpanId, SpanKind, Status, TraceFlags, TraceState};
use opentelemetry::{InstrumentationScope, KeyValue};
use opentelemetry_sdk::trace::{IdGenerator, RandomIdGenerator, SpanData, SpanEvents, SpanLinks};
use serde::Serialize;
use serde_json::{Map, Value};

use super::attributes::{TraceAttributes, metadata_value, request_wide};
use super::kind::{Generation, Kind};
use super::scope::{Parent, Scope, host_span};
use crate::ingestion::Ingestion;

/// An open observation, handed to the work it observes.
///
/// `T` is [`Generation`] for generations and embeddings, which can also record model details.
#[derive(Debug)]
pub struct Observation<T = ()> {
    scope: Scope,
    /// `None` once the observation has ended.
    state: Mutex<Option<State>>,
    ingestion: Option<Arc<Ingestion>>,
    /// The status message it ends with as a warning when dropped while still open.
    abandoned: &'static str,
    marker: PhantomData<T>,
}

#[derive(Debug)]
struct State {
    details: Details,
    ids: Parent,
    parent: Option<SpanId>,
    /// Whether it's top-level: the start of the application's work in its trace.
    app_root: bool,
    start_time: SystemTime,
    output: Option<Value>,
}

/// What an observation records from its start, such as its builder's settings.
#[derive(Debug)]
pub(crate) struct Details {
    pub(crate) kind: Kind,
    pub(crate) name: Cow<'static, str>,
    pub(crate) input: Option<Value>,
    pub(crate) model: Model,
    /// Observation metadata, encoded for export.
    pub(crate) metadata: BTreeMap<String, String>,
    /// The trace attributes set on this observation, which win over inherited ones.
    pub(crate) trace: TraceAttributes,
    /// Whether it starts a new trace, rather than continue the host application's, when it's
    /// top-level.
    pub(crate) detached: bool,
}

impl Details {
    pub(crate) fn new(kind: Kind, name: Cow<'static, str>) -> Self {
        Self {
            kind,
            name,
            input: None,
            model: Model::default(),
            metadata: BTreeMap::new(),
            trace: TraceAttributes::default(),
            detached: false,
        }
    }

    pub(crate) fn add_metadata(&mut self, key: String, value: impl Serialize) {
        if let Some(value) = metadata_value(value) {
            self.metadata.insert(key, value);
        }
    }

    pub(crate) fn add_trace_attributes(&mut self, attributes: TraceAttributes) {
        self.trace = std::mem::take(&mut self.trace).merge(attributes);
    }
}

/// How an observation ended.
#[derive(Debug)]
pub(crate) enum Ending {
    /// Its work finished.
    Finished,
    /// Its work failed with this error.
    Failed(String),
    /// It was dropped before its work finished, for this reason.
    Abandoned(&'static str),
}

impl Ending {
    /// The `langfuse.observation.level` and `.status_message` attributes and the OTel status.
    fn attributes_and_status(self) -> (Vec<KeyValue>, Status) {
        let marked = |level: &'static str, message: String| {
            vec![
                KeyValue::new("langfuse.observation.level", level),
                KeyValue::new("langfuse.observation.status_message", message),
            ]
        };

        match self {
            Self::Finished => (Vec::new(), Status::Unset),
            Self::Failed(message) => (marked("ERROR", message.clone()), Status::error(message)),
            Self::Abandoned(message) => (marked("WARNING", message.into()), Status::Unset),
        }
    }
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
    /// Starts an observation in `parent`'s scope, or in a new trace outside any observation, with
    /// the ids it's exported under. Without `ingestion` nothing it records is exported. Dropped
    /// while open, it ends as a warning with the status message `abandoned`.
    pub(crate) fn start(
        ingestion: Option<Arc<Ingestion>>,
        parent: Scope,
        details: Details,
        abandoned: &'static str,
    ) -> Self {
        let (state, scope) = State::new(parent, details);

        Self {
            scope,
            state: Mutex::new(Some(state)),
            ingestion,
            abandoned,
            marker: PhantomData,
        }
    }

    /// Records what the observed work produced, replacing any earlier output.
    pub fn output(&self, output: impl Serialize) {
        if let Some(output) = payload(output) {
            self.update(|state| state.output = Some(output));
        }
    }

    /// Adds a metadata value, replacing any earlier one for `key`. Strings are sent as they are
    /// and other values as JSON.
    pub fn metadata(&self, key: impl Into<String>, value: impl Serialize) {
        let key = key.into();
        self.update(|state| state.details.add_metadata(key, value));
    }

    /// Sets trace attributes on this observation only, on top of the propagated ones and any set
    /// earlier. Unlike propagated values, they aren't limited to 200 characters.
    pub fn trace_attributes(&self, attributes: TraceAttributes) {
        self.update(|state| state.details.add_trace_attributes(attributes));
    }

    /// Records that something happened, such as a cache miss, as a child of this observation.
    pub fn event(&self, name: impl Into<Cow<'static, str>>, input: impl Serialize) {
        if let Some(ingestion) = &self.ingestion {
            event(ingestion, self.scope(), Details::new(Kind::Event, name.into()), input);
        }
    }

    /// The scope observations started inside this one nest under.
    pub(crate) fn scope(&self) -> Scope {
        self.scope.clone()
    }

    /// Ends the observation now and exports it, unless it has already ended.
    pub(crate) fn end(&self, ending: Ending) {
        let Some(state) = self.state().take() else {
            return;
        };
        if let Some(ingestion) = &self.ingestion {
            ingestion.export(state.into_span(SystemTime::now(), ending));
        }
    }

    /// Changes the open observation; once it has ended, changes are ignored.
    fn update(&self, change: impl FnOnce(&mut State)) {
        if let Some(state) = self.state().as_mut() {
            change(state);
        }
    }

    fn state(&self) -> MutexGuard<'_, Option<State>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<T> Drop for Observation<T> {
    fn drop(&mut self) {
        self.end(Ending::Abandoned(self.abandoned));
    }
}

impl State {
    /// The state of an observation starting in `parent`'s scope, and the scope of the observations
    /// nested under it, which inherit the trace attributes `parent` propagates.
    ///
    /// Outside any observation it's top-level: it continues the trace of the host application's
    /// current span, named after the observation unless a trace name is set, or, without a host
    /// span or when detached, starts a new trace. The observations nested under it inherit the
    /// trace name and host trace id it defaults to, below the propagated attributes.
    fn new(parent: Scope, mut details: Details) -> (Self, Scope) {
        let generator = RandomIdGenerator::default();
        let (trace_id, parent_span_id, defaults) = match parent.parent {
            Some(parent) => (parent.trace_id, Some(parent.span_id), TraceAttributes::new()),
            None => match host_span() {
                Some(host) if !details.detached => (
                    host.trace_id(),
                    Some(host.span_id()),
                    TraceAttributes::new().trace_name(details.trace.trace_name_or(&details.name)),
                ),
                Some(host) => (
                    generator.new_trace_id(),
                    None,
                    TraceAttributes::new().metadata("laravel_trace_id", host.trace_id().to_string()),
                ),
                None => (generator.new_trace_id(), None, TraceAttributes::new()),
            },
        };
        let ids = Parent {
            trace_id,
            span_id: generator.new_span_id(),
        };
        let inherited = defaults
            .clone()
            .merge(request_wide())
            .merge(TraceAttributes::clone(&parent.attributes));
        details.trace = inherited.merge(details.trace);
        let attributes = match parent.parent {
            Some(_) => parent.attributes,
            None => Arc::new(defaults.merge(Arc::unwrap_or_clone(parent.attributes))),
        };

        let state = Self {
            details,
            ids,
            parent: parent_span_id,
            app_root: parent.parent.is_none(),
            start_time: SystemTime::now(),
            output: None,
        };
        let scope = Scope {
            parent: Some(ids),
            attributes,
        };
        (state, scope)
    }

    /// The span Langfuse receives for the observation, ended at `end_time` as `ending` says.
    fn into_span(self, end_time: SystemTime, ending: Ending) -> SpanData {
        let details = self.details;
        let mut attributes = vec![KeyValue::new("langfuse.observation.type", details.kind.as_str())];
        if self.app_root {
            attributes.push(KeyValue::new("langfuse.internal.is_app_root", true));
        }
        if let Some(input) = details.input {
            attributes.push(KeyValue::new("langfuse.observation.input", input.to_string()));
        }
        if let Some(output) = self.output {
            attributes.push(KeyValue::new("langfuse.observation.output", output.to_string()));
        }
        attributes.extend(details.model.attributes());
        let (ending, status) = ending.attributes_and_status();
        attributes.extend(ending);
        attributes.extend(details.trace.into_key_values());
        attributes.extend(
            details
                .metadata
                .into_iter()
                .map(|(key, value)| KeyValue::new(format!("langfuse.observation.metadata.{key}"), value)),
        );

        SpanData {
            span_context: SpanContext::new(
                self.ids.trace_id,
                self.ids.span_id,
                TraceFlags::SAMPLED,
                false,
                TraceState::default(),
            ),
            parent_span_id: self.parent.unwrap_or(SpanId::INVALID),
            parent_span_is_remote: false,
            span_kind: SpanKind::Internal,
            name: details.name,
            start_time: self.start_time,
            end_time,
            attributes,
            dropped_attributes_count: 0,
            events: SpanEvents::default(),
            links: SpanLinks::default(),
            status,
            instrumentation_scope: InstrumentationScope::builder("langfuse-sdk")
                .with_version(env!("CARGO_PKG_VERSION"))
                .build(),
        }
    }
}

/// Exports an event, which happens at one instant, in `parent`'s scope.
pub(crate) fn event(ingestion: &Ingestion, parent: Scope, mut details: Details, input: impl Serialize) {
    details.input = payload(input);
    let (event, _) = State::new(parent, details);
    let time = event.start_time;
    ingestion.export(event.into_span(time, Ending::Finished));
}

impl Observation<Generation> {
    /// Records the model that answered, replacing the one the generation started with.
    pub fn model(&self, name: impl Into<String>) {
        let name = name.into();
        self.update(|state| state.details.model.name = Some(name));
    }

    /// Records the parameters the model was called with, such as `json!({"temperature": 0.2})`.
    /// They must serialize to a JSON object.
    pub fn model_parameters(&self, parameters: impl Serialize) {
        self.update(|state| state.details.model.set_parameters(parameters));
    }

    /// Records the units the call used under Langfuse's usage keys, such as
    /// `[("input", 120), ("output", 30)]`, replacing any earlier usage. Keys are sent unchanged,
    /// so pass non-overlapping buckets (`input` excluding `input_cached_tokens`) as Langfuse's
    /// pricing expects.
    pub fn usage<K: Into<String>>(&self, usage: impl IntoIterator<Item = (K, u64)>) {
        let usage = usage.into_iter().map(|(key, units)| (key.into(), units)).collect();
        self.update(|state| state.details.model.usage = Some(usage));
    }

    /// Records what the call cost, in USD, per usage key, replacing any earlier cost. Without it
    /// Langfuse infers the cost from the model and usage.
    pub fn cost<K: Into<String>>(&self, cost: impl IntoIterator<Item = (K, f64)>) {
        let cost = cost.into_iter().map(|(key, amount)| (key.into(), amount)).collect();
        self.update(|state| state.details.model.cost = Some(cost));
    }

    /// Records when the model started returning its answer, such as the first streamed chunk.
    pub fn completion_start_time(&self, time: SystemTime) {
        self.update(|state| state.details.model.completion_start_time = Some(time));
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
