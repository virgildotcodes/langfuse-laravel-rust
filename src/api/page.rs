use serde::Deserialize;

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
