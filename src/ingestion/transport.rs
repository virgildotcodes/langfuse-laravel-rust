use std::fmt;
use std::io::Write;
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use flate2::Compression as GzipLevel;
use flate2::write::GzEncoder;
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceResponse;
use prost::Message;
use reqwest::StatusCode;
use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::header::{CONTENT_ENCODING, CONTENT_TYPE, RETRY_AFTER};
use serde::Deserialize;

use crate::config::{Compression, LangfuseConfig};

/// Posts encoded observations and scores to Langfuse's ingestion endpoints.
pub(crate) struct Transport {
    base_url: String,
    public_key: String,
    secret_key: String,
    compression: Compression,
    /// How long a request may take, retries included.
    timeout: Duration,
    /// When shutting down gives up, once it has started, after which no request or retry starts.
    shutdown_deadline: Arc<OnceLock<Instant>>,
    client: OnceLock<Client>,
}

/// The wait before the first retry when Langfuse doesn't say how long to wait; it doubles for
/// each further retry.
const FIRST_BACKOFF: Duration = Duration::from_millis(500);

/// Langfuse's answer to a request it accepted.
#[derive(Debug, Default)]
pub(crate) struct Accepted {
    /// Items in the request that Langfuse rejected.
    pub(crate) rejected: usize,
    /// Langfuse's explanation of the rejection.
    pub(crate) reason: String,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum TransportError {
    #[error("Langfuse answered {status}: {body}")]
    Refused {
        status: StatusCode,
        retry_after: Option<Duration>,
        body: String,
    },
    #[error(transparent)]
    Request(#[from] reqwest::Error),
    #[error("the export couldn't be compressed: {0}")]
    Compression(#[from] std::io::Error),
    #[error("the request ran out of time")]
    OutOfTime,
}

impl TransportError {
    /// How long to wait before trying again, or `None` when trying again can't help: Langfuse
    /// was unreachable or refused with a status `retryable` accepts.
    fn retry_delay(&self, backoff: Duration, retryable: fn(StatusCode) -> bool) -> Option<Duration> {
        match self {
            Self::Refused {
                status, retry_after, ..
            } if retryable(*status) => Some(retry_after.unwrap_or(backoff)),
            Self::Request(error) if !error.is_builder() => Some(backoff),
            _ => None,
        }
    }
}

impl Transport {
    /// A transport that starts nothing more once `shutdown_deadline` is set and has passed.
    pub(crate) fn new(config: &LangfuseConfig, shutdown_deadline: Arc<OnceLock<Instant>>) -> Self {
        Self {
            base_url: config.base_url().to_owned(),
            public_key: config.public_key.clone().unwrap_or_default(),
            secret_key: config.secret_key.clone().unwrap_or_default(),
            compression: config.compression,
            timeout: config.timeout,
            shutdown_deadline,
            client: OnceLock::new(),
        }
    }

    /// Posts an OTLP `protobuf` export, retrying while Langfuse is unavailable or unreachable and
    /// there's time left.
    pub(crate) fn send_traces(&self, protobuf: Vec<u8>) -> Result<Accepted, TransportError> {
        let deadline = Instant::now() + self.timeout;
        let body = match self.compression {
            Compression::Gzip => gzip(&protobuf)?,
            Compression::None => protobuf,
        };

        self.retrying(deadline, is_unavailable, || {
            let mut request = self
                .post("/api/public/otel/v1/traces", deadline)?
                .header(CONTENT_TYPE, "application/x-protobuf")
                .header("x-langfuse-ingestion-version", "4");
            if self.compression == Compression::Gzip {
                request = request.header(CONTENT_ENCODING, "gzip");
            }
            Ok(accepted_export(successful(request.body(body.clone()).send()?)?))
        })
    }

    /// Posts a JSON array of `scores`, retrying like [`send_traces`](Self::send_traces).
    pub(crate) fn send_scores(&self, json: Vec<u8>, scores: usize) -> Result<Accepted, TransportError> {
        let deadline = Instant::now() + self.timeout;
        self.retrying(deadline, is_temporary, || {
            let request = self
                .post("/api/public/scores", deadline)?
                .header(CONTENT_TYPE, "application/json");
            Ok(accepted_scores(successful(request.body(json.clone()).send()?)?, scores))
        })
    }

    /// Makes `attempt` until it succeeds, fails in a way trying again can't help, or the next wait
    /// would end after the request [gives up](Self::gives_up_at).
    fn retrying<T>(
        &self,
        deadline: Instant,
        retryable: fn(StatusCode) -> bool,
        mut attempt: impl FnMut() -> Result<T, TransportError>,
    ) -> Result<T, TransportError> {
        let mut backoff = FIRST_BACKOFF;
        loop {
            let error = match attempt() {
                Ok(answer) => return Ok(answer),
                Err(error) => error,
            };
            let remaining = self.gives_up_at(deadline).saturating_duration_since(Instant::now());
            match error.retry_delay(backoff, retryable) {
                Some(delay) if delay < remaining => thread::sleep(delay),
                _ => return Err(error),
            }
            backoff = backoff.saturating_mul(2);
        }
    }

    /// An authenticated POST to `path` for a request that [gives up](Self::gives_up_at) by
    /// `deadline`.
    fn post(&self, path: &str, deadline: Instant) -> Result<RequestBuilder, TransportError> {
        let remaining = self.gives_up_at(deadline).saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(TransportError::OutOfTime);
        }

        Ok(self
            .client()?
            .post(format!("{}{path}", self.base_url))
            .timeout(remaining)
            .basic_auth(&self.public_key, Some(&self.secret_key))
            .header("x-langfuse-sdk-name", "langfuse-laravel-rust")
            .header("x-langfuse-sdk-version", env!("CARGO_PKG_VERSION")))
    }

    /// When a request due to give up at `deadline` does: then, or at the shutdown deadline once
    /// shutting down has started, even for a request that started before.
    fn gives_up_at(&self, deadline: Instant) -> Instant {
        self.shutdown_deadline
            .get()
            .map_or(deadline, |&shutdown| deadline.min(shutdown))
    }

    /// The HTTP client, built on first use: reqwest needs the TLS provider the application
    /// installs, and a blocking client can't be built inside an async runtime.
    fn client(&self) -> Result<&Client, TransportError> {
        if let Some(client) = self.client.get() {
            return Ok(client);
        }

        let client = Client::builder().redirect(reqwest::redirect::Policy::none()).build()?;
        Ok(self.client.get_or_init(|| client))
    }
}

/// Whether Langfuse is overloaded or its gateway couldn't reach it, as OTLP exporters retry.
fn is_unavailable(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::TOO_MANY_REQUESTS
            | StatusCode::BAD_GATEWAY
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT
    )
}

/// Whether Langfuse is overloaded or failed, as the official SDKs retry scores.
fn is_temporary(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

/// `response` when Langfuse answered with success, or why it refused.
fn successful(response: Response) -> Result<Response, TransportError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }

