//! What reads from the Langfuse API return, from [`Langfuse::api`](crate::Langfuse::api).

use laravel::time::Timestamp;
use serde::Deserialize;
use serde_json::Value;

/// An experiment as Langfuse recorded it, read with
/// [`Experiments::list`](crate::Experiments::list), measured within the query's time range.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Experiment {
    id: String,
    name: String,
    description: Option<String>,
    start_time: Timestamp,
    end_time: Timestamp,
    item_count: u64,
    dataset_id: Option<String>,
    metadata: Option<Value>,
    scores: Option<Vec<Value>>,
}

impl Experiment {
    /// The experiment's id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The experiment's name, which for a dataset run is its run name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The experiment's description.
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    /// When the experiment's earliest event in the time range started, which is the start of the
    /// range for an experiment that started earlier.
    pub fn start_time(&self) -> Timestamp {
        self.start_time
    }

    /// When the experiment's latest event in the time range ended.
    pub fn end_time(&self) -> Timestamp {
        self.end_time
    }

    /// How many of the experiment's items are in the time range.
    pub fn item_count(&self) -> u64 {
        self.item_count
    }

    /// The id of the dataset the experiment ran on, or `None` for an experiment on local items.
    pub fn dataset_id(&self) -> Option<&str> {
        self.dataset_id.as_deref()
    }

    /// The experiment's metadata, read with the `metadata` field group.
    pub fn metadata(&self) -> Option<&Value> {
        self.metadata.as_ref()
    }

    /// The scores of the experiment as a whole, such as those of run evaluators, as Langfuse sent
    /// them, read with the `scores` field group.
    pub fn scores(&self) -> Option<&[Value]> {
        self.scores.as_deref()
    }
}

/// One run of an experiment item as Langfuse recorded it, read with
/// [`Experiments::items`](crate::Experiments::items): the item's trace, with what the
/// [field groups](crate::ExperimentItemsQuery::fields) read.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperimentRunItem {
    id: String,
    trace_id: String,
    start_time: Timestamp,
    end_time: Option<Timestamp>,
    level: String,
    environment: String,
    experiment_id: String,
    experiment_name: String,
    experiment_item_id: String,
    experiment_dataset_id: Option<String>,
    experiment_item_version: Option<Timestamp>,
    input: Option<String>,
    output: Option<String>,
    expected_output: Option<String>,
    metadata: Option<Value>,
    experiment_item_metadata: Option<Value>,
    experiment_metadata: Option<Value>,
    experiment_description: Option<String>,
    scores: Option<Vec<Value>>,
}

impl ExperimentRunItem {
    /// The id of the item's root observation.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The id of the item's trace.
    pub fn trace_id(&self) -> &str {
        &self.trace_id
    }

    /// When the item's root observation started.
    pub fn start_time(&self) -> Timestamp {
        self.start_time
    }

    /// When the item's root observation ended, or `None` while it hasn't.
    pub fn end_time(&self) -> Option<Timestamp> {
        self.end_time
    }

    /// The level of the item's root observation: `DEBUG`, `DEFAULT`, `WARNING` or `ERROR`, as
    /// for a failed task.
    pub fn level(&self) -> &str {
        &self.level
    }

    /// The item's environment, `sdk-experiment` for items run by an SDK.
    pub fn environment(&self) -> &str {
        &self.environment
    }

    /// The id of the item's experiment.
    pub fn experiment_id(&self) -> &str {
        &self.experiment_id
    }

    /// The name of the item's experiment.
    pub fn experiment_name(&self) -> &str {
        &self.experiment_name
    }

    /// The id of the item that ran, such as a dataset item's id.
    pub fn experiment_item_id(&self) -> &str {
        &self.experiment_item_id
    }

    /// The id of the dataset the item came from, read with the `dataset` field group.
    pub fn experiment_dataset_id(&self) -> Option<&str> {
        self.experiment_dataset_id.as_deref()
    }

    /// The dataset version the item was read at, read with the `dataset` field group.
    pub fn experiment_item_version(&self) -> Option<Timestamp> {
        self.experiment_item_version
    }

    /// The task's input exactly as Langfuse stored it, such as JSON text, read with the `io`
    /// field group.
    pub fn input(&self) -> Option<&str> {
        self.input.as_deref()
    }

    /// The task's output exactly as Langfuse stored it, such as JSON text, read with the `io`
    /// field group.
    pub fn output(&self) -> Option<&str> {
        self.output.as_deref()
    }

    /// The output the item expected exactly as Langfuse stored it, such as JSON text, read with
    /// the `io` field group.
    pub fn expected_output(&self) -> Option<&str> {
        self.expected_output.as_deref()
    }

    /// The metadata of the item's root observation, read with the `metadata` field group.
    pub fn metadata(&self) -> Option<&Value> {
        self.metadata.as_ref()
    }

    /// The metadata of the item that ran, read with the `itemMetadata` field group.
    pub fn experiment_item_metadata(&self) -> Option<&Value> {
        self.experiment_item_metadata.as_ref()
    }

    /// The metadata of the item's experiment, read with the `experimentMetadata` field group.
    pub fn experiment_metadata(&self) -> Option<&Value> {
        self.experiment_metadata.as_ref()
    }

    /// The description of the item's experiment, read with the `experimentMetadata` field group.
    pub fn experiment_description(&self) -> Option<&str> {
        self.experiment_description.as_deref()
    }

    /// The scores of the item and its trace as Langfuse sent them, read with the `scores` field
    /// group.
    pub fn scores(&self) -> Option<&[Value]> {
        self.scores.as_deref()
    }
}
