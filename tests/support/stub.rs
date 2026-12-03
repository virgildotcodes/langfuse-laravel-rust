//! A recording stand-in for a Langfuse server.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use prost::Message;

/// How long a test waits for requests to arrive before giving up.
const PATIENCE: Duration = Duration::from_secs(10);

/// A server on its own thread that records every request and answers with scripted responses,
/// then `200` with a `{}` body.
pub struct Stub {
    address: SocketAddr,
    state: Arc<State>,
}

#[derive(Default)]
struct State {
    requests: Mutex<Vec<Request>>,
    arrived: Condvar,
    responses: Mutex<VecDeque<Response>>,
    /// The connections of stalled requests, held open without an answer.
    stalled: Mutex<Vec<TcpStream>>,
}

/// A scripted answer to one request.
#[derive(Clone, Debug)]
pub struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    stalled: bool,
    delay: Duration,
}

impl Response {
    /// A response with `status` and a small JSON body.
    pub fn status(status: u16) -> Self {
        let body = if status < 300 {
            "{}"
        } else {
            r#"{"message":"scripted failure"}"#
        };
        Self {
            status,
            headers: vec![("content-type".to_owned(), "application/json".to_owned())],
            body: body.into(),
            stalled: false,
            delay: Duration::ZERO,
        }
    }

    /// No answer at all: the stub reads the request and holds the connection open.
    pub fn stalled() -> Self {
        Self {
            stalled: true,
            ..Self::status(200)
        }
    }

    /// The same response, sent `delay` after the request arrives. Later requests wait their turn.
    pub fn after(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    /// Replaces the body and its content type.
    pub fn body(mut self, content_type: &str, body: impl Into<Vec<u8>>) -> Self {
        self.headers.retain(|(name, _)| name != "content-type");
        self.body = body.into();
        self.header("content-type", content_type)
    }
}

/// A request the stub received.
#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub received_at: Instant,
}

impl Stub {
    pub fn start() -> Self {
        Self::answering([])
    }

    /// A stub that answers its first requests with `statuses`, in order.
    pub fn answering(statuses: impl IntoIterator<Item = u16>) -> Self {
        Self::responding(statuses.into_iter().map(Response::status))
    }

    /// A stub that answers its first requests with `responses`, in order.
    pub fn responding(responses: impl IntoIterator<Item = Response>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("the stub couldn't listen");
        let address = listener.local_addr().expect("the stub has no address");
        let state = Arc::new(State {
            responses: Mutex::new(responses.into_iter().collect()),
            ..State::default()
        });

        let server = state.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                server.serve(stream);
            }
        });

        Self { address, state }
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    /// Every request received so far.
    pub fn requests(&self) -> Vec<Request> {
        self.state.requests.lock().unwrap().clone()
    }

    /// The first `count` requests, waiting for them to arrive.
    pub fn wait_for(&self, count: usize) -> Vec<Request> {
        self.wait_for_matching(count, |_| true)
    }

    /// The first `count` requests to `path`, waiting for them to arrive.
    pub fn wait_for_path(&self, path: &str, count: usize) -> Vec<Request> {
        self.wait_for_matching(count, |request| request.path == path)
    }

    fn wait_for_matching(&self, count: usize, matches: impl Fn(&Request) -> bool) -> Vec<Request> {
        let deadline = Instant::now() + PATIENCE;
        let mut requests = self.state.requests.lock().unwrap();
        loop {
            let matching: Vec<Request> = requests.iter().filter(|request| matches(request)).cloned().collect();
            if matching.len() >= count {
                return matching[..count].to_vec();
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "expected {count} matching requests, but the stub received {}: {requests:?}",
                matching.len()
            );
            requests = self.state.arrived.wait_timeout(requests, remaining).unwrap().0;
        }
    }
}

impl State {
    fn serve(&self, mut stream: TcpStream) {
        let Some(request) = read_request(&mut stream) else {
            return;
        };
        self.requests.lock().unwrap().push(request);
        self.arrived.notify_all();

        let response = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Response::status(200));
        if response.stalled {
            self.stalled.lock().unwrap().push(stream);
            return;
        }

        thread::sleep(response.delay);
        let mut head = format!("HTTP/1.1 {} Scripted\r\n", response.status);
        for (name, value) in &response.headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str(&format!(
            "content-length: {}\r\nconnection: close\r\n\r\n",
            response.body.len()
        ));
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&response.body);
    }
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut buffer = Vec::new();
    let mut chunk = [0; 8192];

    loop {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);

        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut parsed = httparse::Request::new(&mut headers);
        if let httparse::Status::Complete(head_length) = parsed.parse(&buffer).ok()? {
            let headers: Vec<(String, String)> = parsed
                .headers
                .iter()
                .map(|header| {
                    (
                        header.name.to_ascii_lowercase(),
                        String::from_utf8_lossy(header.value).into_owned(),
                    )
                })
                .collect();
            let content_length = headers
                .iter()
                .find(|(name, _)| name == "content-length")
                .map_or(0, |(_, value)| value.parse().unwrap_or(0));

            let method = parsed.method?.to_owned();
            let path = parsed.path?.to_owned();
            let mut body = buffer.split_off(head_length);
            while body.len() < content_length {
                let read = stream.read(&mut chunk).ok()?;
                if read == 0 {
                    return None;
                }
                body.extend_from_slice(&chunk[..read]);
            }

            return Some(Request {
                method,
                path,
                headers,
                body,
                received_at: Instant::now(),
            });
        }
    }
}

impl Request {
    /// Every value of the header `name`.
    pub fn header_values(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
            .collect()
    }

    /// The only value of the header `name`.
    pub fn header(&self, name: &str) -> Option<&str> {
        match self.header_values(name)[..] {
            [] => None,
            [value] => Some(value),
            ref values => panic!("expected one `{name}` header, got {values:?}"),
        }
    }

    /// The JSON body.
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).expect("the body isn't JSON")
    }

    /// The OTLP export in the body, decompressed when it was gzipped.
    pub fn export(&self) -> ExportTraceServiceRequest {
        let protobuf = if self.header("content-encoding") == Some("gzip") {
            let mut decompressed = Vec::new();
            GzDecoder::new(self.body.as_slice())
                .read_to_end(&mut decompressed)
                .expect("the body isn't gzip");
            decompressed
        } else {
            self.body.clone()
        };

        ExportTraceServiceRequest::decode(protobuf.as_slice()).expect("the body isn't an OTLP trace export")
    }
}
