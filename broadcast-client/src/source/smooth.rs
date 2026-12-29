//! Smooth Streaming (MS-SSTR) pull source: the HTTP, auth and event plumbing around
//! the shared [`smooth_runtime::SmoothClient`] engine.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::time::Duration;

use http::{HeaderMap, StatusCode};

use broadcast_net::abr::{self, Variant};
use hls_runtime::client::{MasterSelection, VariantInfo};
use smooth_runtime::{
    Action, Dropped, FetchFailure, Output, QualityInfo, QualitySelector, RequestId, Retry,
    SmoothClient, SmoothClientConfig, SmoothError,
};
use url::Url;

use crate::ConnId;
use crate::error::{Error, TransportError};
use crate::events::{Action as HostAction, Config, ErrorKind, Event, Status};
use crate::playout::Source;
use crate::source::fetch::conn::ConnAlloc;
use crate::source::fetch::deadline;
use crate::source::fetch::inflight::{PurposeKind, Req, TimeoutClass};
use crate::source::fetch::requests::{Outcome, Plain, Requests, Settings};
use crate::source::fetch::retry::Backoff;
use broadcast_auth::AuthState;
use broadcast_core::stage::Instant;
use broadcast_net::failures::Failure;

const SMOOTH_MANIFEST_REASON: &str = "smooth_manifest";
const FIELD_SMOOTH_MANIFEST_BYTES: &str = "manifest.max_bytes";
const FIELD_MAX_FRAGMENT_BYTES: &str = "max_fragment_bytes";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReqKind {
    Manifest,
    Fragment,
}

impl PurposeKind for ReqKind {
    fn is_media(self) -> bool {
        matches!(self, Self::Fragment)
    }

    fn oversize_field(self) -> Option<&'static str> {
        Some(match self {
            Self::Manifest => FIELD_SMOOTH_MANIFEST_BYTES,
            Self::Fragment => FIELD_MAX_FRAGMENT_BYTES,
        })
    }

    fn timeout_class(self) -> TimeoutClass {
        match self {
            Self::Manifest => TimeoutClass::Manifest,
            Self::Fragment => TimeoutClass::Segment,
        }
    }
}

type SmoothReq = Req<ReqKind, RequestId>;

pub(crate) struct SmoothSource {
    client: SmoothClient,
    requests: Requests<ReqKind, RequestId>,
    read_paused: bool,
    held: Vec<(RequestId, Url)>,
    actions: VecDeque<HostAction>,
    events: VecDeque<Event>,
    armed_wake: Option<Instant>,
    backoff: Backoff,
    retry_after: Option<Duration>,
    retries: Vec<(Instant, Retry)>,
    now: Instant,
}

fn declaration(q: &QualityInfo) -> Variant {
    Variant::new_declared(q.bitrate, None, q.resolution, q.codecs.clone())
}

fn variant_info(q: &QualityInfo) -> VariantInfo {
    VariantInfo::new(None, q.bitrate)
        .with_resolution_opt(q.resolution)
        .with_codecs_opt(q.codecs.clone())
}

fn engine_config(url: &Url, config: &Config) -> Result<SmoothClientConfig, Error> {
    let policy = config.variant_policy.clone();
    Ok(SmoothClientConfig::new(
        url.as_str(),
        config.isobmff_limits,
        (config.smooth.clone()).with_max_queued_output_bytes(config.output_bound()?),
    )
    .with_max_fragment_failures(config.max_segment_failures)
    .with_max_manifest_failures(config.max_key_failures)
    .with_video_quality(QualitySelector::new(move |qualities| {
        let variants: Vec<Variant> = qualities.iter().map(declaration).collect();
        abr::choose_variant(&variants, &policy)
    })))
}

fn fatal_error_kind(error: &SmoothError) -> (ErrorKind, bool) {
    let kind = match error {
        SmoothError::ManifestProtected => ErrorKind::UnsupportedEncryption {
            method: "protection".to_string(),
        },
        SmoothError::FragmentEncrypted => ErrorKind::UnsupportedEncryption {
            method: "fragment".to_string(),
        },
        SmoothError::Fragment { status, .. } => ErrorKind::SegmentFetchFailed { status: *status },
        SmoothError::FragmentTooLarge { .. } => ErrorKind::SegmentFetchFailed { status: None },
        _ => ErrorKind::SmoothManifest {
            reason: SMOOTH_MANIFEST_REASON,
        },
    };
    (kind, true)
}

