use laravel::time::Timestamp;
use serde::Serialize;

use super::{ApiClient, CursorPage, PageRequest, add_to_list, not_found};
use crate::error::Error;
use crate::reads::{ScoreConfig, ScoreRecord};

/// The project's scores as Langfuse recorded them, from `langfuse.api().scores()`. Like every
/// read, it needs both keys and the application's context, such as a request, command or job.
///
/// ```no_run
/// # async fn example(langfuse: &langfuse::Langfuse) -> Result<(), langfuse::Error> {
/// use langfuse::{ScoreSubjectFilter, ScoresQuery};
///
/// let query = ScoresQuery::new()
///     .name("exact")
///     .subject(ScoreSubjectFilter::Experiment("a1164c0f238e4173".into()));
/// let page = langfuse.api().scores().get_many(query).await?;
/// for score in page.data() {
///     println!("{}: {}", score.name(), score.value());
/// }
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, Copy)]
pub struct Scores<'a> {
    api: Option<&'a ApiClient>,
}

impl<'a> Scores<'a> {
    pub(crate) fn new(api: Option<&'a ApiClient>) -> Self {
        Self { api }
    }

    /// A page of the scores the query selects.
    ///
    /// # Errors
    ///
    /// [`Error::ApiDisabled`] without both keys or in [`Langfuse::fake`](crate::Langfuse::fake),
    /// [`Error::OutsideApplication`] outside the application, and [`Error::Api`] when Langfuse
    /// can't be reached, rejects the query, such as a value filter without a single data type,
    /// or fails, after up to 3 attempts within `LANGFUSE_TIMEOUT`.
    pub async fn get_many(&self, query: ScoresQuery) -> Result<CursorPage<ScoreRecord>, Error> {
        let api = ApiClient::usable(self.api)?;
        let subject = query
            .subject
            .as_ref()
            .map(ScoreSubjectFilter::pairs)
            .unwrap_or_default();

        Ok(api
            .get("/api/public/v3/scores")
            .query(&query)
            .query(subject)
            .await?
            .json()?)
    }
}

/// Which scores [`Scores::get_many`] reads, and which of their field groups. A new query reads
/// the most recent scores with their core fields.
///
/// Langfuse checks how the filters combine: a [`value`](Self::value) needs a single
/// [`data_type`](Self::data_type) of `NUMERIC`, `BOOLEAN` or `CATEGORICAL`, and
/// [`value_min`](Self::value_min) and [`value_max`](Self::value_max) need `NUMERIC`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[must_use = "a query does nothing until it's passed to `Scores::get_many`"]
pub struct ScoresQuery {
    limit: Option<u32>,
    cursor: Option<String>,
    fields: Option<String>,
    id: Option<String>,
    name: Option<String>,
    source: Option<String>,
    data_type: Option<String>,
    environment: Option<String>,
    config_id: Option<String>,
    queue_id: Option<String>,
    author_user_id: Option<String>,
    value: Option<String>,
    value_min: Option<f64>,
    value_max: Option<f64>,
    from_timestamp: Option<Timestamp>,
    to_timestamp: Option<Timestamp>,
    #[serde(skip)]
    subject: Option<ScoreSubjectFilter>,
}

impl ScoresQuery {
    /// A query for the most recent scores.
    pub fn new() -> Self {
        Self::default()
    }

    /// Read pages of at most this many scores, up to 100, rather than 50.
    pub fn limit(mut self, limit: u32) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Read the page after the one that gave this [`cursor`](CursorPage::cursor).
    pub fn cursor(mut self, cursor: impl Into<String>) -> Self {
        self.cursor = Some(cursor.into());
        self
    }

    /// Also read this field group: `details` (comment, config and metadata), `subject` (what the
    /// score evaluates) or `annotation` (author and annotation queue). Each call adds a group,
    /// such as `.fields("details").fields("subject")`, and the groups that aren't read are absent.
    pub fn fields(mut self, group: impl Into<String>) -> Self {
        add_to_list(&mut self.fields, group);
        self
    }

