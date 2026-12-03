use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::observation::payload;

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
        }
    }

    /// Describes the dataset.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// The dataset's metadata, or none with a warning when it can't be represented as JSON.
    pub fn metadata(mut self, metadata: impl Serialize) -> Self {
        self.metadata = payload(metadata);
        self
    }

    /// The JSON Schema every item's input must match, which Langfuse checks for new and existing
    /// items.
    pub fn input_schema(mut self, schema: impl Serialize) -> Self {
        self.input_schema = payload(schema);
        self
    }

    /// The JSON Schema every item's expected output must match, which Langfuse checks for new and
    /// existing items.
    pub fn expected_output_schema(mut self, schema: impl Serialize) -> Self {
        self.expected_output_schema = payload(schema);
        self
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
