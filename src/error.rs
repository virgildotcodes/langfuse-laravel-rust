/// Errors from the Langfuse integration.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The Langfuse settings can't work, so the application doesn't boot.
    #[error("the Langfuse configuration is invalid:{}", .0.iter().map(|problem| format!("\n  - {problem}")).collect::<String>())]
    InvalidConfig(Vec<String>),
}
