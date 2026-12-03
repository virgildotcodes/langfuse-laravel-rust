use std::fmt;
use std::time::Duration;

use laravel::cache;

use super::ApiClient;
use crate::config::LangfuseConfig;
use crate::error::Error;
use crate::prompts::{self, ChatMessage, NewPrompt, Prompt};
use crate::testing::Fake;

/// Langfuse's prompt management, from `langfuse.prompts()`. It needs the application's context,
/// such as a request, command or job, as Laravel's HTTP client and cache do.
#[derive(Debug, Clone, Copy)]
pub struct Prompts<'a> {
    api: Option<&'a ApiClient>,
    config: &'a LangfuseConfig,
    fake: Option<&'a Fake>,
}

impl<'a> Prompts<'a> {
    pub(crate) fn new(api: Option<&'a ApiClient>, config: &'a LangfuseConfig, fake: Option<&'a Fake>) -> Self {
        Self { api, config, fake }
    }

    /// A request for the prompt `name`, including any folders, such as `support/refunds`. It
    /// fetches the version labelled `production` unless it asks for another
    /// [`label`](PromptRequest::label) or a [`version`](PromptRequest::version).
    pub fn get(&self, name: impl Into<String>) -> PromptRequest<'a> {
        PromptRequest {
            api: self.api,
            config: self.config,
            fake: self.fake,
            name: name.into(),
            label: None,
            version: None,
            cache_ttl: None,
            fallback: None,
        }
    }

    /// Create a new version of a prompt, or the prompt itself when it doesn't exist yet, and
    /// return the version Langfuse created. The request is sent once, never retried, so a version
    /// is never created twice.
    ///
    /// # Errors
    ///
    /// [`Error::ApiDisabled`] without both keys, [`Error::OutsideApplication`] outside the
    /// application, and [`Error::Api`] when Langfuse can't be reached or rejects the version.
    pub async fn create(&self, prompt: NewPrompt) -> Result<Prompt, Error> {
        let api = ApiClient::usable(self.api)?;
        let created = api.post("/api/public/v2/prompts").json(&prompt).await?.json()?;
        self.forget_cached_versions(prompt.name()).await;

        Ok(created)
    }

    /// Give `labels`, such as `production`, to the prompt `name` at `version`, moving each one
    /// from the version that had it, and return the updated version. The request is sent once,
    /// never retried.
    ///
    /// # Errors
    ///
    /// [`Error::ApiDisabled`] without both keys, [`Error::OutsideApplication`] outside the
    /// application, and [`Error::Api`] when Langfuse can't be reached or rejects the change, such
    /// as when it has no such prompt version.
    pub async fn update_labels(
        &self,
        name: &str,
        version: u32,
        labels: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Prompt, Error> {
        let api = ApiClient::usable(self.api)?;
        let labels: Vec<String> = labels.into_iter().map(Into::into).collect();
        let updated = api
            .patch("/api/public/v2/prompts/{name}/versions/{version}")
            .url_parameters([("name", name), ("version", &version.to_string())])
            .json(serde_json::json!({"newLabels": labels}))
            .await?
            .json()?;
        self.forget_cached_versions(name).await;

        Ok(updated)
    }

    /// Make every cached version of the prompt `name` unreachable, so later fetches in this
    /// process get it from Langfuse. When the cache fails, the change still succeeded, so it's
    /// reported rather than returned: an error would invite the caller to make the change twice.
    async fn forget_cached_versions(&self, name: &str) {
        let replaced = async {
            let cache = cache::store(&self.config.prompt_cache_store)?;
            prompts::cache::replace_revision(
                &cache,
                self.config.base_url(),
                self.config.public_key.as_deref().unwrap_or_default(),
                name,
            )
            .await
        };

        if let Err(error) = replaced.await {
            tracing::warn!(
                target: "langfuse",
                "cached versions of the prompt `{name}` may be served until they expire, because the cache failed: {error}",
            );
        }
    }
}

