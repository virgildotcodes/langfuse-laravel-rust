use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::Error;

/// A dataset to create with [`Datasets::create`](crate::Datasets::create). Its metadata and
/// schemas are stored as given: the provider's mask isn't applied to them.
///
/// ```
/// use langfuse::NewDataset;
/// use serde_json::json;
///
/// let dataset = NewDataset::new("support-qa")
///     .description("Questions customers asked support")
///     .metadata(json!({"team": "support"}))
///     .input_schema(json!({"type": "object", "required": ["question"]}));
/// ```
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewDataset {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_schema: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_output_schema: Option<Value>,
    #[serde(skip)]
    invalid: Option<String>,
}

impl NewDataset {
    /// A dataset named `name`, including any folders, such as `evals/support-qa`.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: None,
            metadata: None,
            input_schema: None,
            expected_output_schema: None,
            invalid: None,
        }
    }

    /// Describes the dataset.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// The dataset's metadata. Metadata that can't be represented as JSON fails
    /// [`create`](crate::Datasets::create) with [`Error::InvalidPayload`].
    pub fn metadata(mut self, metadata: impl Serialize) -> Self {
        self.metadata = json(metadata, "dataset's metadata", &mut self.invalid);
        self
    }

    /// The JSON Schema every item's input must match, which Langfuse checks for new and existing
    /// items. A schema that can't be represented as JSON fails [`create`](crate::Datasets::create)
    /// with [`Error::InvalidPayload`].
    pub fn input_schema(mut self, schema: impl Serialize) -> Self {
        self.input_schema = json(schema, "dataset's input schema", &mut self.invalid);
        self
    }

    /// The JSON Schema every item's expected output must match, which Langfuse checks for new and
    /// existing items. A schema that can't be represented as JSON fails
    /// [`create`](crate::Datasets::create) with [`Error::InvalidPayload`].
    pub fn expected_output_schema(mut self, schema: impl Serialize) -> Self {
        self.expected_output_schema = json(schema, "dataset's expected output schema", &mut self.invalid);
        self
    }

    /// [`Error::InvalidPayload`] when a payload it was given can't be represented as JSON.
    pub(crate) fn check(&self) -> Result<(), Error> {
        check(self.invalid.as_ref())
    }
}

/// A Langfuse dataset, the items an experiment runs on.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Dataset {
    id: String,
    name: String,
    description: Option<String>,
    metadata: Option<Value>,
    input_schema: Option<Value>,
    expected_output_schema: Option<Value>,
    project_id: String,
    created_at: Timestamp,
    updated_at: Timestamp,
}

impl Dataset {
    /// The dataset's id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The dataset's name, including any folders.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The dataset's description.
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    /// The dataset's metadata.
    pub fn metadata(&self) -> Option<&Value> {
        self.metadata.as_ref()
    }

    /// The JSON Schema every item's input must match.
    pub fn input_schema(&self) -> Option<&Value> {
        self.input_schema.as_ref()
    }

    /// The JSON Schema every item's expected output must match.
    pub fn expected_output_schema(&self) -> Option<&Value> {
        self.expected_output_schema.as_ref()
    }

    /// The id of the project the dataset belongs to.
    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    /// When the dataset was created.
    pub fn created_at(&self) -> Timestamp {
        self.created_at
    }

    /// When the dataset was last changed.
    pub fn updated_at(&self) -> Timestamp {
        self.updated_at
    }
}

/// A dataset item to create, or to update when an item with its [`id`](Self::id) exists, with
/// [`Datasets::upsert_item`](crate::Datasets::upsert_item). An update changes the fields it sets;
/// a field it leaves out, or sets to JSON null, keeps its stored value. Its payloads are stored as
/// given: the provider's mask isn't applied to them.
///
/// ```
/// use langfuse::{DatasetItemStatus, NewDatasetItem};
/// use serde_json::json;
///
/// let item = NewDatasetItem::new("support-qa")
///     .id("refund-delay")
///     .input(json!({"question": "Where is my refund?"}))
///     .expected_output("Refunds arrive within 3 business days.")
///     .status(DatasetItemStatus::Active);
/// ```
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewDatasetItem {
    dataset_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_output: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_trace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_observation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<DatasetItemStatus>,
    #[serde(skip)]
    invalid: Option<String>,
}

