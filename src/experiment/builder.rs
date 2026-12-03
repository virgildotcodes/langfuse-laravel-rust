use std::fmt::{self, Display};
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::Arc;

use serde::Serialize;
use serde_json::{Map, Value};

use super::result::ExperimentResult;
use super::runner::{self, Experiment};
use super::{DatasetSource, ExperimentItem};
use crate::client::Langfuse;
use crate::datasets::DatasetSnapshot;
use crate::error::Error;
use crate::observation::payload;

/// How many items run at once unless set otherwise, as in the official SDKs.
const DEFAULT_MAX_CONCURRENCY: usize = 50;

/// What a task returns for an item: its output as JSON, or its error's message.
type TaskFuture<'a> = Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>>;

/// An experiment about to run, created with [`Langfuse::experiment`]: add its items and set its
/// task with [`task`](Self::task), then [`run`](Self::run) it.
///
/// `T` is [`ExperimentTask`] once the task is set, and `S` is [`DatasetSnapshot`] once
/// [`on`](Self::on) has added a dataset's items, as an experiment's items come from one dataset
/// at most.
#[derive(Debug)]
#[must_use = "an experiment runs nothing until it's run"]
pub struct ExperimentBuilder<'a, T = (), S = ()> {
    langfuse: &'a Langfuse,
    settings: Settings,
    task: T,
    source: PhantomData<S>,
}

/// What an experiment is set to run on and record.
#[derive(Debug)]
struct Settings {
    name: String,
    run_name: Option<String>,
    description: Option<String>,
    metadata: Map<String, Value>,
    experiment_id: Option<String>,
    items: Vec<ExperimentItem>,
    dataset: Option<Arc<DatasetSource>>,
    max_concurrency: usize,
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
            settings: Settings {
                name,
                run_name: None,
                description: None,
                metadata: Map::new(),
                experiment_id: None,
                items: Vec::new(),
                dataset: None,
                max_concurrency: DEFAULT_MAX_CONCURRENCY,
            },
            task: (),
            source: PhantomData,
        }
    }
}

impl<'a, T> ExperimentBuilder<'a, T> {
    /// Adds the items of a Langfuse dataset, as `snapshot` holds them, to run the task on. Langfuse
    /// records them as items of the dataset's runs, identified by their ids and, when the snapshot
    /// was fetched at a version, that version.
    ///
    /// The experiment id then stays the same for each run name of the dataset, so running it
    /// again adds to the same run. That needs the project the keys belong to, which Langfuse is
    /// asked for when the items can be sent; without it the id is random.
    pub fn on(mut self, snapshot: &DatasetSnapshot) -> ExperimentBuilder<'a, T, DatasetSnapshot> {
        let dataset = Arc::new(DatasetSource {
            id: snapshot.dataset().id().to_owned(),
            version: snapshot.version(),
        });
        let items = snapshot
            .items()
            .iter()
            .map(|item| ExperimentItem::from_dataset(item, &dataset));
        self.settings.items.extend(items);
        self.settings.dataset = Some(dataset);

        ExperimentBuilder {
            langfuse: self.langfuse,
            settings: self.settings,
            task: self.task,
            source: PhantomData,
        }
    }
}

impl<'a, S> ExperimentBuilder<'a, (), S> {
    /// Sets the task that runs on each item, such as
    /// `.task(|item: ExperimentItem| async move { answer(&item.input).await })`. It returns the
    /// item's output, recorded as JSON, or an error that fails only that item.
    ///
    /// The task may borrow from its surroundings, such as the Langfuse service.
    pub fn task<F, Fut, O, E>(self, task: F) -> ExperimentBuilder<'a, ExperimentTask<'a>, S>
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
            settings: self.settings,
            task,
            source: self.source,
        }
    }
}

impl<T, S> ExperimentBuilder<'_, T, S> {
    /// Adds `items` to run the task on.
    pub fn on_items(mut self, items: impl IntoIterator<Item = ExperimentItem>) -> Self {
        self.settings.items.extend(items);
        self
    }

    /// Names this run, which Langfuse records as the experiment's name. It defaults to the
    /// experiment's name and the time it starts, in UTC, such as
    /// `capitals - 2026-03-04T05:06:07.089Z`.
    pub fn run_name(mut self, run_name: impl Into<String>) -> Self {
        self.settings.run_name = Some(run_name.into());
        self
    }

    /// Describes the experiment.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.settings.description = Some(description.into());
        self
    }

    /// Adds a metadata value to the experiment, replacing any earlier one for `key`.
    pub fn metadata(mut self, key: impl Into<String>, value: impl Serialize) -> Self {
        if let Some(value) = payload(value) {
            self.settings.metadata.insert(key.into(), value);
        }
        self
    }

    /// How many items run at once, 50 unless set. Items start in order as earlier ones finish,
    /// and their results keep the order they were given in.
    pub fn max_concurrency(mut self, limit: usize) -> Self {
        self.settings.max_concurrency = limit;
        self
    }

    /// The id Langfuse groups the run's items under. It defaults to a random one, or for a
    /// dataset's items to one derived from the project, the dataset and the run name.
    pub fn experiment_id(mut self, experiment_id: impl Into<String>) -> Self {
        self.settings.experiment_id = Some(experiment_id.into());
        self
    }
}

impl<'a, S> ExperimentBuilder<'a, ExperimentTask<'a>, S> {
    /// Runs the task on every item, up to [`max_concurrency`](Self::max_concurrency) at once,
    /// each in a trace of its own, and returns once the items' observations are sent to Langfuse.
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
    /// [`Error::InvalidExperiment`] when the experiment id is blank or the maximum concurrency is
    /// 0, before any item runs.
    pub async fn run(self) -> Result<ExperimentResult, Error> {
        let settings = self.settings;
        if settings.max_concurrency == 0 {
            return Err(Error::InvalidExperiment(
                "its maximum concurrency is 0, but at least 1 item must run at once".to_owned(),
            ));
        }
        let explicit_id = runner::explicit_id(settings.experiment_id)?;
        let project_id = runner::project_id(self.langfuse).await;
        let run_name = settings
            .run_name
            .unwrap_or_else(|| runner::default_run_name(&settings.name));
        let id = explicit_id.unwrap_or_else(|| {
            let dataset_id = settings.dataset.as_ref().map(|dataset| dataset.id.as_str());
            runner::generated_id(project_id.as_deref(), dataset_id, &run_name)
        });
        let experiment = Experiment {
            langfuse: self.langfuse,
            url: project_id.map(|project_id| runner::experiment_url(self.langfuse, &project_id, &id)),
            id,
            run_name,
            name: settings.name,
            description: settings.description,
            metadata: settings.metadata,
            max_concurrency: settings.max_concurrency,
            task: self.task,
        };
        Ok(experiment.run(settings.items).await)
    }
}
