use std::marker::PhantomData;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::ApiClient;
use crate::error::Error;

/// One page of a list from the Langfuse API, such as
/// [`Datasets::list`](crate::Datasets::list)'s datasets, with how many pages there are.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Page<T> {
    data: Vec<T>,
    meta: Meta,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    page: u32,
    limit: u32,
    total_items: u64,
    total_pages: u32,
}

impl<T> Page<T> {
    /// The page's entries.
    pub fn data(&self) -> &[T] {
        &self.data
    }

    /// The page's entries, taken from the page.
    pub fn into_data(self) -> Vec<T> {
        self.data
    }

    /// The page's number, starting at 1.
    pub fn page(&self) -> u32 {
        self.meta.page
    }

    /// The most entries a page holds.
    pub fn limit(&self) -> u32 {
        self.meta.limit
    }

    /// How many entries there are on all pages.
    pub fn total_items(&self) -> u64 {
        self.meta.total_items
    }

    /// How many pages there are at this limit.
    pub fn total_pages(&self) -> u32 {
        self.meta.total_pages
    }
}

/// One page of a list from the Langfuse API that pages with a cursor, such as
/// [`Experiments::list`](crate::Experiments::list)'s experiments. Ask for the next page by passing
/// its [`cursor`](Self::cursor) to the same query. A page may be empty while a cursor remains, as
/// Langfuse may end a page before finding any entries, so read on until there's no cursor rather
/// than stopping at an empty page.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CursorPage<T> {
    data: Vec<T>,
    meta: CursorMeta,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct CursorMeta {
    cursor: Option<String>,
}

impl<T> CursorPage<T> {
    /// The page's entries.
    pub fn data(&self) -> &[T] {
        &self.data
    }

    /// The page's entries, taken from the page.
    pub fn into_data(self) -> Vec<T> {
        self.data
    }

    /// The cursor for the next page, or `None` on the last page.
    pub fn cursor(&self) -> Option<&str> {
        self.meta.cursor.as_deref()
    }
}

/// A request for a page of a list from the Langfuse API, such as
/// [`Datasets::list`](crate::Datasets::list)'s datasets, sent with [`fetch`](Self::fetch).
#[derive(Debug, Clone)]
#[must_use = "a page request does nothing until it's fetched"]
pub struct PageRequest<'a, T> {
    api: Option<&'a ApiClient>,
    path: &'static str,
    query: PageQuery,
    entries: PhantomData<fn() -> T>,
}

/// The page and limit of a request for a page.
#[derive(Debug, Clone, Default, Serialize)]
pub(super) struct PageQuery {
    pub(super) page: Option<u32>,
    pub(super) limit: Option<u32>,
}

impl<'a, T: DeserializeOwned> PageRequest<'a, T> {
    pub(super) fn new(api: Option<&'a ApiClient>, path: &'static str) -> Self {
        Self {
            api,
            path,
            query: PageQuery::default(),
            entries: PhantomData,
        }
    }

    /// Fetch this page, starting at 1.
    pub fn page(mut self, page: u32) -> Self {
        self.query.page = Some(page);
        self
    }

    /// Fetch pages of at most this many entries.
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
    pub async fn fetch(self) -> Result<Page<T>, Error> {
        let api = ApiClient::usable(self.api)?;

        Ok(api.get(self.path).query(&self.query).await?.json()?)
    }
}
