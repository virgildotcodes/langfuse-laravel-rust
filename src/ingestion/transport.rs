use std::fmt;
use std::io::Write;
use std::sync::OnceLock;
use std::time::Duration;

use flate2::Compression as GzipLevel;
use flate2::write::GzEncoder;
use reqwest::StatusCode;
use reqwest::blocking::Client;
use reqwest::header::{CONTENT_ENCODING, CONTENT_TYPE};

use crate::config::{Compression, LangfuseConfig};

/// Posts encoded OTLP exports to Langfuse's trace endpoint.
pub(crate) struct Transport {
    endpoint: String,
    public_key: String,
    secret_key: String,
    compression: Compression,
    timeout: Duration,
    client: OnceLock<Client>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum TransportError {
    #[error("Langfuse answered {status}: {body}")]
    Refused { status: StatusCode, body: String },
    #[error(transparent)]
    Request(#[from] reqwest::Error),
    #[error("the export couldn't be compressed: {0}")]
    Compression(#[from] std::io::Error),
}

impl Transport {
    pub(crate) fn new(config: &LangfuseConfig) -> Self {
        Self {
            endpoint: format!("{}/api/public/otel/v1/traces", config.base_url()),
            public_key: config.public_key.clone().unwrap_or_default(),
            secret_key: config.secret_key.clone().unwrap_or_default(),
            compression: config.compression,
            timeout: config.timeout,
            client: OnceLock::new(),
        }
    }

    pub(crate) fn send(&self, protobuf: Vec<u8>) -> Result<(), TransportError> {
        let mut request = self
            .client()?
            .post(&self.endpoint)
            .basic_auth(&self.public_key, Some(&self.secret_key))
            .header(CONTENT_TYPE, "application/x-protobuf")
            .header("x-langfuse-ingestion-version", "4")
            .header("x-langfuse-sdk-name", "langfuse-laravel-rust")
            .header("x-langfuse-sdk-version", env!("CARGO_PKG_VERSION"));

        let body = match self.compression {
            Compression::Gzip => {
                request = request.header(CONTENT_ENCODING, "gzip");
                gzip(&protobuf)?
            }
            Compression::None => protobuf,
        };

        let response = request.body(body).send()?;
        let status = response.status();
        if status.is_success() {
            Ok(())
        } else {
            Err(TransportError::Refused {
                status,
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

        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(self.timeout)
            .build()?;
        Ok(self.client.get_or_init(|| client))
    }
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
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}
