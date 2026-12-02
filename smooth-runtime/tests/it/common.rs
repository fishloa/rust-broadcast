use std::collections::HashMap;
use std::time::Duration;

use broadcast_core::ids::TrackId;
use broadcast_core::stage::Instant;
use broadcast_net::backoff::{BackoffSteps, RetrySchedule, mix_seed};
use smooth_runtime::{
    Action, FetchFailure, Output, RequestId, Retry, SmoothClient, SmoothClientConfig,
};
use transmux::Sample;
use url::Url;

pub const ORIGIN: &str = "http://origin.test/";
pub const STEP_LIMIT: usize = 2_000;

/// The test host's microsecond clock as the client's `now`.
pub fn now(us: u64) -> Instant {
    Instant::from_micros(us)
}

/// The status type a test's numeric code names.
pub fn code(status: u16) -> http::StatusCode {
    http::StatusCode::from_u16(status).expect("a test names a real status")
}

const MIN_BACKOFF: Duration = Duration::from_millis(1);
const DEFAULT_STEPS_MS: [u64; 4] = [250, 500, 1_000, 2_000];
const DEFAULT_CAP_MS: u64 = 4_000;

pub fn default_backoff() -> BackoffSteps {
    BackoffSteps {
        steps: DEFAULT_STEPS_MS.map(Duration::from_millis).to_vec(),
        cap: Duration::from_millis(DEFAULT_CAP_MS),
    }
}

/// The caller's side of a retry: the wait the engine leaves to it, as a host such as
/// `broadcast-client` computes it.
fn schedule(
    backoff: &BackoffSteps,
    seed: u64,
) -> Result<RetrySchedule, broadcast_net::backoff::InvalidBackoff> {
    let steps: Vec<Duration> = backoff
        .steps
        .iter()
        .map(|d| (*d).max(MIN_BACKOFF))
        .collect();
    RetrySchedule::from_steps(&steps, backoff.cap.max(MIN_BACKOFF), mix_seed(seed))
}

#[derive(Clone)]
pub enum Reply {
    Body(Vec<u8>),
    Status(u16),
    Throttled(u16, u64),
    Transport,
}

pub struct Host {
    pub client: SmoothClient,
    pub now: u64,
    pub outputs: Vec<Output>,
    pub requested: Vec<String>,
    pub request_times: Vec<u64>,
    routes: HashMap<String, Vec<Reply>>,
    hits: HashMap<String, usize>,
    pacing: RetrySchedule,
    retry_after_us: u64,
    pending: Vec<(u64, Retry)>,
}

pub fn manifest_url() -> Url {
    Url::parse(&format!("{ORIGIN}Manifest")).expect("url")
}

pub fn fixture(rel: &str) -> Vec<u8> {
    test_fixtures::read(&format!("smooth/{rel}"))
}

impl Host {
    pub fn new(config: SmoothClientConfig) -> Self {
        Self::paced(config, &default_backoff(), 0)
    }

    pub fn paced(config: SmoothClientConfig, backoff: &BackoffSteps, seed: u64) -> Self {
        Self {
            client: SmoothClient::new(config.with_manifest_url(manifest_url())),
            now: 0,
            outputs: Vec::new(),
            requested: Vec::new(),
            request_times: Vec::new(),
            routes: HashMap::new(),
            hits: HashMap::new(),
            pacing: schedule(backoff, seed).expect("a test names a valid backoff"),
            retry_after_us: 0,
            pending: Vec::new(),
        }
    }

    pub fn route(&mut self, path: &str, replies: Vec<Reply>) {
        self.routes.insert(format!("{ORIGIN}{path}"), replies);
    }

