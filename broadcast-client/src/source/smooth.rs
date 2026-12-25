//! Smooth Streaming (MS-SSTR) pull source: the HTTP, auth and event plumbing around
//! the shared [`smooth_runtime::SmoothClient`] engine.

use alloc::collections::VecDeque;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::time::Duration;
use std::collections::HashMap;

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
use crate::events::{Action as HostAction, Config, ErrorKind, Event, ResumeMode, Status};
use crate::playout::Source;
use crate::source::fetch::conn::ConnAlloc;
use crate::source::fetch::deadline;
use crate::source::fetch::duration_us;
use crate::source::fetch::inactivity::Inactivity;
use crate::source::fetch::inflight::{self, HeadRoute, Outbox, ResponseHead, Routed};
use crate::source::fetch::retry::{Backoff, retry_after};
use broadcast_auth::AuthState;
use broadcast_core::stage::Instant;

const SMOOTH_MANIFEST_REASON: &str = "smooth_manifest";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReqKind {
    Manifest,
    Fragment,
}

struct Req {
    kind: ReqKind,
    id: RequestId,
    url: Url,
    body: Vec<u8>,
    status: Option<StatusCode>,
    started_us: u64,
    last_activity_us: u64,
    authed: bool,
    redirects: u32,
    stale_replayed: bool,
}

