use std::convert::Infallible;
use std::sync::Arc;

use laravel::context::Context;
use laravel::time::Timestamp;
use serde_json::{Map, Value};

use super::builder::ExperimentTask;
use super::result::{ExperimentResult, ItemFailure, ItemResult};
use super::{ExperimentContext, ExperimentItem, ItemRecord};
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
    pub(super) name: String,
    pub(super) run_name: String,
    pub(super) description: Option<String>,
    pub(super) metadata: Map<String, Value>,
    pub(super) task: ExperimentTask<'a>,
}

/// The experiment id set explicitly, which mustn't be blank, or a random one.
pub(super) fn experiment_id(explicit: Option<String>) -> Result<String, Error> {
    match explicit {
        Some(id) if id.trim().is_empty() => Err(Error::InvalidExperiment("its experiment id is blank".to_owned())),
        Some(id) => Ok(id),
        None => Ok(format!("{:016x}", rand::random::<u64>())),
    }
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
            item_id.clone(),
            item.metadata.as_ref().and_then(Value::as_object).cloned(),
        );
        let record = Arc::new(ItemRecord {
            description: self.description.clone(),
            expected_output: item.expected_output.clone(),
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
    /// the item's metadata, then the experiment's, then the experiment and run names, which win.
    fn observed<'b>(
        &self,
        observation: ObservationBuilder<'b>,
        item: &ExperimentItem,
        record: &Arc<ItemRecord>,
    ) -> ObservationBuilder<'b> {
        let item_metadata = item.metadata.as_ref().and_then(Value::as_object).into_iter().flatten();
        item_metadata
            .chain(&self.metadata)
            .fold(observation, |observation, (key, value)| {
                observation.metadata(key.clone(), value)
            })
            .metadata("experiment_name", &self.name)
            .metadata("experiment_run_name", &self.run_name)
            .input(&item.input)
            .experiment_item(record.clone())
    }
}
