use std::collections::BTreeMap;

use opentelemetry::trace::SpanId;
use opentelemetry_sdk::trace::SpanData;
use serde_json::Value;

use crate::observation::Kind;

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
    model: Option<String>,
    metadata: BTreeMap<String, String>,
    user_id: Option<String>,
    session_id: Option<String>,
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
        self.model.as_deref()
    }

    /// The metadata value for `key` as it's sent: strings as they are and other values as JSON.
    pub fn metadata(&self, key: &str) -> Option<&str> {
        self.metadata.get(key).map(String::as_str)
    }

    /// The user its trace is for.
    pub fn user_id(&self) -> Option<&str> {
        self.user_id.as_deref()
    }

    /// The session its trace belongs to.
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }
}

impl RecordedObservation {
    /// The observation as Langfuse would read it from `span`'s attributes.
    pub(super) fn from_span(span: &SpanData) -> Self {
        let text = |key: &str| {
            span.attributes
                .iter()
                .find(|attribute| attribute.key.as_str() == key)
                .map(|attribute| attribute.value.as_str().into_owned())
        };
        let json = |key: &str| text(key).and_then(|json| serde_json::from_str(&json).ok());
        let kind = text("langfuse.observation.type")
            .and_then(|kind| Kind::ALL.into_iter().find(|candidate| candidate.as_str() == kind))
            .expect("every observation records its type");
        let metadata = span
            .attributes
            .iter()
            .filter_map(|attribute| {
                let key = attribute.key.as_str().strip_prefix("langfuse.observation.metadata.")?;
                Some((key.to_owned(), attribute.value.as_str().into_owned()))
            })
            .collect();

        Self {
            name: span.name.to_string(),
            kind,
            trace_id: span.span_context.trace_id().to_string(),
            id: span.span_context.span_id().to_string(),
            parent_id: (span.parent_span_id != SpanId::INVALID).then(|| span.parent_span_id.to_string()),
            input: json("langfuse.observation.input"),
            output: json("langfuse.observation.output"),
            model: text("langfuse.observation.model.name"),
            metadata,
            user_id: text("user.id"),
            session_id: text("session.id"),
        }
    }
}
