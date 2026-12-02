use std::time::SystemTime;

use laravel::time::Timestamp;
use opentelemetry::trace::TraceId;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::ingestion::Ingestion;
use crate::observation::{is_sampled, payload};

/// The longest text score Langfuse accepts, in characters.
const MAX_TEXT_LENGTH: usize = 500;

/// An evaluation of a trace, an observation or a session, such as a user's feedback or an
/// evaluator's grade: `langfuse.score(Score::numeric("helpfulness", 0.9).trace(trace_id))`.
///
/// Scores of observations are usually sent with [`Observation::score`](crate::Observation::score)
/// and [`Observation::score_trace`](crate::Observation::score_trace), which target the observation
/// and its trace.
#[derive(Debug, Clone)]
#[must_use = "a score is only sent with `langfuse.score(..)` or an observation's `score(..)`"]
pub struct Score {
    pub(crate) name: String,
    pub(crate) value: ScoreValue,
    pub(crate) target: Option<Target>,
    pub(crate) comment: Option<String>,
    pub(crate) metadata: Map<String, Value>,
}

#[derive(Debug, Clone)]
pub(crate) enum ScoreValue {
    Numeric(f64),
    Boolean(bool),
    Categorical(String),
    Text(String),
}

/// What a score evaluates.
#[derive(Debug, Clone)]
pub(crate) enum Target {
    Trace { trace_id: String },
    Observation { trace_id: String, observation_id: String },
    Session { session_id: String },
}

impl Score {
    /// A score measured as a number, such as `0.9`.
    pub fn numeric(name: impl Into<String>, value: f64) -> Self {
        Self::new(name.into(), ScoreValue::Numeric(value))
    }

    /// A score that's either true or false, such as whether an answer was correct.
    pub fn boolean(name: impl Into<String>, value: bool) -> Self {
        Self::new(name.into(), ScoreValue::Boolean(value))
    }

    /// A score that's one of a set of categories, such as `"resolved"`.
    pub fn categorical(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self::new(name.into(), ScoreValue::Categorical(value.into()))
    }

    /// A score that's free text of 1 to 500 characters, such as a reviewer's notes.
    pub fn text(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self::new(name.into(), ScoreValue::Text(value.into()))
    }

    fn new(name: String, value: ScoreValue) -> Self {
        Self {
            name,
            value,
            target: None,
            comment: None,
            metadata: Map::new(),
        }
    }

    /// Scores the trace with the hex id `trace_id`, such as [`Observation::trace_id`](crate::Observation::trace_id).
    pub fn trace(mut self, trace_id: impl Into<String>) -> Self {
        self.target = Some(Target::Trace {
            trace_id: trace_id.into(),
        });
        self
    }

    /// Scores the observation with the hex id `observation_id` in the trace `trace_id`.
    pub fn observation(mut self, trace_id: impl Into<String>, observation_id: impl Into<String>) -> Self {
        self.target = Some(Target::Observation {
            trace_id: trace_id.into(),
            observation_id: observation_id.into(),
        });
        self
    }

    /// Scores the session `session_id`, the id observations record with
    /// [`TraceAttributes::session_id`](crate::TraceAttributes::session_id).
    pub fn session(mut self, session_id: impl Into<String>) -> Self {
        self.target = Some(Target::Session {
            session_id: session_id.into(),
        });
        self
    }

    /// Explains the score, such as why an answer was marked incorrect.
    pub fn comment(mut self, comment: impl Into<String>) -> Self {
        self.comment = Some(comment.into());
        self
    }

    /// Adds a metadata value, replacing any earlier one for `key`.
    pub fn metadata(mut self, key: impl Into<String>, value: impl Serialize) -> Self {
        if let Some(value) = payload(value) {
            self.metadata.insert(key.into(), value);
        }
        self
    }
}

impl Score {
    /// The score if Langfuse would accept it, or `None` after logging why it's dropped.
    pub(crate) fn validated(self) -> Option<Self> {
        match self.problem() {
            None => Some(self),
            Some(problem) => {
                tracing::error!(target: "langfuse", "the score {:?} was dropped: {problem}", self.name);
                None
            }
        }
    }

    fn problem(&self) -> Option<&'static str> {
        if self.name.is_empty() {
            return Some("it has no name");
        }
        match &self.value {
            ScoreValue::Numeric(value) if !value.is_finite() => return Some("its value isn't a finite number"),
            ScoreValue::Categorical(value) if value.is_empty() => return Some("its category is empty"),
            ScoreValue::Text(value) if !(1..=MAX_TEXT_LENGTH).contains(&value.chars().count()) => {
                return Some("text scores must be 1 to 500 characters long");
            }
            _ => {}
        }
        match &self.target {
            None => Some("it doesn't target a trace, observation or session"),
            Some(target) if target.ids().any(str::is_empty) => Some("it targets an empty id"),
            Some(_) => None,
        }
    }

    /// Whether the trace the score targets is exported at `rate`, decided from its id as for the
    /// trace's observations. Scores of sessions, and of traces whose ids aren't OTel trace ids,
    /// are always sent.
    pub(crate) fn is_sampled(&self, rate: f64) -> bool {
        match &self.target {
            Some(Target::Trace { trace_id } | Target::Observation { trace_id, .. }) => {
                TraceId::from_hex(trace_id).map_or(true, |trace_id| is_sampled(trace_id, rate))
            }
            Some(Target::Session { .. }) | None => true,
        }
    }

    /// Queues the score to be sent with the next batch, with a new id and the current time, which
    /// it keeps when the batch is retried, and its metadata rewritten by the mask.
    pub(crate) fn queue(self, ingestion: &Ingestion) {
        let mut body = Map::new();
        body.insert("id".into(), format!("{:032x}", rand::random::<u128>()).into());
        match self.target {
            Some(Target::Trace { trace_id }) => {
                body.insert("traceId".into(), trace_id.into());
            }
            Some(Target::Observation {
                trace_id,
                observation_id,
            }) => {
                body.insert("traceId".into(), trace_id.into());
                body.insert("observationId".into(), observation_id.into());
            }
            Some(Target::Session { session_id }) => {
                body.insert("sessionId".into(), session_id.into());
            }
            None => {}
        }
        body.insert("name".into(), self.name.into());
        let (value, data_type) = match self.value {
            ScoreValue::Numeric(value) => (value.into(), "NUMERIC"),
            ScoreValue::Boolean(value) => (u8::from(value).into(), "BOOLEAN"),
            ScoreValue::Categorical(value) => (value.into(), "CATEGORICAL"),
            ScoreValue::Text(value) => (value.into(), "TEXT"),
        };
        body.insert("value".into(), value);
        body.insert("dataType".into(), data_type.into());
        if let Some(comment) = self.comment {
            body.insert("comment".into(), comment.into());
        }
        if !self.metadata.is_empty() {
            body.insert("metadata".into(), ingestion.mask().apply(self.metadata.into()));
        }
        body.insert("environment".into(), ingestion.environment().into());
        if let Ok(now) = Timestamp::try_from(SystemTime::now()) {
            body.insert("timestamp".into(), format!("{now:.3}").into());
        }

        ingestion.score(Value::Object(body));
    }
}

impl Target {
    fn ids(&self) -> impl Iterator<Item = &str> {
        match self {
            Self::Trace { trace_id } => vec![trace_id.as_str()],
            Self::Observation {
                trace_id,
                observation_id,
            } => vec![trace_id.as_str(), observation_id.as_str()],
            Self::Session { session_id } => vec![session_id.as_str()],
        }
        .into_iter()
    }
}
