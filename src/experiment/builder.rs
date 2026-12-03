use std::fmt::{self, Display};
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::Arc;

use serde::Serialize;
use serde_json::{Map, Value};

use super::evaluation::{Evaluator, EvaluatorInput, IntoScores};
use super::result::{ExperimentResult, ItemResult};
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
    evaluators: Evaluators<'a>,
    task: T,
    source: PhantomData<S>,
}

/// The evaluators of each successful item, and of the run, in the order they were added.
#[derive(Debug, Default)]
struct Evaluators<'a> {
    items: Vec<Evaluator<'a, EvaluatorInput>>,
    run: Vec<Evaluator<'a, Vec<ItemResult>>>,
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
            evaluators: Evaluators::default(),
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
            evaluators: self.evaluators,
            task: self.task,
            source: PhantomData,
        }
    }
}

impl<'a, S> ExperimentBuilder<'a, (), S> {
    /// Sets the task that runs on each item, such as
    /// `.task(|item: ExperimentItem| async move { answer(&item.input).await })`. It returns the
    /// item's output, recorded as JSON, or an error that fails only that item. An output that
    /// can't be represented as JSON fails the item too.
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
                    Ok(output) => serde_json::to_value(output)
                        .map_err(|error| format!("the task's output can't be represented as JSON: {error}")),
                    Err(error) => Err(error.to_string()),
                }
            })
        }));

        ExperimentBuilder {
            langfuse: self.langfuse,
            settings: self.settings,
            evaluators: self.evaluators,
            task,
            source: self.source,
        }
    }
}

impl<'a, T, S> ExperimentBuilder<'a, T, S> {
    /// Adds `items` to run the task on.
    ///
    /// They're local items, even one taken from a dataset's results with
    /// [`ItemResult::item`](crate::ItemResult::item): it isn't recorded as an item of its dataset,
    /// so an experiment's items still come from one dataset at most. It keeps its dataset item's
    /// id, so Langfuse lines its results up with the dataset item's.
    pub fn on_items(mut self, items: impl IntoIterator<Item = ExperimentItem>) -> Self {
        let local = items.into_iter().map(|item| ExperimentItem { dataset: None, ..item });
        self.settings.items.extend(local);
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

    /// Adds an evaluator, registered as `name`, that judges each item whose task succeeded from
    /// its [`EvaluatorInput`], such as
    /// `.evaluator("exact", |case| async move { Ok::<_, Error>(exact(&case)) })`. It returns a
    /// [`Score`](crate::Score), a `Vec` of them, or an error.
    ///
    /// The evaluators of an item run one after another, in the order they were added, each inside
    /// an `evaluator` observation named `name` under the item's `experiment-item-evaluation`
    /// observation. Their scores are sent as scores of the item's task observation, whatever they
    /// target, and are always sent, whatever `LANGFUSE_SAMPLE_RATE` says. An evaluator's error, or
    /// a score Langfuse wouldn't accept, is listed in [`ExperimentResult::evaluator_failures`],
    /// and the other evaluators carry on.
    pub fn evaluator<F, Fut, R, E>(mut self, name: impl Into<String>, evaluator: F) -> Self
    where
        F: Fn(EvaluatorInput) -> Fut + Send + Sync + 'a,
        Fut: Future<Output = Result<R, E>> + Send + 'a,
        R: IntoScores,
        E: Display,
    {
        self.evaluators.items.push(Evaluator::new(name.into(), evaluator));
        self
    }

    /// Adds an evaluator, registered as `name`, that judges the whole run from the results of the
    /// items whose task succeeded, such as an average. It returns a [`Score`](crate::Score), a
    /// `Vec` of them, or an error.
    ///
    /// Run evaluators run one after another once every item has, in the order they were added.
    /// Their scores are sent as scores of the dataset run whose id is the experiment id, whatever
    /// they target, and failures are listed like the item evaluators'.
    pub fn run_evaluator<F, Fut, R, E>(mut self, name: impl Into<String>, evaluator: F) -> Self
    where
        F: Fn(Vec<ItemResult>) -> Fut + Send + Sync + 'a,
        Fut: Future<Output = Result<R, E>> + Send + 'a,
        R: IntoScores,
        E: Display,
    {
        self.evaluators.run.push(Evaluator::new(name.into(), evaluator));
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
    ///
    /// It mustn't be blank or contain a comma, as Langfuse reads a comma in the experiment ids
    /// its reads filter by as separating several ids; [`run`](Self::run) returns an error before
    /// any item runs otherwise.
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
    /// An item whose task fails, or that has no input or a blank id, ends its observations with
    /// level `ERROR` and is listed in [`ExperimentResult::failures`]; the other items carry on.
    /// Without keys or with tracing disabled, the task still runs on every item, and nothing is
    /// sent.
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
    /// [`Error::InvalidExperiment`] when the experiment id is blank or contains a comma, or the
    /// maximum concurrency is 0, before any item runs.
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
            item_evaluators: self.evaluators.items,
            run_evaluators: self.evaluators.run,
        };
        Ok(experiment.run(settings.items).await)
    }
}
