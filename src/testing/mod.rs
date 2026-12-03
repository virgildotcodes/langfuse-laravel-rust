mod recorded;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use laravel::time::Timestamp;
use opentelemetry_sdk::trace::SpanData;
use serde_json::Value;

pub use recorded::{RecordedObservation, RecordedScore};

use crate::api::PromptSelection;
use crate::client::Langfuse;
use crate::datasets::DatasetSnapshot;
use crate::error::Error;
use crate::prompts::{ChatEntry, Prompt};

/// What a fake Langfuse service records, and the prompts, datasets and project it serves.
#[derive(Debug, Default)]
pub(crate) struct Fake {
    recording: Arc<Recording>,
    prompts: BTreeMap<String, Prompt>,
    datasets: BTreeMap<String, DatasetSnapshot>,
    project_id: Option<String>,
}

/// The finished observations and the scores a fake received, in order.
#[derive(Debug, Default)]
pub(crate) struct Recording {
    observations: Mutex<Vec<SpanData>>,
    scores: Mutex<Vec<Value>>,
}

impl Langfuse {
    /// A Langfuse service for tests that records observations and scores in memory instead of
    /// sending them, and serves prompts stubbed with [`with_prompt`](Self::with_prompt) and
    /// datasets stubbed with [`with_dataset`](Self::with_dataset). It records whatever the
    /// Langfuse settings say, so tests need no keys, and samples every trace. Like the real
    /// service, it records nothing more once it's [shut down](Self::shutdown).
    ///
    /// Experiments run against it as they would against Langfuse, recording their observations
    /// and scores, and link to their results when it's given a project with
    /// [`with_project_id`](Self::with_project_id).
    ///
    /// Calls that would write to Langfuse or read anything else from it, such as creating
    /// prompts and datasets, [`api`](Self::api) reads and [`auth_check`](Self::auth_check), fail
    /// with [`Error::ApiDisabled`].
    ///
    /// Swap it in before sending the requests that use it, and keep the handle for assertions:
    /// `let langfuse = app.swap(Langfuse::fake());`.
    pub fn fake() -> Self {
        Self::faking(Fake::default())
    }

    /// Serves `template` as version 1 of the text prompt `name`, labelled `production`, in place of
    /// any prompt stubbed as `name` before. Fetching a prompt that isn't stubbed fails with
    /// [`Error::PromptNotFound`], as does asking for another label or version.
    pub fn with_prompt(self, name: impl Into<String>, template: impl Into<String>) -> Self {
        let name = name.into();
        self.with_stub(Prompt::text_stub(name, template.into()))
    }

    /// Serves `entries` as version 1 of the chat prompt `name`, labelled `production`, like
    /// [`with_prompt`](Self::with_prompt).
    pub fn with_chat_prompt(self, name: impl Into<String>, entries: impl IntoIterator<Item = ChatEntry>) -> Self {
        let name = name.into();
        self.with_stub(Prompt::chat_stub(name, entries.into_iter().collect()))
    }

    /// Serves `snapshot` for its dataset's name, in place of any dataset stubbed with that name
    /// before, such as `Langfuse::fake().with_dataset(DatasetSnapshot::stub("capitals", items))`.
    /// Fetching it at a version gives the same items with that version. Fetching a dataset that
    /// isn't stubbed fails with [`Error::NotFound`].
    pub fn with_dataset(mut self, snapshot: DatasetSnapshot) -> Self {
        if let Some(fake) = &mut self.fake {
            fake.datasets.insert(snapshot.dataset().name().to_owned(), snapshot);
        }
        self
    }

    /// Treats `project_id` as the project the keys belong to, so experiments on stubbed datasets
    /// get the stable ids Langfuse would give them and link to their results under the default
    /// base URL. Without it, experiments get random ids and no link.
    pub fn with_project_id(mut self, project_id: impl Into<String>) -> Self {
        if let Some(fake) = &mut self.fake {
            fake.project_id = Some(project_id.into());
        }
        self
    }

    /// Every observation the fake recorded, in the order they ended. Observations that are still
    /// open aren't recorded yet.
    ///
    /// # Panics
    ///
    /// Panics when the service isn't a [`fake`](Self::fake).
    #[track_caller]
    pub fn observations(&self) -> Vec<RecordedObservation> {
        self.faked()
            .recording
            .observations()
            .iter()
            .map(RecordedObservation::from_span)
            .collect()
    }

