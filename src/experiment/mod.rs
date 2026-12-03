mod builder;
mod context;
mod evaluation;
mod result;
mod runner;

use std::collections::BTreeMap;
use std::sync::Arc;

use laravel::time::Timestamp;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub use builder::{ExperimentBuilder, ExperimentTask};
pub(crate) use context::{ExperimentContext, ItemRecord};
pub use evaluation::{EvaluatorInput, IntoScores};
pub use result::{EvaluatorFailure, ExperimentResult, ItemFailure, ItemResult};

use crate::datasets::DatasetItem;

/// An item an experiment runs its task on: an input, the output expected for it and its metadata,
/// such as `ExperimentItem::new("France").expected_output("Paris")`.
///
/// The task receives the item, so it reads them from the fields.
#[derive(Debug, Clone, PartialEq)]
pub struct ExperimentItem {
    /// What the task starts from. `Value::Null` counts as no input, so the item fails without
    /// running the task.
    pub input: Value,
    /// The output the task should produce.
    pub expected_output: Option<Value>,
    /// The item's metadata. An object is recorded on the item's observations; other values are
    /// only passed to the task.
    pub metadata: Option<Value>,
    id: Option<String>,
    /// The dataset it's an item of, for an item of a dataset snapshot.
    dataset: Option<Arc<DatasetSource>>,
    /// Why each field given a value that can't be represented as JSON fails the item.
    unrepresentable: BTreeMap<&'static str, String>,
}

/// The Langfuse dataset an experiment's items come from, as of the version they were fetched at.
#[derive(Debug, PartialEq)]
pub(crate) struct DatasetSource {
    pub(crate) id: String,
    pub(crate) version: Option<Timestamp>,
}

impl ExperimentItem {
    /// An item with `input`. An input that can't be represented as JSON fails the item without
    /// running the task.
    pub fn new(input: impl Serialize) -> Self {
        let mut item = Self {
            input: Value::Null,
            expected_output: None,
            metadata: None,
            id: None,
            dataset: None,
            unrepresentable: BTreeMap::new(),
        };
        item.input = item.json("input", input).unwrap_or_default();
        item
    }

    /// The experiment item for `item` of the dataset `dataset`, identified by the item's id.
    fn from_dataset(item: &DatasetItem, dataset: &Arc<DatasetSource>) -> Self {
        Self {
            input: item.input().cloned().unwrap_or_default(),
            expected_output: item.expected_output().cloned(),
            metadata: item.metadata().cloned(),
            id: Some(item.id().to_owned()),
            dataset: Some(dataset.clone()),
            unrepresentable: BTreeMap::new(),
        }
    }

    /// The output the task should produce. One that can't be represented as JSON fails the item
    /// without running the task.
    pub fn expected_output(mut self, expected_output: impl Serialize) -> Self {
        self.expected_output = self.json("expected output", expected_output);
        self
    }

    /// The item's metadata, such as `json!({"region": "europe"})`. Metadata that can't be
    /// represented as JSON fails the item without running the task.
    pub fn metadata(mut self, metadata: impl Serialize) -> Self {
        self.metadata = self.json("metadata", metadata);
        self
    }

    /// `value` as JSON, or `None`, recording why the item fails, when it can't be represented as
    /// JSON.
    fn json(&mut self, field: &'static str, value: impl Serialize) -> Option<Value> {
        self.unrepresentable.remove(field);
        serde_json::to_value(value)
            .inspect_err(|error| {
                let problem = format!("the experiment item's {field} can't be represented as JSON: {error}");
                self.unrepresentable.insert(field, problem);
            })
            .ok()
    }

    /// Why the item fails without running the task, if a value given to it can't be represented
    /// as JSON.
    fn unrepresentable(&self) -> Option<&str> {
        self.unrepresentable.values().next().map(String::as_str)
    }

    /// The id Langfuse identifies the item by in the experiment's results. Without one it's the
    /// first 16 hex digits of the SHA-256 of the input: of a string's own text, or of any other
    /// value's compact JSON. A blank id fails the item without running the task.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// The id set with [`id`](Self::id), or the one derived from the input.
    fn resolved_id(&self) -> String {
        if let Some(id) = &self.id {
            return id.clone();
        }

        match &self.input {
            Value::String(text) => short_hash(text),
            input => short_hash(input.to_string()),
        }
    }
}

/// The first 16 lowercase hex digits of the SHA-256 of `bytes`.
fn short_hash(bytes: impl AsRef<[u8]>) -> String {
    Sha256::digest(bytes)[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
