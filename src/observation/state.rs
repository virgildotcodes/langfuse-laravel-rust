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

use super::attributes::{TraceAttributes, metadata_attributes, request_wide};
use super::kind::{Generation, Kind};
use super::scope::{Parent, Scope, host_span};
use crate::experiment::{ExperimentContext, ItemRecord};
use crate::ingestion::Ingestion;
use crate::mask::Mask;
use crate::prompts::Prompt;
use crate::score::Score;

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
    pub(crate) metadata: BTreeMap<String, Value>,
    /// The trace attributes set on this observation, which win over inherited ones.
    pub(crate) trace: TraceAttributes,
    /// Whether it starts a new trace, rather than continue the host application's, when it's
    /// top-level.
    pub(crate) detached: bool,
    /// The share of traces exported, which decides whether its trace is exported when it's
    /// top-level. Nested observations follow their trace's decision.
    pub(crate) sample_rate: f64,
    /// The experiment item it belongs to, which it starts and passes on, or otherwise inherits.
    pub(crate) experiment: Option<Arc<ExperimentContext>>,
    /// What it records about its experiment item as the item's run or task observation.
    pub(crate) item: Option<Arc<ItemRecord>>,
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
            sample_rate: 1.0,
            experiment: None,
            item: None,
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
    pub(crate) parameters: Option<Map<String, Value>>,
    usage: Option<BTreeMap<String, u64>>,
    cost: Option<BTreeMap<String, f64>>,
    completion_start_time: Option<SystemTime>,
    /// The name and version of the prompt it used.
    prompt: Option<(String, u32)>,
}

impl Model {
    fn attributes(self) -> impl Iterator<Item = KeyValue> {
        let (prompt_name, prompt_version) = self.prompt.unzip();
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
            prompt_name.map(|name| KeyValue::new("langfuse.observation.prompt.name", name)),
            prompt_version.map(|version| KeyValue::new("langfuse.observation.prompt.version", i64::from(version))),
        ]
        .into_iter()
        .flatten()
    }

    pub(crate) fn link_prompt(&mut self, prompt: &Prompt) {
        if prompt.is_fallback() {
            tracing::debug!(target: "langfuse", "the fallback for the prompt `{}` isn't linked", prompt.name());
            return;
        }
        self.prompt = Some((prompt.name().to_owned(), prompt.version()));
    }
}

impl<T> Observation<T> {
    /// Starts an observation in `parent`'s scope, or in a new trace outside any observation, with
    /// the ids it's exported under. It's exported to `ingestion`, which is only asked for when its
    /// trace is sampled; without one nothing it records is exported. Dropped while open, it ends
    /// as a warning with the status message `abandoned`.
    pub(crate) fn start(
        ingestion: impl FnOnce() -> Option<Arc<Ingestion>>,
        parent: Scope,
        details: Details,
        abandoned: &'static str,
    ) -> Self {
        let (state, scope) = State::new(parent, details);
        let ingestion = state.ids.sampled.then(ingestion).flatten();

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
        if let Some(value) = payload(value) {
            let key = key.into();
            self.update(|state| {
                state.details.metadata.insert(key, value);
            });
        }
    }

    /// Sets trace attributes on this observation only, on top of the propagated ones and any set
    /// earlier. Unlike propagated values, they aren't limited to 200 characters.
    pub fn trace_attributes(&self, attributes: TraceAttributes) {
        self.update(|state| state.details.add_trace_attributes(attributes));
    }

    /// Records this observation as part of `experiment`, in place of the item it started in, such
    /// as once the item's task observation is known. Observations already nested under it keep
    /// the item they started in.
    pub(crate) fn set_experiment(&self, experiment: Arc<ExperimentContext>) {
        self.update(|state| state.details.experiment = Some(experiment));
    }

    /// The hex id of the trace this observation belongs to.
    pub fn trace_id(&self) -> String {
        self.ids().trace_id.to_string()
    }

    /// The observation's hex id.
    pub fn id(&self) -> String {
        self.ids().span_id.to_string()
    }

    /// Sends `score`, such as an evaluator's grade, as a score of this observation. It's dropped
    /// when the trace isn't exported, such as when it's sampled out.
    pub fn score(&self, score: Score) {
        self.send_score(score.observation(self.trace_id(), self.id()));
    }

    /// Sends `score`, such as a user's feedback, as a score of this observation's trace, like
    /// [`score`](Self::score).
    pub fn score_trace(&self, score: Score) {
        self.send_score(score.trace(self.trace_id()));
    }

    fn send_score(&self, score: Score) {
        if let (Some(score), Some(ingestion)) = (score.validated(), &self.ingestion) {
            score.queue(ingestion);
        }
    }

    /// Records that something happened, such as a cache miss, as a child of this observation.
    /// Inside this observation's trace, it carries the trace attributes propagated where it's
    /// recorded, too.
    pub fn event(&self, name: impl Into<Cow<'static, str>>, input: impl Serialize) {
        event(
            || self.ingestion.clone(),
            self.child_scope(),
            Details::new(Kind::Event, name.into()),
            input,
        );
    }

    /// The scope observations started inside this one nest under.
    pub(crate) fn scope(&self) -> Scope {
        self.scope.clone()
    }

