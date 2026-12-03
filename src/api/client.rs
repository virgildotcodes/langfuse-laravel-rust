use std::time::Duration;

use laravel::context::Context;
use laravel::http::Method;
use laravel::http::client::{Backoff, Client, Error, PendingRequest, reqwest};

use crate::config::LangfuseConfig;
use crate::error::Error as LangfuseError;

/// How many times a read is attempted while Langfuse is unreachable, rate limited or failing.
const ATTEMPTS: u32 = 3;

/// The wait before a read's second attempt, which doubles before each later one.
const FIRST_RETRY_DELAY: Duration = Duration::from_millis(500);

/// Requests to the Langfuse API, authenticated with the project's keys.
#[derive(Debug, Clone)]
pub(crate) struct ApiClient {
    http: Client,
    base_url: String,
    timeout: Duration,
}

impl ApiClient {
    /// A client for the Langfuse API, or `None` without both keys.
    pub(crate) fn new(config: &LangfuseConfig) -> Option<Self> {
        let (Some(public_key), Some(secret_key)) = (config.public_key.clone(), config.secret_key.clone()) else {
            return None;
        };
        // Following no redirects keeps the keys from reaching another host, and only the
        // request's own retries resend it.
        let http = Client::new()
            .timeout(config.timeout)
            .configure_transport(|transport| {
                transport
                    .redirect(reqwest::redirect::Policy::none())
                    .retry(reqwest::retry::never())
            })
            .before_sending(move |request| request.basic_auth(&public_key, &secret_key).accept_json());

        Some(Self {
            http,
            base_url: config.base_url().to_owned(),
            timeout: config.timeout,
        })
    }

    /// The client for a call to the Langfuse API: [`LangfuseError::ApiDisabled`] without both
    /// keys, and [`LangfuseError::OutsideApplication`] outside the application, where Laravel's
    /// HTTP client and cache panic. Check it before any cache or HTTP work.
    pub(crate) fn usable(client: Option<&Self>) -> Result<&Self, LangfuseError> {
        let client = client.ok_or(LangfuseError::ApiDisabled)?;
        Context::current()
            .map(|_| client)
            .ok_or(LangfuseError::OutsideApplication)
    }

    /// A `GET` request to `path` under the base URL, attempted again while Langfuse is
    /// unreachable, answers `429` or fails with a `5xx`, all within `LANGFUSE_TIMEOUT`.
    pub(crate) fn get(&self, path: &str) -> PendingRequest {
        self.request(Method::GET, path)
            .retry(ATTEMPTS, Backoff::exponential(FIRST_RETRY_DELAY))
            .retry_when(|error, _attempt| is_transient(error))
    }

    /// A `GET` request like [`get`](Self::get)'s for a read Langfuse may take long to answer,
    /// with each attempt and all of them together limited to `LANGFUSE_TIMEOUT` or `at_least`,
    /// whichever is longer.
    pub(crate) fn get_with_timeout(&self, path: &str, at_least: Duration) -> PendingRequest {
        let timeout = self.timeout.max(at_least);
        // Both limits are raised, as an attempt waits for the shorter of the two.
        self.get(path).timeout(timeout).total_timeout(timeout)
    }

    /// A `POST` request to `path` under the base URL, sent once within `LANGFUSE_TIMEOUT`, that
    /// fails for a response outside `2xx`.
    pub(crate) fn post(&self, path: &str) -> PendingRequest {
        self.request(Method::POST, path)
    }

    /// A `PATCH` request to `path` under the base URL, sent once within `LANGFUSE_TIMEOUT`, that
    /// fails for a response outside `2xx`.
    pub(crate) fn patch(&self, path: &str) -> PendingRequest {
        self.request(Method::PATCH, path)
    }

    /// A `DELETE` request to `path` under the base URL, sent once within `LANGFUSE_TIMEOUT`, that
    /// fails for a response outside `2xx`.
    pub(crate) fn delete(&self, path: &str) -> PendingRequest {
        self.request(Method::DELETE, path)
    }

    // Only reads are retried: a write that reached Langfuse before failing would be made twice.
    fn request(&self, method: Method, path: &str) -> PendingRequest {
        self.http
            .request(method, format!("{{+base_url}}{path}"))
            .url_parameters([("base_url", self.base_url.as_str())])
            .total_timeout(self.timeout)
            .ensure_successful()
    }
}

fn is_transient(error: &Error) -> bool {
    match error {
        Error::Connection(_) => true,
        Error::Status(response) => response.status() == 429 || response.server_error(),
        _ => false,
    }
}
