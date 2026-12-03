use crate::api::PromptSelection;

/// Errors from the Langfuse integration.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The Langfuse settings can't work, so the application doesn't boot.
    #[error("the Langfuse configuration is invalid:{}", .0.iter().map(|problem| format!("\n  - {problem}")).collect::<String>())]
    InvalidConfig(Vec<String>),

    /// The Langfuse API, such as prompt management, needs both keys, and they aren't both set.
    #[error("the Langfuse API is off because `LANGFUSE_PUBLIC_KEY` and `LANGFUSE_SECRET_KEY` aren't both set")]
    ApiDisabled,

    /// The Langfuse API needs the application's context, such as a request, command or job, and it
    /// was called outside it, such as in a task spawned with `tokio::spawn`.
    #[error(
        "the Langfuse API needs the application's context, such as a request, command or job; it was called outside it, such as in a task spawned with `tokio::spawn`"
    )]
    OutsideApplication,

    /// The keys belong to no Langfuse project, so they can't record or read anything.
    #[error("the Langfuse keys belong to no project")]
    NoProject,

    /// Langfuse has no version of the prompt `name` matching `selection`.
    #[error("Langfuse has no prompt `{name}` {selection}")]
    PromptNotFound {
        /// The prompt's name, including any folders.
        name: String,
        /// The label or version that was asked for.
        selection: PromptSelection,
    },

    /// Langfuse has no `resource`, such as a `dataset` or `dataset item`, named or identified by
    /// `name`.
    #[error("Langfuse has no {resource} `{name}`")]
    NotFound {
        /// What was asked for, such as `dataset` or `dataset item`.
        resource: &'static str,
        /// The name or id it was asked for by.
        name: String,
    },

    /// An experiment's settings can't work, such as a blank experiment id, so none of its items
    /// ran.
    #[error("the experiment can't run: {0}")]
    InvalidExperiment(String),

    /// A request to the Langfuse API failed, such as when Langfuse couldn't be reached, rejected
    /// the keys or sent a response that isn't understood.
    #[error("the request to the Langfuse API failed: {0}")]
    Api(#[from] laravel::http::client::Error),

    /// The prompt cache store couldn't be read or written.
    #[error("the Langfuse prompt cache failed: {0}")]
    Cache(laravel::Error),

    /// A payload given to a write, such as a dataset item's input, can't be represented as JSON,
    /// so nothing was sent.
    #[error("the payload can't be sent to Langfuse: {0}")]
    InvalidPayload(String),
}