    /// The scope an observation started now as this one's child nests in: this observation's,
    /// with the attributes propagated where the current task runs in its trace.
    pub(crate) fn child_scope(&self) -> Scope {
        self.scope().with_current_propagation()
    }

    fn ids(&self) -> Parent {
        self.scope.parent.expect("an observation is the parent of its scope")
    }

    /// Ends the observation now and exports it, unless it has already ended.
    pub(crate) fn end(&self, ending: Ending) {
        let Some(state) = self.state().take() else {
            return;
        };
        if let Some(ingestion) = &self.ingestion {
            ingestion.export(state.into_span(SystemTime::now(), ending, ingestion.mask()));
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
    /// span or when detached, starts a new trace. Either way it decides whether the trace is
    /// exported, whatever the host decided for its own spans. The observations nested under it
    /// inherit the trace name and host trace id it defaults to, below the propagated attributes.
    ///
    /// An observation in an experiment item doesn't carry the request-wide trace attributes, as
    /// the item belongs to the experiment rather than the request that runs it.
    fn new(parent: Scope, mut details: Details) -> (Self, Scope) {
        details.experiment = details.experiment.take().or(parent.experiment);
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
        let sampled = parent
            .parent
            .map_or_else(|| is_sampled(trace_id, details.sample_rate), |parent| parent.sampled);
        let ids = Parent {
            trace_id,
            span_id: generator.new_span_id(),
            sampled,
        };
        let request_wide = match details.experiment {
            Some(_) => TraceAttributes::new(),
            None => request_wide(),
        };
        let inherited = defaults
            .clone()
            .merge(request_wide)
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
            experiment: state.details.experiment.clone(),
        };
        (state, scope)
    }

    /// The span Langfuse receives for the observation, ended at `end_time` as `ending` says, with
    /// its payloads rewritten by `mask`.
    fn into_span(self, end_time: SystemTime, ending: Ending, mask: &Mask) -> SpanData {
        let details = self.details;
        let mut attributes = vec![KeyValue::new("langfuse.observation.type", details.kind.as_str())];
        if self.app_root {
            attributes.push(KeyValue::new("langfuse.internal.is_app_root", true));
        }
        if let Some(input) = details.input {
            attributes.push(KeyValue::new(
                "langfuse.observation.input",
                mask.apply(input).to_string(),
            ));
        }
        if let Some(output) = self.output {
            attributes.push(KeyValue::new(
                "langfuse.observation.output",
                mask.apply(output).to_string(),
            ));
        }
        attributes.extend(details.model.attributes());
        let (ending, status) = ending.attributes_and_status();
        attributes.extend(ending);
        attributes.extend(details.trace.into_key_values(mask));
        if let Some(experiment) = details.experiment {
            attributes.extend(Arc::unwrap_or_clone(experiment).into_key_values(mask));
        }
        if let Some(item) = details.item {
            attributes.extend(item.key_values(mask));
        }
        attributes.extend(metadata_attributes(
            "langfuse.observation.metadata",
            details.metadata,
            mask,
        ));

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

/// Exports an event, which happens at one instant, in `parent`'s scope to `ingestion`, which is
/// only asked for when its trace is sampled.
pub(crate) fn event(
    ingestion: impl FnOnce() -> Option<Arc<Ingestion>>,
    parent: Scope,
    mut details: Details,
    input: impl Serialize,
) {
    details.input = payload(input);
    let (event, _) = State::new(parent, details);
    if let Some(ingestion) = event.ids.sampled.then(ingestion).flatten() {
        let time = event.start_time;
        ingestion.export(event.into_span(time, Ending::Finished, ingestion.mask()));
    }
}

/// Whether a trace is exported at `rate`, decided from its id as OTel's `TraceIdRatioBased`
/// sampler decides, so every process that samples the trace by its id makes the same decision.
pub(crate) fn is_sampled(trace_id: TraceId, rate: f64) -> bool {
    if rate >= 1.0 {
        return true;
    }
    let low_bits = u128::from_be_bytes(trace_id.to_bytes()) as u64;
    let bound = (rate.max(0.0) * (1_u64 << 63) as f64) as u64;
    (low_bits >> 1) < bound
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
        if let Some(parameters) = model_parameters(parameters) {
            self.update(|state| state.details.model.parameters = Some(parameters));
        }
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

    /// Links the generation to the prompt version it used, replacing any earlier link. Langfuse
    /// keeps the link only for generations: an embedding sends it, but Langfuse doesn't link it.
    /// A [fallback](Prompt::is_fallback) isn't linked, as it has no version in Langfuse.
    pub fn prompt(&self, prompt: &Prompt) {
        self.update(|state| state.details.model.link_prompt(prompt));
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

/// `parameters` as the JSON object model parameters must be, or `None` with a warning.
pub(crate) fn model_parameters(parameters: impl Serialize) -> Option<Map<String, Value>> {
    match payload(parameters)? {
        Value::Object(parameters) => Some(parameters),
        _ => {
            tracing::warn!(target: "langfuse", "model parameters must be a JSON object");
            None
        }
    }
}

/// `value` as JSON, or `None` with a warning when it can't be represented as JSON.
pub(crate) fn payload(value: impl Serialize) -> Option<Value> {
    serde_json::to_value(value)
        .inspect_err(|error| tracing::warn!(target: "langfuse", "an observation payload isn't valid JSON: {error}"))
        .ok()
}