    /// Only the score with this id. Each call adds an id, reading the scores with any of them.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        add_to_list(&mut self.id, id);
        self
    }

    /// Only the scores with this name. Each call adds a name, reading the scores with any of them.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        add_to_list(&mut self.name, name);
        self
    }

    /// Only the scores from this source: `API`, `ANNOTATION` or `EVAL`. Each call adds a source,
    /// reading the scores from any of them.
    pub fn source(mut self, source: impl Into<String>) -> Self {
        add_to_list(&mut self.source, source);
        self
    }

    /// Only the scores of this data type: `NUMERIC`, `BOOLEAN`, `CATEGORICAL`, `TEXT` or
    /// `CORRECTION`. Each call adds a data type, reading the scores of any of them.
    pub fn data_type(mut self, data_type: impl Into<String>) -> Self {
        add_to_list(&mut self.data_type, data_type);
        self
    }

    /// Only the scores in this environment. Each call adds an environment, reading the scores in
    /// any of them.
    pub fn environment(mut self, environment: impl Into<String>) -> Self {
        add_to_list(&mut self.environment, environment);
        self
    }

    /// Only the scores made with the score config with this id. Each call adds a config, reading
    /// the scores made with any of them.
    pub fn config_id(mut self, config_id: impl Into<String>) -> Self {
        add_to_list(&mut self.config_id, config_id);
        self
    }

    /// Only the scores in the annotation queue with this id. Each call adds a queue, reading the
    /// scores in any of them.
    pub fn queue_id(mut self, queue_id: impl Into<String>) -> Self {
        add_to_list(&mut self.queue_id, queue_id);
        self
    }

    /// Only the scores by the user with this id. Each call adds a user, reading the scores by any
    /// of them.
    pub fn author_user_id(mut self, user_id: impl Into<String>) -> Self {
        add_to_list(&mut self.author_user_id, user_id);
        self
    }

    /// Only the scores with exactly this value, such as `"0.9"`, `"true"` or `"resolved"`. Each
    /// call adds a value, reading the scores with any of them.
    pub fn value(mut self, value: impl Into<String>) -> Self {
        add_to_list(&mut self.value, value);
        self
    }

    /// Only the numeric scores of at least this value.
    pub fn value_min(mut self, min: f64) -> Self {
        self.value_min = Some(min);
        self
    }

    /// Only the numeric scores of at most this value.
    pub fn value_max(mut self, max: f64) -> Self {
        self.value_max = Some(max);
        self
    }

    /// Only the scores with a timestamp at or after `from`.
    pub fn from_timestamp(mut self, from: Timestamp) -> Self {
        self.from_timestamp = Some(from);
        self
    }

    /// Only the scores with a timestamp before `to`.
    pub fn to_timestamp(mut self, to: Timestamp) -> Self {
        self.to_timestamp = Some(to);
        self
    }

    /// Only the scores of this trace, observation, session or experiment, replacing any subject
    /// set before.
    pub fn subject(mut self, subject: ScoreSubjectFilter) -> Self {
        self.subject = Some(subject);
        self
    }
}

/// What the scores [`ScoresQuery::subject`] reads evaluate. An observation's id is only unique
/// within its trace, so it comes with the trace's id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScoreSubjectFilter {
    /// The scores of the trace with this id.
    Trace(String),
    /// The scores of an observation.
    Observation {
        /// The id of the observation's trace.
        trace_id: String,
        /// The observation's id.
        observation_id: String,
    },
    /// The scores of the session with this id.
    Session(String),
    /// The scores of the experiment, or dataset run, with this id.
    Experiment(String),
}

impl ScoreSubjectFilter {
    fn pairs(&self) -> Vec<(&'static str, &str)> {
        match self {
            Self::Trace(trace_id) => vec![("traceId", trace_id)],
            Self::Observation {
                trace_id,
                observation_id,
            } => vec![("traceId", trace_id), ("observationId", observation_id)],
            Self::Session(session_id) => vec![("sessionId", session_id)],
            Self::Experiment(experiment_id) => vec![("experimentId", experiment_id)],
        }
    }
}

/// The project's score configs, from `langfuse.api().score_configs()`, which set a score's data
/// type and its range or categories. Like every read, it needs both keys and the application's
/// context, such as a request, command or job.
#[derive(Debug, Clone, Copy)]
pub struct ScoreConfigs<'a> {
    api: Option<&'a ApiClient>,
}

impl<'a> ScoreConfigs<'a> {
    pub(crate) fn new(api: Option<&'a ApiClient>) -> Self {
        Self { api }
    }

    /// A request for a page of the project's score configs, the first one at Langfuse's default
    /// limit unless it asks for another [`page`](PageRequest::page) or
    /// [`limit`](PageRequest::limit).
    pub fn list(&self) -> PageRequest<'a, ScoreConfig> {
        PageRequest::new(self.api, "/api/public/score-configs")
    }

    /// The score config `id`.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] when Langfuse has no such score config, and otherwise as
    /// [`PageRequest::fetch`].
    pub async fn get(&self, id: &str) -> Result<ScoreConfig, Error> {
        let api = ApiClient::usable(self.api)?;
        let response = api
            .get("/api/public/score-configs/{id}")
            .url_parameters([("id", id)])
            .await
            .map_err(|error| not_found(error, "score config", id))?;

        Ok(response.json()?)
    }
}
