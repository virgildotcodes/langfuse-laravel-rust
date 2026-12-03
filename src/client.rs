use std::borrow::Cow;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use serde::Serialize;

use crate::api::{Api, ApiClient, Datasets, Project, Prompts};
use crate::config::{LangfuseConfig, TraceLink};
use crate::error::Error;
use crate::experiment::ExperimentBuilder;
use crate::ingestion::{FlushReport, Ingestion};
use crate::mask::Mask;
use crate::observation::{self, Details, Generation, Kind, ObservationBuilder, Scope, TraceAttributes, TraceCarrier};
use crate::score::Score;
use crate::testing::Fake;

/// The Langfuse service, resolved from the container with `Inject<Langfuse>`.
#[derive(Debug)]
pub struct Langfuse {
    config: LangfuseConfig,
    service_name: String,
    mask: Mask,
    ingestion: OnceLock<Arc<Ingestion>>,
    api: Option<ApiClient>,
    /// Whether [`shutdown`](Self::shutdown) was called, after which nothing more is sent.
    shut_down: AtomicBool,
    /// The id of the project the keys belong to, once Langfuse has told it.
    project_id: OnceLock<String>,
    /// What [`Langfuse::fake`] records and the prompts it serves, instead of calling Langfuse.
    pub(crate) fake: Option<Fake>,
}

impl Langfuse {
    pub(crate) fn new(config: LangfuseConfig, service_name: String, mask: Mask) -> Self {
        Self {
            api: ApiClient::new(&config),
            config,
            service_name,
            mask,
            ingestion: OnceLock::new(),
            shut_down: AtomicBool::new(false),
            project_id: OnceLock::new(),
            fake: None,
        }
    }

    /// A service that records into `fake` rather than send anything to Langfuse, whatever the
    /// Langfuse settings say.
    pub(crate) fn faking(fake: Fake) -> Self {
        let config = LangfuseConfig::default();
        Self {
            ingestion: OnceLock::from(Arc::new(Ingestion::recording(&config, fake.recording()))),
            api: None,
            shut_down: AtomicBool::new(false),
            project_id: OnceLock::new(),
            config,
            service_name: String::new(),
            mask: Mask::default(),
            fake: Some(fake),
        }
    }

    /// Whether observations are exported to Langfuse: both keys are set and
    /// `LANGFUSE_TRACING_ENABLED` isn't `false`.
    pub fn is_tracing_enabled(&self) -> bool {
        self.config.is_tracing_enabled()
    }

    /// Whether the Langfuse API, such as prompt management, can be called: both keys are set.
    pub fn is_api_enabled(&self) -> bool {
        self.config.has_keys()
    }

    /// The Langfuse server, without a trailing slash.
    pub fn base_url(&self) -> &str {
        self.config.base_url()
    }

    /// The environment every observation is recorded in.
    pub fn environment(&self) -> &str {
        &self.config.environment
    }

