use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// A version of a prompt from Langfuse's prompt management, fetched with
/// `langfuse.prompts().get("support").fetch().await?`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Prompt {
    /// A prompt whose template is one piece of text.
    Text(TextPrompt),
    /// A prompt whose template is a list of chat messages.
    Chat(ChatPrompt),
}

impl Prompt {
    /// The prompt's name, including any folders, such as `support/refunds`.
    pub fn name(&self) -> &str {
        &self.details().name
    }

    /// The prompt's version number.
    pub fn version(&self) -> u32 {
        self.details().version
    }

    /// The labels this version has, such as `production`.
    pub fn labels(&self) -> &[String] {
        &self.details().labels
    }

    /// The prompt's tags, which are the same for every version.
    pub fn tags(&self) -> &[String] {
        &self.details().tags
    }

    /// The version's config, such as the model and its parameters.
    pub fn config(&self) -> &Value {
        &self.details().config
    }

    fn details(&self) -> &Details {
        match self {
            Self::Text(prompt) => &prompt.details,
            Self::Chat(prompt) => &prompt.details,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct Details {
    pub(crate) name: String,
    version: u32,
    labels: Vec<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    config: Value,
}

/// A text prompt's template, filled in with [`compile`](Self::compile).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct TextPrompt {
    #[serde(flatten)]
    details: Details,
    #[serde(rename = "prompt")]
    pub(crate) template: String,
}

impl TextPrompt {
    /// The template, with its `{{variables}}` unfilled.
    pub fn template(&self) -> &str {
        &self.template
    }
}

/// A chat prompt's messages, filled in with [`compile`](Self::compile) or
/// [`compile_with_placeholders`](Self::compile_with_placeholders).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ChatPrompt {
    #[serde(flatten)]
    pub(crate) details: Details,
    #[serde(rename = "prompt", deserialize_with = "chat_entries")]
    pub(crate) entries: Vec<ChatEntry>,
}

impl ChatPrompt {
    /// The messages and placeholders, with their `{{variables}}` unfilled.
    pub fn entries(&self) -> &[ChatEntry] {
        &self.entries
    }
}

/// One entry of a chat prompt: a message, or a placeholder for a list of messages that's filled
/// in when the prompt is compiled, such as the conversation so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatEntry {
    Message(ChatMessage),
    Placeholder { name: String },
}

/// A chat message, such as `ChatMessage::new("user", "Where is my refund?")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl ChatMessage {
    pub fn new(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
        }
    }
}

/// An entry as Langfuse sends it: a placeholder has the type `placeholder` and a name, and a
/// message has a role and content.
#[derive(Deserialize)]
struct RawEntry {
    r#type: Option<String>,
    name: Option<String>,
    role: Option<String>,
    content: Option<String>,
}

/// The chat entries Langfuse sent, skipping any that are neither a message nor a placeholder, as
/// the official SDKs do.
fn chat_entries<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<ChatEntry>, D::Error> {
    let entries = Vec::<RawEntry>::deserialize(deserializer)?;

    Ok(entries
        .into_iter()
        .filter_map(|entry| match entry {
            RawEntry {
                r#type: Some(kind),
                name: Some(name),
                ..
            } if kind == "placeholder" => Some(ChatEntry::Placeholder { name }),
            RawEntry {
                role: Some(role),
                content: Some(content),
                ..
            } => Some(ChatEntry::Message(ChatMessage { role, content })),
            _ => None,
        })
        .collect())
}
