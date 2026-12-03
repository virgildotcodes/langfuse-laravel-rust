mod client;
mod datasets;
mod page;
mod projects;
mod prompts;

pub(crate) use client::ApiClient;
pub use datasets::{DatasetItemsRequest, DatasetPageRequest, DatasetRequest, Datasets};
pub use page::Page;
pub use projects::{Project, Projects};
pub use prompts::{PromptRequest, PromptSelection, Prompts};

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
}
