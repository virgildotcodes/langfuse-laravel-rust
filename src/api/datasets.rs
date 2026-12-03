use serde::Serialize;

use super::{ApiClient, Page};
use crate::datasets::{Dataset, NewDataset};
use crate::error::Error;

/// Langfuse's datasets, from `langfuse.datasets()`. It needs both keys and the application's
/// context, such as a request, command or job, as Laravel's HTTP client does.
#[derive(Debug, Clone, Copy)]
pub struct Datasets<'a> {
    api: Option<&'a ApiClient>,
}

impl<'a> Datasets<'a> {
    pub(crate) fn new(api: Option<&'a ApiClient>) -> Self {
        Self { api }
    }

    /// Create a dataset and return it as Langfuse stored it. The request is sent once, never
    /// retried, so a dataset is never created twice.
    ///
    /// # Errors
    ///
    /// [`Error::ApiDisabled`] without both keys or in [`Langfuse::fake`](crate::Langfuse::fake),
    /// [`Error::OutsideApplication`] outside the application, and [`Error::Api`] when Langfuse
    /// can't be reached or rejects the dataset.
    pub async fn create(&self, dataset: NewDataset) -> Result<Dataset, Error> {
        let api = ApiClient::usable(self.api)?;

        Ok(api.post("/api/public/v2/datasets").json(&dataset).await?.json()?)
    }

    /// A request for a page of the project's datasets, the first one at Langfuse's default limit
    /// unless it asks for another [`page`](DatasetPageRequest::page) or
    /// [`limit`](DatasetPageRequest::limit).
    pub fn list(&self) -> DatasetPageRequest<'a> {
        DatasetPageRequest {
            api: self.api,
            query: PageQuery::default(),
        }
    }
}

/// A request for a page of datasets, sent with [`fetch`](Self::fetch).
#[derive(Debug, Clone)]
#[must_use = "a dataset page request does nothing until it's fetched"]
pub struct DatasetPageRequest<'a> {
    api: Option<&'a ApiClient>,
    query: PageQuery,
}

#[derive(Debug, Clone, Default, Serialize)]
struct PageQuery {
    #[serde(skip_serializing_if = "Option::is_none")]
    page: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit: Option<u32>,
}

impl DatasetPageRequest<'_> {
    /// Fetch this page, starting at 1.
    pub fn page(mut self, page: u32) -> Self {
        self.query.page = Some(page);
        self
    }

    /// Fetch pages of at most this many datasets.
    pub fn limit(mut self, limit: u32) -> Self {
        self.query.limit = Some(limit);
        self
    }

    /// Fetch the page.
    ///
    /// # Errors
    ///
    /// [`Error::ApiDisabled`] without both keys or in [`Langfuse::fake`](crate::Langfuse::fake),
    /// [`Error::OutsideApplication`] outside the application, and [`Error::Api`] when Langfuse
    /// can't be reached or fails, after up to 3 attempts within `LANGFUSE_TIMEOUT`.
    pub async fn fetch(self) -> Result<Page<Dataset>, Error> {
        let api = ApiClient::usable(self.api)?;

        Ok(api.get("/api/public/v2/datasets").query(&self.query).await?.json()?)
    }
}
