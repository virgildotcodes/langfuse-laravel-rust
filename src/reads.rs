//! What reads from the Langfuse API return, from [`Langfuse::api`](crate::Langfuse::api).

use std::collections::BTreeMap;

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

/// An observation as Langfuse recorded it, read with
/// [`Observations::get_many`](crate::Observations::get_many). The `core` fields are always read.
/// The others are `None` unless the query reads their
/// [field group](crate::ObservationsQuery::fields), and also when Langfuse has no value for them.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationV2 {
    id: String,
    trace_id: Option<String>,
    start_time: Timestamp,
    end_time: Option<Timestamp>,
    project_id: String,
    parent_observation_id: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    is_root_observation: Option<bool>,
    name: Option<String>,
    level: Option<String>,
    status_message: Option<String>,
    version: Option<String>,
    environment: Option<String>,
    bookmarked: Option<bool>,
    public: Option<bool>,
    user_id: Option<String>,
    session_id: Option<String>,
    completion_start_time: Option<Timestamp>,
    created_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
    input: Option<String>,
    output: Option<String>,
    metadata: Option<Value>,
    model: Option<String>,
    internal_model_id: Option<String>,
    model_parameters: Option<Value>,
    usage_details: Option<BTreeMap<String, u64>>,
    cost_details: Option<BTreeMap<String, f64>>,
    total_cost: Option<f64>,
    usage_pricing_tier_name: Option<String>,
    prompt_id: Option<String>,
    prompt_name: Option<String>,
    prompt_version: Option<u32>,
    latency: Option<f64>,
    time_to_first_token: Option<f64>,
    model_id: Option<String>,
    input_price: Option<String>,
    output_price: Option<String>,
    total_price: Option<String>,
    trace_name: Option<String>,
    tags: Option<Vec<String>>,
    release: Option<String>,
}

impl ObservationV2 {
    /// The observation's id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The id of the observation's trace.
    pub fn trace_id(&self) -> Option<&str> {
        self.trace_id.as_deref()
    }

    /// When the observation started.
    pub fn start_time(&self) -> Timestamp {
        self.start_time
    }

    /// When the observation ended, or `None` for one that hasn't.
    pub fn end_time(&self) -> Option<Timestamp> {
        self.end_time
    }

    /// The id of the project the observation belongs to.
    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    /// The id of the observation's physical parent, which an observation an SDK marked as a
    /// root may keep.
    pub fn parent_observation_id(&self) -> Option<&str> {
        self.parent_observation_id.as_deref()
    }

    /// The observation's type, such as `GENERATION`, `SPAN` or `EVENT`.
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// Whether the observation is a root: it has no physical parent, or an SDK marked it as the
    /// root of its own observations. Read with the `basic` field group.
    pub fn is_root_observation(&self) -> Option<bool> {
        self.is_root_observation
    }

    /// The observation's name, read with the `basic` field group.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The observation's level, `DEBUG`, `DEFAULT`, `WARNING` or `ERROR`, read with the `basic`
    /// field group.
    pub fn level(&self) -> Option<&str> {
        self.level.as_deref()
    }

    /// The observation's status message, such as its error, read with the `basic` field group.
    pub fn status_message(&self) -> Option<&str> {
        self.status_message.as_deref()
    }

    /// The observation's version, read with the `basic` field group.
    pub fn version(&self) -> Option<&str> {
        self.version.as_deref()
    }

    /// The observation's environment, read with the `basic` field group.
    pub fn environment(&self) -> Option<&str> {
        self.environment.as_deref()
    }

    /// Whether the observation is bookmarked, read with the `basic` field group.
    pub fn bookmarked(&self) -> Option<bool> {
        self.bookmarked
    }

    /// Whether the observation is public, read with the `basic` field group.
    pub fn public(&self) -> Option<bool> {
        self.public
    }

    /// The id of the observation's user, read with the `basic` field group.
    pub fn user_id(&self) -> Option<&str> {
        self.user_id.as_deref()
    }

    /// The id of the observation's session, read with the `basic` field group.
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// When the model started its completion, read with the `time` field group.
    pub fn completion_start_time(&self) -> Option<Timestamp> {
        self.completion_start_time
    }

    /// When Langfuse stored the observation, read with the `time` field group.
    pub fn created_at(&self) -> Option<Timestamp> {
        self.created_at
    }

    /// When Langfuse last changed the observation, read with the `time` field group.
    pub fn updated_at(&self) -> Option<Timestamp> {
        self.updated_at
    }

    /// The observation's input exactly as Langfuse stored it, such as JSON text, read with the
    /// `io` field group.
    pub fn input(&self) -> Option<&str> {
        self.input.as_deref()
    }

