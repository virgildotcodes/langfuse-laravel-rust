use std::borrow::Cow;
use std::fmt::Display;

use serde::Serialize;
use serde_json::Value;

use super::kind::Kind;
use super::state::{Observation, payload};
use crate::client::Langfuse;

/// An observation about to start, created with `langfuse.span(name)`.
#[derive(Debug)]
#[must_use = "an observation records nothing until it runs"]
pub struct ObservationBuilder<'a> {
    langfuse: &'a Langfuse,
    kind: Kind,
    name: Cow<'static, str>,
    input: Option<Value>,
}

impl<'a> ObservationBuilder<'a> {
    pub(crate) fn new(langfuse: &'a Langfuse, kind: Kind, name: Cow<'static, str>) -> Self {
        Self {
            langfuse,
            kind,
            name,
            input: None,
        }
    }

    /// Records what the observed work starts from.
    pub fn input(mut self, input: impl Serialize) -> Self {
        self.input = payload(input);
        self
    }

    /// Runs `work` inside the observation, which ends when `work` returns. The result is returned
    /// unchanged; recording it never fails the work.
    pub async fn run<T, E: Display>(self, work: impl AsyncFnOnce(&Observation) -> Result<T, E>) -> Result<T, E> {
        let observation = Observation::start(self.kind, self.name, self.input);
        let result = work(&observation).await;
        self.langfuse.finish(observation);
        result
    }
}
