use std::fmt;

use super::ApiClient;
use crate::error::Error;
use crate::prompts::Prompt;

/// Langfuse's prompt management, from `langfuse.prompts()`.
#[derive(Debug, Clone, Copy)]
pub struct Prompts<'a> {
    api: Option<&'a ApiClient>,
}

impl<'a> Prompts<'a> {
    pub(crate) fn new(api: Option<&'a ApiClient>) -> Self {
        Self { api }
    }

    /// A request for the prompt `name`, including any folders, such as `support/refunds`. It
    /// fetches the version labelled `production` unless it asks for another
    /// [`label`](PromptRequest::label) or a [`version`](PromptRequest::version).
    pub fn get(&self, name: impl Into<String>) -> PromptRequest<'a> {
        PromptRequest {
            api: self.api,
            name: name.into(),
            label: None,
            version: None,
        }
    }
}

/// A request for a prompt, sent with [`fetch`](Self::fetch).
#[derive(Debug, Clone)]
#[must_use = "a prompt request does nothing until it's fetched"]
pub struct PromptRequest<'a> {
    api: Option<&'a ApiClient>,
    name: String,
    label: Option<String>,
    version: Option<u32>,
}

impl PromptRequest<'_> {
    /// Fetch the version with this label, such as `staging`, rather than `production`.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Fetch this version. A version wins over a [`label`](Self::label): the label is ignored.
    pub fn version(mut self, version: u32) -> Self {
        self.version = Some(version);
        self
    }

    /// Fetch the prompt from Langfuse.
    ///
    /// # Errors
    ///
    /// [`Error::PromptNotFound`] when Langfuse has no such prompt version, [`Error::ApiDisabled`]
    /// without both keys, and [`Error::Api`] when Langfuse can't be reached or fails, after up to
    /// 3 attempts within `LANGFUSE_TIMEOUT`.
    pub async fn fetch(self) -> Result<Prompt, Error> {
        let api = self.api.ok_or(Error::ApiDisabled)?;
        let selection = self.selection();
        let request = api
            .get("/api/public/v2/prompts/{name}")
            .url_parameters([("name", self.name.as_str())]);
        let request = match &selection {
            PromptSelection::Label(label) => request.query([("label", label)]),
            PromptSelection::Version(version) => request.query([("version", version)]),
        };

        match request.await {
            Ok(response) => Ok(response.json()?),
            Err(error) if error.response().is_some_and(|response| response.status() == 404) => {
                Err(Error::PromptNotFound {
                    name: self.name,
                    selection,
                })
            }
            Err(error) => Err(error.into()),
        }
    }

    fn selection(&self) -> PromptSelection {
        match (self.version, &self.label) {
            (Some(version), _) => PromptSelection::Version(version),
            (None, Some(label)) => PromptSelection::Label(label.clone()),
            (None, None) => PromptSelection::Label("production".to_owned()),
        }
    }
}

/// Which version of a prompt is fetched.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PromptSelection {
    /// The version with this label, such as `production`.
    Label(String),
    /// This version number.
    Version(u32),
}

impl fmt::Display for PromptSelection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Label(label) => write!(f, "labelled `{label}`"),
            Self::Version(version) => write!(f, "at version {version}"),
        }
    }
}
