use laravel::time::Timestamp;
use opentelemetry::KeyValue;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::mask::Mask;

/// The environment Langfuse records experiment observations in, as the official SDKs do.
const ENVIRONMENT: &str = "sdk-experiment";

/// The experiment item an observation belongs to, which every observation in the item's trace
/// carries, including in the jobs its task dispatches.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ExperimentContext {
    id: String,
    run_name: String,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    metadata: Map<String, Value>,
    /// The dataset the item belongs to, for a dataset's item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dataset_id: Option<String>,
    item_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    item_metadata: Option<Map<String, Value>>,
    /// The item's task observation, unknown until it starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    root_observation_id: Option<String>,
}

impl ExperimentContext {
    pub(crate) fn new(
        id: String,
        run_name: String,
        metadata: Map<String, Value>,
        dataset_id: Option<String>,
        item_id: String,
        item_metadata: Option<Map<String, Value>>,
    ) -> Self {
        Self {
            id,
            run_name,
            metadata,
            dataset_id,
            item_id,
            item_metadata,
            root_observation_id: None,
        }
    }

    /// This context once the item's task observation `id` has started.
    pub(crate) fn with_root_observation(self, id: String) -> Self {
        Self {
            root_observation_id: Some(id),
            ..self
        }
    }

    /// The span attributes Langfuse reads the experiment from, with the metadata rewritten by
    /// `mask`.
    pub(crate) fn into_key_values(self, mask: &Mask) -> impl Iterator<Item = KeyValue> {
        let metadata = |key: &'static str, metadata: Map<String, Value>| {
            KeyValue::new(key, Value::Object(mask.apply_to_metadata(metadata)).to_string())
        };

        [
            Some(KeyValue::new("langfuse.environment", ENVIRONMENT)),
            Some(KeyValue::new("langfuse.experiment.id", self.id)),
            Some(KeyValue::new("langfuse.experiment.name", self.run_name)),
            (!self.metadata.is_empty()).then(|| metadata("langfuse.experiment.metadata", self.metadata)),
            self.dataset_id
                .map(|dataset_id| KeyValue::new("langfuse.experiment.dataset.id", dataset_id)),
            Some(KeyValue::new("langfuse.experiment.item.id", self.item_id)),
            self.item_metadata
                .map(|item_metadata| metadata("langfuse.experiment.item.metadata", item_metadata)),
            self.root_observation_id
                .map(|id| KeyValue::new("langfuse.experiment.item.root_observation_id", id)),
        ]
        .into_iter()
        .flatten()
    }
}

/// What an experiment item's run and task observations record beyond its [`ExperimentContext`]:
/// the experiment's description, the output the item expects and, for an item of a dataset
/// snapshot fetched at a version, that version.
#[derive(Debug, Clone)]
pub(crate) struct ItemRecord {
    pub(crate) description: Option<String>,
    pub(crate) expected_output: Option<Value>,
    pub(crate) version: Option<Timestamp>,
}

impl ItemRecord {
    /// The span attributes Langfuse reads these from, with the expected output rewritten by `mask`.
    pub(crate) fn key_values(&self, mask: &Mask) -> impl Iterator<Item = KeyValue> {
        let expected_output = self.expected_output.clone().map(|expected| {
            let text = match mask.apply(expected) {
                Value::String(text) => text,
                expected => expected.to_string(),
            };
            KeyValue::new("langfuse.experiment.item.expected_output", text)
        });

        [
            self.description
                .clone()
                .map(|description| KeyValue::new("langfuse.experiment.description", description)),
            expected_output,
            self.version
                .map(|version| KeyValue::new("langfuse.experiment.item.version", version.to_string())),
        ]
        .into_iter()
        .flatten()
    }
}