    /// The observation's output exactly as Langfuse stored it, such as JSON text, read with the
    /// `io` field group.
    pub fn output(&self) -> Option<&str> {
        self.output.as_deref()
    }

    /// The observation's metadata, with values over 200 characters cut short unless they're
    /// [expanded](crate::ObservationsQuery::expand_metadata), read with the `metadata` field group.
    pub fn metadata(&self) -> Option<&Value> {
        self.metadata.as_ref()
    }

    /// The model the observation recorded, read with the `model` field group.
    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// The id of the Langfuse model the observation's model matched, read with the `model` field
    /// group.
    pub fn internal_model_id(&self) -> Option<&str> {
        self.internal_model_id.as_deref()
    }

    /// The model's parameters, read with the `model` field group.
    pub fn model_parameters(&self) -> Option<&Value> {
        self.model_parameters.as_ref()
    }

    /// The units the observation used by kind, such as `input` and `output` tokens, read with
    /// the `usage` field group.
    pub fn usage_details(&self) -> Option<&BTreeMap<String, u64>> {
        self.usage_details.as_ref()
    }

    /// The observation's cost in USD by kind, read with the `usage` field group.
    pub fn cost_details(&self) -> Option<&BTreeMap<String, f64>> {
        self.cost_details.as_ref()
    }

    /// The observation's total cost in USD, read with the `usage` field group.
    pub fn total_cost(&self) -> Option<f64> {
        self.total_cost
    }

    /// The name of the pricing tier the cost was worked out with, read with the `usage` field
    /// group.
    pub fn usage_pricing_tier_name(&self) -> Option<&str> {
        self.usage_pricing_tier_name.as_deref()
    }

    /// The id of the prompt the observation used, read with the `prompt` field group.
    pub fn prompt_id(&self) -> Option<&str> {
        self.prompt_id.as_deref()
    }

    /// The name of the prompt the observation used, read with the `prompt` field group.
    pub fn prompt_name(&self) -> Option<&str> {
        self.prompt_name.as_deref()
    }

    /// The version of the prompt the observation used, read with the `prompt` field group.
    pub fn prompt_version(&self) -> Option<u32> {
        self.prompt_version
    }

    /// The observation's latency in seconds, read with the `metrics` field group.
    pub fn latency(&self) -> Option<f64> {
        self.latency
    }

    /// The seconds until the model's first token, read with the `metrics` field group.
    pub fn time_to_first_token(&self) -> Option<f64> {
        self.time_to_first_token
    }

    /// The id of the Langfuse model the observation's model matched, read with the `model` field
    /// group.
    pub fn model_id(&self) -> Option<&str> {
        self.model_id.as_deref()
    }

    /// The matched model's price per input unit in USD, as the exact decimal Langfuse sent, such
    /// as `"0.0000025"`, read with the `model` field group.
    pub fn input_price(&self) -> Option<&str> {
        self.input_price.as_deref()
    }

    /// The matched model's price per output unit in USD, as the exact decimal Langfuse sent, read
    /// with the `model` field group.
    pub fn output_price(&self) -> Option<&str> {
        self.output_price.as_deref()
    }

    /// The matched model's total price per unit in USD, as the exact decimal Langfuse sent, read
    /// with the `model` field group.
    pub fn total_price(&self) -> Option<&str> {
        self.total_price.as_deref()
    }

    /// The name of the observation's trace, read with the `trace_context` field group.
    pub fn trace_name(&self) -> Option<&str> {
        self.trace_name.as_deref()
    }

    /// The tags of the observation's trace, read with the `trace_context` field group.
    pub fn tags(&self) -> Option<&[String]> {
        self.tags.as_deref()
    }

    /// The release of the observation's trace, read with the `trace_context` field group.
    pub fn release(&self) -> Option<&str> {
        self.release.as_deref()
    }
}

/// A score as Langfuse recorded it, read with [`Scores::get_many`](crate::Scores::get_many). The
/// core fields are always read; the others are `None` unless the query reads their
/// [field group](crate::ScoresQuery::fields), and also when the score has no value for them.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoreRecord {
    id: String,
    project_id: String,
    name: String,
    data_type: String,
    value: Value,
    source: String,
    timestamp: Timestamp,
    environment: String,
    created_at: Timestamp,
    updated_at: Timestamp,
    comment: Option<String>,
    config_id: Option<String>,
    metadata: Option<Value>,
    author_user_id: Option<String>,
    queue_id: Option<String>,
    subject: Option<ScoreSubject>,
}

impl ScoreRecord {
    /// The score's id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The id of the project the score belongs to.
    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    /// The score's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The score's data type: `NUMERIC`, `BOOLEAN`, `CATEGORICAL`, `TEXT` or `CORRECTION`.
    pub fn data_type(&self) -> &str {
        &self.data_type
    }

