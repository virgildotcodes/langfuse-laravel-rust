use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

/// A version of a prompt from Langfuse's prompt management, fetched with
/// `langfuse.prompts().get("support").fetch().await?`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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

    /// The prompt's version number, which is 0 for a [fallback](Self::is_fallback).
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

    /// Whether this is the request's fallback, used because the prompt couldn't be fetched. A
    /// fallback has no version in Langfuse, no labels and no tags.
    pub fn is_fallback(&self) -> bool {
        self.details().is_fallback
    }

    pub(crate) fn text_fallback(name: String, template: String) -> Self {
        Self::Text(TextPrompt {
            details: Details::fallback(name),
            template,
        })
    }

    pub(crate) fn chat_fallback(name: String, messages: Vec<ChatMessage>) -> Self {
        Self::Chat(ChatPrompt {
            details: Details::fallback(name),
            entries: messages.into_iter().map(ChatEntry::Message).collect(),
        })
    }

    /// Version 1 of the text prompt `name`, labelled `production`, as a fake serves it.
    pub(crate) fn text_stub(name: String, template: String) -> Self {
        Self::Text(TextPrompt {
            details: Details::stub(name),
            template,
        })
    }

    /// Version 1 of the chat prompt `name`, labelled `production`, as a fake serves it.
    pub(crate) fn chat_stub(name: String, entries: Vec<ChatEntry>) -> Self {
        Self::Chat(ChatPrompt {
            details: Details::stub(name),
            entries,
        })
    }

    fn details(&self) -> &Details {
        match self {
            Self::Text(prompt) => &prompt.details,
            Self::Chat(prompt) => &prompt.details,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Details {
    pub(crate) name: String,
    version: u32,
    labels: Vec<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    config: Value,
    #[serde(skip)]
    is_fallback: bool,
}

impl Details {
    fn fallback(name: String) -> Self {
        Self {
            name,
            version: 0,
            labels: Vec::new(),
            tags: Vec::new(),
            config: Value::Null,
            is_fallback: true,
        }
    }

    fn stub(name: String) -> Self {
        Self {
            name,
            version: 1,
            labels: vec!["production".to_owned()],
            tags: Vec::new(),
            config: Value::Object(Map::new()),
            is_fallback: false,
        }
    }
}

/// A text prompt's template, filled in with [`compile`](Self::compile).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatPrompt {
    #[serde(flatten)]
    pub(crate) details: Details,
    #[serde(rename = "prompt", serialize_with = "raw_entries", deserialize_with = "chat_entries")]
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
    /// A message, whose `{{variables}}` are filled in when the prompt is compiled.
    Message(ChatMessage),
    /// A placeholder for the messages given for `name` when the prompt is compiled with
    /// [`ChatPrompt::compile_with_placeholders`].
    Placeholder {
        /// The name the messages are given for, such as `history`.
        name: String,
    },
}

/// A chat message, such as `ChatMessage::new("user", "Where is my refund?")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    /// Who the message is from, such as `system`, `user` or `assistant`.
    pub role: String,
    /// The message's text.
    pub content: String,
}

impl ChatMessage {
    /// A message from `role` with the text `content`.
    pub fn new(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
        }
    }
}

/// A new version of a prompt, created with `langfuse.prompts().create(prompt).await?`. Creating a
/// version of a prompt that doesn't exist yet creates the prompt.
///
/// ```
/// use langfuse::{ChatEntry, ChatMessage, NewPrompt};
/// use serde_json::json;
///
/// let text = NewPrompt::text("support", "Help {{name}}.")
///     .labels(["production"])
///     .config(json!({"model": "gpt-4o"}))
///     .commit_message("Greet customers by name");
///
/// let chat = NewPrompt::chat(
///     "support",
///     [
///         ChatEntry::Message(ChatMessage::new("system", "You help {{name}}.")),
///         ChatEntry::Placeholder { name: "history".to_owned() },
///     ],
/// );
/// ```
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewPrompt {
    name: String,
    #[serde(flatten)]
    template: NewTemplate,
    #[serde(skip_serializing_if = "Option::is_none")]
    labels: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    config: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", content = "prompt", rename_all = "lowercase")]
enum NewTemplate {
    Text(String),
    Chat(#[serde(serialize_with = "raw_entries")] Vec<ChatEntry>),
}

impl NewPrompt {
    /// A text prompt `name`, including any folders, such as `support/refunds`, whose template
    /// may use `{{variables}}`.
    pub fn text(name: impl Into<String>, template: impl Into<String>) -> Self {
        Self::new(name.into(), NewTemplate::Text(template.into()))
    }

    /// A chat prompt `name`, including any folders, made of messages and placeholders.
    pub fn chat(name: impl Into<String>, entries: impl IntoIterator<Item = ChatEntry>) -> Self {
        Self::new(name.into(), NewTemplate::Chat(entries.into_iter().collect()))
    }

    fn new(name: String, template: NewTemplate) -> Self {
        Self {
            name,
            template,
            labels: None,
            tags: None,
            config: None,
            commit_message: None,
        }
    }

    /// Labels for the new version, such as `production`. Langfuse moves each label here from the
    /// version that had it.
    pub fn labels(mut self, labels: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.labels = Some(labels.into_iter().map(Into::into).collect());
        self
    }

    /// Tags for the prompt, which apply to all of its versions.
    pub fn tags(mut self, tags: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.tags = Some(tags.into_iter().map(Into::into).collect());
        self
    }

    /// The new version's config, such as the model and its parameters.
    pub fn config(mut self, config: Value) -> Self {
        self.config = Some(config);
        self
    }

    /// A message describing what changed in the new version.
    pub fn commit_message(mut self, message: impl Into<String>) -> Self {
        self.commit_message = Some(message.into());
        self
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }
}

/// An entry as Langfuse sends it: a placeholder has the type `placeholder` and a name, and a
/// message has a role and content.
#[derive(Serialize, Deserialize)]
struct RawEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    r#type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<String>,
}

/// The chat entries as Langfuse sends them, so a cached prompt reads back the same.
fn raw_entries<S: Serializer>(entries: &[ChatEntry], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(entries.iter().map(|entry| match entry {
        ChatEntry::Message(message) => RawEntry {
            r#type: None,
            name: None,
            role: Some(message.role.clone()),
            content: Some(message.content.clone()),
        },
        ChatEntry::Placeholder { name } => RawEntry {
            r#type: Some("placeholder".to_owned()),
            name: Some(name.clone()),
            role: None,
            content: None,
        },
    }))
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
