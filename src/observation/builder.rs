use std::borrow::Cow;
use std::convert::Infallible;
use std::fmt::Display;
use std::marker::PhantomData;
use std::sync::Arc;

use serde::Serialize;

use super::attributes::TraceAttributes;
use super::handle::ObservationHandle;
use super::kind::{Generation, Kind};
use super::scope::{Scope, TraceCarrier};
use super::state::{Details, Ending, Observation, model_parameters, payload};
use crate::client::Langfuse;
use crate::experiment::{ExperimentContext, ItemRecord};
use crate::prompts::Prompt;

/// An observation about to start, created with `langfuse.span(name)` or another observation type.
///
/// `T` is [`Generation`] for generations and embeddings, which can also record model details.
#[derive(Debug)]
#[must_use = "an observation records nothing until it runs"]
pub struct ObservationBuilder<'a, T = ()> {
    langfuse: &'a Langfuse,
    details: Details,
    /// The scope it starts in instead of the current task's.
    parent: Option<Scope>,
    marker: PhantomData<T>,
}

impl<'a, T> ObservationBuilder<'a, T> {
    pub(crate) fn new(langfuse: &'a Langfuse, kind: Kind, name: Cow<'static, str>) -> Self {
        Self {
            langfuse,
            details: langfuse.details(kind, name),
            parent: None,
            marker: PhantomData,
        }
    }

    /// Records what the observed work starts from.
    pub fn input(mut self, input: impl Serialize) -> Self {
        self.details.input = payload(input);
        self
    }

    /// Adds a metadata value, replacing any earlier one for `key`. Strings are sent as they are
    /// and other values as JSON, such as `"pro"` as `pro` and `json!({"daily": 10})` as
    /// `{"daily":10}`.
    pub fn metadata(mut self, key: impl Into<String>, value: impl Serialize) -> Self {
        if let Some(value) = payload(value) {
            self.details.metadata.insert(key.into(), value);
        }
        self
    }

    /// Sets trace attributes on this observation only, on top of the propagated ones. Unlike
    /// propagated values, they aren't limited to 200 characters.
    pub fn trace_attributes(mut self, attributes: TraceAttributes) -> Self {
        self.details.add_trace_attributes(attributes);
        self
    }

    /// Starts a new trace even inside a span of the host application's own tracing, as
    /// `LANGFUSE_TRACE_LINK=detached` does for every observation. The host's trace id is recorded
    /// as the trace metadata `laravel_trace_id`. Observations nested under another one stay in
    /// its trace.
    pub fn detached(mut self) -> Self {
        self.details.detached = true;
        self
    }

    /// Starts the observation as a child of the observation `carrier` was captured in with
    /// [`Langfuse::carrier`], such as in the queued job it was passed to:
    /// `langfuse.agent("summarize").continue_from(self.carrier.as_ref())`. It joins that trace,
    /// follows its sampling decision and carries the trace attributes propagated there, whatever
    /// observation or host span the current task runs inside. Without a carrier it starts as usual.
    pub fn continue_from<'c>(self, carrier: impl Into<Option<&'c TraceCarrier>>) -> Self {
        match carrier.into().and_then(TraceCarrier::scope) {
            Some(parent) => self.under(parent),
            None => self,
        }
    }

    /// Runs `work` inside the observation, which ends when `work` returns. Observations started
    /// while `work` runs, including in tasks spawned with [`Langfuse::carry`], nest under this one.
    ///
    /// An error marks the observation with level `ERROR` and the error as its status message. If
    /// the returned future is dropped before `work` finishes, such as by a timeout, the observation
    /// ends with level `WARNING` and the status message `cancelled`. The result is returned
    /// unchanged; recording it never fails the work.
    pub async fn run<R, E: Display>(self, work: impl AsyncFnOnce(&Observation<T>) -> Result<R, E>) -> Result<R, E> {
        let observation = self.open("cancelled");
        let result = observation.scope().enter(async { work(&observation).await }).await;
        observation.end(match &result {
            Ok(_) => Ending::Finished,
            Err(error) => Ending::Failed(error.to_string()),
        });
        result
    }

    /// Runs `work`, which can't fail, inside the observation, like [`run`](Self::run).
    pub async fn run_infallible<R>(self, work: impl AsyncFnOnce(&Observation<T>) -> R) -> R {
        let Ok(output) = self
            .run(async move |observation| Ok::<_, Infallible>(work(observation).await))
            .await;
        output
    }

    /// Starts the observation without tying it to a future, for integrations that learn about
    /// work through callbacks or events. It ends when [`ObservationHandle::end`] is called; a
    /// handle dropped without ending ends with level `WARNING` and the status message
    /// `dropped without end`.
    ///
    /// Observations started elsewhere don't nest under a handle; start them with
    /// [`ObservationHandle::child`].
    pub fn start(self) -> ObservationHandle<T> {
        ObservationHandle::new(self.open("dropped without end"))
    }

    /// This observation as the run observation of an experiment item: the top of a new trace,
    /// whatever observation or host span the current task runs inside, always exported and part
    /// of `experiment` with everything nested under it.
    pub(crate) fn experiment_item_run(mut self, experiment: Arc<ExperimentContext>) -> Self {
        self.details.detached = true;
        self.details.sample_rate = 1.0;
        self.details.experiment = Some(experiment);
        self.under(Scope::default())
    }

    /// Records `item`, as an experiment item's run and task observations do.
    pub(crate) fn experiment_item(mut self, item: Arc<ItemRecord>) -> Self {
        self.details.item = Some(item);
        self
    }

    /// This observation, started in `parent`'s scope rather than the current task's.
    pub(super) fn under(mut self, parent: Scope) -> Self {
        self.parent = Some(parent);
        self
    }

    fn open(self, abandoned: &'static str) -> Observation<T> {
        let langfuse = self.langfuse;
        let parent = self.parent.unwrap_or_else(Scope::current);
        Observation::start(|| langfuse.ingestion(), parent, self.details, abandoned)
    }
}

impl ObservationBuilder<'_, Generation> {
    /// Records the model the generation calls.
    pub fn model(mut self, name: impl Into<String>) -> Self {
        self.details.model.name = Some(name.into());
        self
    }

    /// Records the parameters the model is called with, such as `json!({"temperature": 0.2})`.
    /// They must serialize to a JSON object.
    pub fn model_parameters(mut self, parameters: impl Serialize) -> Self {
        if let Some(parameters) = model_parameters(parameters) {
            self.details.model.parameters = Some(parameters);
        }
        self
    }

    /// Links the generation to the prompt version it uses, so Langfuse shows the generations of
    /// each version. Langfuse keeps the link only for generations: an embedding sends it, but
    /// Langfuse doesn't link it. A [fallback](Prompt::is_fallback) isn't linked, as it has no
    /// version there.
    pub fn prompt(mut self, prompt: &Prompt) -> Self {
        self.details.model.link_prompt(prompt);
        self
    }
}
