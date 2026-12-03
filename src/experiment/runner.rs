use std::convert::Infallible;
use std::sync::Arc;

use laravel::context::Context;
use laravel::time::Timestamp;
use serde_json::{Map, Value};

use super::builder::ExperimentTask;
use super::evaluation::{Evaluations, Evaluator, EvaluatorInput, recorded};
use super::result::{EvaluatorFailure, ExperimentResult, ItemFailure, ItemResult};
use super::{ExperimentContext, ExperimentItem, ItemRecord, short_hash};
use crate::client::Langfuse;
use crate::error::Error;
use crate::observation::ObservationBuilder;
use crate::score::Score;

/// Why an item without input fails.
const NO_INPUT: &str = "the experiment item has no input";

/// Why an item with a blank id fails: Langfuse leaves an item with an empty id out of the
/// experiment's items.
const BLANK_ID: &str = "the experiment item's id is blank";

/// An experiment run, with its id and run name settled.
pub(super) struct Experiment<'a> {
    pub(super) langfuse: &'a Langfuse,
    pub(super) id: String,
    pub(super) url: Option<String>,
    pub(super) name: String,
    pub(super) run_name: String,
    pub(super) description: Option<String>,
    pub(super) metadata: Map<String, Value>,
    pub(super) max_concurrency: usize,
    pub(super) task: ExperimentTask<'a>,
    pub(super) item_evaluators: Vec<Evaluator<'a, EvaluatorInput>>,
    pub(super) run_evaluators: Vec<Evaluator<'a, Vec<ItemResult>>>,
}

/// The experiment id set explicitly, if any, which mustn't be blank or hold a comma, as Langfuse
/// reads a comma in an experiment id filter as separating several ids.
pub(super) fn explicit_id(explicit: Option<String>) -> Result<Option<String>, Error> {
    match explicit {
        Some(id) if id.trim().is_empty() => Err(Error::InvalidExperiment("its experiment id is blank".to_owned())),
        Some(id) if id.contains(',') => Err(Error::InvalidExperiment(format!(
            "its experiment id {id:?} contains a comma, which Langfuse reads as separating ids"
        ))),
        explicit => Ok(explicit),
    }
}

/// The experiment id of a run without one: for a dataset's items in a known project, the
/// stable id Langfuse and the official SDKs derive from the project, the dataset and the run
/// name, and otherwise a random one.
pub(super) fn generated_id(project_id: Option<&str>, dataset_id: Option<&str>, run_name: &str) -> String {
    match (project_id, dataset_id) {
        (Some(project_id), Some(dataset_id)) => {
            let identity = ["langfuse-experiment-v1", project_id, dataset_id, run_name];
            short_hash(serde_json::to_string(&identity).expect("strings always encode as JSON"))
        }
        _ => format!("{:016x}", rand::random::<u64>()),
    }
}

/// The id of the project the run's items go to, or `None` when they can't be sent, when a fake
/// has no project or, with a warning, when Langfuse can't tell it.
pub(super) async fn project_id(langfuse: &Langfuse) -> Option<String> {
    if !langfuse.can_export() {
        return None;
    }

    langfuse
        .project_id()
        .await
        .inspect_err(|error| {
            tracing::warn!(target: "langfuse", "the experiment can't link to its results, as its project is unknown: {error}");
        })
        .ok()
        .flatten()
}

/// The page comparing the run's results in Langfuse.
pub(super) fn experiment_url(langfuse: &Langfuse, project_id: &str, experiment_id: &str) -> String {
    format!(
        "{}/project/{project_id}/experiments/results?baseline={}",
        langfuse.base_url(),
        percent_encoded(experiment_id)
    )
}

/// `text` with every byte except unreserved URL characters percent-encoded, so it's one query
/// value whatever it holds.
fn percent_encoded(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => char::from(byte).to_string(),
            byte => format!("%{byte:02X}"),
        })
        .collect()
}

/// `name` and the current time, which tests can move in the application's context; outside it,
/// such as in a task spawned with `tokio::spawn`, there's only the system's time.
pub(super) fn default_run_name(name: &str) -> String {
    let now = match Context::current() {
        Some(_) => laravel::now().timestamp(),
        None => Timestamp::now(),
    };
    format!("{name} - {now:.3}")
}