    /// The score's value as its data type has it: a number for `NUMERIC`, read with
    /// [`as_f64`](Value::as_f64); a JSON boolean for `BOOLEAN`, read with
    /// [`as_bool`](Value::as_bool); and a string for the others, read with
    /// [`as_str`](Value::as_str).
    pub fn value(&self) -> &Value {
        &self.value
    }

    /// Where the score came from: `API`, `ANNOTATION` or `EVAL`.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// When the score was given.
    pub fn timestamp(&self) -> Timestamp {
        self.timestamp
    }

    /// The score's environment.
    pub fn environment(&self) -> &str {
        &self.environment
    }

    /// When Langfuse stored the score.
    pub fn created_at(&self) -> Timestamp {
        self.created_at
    }

    /// When Langfuse last changed the score.
    pub fn updated_at(&self) -> Timestamp {
        self.updated_at
    }

    /// The score's comment, read with the `details` field group.
    pub fn comment(&self) -> Option<&str> {
        self.comment.as_deref()
    }

    /// The id of the score config the score was made with, read with the `details` field group.
    pub fn config_id(&self) -> Option<&str> {
        self.config_id.as_deref()
    }

    /// The score's metadata, read with the `details` field group.
    pub fn metadata(&self) -> Option<&Value> {
        self.metadata.as_ref()
    }

    /// The id of the user who gave the score, read with the `annotation` field group.
    pub fn author_user_id(&self) -> Option<&str> {
        self.author_user_id.as_deref()
    }

    /// The id of the annotation queue the score belongs to, read with the `annotation` field
    /// group.
    pub fn queue_id(&self) -> Option<&str> {
        self.queue_id.as_deref()
    }

    /// What the score evaluates, read with the `subject` field group.
    pub fn subject(&self) -> Option<&ScoreSubject> {
        self.subject.as_ref()
    }
}

/// What a [`ScoreRecord`] evaluates.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ScoreSubject {
    /// A trace.
    Trace {
        /// The trace's id.
        id: String,
    },
    /// An observation.
    Observation {
        /// The observation's id.
        id: String,
        /// The id of the observation's trace, when Langfuse has it.
        #[serde(rename = "traceId")]
        trace_id: Option<String>,
    },
    /// A session.
    Session {
        /// The session's id.
        id: String,
    },
    /// An experiment, or dataset run.
    Experiment {
        /// The experiment's id.
        id: String,
    },
    /// A kind of subject this version of the crate doesn't know.
    #[serde(other)]
    Unknown,
}

/// A score config as Langfuse stores it, read with
/// [`ScoreConfigs`](crate::ScoreConfigs): the data type of the scores made with it, and their
/// range or categories.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoreConfig {
    id: String,
    name: String,
    data_type: String,
    is_archived: bool,
    min_value: Option<f64>,
    max_value: Option<f64>,
    categories: Option<Vec<ScoreConfigCategory>>,
    description: Option<String>,
    project_id: String,
    created_at: Timestamp,
    updated_at: Timestamp,
}

impl ScoreConfig {
    /// The score config's id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The score config's name, which its scores share.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The data type of the scores made with it: `NUMERIC`, `BOOLEAN`, `CATEGORICAL` or `TEXT`.
    pub fn data_type(&self) -> &str {
        &self.data_type
    }

    /// Whether the score config is archived.
    pub fn is_archived(&self) -> bool {
        self.is_archived
    }

    /// The lowest value of a numeric score, or `None` for no limit.
    pub fn min_value(&self) -> Option<f64> {
        self.min_value
    }

    /// The highest value of a numeric score, or `None` for no limit.
    pub fn max_value(&self) -> Option<f64> {
        self.max_value
    }

    /// The categories of a categorical or boolean score, or none for other data types.
    pub fn categories(&self) -> &[ScoreConfigCategory] {
        self.categories.as_deref().unwrap_or_default()
    }

    /// The score config's description.
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    /// The id of the project the score config belongs to.
    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    /// When the score config was created.
    pub fn created_at(&self) -> Timestamp {
        self.created_at
    }

    /// When the score config was last changed.
    pub fn updated_at(&self) -> Timestamp {
        self.updated_at
    }
}

/// One of a [`ScoreConfig`]'s categories.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ScoreConfigCategory {
    value: f64,
    label: String,
}

impl ScoreConfigCategory {
    /// The category's value.
    pub fn value(&self) -> f64 {
        self.value
    }

    /// The category's label, which a categorical score's value is.
    pub fn label(&self) -> &str {
        &self.label
    }
}
