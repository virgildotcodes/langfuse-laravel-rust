mod builder;
mod context;
mod result;
mod runner;

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub use builder::{ExperimentBuilder, ExperimentTask};
pub(crate) use context::{ExperimentContext, ItemRecord};
pub use result::{ExperimentResult, ItemFailure, ItemResult};

use crate::observation::payload;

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
}

impl ExperimentItem {
    /// An item with `input`, which counts as no input when it can't be represented as JSON.
    pub fn new(input: impl Serialize) -> Self {
        Self {
            input: payload(input).unwrap_or_default(),
            expected_output: None,
            metadata: None,
            id: None,
        }
    }

    /// The output the task should produce, or none with a warning when it can't be represented as
    /// JSON.
    pub fn expected_output(mut self, expected_output: impl Serialize) -> Self {
        self.expected_output = payload(expected_output);
        self
    }

    /// The item's metadata, such as `json!({"region": "europe"})`, or none with a warning when it
    /// can't be represented as JSON.
    pub fn metadata(mut self, metadata: impl Serialize) -> Self {
        self.metadata = payload(metadata);
        self
    }

    /// The id Langfuse identifies the item by in the experiment's results. Without one it's the
    /// first 16 hex digits of the SHA-256 of the input: of a string's own text, or of any other
    /// value's compact JSON.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// The id set with [`id`](Self::id), or the one derived from the input.
    fn resolved_id(&self) -> String {
        if let Some(id) = &self.id {
            return id.clone();
        }

        let hashed = match &self.input {
            Value::String(text) => Sha256::digest(text),
            input => Sha256::digest(input.to_string()),
        };
        hashed[..8].iter().map(|byte| format!("{byte:02x}")).collect()
    }
}
