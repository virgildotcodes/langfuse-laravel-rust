# langfuse-laravel-rust

[Langfuse](https://langfuse.com) for [Laravel for Rust](https://crates.io/crates/laravel-rust) applications: trace the
LLM calls your application makes, score their results, manage the prompts they use, and run experiments on datasets
of examples.

```rust
# mod llm {
#     pub struct Completion { pub text: String, pub input_tokens: u64, pub output_tokens: u64 }
#     pub async fn complete(_question: &str) -> laravel::Result<Completion> { unimplemented!() }
# }
use langfuse::Langfuse;
use laravel::prelude::*;

async fn answer(langfuse: Inject<Langfuse>, question: String) -> laravel::Result<String> {
    langfuse
        .generation("answer")
        .model("gpt-4o")
        .input(&question)
        .run(async |generation| {
            let completion = llm::complete(&question).await?;
            generation.usage([("input", completion.input_tokens), ("output", completion.output_tokens)]);
            generation.output(&completion.text);
            Ok(completion.text)
        })
        .await
}
```

**Only what you record reaches Langfuse.** Observations are exported only when they're created through this crate's
API. Your application's requests, database queries, cache lookups and jobs never are, even when Laravel's own
OpenTelemetry tracing is on. The crate installs no tracer provider and no `tracing` layer, so your APM setup is left
untouched. No `OTEL_*` variable reaches Langfuse or changes what it receives: `OTEL_EXPORTER_OTLP_*` headers (such as
your APM's `Authorization`) and `OTEL_RESOURCE_ATTRIBUTES` never leak into it, and `OTEL_BSP_*` and
`OTEL_TRACES_SAMPLER` don't apply.

Recording never fails your application: the work you observe runs and returns its result unchanged, and delivery
failures are logged at `warn` with the target `langfuse`.

## Requirements

- Langfuse Cloud, or a self-hosted Langfuse server at version 4.59.0 or later.
- `laravel-rust` 0.1.

## Installation

Add the crate, which you import as `langfuse`:

```shell
cargo add langfuse-laravel-rust
```

Register its service provider in `src/app.rs`:

```rust
use langfuse::LangfuseServiceProvider;
use laravel::Application;
use laravel::foundation::ApplicationBuilder;

pub fn configure() -> ApplicationBuilder {
    Application::configure().with_providers(|providers| {
        providers.add(LangfuseServiceProvider::default());
    })
}
```

Then add your project's keys to `.env`:

```env
LANGFUSE_PUBLIC_KEY=pk-lf-...
LANGFUSE_SECRET_KEY=sk-lf-...
LANGFUSE_BASE_URL=https://cloud.langfuse.com
```

Without both keys, Langfuse is off: observed work still runs, but nothing is sent, and the prompt, dataset and read
APIs return `Error::ApiDisabled`. Those APIs also need the application's context, such as a request, command or job, as
Laravel's HTTP client does: outside it, such as in a task started with `tokio::spawn`, they return
`Error::OutsideApplication`. Resolve the service wherever you need it with `Inject<Langfuse>`.

## Configuration

Every setting comes from the environment. Durations are whole numbers of seconds.

| Variable | Default | Meaning |
|---|---|---|
| `LANGFUSE_PUBLIC_KEY` | — | The project's public key. |
| `LANGFUSE_SECRET_KEY` | — | The project's secret key, redacted from `Debug` output. |
| `LANGFUSE_BASE_URL` | `LANGFUSE_HOST`, then `https://cloud.langfuse.com` | The Langfuse server. A path prefix is kept and a trailing `/` removed. |
| `LANGFUSE_TRACING_ENABLED` | `true` | Whether observations and scores are sent. With `false`, the prompt, dataset and read APIs keep working. |
| `LANGFUSE_TRACING_ENVIRONMENT` | `APP_ENV`, then `production` | The environment observations and scores are recorded in: 1–40 characters of `a-z`, `0-9`, `_` and `-`, not starting with `langfuse`. |
| `LANGFUSE_RELEASE` | — | The release every observation is recorded with. |
| `LANGFUSE_SAMPLE_RATE` | `1.0` | The share of traces sent, from 0 to 1. |
| `LANGFUSE_TRACE_LINK` | `continue` | `continue` the host application's trace, or start a `detached` one. See [Host application traces](#host-application-traces). |
| `LANGFUSE_FLUSH_AT` | `512` | How many pending observations, or scores, are sent as soon as that many are waiting. |
| `LANGFUSE_FLUSH_INTERVAL` | `5` | How often pending observations and scores are sent, at most a day. |
| `LANGFUSE_TIMEOUT` | `15` | How long a request to Langfuse may take, retries included, at most a day. [Observation reads](#reading-data) wait at least 60 seconds, as Langfuse may search for 45 before it answers. |
| `LANGFUSE_OTEL_COMPRESSION` | `gzip` | How observation exports are compressed: `gzip` or `none`. |
| `LANGFUSE_PROMPT_CACHE_STORE` | `memory` | The cache store fetched prompts are kept in. |
| `LANGFUSE_PROMPT_CACHE_TTL` | `60` | How long a cached prompt is fresh. |
| `LANGFUSE_PROMPT_CACHE_GRACE` | `3600` | How much longer a stale prompt is served while it's refreshed. |

A value that can't be read, such as an unknown trace link or compression, stops the application from starting. When
both keys are set, it doesn't boot with a setting that can't work either: a sample rate outside 0 to 1, a zero flush
size, a flush interval or timeout of zero or over a day, an invalid environment name, or a prompt cache store your cache
config doesn't define.

`OTEL_SDK_DISABLED` does **not** disable Langfuse: Laravel's test applications set it, and turning off your APM export
shouldn't turn off LLM observability. Use `LANGFUSE_TRACING_ENABLED=false`.

## Recording observations

An observation records one step of your AI work. Start one from the `Langfuse` service with the method for its type:

| Method | For |
|---|---|
| `span` | Any unit of work. |
| `generation` | A call to a language model. |
| `embedding` | A call to an embedding model. |
| `agent` | An agent deciding which steps to take. |
| `tool` | A tool call, such as an API request an agent makes. |
| `chain` | Steps that pass their results along. |
| `retriever` | Retrieving context, such as a vector store query. |
| `guardrail` | A check against harmful input or output. |
| `evaluator` | Judging another observation's output. |
| `event` | Something that happened at one instant. |

`run` runs an async closure inside the observation, which ends when the closure returns. The closure returns a
`Result` whose error type implements `Display`; use `run_infallible` for work that can't fail. The builder records
the input and metadata, and the `Observation` the closure receives records the output and more metadata, and has the
observation's `id()` and `trace_id()`:

```rust
use langfuse::Langfuse;
use serde_json::{Value, json};

async fn look_up(langfuse: &Langfuse, order_id: u64) -> Value {
    langfuse
        .tool("look up order")
        .input(json!({"order_id": order_id}))
        .metadata("source", "orders-api")
        .run_infallible(async |tool| {
            let order = json!({"id": order_id, "status": "refunded"});
            tool.output(&order);
            tool.metadata("cache", "miss");
            order
        })
        .await
}
```

Input and output are any `Serialize` value, sent as JSON. Metadata strings are sent as they are and other values as
JSON, so `"pro"` arrives as `pro` and `json!({"daily": 10})` as `{"daily":10}`.

### Generations and embeddings

Generations and embeddings also record the model. Their builder takes the model, its parameters and the
[prompt](#linking-prompts-to-generations) used, which Langfuse links only to generations. While open, a generation can
replace the model with the one that answered, and records usage, cost and when the completion started:

```rust
# mod llm {
#     pub struct Completion { pub model: String, pub text: String }
#     pub async fn complete(_question: &str) -> laravel::Result<Completion> { unimplemented!() }
# }
use std::time::SystemTime;

use langfuse::Langfuse;
use serde_json::json;

async fn answer(langfuse: &Langfuse, question: &str) -> laravel::Result<String> {
    langfuse
        .generation("answer")
        .model("gpt-4o")
        .model_parameters(json!({"temperature": 0.2, "max_tokens": 500}))
        .input(json!([{"role": "user", "content": question}]))
        .run(async |generation| {
            let completion = llm::complete(question).await?;
            generation.completion_start_time(SystemTime::now());
            generation.model(&completion.model);
            generation.usage([("input", 120), ("input_cached_tokens", 80), ("output", 30)]);
            generation.cost([("input", 0.0003), ("output", 0.00045)]);
            generation.output(&completion.text);
            Ok(completion.text)
        })
        .await
}
```

Usage and cost keys are sent unchanged, so use Langfuse's usage keys (`input`, `output`, `input_cached_tokens`,
`input_cache_write_tokens`, `output_reasoning_tokens`, `total`, or your own) with buckets that don't overlap: `input`
excludes the tokens counted under `input_cached_tokens`. Without a cost, Langfuse infers it from the model and usage.

Only generations and embeddings have these setters, so recording a model on any other observation doesn't compile:

```rust,compile_fail,E0599
# async fn example(langfuse: &langfuse::Langfuse) {
langfuse.span("lookup").model("gpt-4o");
# }
```

### Events

An event records something that happened at one instant, nested under the observation it's recorded in:

```rust
use langfuse::Langfuse;
use serde_json::json;

async fn search(langfuse: &Langfuse) {
    langfuse
        .retriever("search docs")
        .run_infallible(async |retriever| {
            retriever.event("cache miss", json!({"key": "refunds"}));
            // The same, nested under whichever observation the current task runs inside:
            langfuse.event("index stale", json!({"age_days": 3}));
        })
        .await;
}
```

### Errors and cancellation

When the closure returns an error, the observation is marked with level `ERROR` and the error as its status message,
and the error is returned to you unchanged. When the future is dropped after it started, such as by a timeout, the
observation ends with level `WARNING` and the status message `cancelled`.

### Observations without a closure

For integrations that learn about work through callbacks, such as a streamed response, `start` returns an
`ObservationHandle` that stays open until `end` is called; a handle dropped without `end` ends with level `WARNING`
and the status message `dropped without end`. It dereferences to the same `Observation` a closure receives, and can be
shared with other tasks. Observations started elsewhere don't nest under a handle, so start its children with `child`:

```rust
use langfuse::{Generation, Langfuse, ObservationHandle};

fn on_stream_start(langfuse: &Langfuse) -> ObservationHandle<Generation> {
    langfuse.generation("streamed answer").model("gpt-4o").start()
}

fn on_tool_call(langfuse: &Langfuse, stream: &ObservationHandle<Generation>) {
    let call = stream.child(langfuse.tool("weather"));
    call.output("sunny");
    call.end();
}

fn on_stream_end(stream: &ObservationHandle<Generation>, text: &str) {
    stream.usage([("input", 12), ("output", 3)]);
    stream.output(text);
    stream.end();
}
```

## Nesting and propagation

Observations started while another one runs nest under it, across `.await`s and concurrent branches such as
`tokio::join!`. The current observation lives in a task-local, so spawned tasks don't inherit it: wrap their future
with `carry` to keep them in the trace. Observations in a task spawned without `carry`, such as with a bare
`tokio::spawn`, start a new trace.

```rust
use langfuse::Langfuse;
use laravel::prelude::*;

async fn support(langfuse: Inject<Langfuse>) {
    langfuse
        .agent("support")
        .run_infallible(async |_| {
            let background = langfuse.clone();
            laravel::task::spawn(langfuse.carry(async move {
                background.tool("index conversation").run_infallible(async |_| ()).await;
            }));
        })
        .await;
}
```

### Trace attributes

Langfuse reads a trace's user, session, tags, name, version, metadata and public flag from every observation, so this
crate sets them on every observation started while they apply. Set them for a block of work with `propagate`, for the
rest of the request, command or job with `identify`, `session` and `tags`, or on one observation with
`trace_attributes`:

```rust
use langfuse::{Langfuse, TraceAttributes};
use laravel::prelude::*;

async fn chat(langfuse: Inject<Langfuse>, conversation_id: String) {
    langfuse.identify("user-42");
    langfuse.tags(["support"]);

    langfuse
        .propagate(
            TraceAttributes::new().session_id(conversation_id).metadata("plan", "pro"),
            langfuse
                .agent("support")
                .trace_attributes(TraceAttributes::new().trace_name("refund request"))
                .run_infallible(async |_| ()),
        )
        .await;
}
```

An observation's own attributes win over propagated ones, which win over request-wide ones. Nested `propagate` calls
add to the outer attributes: their values win, their tags are added and their metadata replaces values key by key.
Propagated and request-wide values longer than 200 characters are dropped with a warning, as Langfuse doesn't accept
them. Request-wide values also reach the queued jobs the request dispatches. Outside the application, such as in a
task started with `tokio::spawn`, `identify`, `session` and `tags` log a warning and do nothing.

## Queued jobs

A job runs in another task, often another process, so it can't inherit the current observation. Capture a
`TraceCarrier` with `carrier()` inside the observation that dispatches the job, store it in a job field, and start the
job's observations with `continue_from` to nest them under the dispatching observation:

```rust
use langfuse::{Langfuse, TraceCarrier};
use laravel::container::Inject;
use laravel::queue::{Queueable, job};

#[derive(Queueable)]
pub struct SummarizeTicket {
    pub ticket_id: u64,
    #[serde(default)]
    pub carrier: Option<TraceCarrier>,
}

#[job]
impl SummarizeTicket {
    async fn handle(self, langfuse: Inject<Langfuse>) {
        langfuse
            .agent("summarize ticket")
            .continue_from(self.carrier.as_ref())
            .run_infallible(async |_| ())
            .await;
    }
}

async fn triage(langfuse: &Langfuse, ticket_id: u64) -> laravel::Result<()> {
    langfuse
        .agent("triage")
        .run(async |_| {
            SummarizeTicket { ticket_id, carrier: langfuse.carrier() }.dispatch().await?;
            Ok(())
        })
        .await
}
# fn main() {}
```

The carrier holds the trace and observation ids, the trace's sampling decision and the propagated trace attributes;
request-wide attributes travel with the job by themselves. Without a carrier, `continue_from` changes nothing.

## Host application traces

When your application exports its own traces with Laravel's `opentelemetry` feature, an observation started outside
any other observation continues the host's trace: it keeps the host's trace id, nests under the current host span,
and names the trace after itself unless a trace name is set. Every such top-level observation is marked as an
application root, so Langfuse shows it at the top of your AI work even though its parent, the host span, is never sent.
Host spans stay in your APM, and the host's current span never changes, so log lines keep the host's trace ids.

Give each request one logical root: when a request makes several AI calls, wrap them in one `agent` or `chain`
observation. Several top-level observations in one host trace are each marked as roots, and Langfuse warns about
traces with more than one.

```rust
# mod llm { pub async fn complete(_prompt: &str) -> laravel::Result<String> { unimplemented!() } }
use langfuse::Langfuse;

async fn reply(langfuse: &Langfuse, question: &str) -> laravel::Result<String> {
    langfuse
        .agent("support reply")
        .input(question)
        .run(async |agent| {
            let context = langfuse
                .retriever("search docs")
                .run(async |_| llm::complete(question).await)
                .await?;
            let answer = langfuse
                .generation("answer")
                .model("gpt-4o")
                .run(async |_| llm::complete(&context).await)
                .await?;
            agent.output(&answer);
            Ok(answer)
        })
        .await
}
```

To start a new trace instead, call `.detached()` on the builder, or set `LANGFUSE_TRACE_LINK=detached` for every
observation. The host's trace id is then recorded as the trace metadata `laravel_trace_id`. Without a host span, each
top-level observation starts a new trace. [Experiment items](#experiments) always start a trace of their own.

## Sampling and masking

`LANGFUSE_SAMPLE_RATE` decides from the trace id whether each trace is sent. The top-level observation decides for the
whole trace, including queued jobs that continue it, independently of your APM's sampler. Sampled-out observations
still run their work and have ids, but are never sent. [Experiment items](#experiments) and their scores are always
sent.

To keep sensitive data out of Langfuse, give the provider a mask that rewrites every input, output and metadata
payload before it's sent. An observation's metadata reaches the mask as one object, its trace metadata as another and a
score's metadata as a third; score comments and values aren't masked. If the mask panics, the payload is sent as
`<fully masked due to failed mask function>` instead:

```rust
use langfuse::LangfuseServiceProvider;
use serde_json::Value;

fn redact(payload: Value) -> Value {
    match payload {
        Value::String(text) if text.contains('@') => Value::from("[redacted]"),
        Value::Array(items) => items.into_iter().map(redact).collect(),
        Value::Object(fields) => fields.into_iter().map(|(key, value)| (key, redact(value))).collect(),
        other => other,
    }
}

fn provider() -> LangfuseServiceProvider {
    LangfuseServiceProvider::default().mask(redact)
}
```

Metadata stays an object: when the mask returns anything else for it, such as that fallback, it's sent under the
metadata key `masked`. Dataset items and datasets are stored as you give them, unmasked.

## Scores

A score evaluates a trace, an observation, a session or a dataset run: `Score::numeric`, `Score::boolean`,
`Score::categorical` or `Score::text` (1 to 500 UTF-16 code units: one for most characters, two for emoji), with an
optional `comment` and `metadata`. Inside an observation, score it or its trace; anywhere else, score anything by id
with `langfuse.score`:

```rust
use langfuse::{Langfuse, Score};

async fn answer(langfuse: &Langfuse) -> String {
    langfuse
        .generation("answer")
        .run_infallible(async |generation| {
            generation.score(Score::numeric("relevance", 0.8).comment("Cites the refund policy"));
            generation.score_trace(Score::boolean("resolved", true));
            generation.trace_id()
        })
        .await
}

fn feedback(langfuse: &Langfuse, trace_id: String, conversation_id: String) {
    langfuse.score(Score::categorical("feedback", "helpful").trace(trace_id));
    langfuse.score(Score::text("review", "Accurate but long").session(conversation_id));
}

fn review(langfuse: &Langfuse, experiment_id: &str) {
    langfuse.score(Score::numeric("accuracy", 0.92).config_id("accuracy-config").dataset_run(experiment_id));
}
```

A dataset run is an [experiment](#experiments), so `dataset_run` takes an experiment's id. `config_id` names a score
config in Langfuse, which sets the values or categories the score may have.

Scores are sent in batches, like observations. Scores Langfuse wouldn't accept, such as one without a target or with a
non-finite value, are dropped with an error log. Scores of traces and observations whose trace is sampled out are
dropped too: as the trace decided when the score is sent from inside it, such as in a job continuing it, and from the
trace id otherwise. Session and dataset run scores are always sent.

## Prompts

Fetch a prompt version from Langfuse's prompt management by label, `production` unless you ask for another, or by
version, then fill in its `{{variables}}`. Names may include folders, such as `support/refunds`. The prompt API works
while tracing is off, as long as both keys are set.

```rust
use langfuse::{ChatMessage, Langfuse, Prompt};

async fn instructions(langfuse: &Langfuse) -> Result<String, langfuse::Error> {
    let prompt = langfuse.prompts().get("support/refunds").fetch().await?;
    let Prompt::Text(text) = &prompt else {
        unreachable!("support/refunds is a text prompt");
    };
    Ok(text.compile(&[("customer", "Ada")]))
}

async fn messages(langfuse: &Langfuse, history: &[ChatMessage]) -> Result<(), langfuse::Error> {
    let staging = langfuse.prompts().get("support-chat").label("staging").fetch().await?;
    let pinned = langfuse.prompts().get("support-chat").version(3).fetch().await?;
    if let Prompt::Chat(chat) = &pinned {
        let messages = chat.compile_with_placeholders(&[("customer", "Ada")], &[("history", history)]);
    }
    Ok(())
}
```

`compile` keeps the variables you don't give a value as they are. A chat prompt's placeholders, such as one for the
conversation so far, are replaced by the messages given for them with `compile_with_placeholders`. Every prompt has its
`name()`, `version()`, `labels()`, `tags()` and `config()`, such as the model to call.

`fetch` fails with `Error::PromptNotFound` when Langfuse has no such version, `Error::Api` when Langfuse can't be
reached or fails after up to 3 attempts within `LANGFUSE_TIMEOUT`, `Error::ApiDisabled` without keys,
`Error::OutsideApplication` outside the application's context, and `Error::Cache` when the cache store fails.

### Caching

Fetched prompts are cached in `LANGFUSE_PROMPT_CACHE_STORE`. Once a cached prompt is older than
`LANGFUSE_PROMPT_CACHE_TTL`, it's still returned while it's refreshed in the background, for up to
`LANGFUSE_PROMPT_CACHE_GRACE` more. A request may set its own TTL with `cache_ttl`; a zero TTL always fetches from
Langfuse and caches nothing.

The default `memory` store is per process. Creating a prompt version or moving labels makes the prompt's cached
versions unreachable in the process that made the change; with the `memory` store, other processes pick up the change
once their cached copy goes stale. A shared store, such as `redis` or `database`, invalidates them everywhere at once.

### Fallbacks

A fallback is returned instead of an error when the prompt can't be fetched for any reason. It's never cached, reports
`is_fallback()`, and has version 0, no labels and no tags:

```rust
use std::time::Duration;

use langfuse::{ChatMessage, Langfuse, Prompt};

async fn prompts(langfuse: &Langfuse) -> Result<(Prompt, Prompt), langfuse::Error> {
    let text = langfuse
        .prompts()
        .get("support")
        .cache_ttl(Duration::from_secs(300))
        .fallback("You help customers with {{topic}}.")
        .fetch()
        .await?;

    let chat = langfuse
        .prompts()
        .get("support-chat")
        .fallback_chat([ChatMessage::new("system", "You help customers.")])
        .fetch()
        .await?;

    Ok((text, chat))
}
```

### Creating versions and moving labels

```rust
use langfuse::{Langfuse, NewPrompt};
use serde_json::json;

async fn publish(langfuse: &Langfuse) -> Result<(), langfuse::Error> {
    let created = langfuse
        .prompts()
        .create(
            NewPrompt::text("support", "Help {{customer}} with their refund.")
                .labels(["staging"])
                .config(json!({"model": "gpt-4o"}))
                .commit_message("Mention refunds"),
        )
        .await?;

    langfuse
        .prompts()
        .update_labels("support", created.version(), ["production"])
        .await?;

    Ok(())
}
```

`NewPrompt::chat` takes `ChatEntry` messages and placeholders. Creating a version of a prompt that doesn't exist yet
creates the prompt. Neither request is retried, so a change is never made twice.

### Linking prompts to generations

Link a generation to the prompt version it used, so Langfuse shows each version's generations. Langfuse keeps the
link only for generations: an embedding accepts a prompt too, but Langfuse doesn't link it. A fallback isn't linked, as
it has no version in Langfuse:

```rust
use langfuse::{Langfuse, Prompt};

async fn answer(langfuse: &Langfuse) -> Result<String, langfuse::Error> {
    let prompt = langfuse.prompts().get("support").fetch().await?;
    let Prompt::Text(text) = &prompt else {
        unreachable!("support is a text prompt");
    };

    langfuse
        .generation("answer")
        .prompt(&prompt)
        .input(text.compile(&[("customer", "Ada")]))
        .run(async |generation| {
            generation.output("Your refund is on its way.");
            Ok("Your refund is on its way.".to_owned())
        })
        .await
}
```

## Datasets

A dataset holds examples to run an [experiment](#experiments) on: items with an input, the output expected for it and
metadata. Create one and add items with `langfuse.datasets()`:

```rust
use langfuse::{Langfuse, NewDataset, NewDatasetItem};
use serde_json::json;

async fn collect(langfuse: &Langfuse) -> Result<(), langfuse::Error> {
    let datasets = langfuse.datasets();
    datasets
        .create(NewDataset::new("support-qa").description("Questions customers asked support"))
        .await?;

    datasets
        .upsert_item(
            NewDatasetItem::new("support-qa")
                .id("refund-delay")
                .input(json!({"question": "Where is my refund?"}))
                .expected_output("Refunds arrive within 3 business days.")
                .metadata(json!({"topic": "refunds"})),
        )
        .await?;

    Ok(())
}
```

An item with the id of an existing item updates it: the fields it sets change, and a field it leaves out, or sets to
JSON null, keeps its stored value. One without an id gets a new one; ids are unique across the project's datasets, and
at most 255 characters. `item(id)` fetches an item, `items(name)` fetches a page of a dataset's
items and `list()` a page of the datasets (see [Pages](#pages)). `delete_item(id)` deletes an item; the observations
and experiment results already recorded for it stay in Langfuse. Creating, changing and deleting are sent once, never
retried, so nothing is done twice. Datasets and items are stored as you give them: the [mask](#sampling-and-masking)
isn't applied. A payload, such as an input, that can't be represented as JSON fails the write with
`Error::InvalidPayload` before anything is sent.

Langfuse keeps every version of a dataset's items. `get(name).fetch()` loads a `DatasetSnapshot` of the dataset with
all of its items, as they are now or, with `version`, as they were at a time, so a dataset changed since gives the same
items:

```rust
use langfuse::{DatasetSnapshot, Langfuse};
use laravel::time::{Dates, ToSpan};

async fn snapshots(langfuse: &Langfuse) -> Result<(DatasetSnapshot, DatasetSnapshot), langfuse::Error> {
    let latest = langfuse.datasets().get("support-qa").fetch().await?;

    let last_week = laravel::now().minus(1.week()).timestamp();
    let pinned = langfuse.datasets().get("support-qa").version(last_week).fetch().await?;

    Ok((latest, pinned))
}
```

A snapshot reads every page of the items at the same version, and fails if any page does. A dataset or item Langfuse
doesn't have is `Error::NotFound`.

## Experiments

An experiment runs a task, such as your application's answer to a question, on each item of a dataset or a list, and
records every run in Langfuse with the scores evaluators give it. In Langfuse an experiment on a dataset is also called
a dataset run, and is listed among the dataset's runs.

```rust
# mod llm { pub async fn complete(_prompt: &str) -> laravel::Result<String> { unimplemented!() } }
use std::convert::Infallible;

use langfuse::{EvaluatorInput, ExperimentItem, ItemResult, Langfuse, Score, ScoreValue};

async fn capitals(langfuse: &Langfuse) -> Result<(), langfuse::Error> {
    let dataset = langfuse.datasets().get("capitals").fetch().await?;

    let result = langfuse
        .experiment("capitals")
        .description("Capitals with gpt-4o")
        .metadata("model", "gpt-4o")
        .on(&dataset)
        .task(|item: ExperimentItem| async move {
            let question = format!("What is the capital of {}?", item.input);
            langfuse
                .generation("answer")
                .model("gpt-4o")
                .input(&question)
                .run(async |_| llm::complete(&question).await)
                .await
        })
        .evaluator("exact", |case: EvaluatorInput| async move {
            Ok::<_, Infallible>(Score::boolean("exact", case.output() == case.expected_output()))
        })
        .run_evaluator("accuracy", |items: Vec<ItemResult>| async move {
            let exact = ScoreValue::Boolean(true);
            let correct = items
                .iter()
                .filter(|item| item.scores().iter().any(|score| score.value() == &exact))
                .count();
            Ok::<_, Infallible>(Score::numeric("accuracy", correct as f64 / items.len().max(1) as f64))
        })
        .run()
        .await?;

    for failure in result.failures() {
        tracing::warn!("{} failed: {}", failure.item_id(), failure.message());
    }
    if let Some(url) = result.experiment_url() {
        tracing::info!("compare the results at {url}");
    }

    Ok(())
}
```

`on` runs the experiment on a [dataset snapshot](#datasets), identifying each item by its dataset item id and, when the
snapshot has one, its version; an experiment runs on one dataset at most. `on_items` runs it on items of your own,
identified by the first 16 hex digits of the SHA-256 of their input unless you give them an `id`:

```rust
use langfuse::{ExperimentItem, Langfuse};
use serde_json::json;

async fn local(langfuse: &Langfuse) -> Result<(), langfuse::Error> {
    let items = [
        ExperimentItem::new("France").expected_output("Paris"),
        ExperimentItem::new("Japan").expected_output("Tokyo").metadata(json!({"continent": "Asia"})),
    ];

    langfuse
        .experiment("capitals")
        .on_items(items)
        .task(|item: ExperimentItem| async move { Ok::<_, String>(item.input) })
        .run()
        .await?;

    Ok(())
}
```

The task receives each `ExperimentItem`, with its `input`, `expected_output` and `metadata`, and returns its output,
any `Serialize` value, or an error that implements `Display`. Item evaluators receive an `EvaluatorInput` of the item's
input, the task's output and the item's expected output and metadata. Run evaluators receive the `ItemResult` of every
item whose task succeeded. Both return a `Score`, a `Vec` of them or an error, and may borrow from their surroundings,
as the task does. Whatever their scores target, an item evaluator's scores are sent as scores of the item's task
observation, and a run evaluator's as scores of the dataset run, whose id is the experiment's id.

### What Langfuse records

Each item is recorded in a trace of its own:

- `experiment-item-run`, a span with the item's input and the task's output, and inside it:
  - `experiment-item-task`, which the task runs inside, so the observations it starts nest under it. Langfuse links the
    item's results to this observation.
  - `experiment-item-evaluation`, when there are item evaluators and the task succeeded, with an `evaluator`
    observation for each evaluator, named as you registered it. Item evaluators run one after another, in the order you
    added them.

Every observation in an item's trace is recorded in the environment `sdk-experiment`, with the experiment's and item's
ids, and the run and task observations also record the item's metadata, the experiment's metadata, the experiment and
run names and, for a dataset's item, the dataset and item ids. A queued job dispatched from a task with a
[carrier](#queued-jobs) joins the item's trace.

Two rules apply only to experiments:

- **Each item starts a trace of its own**, whatever observation or [host span](#host-application-traces) the run is
  inside. When there's a host span, its trace id is recorded as the trace metadata `laravel_trace_id`. Items don't
  carry the request's [trace attributes](#trace-attributes), such as the user set with `identify`.
- **Items and their scores are always sent**, whatever `LANGFUSE_SAMPLE_RATE` says, so an experiment's results are
  complete.

### Failures, cancellation and concurrency

An item whose task returns an error, or that has no input (`Value::Null`), ends its observations with level `ERROR` and
the error as their status message, isn't evaluated, and is listed in `failures()`; the other items carry on. An
evaluator's error ends its observation with level `ERROR` and is listed in `evaluator_failures()`, as is a score
Langfuse wouldn't accept, which isn't sent; the other evaluators carry on. A failing run evaluator is listed there too.

Up to 50 items run at once, or as many as `max_concurrency` says; `items()` and `failures()` keep the order the items
were given in. `run` fails with `Error::InvalidExperiment` before any item runs for a `max_concurrency` of 0 or a blank
`experiment_id`. Dropping the future `run` returns, such as by a timeout, cancels the items in flight: their
observations end with level `WARNING` and the status message `cancelled`, and no further item starts. A task or
evaluator that panics panics the run.

`run` returns once the experiment's observations and scores were [flushed](#delivery-and-shutdown). Its `delivery()`
report counts everything the service sent since the last report, including observations recorded alongside the
experiment.

### Run names, ids and links

The run name, which Langfuse records as the experiment's name, defaults to the experiment's name and the time it
starts, in UTC, such as `capitals - 2026-03-04T05:06:07.089Z`; set your own with `run_name`. The experiment id is
`experiment_id` if you set one. Otherwise, an experiment on a dataset gets the id the official SDKs derive from the
project, the dataset and the run name, so running it again with the same run name adds to the same dataset run; any
other experiment gets a random id. `experiment_url()` links to the page comparing the run's results.

The stable id and the link need the project the keys belong to, which the experiment asks Langfuse for once per service,
so they need both keys, tracing enabled and the [application's context](#installation). When Langfuse can't tell the
project, the experiment logs a warning and runs without a link, and with a random id unless you set one. Without keys or
with tracing disabled, the task and evaluators still run on every item and nothing is sent.

## Reading data

`langfuse.api()` reads what Langfuse recorded:

| Call | Reads |
|---|---|
| `projects().get()` | The projects the keys belong to. |
| `observations().get_many(ObservationsQuery)` | Observations, with the field groups you ask for. |
| `scores().get_many(ScoresQuery)` | Scores, by name, subject, value and more. |
| `score_configs().list()`, `score_configs().get(id)` | Score configs: the data type, range or categories of scores. |
| `metrics().query(MetricsQuery)` | Counts, costs, latencies and scores, aggregated by Langfuse. |
| `experiments().list(ExperimentsQuery::since(time))` | Experiments, including dataset runs, with events since a time. |
| `experiments().items(ExperimentItemsQuery::since(time))` | The runs of experiment items started since a time. |

```rust
use langfuse::{ExperimentItemsQuery, Kind, Langfuse, MetricsQuery, ObservationsQuery, ScoreSubjectFilter, ScoresQuery};
use laravel::time::{Dates, ToSpan};

async fn review(langfuse: &Langfuse, experiment_id: &str) -> Result<(), langfuse::Error> {
    let api = langfuse.api();
    let now = laravel::now();
    let yesterday = now.minus(1.day()).timestamp();

    let items = api
        .experiments()
        .items(ExperimentItemsQuery::since(yesterday).experiment_id(experiment_id).fields("core").fields("io"))
        .await?;

    let generations = ObservationsQuery::new()
        .kind(Kind::Generation)
        .environment("sdk-experiment")
        .fields("basic")
        .fields("usage");
    let generations = api.observations().get_many(generations).await?;

    let scores = ScoresQuery::new().subject(ScoreSubjectFilter::Experiment(experiment_id.to_owned()));
    let scores = api.scores().get_many(scores).await?;

    let costs = MetricsQuery::new("observations", yesterday, now.timestamp())
        .metric("totalCost", "sum")
        .dimension("providedModelName");
    for row in api.metrics().query(costs).await? {
        tracing::info!("{:?} cost {:?}", row.get("providedModelName"), row.get("sum_totalCost"));
    }

    Ok(())
}
```

Queries are built with setters named after Langfuse's parameters. A setter whose parameter takes several values, such as
a field group or an environment, adds a value with each call, and any other setter replaces the value; each setter's
documentation says which it does. `filter` passes Langfuse's structured filter conditions as JSON. Langfuse reads only
the field groups a query asks for, or its defaults, and the others are `None`. The inputs and outputs of observations
and experiment items are read back exactly as Langfuse stored them, usually JSON text, so parse them as you need. Names
Langfuse checks, such as metric views, measures and dimensions, are passed as strings, as they differ between its
versions. A metrics row holds its dimensions by field name and each metric as `{aggregation}_{measure}`, such as
`sum_totalCost`.

Observations and metrics are readable as soon as Langfuse has stored them, but a score can take several minutes to
appear in score reads. An observation read waits at least 60 seconds, however short `LANGFUSE_TIMEOUT` is, as Langfuse
may search for up to 45 seconds before it answers.

Reads are retried like prompt fetches, and fail with `Error::Api` when Langfuse can't be reached, rejects the query or
fails, `Error::ApiDisabled` without keys and `Error::OutsideApplication` outside the application's context. Fetching a
score config Langfuse doesn't have is `Error::NotFound`.

### Pages

Lists come one page at a time, in one of two ways:

- **Numbered pages** of datasets, dataset items and score configs: ask for a `page` and `limit`, and the `Page` tells
  its `page()`, `total_pages()` and `total_items()`.
- **Cursor pages** of observations, scores and experiments: pass a page's `cursor()` to the same query's `cursor` for
  the next one. A page may be empty while a cursor remains, as Langfuse may stop searching before it finds anything, so
  read on until there's no cursor:

```rust
use langfuse::{Langfuse, ObservationV2, ObservationsQuery};

async fn errors(langfuse: &Langfuse, trace_id: &str) -> Result<Vec<ObservationV2>, langfuse::Error> {
    let observations = langfuse.api().observations();
    let mut query = ObservationsQuery::new().trace_id(trace_id).level("ERROR");
    let mut errors = Vec::new();
    loop {
        let page = observations.get_many(query.clone()).await?;
        let cursor = page.cursor().map(str::to_owned);
        errors.extend(page.into_data());
        match cursor {
            Some(cursor) => query = query.cursor(cursor),
            None => return Ok(errors),
        }
    }
}
```

Only a [dataset snapshot](#datasets) reads every page for you.

## Checking the keys

Recording never reports keys Langfuse rejects, so check them at startup or in a health check. `auth_check` asks
Langfuse each time it's called and returns the project the keys belong to, which experiments then link to:

```rust
use langfuse::Langfuse;

async fn check(langfuse: &Langfuse) -> Result<(), langfuse::Error> {
    let project = langfuse.auth_check().await?;
    tracing::info!("recording to {} in {}", project.name(), project.organization_name());
    Ok(())
}
```

It fails with `Error::Api` when Langfuse rejects the keys or can't be reached, `Error::NoProject` when the keys belong
to no project, `Error::ApiDisabled` without keys and `Error::OutsideApplication` outside the application's context.

## Testing

In a `#[laravel::test]` test, swap in `Langfuse::fake()` to record observations and scores in memory instead of
sending them. The fake records whatever the Langfuse settings say, so your tests need no keys; it samples every trace
and applies no mask. This is the body of such a test:

```rust
use langfuse::{Kind, Langfuse};
use laravel::testing::prelude::*;

async fn answering_records_a_generation(app: Application) {
    let langfuse = app.swap(Langfuse::fake().with_prompt("support", "You are helpful."));

    app.post("/answers").await.assert_ok();

    langfuse
        .assert_observed("support")
        .assert_observed_where(|observation| {
            observation.kind() == Kind::Generation && observation.model() == Some("gpt-4o")
        })
        .assert_scored("helpfulness");
}
```

Swap the fake in before sending the requests that use it. `observations()` returns every `RecordedObservation` in the
order they ended, with its name, type, ids, input, output, model, metadata, user and session, and
`assert_nothing_observed()` checks that none ended. Observations that are still open aren't recorded yet.

`with_prompt` and `with_chat_prompt` stub version 1 of a prompt, labelled `production`; fetching anything else fails
with `Error::PromptNotFound`. The fake's `is_tracing_enabled()` and `is_api_enabled()` report `false`. Creating prompt
versions or moving labels, every dataset call but `get`, `api()` reads and `auth_check()` fail on it with
`Error::ApiDisabled`.

Experiments run against the fake as they would against Langfuse. `with_dataset` serves a `DatasetSnapshot::stub` of
items to `datasets().get(name).fetch()`, at any version asked for, and `with_project_id` gives experiments the links,
and experiments on stubbed datasets the stable ids, that Langfuse's project would:

```rust
use langfuse::{DatasetSnapshot, Langfuse, NewDatasetItem, ScoreValue};
use laravel::testing::prelude::*;

async fn evaluating_scores_each_capital(app: Application) {
    let capitals = DatasetSnapshot::stub(
        "capitals",
        [NewDatasetItem::new("capitals").id("france").input("France").expected_output("Paris")],
    );
    let langfuse = app.swap(Langfuse::fake().with_dataset(capitals).with_project_id("7a88fb47"));

    app.post("/evaluations").await.assert_ok();

    langfuse.assert_observed_where(|observation| {
        observation.name() == "experiment-item-task" && observation.experiment_item_id() == Some("france")
    });
    let scores = langfuse.scores();
    assert!(scores.iter().any(|score| score.name() == "exact" && score.value() == &ScoreValue::Boolean(true)));
}
```

`scores()` returns every `RecordedScore` in the order they were sent, with its name, value, config id and the trace,
observation or dataset run it scores. A `RecordedObservation` also has its level and status message, environment,
experiment and experiment item ids, and any `attribute` Langfuse reads, such as `langfuse.experiment.dataset.id`.

## Delivery and shutdown

Observations and scores are sent from background threads, started by the first one recorded, in batches of
`LANGFUSE_FLUSH_AT` or every `LANGFUSE_FLUSH_INTERVAL`, split into requests of at most about 4 MB. Each request,
retries included, gets `LANGFUSE_TIMEOUT` from when it starts, and is retried while Langfuse is unreachable,
unavailable or rate limiting. At most 2048 observations and 2048 scores, or `LANGFUSE_FLUSH_AT` when it's larger, wait
to be sent; while Langfuse is down, newer ones are dropped with a warning and reported as failed.

- **Servers and queue workers** also send pending work every 30 seconds, and once more when they stop, with the
  `langfuse:flush` tick the provider registers while tracing is on. A process that records nothing sends nothing.
- **One-off console commands, and any process that drops the application**, send what's pending when the application
  is dropped, waiting at most 5 seconds in total, even after the async runtime has shut down. No request or retry
  starts after that deadline; one already waiting for Langfuse may finish on its own background thread.
- **`flush().await`** sends everything now and waits until every observation and score recorded before it was sent or
  given up on, which can take longer than `LANGFUSE_TIMEOUT` when several requests are pending. It returns a
  `FlushReport` of the observations and scores sent, failed and rejected since the last report.
  **`shutdown().await`** sends everything, waiting at most 5 seconds, after which no request or retry starts, and
  stops sending: observations and scores recorded afterwards are dropped, even when nothing was recorded before it.

```rust
use langfuse::Langfuse;

async fn finish(langfuse: &Langfuse) {
    let report = langfuse.flush().await;
    if report.observations.failed > 0 || report.scores.failed > 0 {
        tracing::warn!("some Langfuse data wasn't delivered: {report:?}");
    }
}
```

## Not in this release

Exporting spans other than the observations you record, or a switch to export all spans; per-request trace
middleware; capturing `tracing` spans; trace-level input and output setters; the legacy ingestion API; Langfuse
servers before 4.59.0; an `#[observe]` attribute; media uploads, and loading the media dataset items refer to; an
adapter that traces Laravel AI agents; provider client wrappers; several Langfuse projects in one application;
filtering on nested metadata; span timestamps that follow Laravel's time travel; the REST dataset run endpoints, which
Langfuse replaced with experiments; composite evaluators and evaluating existing traces in batches; creating or
changing score configs; the rest of Langfuse's REST API; and reads that go through every page for you.

## License

MIT.
