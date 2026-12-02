use std::time::Duration;

use laravel::cache::Repository;
use sha2::{Digest, Sha256};

use crate::api::PromptSelection;

/// Where a prompt version is cached: a key derived from the server, the project, the prompt, the
/// selected version and the prompt's revision, so replacing the revision makes every cached
/// version of the prompt unreachable.
pub(crate) async fn key(
    cache: &Repository,
    base_url: &str,
    public_key: &str,
    name: &str,
    selection: &PromptSelection,
) -> laravel::Result<String> {
    let revision = revision(cache, base_url, public_key, name).await?;
    let selection = match selection {
        PromptSelection::Label(label) => ("label", label.clone()),
        PromptSelection::Version(version) => ("version", version.to_string()),
    };

    Ok(format!(
        "langfuse:prompt:{}",
        digest(&(base_url, public_key, name, selection, revision))
    ))
}

/// Where the revision of the prompt `name` is kept.
fn revision_key(base_url: &str, public_key: &str, name: &str) -> String {
    format!("langfuse:prompt-rev:{}", digest(&(base_url, public_key, name)))
}

/// The prompt's revision, created when it has none. A random revision, rather than a counter,
/// keeps old versions unreachable even after the revision itself is evicted.
async fn revision(cache: &Repository, base_url: &str, public_key: &str, name: &str) -> laravel::Result<String> {
    let key = revision_key(base_url, public_key, name);
    if let Some(revision) = cache.get(&key).await? {
        return Ok(revision);
    }

    let revision = new_revision();
    if cache.add(&key, &revision, Duration::MAX).await? {
        return Ok(revision);
    }

    // Another fetch created the revision first.
    Ok(cache.get(&key).await?.unwrap_or(revision))
}

/// Replace the prompt's revision, so the versions cached under the old one are never read again,
/// even when a refresh that started before the change stores one after it.
pub(crate) async fn replace_revision(
    cache: &Repository,
    base_url: &str,
    public_key: &str,
    name: &str,
) -> laravel::Result<()> {
    cache
        .put(&revision_key(base_url, public_key, name), new_revision(), Duration::MAX)
        .await
}

fn new_revision() -> String {
    format!("{:032x}", rand::random::<u128>())
}

/// The hex SHA-256 of `parts` encoded as a JSON array, so different parts can't collide.
fn digest(parts: &impl serde::Serialize) -> String {
    let encoded = serde_json::to_vec(parts).expect("strings and numbers always encode as JSON");

    Sha256::digest(encoded)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
