use std::convert::Infallible;
use std::sync::Arc;

use laravel::context::Context;
use laravel::time::Timestamp;
use serde_json::{Map, Value};

use super::builder::ExperimentTask;
use super::result::{ExperimentResult, ItemFailure, ItemResult};
use super::{ExperimentContext, ExperimentItem, ItemRecord, short_hash};
use crate::client::Langfuse;
use crate::error::Error;
use crate::observation::ObservationBuilder;

/// How many items run at once.
const MAX_CONCURRENCY: usize = 50;

/// Why an item without input fails.
const NO_INPUT: &str = "the experiment item has no input";

/// An experiment run, with its id and run name settled.
pub(super) struct Experiment<'a> {
    pub(super) langfuse: &'a Langfuse,
    pub(super) id: String,
    pub(super) url: Option<String>,
    pub(super) name: String,
    pub(super) run_name: String,
    pub(super) description: Option<String>,
    pub(super) metadata: Map<String, Value>,
    pub(super) task: ExperimentTask<'a>,
}

/// The experiment id set explicitly, if any, which mustn't be blank.
pub(super) fn explicit_id(explicit: Option<String>) -> Result<Option<String>, Error> {
    match explicit {
        Some(id) if id.trim().is_empty() => Err(Error::InvalidExperiment("its experiment id is blank".to_owned())),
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

/// The id of the project the run's items go to, or `None` when they can't be sent or, with a
/// warning, when Langfuse can't tell it.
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
    /// Runs the task on every item and flushes their observations.
    pub(super) async fn run(self, items: Vec<ExperimentItem>) -> ExperimentResult {
        let experiment = &self;
        let Ok(outcomes) = laravel::task::map(
            items.into_iter().enumerate(),
            MAX_CONCURRENCY,
            |(index, item)| async move { Ok::<_, Infallible>(experiment.item(index, item).await) },
        )
        .await;
        let (items, failures): (Vec<_>, Vec<_>) = outcomes.into_iter().partition(Result::is_ok);
        let delivery = self.langfuse.flush().await;

        ExperimentResult {
            name: self.name,
            run_name: self.run_name,
            description: self.description,
            experiment_id: self.id,
            experiment_url: self.url,
            items: items.into_iter().flatten().collect(),
            failures: failures.into_iter().filter_map(Result::err).collect(),
            delivery,
        }
    }

    /// Runs the task on `item` inside its run and task observations.
    async fn item(&self, index: usize, item: ExperimentItem) -> Result<ItemResult, ItemFailure> {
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
        let outcome = self
            .observed(self.langfuse.span("experiment-item-run"), &item, &record)
            .experiment_item_run(Arc::new(context.clone()))
            .run(async |run| {
                trace_id = run.trace_id();
                if item.input.is_null() {
                    return Err(NO_INPUT.to_owned());
                }

                let (output, task_observation_id) = self
                    .observed(self.langfuse.span("experiment-item-task"), &item, &record)
                    .run(async |task| {
                        let context = Arc::new(context.with_root_observation(task.id()));
                        run.set_experiment(context.clone());
                        task.set_experiment(context.clone());
                        let output = task
                            .scope()
                            .in_experiment(context)
                            .enter(self.task.call(item.clone()))
                            .await?;
                        task.output(&output);
                        Ok::<_, String>((output, task.id()))
                    })
                    .await?;
                run.output(&output);
                Ok((output, task_observation_id))
            })
            .await;

        match outcome {
            Ok((output, task_observation_id)) => Ok(ItemResult {
                index,
                item,
                item_id,
                output,
                trace_id,
                task_observation_id,
            }),
            Err(message) => Err(ItemFailure {
                index,
                item_id,
                trace_id,
                message,
            }),
        }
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
