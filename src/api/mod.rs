mod client;
mod datasets;
mod experiments;
mod observations;
mod page;
mod projects;
mod prompts;

pub(crate) use client::ApiClient;
pub use datasets::{DatasetItemsRequest, DatasetPageRequest, DatasetRequest, Datasets};
pub use experiments::{ExperimentItemsQuery, Experiments, ExperimentsQuery};
pub use observations::{Observations, ObservationsQuery};
pub use page::{CursorPage, Page};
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

    /// The project's experiments, including dataset runs, and their items.
    pub fn experiments(&self) -> Experiments<'a> {
        Experiments::new(self.client)
    }

    /// The project's observations.
    pub fn observations(&self) -> Observations<'a> {
        Observations::new(self.client)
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
