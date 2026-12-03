use std::collections::BTreeMap;

use opentelemetry::trace::SpanId;
use opentelemetry_sdk::trace::SpanData;
use serde_json::Value;

use crate::observation::Kind;
use crate::score::ScoreValue;

/// A finished observation that [`Langfuse::fake`](crate::Langfuse::fake) recorded, as Langfuse
/// would receive it.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedObservation {
    name: String,
    kind: Kind,
    trace_id: String,
    id: String,
    parent_id: Option<String>,
    input: Option<Value>,
    output: Option<Value>,
    attributes: BTreeMap<String, String>,
}

impl RecordedObservation {
    /// The observation's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The observation's type.
    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// The hex id of its trace.
    pub fn trace_id(&self) -> &str {
        &self.trace_id
    }

    /// Its hex id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The hex id of the observation, or host span, it's nested under, if any.
    pub fn parent_id(&self) -> Option<&str> {
        self.parent_id.as_deref()
    }

    /// What the observed work started from.
    pub fn input(&self) -> Option<&Value> {
        self.input.as_ref()
    }

    /// What the observed work produced.
    pub fn output(&self) -> Option<&Value> {
        self.output.as_ref()
    }

    /// The model a generation or embedding called.
    pub fn model(&self) -> Option<&str> {
        self.attribute("langfuse.observation.model.name")
    }

    /// The metadata value for `key` as it's sent: strings as they are and other values as JSON.
    pub fn metadata(&self, key: &str) -> Option<&str> {
        self.attribute(&format!("langfuse.observation.metadata.{key}"))
    }

    /// The user its trace is for.
    pub fn user_id(&self) -> Option<&str> {
        self.attribute("user.id")
    }

    /// The session its trace belongs to.
    pub fn session_id(&self) -> Option<&str> {
        self.attribute("session.id")
    }

    /// Its level when it didn't simply finish: `ERROR` when its work failed, or `WARNING` when it
    /// was dropped before its work finished.
    pub fn level(&self) -> Option<&str> {
        self.attribute("langfuse.observation.level")
    }

    /// Why it failed or was dropped, with its [`level`](Self::level).
    pub fn status_message(&self) -> Option<&str> {
        self.attribute("langfuse.observation.status_message")
    }

    /// The environment Langfuse records it in, such as `sdk-experiment` for an experiment's.
    pub fn environment(&self) -> Option<&str> {
        self.attribute("langfuse.environment")
    }

    /// The id of the experiment it was recorded in, if any.
    pub fn experiment_id(&self) -> Option<&str> {
        self.attribute("langfuse.experiment.id")
    }

    /// The id of the experiment item it was recorded for, if any: the dataset item's id, or the
    /// local item's.
    pub fn experiment_item_id(&self) -> Option<&str> {
        self.attribute("langfuse.experiment.item.id")
    }

    /// The value of any attribute Langfuse reads, such as `langfuse.experiment.dataset.id`, as
    /// text: strings as they are and other values in their usual notation, such as `true`.
    pub fn attribute(&self, key: &str) -> Option<&str> {
        self.attributes.get(key).map(String::as_str)
    }
}

impl RecordedObservation {
    /// The observation as Langfuse would read it from `span`'s attributes.
    pub(super) fn from_span(span: &SpanData) -> Self {
        let attributes: BTreeMap<String, String> = span
            .attributes
            .iter()
            .map(|attribute| (attribute.key.to_string(), attribute.value.as_str().into_owned()))
            .collect();
        let json = |key: &str| attributes.get(key).and_then(|json| serde_json::from_str(json).ok());
        let kind = attributes
            .get("langfuse.observation.type")
            .and_then(|kind| Kind::ALL.into_iter().find(|candidate| candidate.as_str() == kind))
            .expect("every observation records its type");

        Self {
            name: span.name.to_string(),
            kind,
            trace_id: span.span_context.trace_id().to_string(),
            id: span.span_context.span_id().to_string(),
            parent_id: (span.parent_span_id != SpanId::INVALID).then(|| span.parent_span_id.to_string()),
            input: json("langfuse.observation.input"),
            output: json("langfuse.observation.output"),
            attributes,
        }
    }
}

/// A score that [`Langfuse::fake`](crate::Langfuse::fake) recorded, as Langfuse would receive it.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedScore {
    name: String,
    value: ScoreValue,
    trace_id: Option<String>,
    observation_id: Option<String>,
    dataset_run_id: Option<String>,
    config_id: Option<String>,
}

impl RecordedScore {
    /// The score's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The score's value.
    pub fn value(&self) -> &ScoreValue {
        &self.value
    }

    /// The hex id of the trace it scores, or of the observation's trace.
    pub fn trace_id(&self) -> Option<&str> {
        self.trace_id.as_deref()
    }

    /// The hex id of the observation it scores.
    pub fn observation_id(&self) -> Option<&str> {
        self.observation_id.as_deref()
    }

    /// The id of the dataset run, which is the experiment, it scores.
    pub fn dataset_run_id(&self) -> Option<&str> {
        self.dataset_run_id.as_deref()
    }

    /// The id of the score config it was sent with.
    pub fn config_id(&self) -> Option<&str> {
        self.config_id.as_deref()
    }
}

impl RecordedScore {
    /// The score as Langfuse would read it from `body`, a body the scores endpoint accepts.
    pub(super) fn from_body(body: &Value) -> Self {
        let text = |key: &str| body[key].as_str().map(str::to_owned);
        let value = &body["value"];
        let value = match body["dataType"].as_str() {
            Some("NUMERIC") => value.as_f64().map(ScoreValue::Numeric),
            Some("BOOLEAN") => value.as_u64().map(|value| ScoreValue::Boolean(value == 1)),
            Some("CATEGORICAL") => value.as_str().map(|value| ScoreValue::Categorical(value.to_owned())),
            Some("TEXT") => value.as_str().map(|value| ScoreValue::Text(value.to_owned())),
            _ => None,
        }
        .expect("every score records a value of its data type");

        Self {
            name: text("name").expect("every score records its name"),
            value,
            trace_id: text("traceId"),
            observation_id: text("observationId"),
            dataset_run_id: text("datasetRunId"),
            config_id: text("configId"),
        }
    }
}
