use std::time::Duration;

use laravel::time::Timestamp;
use serde::Serialize;
use serde_json::Value;

use super::{ApiClient, CursorPage, add_to_list};
use crate::error::Error;
use crate::observation::Kind;
use crate::reads::ObservationV2;

/// The shortest time an observation read may take, as Langfuse scans for up to 45 seconds
/// (`OBSERVATIONS_SCAN_BUDGET_MS`) before it answers with a page, which may be empty.
const OBSERVATIONS_TIMEOUT_FLOOR: Duration = Duration::from_secs(60);

/// The project's observations as Langfuse recorded them, from `langfuse.api().observations()`,
/// read with Langfuse's v2 observations API, which has no delay. Like every read, it needs both
/// keys and the application's context, such as a request, command or job.
///
/// ```no_run
/// # async fn example(langfuse: &langfuse::Langfuse) -> Result<(), langfuse::Error> {
/// use langfuse::{Kind, ObservationsQuery};
///
/// let query = ObservationsQuery::new()
///     .trace_id("4bf92f3577b34da6a3ce929d0e0e4736")
///     .kind(Kind::Generation)
///     .fields("basic")
///     .fields("usage");
/// let page = langfuse.api().observations().get_many(query).await?;
/// for generation in page.data() {
///     println!("{:?} cost {:?}", generation.name(), generation.total_cost());
/// }
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, Copy)]
pub struct Observations<'a> {
    api: Option<&'a ApiClient>,
}

impl<'a> Observations<'a> {
    pub(crate) fn new(api: Option<&'a ApiClient>) -> Self {
        Self { api }
    }

    /// A page of the observations the query selects. Langfuse may scan for up to 45 seconds
    /// before answering, so the read waits at least 60 seconds, or `LANGFUSE_TIMEOUT` when it's
    /// longer.
    ///
    /// # Errors
    ///
    /// [`Error::ApiDisabled`] without both keys or in [`Langfuse::fake`](crate::Langfuse::fake),
    /// [`Error::OutsideApplication`] outside the application, and [`Error::Api`] when Langfuse
    /// can't be reached, rejects the query or fails, after up to 3 attempts.
    pub async fn get_many(&self, query: ObservationsQuery) -> Result<CursorPage<ObservationV2>, Error> {
        let api = ApiClient::usable(self.api)?;
        let environments: Vec<(&str, &str)> = query
            .environments
            .iter()
            .map(|environment| ("environment", environment.as_str()))
            .collect();

        Ok(api
            .get_with_timeout("/api/public/v2/observations", OBSERVATIONS_TIMEOUT_FLOOR)
            .query(&query)
            .query(environments)
            .await?
            .json()?)
    }
}

/// Which observations [`Observations::get_many`] reads, and which of their field groups. A new
/// query reads the most recent observations with the `core` and `basic` field groups.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[must_use = "a query does nothing until it's passed to `Observations::get_many`"]
pub struct ObservationsQuery {
    fields: Option<String>,
    expand_metadata: Option<String>,
    limit: Option<u32>,
    cursor: Option<String>,
    name: Option<String>,
    user_id: Option<String>,
    session_id: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    trace_id: Option<String>,
    level: Option<String>,
    parent_observation_id: Option<String>,
    is_root_observation: Option<bool>,
    from_start_time: Option<Timestamp>,
    to_start_time: Option<Timestamp>,
    version: Option<String>,
    filter: Option<String>,
    // Langfuse takes several environments as repeated parameters, not as one comma-separated value.
    #[serde(skip)]
    environments: Vec<String>,
}

impl ObservationsQuery {
    /// A query for the most recent observations.
    pub fn new() -> Self {
        Self::default()
    }

    /// Read this field group: `core`, `basic`, `time`, `io`, `metadata`, `model`, `usage`,
    /// `prompt`, `metrics` or `trace_context`. Each call adds a group, such as
    /// `.fields("basic").fields("usage")`. Langfuse reads `core` and `basic` unless a group is
    /// set, and the groups that aren't read are absent.
    pub fn fields(mut self, group: impl Into<String>) -> Self {
        add_to_list(&mut self.fields, group);
        self
    }

    /// Read the metadata value under this key in full, rather than cut to 200 characters. Each
    /// call adds a key.
    pub fn expand_metadata(mut self, key: impl Into<String>) -> Self {
        add_to_list(&mut self.expand_metadata, key);
        self
    }

    /// Read pages of at most this many observations, up to 1000, rather than 50.
    pub fn limit(mut self, limit: u32) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Read the page after the one that gave this [`cursor`](CursorPage::cursor).
    pub fn cursor(mut self, cursor: impl Into<String>) -> Self {
        self.cursor = Some(cursor.into());
        self
    }

    /// Only the observations with this name.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Only the observations of this user.
    pub fn user_id(mut self, user_id: impl Into<String>) -> Self {
        self.user_id = Some(user_id.into());
        self
    }

    /// Only the observations in this session.
    pub fn session_id(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }

    /// Only the observations of this kind, such as [`Kind::Generation`].
    pub fn kind(mut self, kind: Kind) -> Self {
        self.kind = Some(kind.as_str().to_uppercase());
        self
    }

    /// Only the observations in this trace.
    pub fn trace_id(mut self, trace_id: impl Into<String>) -> Self {
        self.trace_id = Some(trace_id.into());
        self
    }

    /// Only the observations at this level: `DEBUG`, `DEFAULT`, `WARNING` or `ERROR`.
    pub fn level(mut self, level: impl Into<String>) -> Self {
        self.level = Some(level.into());
        self
    }

    /// Only the observations whose physical parent is the observation with this id. An empty id
    /// selects the observations without a physical parent; use
    /// [`is_root_observation`](Self::is_root_observation) to include the observations an SDK
    /// marked as roots although they have one.
    pub fn parent_observation_id(mut self, observation_id: impl Into<String>) -> Self {
        self.parent_observation_id = Some(observation_id.into());
        self
    }

    /// Only the observations that are, or aren't, roots: those without a physical parent and
    /// those an SDK marked as roots of its own observations.
    pub fn is_root_observation(mut self, is_root: bool) -> Self {
        self.is_root_observation = Some(is_root);
        self
    }

    /// Only the observations in this environment. Each call adds an environment, reading the
    /// observations in any of them.
    pub fn environment(mut self, environment: impl Into<String>) -> Self {
        self.environments.push(environment.into());
        self
    }

    /// Only the observations started at or after `from`.
    pub fn from_start_time(mut self, from: Timestamp) -> Self {
        self.from_start_time = Some(from);
        self
    }

    /// Only the observations started before `to`.
    pub fn to_start_time(mut self, to: Timestamp) -> Self {
        self.to_start_time = Some(to);
        self
    }

    /// Only the observations with this version.
    pub fn version(mut self, version: impl Into<String>) -> Self {
        self.version = Some(version.into());
        self
    }

    /// Only the observations matching Langfuse's structured filter conditions, a JSON array of
    /// conditions. A condition on a field replaces that field's setting in this query.
    pub fn filter(mut self, conditions: Value) -> Self {
        self.filter = Some(conditions.to_string());
        self
    }
}
