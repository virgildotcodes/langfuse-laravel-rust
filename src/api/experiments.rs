use laravel::time::Timestamp;
use serde::Serialize;
use serde_json::Value;

use super::{ApiClient, CursorPage};
use crate::error::Error;
use crate::reads::{Experiment, ExperimentRunItem};

/// The project's experiments and their items as Langfuse recorded them, from
/// `langfuse.api().experiments()`, including dataset runs, which are experiments on a dataset.
/// Like every read, it needs both keys and the application's context, such as a request, command
/// or job.
///
/// ```no_run
/// # async fn example(langfuse: &langfuse::Langfuse, since: laravel::time::Timestamp) -> Result<(), langfuse::Error> {
/// use langfuse::{ExperimentItemsQuery, ExperimentsQuery};
///
/// let experiments = langfuse.api().experiments();
/// let page = experiments.list(ExperimentsQuery::since(since).name("support-qa")).await?;
/// for experiment in page.data() {
///     let query = ExperimentItemsQuery::since(since)
///         .experiment_id(experiment.id())
///         .fields("core")
///         .fields("io");
///     let items = experiments.items(query).await?;
///     println!("{}: {} items on this page", experiment.name(), items.data().len());
/// }
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, Copy)]
pub struct Experiments<'a> {
    api: Option<&'a ApiClient>,
}

impl<'a> Experiments<'a> {
    pub(crate) fn new(api: Option<&'a ApiClient>) -> Self {
        Self { api }
    }

    /// A page of the experiments with events in the query's time range, the most recently
    /// active first.
    ///
    /// # Errors
    ///
    /// [`Error::ApiDisabled`] without both keys or in [`Langfuse::fake`](crate::Langfuse::fake),
    /// [`Error::OutsideApplication`] outside the application, and [`Error::Api`] when Langfuse
    /// can't be reached, rejects the query or fails, after up to 3 attempts within
    /// `LANGFUSE_TIMEOUT`.
    pub async fn list(&self, query: ExperimentsQuery) -> Result<CursorPage<Experiment>, Error> {
        let api = ApiClient::usable(self.api)?;

        Ok(api.get("/api/public/experiments").query(&query).await?.json()?)
    }

    /// A page of the experiment items started in the query's time range, the latest first.
    ///
    /// # Errors
    ///
    /// As [`list`](Self::list).
    pub async fn items(&self, query: ExperimentItemsQuery) -> Result<CursorPage<ExperimentRunItem>, Error> {
        let api = ApiClient::usable(self.api)?;

        Ok(api.get("/api/public/experiment-items").query(&query).await?.json()?)
    }
}

/// Which experiments [`Experiments::list`] reads: those with events since a time, which Langfuse
/// requires so the query stays fast, narrowed by the other settings.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[must_use = "a query does nothing until it's passed to `Experiments::list`"]
pub struct ExperimentsQuery {
    from_start_time: Timestamp,
    to_start_time: Option<Timestamp>,
    id: Option<String>,
    name: Option<String>,
    dataset_id: Option<String>,
    fields: Option<String>,
    limit: Option<u32>,
    score_limit: Option<u32>,
    cursor: Option<String>,
    filter: Option<String>,
}

impl ExperimentsQuery {
    /// The experiments with events at or after `from`. An experiment that started earlier
    /// reads as starting at `from`.
    pub fn since(from: Timestamp) -> Self {
        Self {
            from_start_time: from,
            to_start_time: None,
            id: None,
            name: None,
            dataset_id: None,
            fields: None,
            limit: None,
            score_limit: None,
            cursor: None,
            filter: None,
        }
    }

    /// Only the experiments with events before `to`.
    pub fn until(mut self, to: Timestamp) -> Self {
        self.to_start_time = Some(to);
        self
    }

    /// Only the experiment with this id. Each call adds an id, reading the experiments with any of
    /// them.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        add(&mut self.id, id);
        self
    }

    /// Only the experiments with this name, which for a dataset run is its run name. Each call adds
    /// a name, reading the experiments with any of them.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        add(&mut self.name, name);
        self
    }

    /// Only the experiments on the dataset with this id. Each call adds a dataset, reading the
    /// experiments on any of them.
    pub fn dataset_id(mut self, dataset_id: impl Into<String>) -> Self {
        add(&mut self.dataset_id, dataset_id);
        self
    }

    /// Read this field group: `core`, `metadata` or `scores`. Each call adds a group, such as
    /// `.fields("core").fields("scores")`. Langfuse reads only `core` unless a group is set,
    /// and the groups that aren't read are absent.
    pub fn fields(mut self, group: impl Into<String>) -> Self {
        add(&mut self.fields, group);
        self
    }

    /// Read pages of at most this many experiments, up to 100, rather than 50.
    pub fn limit(mut self, limit: u32) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Read at most this many scores of each experiment with the `scores` field group, up to 50,
    /// which is also the default.
    pub fn score_limit(mut self, score_limit: u32) -> Self {
        self.score_limit = Some(score_limit);
        self
    }

    /// Read the page after the one that gave this [`cursor`](CursorPage::cursor).
    pub fn cursor(mut self, cursor: impl Into<String>) -> Self {
        self.cursor = Some(cursor.into());
        self
    }

    /// Only the experiments matching Langfuse's structured filter conditions, a JSON array of
    /// conditions on `id`, `name` and `datasetId`.
    pub fn filter(mut self, conditions: Value) -> Self {
        self.filter = Some(conditions.to_string());
        self
    }
}

