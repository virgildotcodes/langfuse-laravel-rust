use std::fmt::{self, Display};
use std::future::Future;
use std::pin::Pin;

use serde::Serialize;
use serde_json::{Map, Value};

use super::ExperimentItem;
use super::result::ExperimentResult;
use super::runner::{self, Experiment};
use crate::client::Langfuse;
use crate::error::Error;
use crate::observation::payload;

/// What a task returns for an item: its output as JSON, or its error's message.
type TaskFuture<'a> = Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>>;

/// An experiment about to run, created with [`Langfuse::experiment`]: add its items and set its
/// task with [`task`](Self::task), then [`run`](Self::run) it.
///
/// `T` is [`ExperimentTask`] once the task is set.
#[derive(Debug)]
#[must_use = "an experiment runs nothing until it's run"]
pub struct ExperimentBuilder<'a, T = ()> {
    langfuse: &'a Langfuse,
    name: String,
    run_name: Option<String>,
    description: Option<String>,
    metadata: Map<String, Value>,
    experiment_id: Option<String>,
    items: Vec<ExperimentItem>,
    task: T,
}

/// The task an experiment runs on each item, set with [`ExperimentBuilder::task`].
pub struct ExperimentTask<'a>(Box<dyn Fn(ExperimentItem) -> TaskFuture<'a> + Send + Sync + 'a>);

impl<'a> ExperimentTask<'a> {
    pub(super) fn call(&self, item: ExperimentItem) -> TaskFuture<'a> {
        (self.0)(item)
    }
}

impl fmt::Debug for ExperimentTask<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ExperimentTask(..)")
    }
}

impl<'a> ExperimentBuilder<'a> {
    pub(crate) fn new(langfuse: &'a Langfuse, name: String) -> Self {
        Self {
            langfuse,
            name,
            run_name: None,
            description: None,
            metadata: Map::new(),
            experiment_id: None,
            items: Vec::new(),
            task: (),
        }
    }

    /// Sets the task that runs on each item, such as
    /// `.task(|item: ExperimentItem| async move { answer(&item.input).await })`. It returns the
    /// item's output, recorded as JSON, or an error that fails only that item.
    ///
    /// The task may borrow from its surroundings, such as the Langfuse service.
    pub fn task<F, Fut, O, E>(self, task: F) -> ExperimentBuilder<'a, ExperimentTask<'a>>
    where
        F: Fn(ExperimentItem) -> Fut + Send + Sync + 'a,
        Fut: Future<Output = Result<O, E>> + Send + 'a,
        O: Serialize,
        E: Display,
    {
        let task = ExperimentTask(Box::new(move |item| {
            let output = task(item);
            Box::pin(async move {
                match output.await {
                    Ok(output) => Ok(payload(output).unwrap_or_default()),
                    Err(error) => Err(error.to_string()),
                }
            })
        }));

        ExperimentBuilder {
            langfuse: self.langfuse,
            name: self.name,
            run_name: self.run_name,
            description: self.description,
            metadata: self.metadata,
            experiment_id: self.experiment_id,
            items: self.items,
            task,
        }
    }
}

impl<T> ExperimentBuilder<'_, T> {
    /// Adds `items` to run the task on.
    pub fn on_items(mut self, items: impl IntoIterator<Item = ExperimentItem>) -> Self {
        self.items.extend(items);
        self
    }

    /// Names this run, which Langfuse records as the experiment's name. It defaults to the
    /// experiment's name and the time it starts, in UTC, such as
    /// `capitals - 2026-03-04T05:06:07.089Z`.
    pub fn run_name(mut self, run_name: impl Into<String>) -> Self {
        self.run_name = Some(run_name.into());
        self
    }

    /// Describes the experiment.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Adds a metadata value to the experiment, replacing any earlier one for `key`.
    pub fn metadata(mut self, key: impl Into<String>, value: impl Serialize) -> Self {
        if let Some(value) = payload(value) {
            self.metadata.insert(key.into(), value);
        }
        self
    }

    /// The id Langfuse groups the run's items under, which defaults to a random one.
    pub fn experiment_id(mut self, experiment_id: impl Into<String>) -> Self {
        self.experiment_id = Some(experiment_id.into());
        self
    }
}

impl<'a> ExperimentBuilder<'a, ExperimentTask<'a>> {
    /// Runs the task on every item, up to 50 at once, each in a trace of its own, and returns
    /// once the items' observations are sent to Langfuse.
    ///
    /// Each item is recorded as an `experiment-item-run` observation with its input and output,
    /// and a nested `experiment-item-task` observation the task runs inside, which observations
    /// the task starts nest under. Items start a new trace whatever observation or host span the
    /// run is inside, and are always exported, whatever `LANGFUSE_SAMPLE_RATE` says. They don't
    /// carry the trace attributes of the request that runs them, such as the user set with
    /// [`Langfuse::identify`].
    ///
    /// An item whose task fails, or that has no input, ends its observations with level `ERROR`
    /// and is listed in [`ExperimentResult::failures`]; the other items carry on. Without keys or
    /// with tracing disabled, the task still runs on every item, and nothing is sent.
    ///
    /// When the items can be sent, the run links to its results in the project the keys belong
    /// to, which it asks Langfuse for once per service. If that fails, it logs a warning and
    /// runs without a link.
    ///
    /// Dropping the returned future cancels the items in flight, whose observations end with level
    /// `WARNING` and the status message `cancelled`. A task that panics panics the run.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidExperiment`] when the experiment id is blank, before any item runs.
    pub async fn run(self) -> Result<ExperimentResult, Error> {
        let explicit_id = runner::explicit_id(self.experiment_id)?;
        let project_id = runner::project_id(self.langfuse).await;
        let id = explicit_id.unwrap_or_else(runner::random_id);
        let experiment = Experiment {
            langfuse: self.langfuse,
            url: project_id.map(|project_id| runner::experiment_url(self.langfuse, &project_id, &id)),
            id,
            run_name: self.run_name.unwrap_or_else(|| runner::default_run_name(&self.name)),
            name: self.name,
            description: self.description,
            metadata: self.metadata,
            task: self.task,
        };
        Ok(experiment.run(self.items).await)
    }
}
