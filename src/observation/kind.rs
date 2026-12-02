/// Marks the observations that call a model, generations and embeddings, which also record the
/// model, its parameters, usage, cost and when the completion started.
#[derive(Debug)]
pub enum Generation {}

/// The Langfuse observation types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Span,
    Generation,
    Event,
    Embedding,
    Agent,
    Tool,
    Chain,
    Retriever,
    Guardrail,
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
