mod client;
mod datasets;
mod experiments;
mod metrics;
mod observations;
mod page;
mod projects;
mod prompts;
mod scores;

use laravel::http::client::Error as HttpError;

pub(crate) use client::ApiClient;
pub use datasets::{DatasetItemsRequest, DatasetRequest, Datasets};
pub use experiments::{ExperimentItemsQuery, Experiments, ExperimentsQuery};
pub use metrics::{Metrics, MetricsQuery};
pub use observations::{Observations, ObservationsQuery};
use page::PageQuery;
pub use page::{CursorPage, Page, PageRequest};
pub use projects::{Project, Projects};
pub use prompts::{PromptRequest, PromptSelection, Prompts};
pub use scores::{ScoreConfigs, ScoreSubjectFilter, Scores, ScoresQuery};

use crate::error::Error;

/// Reads from the Langfuse API, from `langfuse.api()`, such as
/// `langfuse.api().projects().get().await?`.
#[derive(Debug, Clone, Copy)]
pub struct Api<'a> {
    client: Option<&'a ApiClient>,
}

impl<'a> Api<'a> {
    pub(crate) fn new(client: Option<&'a ApiClient>) -> Self {
        Self { client }
    }

    /// The Langfuse projects the keys belong to.
    pub fn projects(&self) -> Projects<'a> {
        Projects::new(self.client)
    }

    /// The project's experiments, including dataset runs, and their items.
    pub fn experiments(&self) -> Experiments<'a> {
        Experiments::new(self.client)
    }

    /// The project's observations.
    pub fn observations(&self) -> Observations<'a> {
        Observations::new(self.client)
    }

    /// The project's scores.
    pub fn scores(&self) -> Scores<'a> {
        Scores::new(self.client)
    }

    /// The project's score configs, which set a score's data type and its range or categories.
    pub fn score_configs(&self) -> ScoreConfigs<'a> {
        ScoreConfigs::new(self.client)
    }

    /// The project's metrics, aggregated by Langfuse.
    pub fn metrics(&self) -> Metrics<'a> {
        Metrics::new(self.client)
    }
}

/// Adds `value` to the comma-separated list in `list`, as Langfuse takes several values of one
/// selector.
fn add_to_list(list: &mut Option<String>, value: impl Into<String>) {
    let value = value.into();
    match list {
        Some(list) => {
            list.push(',');
            list.push_str(&value);
        }
        None => *list = Some(value),
    }
}

/// `error` as [`Error::NotFound`] when Langfuse answered `404`.
fn not_found(error: HttpError, resource: &'static str, name: &str) -> Error {
    if error.response().is_some_and(|response| response.status() == 404) {
        Error::NotFound {
            resource,
            name: name.to_owned(),
        }
    } else {
        error.into()
    }
}
