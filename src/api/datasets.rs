use laravel::http::client;
use laravel::time::Timestamp;
use serde::Serialize;

use super::{ApiClient, Page};
use crate::datasets::{Dataset, DatasetItem, DatasetSnapshot, NewDataset, NewDatasetItem};
use crate::error::Error;

/// How many items each request for a page of a snapshot's items asks for.
const SNAPSHOT_PAGE_LIMIT: u32 = 50;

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
    /// [`Error::OutsideApplication`] outside the application, [`Error::InvalidPayload`], before
    /// anything is sent, when its metadata or a schema can't be represented as JSON, and
    /// [`Error::Api`] when Langfuse can't be reached or rejects the dataset.
    pub async fn create(&self, dataset: NewDataset) -> Result<Dataset, Error> {
        let api = ApiClient::usable(self.api)?;
        dataset.check()?;

        Ok(api.post("/api/public/v2/datasets").json(&dataset).await?.json()?)
    }

    /// A request for the dataset `name`, including any folders, with all of its items, as they
    /// are now unless it asks for a [`version`](DatasetRequest::version).
    pub fn get(&self, name: impl Into<String>) -> DatasetRequest<'a> {
        DatasetRequest {
            api: self.api,
            name: name.into(),
            version: None,
        }
    }

    /// Create a dataset item, or update the item with its id, and return it as Langfuse stored
    /// it. An update changes the fields `item` sets; a field it leaves out, or sets to JSON null,
    /// keeps its stored value. The request is sent once, never retried.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] when Langfuse has no dataset with the item's dataset name,
    /// [`Error::ApiDisabled`] without both keys or in [`Langfuse::fake`](crate::Langfuse::fake),
    /// [`Error::OutsideApplication`] outside the application, [`Error::InvalidPayload`], before
    /// anything is sent, when its input, expected output or metadata can't be represented as JSON,
    /// and [`Error::Api`] when Langfuse can't be reached or rejects the item.
    pub async fn upsert_item(&self, item: NewDatasetItem) -> Result<DatasetItem, Error> {
        let api = ApiClient::usable(self.api)?;
        item.check()?;
        let response = api
            .post("/api/public/dataset-items")
            .json(&item)
            .await
            .map_err(|error| not_found(error, "dataset", item.dataset_name()))?;

        Ok(response.json()?)
    }

    /// The dataset item `id`, as it is now.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] when Langfuse has no such item, and otherwise as
    /// [`DatasetPageRequest::fetch`].
    pub async fn item(&self, id: &str) -> Result<DatasetItem, Error> {
        let api = ApiClient::usable(self.api)?;
        let response = api
            .get("/api/public/dataset-items/{id}")
            .url_parameters([("id", id)])
            .await
            .map_err(|error| not_found(error, "dataset item", id))?;

        Ok(response.json()?)
    }

    /// A request for a page of the items of the dataset `dataset_name`, as they are now unless it
    /// asks for a [`version`](DatasetItemsRequest::version).
    pub fn items(&self, dataset_name: impl Into<String>) -> DatasetItemsRequest<'a> {
        DatasetItemsRequest {
            api: self.api,
            dataset_name: dataset_name.into(),
            version: None,
            query: PageQuery::default(),
        }
    }

    /// Delete the dataset item `id`. The observations and experiment results already recorded for
    /// it stay in Langfuse. The request is sent once, never retried.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] when Langfuse has no such item, [`Error::ApiDisabled`] without both
    /// keys or in [`Langfuse::fake`](crate::Langfuse::fake), [`Error::OutsideApplication`]
    /// outside the application, and [`Error::Api`] when Langfuse can't be reached, fails or
    /// doesn't acknowledge the delete.
    pub async fn delete_item(&self, id: &str) -> Result<(), Error> {
        let api = ApiClient::usable(self.api)?;
        let _: Deleted = api
            .delete("/api/public/dataset-items/{id}")
            .url_parameters([("id", id)])
            .await
            .map_err(|error| not_found(error, "dataset item", id))?
            .json()?;

        Ok(())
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

/// Langfuse's acknowledgement of a deleted dataset item, which tells it from a `2xx` answered by
/// something else, such as a proxy's page.
#[derive(serde::Deserialize)]
struct Deleted {
    #[serde(rename = "message")]
    _message: String,
}

/// A request for a dataset with all of its items, sent with [`fetch`](Self::fetch).
#[derive(Debug, Clone)]
#[must_use = "a dataset request does nothing until it's fetched"]
pub struct DatasetRequest<'a> {
    api: Option<&'a ApiClient>,
    name: String,
    version: Option<Timestamp>,
}