    /// An observation of a unit of work: `langfuse.span("lookup").input(..).run(async |observation| ..)`.
    pub fn span(&self, name: impl Into<Cow<'static, str>>) -> ObservationBuilder<'_> {
        ObservationBuilder::new(self, Kind::Span, name.into())
    }

    /// An observation of a call to a language model, which also records the model, its usage and
    /// cost: `langfuse.generation("answer").model("gpt-4o").run(async |generation| ..)`.
    pub fn generation(&self, name: impl Into<Cow<'static, str>>) -> ObservationBuilder<'_, Generation> {
        ObservationBuilder::new(self, Kind::Generation, name.into())
    }

    /// An observation of a call to an embedding model, which records the same model details as a
    /// generation.
    pub fn embedding(&self, name: impl Into<Cow<'static, str>>) -> ObservationBuilder<'_, Generation> {
        ObservationBuilder::new(self, Kind::Embedding, name.into())
    }

    /// An observation of an agent deciding which steps to take, such as calling tools and models.
    pub fn agent(&self, name: impl Into<Cow<'static, str>>) -> ObservationBuilder<'_> {
        ObservationBuilder::new(self, Kind::Agent, name.into())
    }

    /// An observation of a tool call, such as an API request an agent makes.
    pub fn tool(&self, name: impl Into<Cow<'static, str>>) -> ObservationBuilder<'_> {
        ObservationBuilder::new(self, Kind::Tool, name.into())
    }

    /// An observation of a chain of steps that pass their results along.
    pub fn chain(&self, name: impl Into<Cow<'static, str>>) -> ObservationBuilder<'_> {
        ObservationBuilder::new(self, Kind::Chain, name.into())
    }

    /// An observation of retrieving context, such as a vector store query.
    pub fn retriever(&self, name: impl Into<Cow<'static, str>>) -> ObservationBuilder<'_> {
        ObservationBuilder::new(self, Kind::Retriever, name.into())
    }

    /// An observation of a check that guards against harmful input or output.
    pub fn guardrail(&self, name: impl Into<Cow<'static, str>>) -> ObservationBuilder<'_> {
        ObservationBuilder::new(self, Kind::Guardrail, name.into())
    }

    /// An observation of judging another observation's output.
    pub fn evaluator(&self, name: impl Into<Cow<'static, str>>) -> ObservationBuilder<'_> {
        ObservationBuilder::new(self, Kind::Evaluator, name.into())
    }

    /// An experiment that runs a task on each of its items and records every run in Langfuse,
    /// such as
    /// `langfuse.experiment("capitals").on_items(items).task(answer).run().await?`. See
    /// [`ExperimentBuilder::run`] for how the items are recorded.
    pub fn experiment(&self, name: impl Into<String>) -> ExperimentBuilder<'_> {
        ExperimentBuilder::new(self, name.into())
    }

    /// Records that something happened at one instant, nested under the current observation.
    pub fn event(&self, name: impl Into<Cow<'static, str>>, input: impl Serialize) {
        observation::event(
            || self.ingestion(),
            Scope::current(),
            self.details(Kind::Event, name.into()),
            input,
        );
    }

    /// `future` nested under the current observation wherever it runs. Tasks don't inherit the
    /// current observation, so wrap spawned work: `laravel::task::spawn(langfuse.carry(work))`.
    /// Observations in a spawned task that isn't carried start a new trace.
    pub fn carry<F: Future>(&self, future: F) -> impl Future<Output = F::Output> + use<F> {
        observation::carry(future)
    }

    /// The current observation's place in its trace, to continue the trace in a queued job, or
    /// `None` outside any observation. Store it in a job field and start the job's observations
    /// with [`ObservationBuilder::continue_from`]:
    /// `SummarizeTicket { carrier: langfuse.carrier() }.dispatch().await?`, with the field declared
    /// as `#[serde(default)] carrier: Option<TraceCarrier>`.
    pub fn carrier(&self) -> Option<TraceCarrier> {
        TraceCarrier::current()
    }

    /// `future` with `attributes` on every observation started while it runs, including in
    /// tasks spawned with [`carry`](Self::carry), such as
    /// `langfuse.propagate(TraceAttributes::new().user_id(id), langfuse.agent("support").run(..))`.
    /// Observations already open, such as the one the call is inside, keep their attributes.
    ///
    /// Nested calls add to the outer attributes: their values win, their tags are added and their
    /// metadata replaces values key by key. Values longer than 200 characters are dropped with a
    /// warning, as Langfuse doesn't accept longer propagated values.
    pub fn propagate<F: Future>(
        &self,
        attributes: TraceAttributes,
        future: F,
    ) -> impl Future<Output = F::Output> + use<F> {
        let attributes = attributes.within_propagation_limit();
        async move { Scope::current().propagating(attributes).enter(future).await }
    }

    /// Records the user the current request, command or job is for on every observation started
    /// later in it, including in the queued jobs it dispatches. [`propagate`](Self::propagate)
    /// and an observation's own trace attributes win over it.
    ///
    /// Outside the application, such as in a task spawned with `tokio::spawn`, it logs a warning
    /// and does nothing. A user id longer than 200 characters is dropped with a warning.
    pub fn identify(&self, user_id: impl Into<String>) {
        observation::add_request_wide("identify", TraceAttributes::new().user_id(user_id));
    }

    /// Records the session the current request, command or job belongs to, like
    /// [`identify`](Self::identify).
    pub fn session(&self, session_id: impl Into<String>) {
        observation::add_request_wide("session", TraceAttributes::new().session_id(session_id));
    }

    /// Adds tags to every observation started later in the current request, command or job, like
    /// [`identify`](Self::identify).
    pub fn tags<S: Into<String>>(&self, tags: impl IntoIterator<Item = S>) {
        observation::add_request_wide("tags", TraceAttributes::new().tags(tags));
    }

    /// Sends `score` to Langfuse with the next batch of scores, such as
    /// `langfuse.score(Score::boolean("thumbs up", true).trace(trace_id))`.
    ///
    /// Scores Langfuse wouldn't accept, such as one without a target, are dropped with an error
    /// log. Scores of traces sampled out by `LANGFUSE_SAMPLE_RATE` are dropped too: inside an
    /// observation of the trace, as that trace decided, such as in a job continuing it, and
    /// otherwise from the trace id as for the trace's observations. Scores of sessions and dataset
    /// runs are always sent.
    pub fn score(&self, score: Score) {
        let Some(score) = score.validated() else {
            return;
        };
        if let Some(ingestion) = score
            .is_sampled(self.config.sample_rate)
            .then(|| self.ingestion())
            .flatten()
        {
            score.queue(&ingestion);
        }
    }

    /// Langfuse's prompt management, such as
    /// `langfuse.prompts().get("support").label("staging").fetch().await?`. It works while
    /// tracing is disabled, as long as both keys are set, in the application's context, such as a
    /// request, command or job.
    pub fn prompts(&self) -> Prompts<'_> {
        Prompts::new(self.api.as_ref(), &self.config, self.fake.as_ref())
    }

    /// Langfuse's datasets, such as
    /// `langfuse.datasets().create(NewDataset::new("support-qa")).await?`. Like
    /// [`prompts`](Self::prompts), it needs both keys and the application's context, such as a
    /// request, command or job.
    pub fn datasets(&self) -> Datasets<'_> {
        Datasets::new(self.api.as_ref(), self.fake.as_ref())
    }

    /// Reads from the Langfuse API, such as `langfuse.api().projects().get().await?`. Like
    /// [`prompts`](Self::prompts), it needs both keys and the application's context, such as a
    /// request, command or job.
    pub fn api(&self) -> Api<'_> {
        Api::new(self.api.as_ref())
    }

    /// Checks the keys with Langfuse and returns the project they belong to, asking Langfuse
    /// each time it's called. Useful at startup or in a health check, as recording observations
    /// and scores never reports rejected keys to the caller. Experiments link to their results in
    /// the project it finds.
    ///
    /// # Errors
    ///
    /// [`Error::NoProject`] when the keys belong to no project, and otherwise as
    /// [`Projects::get`](crate::Projects::get).
    pub async fn auth_check(&self) -> Result<Project, Error> {
        let project = self
            .api()
            .projects()
            .get()
            .await?
            .into_iter()
            .next()
            .ok_or(Error::NoProject)?;
        let _ = self.project_id.set(project.id().to_owned());
        Ok(project)
    }

    /// The id of the project the keys belong to, asking Langfuse only until it has answered once.
    /// A fake never asks: it has the project stubbed with
    /// [`with_project_id`](Self::with_project_id), or none.
    pub(crate) async fn project_id(&self) -> Result<Option<String>, Error> {
        if let Some(fake) = &self.fake {
            return Ok(fake.project_id().map(str::to_owned));
        }
        match self.project_id.get() {
            Some(id) => Ok(Some(id.clone())),
            None => Ok(Some(self.auth_check().await?.id().to_owned())),
        }
    }

    /// Sends every finished observation and queued score now and reports what happened to the
    /// observations and scores sent since the last report.
    pub async fn flush(&self) -> FlushReport {
        let Some(ingestion) = self.ingestion.get().cloned() else {
            return FlushReport::default();
        };

        tokio::task::spawn_blocking(move || ingestion.flush())
            .await
            .unwrap_or_default()
    }

    /// Sends every finished observation and queued score, waiting up to 5 seconds, and stops
    /// sending: observations and scores recorded afterwards are dropped.
    ///
    /// Dropping the application does the same, including after its async runtime has shut down,
    /// so only call this to deliver everything before then.
    pub async fn shutdown(&self) {
        self.shut_down.store(true, Ordering::Relaxed);
        let Some(ingestion) = self.ingestion.get().cloned() else {
            return;
        };

        let _ = tokio::task::spawn_blocking(move || ingestion.shutdown()).await;
    }

    /// The details an observation of `kind` starts with, before its builder's settings.
    pub(crate) fn details(&self, kind: Kind, name: Cow<'static, str>) -> Details {
        let mut details = Details::new(kind, name);
        details.detached = self.config.trace_link == TraceLink::Detached;
        details.sample_rate = self.config.sample_rate;
        details
    }

    /// Whether observations and scores recorded now would be sent, or kept by a fake: not after
    /// shutting down, nor when tracing is disabled in a service that isn't a fake. Unlike
    /// [`ingestion`](Self::ingestion), it never starts sending.
    pub(crate) fn can_export(&self) -> bool {
        let shut_down = self.shut_down.load(Ordering::Relaxed);
        !shut_down && (self.fake.is_some() || self.is_tracing_enabled())
    }

    /// Where finished observations go, started on first use, or `None` when nothing
    /// [can be exported](Self::can_export).
    pub(crate) fn ingestion(&self) -> Option<Arc<Ingestion>> {
        self.can_export().then(|| {
            self.ingestion
                .get_or_init(|| Arc::new(Ingestion::start(&self.config, &self.service_name, self.mask.clone())))
                .clone()
        })
    }
}
