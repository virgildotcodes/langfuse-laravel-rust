use serde::Deserialize;
use serde_json::{Map, Value};

use super::ApiClient;
use crate::error::Error;

/// The Langfuse projects the keys belong to, from `langfuse.api().projects()`.
#[derive(Debug, Clone, Copy)]
pub struct Projects<'a> {
    api: Option<&'a ApiClient>,
}

impl<'a> Projects<'a> {
    pub(crate) fn new(api: Option<&'a ApiClient>) -> Self {
        Self { api }
    }

    /// The projects the keys belong to: the one project of a project's keys.
    ///
    /// # Errors
    ///
    /// [`Error::ApiDisabled`] without both keys, [`Error::OutsideApplication`] outside the
    /// application, and [`Error::Api`] when Langfuse can't be reached, rejects the keys or fails,
    /// after up to 3 attempts within `LANGFUSE_TIMEOUT`.
    pub async fn get(&self) -> Result<Vec<Project>, Error> {
        let api = ApiClient::usable(self.api)?;
        let projects: ProjectList = api.get("/api/public/projects").await?.json()?;

        Ok(projects.data)
    }
}

#[derive(Deserialize)]
struct ProjectList {
    data: Vec<Project>,
}

/// A Langfuse project, such as the one [`Langfuse::auth_check`](crate::Langfuse::auth_check)
/// finds for the keys.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    id: String,
    name: String,
    organization: Organization,
    #[serde(default)]
    metadata: Map<String, Value>,
    retention_days: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct Organization {
    id: String,
    name: String,
}

impl Project {
    /// The project's id, as in its URLs in Langfuse.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The project's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The id of the organization the project belongs to.
    pub fn organization_id(&self) -> &str {
        &self.organization.id
    }

    /// The name of the organization the project belongs to.
    pub fn organization_name(&self) -> &str {
        &self.organization.name
    }

    /// The project's metadata.
    pub fn metadata(&self) -> &Map<String, Value> {
        &self.metadata
    }

    /// How many days Langfuse keeps the project's data, where `None` or 0 means it's kept
    /// indefinitely.
    pub fn retention_days(&self) -> Option<u32> {
        self.retention_days
    }
}
