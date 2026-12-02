use std::borrow::Cow;
use std::convert::Infallible;
use std::fmt::Display;
use std::marker::PhantomData;

use serde::Serialize;
use serde_json::Value;

use super::handle::ObservationHandle;
use super::kind::{Generation, Kind};
use super::scope::Scope;
use super::state::{Ending, Model, Observation, payload};
use crate::client::Langfuse;

/// An observation about to start, created with `langfuse.span(name)` or another observation type.
///
/// `T` is [`Generation`] for generations and embeddings, which can also record model details.
#[derive(Debug)]
#[must_use = "an observation records nothing until it runs"]
pub struct ObservationBuilder<'a, T = ()> {
    langfuse: &'a Langfuse,
    kind: Kind,
    name: Cow<'static, str>,
    input: Option<Value>,
    model: Model,
    marker: PhantomData<T>,
}

impl<'a, T> ObservationBuilder<'a, T> {
    pub(crate) fn new(langfuse: &'a Langfuse, kind: Kind, name: Cow<'static, str>) -> Self {
        Self {
            langfuse,
            kind,
            name,
            input: None,
            model: Model::default(),
            marker: PhantomData,
        }
    }

    /// Records what the observed work starts from.
    pub fn input(mut self, input: impl Serialize) -> Self {
        self.input = payload(input);
        self
    }

    /// Runs `work` inside the observation, which ends when `work` returns. Observations started
    /// while `work` runs, including in tasks spawned with [`Langfuse::carry`], nest under this one.
    ///
    /// An error marks the observation with level `ERROR` and the error as its status message. If
    /// the returned future is dropped before `work` finishes, such as by a timeout, the observation
    /// ends with level `WARNING` and the status message `cancelled`. The result is returned
    /// unchanged; recording it never fails the work.
    pub async fn run<R, E: Display>(self, work: impl AsyncFnOnce(&Observation<T>) -> Result<R, E>) -> Result<R, E> {
        let observation = self.open(Scope::current(), "cancelled");
        let result = observation.scope().enter(work(&observation)).await;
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
        ObservationHandle::new(self.open(Scope::current(), "dropped without end"))
    }

    pub(super) fn open(self, parent: Option<Scope>, abandoned: &'static str) -> Observation<T> {
        Observation::start(
            self.langfuse.ingestion(),
            parent,
            self.kind,
            self.name,
            self.input,
            self.model,
            abandoned,
        )
    }
}

impl ObservationBuilder<'_, Generation> {
    /// Records the model the generation calls.
    pub fn model(mut self, name: impl Into<String>) -> Self {
        self.model.name = Some(name.into());
        self
    }

    /// Records the parameters the model is called with, such as `json!({"temperature": 0.2})`.
    /// They must serialize to a JSON object.
    pub fn model_parameters(mut self, parameters: impl Serialize) -> Self {
        self.model.set_parameters(parameters);
        self
    }
}
