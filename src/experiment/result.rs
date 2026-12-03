use serde_json::Value;

use super::ExperimentItem;
use crate::ingestion::FlushReport;
use crate::score::Score;

/// What an experiment run produced, returned by [`ExperimentBuilder::run`](crate::ExperimentBuilder::run).
#[derive(Debug, Clone)]
pub struct ExperimentResult {
    pub(super) name: String,
    pub(super) run_name: String,
    pub(super) description: Option<String>,
    pub(super) experiment_id: String,
    pub(super) experiment_url: Option<String>,
    pub(super) items: Vec<ItemResult>,
    pub(super) failures: Vec<ItemFailure>,
    pub(super) run_scores: Vec<Score>,
    pub(super) evaluator_failures: Vec<EvaluatorFailure>,
    pub(super) delivery: FlushReport,
}

impl ExperimentResult {
    /// The experiment's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The name of this run, which Langfuse records as the experiment's name.
    pub fn run_name(&self) -> &str {
        &self.run_name
    }

    /// The experiment's description.
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    /// The id Langfuse groups the run's items under.
    pub fn experiment_id(&self) -> &str {
        &self.experiment_id
    }

    /// The link to the page comparing the run's results in Langfuse, or `None` when the items
    /// couldn't be sent or the project they went to is unknown.
    pub fn experiment_url(&self) -> Option<&str> {
        self.experiment_url.as_deref()
    }

    /// The items whose task succeeded, in the order they were given.
    pub fn items(&self) -> &[ItemResult] {
        &self.items
    }

    /// The items that failed, such as when their task returned an error, in the order they were
    /// given.
    pub fn failures(&self) -> &[ItemFailure] {
        &self.failures
    }

    /// The scores the run evaluators gave the run, each sent as a score of the dataset run whose id
    /// is the [experiment id](Self::experiment_id).
    pub fn run_scores(&self) -> &[Score] {
        &self.run_scores
    }

    /// The evaluators that failed and the scores they gave that Langfuse wouldn't accept, which
    /// weren't sent: the items' in the order the items were given, then the run evaluators'.
    pub fn evaluator_failures(&self) -> &[EvaluatorFailure] {
        &self.evaluator_failures
    }

    /// What happened to the observations and scores sent to Langfuse, flushed before the run
    /// returned. It counts everything the service sent since its last report, including
    /// observations recorded alongside the experiment.
    pub fn delivery(&self) -> &FlushReport {
        &self.delivery
    }
}

/// An item whose task succeeded, and where Langfuse recorded it.
#[derive(Debug, Clone)]
pub struct ItemResult {
    pub(super) index: usize,
    pub(super) item: ExperimentItem,
    pub(super) item_id: String,
    pub(super) output: Value,
    pub(super) trace_id: String,
    pub(super) task_observation_id: String,
    pub(super) scores: Vec<Score>,
}

impl ItemResult {
    /// The item's position among the items given.
    pub fn index(&self) -> usize {
        self.index
    }

    /// The item.
    pub fn item(&self) -> &ExperimentItem {
        &self.item
    }

    /// The id Langfuse identifies the item by.
    pub fn item_id(&self) -> &str {
        &self.item_id
    }

    /// What the task returned, as JSON.
    pub fn output(&self) -> &Value {
        &self.output
    }

    /// The hex id of the item's trace.
    pub fn trace_id(&self) -> &str {
        &self.trace_id
    }

    /// The hex id of the item's task observation, which Langfuse links the item's results to.
    pub fn task_observation_id(&self) -> &str {
        &self.task_observation_id
    }

    /// The scores the item evaluators gave, each sent as a score of the task observation.
    pub fn scores(&self) -> &[Score] {
        &self.scores
    }
}

/// An item that failed, such as when its task returned an error or it has no input.
#[derive(Debug, Clone)]
pub struct ItemFailure {
    pub(super) index: usize,
    pub(super) item_id: String,
    pub(super) trace_id: String,
    pub(super) message: String,
}

impl ItemFailure {
    /// The item's position among the items given.
    pub fn index(&self) -> usize {
        self.index
    }

    /// The id Langfuse identifies the item by.
    pub fn item_id(&self) -> &str {
        &self.item_id
    }

    /// The hex id of the item's trace, where its observations end with level `ERROR`.
    pub fn trace_id(&self) -> &str {
        &self.trace_id
    }

    /// Why it failed, such as the task's error.
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// An evaluator that failed, or a score it gave that Langfuse wouldn't accept.
#[derive(Debug, Clone)]
pub struct EvaluatorFailure {
    pub(super) evaluator: String,
    pub(super) item_index: Option<usize>,
    pub(super) message: String,
}

impl EvaluatorFailure {
    /// The name the evaluator was registered under.
    pub fn evaluator(&self) -> &str {
        &self.evaluator
    }

    /// The position among the items given of the item it evaluated, or `None` for a run evaluator.
    pub fn item_index(&self) -> Option<usize> {
        self.item_index
    }

    /// Why it failed, such as the evaluator's error.
    pub fn message(&self) -> &str {
        &self.message
    }
}
