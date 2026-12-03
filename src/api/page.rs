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