pub(crate) struct SmoothSource {
    config: Config,
    conn_alloc: ConnAlloc,
    client: SmoothClient,
    reqs: HashMap<ConnId, Req>,
    parked: Vec<Req>,
    read_paused: bool,
    held: Vec<(RequestId, Url)>,
    actions: VecDeque<HostAction>,
    events: VecDeque<Event>,
    armed_wake: Option<u64>,
    inactivity: Inactivity,
    backoff: Backoff,
    retry_after: Option<Duration>,
    retries: Vec<(u64, Retry)>,
    now_us: u64,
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
        let mut source = Self {
            config: config.clone(),
            conn_alloc,
            client: SmoothClient::new(engine_config(url, config)?),
            reqs: HashMap::new(),
            parked: Vec::new(),
            read_paused: false,
            held: Vec::new(),
            actions: VecDeque::new(),
            events: VecDeque::new(),
            armed_wake: None,
            inactivity: Inactivity::new(duration_us(config.segment_inactivity_timeout)),
            backoff,
            retry_after: None,
            retries: Vec::new(),
            now_us: 0,
        };
        source.events.push_back(Event::Status(Status::Establishing));
        source.pump(0);
        Ok(source)
    }

    pub(crate) fn take_actions(&mut self) -> VecDeque<HostAction> {
        core::mem::take(&mut self.actions)
    }

    pub(crate) fn take_events(&mut self) -> VecDeque<Event> {
        core::mem::take(&mut self.events)
    }

    pub(crate) fn conns(&self) -> Vec<ConnId> {
        self.reqs.keys().copied().collect()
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

    fn arm_inactivity(&mut self, conn: ConnId, now: u64) {
        if let Some(at) = self.inactivity.arm(conn, now) {
            self.actions
                .push_back(HostAction::WakeAt(Instant::from_micros(at)));
        }
        let reqs = &self.reqs;
        self.inactivity.compact(|| {
            reqs.iter()
                .map(|(conn, r)| (*conn, r.last_activity_us))
                .collect()
        });
    }

    fn start(&mut self, mut req: Req, headers: Vec<(String, String)>, now: u64) {
        let conn = self.conn_alloc.lease().id();
        req.started_us = now;
        req.last_activity_us = now;
        self.actions.push_back(HostAction::HttpRequest {
            conn,
            method: http::Method::GET,
            url: req.url.clone(),
            headers: crate::headers::to_header_map(&headers),
            byte_range: None,
            identity: None,
        });
        self.reqs.insert(conn, req);
        self.arm_inactivity(conn, now);
    }

    fn run_due_retries(&mut self, now: u64) {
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
        if let Some(at) = deadline(Instant::from_micros(self.now_us), wait) {
            self.retries.push((at.as_micros(), retry));
        }
    }

    fn pump(&mut self, now: u64) {
        self.now_us = now;
        if !self.read_paused {
            for (id, url) in core::mem::take(&mut self.held) {
                self.fetch(ReqKind::Fragment, id, url, now);
            }
        }
        loop {
            self.run_due_retries(now);
            let backlogged = self.client.output_backlogged();
            while let Some(action) = self.client.poll(Instant::from_micros(now)) {
                let (kind, id, url) = match action {
                    Action::FetchManifest { id, url } => (ReqKind::Manifest, id, url),
                    Action::FetchFragment { id, url, .. } => (ReqKind::Fragment, id, url),
                    _ => continue,
                };
                if self.read_paused && kind == ReqKind::Fragment {
                    self.held.push((id, url));
                    continue;
                }
                self.fetch(kind, id, url, now);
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
            .map(Instant::as_micros)
            .into_iter()
            .chain(retry_due)
            .min()
            .filter(|&t| t > now);
        if deadline != self.armed_wake {
            self.armed_wake = deadline;
            if let Some(t) = deadline {
                self.actions
                    .push_back(HostAction::WakeAt(Instant::from_micros(t)));
            }
        }
    }

    fn fetch(&mut self, kind: ReqKind, id: RequestId, url: Url, now: u64) {
        let req = Req {
            kind,
            id,
            url: crate::redirect::request_url(url),
            body: Vec::new(),
            status: None,
            started_us: now,
            last_activity_us: now,
            authed: false,
            redirects: 0,
            stale_replayed: false,
        };
        self.start(req, Vec::new(), now);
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

    fn fail_request(
        &mut self,
        req: &Req,
        status: Option<StatusCode>,
        retry_after: Option<Duration>,
        now: u64,
    ) {
        self.retry_after = retry_after;
        self.client
            .on_failure(req.id, FetchFailure { status }, Instant::from_micros(now));
        self.pump(now);
        self.retry_after = None;
    }

    pub(crate) fn poll(&mut self, now: u64, _auth: &mut AuthState) {
        if self.client.is_fatal() || self.client.is_ended() {
            return;
        }
        let reqs = &self.reqs;
        let expired = self
            .inactivity
            .expire(now, |conn| reqs.get(&conn).map(|r| r.last_activity_us));
        for at in expired.wakes {
            self.actions
                .push_back(HostAction::WakeAt(Instant::from_micros(at)));
        }
        let stalled = expired.stalled;
        for conn in stalled {
            if let Some(req) = self.reqs.remove(&conn) {
                self.actions.push_back(HostAction::Close { conn });
                self.events.push_back(Event::Status(Status::RequestStalled {
                    resume: ResumeMode::Full,
                }));
                self.client
                    .on_failure(req.id, FetchFailure::default(), Instant::from_micros(now));
            }
        }
        self.pump(now);
    }

    pub(crate) fn on_response(
        &mut self,
        conn: ConnId,
        status: StatusCode,
        headers: &HeaderMap,
        now: u64,
        wall: Option<&broadcast_net::mono_utc::MonoUtc>,
        auth: &mut AuthState,
    ) {
        let Some(req) = self.reqs.remove(&conn) else {
            return;
        };
        auth.receive_cookies(&req.url, headers, Instant::from_micros(now));
        let head = ResponseHead {
            conn,
            status,
            headers,
        };
        let mut req = match inflight::route_head(
            req,
            head,
            self.config.max_redirects,
            auth,
            Outbox {
                actions: &mut self.actions,
                events: &mut self.events,
            },
            &mut self.parked,
        ) {
            HeadRoute::Send(mut req) => {
                if matches!(req.kind, ReqKind::Manifest) {
                    self.client.set_manifest_url(req.url.clone());
                }
                let h = auth.request_headers(&req.url, Instant::from_micros(now));
                req.authed =
                    broadcast_auth::carries_credentials(&crate::headers::to_header_map(&h));
                self.start(req, h, now);
                return;
            }
            HeadRoute::RedirectsExhausted(req) => {
                return self.fail_request(&req, None, None, now);
            }
            HeadRoute::Parked => return,
            HeadRoute::Other(req) => req,
        };
        if !status.is_success() {
            self.actions.push_back(HostAction::Close { conn });
            let wait = retry_after(
                status,
                headers,
                Instant::from_micros(now),
                wall,
                self.config.ts_http.max_retry_after,
            );
            self.fail_request(&req, Some(status), wait, now);
            return;
        }
        req.status = Some(status);
        req.last_activity_us = now;
        self.reqs.insert(conn, req);
    }

    pub(crate) fn on_data(&mut self, conn: ConnId, bytes: &[u8], now: u64, _auth: &mut AuthState) {
        if let Some(req) = self.reqs.get_mut(&conn) {
            req.body.extend_from_slice(bytes);
            req.last_activity_us = now;
        }
    }

    pub(crate) fn on_closed(
        &mut self,
        conn: ConnId,
        error: Option<&TransportError>,
        now: u64,
        _auth: &mut AuthState,
    ) {
        let Some(req) = self.reqs.remove(&conn) else {
            return;
        };
        let ok = req.status.is_some_and(|s| s.is_success());
        if error.is_some() || !ok {
            let http_status = if error.is_some() { None } else { req.status };
            return self.fail_request(&req, http_status, None, now);
        }
        match req.kind {
            ReqKind::Manifest => {
                self.client
                    .on_manifest(req.id, &req.body, Instant::from_micros(now))
            }
            ReqKind::Fragment => {
                self.client
                    .on_fragment(req.id, &req.body, Instant::from_micros(now))
            }
        }
        self.pump(now);
    }

    pub(crate) fn select_variant(
        &mut self,
        index: usize,
        _now: u64,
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
        _now: u64,
        _auth: &mut AuthState,
    ) -> Result<(), Error> {
        Err(Error::NotHls)
    }

    pub(crate) fn reconnect(&mut self, _now: u64, _auth: &mut AuthState) {}

    /// Hold or release new fragment fetches for the read-ahead gate. A fragment already requested
    /// completes; a held one is requested once the gate reopens.
    pub(crate) fn set_read_paused(&mut self, paused: bool) {
        self.read_paused = paused;
    }

    pub(crate) fn delivers_payload(&self, conn: ConnId) -> bool {
        self.reqs
            .get(&conn)
            .is_some_and(|req| req.status.is_some() && req.kind == ReqKind::Fragment)
    }

    pub(crate) fn control_body_open(&self) -> bool {
        self.reqs
            .values()
            .any(|req| req.status.is_some() && req.kind != ReqKind::Fragment)
    }

    pub(crate) fn fragment_duration(&self) -> Option<Duration> {
        self.client.fragment_duration()
    }

    pub(crate) fn media_bytes_in_flight(&self) -> u64 {
        self.reqs
            .values()
            .filter(|req| req.kind == ReqKind::Fragment)
            .map(|req| req.body.len() as u64)
            .fold(0, u64::saturating_add)
    }

    pub(crate) fn resume(&mut self, now: u64, auth: &mut AuthState) {
        for req in core::mem::take(&mut self.parked) {
            let h = auth.request_headers(&req.url, Instant::from_micros(now));
            self.start(req, h, now);
        }
        self.pump(now);
    }

    pub(crate) fn set_wall_clock(&mut self, _now_us: u64, _unix_us: u64) {}
}

impl Routed for Req {
    fn url(&self) -> &Url {
        &self.url
    }

    fn follow(&mut self, target: Url) {
        self.redirects = self.redirects.saturating_add(1);
        self.url = target;
    }

    fn redirects(&self) -> u32 {
        self.redirects
    }

    fn authed(&self) -> bool {
        self.authed
    }

    fn stale_replayed(&self) -> bool {
        self.stale_replayed
    }

    fn mark_stale_replayed(&mut self) {
        self.stale_replayed = true;
    }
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
        source.poll(0, &mut auth);
        let first = requests(&source.take_actions());
        assert_eq!(first.len(), 1, "the manifest request");
        source.on_closed(
            first[0],
            Some(&TransportError::Other {
                reason: "reset".to_string(),
            }),
            0,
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