impl SmoothSource {
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] when the configured retry schedule is not one a
    /// [`crate::source::fetch::retry::Backoff`] can run with; reported, never repaired.
    pub(crate) fn new(
        url: &Url,
        config: &Config,
        conn_alloc: ConnAlloc,
        jitter_seed: u64,
    ) -> Result<Self, Error> {
        let backoff = Backoff::new(&config.backoff, jitter_seed)
            .map_err(|_| Error::InvalidConfig(crate::error::ConfigField::Backoff))?;
        let mut settings = Settings::from_config(config);
        settings.body_limits.manifest = config.smooth.manifest.xml.max_bytes;
        settings.body_limits.segment = config.smooth.max_fragment_bytes;
        settings.announce_establishing = false;
        let mut source = Self {
            client: SmoothClient::new(engine_config(url, config)?),
            requests: Requests::new(&settings, conn_alloc),
            read_paused: false,
            held: Vec::new(),
            actions: VecDeque::new(),
            events: VecDeque::new(),
            armed_wake: None,
            backoff,
            retry_after: None,
            retries: Vec::new(),
            now: Instant::ZERO,
        };
        source.events.push_back(Event::Status(Status::Establishing));
        source.pump(Instant::ZERO, &mut AuthState::new(url.clone(), Vec::new(), config.auth_limits));
        Ok(source)
    }

    pub(crate) fn take_actions(&mut self) -> VecDeque<HostAction> {
        core::mem::take(&mut self.actions)
    }

    pub(crate) fn take_events(&mut self) -> VecDeque<Event> {
        core::mem::take(&mut self.events)
    }

    pub(crate) fn conns(&self) -> Vec<ConnId> {
        self.requests.connects()
    }

    pub(crate) fn is_ended(&self) -> bool {
        self.client.is_ended()
    }

    pub(crate) fn playout_source(&self) -> Source {
        if self.client.is_live() {
            Source::Live {
                target_duration_secs: None,
            }
        } else {
            Source::Vod
        }
    }

    fn run_due_retries(&mut self, now: Instant) {
        let (due, waiting): (Vec<_>, Vec<_>) = core::mem::take(&mut self.retries)
            .into_iter()
            .partition(|(at, _)| *at <= now);
        self.retries = waiting;
        for (_, retry) in due {
            self.client.retry(retry);
        }
    }

    fn schedule_retry(&mut self, retry: Retry) {
        let wait = self
            .backoff
            .delay(retry.attempt())
            .max(self.retry_after.unwrap_or_default());
        if let Some(at) = deadline(self.now, wait) {
            self.retries.push((at, retry));
        }
    }

    fn pump(&mut self, now: Instant, auth: &mut AuthState) {
        self.now = now;
        if !self.read_paused {
            for (id, url) in core::mem::take(&mut self.held) {
                self.fetch(ReqKind::Fragment, id, url, now, auth);
            }
        }
        loop {
            self.run_due_retries(now);
            let backlogged = self.client.output_backlogged();
            while let Some(action) = self.client.poll(now) {
                let (kind, id, url) = match action {
                    Action::FetchManifest { id, url } => (ReqKind::Manifest, id, url),
                    Action::FetchFragment { id, url, .. } => (ReqKind::Fragment, id, url),
                    _ => continue,
                };
                if self.read_paused && kind == ReqKind::Fragment {
                    self.held.push((id, url));
                    continue;
                }
                self.fetch(kind, id, url, now, auth);
            }
            while let Some(output) = self.client.next_output() {
                self.map_output(output);
            }
            if !backlogged && !self.retries.iter().any(|(at, _)| *at <= now) {
                break;
            }
        }
        let retry_due = self.retries.iter().map(|(at, _)| *at).min();
        let deadline = self
            .client
            .next_deadline()
            .into_iter()
            .chain(retry_due)
            .min()
            .filter(|&t| t > now);
        if deadline != self.armed_wake {
            self.armed_wake = deadline;
            if let Some(t) = deadline {
                self.actions.push_back(HostAction::WakeAt(t));
            }
        }
    }

    fn fetch(&mut self, kind: ReqKind, id: RequestId, url: Url, now: Instant, auth: &mut AuthState) {
        let limit = match kind {
            ReqKind::Manifest => self.requests.body_limits().manifest,
            ReqKind::Fragment => self.requests.body_limits().segment,
        };
        let mut req = SmoothReq::new(kind, url, None, limit, id);
        self.requests.park_into(&mut req);
        self.send(req, now, auth);
    }

    fn send(&mut self, req: SmoothReq, now: Instant, auth: &mut AuthState) {
        self.requests
            .send(req, Plain, auth, now, &mut self.actions, &mut self.events);
    }

    fn map_output(&mut self, output: Output) {
        match output {
            Output::Qualities { qualities, chosen } => {
                let variants: Vec<VariantInfo> = qualities.iter().map(variant_info).collect();
                self.events.push_back(Event::Variants(MasterSelection {
                    variant: variants
                        .get(chosen)
                        .map(|v| v.variant.clone())
                        .unwrap_or_default(),
                    variants,
                    chosen,
                    renditions: Vec::new(),
                }));
            }
            Output::ManifestNotFound => self.events.push_back(Event::Status(Status::NotFound)),
            Output::Tracks(specs) | Output::TracksChanged(specs) => {
                self.events.push_back(Event::Tracks(specs));
            }
            Output::Sample { track, sample } => self.events.push_back(Event::Sample {
                track,
                sample,
                join: None,
            }),
            Output::Discontinuity => self.events.push_back(Event::Discontinuity),
            Output::Damage(damage) => self.events.push_back(Event::Damage(damage)),
            Output::Dropped(dropped) => self.map_dropped(&dropped),
            Output::Retry(retry) => self.schedule_retry(retry),
            Output::Ended => self.events.push_back(Event::Status(Status::Ended)),
            Output::Fatal(error) => {
                let (kind, fatal) = fatal_error_kind(&error);
                self.events.push_back(Event::Error { kind, fatal });
            }
            _ => {}
        }
    }

    fn map_dropped(&mut self, dropped: &Dropped) {
        let kind = match dropped {
            Dropped::Manifest(_) => ErrorKind::SmoothManifest {
                reason: SMOOTH_MANIFEST_REASON,
            },
            Dropped::Fragment { status, .. } => ErrorKind::SegmentFetchFailed { status: *status },
            Dropped::FragmentUrl { .. } => ErrorKind::SegmentFetchFailed { status: None },
            _ => return,
        };
        self.events.push_back(Event::Error { kind, fatal: false });
    }

    fn outcome(&mut self, outcome: Outcome<ReqKind, RequestId>, now: Instant, auth: &mut AuthState) {
        match outcome {
            Outcome::Body(req) => {
                let id = req.extra;
                match req.purpose {
                    ReqKind::Manifest => {
                        self.client.set_manifest_url(req.url.clone());
                        self.client.on_manifest(id, req.body.as_slice(), now);
                    }
                    ReqKind::Fragment => self.client.on_fragment(id, req.body.as_slice(), now),
                }
                self.pump(now, auth);
            }
            Outcome::Unchanged(_) => {}
            Outcome::Failed {
                req,
                failure,
                retry_after,
            } => {
                let status = match failure {
                    Failure::Status(code) => StatusCode::from_u16(code).ok(),
                    _ => None,
                };
                self.retry_after = retry_after;
                self.client.on_failure(req.extra, FetchFailure { status }, now);
                self.pump(now, auth);
                self.retry_after = None;
            }
        }
    }

    pub(crate) fn poll(&mut self, now: Instant, auth: &mut AuthState) {
        if self.client.is_fatal() || self.client.is_ended() {
            return;
        }
        let mut actions = core::mem::take(&mut self.actions);
        let mut events = core::mem::take(&mut self.events);
        let mut outcomes = Vec::new();
        self.requests.expire(
            now,
            &mut actions,
            &mut events,
            &mut |_requests, outcome, _now, _actions, _events| outcomes.push(outcome),
        );
        self.actions = actions;
        self.events = events;
        for outcome in outcomes {
            self.outcome(outcome, now, auth);
        }
        self.pump(now, auth);
    }

    pub(crate) fn on_response(
        &mut self,
        conn: ConnId,
        status: StatusCode,
        headers: &HeaderMap,
        now: Instant,
        wall: Option<&broadcast_net::mono_utc::MonoUtc>,
        auth: &mut AuthState,
    ) {
        let mut actions = core::mem::take(&mut self.actions);
        let mut events = core::mem::take(&mut self.events);
        let mut outcomes = Vec::new();
        self.requests.on_response(
            conn,
            status,
            headers,
            now,
            wall,
            auth,
            Plain,
            &mut actions,
            &mut events,
            &mut |_requests, outcome, _now, _actions, _events| outcomes.push(outcome),
        );
        self.actions = actions;
        self.events = events;
        for outcome in outcomes {
            self.outcome(outcome, now, auth);
        }
        self.pump(now, auth);
    }

    pub(crate) fn on_data(
        &mut self,
        conn: ConnId,
        bytes: &[u8],
        now: Instant,
        auth: &mut AuthState,
    ) {
        let failed = self
            .requests
            .on_data(conn, bytes, now, &mut self.actions, &mut self.events);
        if let Some(req) = failed {
            self.outcome(
                Outcome::Failed {
                    req,
                    failure: Failure::TooLarge,
                    retry_after: None,
                },
                now,
                auth,
            );
        }
    }

    pub(crate) fn on_closed(
        &mut self,
        conn: ConnId,
        error: Option<&TransportError>,
        now: Instant,
        auth: &mut AuthState,
    ) {
        if let Some(outcome) =
            self.requests
                .on_closed(conn, error, now, &mut self.actions, &mut self.events, Plain)
        {
            self.outcome(outcome, now, auth);
        }
    }

    pub(crate) fn select_variant(
        &mut self,
        index: usize,
        _now: Instant,
        _auth: &mut AuthState,
    ) -> Result<(), Error> {
        if self.client.is_ended() {
            return Ok(());
        }
        if self.client.select_video_quality(index) {
            Ok(())
        } else {
            Err(Error::NoSuchVariant(index))
        }
    }

    pub(crate) fn select_audio(
        &mut self,
        _choice: Option<usize>,
        _now: Instant,
        _auth: &mut AuthState,
    ) -> Result<(), Error> {
        Err(Error::NotHls)
    }

    pub(crate) fn reconnect(&mut self, _now: Instant, _auth: &mut AuthState) {}

    /// Hold or release new fragment fetches for the read-ahead gate. A fragment already requested
    /// completes; a held one is requested once the gate reopens.
    pub(crate) fn set_read_paused(&mut self, paused: bool) {
        self.read_paused = paused;
    }

    pub(crate) fn media_bytes_in_flight(&self) -> u64 {
        self.requests
            .media_bytes(|purpose| matches!(purpose, ReqKind::Fragment))
    }

    pub(crate) fn resume(&mut self, now: Instant, auth: &mut AuthState) {
        for req in self.requests.take_parked() {
            self.send(req, now, auth);
        }
        self.pump(now, auth);
    }

    pub(crate) fn set_wall_clock(&mut self, _now: Instant, _unix_us: u64) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_net::backoff::BackoffSteps;

    fn requests(actions: &VecDeque<HostAction>) -> Vec<ConnId> {
        actions
            .iter()
            .filter_map(|a| match a {
                HostAction::HttpRequest { conn, .. } => Some(*conn),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_retry_with_a_zero_wait_is_issued_in_the_pump_that_scheduled_it() {
        let url = Url::parse("http://origin.test/Manifest").expect("URL");
        let config = Config {
            backoff: BackoffSteps {
                steps: vec![Duration::ZERO],
                cap: Duration::ZERO,
            },
            ..crate::test_support::config()
        };
        let mut auth = AuthState::new(
            url.clone(),
            config.extra_headers.clone(),
            config.auth_limits,
        );
        let mut source = SmoothSource::new(&url, &config, ConnAlloc::new(), 0).expect("source");
        source.poll(Instant::ZERO, &mut auth);
        let first = requests(&source.take_actions());
        assert_eq!(first.len(), 1, "the manifest request");
        source.on_closed(
            first[0],
            Some(&TransportError::Other {
                reason: "reset".to_string(),
            }),
            Instant::ZERO,
            &mut auth,
        );
        let after = source.take_actions();
        assert_eq!(
            requests(&after).len(),
            1,
            "the retry is issued at once: {after:?}"
        );
    }
}
