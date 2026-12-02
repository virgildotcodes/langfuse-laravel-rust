use std::collections::BTreeMap;

use laravel::context::{self, Context};
use opentelemetry::{Array, KeyValue, StringValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::state::payload;
use crate::mask::Mask;

/// The longest propagated value Langfuse accepts, in characters, as the official SDKs enforce.
const PROPAGATED_LIMIT: usize = 200;

/// The hidden Laravel context value that holds the current request's trace attributes.
const REQUEST_KEY: &str = "langfuse.trace_attributes";

/// Attributes of the trace an observation belongs to, such as the user and session it's for.
///
/// Langfuse reads them from every observation, so set them for a whole block of work with
/// [`Langfuse::propagate`](crate::Langfuse::propagate), for the rest of a request with
/// [`Langfuse::identify`](crate::Langfuse::identify) and its siblings, or on one observation with
/// `trace_attributes`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TraceAttributes {
    #[serde(skip_serializing_if = "Option::is_none")]
    user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    trace_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    metadata: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    public: bool,
}

impl TraceAttributes {
    /// No attributes, to add to with the setters below.
    pub fn new() -> Self {
        Self::default()
    }

    /// The user the trace is for.
    pub fn user_id(mut self, user_id: impl Into<String>) -> Self {
        self.user_id = Some(user_id.into());
        self
    }

    /// The session, such as a conversation, that groups the trace with others.
    pub fn session_id(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }

    /// Adds tags to filter traces by.
    pub fn tags<S: Into<String>>(mut self, tags: impl IntoIterator<Item = S>) -> Self {
        add_tags(&mut self.tags, tags.into_iter().map(Into::into));
        self
    }

    /// The trace's name, which otherwise comes from its first observation.
    pub fn trace_name(mut self, name: impl Into<String>) -> Self {
        self.trace_name = Some(name.into());
        self
    }

    /// The version of the application code, such as a prompt or agent revision.
    pub fn version(mut self, version: impl Into<String>) -> Self {
        self.version = Some(version.into());
        self
    }

    /// Adds a trace metadata value. Strings are sent as they are and other values as JSON.
    pub fn metadata(mut self, key: impl Into<String>, value: impl Serialize) -> Self {
        if let Some(value) = payload(value) {
            self.metadata.insert(key.into(), value);
        }
        self
    }

    /// Makes the trace viewable by anyone with its link.
    pub fn public(mut self) -> Self {
        self.public = true;
        self
    }
}

impl TraceAttributes {
    /// These attributes with `inner`'s on top: its values replace these, its tags are added and
    /// its metadata replaces values key by key.
    pub(crate) fn merge(mut self, inner: Self) -> Self {
        self.user_id = inner.user_id.or(self.user_id);
        self.session_id = inner.session_id.or(self.session_id);
        add_tags(&mut self.tags, inner.tags);
        self.trace_name = inner.trace_name.or(self.trace_name);
        self.version = inner.version.or(self.version);
        self.metadata.extend(inner.metadata);
        self.public |= inner.public;
        self
    }

    /// The trace name these attributes set, or `name`.
    pub(crate) fn trace_name_or(&self, name: &str) -> String {
        self.trace_name.as_deref().unwrap_or(name).to_owned()
    }

    /// These attributes without the values too long to propagate, dropped with a warning.
    pub(crate) fn within_propagation_limit(mut self) -> Self {
        let fits = |what: &str, value: &str| {
            let fits = value.chars().count() <= PROPAGATED_LIMIT;
            if !fits {
                tracing::warn!(
                    target: "langfuse",
                    "the propagated {what} is longer than {PROPAGATED_LIMIT} characters, so it's dropped"
                );
            }
            fits
        };

        self.user_id = self.user_id.filter(|user_id| fits("user id", user_id));
        self.session_id = self.session_id.filter(|session_id| fits("session id", session_id));
        self.tags.retain(|tag| fits("tag", tag));
        self.trace_name = self.trace_name.filter(|name| fits("trace name", name));
        self.version = self.version.filter(|version| fits("version", version));
        self.metadata
            .retain(|key, value| fits(&format!("trace metadata value `{key}`"), &metadata_text(value)));
        self
    }

    /// The span attributes Langfuse reads these from, with the metadata rewritten by `mask`.
    pub(crate) fn into_key_values(self, mask: &Mask) -> impl Iterator<Item = KeyValue> {
        let tags = (!self.tags.is_empty()).then(|| {
            let tags = self.tags.into_iter().map(StringValue::from).collect();
            KeyValue::new("langfuse.trace.tags", opentelemetry::Value::Array(Array::String(tags)))
        });
        let metadata = metadata_attributes("langfuse.trace.metadata", self.metadata, mask);

        [
            self.user_id.map(|user_id| KeyValue::new("user.id", user_id)),
            self.session_id
                .map(|session_id| KeyValue::new("session.id", session_id)),
            tags,
            self.trace_name.map(|name| KeyValue::new("langfuse.trace.name", name)),
            self.version.map(|version| KeyValue::new("langfuse.version", version)),
            self.public.then(|| KeyValue::new("langfuse.trace.public", true)),
        ]
        .into_iter()
        .flatten()
        .chain(metadata)
    }
}

/// The trace attributes set for the current request with [`add_request_wide`], or none outside
/// the application.
pub(crate) fn request_wide() -> TraceAttributes {
    Context::current()
        .and_then(|_| context::get_hidden(REQUEST_KEY))
        .unwrap_or_default()
}

/// Adds `attributes` to the current request's, so every observation started later in the request,
/// including in its queued jobs, carries them. `setter` names the caller in the warning logged
/// outside the application, where there's no request to add them to.
pub(crate) fn add_request_wide(setter: &str, attributes: TraceAttributes) {
    if Context::current().is_none() {
        tracing::warn!(
            target: "langfuse",
            "`Langfuse::{setter}` was called outside the application, such as in a task spawned with \
             `tokio::spawn`, so it's ignored"
        );
        return;
    }

    let attributes = request_wide().merge(attributes.within_propagation_limit());
    context::add_hidden(REQUEST_KEY, attributes);
}

fn add_tags(tags: &mut Vec<String>, new: impl IntoIterator<Item = String>) {
    for tag in new {
        if !tags.contains(&tag) {
            tags.push(tag);
        }
    }
}

/// `metadata`, rewritten by `mask`, as the attributes Langfuse reads it from: one per key under
/// `prefix`, or one at `prefix` when the mask replaces the whole object, such as when it fails.
pub(crate) fn metadata_attributes(
    prefix: &'static str,
    metadata: BTreeMap<String, Value>,
    mask: &Mask,
) -> Vec<KeyValue> {
    if metadata.is_empty() {
        return Vec::new();
    }

    match mask.apply(Value::Object(metadata.into_iter().collect())) {
        Value::Object(metadata) => metadata
            .iter()
            .map(|(key, value)| KeyValue::new(format!("{prefix}.{key}"), metadata_text(value)))
            .collect(),
        masked => vec![KeyValue::new(prefix, metadata_text(&masked))],
    }
}

/// `value` as Langfuse stores metadata from this SDK: strings unquoted, anything else as JSON.
fn metadata_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        value => value.to_string(),
    }
}
