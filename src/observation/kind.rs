/// Marks the observations that call a model, generations and embeddings, which also record the
/// model, its parameters, usage, cost and when the completion started.
#[derive(Debug)]
pub enum Generation {}

/// The Langfuse observation types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A unit of work, from [`Langfuse::span`](crate::Langfuse::span).
    Span,
    /// A call to a language model, from [`Langfuse::generation`](crate::Langfuse::generation).
    Generation,
    /// Something that happened at one instant, from [`Langfuse::event`](crate::Langfuse::event).
    Event,
    /// A call to an embedding model, from [`Langfuse::embedding`](crate::Langfuse::embedding).
    Embedding,
    /// An agent deciding which steps to take, from [`Langfuse::agent`](crate::Langfuse::agent).
    Agent,
    /// A tool call, from [`Langfuse::tool`](crate::Langfuse::tool).
    Tool,
    /// A chain of steps that pass their results along, from [`Langfuse::chain`](crate::Langfuse::chain).
    Chain,
    /// Retrieving context, from [`Langfuse::retriever`](crate::Langfuse::retriever).
    Retriever,
    /// A check against harmful input or output, from [`Langfuse::guardrail`](crate::Langfuse::guardrail).
    Guardrail,
    /// Judging another observation's output, from [`Langfuse::evaluator`](crate::Langfuse::evaluator).
    Evaluator,
}

impl Kind {
    pub(crate) const ALL: [Self; 10] = [
        Self::Span,
        Self::Generation,
        Self::Event,
        Self::Embedding,
        Self::Agent,
        Self::Tool,
        Self::Chain,
        Self::Retriever,
        Self::Guardrail,
        Self::Evaluator,
    ];

    /// The value of the `langfuse.observation.type` attribute.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Span => "span",
            Self::Generation => "generation",
            Self::Event => "event",
            Self::Embedding => "embedding",
            Self::Agent => "agent",
            Self::Tool => "tool",
            Self::Chain => "chain",
            Self::Retriever => "retriever",
            Self::Guardrail => "guardrail",
            Self::Evaluator => "evaluator",
        }
    }
}