impl NewDatasetItem {
    /// An item of the dataset `dataset_name`, which gets a new id unless it's given
    /// [`id`](Self::id).
    pub fn new(dataset_name: impl Into<String>) -> Self {
        Self {
            dataset_name: dataset_name.into(),
            id: None,
            input: None,
            expected_output: None,
            metadata: None,
            source_trace_id: None,
            source_observation_id: None,
            status: None,
            invalid: None,
        }
    }

    /// The item's id, of at most 255 characters, which updates the item with this id. Ids are
    /// unique across the project's datasets.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// The input an experiment's task gets. An input that can't be represented as JSON fails
    /// [`upsert_item`](crate::Datasets::upsert_item) with [`Error::InvalidPayload`].
    pub fn input(mut self, input: impl Serialize) -> Self {
        self.input = json(input, "dataset item's input", &mut self.invalid);
        self
    }

    /// The output the task is expected to give. An output that can't be represented as JSON fails
    /// [`upsert_item`](crate::Datasets::upsert_item) with [`Error::InvalidPayload`].
    pub fn expected_output(mut self, expected_output: impl Serialize) -> Self {
        self.expected_output = json(expected_output, "dataset item's expected output", &mut self.invalid);
        self
    }

    /// The item's metadata. Metadata that can't be represented as JSON fails
    /// [`upsert_item`](crate::Datasets::upsert_item) with [`Error::InvalidPayload`].
    pub fn metadata(mut self, metadata: impl Serialize) -> Self {
        self.metadata = json(metadata, "dataset item's metadata", &mut self.invalid);
        self
    }

    /// The trace the item was made from.
    pub fn source_trace_id(mut self, trace_id: impl Into<String>) -> Self {
        self.source_trace_id = Some(trace_id.into());
        self
    }

    /// The observation the item was made from.
    pub fn source_observation_id(mut self, observation_id: impl Into<String>) -> Self {
        self.source_observation_id = Some(observation_id.into());
        self
    }

    /// The item's status, which is [`Active`](DatasetItemStatus::Active) for a new item unless
    /// it's set.
    pub fn status(mut self, status: DatasetItemStatus) -> Self {
        self.status = Some(status);
        self
    }

    /// The name of the item's dataset.
    pub(crate) fn dataset_name(&self) -> &str {
        &self.dataset_name
    }

    /// [`Error::InvalidPayload`] when a payload it was given can't be represented as JSON.
    pub(crate) fn check(&self) -> Result<(), Error> {
        check(self.invalid.as_ref())
    }
}

/// `value` as JSON, or `None` when it can't be represented as JSON, noting why in `invalid`, the
/// first time, so the write fails rather than leave out what was given.
fn json(value: impl Serialize, what: &str, invalid: &mut Option<String>) -> Option<Value> {
    serde_json::to_value(value)
        .inspect_err(|error| {
            invalid.get_or_insert_with(|| format!("the {what} can't be represented as JSON: {error}"));
        })
        .ok()
}

fn check(invalid: Option<&String>) -> Result<(), Error> {
    match invalid {
        Some(problem) => Err(Error::InvalidPayload(problem.clone())),
        None => Ok(()),
    }
}

/// A dataset item's status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum DatasetItemStatus {
    /// The item is active, as new items are.
    Active,
    /// The item is archived.
    Archived,
}

/// An item of a Langfuse dataset: an input, the output expected for it, and its metadata.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatasetItem {
    id: String,
    status: DatasetItemStatus,
    input: Option<Value>,
    expected_output: Option<Value>,
    metadata: Option<Value>,
    source_trace_id: Option<String>,
    source_observation_id: Option<String>,
    dataset_id: String,
    dataset_name: String,
    created_at: Timestamp,
    updated_at: Timestamp,
    version: Option<Timestamp>,
    media_references: Option<Value>,
}

impl DatasetItem {
    /// The item's id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The item's status.
    pub fn status(&self) -> DatasetItemStatus {
        self.status
    }

    /// The input an experiment's task gets.
    pub fn input(&self) -> Option<&Value> {
        self.input.as_ref()
    }

    /// The output the task is expected to give.
    pub fn expected_output(&self) -> Option<&Value> {
        self.expected_output.as_ref()
    }

    /// The item's metadata.
    pub fn metadata(&self) -> Option<&Value> {
        self.metadata.as_ref()
    }