impl DatasetRequest<'_> {
    /// Fetch the items as they were at this time, rather than as they are now, so a dataset
    /// changed since gives the same items.
    pub fn version(mut self, version: Timestamp) -> Self {
        self.version = Some(version);
        self
    }

    /// Fetch the dataset, then every page of its items at the same version.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] when Langfuse has no such dataset, and otherwise as
    /// [`DatasetPageRequest::fetch`] for the dataset or any page of its items, failing the whole
    /// snapshot.
    pub async fn fetch(self) -> Result<DatasetSnapshot, Error> {
        let api = ApiClient::usable(self.api)?;
        let dataset = api
            .get("/api/public/v2/datasets/{name}")
            .url_parameters([("name", self.name.as_str())])
            .await
            .map_err(|error| not_found(error, "dataset", &self.name))?
            .json()?;

        let mut items = Vec::new();
        let mut page = 1;
        loop {
            let fetched = DatasetItemsRequest {
                api: self.api,
                dataset_name: self.name.clone(),
                version: self.version,
                query: PageQuery {
                    page: Some(page),
                    limit: Some(SNAPSHOT_PAGE_LIMIT),
                },
            }
            .fetch()
            .await?;
            let total_pages = fetched.total_pages();
            items.extend(fetched.into_data());
            if page >= total_pages {
                break;
            }
            page += 1;
        }

        Ok(DatasetSnapshot {
            dataset,
            version: self.version,
            items,
        })
    }
}

/// A request for a page of a dataset's items, sent with [`fetch`](Self::fetch).
#[derive(Debug, Clone)]
#[must_use = "a dataset items request does nothing until it's fetched"]
pub struct DatasetItemsRequest<'a> {
    api: Option<&'a ApiClient>,
    dataset_name: String,
    version: Option<Timestamp>,
    query: PageQuery,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ItemsQuery<'q> {
    dataset_name: &'q str,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<Timestamp>,
}

impl DatasetItemsRequest<'_> {
    /// Fetch the items as they were at this time, rather than as they are now.
    pub fn version(mut self, version: Timestamp) -> Self {
        self.version = Some(version);
        self
    }

    /// Fetch this page, starting at 1.
    pub fn page(mut self, page: u32) -> Self {
        self.query.page = Some(page);
        self
    }

    /// Fetch pages of at most this many items.
    pub fn limit(mut self, limit: u32) -> Self {
        self.query.limit = Some(limit);
        self
    }

    /// Fetch the page.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] when Langfuse has no such dataset, and otherwise as
    /// [`DatasetPageRequest::fetch`].
    pub async fn fetch(self) -> Result<Page<DatasetItem>, Error> {
        let api = ApiClient::usable(self.api)?;
        let response = api
            .get("/api/public/dataset-items")
            .query(ItemsQuery {
                dataset_name: &self.dataset_name,
                version: self.version,
            })
            .query(&self.query)
            .await
            .map_err(|error| not_found(error, "dataset", &self.dataset_name))?;

        Ok(response.json()?)
    }
}

/// `error` as [`Error::NotFound`] when Langfuse answered `404`.
fn not_found(error: client::Error, resource: &'static str, name: &str) -> Error {
    if error.response().is_some_and(|response| response.status() == 404) {
        Error::NotFound {
            resource,
            name: name.to_owned(),
        }
    } else {
        error.into()
    }
}
