use std::fmt;
use std::io::Write;
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use flate2::Compression as GzipLevel;
use flate2::write::GzEncoder;
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceResponse;
use prost::Message;
use reqwest::StatusCode;
use reqwest::blocking::{Client, Response};
use reqwest::header::{CONTENT_ENCODING, CONTENT_TYPE, RETRY_AFTER};

use crate::config::{Compression, LangfuseConfig};

/// Posts encoded OTLP exports to Langfuse's trace endpoint.
pub(crate) struct Transport {
    endpoint: String,
    public_key: String,
    secret_key: String,
    compression: Compression,
    client: OnceLock<Client>,
}

/// The wait before the first retry when Langfuse doesn't say how long to wait; it doubles for
/// each further retry.
const FIRST_BACKOFF: Duration = Duration::from_millis(500);

/// Langfuse's answer to an export it accepted.
#[derive(Debug, Default)]
pub(crate) struct Accepted {
    /// Observations in the export that Langfuse rejected.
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
    #[error("the export ran out of time")]
    OutOfTime,
}

impl TransportError {
    /// How long to wait before trying again, or `None` when trying again can't help.
    fn retry_delay(&self, backoff: Duration) -> Option<Duration> {
        match self {
            Self::Refused {
                status:
                    StatusCode::TOO_MANY_REQUESTS
                    | StatusCode::BAD_GATEWAY
                    | StatusCode::SERVICE_UNAVAILABLE
                    | StatusCode::GATEWAY_TIMEOUT,
                retry_after,
                ..
            } => Some(retry_after.unwrap_or(backoff)),
            Self::Request(error) if !error.is_builder() => Some(backoff),
            _ => None,
        }
    }
}

impl Transport {
    pub(crate) fn new(config: &LangfuseConfig) -> Self {
        Self {
            endpoint: format!("{}/api/public/otel/v1/traces", config.base_url()),
            public_key: config.public_key.clone().unwrap_or_default(),
            secret_key: config.secret_key.clone().unwrap_or_default(),
            compression: config.compression,
            client: OnceLock::new(),
        }
    }

    /// Posts `protobuf`, retrying while Langfuse is unavailable or unreachable and there's time
    /// left before `deadline`.
    pub(crate) fn send(&self, protobuf: Vec<u8>, deadline: Instant) -> Result<Accepted, TransportError> {
        let body = match self.compression {
            Compression::Gzip => gzip(&protobuf)?,
            Compression::None => protobuf,
        };

        let mut backoff = FIRST_BACKOFF;
        loop {
            let error = match self.attempt(body.clone(), deadline) {
                Ok(accepted) => return Ok(accepted),
                Err(error) => error,
            };
            match error.retry_delay(backoff) {
                Some(delay) if Instant::now() + delay < deadline => thread::sleep(delay),
                _ => return Err(error),
            }
            backoff *= 2;
        }
    }

    fn attempt(&self, body: Vec<u8>, deadline: Instant) -> Result<Accepted, TransportError> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(TransportError::OutOfTime);
        }

        let mut request = self
            .client()?
            .post(&self.endpoint)
            .timeout(remaining)
            .basic_auth(&self.public_key, Some(&self.secret_key))
            .header(CONTENT_TYPE, "application/x-protobuf")
            .header("x-langfuse-ingestion-version", "4")
            .header("x-langfuse-sdk-name", "langfuse-laravel-rust")
            .header("x-langfuse-sdk-version", env!("CARGO_PKG_VERSION"));
        if self.compression == Compression::Gzip {
            request = request.header(CONTENT_ENCODING, "gzip");
        }

        let response = request.body(body).send()?;
        let status = response.status();
        if status.is_success() {
            Ok(accepted(response))
        } else {
            Err(TransportError::Refused {
                status,
                retry_after: retry_after(&response),
                body: response.text().unwrap_or_default(),
            })
        }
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

/// What Langfuse reports about an accepted export: an OTLP protobuf response may describe a
/// partial success, while a JSON or empty body accepts everything.
fn accepted(response: Response) -> Accepted {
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
            .field("endpoint", &self.endpoint)
            .field("compression", &self.compression)
            .finish_non_exhaustive()
    }
}
