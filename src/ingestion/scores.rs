use std::mem;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::backlog::Backlog;
use super::report::{Delivery, Tally};
use super::transport::Transport;
use crate::config::LangfuseConfig;

/// The most scores Langfuse accepts in one request.
const MAX_BATCH_SCORES: usize = 100;

/// The most JSON one request carries. A single score above it is still sent, alone.
const MAX_REQUEST_BYTES: usize = 4_000_000;

/// Sends scores to Langfuse in batches from a worker thread, started with the first score.
#[derive(Debug)]
pub(crate) struct Scores {
    /// The worker, until the first score starts it on its own thread.
    idle: Mutex<Option<Worker>>,
    commands: OnceLock<Sender<Command>>,
    /// The scores queued and not yet being sent.
    backlog: Arc<Backlog>,
    tally: Arc<Tally>,
}

enum Command {
    Score(Value),
    /// Send every queued score, giving up at `deadline`, then answer on `done`.
    Flush {
        deadline: Instant,
        done: SyncSender<()>,
    },
}

impl Scores {
    /// Scores sent in batches, with at most `queue_size` queued at a time.
    pub(crate) fn new(config: &LangfuseConfig, queue_size: usize) -> Self {
        let tally = Arc::new(Tally::default());
        let backlog = Arc::new(Backlog::new("scores", queue_size));
        let worker = Worker {
            transport: Transport::new(config),
            flush_at: config.flush_at,
            flush_interval: config.flush_interval,
            timeout: config.timeout,
            backlog: backlog.clone(),
            tally: tally.clone(),
        };

        Self {
            idle: Mutex::new(Some(worker)),
            commands: OnceLock::new(),
            backlog,
            tally,
        }
    }

    /// Queues `score`, a body the scores endpoint accepts, for the next batch. It's counted as
    /// failed when the queue is full or there's no worker to send it.
    pub(crate) fn push(&self, score: Value) {
        if !self.backlog.admit() {
            self.tally.failed(1);
            return;
        }
        let commands = self.commands.get_or_init(|| self.start());
        // A worker that never started, which was logged, or has stopped can't send it.
        if commands.send(Command::Score(score)).is_err() {
            self.backlog.release(1);
            self.tally.failed(1);
        }
    }

    /// Asks the worker to send every queued score, giving up at `deadline`. The answer arrives
    /// once it has; there's none when no score was ever queued.
    pub(crate) fn flush(&self, deadline: Instant) -> Option<Receiver<()>> {
        let (done, flushed) = mpsc::sync_channel(1);
        self.commands.get()?.send(Command::Flush { deadline, done }).ok()?;
        Some(flushed)
    }

    /// What happened to the scores sent since the last report.
    pub(crate) fn report(&self) -> Delivery {
        self.tally.take()
    }

    fn start(&self) -> Sender<Command> {
        let (commands, received) = mpsc::channel();
        let worker = self.idle.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(worker) = worker {
            let started = thread::Builder::new()
                .name("langfuse-scores".to_owned())
                .spawn(move || worker.run(received));
            if let Err(error) = started {
                tracing::warn!(target: "langfuse", "scores can't be sent, as their thread couldn't start: {error}");
            }
        }
        commands
    }
}

#[derive(Debug)]
struct Worker {
    transport: Transport,
    /// How many queued scores are sent without waiting for the interval.
    flush_at: usize,
    /// How long a score waits for others to share its batch.
    flush_interval: Duration,
    timeout: Duration,
    backlog: Arc<Backlog>,
    tally: Arc<Tally>,
}

impl Worker {
    fn run(self, commands: Receiver<Command>) {
        let mut queued = Vec::new();
        // When the oldest queued score is sent, even if the batch isn't full.
        let mut due: Option<Instant> = None;

        loop {
            let command = match due {
                Some(due) => commands.recv_timeout(due.saturating_duration_since(Instant::now())),
                None => commands.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match command {
                Ok(Command::Score(score)) => {
                    queued.push(score);
                    due.get_or_insert_with(|| Instant::now() + self.flush_interval);
                    if queued.len() >= self.flush_at {
                        self.send(mem::take(&mut queued), Instant::now() + self.timeout);
                        due = None;
                    }
                }
                Ok(Command::Flush { deadline, done }) => {
                    self.send(mem::take(&mut queued), deadline);
                    due = None;
                    let _ = done.send(());
                }
                Err(RecvTimeoutError::Timeout) => {
                    self.send(mem::take(&mut queued), Instant::now() + self.timeout);
                    due = None;
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.send(mem::take(&mut queued), Instant::now() + self.timeout);
                    return;
                }
            }
        }
    }

    fn send(&self, scores: Vec<Value>, deadline: Instant) {
        self.backlog.release(scores.len());
        for batch in batches(scores) {
            let scores = batch.scores;
            match self.transport.send_scores(batch.json, scores, deadline) {
                Ok(accepted) => {
                    let rejected = accepted.rejected.min(scores);
                    if rejected > 0 {
                        tracing::warn!(
                            target: "langfuse",
                            "Langfuse rejected {rejected} of {scores} scores: {}",
                            accepted.reason
                        );
                    }
                    self.tally.sent(scores - rejected);
                    self.tally.rejected(rejected);
                }
                Err(error) => {
                    tracing::warn!(target: "langfuse", "{scores} scores couldn't be sent to Langfuse: {error}");
                    self.tally.failed(scores);
                }
            }
        }
    }
}

/// A JSON array of scores for one request.
struct Batch {
    json: Vec<u8>,
    scores: usize,
}

impl Batch {
    fn new() -> Self {
        Self {
            json: b"[".to_vec(),
            scores: 0,
        }
    }

    fn fits(&self, score: &[u8]) -> bool {
        // The score, the comma before it and the closing bracket.
        self.scores < MAX_BATCH_SCORES && self.json.len() + score.len() + 2 <= MAX_REQUEST_BYTES
    }

    fn push(&mut self, score: &[u8]) {
        if self.scores > 0 {
            self.json.push(b',');
        }
        self.json.extend_from_slice(score);
        self.scores += 1;
    }

    fn finished(mut self) -> Self {
        self.json.push(b']');
        self
    }
}

/// Packs the scores, in order, into batches of at most `MAX_BATCH_SCORES` and `MAX_REQUEST_BYTES`.
fn batches(scores: Vec<Value>) -> Vec<Batch> {
    let mut batches = Vec::new();
    let mut batch = Batch::new();

    for score in scores {
        let score = score.to_string().into_bytes();
        if batch.scores > 0 && !batch.fits(&score) {
            batches.push(mem::replace(&mut batch, Batch::new()).finished());
        }
        batch.push(&score);
    }

    if batch.scores > 0 {
        batches.push(batch.finished());
    }
    batches
}