    Err(TransportError::Refused {
        status,
        retry_after: retry_after(&response),
        body: response.text().unwrap_or_default(),
    })
}

/// What Langfuse reports about an accepted export: an OTLP protobuf response may describe a
/// partial success, while a JSON or empty body accepts everything.
fn accepted_export(response: Response) -> Accepted {
    let is_protobuf = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/x-protobuf"));
    if !is_protobuf {
        return Accepted::default();
    }

    let partial_success = response
        .bytes()
        .ok()
        .and_then(|body| ExportTraceServiceResponse::decode(body).ok())
        .and_then(|answer| answer.partial_success)
        .unwrap_or_default();
    Accepted {
        rejected: usize::try_from(partial_success.rejected_spans).unwrap_or(0),
        reason: partial_success.error_message,
    }
}

/// Langfuse's `207 Multi-Status` answer to a batch of scores it only partly accepted.
#[derive(Deserialize)]
struct PartlyAccepted {
    rejected: usize,
    errors: Vec<ScoreError>,
}

#[derive(Deserialize)]
struct ScoreError {
    message: String,
}

/// What Langfuse reports about `scores` it accepted: a `207` lists how many it rejected and why,
/// while other successes accept everything. A `207` that can't be read counts every score as
/// rejected.
fn accepted_scores(response: Response, scores: usize) -> Accepted {
    if response.status() != StatusCode::MULTI_STATUS {
        return Accepted::default();
    }

    let body = response.text().unwrap_or_default();
    match serde_json::from_str::<PartlyAccepted>(&body) {
        Ok(answer) => Accepted {
            rejected: answer.rejected,
            reason: answer
                .errors
                .into_iter()
                .map(|error| error.message)
                .collect::<Vec<_>>()
                .join("; "),
        },
        Err(_) => Accepted {
            rejected: scores,
            reason: body,
        },
    }
}

/// The wait Langfuse asks for in seconds; the HTTP-date form isn't supported and falls back to
/// the backoff.
fn retry_after(response: &Response) -> Option<Duration> {
    let seconds = response
        .headers()
        .get(RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(Duration::from_secs(seconds))
}

fn gzip(bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), GzipLevel::default());
    encoder.write_all(bytes)?;
    encoder.finish()
}

impl fmt::Debug for Transport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Transport")
            .field("base_url", &self.base_url)
            .field("compression", &self.compression)
            .finish_non_exhaustive()
    }
}