    /// The trace the item was made from.
    pub fn source_trace_id(&self) -> Option<&str> {
        self.source_trace_id.as_deref()
    }

    /// The observation the item was made from.
    pub fn source_observation_id(&self) -> Option<&str> {
        self.source_observation_id.as_deref()
    }

    /// The id of the item's dataset.
    pub fn dataset_id(&self) -> &str {
        &self.dataset_id
    }

    /// The name of the item's dataset.
    pub fn dataset_name(&self) -> &str {
        &self.dataset_name
    }

    /// When the item was created.
    pub fn created_at(&self) -> Timestamp {
        self.created_at
    }

    /// When the item was last changed.
    pub fn updated_at(&self) -> Timestamp {
        self.updated_at
    }

    /// When this version of the item became current, where Langfuse versions items.
    pub fn version(&self) -> Option<Timestamp> {
        self.version
    }

    /// The Langfuse media references in the item's input, expected output and metadata, as
    /// Langfuse sent them.
    pub fn media_references(&self) -> Option<&Value> {
        self.media_references.as_ref()
    }
}

/// A dataset with every item it had at one [`version`](Self::version), from
/// [`Datasets::get`](crate::Datasets::get).
#[derive(Debug, Clone, PartialEq)]
pub struct DatasetSnapshot {
    pub(crate) dataset: Dataset,
    pub(crate) version: Option<Timestamp>,
    pub(crate) items: Vec<DatasetItem>,
}

impl DatasetSnapshot {
    /// The dataset.
    pub fn dataset(&self) -> &Dataset {
        &self.dataset
    }

    /// The time the items are as they were at, or `None` for their latest versions.
    pub fn version(&self) -> Option<Timestamp> {
        self.version
    }

    /// The dataset's items, in Langfuse's order.
    pub fn items(&self) -> &[DatasetItem] {
        &self.items
    }

    /// The latest items of the dataset `name`, for [`Langfuse::with_dataset`](crate::Langfuse::with_dataset)
    /// to serve in tests, as Langfuse would store `items`. Every item belongs to this dataset,
    /// whatever dataset it names, and is active unless it says otherwise. Items without an id are
    /// numbered by position: `item-1`, `item-2`, and so on. The dataset's id is its name unless
    /// it's given [`with_id`](Self::with_id), its project id is empty, and every timestamp is the
    /// Unix epoch.
    ///
    /// ```
    /// use langfuse::{DatasetSnapshot, NewDatasetItem};
    ///
    /// let capitals = DatasetSnapshot::stub(
    ///     "capitals",
    ///     [NewDatasetItem::new("capitals").id("france").input("France").expected_output("Paris")],
    /// );
    ///
    /// assert_eq!(capitals.items()[0].expected_output(), Some(&"Paris".into()));
    /// ```
    pub fn stub(name: impl Into<String>, items: impl IntoIterator<Item = NewDatasetItem>) -> Self {
        let name = name.into();
        let items = items
            .into_iter()
            .enumerate()
            .map(|(index, item)| DatasetItem {
                id: item.id.unwrap_or_else(|| format!("item-{}", index + 1)),
                status: item.status.unwrap_or(DatasetItemStatus::Active),
                input: item.input,
                expected_output: item.expected_output,
                metadata: item.metadata,
                source_trace_id: item.source_trace_id,
                source_observation_id: item.source_observation_id,
                dataset_id: name.clone(),
                dataset_name: name.clone(),
                created_at: Timestamp::UNIX_EPOCH,
                updated_at: Timestamp::UNIX_EPOCH,
                version: None,
                media_references: None,
            })
            .collect();
        let dataset = Dataset {
            id: name.clone(),
            name,
            description: None,
            metadata: None,
            input_schema: None,
            expected_output_schema: None,
            project_id: String::new(),
            created_at: Timestamp::UNIX_EPOCH,
            updated_at: Timestamp::UNIX_EPOCH,
        };

        Self {
            dataset,
            version: None,
            items,
        }
    }

    /// The stubbed dataset with the id `id`, which a stable experiment id is derived from, in
    /// place of its name.
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.dataset.id = id.into();
        for item in &mut self.items {
            item.dataset_id.clone_from(&self.dataset.id);
        }
        self
    }
}