/// A request for a prompt, sent with [`fetch`](Self::fetch).
#[derive(Debug, Clone)]
#[must_use = "a prompt request does nothing until it's fetched"]
pub struct PromptRequest<'a> {
    api: Option<&'a ApiClient>,
    config: &'a LangfuseConfig,
    fake: Option<&'a Fake>,
    name: String,
    label: Option<String>,
    version: Option<u32>,
    cache_ttl: Option<Duration>,
    fallback: Option<Prompt>,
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

    /// How long the fetched prompt is served from the cache before it's refreshed, instead of
    /// `LANGFUSE_PROMPT_CACHE_TTL`. A zero TTL skips the cache: the prompt is always fetched and
    /// never cached.
    pub fn cache_ttl(mut self, ttl: Duration) -> Self {
        self.cache_ttl = Some(ttl);
        self
    }

    /// A text prompt to use when the prompt can't be fetched, which is never cached and reports
    /// [`is_fallback`](Prompt::is_fallback).
    pub fn fallback(mut self, template: impl Into<String>) -> Self {
        self.fallback = Some(Prompt::text_fallback(self.name.clone(), template.into()));
        self
    }

    /// A chat prompt to use when the prompt can't be fetched, which is never cached and reports
    /// [`is_fallback`](Prompt::is_fallback).
    pub fn fallback_chat(mut self, messages: impl IntoIterator<Item = ChatMessage>) -> Self {
        self.fallback = Some(Prompt::chat_fallback(self.name.clone(), messages.into_iter().collect()));
        self
    }

    /// Fetch the prompt from the cache, or from Langfuse when it isn't cached. Once its
    /// `LANGFUSE_PROMPT_CACHE_TTL` has passed, the cached prompt is still returned while it's
    /// refreshed in the background, for up to `LANGFUSE_PROMPT_CACHE_GRACE` more.
    ///
    /// When it can't be fetched for any reason, the request's [`fallback`](Self::fallback) is
    /// returned instead, as the official SDKs do.
    ///
    /// # Errors
    ///
    /// Without a fallback: [`Error::PromptNotFound`] when Langfuse has no such prompt version,
    /// [`Error::ApiDisabled`] without both keys, [`Error::OutsideApplication`] outside the
    /// application, [`Error::Api`] when Langfuse can't be reached or fails, after up to 3 attempts
    /// within `LANGFUSE_TIMEOUT`, and [`Error::Cache`] when the cache store fails.
    pub async fn fetch(self) -> Result<Prompt, Error> {
        match (self.fetch_version().await, self.fallback) {
            (Err(error), Some(fallback)) => {
                tracing::warn!(
                    target: "langfuse",
                    "using the fallback for the prompt `{}` because it couldn't be fetched: {error}",
                    self.name,
                );
                Ok(fallback)
            }
            (result, _) => result,
        }
    }

    async fn fetch_version(&self) -> Result<Prompt, Error> {
        if let Some(fake) = self.fake {
            return fake.prompt(&self.name, self.selection());
        }
        let api = ApiClient::usable(self.api)?;
        let selection = self.selection();
        let ttl = self.cache_ttl.unwrap_or(self.config.prompt_cache_ttl);
        if ttl.is_zero() {
            return fetch_from_langfuse(api, &self.name, selection).await;
        }

        let cache = cache::store(&self.config.prompt_cache_store).map_err(Error::Cache)?;
        let key = prompts::cache::key(
            &cache,
            self.config.base_url(),
            self.config.public_key.as_deref().unwrap_or_default(),
            &self.name,
            &selection,
        )
        .await
        .map_err(Error::Cache)?;
        let (api, name) = (api.clone(), self.name.clone());

        cache
            .flexible(
                &key,
                ttl,
                ttl.saturating_add(self.config.prompt_cache_grace),
                move || async move {
                    fetch_from_langfuse(&api, &name, selection)
                        .await
                        .map_err(laravel::Error::from)
                },
            )
            .await
            .map_err(|error| error.downcast_ref::<Error>().cloned().unwrap_or(Error::Cache(error)))
    }

    fn selection(&self) -> PromptSelection {
        match (self.version, &self.label) {
            (Some(version), _) => PromptSelection::Version(version),
            (None, Some(label)) => PromptSelection::Label(label.clone()),
            (None, None) => PromptSelection::Label("production".to_owned()),
        }
    }
}

async fn fetch_from_langfuse(api: &ApiClient, name: &str, selection: PromptSelection) -> Result<Prompt, Error> {
    let request = api
        .get("/api/public/v2/prompts/{name}")
        .url_parameters([("name", name)]);
    let request = match &selection {
        PromptSelection::Label(label) => request.query([("label", label)]),
        PromptSelection::Version(version) => request.query([("version", version)]),
    };

    match request.await {
        Ok(response) => Ok(response.json()?),
        Err(error) if error.response().is_some_and(|response| response.status() == 404) => Err(Error::PromptNotFound {
            name: name.to_owned(),
            selection,
        }),
        Err(error) => Err(error.into()),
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