impl Experiment<'_> {
    /// Runs the task and item evaluators on every item, then the run evaluators on the successful
    /// items, and flushes the observations and scores.
    pub(super) async fn run(self, items: Vec<ExperimentItem>) -> ExperimentResult {
        let experiment = &self;
        let Ok(outcomes) = laravel::task::map(
            items.into_iter().enumerate(),
            self.max_concurrency,
            |(index, item)| async move { Ok::<_, Infallible>(experiment.item(index, item).await) },
        )
        .await;
        let (mut items, mut failures, mut evaluator_failures) = (Vec::new(), Vec::new(), Vec::new());
        for (outcome, item_evaluator_failures) in outcomes {
            match outcome {
                Ok(item) => items.push(item),
                Err(failure) => failures.push(failure),
            }
            evaluator_failures.extend(item_evaluator_failures);
        }
        let run_evaluations = self.evaluate_run(&items).await;
        evaluator_failures.extend(run_evaluations.failures);
        let delivery = self.langfuse.flush().await;

        ExperimentResult {
            name: self.name,
            run_name: self.run_name,
            description: self.description,
            experiment_id: self.id,
            experiment_url: self.url,
            items,
            failures,
            run_scores: run_evaluations.scores,
            evaluator_failures,
            delivery,
        }
    }

    /// Runs the task on `item` inside its run and task observations, then, when it succeeds, the
    /// item evaluators, and returns the item's result with the evaluators' failures.
    async fn item(
        &self,
        index: usize,
        item: ExperimentItem,
    ) -> (Result<ItemResult, ItemFailure>, Vec<EvaluatorFailure>) {
        let item_id = item.resolved_id();
        let context = ExperimentContext::new(
            self.id.clone(),
            self.run_name.clone(),
            self.metadata.clone(),
            item.dataset.as_ref().map(|dataset| dataset.id.clone()),
            item_id.clone(),
            item.metadata.as_ref().and_then(Value::as_object).cloned(),
        );
        let record = Arc::new(ItemRecord {
            description: self.description.clone(),
            expected_output: item.expected_output.clone(),
            version: item.dataset.as_ref().and_then(|dataset| dataset.version),
        });

        let mut trace_id = String::new();
        let mut evaluator_failures = Vec::new();
        let outcome = self
            .observed(self.langfuse.span("experiment-item-run"), &item, &record)
            .experiment_item_run(Arc::new(context.clone()))
            .run(async |run| {
                trace_id = run.trace_id();
                if let Some(problem) = item.unrepresentable() {
                    return Err(problem.to_owned());
                }
                if item.input.is_null() {
                    return Err(NO_INPUT.to_owned());
                }
                if item_id.trim().is_empty() {
                    return Err(BLANK_ID.to_owned());
                }

                let (output, task_observation_id, context) = self
                    .observed(self.langfuse.span("experiment-item-task"), &item, &record)
                    .run(async |task| {
                        let context = Arc::new(context.with_root_observation(task.id()));
                        run.set_experiment(context.clone());
                        task.set_experiment(context.clone());
                        // Called inside the scope, so a task's code before its future sees the item.
                        let output = task
                            .scope()
                            .in_experiment(context.clone())
                            .enter(async { self.task.call(item.clone()).await })
                            .await?;
                        task.output(&output);
                        Ok::<_, String>((output, task.id(), context))
                    })
                    .await?;
                run.output(&output);

                let case = EvaluatorInput::new(
                    item.input.clone(),
                    output.clone(),
                    item.expected_output.clone(),
                    item.metadata.clone(),
                );
                let evaluations = run
                    .scope()
                    .in_experiment(context)
                    .enter(self.evaluate_item(index, case, &run.trace_id(), &task_observation_id))
                    .await;
                evaluator_failures = evaluations.failures;
                Ok((output, task_observation_id, evaluations.scores))
            })
            .await;

        let outcome = match outcome {
            Ok((output, task_observation_id, scores)) => Ok(ItemResult {
                index,
                item,
                item_id,
                output,
                trace_id,
                task_observation_id,
                scores,
            }),
            Err(message) => Err(ItemFailure {
                index,
                item_id,
                trace_id,
                message,
            }),
        };
        (outcome, evaluator_failures)
    }

    /// Runs the item evaluators on the item at `index` one after another, each inside an
    /// `evaluator` observation under an `experiment-item-evaluation` one, and sends their scores
    /// as scores of its task observation from inside that subtree.
    async fn evaluate_item(
        &self,
        index: usize,
        case: EvaluatorInput,
        trace_id: &str,
        task_observation_id: &str,
    ) -> Evaluations {
        let mut evaluations = Evaluations::default();
        if self.item_evaluators.is_empty() {
            return evaluations;
        }

        self.langfuse
            .span("experiment-item-evaluation")
            .run_infallible(async |_| {
                for evaluator in &self.item_evaluators {
                    let returned = self
                        .langfuse
                        .evaluator(evaluator.name.clone())
                        .input(&case)
                        .run(async |observation| {
                            let scores = evaluator.evaluate(case.clone()).await?;
                            observation.output(recorded(&scores));
                            Ok::<_, String>(scores)
                        })
                        .await;
                    evaluations.settle(self.langfuse, &evaluator.name, Some(index), returned, |score| {
                        score.observation(trace_id, task_observation_id)
                    });
                }
            })
            .await;
        evaluations
    }

    /// Runs the run evaluators on the successful `items` one after another and sends their scores
    /// as scores of the dataset run whose id is the experiment id.
    async fn evaluate_run(&self, items: &[ItemResult]) -> Evaluations {
        let mut evaluations = Evaluations::default();
        for evaluator in &self.run_evaluators {
            let returned = evaluator.evaluate(items.to_vec()).await;
            evaluations.settle(self.langfuse, &evaluator.name, None, returned, |score: Score| {
                score.dataset_run(&self.id)
            });
        }
        evaluations
    }

    /// `observation` as an item's run or task observation: with the item's input, its record and
    /// the item's metadata, then the experiment's, then the experiment and run names and, for a
    /// dataset's item, the dataset and item ids, which win.
    fn observed<'b>(
        &self,
        observation: ObservationBuilder<'b>,
        item: &ExperimentItem,
        record: &Arc<ItemRecord>,
    ) -> ObservationBuilder<'b> {
        let item_metadata = item.metadata.as_ref().and_then(Value::as_object).into_iter().flatten();
        let observation = item_metadata
            .chain(&self.metadata)
            .fold(observation, |observation, (key, value)| {
                observation.metadata(key.clone(), value)
            })
            .metadata("experiment_name", &self.name)
            .metadata("experiment_run_name", &self.run_name)
            .input(&item.input)
            .experiment_item(record.clone());
        match &item.dataset {
            Some(dataset) => observation
                .metadata("dataset_id", &dataset.id)
                .metadata("dataset_item_id", item.resolved_id()),
            None => observation,
        }
    }
}