/// Which experiment items [`Experiments::items`] reads: those started since a time, which
/// Langfuse requires so the query stays fast, narrowed by the other settings.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[must_use = "a query does nothing until it's passed to `Experiments::items`"]
pub struct ExperimentItemsQuery {
    from_start_time: Timestamp,
    to_start_time: Option<Timestamp>,
    experiment_id: Option<String>,
    experiment_name: Option<String>,
    experiment_item_id: Option<String>,
    dataset_id: Option<String>,
    fields: Option<String>,
    limit: Option<u32>,
    score_limit: Option<u32>,
    cursor: Option<String>,
    filter: Option<String>,
}

impl ExperimentItemsQuery {
    /// The experiment items started at or after `from`.
    pub fn since(from: Timestamp) -> Self {
        Self {
            from_start_time: from,
            to_start_time: None,
            experiment_id: None,
            experiment_name: None,
            experiment_item_id: None,
            dataset_id: None,
            fields: None,
            limit: None,
            score_limit: None,
            cursor: None,
            filter: None,
        }
    }

    /// Only the items started before `to`.
    pub fn until(mut self, to: Timestamp) -> Self {
        self.to_start_time = Some(to);
        self
    }

    /// Only the items of the experiment with this id. Each call adds an experiment, reading the
    /// items of any of them.
    pub fn experiment_id(mut self, experiment_id: impl Into<String>) -> Self {
        add(&mut self.experiment_id, experiment_id);
        self
    }

    /// Only the items of the experiments with this name. Each call adds a name, reading the items
    /// of any of them.
    pub fn experiment_name(mut self, experiment_name: impl Into<String>) -> Self {
        add(&mut self.experiment_name, experiment_name);
        self
    }

    /// Only the items run for this experiment item id, such as a dataset item's id. Each call adds
    /// an id, reading the items run for any of them.
    pub fn experiment_item_id(mut self, item_id: impl Into<String>) -> Self {
        add(&mut self.experiment_item_id, item_id);
        self
    }

    /// Only the items of experiments on the dataset with this id. Each call adds a dataset,
    /// reading the items of experiments on any of them.
    pub fn dataset_id(mut self, dataset_id: impl Into<String>) -> Self {
        add(&mut self.dataset_id, dataset_id);
        self
    }

    /// Read this field group: `core`, `dataset`, `io`, `metadata`, `itemMetadata`,
    /// `experimentMetadata` or `scores`. Each call adds a group, such as
    /// `.fields("core").fields("io")`. Langfuse reads `core` and `dataset` unless a group is set,
    /// and the groups that aren't read are absent.
    pub fn fields(mut self, group: impl Into<String>) -> Self {
        add(&mut self.fields, group);
        self
    }

    /// Read pages of at most this many items, up to 100, rather than 50.
    pub fn limit(mut self, limit: u32) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Read at most this many scores of each item with the `scores` field group, up to 50, which
    /// is also the default.
    pub fn score_limit(mut self, score_limit: u32) -> Self {
        self.score_limit = Some(score_limit);
        self
    }

    /// Read the page after the one that gave this [`cursor`](CursorPage::cursor).
    pub fn cursor(mut self, cursor: impl Into<String>) -> Self {
        self.cursor = Some(cursor.into());
        self
    }

    /// Only the items matching Langfuse's structured filter conditions, a JSON array of
    /// conditions on `experimentId`, `experimentName`, `experimentItemId` and `datasetId`.
    pub fn filter(mut self, conditions: Value) -> Self {
        self.filter = Some(conditions.to_string());
        self
    }
}

/// Adds `value` to the comma-separated list in `list`, as Langfuse takes several values of one
/// selector.
fn add(list: &mut Option<String>, value: impl Into<String>) {
    let value = value.into();
    match list {
        Some(list) => {
            list.push(',');
            list.push_str(&value);
        }
        None => *list = Some(value),
    }
}
