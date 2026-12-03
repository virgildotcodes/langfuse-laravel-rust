use std::fmt::{self, Display};
use std::future::Future;
use std::pin::Pin;

use serde::Serialize;
use serde_json::{Map, Value};

use super::result::EvaluatorFailure;
use crate::client::Langfuse;
use crate::score::{Score, ScoreValue};

/// What an evaluator returns: the scores it gave, or its error's message.
type Evaluation<'a> = Pin<Box<dyn Future<Output = Result<Vec<Score>, String>> + Send + 'a>>;

/// What an item evaluator judges: the item's input, the task's output, and the item's expected
/// output and metadata, each `Value::Null` when the item has none.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EvaluatorInput {
    input: Value,
    output: Value,
    expected_output: Value,
    metadata: Value,
}

impl EvaluatorInput {
    pub(super) fn new(input: Value, output: Value, expected_output: Option<Value>, metadata: Option<Value>) -> Self {
        Self {
            input,
            output,
            expected_output: expected_output.unwrap_or_default(),
            metadata: metadata.unwrap_or_default(),
        }
    }

    /// The item's input.
    pub fn input(&self) -> &Value {
        &self.input
    }

    /// What the task returned for the item.
    pub fn output(&self) -> &Value {
        &self.output
    }

    /// The output the item expects, or `Value::Null`.
    pub fn expected_output(&self) -> &Value {
        &self.expected_output
    }

    /// The item's metadata, or `Value::Null`.
    pub fn metadata(&self) -> &Value {
        &self.metadata
    }
}

/// What an evaluator may return: one [`Score`] or a `Vec` of any number of them.
pub trait IntoScores {
    /// The scores.
    fn into_scores(self) -> Vec<Score>;
}

impl IntoScores for Score {
    fn into_scores(self) -> Vec<Score> {
        vec![self]
    }
}

impl IntoScores for Vec<Score> {
    fn into_scores(self) -> Vec<Score> {
        self
    }
}

/// An evaluator registered under `name` that judges an `A`: an item's [`EvaluatorInput`], or the
/// successful items of a run.
pub(super) struct Evaluator<'a, A> {
    pub(super) name: String,
    evaluate: Box<dyn Fn(A) -> Evaluation<'a> + Send + Sync + 'a>,
}

impl<'a, A> Evaluator<'a, A> {
    pub(super) fn new<F, Fut, R, E>(name: String, evaluate: F) -> Self
    where
        F: Fn(A) -> Fut + Send + Sync + 'a,
        Fut: Future<Output = Result<R, E>> + Send + 'a,
        R: IntoScores,
        E: Display,
    {
        Self {
            name,
            evaluate: Box::new(move |argument| {
                let evaluation = evaluate(argument);
                Box::pin(async move {
                    evaluation
                        .await
                        .map(IntoScores::into_scores)
                        .map_err(|error| error.to_string())
                })
            }),
        }
    }

    pub(super) fn evaluate(&self, argument: A) -> Evaluation<'a> {
        (self.evaluate)(argument)
    }
}

impl<A> fmt::Debug for Evaluator<'_, A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Evaluator").field(&self.name).finish()
    }
}

/// The scores evaluators gave and were sent, and the evaluators' failures.
#[derive(Debug, Default)]
pub(super) struct Evaluations {
    pub(super) scores: Vec<Score>,
    pub(super) failures: Vec<EvaluatorFailure>,
}

impl Evaluations {
    /// Settles what `evaluator` returned for the item at `item_index`, or for the run: sends each
    /// score `retarget` gives it that Langfuse would accept, and lists the evaluator's error and
    /// every other score as a failure.
    pub(super) fn settle(
        &mut self,
        langfuse: &Langfuse,
        evaluator: &str,
        item_index: Option<usize>,
        returned: Result<Vec<Score>, String>,
        retarget: impl Fn(Score) -> Score,
    ) {
        let failure = |message| EvaluatorFailure {
            evaluator: evaluator.to_owned(),
            item_index,
            message,
        };
        let scores = match returned {
            Ok(scores) => scores,
            Err(message) => return self.failures.push(failure(message)),
        };

        for score in scores.into_iter().map(&retarget) {
            match score.problem() {
                Some(problem) => {
                    let message = format!("the score {:?} can't be sent: {problem}", score.name());
                    self.failures.push(failure(message));
                }
                None => {
                    langfuse.score(score.clone());
                    self.scores.push(score);
                }
            }
        }
    }
}

/// `scores` as an evaluator observation records them: each one's name, value and any comment and
/// metadata.
pub(super) fn recorded(scores: &[Score]) -> Value {
    scores
        .iter()
        .map(|score| {
            let mut recorded = Map::new();
            recorded.insert("name".into(), score.name().into());
            recorded.insert("value".into(), value(score.value()));
            if let Some(comment) = score.comment_text() {
                recorded.insert("comment".into(), comment.into());
            }
            if !score.metadata_map().is_empty() {
                recorded.insert("metadata".into(), Value::Object(score.metadata_map().clone()));
            }
            Value::Object(recorded)
        })
        .collect()
}

fn value(value: &ScoreValue) -> Value {
    match value {
        ScoreValue::Numeric(number) => (*number).into(),
        ScoreValue::Boolean(boolean) => (*boolean).into(),
        ScoreValue::Categorical(text) | ScoreValue::Text(text) => text.as_str().into(),
    }
}