    /// Every score the fake recorded, in the order they were sent.
    ///
    /// # Panics
    ///
    /// Panics when the service isn't a [`fake`](Self::fake).
    #[track_caller]
    pub fn scores(&self) -> Vec<RecordedScore> {
        self.faked()
            .recording
            .scores()
            .iter()
            .map(RecordedScore::from_body)
            .collect()
    }

    /// Asserts that an observation named `name` ended.
    ///
    /// # Panics
    ///
    /// Panics when none did, listing the observations the fake recorded.
    #[track_caller]
    pub fn assert_observed(&self, name: &str) -> &Self {
        let names = self.observation_names();
        assert!(
            names.iter().any(|recorded| recorded == name),
            "no observation named {name:?} was recorded; recorded observations: {names:?}",
        );
        self
    }

    /// Asserts that an observation that ended matches `predicate`, such as
    /// `|observation| observation.name() == "answer" && observation.model() == Some("gpt-4o")`.
    ///
    /// # Panics
    ///
    /// Panics when none does, listing the observations the fake recorded.
    #[track_caller]
    pub fn assert_observed_where(&self, predicate: impl Fn(&RecordedObservation) -> bool) -> &Self {
        let observations = self.observations();
        assert!(
            observations.iter().any(predicate),
            "no matching observation was recorded; recorded observations: {observations:#?}",
        );
        self
    }

    /// Asserts that no observation ended.
    ///
    /// # Panics
    ///
    /// Panics when one did, listing the observations the fake recorded.
    #[track_caller]
    pub fn assert_nothing_observed(&self) -> &Self {
        let names = self.observation_names();
        assert!(names.is_empty(), "unexpected observations were recorded: {names:?}");
        self
    }

    /// Asserts that a score named `name` was sent.
    ///
    /// # Panics
    ///
    /// Panics when none was, listing the scores the fake recorded.
    #[track_caller]
    pub fn assert_scored(&self, name: &str) -> &Self {
        let scores = self.faked().recording.scores().clone();
        assert!(
            scores.iter().any(|score| score["name"] == name),
            "no score named {name:?} was recorded; recorded scores: {}",
            Value::from(scores),
        );
        self
    }

    fn with_stub(mut self, prompt: Prompt) -> Self {
        // Only a fake is ever owned: the real service lives in the container.
        if let Some(fake) = &mut self.fake {
            fake.prompts.insert(prompt.name().to_owned(), prompt);
        }
        self
    }

    #[track_caller]
    fn observation_names(&self) -> Vec<String> {
        self.observations()
            .into_iter()
            .map(|observation| observation.name().to_owned())
            .collect()
    }

    #[track_caller]
    fn faked(&self) -> &Fake {
        self.fake
            .as_ref()
            .expect("Langfuse isn't faked: swap it in with `app.swap(Langfuse::fake())`")
    }
}

impl Fake {
    pub(crate) fn recording(&self) -> Arc<Recording> {
        self.recording.clone()
    }

    /// The stubbed prompt `name` if `selection` selects it, as Langfuse would serve it.
    pub(crate) fn prompt(&self, name: &str, selection: PromptSelection) -> Result<Prompt, Error> {
        self.prompts
            .get(name)
            .filter(|prompt| match &selection {
                PromptSelection::Label(label) => prompt.labels().contains(label),
                PromptSelection::Version(version) => prompt.version() == *version,
            })
            .cloned()
            .ok_or_else(|| Error::PromptNotFound {
                name: name.to_owned(),
                selection,
            })
    }

    /// The stubbed dataset `name`, as Langfuse would serve it at `version`.
    pub(crate) fn dataset(&self, name: &str, version: Option<Timestamp>) -> Result<DatasetSnapshot, Error> {
        let mut snapshot = self.datasets.get(name).cloned().ok_or_else(|| Error::NotFound {
            resource: "dataset",
            name: name.to_owned(),
        })?;
        snapshot.version = version;
        Ok(snapshot)
    }

    /// The project stubbed with [`Langfuse::with_project_id`], if any.
    pub(crate) fn project_id(&self) -> Option<&str> {
        self.project_id.as_deref()
    }
}

impl Recording {
    pub(crate) fn observation(&self, span: SpanData) {
        self.observations().push(span);
    }

    pub(crate) fn score(&self, score: Value) {
        self.scores().push(score);
    }

    fn observations(&self) -> MutexGuard<'_, Vec<SpanData>> {
        self.observations.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn scores(&self) -> MutexGuard<'_, Vec<Value>> {
        self.scores.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