    pub fn serve_dir(&mut self, fixture_dir: &str) {
        fn walk(host: &mut Host, root: &std::path::Path, dir: &std::path::Path) {
            for entry in std::fs::read_dir(dir).expect("read dir") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    walk(host, root, &path);
                } else if path.file_name().is_some_and(|n| n != "PROVENANCE.md") {
                    let rel = path
                        .strip_prefix(root)
                        .expect("prefix")
                        .to_str()
                        .expect("utf8");
                    host.route(rel, vec![Reply::Body(std::fs::read(&path).expect("read"))]);
                }
            }
        }
        let root = test_fixtures::path(&format!("smooth/{fixture_dir}"));
        walk(self, &root, &root);
    }

    fn reply(&mut self, url: &str) -> Reply {
        let n = self.hits.entry(url.to_string()).or_insert(0);
        let i = *n;
        *n += 1;
        match self.routes.get(url) {
            Some(r) if !r.is_empty() => r[i.min(r.len() - 1)].clone(),
            _ => Reply::Status(404),
        }
    }

    fn serve(&mut self, action: Action) {
        let (id, url, is_manifest) = match &action {
            Action::FetchManifest { id, url } => (*id, url.to_string(), true),
            Action::FetchFragment { id, url, .. } => (*id, url.to_string(), false),
            _ => panic!("unexpected action"),
        };
        let decoded = url.replace("%28", "(").replace("%29", ")");
        self.requested.push(decoded.clone());
        self.request_times.push(self.now);
        match self.reply(&decoded) {
            Reply::Body(b) if is_manifest => self.client.on_manifest(id, &b, now(self.now)),
            Reply::Body(b) => self.client.on_fragment(id, &b, now(self.now)),
            Reply::Status(s) => self.fail(id, Some(code(s)), 0),
            Reply::Throttled(s, wait_us) => self.fail(id, Some(code(s)), wait_us),
            Reply::Transport => self.fail(id, None, 0),
        }
    }

    fn fail(&mut self, id: RequestId, status: Option<http::StatusCode>, retry_after_us: u64) {
        self.retry_after_us = retry_after_us;
        self.client
            .on_failure(id, FetchFailure { status }, now(self.now));
    }

    fn drain(&mut self) {
        while let Some(o) = self.client.next_output() {
            match o {
                Output::Retry(retry) => {
                    let step = self
                        .pacing
                        .delay_for_attempt(retry.attempt().saturating_sub(1));
                    let step_us = u64::try_from(step.as_micros()).unwrap_or(u64::MAX);
                    let wait = step_us.max(self.retry_after_us);
                    self.pending.push((self.now.saturating_add(wait), retry));
                }
                other => self.outputs.push(other),
            }
        }
    }

    pub fn next_deadline(&self) -> Option<u64> {
        let due = self.pending.iter().map(|(at, _)| *at).min();
        match (
            self.client
                .next_deadline()
                .map(broadcast_core::stage::Instant::as_micros),
            due,
        ) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn release_due(&mut self) {
        let (due, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|(at, _)| *at <= self.now);
        self.pending = waiting;
        for (_, retry) in due {
            self.client.retry(retry);
        }
    }

    pub fn step(&mut self) -> bool {
        self.release_due();
        let Some(action) = self.client.poll(now(self.now)) else {
            return false;
        };
        self.serve(action);
        self.drain();
        true
    }

    pub fn run(&mut self) {
        self.run_until(|_| false);
    }

    pub fn run_until(&mut self, stop: impl Fn(&[Output]) -> bool) {
        for _ in 0..STEP_LIMIT {
            self.release_due();
            while let Some(action) = self.client.poll(now(self.now)) {
                self.serve(action);
            }
            self.drain();
            if stop(&self.outputs) {
                return;
            }
            match self.next_deadline() {
                Some(t) if t > self.now => self.now = t,
                Some(_) => {}
                None => return,
            }
        }
        panic!("step limit reached");
    }

    pub fn run_for(&mut self, micros: u64) {
        let end = self.now.saturating_add(micros);
        for _ in 0..STEP_LIMIT {
            self.release_due();
            while let Some(action) = self.client.poll(now(self.now)) {
                self.serve(action);
            }
            self.drain();
            match self.next_deadline() {
                Some(t) if t > end => return,
                Some(t) if t > self.now => self.now = t,
                Some(_) => {}
                None => return,
            }
        }
        panic!("step limit reached");
    }

    pub fn times_of(&self, suffix: &str) -> Vec<u64> {
        self.requested
            .iter()
            .zip(&self.request_times)
            .filter(|(u, _)| u.ends_with(suffix))
            .map(|(_, t)| *t)
            .collect()
    }

    pub fn count_requests(&self, suffix: &str) -> usize {
        self.requested
            .iter()
            .filter(|u| u.ends_with(suffix))
            .count()
    }

    pub fn samples(&self) -> Vec<(TrackId, Sample)> {
        self.outputs
            .iter()
            .filter_map(|o| match o {
                Output::Sample { track, sample } => Some((*track, sample.clone())),
                _ => None,
            })
            .collect()
    }

    pub fn outputs(&self) -> &[Output] {
        &self.outputs
    }

    pub fn has(&self, f: impl Fn(&Output) -> bool) -> bool {
        self.outputs.iter().any(f)
    }
}

pub fn is_ended(o: &Output) -> bool {
    matches!(o, Output::Ended)
}

pub fn is_fatal(o: &Output) -> bool {
    matches!(o, Output::Fatal(_))
}
