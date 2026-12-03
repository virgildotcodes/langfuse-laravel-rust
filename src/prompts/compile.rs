use super::prompt::{ChatEntry, ChatMessage, ChatPrompt, TextPrompt};

const OPENING: &str = "{{";
const CLOSING: &str = "}}";

impl TextPrompt {
    /// The template with each `{{variable}}` replaced by its value, such as
    /// `prompt.compile(&[("name", "Ada")])`. Spaces inside the braces are ignored, as in
    /// `{{ name }}`, and variables without a value are kept as they are.
    pub fn compile(&self, variables: &[(&str, &str)]) -> String {
        fill(&self.template, variables)
    }
}

impl ChatPrompt {
    /// The messages with each `{{variable}}` filled in, as [`TextPrompt::compile`] does. Its
    /// placeholders are kept as they are.
    pub fn compile(&self, variables: &[(&str, &str)]) -> Vec<ChatEntry> {
        self.compile_with_placeholders(variables, &[])
    }

    /// The messages with each `{{variable}}` filled in, and each placeholder replaced by the
    /// messages given for it, whose variables are filled in too:
    /// `chat.compile_with_placeholders(&[("name", "Ada")], &[("history", &history)])`.
    ///
    /// Placeholders without messages are kept as they are, with a warning, as the official
    /// SDKs do.
    pub fn compile_with_placeholders(
        &self,
        variables: &[(&str, &str)],
        placeholders: &[(&str, &[ChatMessage])],
    ) -> Vec<ChatEntry> {
        let mut compiled = Vec::with_capacity(self.entries.len());
        let mut unfilled = Vec::new();

        for entry in &self.entries {
            match entry {
                ChatEntry::Message(message) => compiled.push(ChatEntry::Message(message.filled(variables))),
                ChatEntry::Placeholder { name } => match placeholders.iter().rev().find(|(key, _)| key == name) {
                    Some((_, messages)) => compiled.extend(
                        messages
                            .iter()
                            .map(|message| ChatEntry::Message(message.filled(variables))),
                    ),
                    None => {
                        unfilled.push(name.as_str());
                        compiled.push(entry.clone());
                    }
                },
            }
        }

        if !unfilled.is_empty() {
            tracing::warn!(
                target: "langfuse",
                "the chat prompt `{}` has placeholders without messages, so they're kept: {unfilled:?}",
                self.details.name,
            );
        }

        compiled
    }
}

impl ChatMessage {
    fn filled(&self, variables: &[(&str, &str)]) -> Self {
        Self::new(self.role.clone(), fill(&self.content, variables))
    }
}

/// `template` with each `{{variable}}` that has a value replaced by it, parsed as the official
/// SDKs' template parser does: the name is the text between the braces without surrounding
/// spaces, and a later value for the same name wins.
fn fill(template: &str, variables: &[(&str, &str)]) -> String {
    let mut filled = String::with_capacity(template.len());
    let mut rest = template;

    while let Some(start) = rest.find(OPENING)
        && let Some(length) = rest[start + OPENING.len()..].find(CLOSING)
    {
        let name_end = start + OPENING.len() + length;
        let end = name_end + CLOSING.len();
        let name = rest[start + OPENING.len()..name_end].trim();

        filled.push_str(&rest[..start]);
        match variables.iter().rev().find(|(key, _)| *key == name) {
            Some((_, value)) => filled.push_str(value),
            None => filled.push_str(&rest[start..end]),
        }
        rest = &rest[end..];
    }
    filled.push_str(rest);

    filled
}
