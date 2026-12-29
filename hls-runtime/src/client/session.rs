//! The HLS session: what is wanted, in which order it is delivered, and what follows a failed
//! playlist, segment or key, over one [`HlsClient`].
//!
//! [`HlsSession`] owns an [`HlsClient`] and drives it from what a host hands over: a body
//! ([`HlsSession::on_body`]) or a failure ([`HlsSession::on_failure`]) for a fetch it asked for
//! ([`HlsSession::next_request`]). It answers with [`Notice`]s in the order things happened, and
//! with the next [`Request`] to perform or [`Request::Wait`] to keep. HTTP framing, timing and
//! retry pacing stay with the host.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::num::NonZeroUsize;

use broadcast_core::stage::Instant;
use broadcast_net::failures::{Attempts, Failure, Verdict, verdict};
use url::Url;

use super::Action as HlsAction;
use super::engine::{FailedFetch, FailureVerdict, HlsClient, HlsClientConfig};
use super::error::Error;
use super::output::Output;
use super::window::{Lane, Lanes, Window};
use crate::client::action::{KeyId, ResourceId};

const STATUS_FORBIDDEN: u16 = 403;

const SESSION_MAX_FAILURES_EMBEDDED: u32 = 4;
const SESSION_MAX_FAILURES_DEVICE: u32 = 4;
const SESSION_MAX_FAILURES_SERVER: u32 = 8;
const SESSION_MAX_FAILURES_HEADEND: u32 = 8;

/// The session's bounds: the caller starts from [`Self::for_profile`] and replaces single values
/// with `with_*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SessionLimits {
    /// Resource fetches the session issues before it delivers any of them.
    pub max_in_flight: NonZeroUsize,
    /// Consecutive key, decrypt or init failures (no samples decoded in between) that end the
    /// session.
    pub max_failures: u32,
}

impl SessionLimits {
    /// The [`broadcast_core::Profile`] preset: every field is one of the documented constants of
    /// this module, replaceable through its `with_*` setter.
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        let embedded = SESSION_MAX_FAILURES_EMBEDDED;
        let device = SESSION_MAX_FAILURES_DEVICE;
        let server = SESSION_MAX_FAILURES_SERVER;
        let headend = SESSION_MAX_FAILURES_HEADEND;
        Self {
            max_in_flight: NonZeroUsize::MIN,
            max_failures: profile.select(embedded, device, server, headend),
        }
    }

    /// Replace [`Self::max_in_flight`].
    pub const fn with_max_in_flight(mut self, max_in_flight: NonZeroUsize) -> Self {
        self.max_in_flight = max_in_flight;
        self
    }

    /// Replace [`Self::max_failures`].
    pub const fn with_max_failures(mut self, max_failures: u32) -> Self {
        self.max_failures = max_failures;
        self
    }
}

/// One fetch the host performs, or one wait it keeps.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Request {
    /// Fetch `url`, the `byte_range` of it when given.
    Fetch {
        /// The fetch this answer or failure belongs to.
        id: FetchId,
        /// The URL to fetch.
        url: Url,
        /// The byte sub-range to ask for, `None` for the whole resource.
        byte_range: Option<broadcast_core::range::ByteRange>,
    },
    /// Wait this long, then ask [`HlsSession::next_request`] again.
    Wait(core::time::Duration),
}

impl Request {
    /// The request's label.
    pub const fn name(&self) -> &'static str {
        match self {
            Request::Fetch { .. } => "fetch",
            Request::Wait(_) => "wait",
        }
    }
}

broadcast_core::impl_spec_display!(Request);

/// Identifies one fetch of a [`Request::Fetch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum FetchId {
    /// The Media Playlist.
    Playlist,
    /// One resource: the init, a part or a segment.
    Resource(ResourceId),
    /// One AES-128 key.
    Key(KeyId),
}

impl FetchId {
    /// The fetch's label.
    pub const fn name(&self) -> &'static str {
        match self {
            FetchId::Playlist => "playlist",
            FetchId::Resource(_) => "resource",
            FetchId::Key(_) => "key",
        }
    }
}

broadcast_core::impl_spec_display!(FetchId);

/// Something that happened in the session, in the order it happened.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Notice {
    /// A failure to report; `fatal` ends the session. Said once per kind until samples decode
    /// again.
    Error {
        /// What failed.
        error: SessionError,
        /// Whether the session ends here.
        fatal: bool,
    },
    /// Fetch again after a wait the host works out. `attempt` is the failure count of this
    /// fetch, `None` for the session's own count.
    Retry {
        /// The failure count this retry is paced from.
        attempt: Option<u32>,
    },
    /// The host stops these fetches: nobody waits for them any more.
    Cancel(FetchId),
    /// Something was delivered: the host's own failure count starts again.
    Progress,
    /// Decoded media or a damage report, in order.
    Output(Output),
}

impl Notice {
    /// The notice's label.
    pub const fn name(&self) -> &'static str {
        match self {
            Notice::Error { .. } => "error",
            Notice::Retry { .. } => "retry",
            Notice::Cancel(_) => "cancel",
            Notice::Progress => "progress",
            Notice::Output(_) => "output",
        }
    }
}

broadcast_core::impl_spec_display!(Notice);

/// What failed, as the session reports it.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum SessionError {
    /// A playlist or resource the client refused.
    Client(Error),
    /// A key fetch failed with a status other than 403.
    KeyFetch(Failure),
    /// The Media Initialization Section fetch failed, with any status.
    InitFetch(Failure),
    /// The Media Initialization Section holds no complete `moov` box.
    InitUndecodable,
    /// The Media Playlist could not be reloaded.
    PlaylistFetch(Failure),
    /// A segment or part could not be obtained.
    ResourceFetch(Failure),
}

impl SessionError {
    /// The error's label.
    pub const fn name(&self) -> &'static str {
        match self {
            SessionError::Client(_) => "client",
            SessionError::KeyFetch(_) => "key_fetch_failed",
            SessionError::InitFetch(_) => "init_fetch_failed",
            SessionError::InitUndecodable => "init_decode_failed",
            SessionError::PlaylistFetch(_) => "playlist_fetch_failed",
            SessionError::ResourceFetch(_) => "segment_fetch_failed",
        }
    }
}

broadcast_core::impl_spec_display!(SessionError);

/// One [`HlsSession`]: an [`HlsClient`] and the protocol logic around it.
pub struct HlsSession {
    client: HlsClient,
    max_failures: u32,
    failures: Attempts,
    seg_retry: BTreeSet<ResourceId>,
    init_retry: bool,
    retry_refetch: Option<Url>,
    delta_refused: bool,
    skip_error: Option<SessionError>,
    reported: BTreeSet<&'static str>,
    lanes: Lanes<HlsAction>,
    window: Window<ResourceId>,
    in_flight: BTreeMap<FetchId, Url>,
    fatal: bool,
    notices: VecDeque<Notice>,
}

impl HlsSession {
    /// A session over `config`, bounded by `limits`.
    pub fn new(config: HlsClientConfig, limits: SessionLimits) -> Self {
        let mut session = Self {
            client: HlsClient::new(config),
            max_failures: limits.max_failures,
            failures: Attempts::default(),
            seg_retry: BTreeSet::new(),
            init_retry: false,
            retry_refetch: None,
            delta_refused: false,
            skip_error: None,
            reported: BTreeSet::new(),
            lanes: Lanes::new(),
            window: Window::new(limits.max_in_flight),
            in_flight: BTreeMap::new(),
            fatal: false,
            notices: VecDeque::new(),
        };
        session.pump_core();
        session
    }

    /// The next request to perform, `None` when the session waits for an answer or a failure.
    /// `media_open` is false while the host holds new media fetches back; playlists still go out.
    pub fn next_request(&mut self, media_open: bool) -> Option<Request> {
        if self.fatal {
            return None;
        }
        if let Some(url) = self.retry_refetch.take() {
            return Some(self.issue(FetchId::Playlist, &url, None));
        }
        if core::mem::take(&mut self.init_retry) && self.client.retry_init() {
            self.pump_core();
        }
        if !self.seg_retry.is_empty() {
            for id in core::mem::take(&mut self.seg_retry) {
                self.client.retry_resource(id);
            }
            self.pump_core();
        }
        match self.lanes.next(self.window.is_open(), media_open)? {
            HlsAction::FetchPlaylist(request) => {
                let url = request.request_url();
                Some(self.issue(FetchId::Playlist, &url, None))
            }
            HlsAction::FetchResource {
                id,
                url,
                byte_range,
            } => Some(self.issue(FetchId::Resource(id), &url, byte_range)),
            HlsAction::FetchKey { id, url } => Some(self.issue(FetchId::Key(id), &url, None)),
            HlsAction::Wait(wait) => Some(Request::Wait(wait)),
        }
    }

    /// The body of fetch `id` arrived: `base` is the URL it was finally served from, `now` the
    /// host clock.
    pub fn on_body(&mut self, id: FetchId, base: Option<Url>, body: Vec<u8>, now: Instant) {
        let original = self.in_flight.remove(&id);
        match id {
            FetchId::Playlist => {
                if let Some(base) = base.or_else(|| original.clone()) {
                    self.client.set_playlist_base(base);
                }
                self.deliver_now(
                    FetchId::Playlist,
                    &body,
                    original.map(|u| u.to_string()),
                    now,
                );
            }
            FetchId::Resource(resource) if resource != ResourceId::Init => {
                self.window.hold(resource, body);
                self.release_ready(now);
            }
            FetchId::Resource(_) => self.deliver_now(id, &body, None, now),
            FetchId::Key(key) => self.deliver_key(key, &body),
        }
    }

    /// Fetch `id` failed: the host saw an error status, a transport error, a timeout or an
    /// oversized body.
    pub fn on_failure(&mut self, id: FetchId, failure: Failure) {
        let retry_url = self.in_flight.remove(&id).map(|url| url.to_string());
        self.fail(id, retry_url, failure);
    }

    /// The next notice, in the order things happened.
    pub fn next_notice(&mut self) -> Option<Notice> {
        self.notices.pop_front()
    }

    /// Bytes of the resources received ahead of their turn.
    pub fn held_bytes(&self) -> usize {
        self.window.held_bytes()
    }

    /// Forget everything queued, held or in flight: lanes, window and the playlist to ask again
    /// clear, and the fetches in flight are handed back as [`Notice::Cancel`].
    pub fn reset(&mut self) {
        self.lanes.clear();
        self.window.clear();
        self.retry_refetch = None;
        let in_flight: Vec<FetchId> = self.in_flight.keys().copied().collect();
        self.in_flight.clear();
        self.notices
            .extend(in_flight.into_iter().map(Notice::Cancel));
    }

    /// Whether a playlist carrying `EXT-X-ENDLIST` has been processed.
    pub fn endlist_seen(&self) -> bool {
        self.client.endlist_seen()
    }

    /// `EXT-X-TARGETDURATION` of the last full media playlist, in seconds.
    pub fn target_duration_secs(&self) -> Option<u32> {
        self.client.target_duration_secs()
    }

    /// Whether the session has ended fatally.
    pub fn is_fatal(&self) -> bool {
        self.fatal
    }

    /// End the session: what is in flight is handed back as [`Notice::Cancel`], and nothing more
    /// is issued.
    pub fn halt(&mut self) {
        self.fatal = true;
        self.reset();
    }

    /// Switch to the variant at `index` of the master playlist.
    ///
    /// # Errors
    ///
    /// [`Error::NoSuchVariant`] when there is no such variant.
    pub fn select_variant(&mut self, index: usize) -> Result<(), Error> {
        self.client
            .select_variant(index)
            .map_err(|_| Error::NoSuchVariant { index })?;
        if self.fatal {
            return Ok(());
        }
        self.reset();
        self.failures.reset();
        self.pump_core();
        self.drain_outputs();
        Ok(())
    }

    /// The origin restarted: every fetch in flight is handed back as [`Notice::Cancel`], and
    /// the playlist is asked again.
    pub fn reconnect(&mut self) {
        if self.fatal {
            return;
        }
        let in_flight: Vec<FetchId> = self.in_flight.keys().copied().collect();
        for id in in_flight {
            self.init_retry |= id == FetchId::Resource(ResourceId::Init);
            self.release_fetch(id);
        }
        self.reset();
        self.failures.reset();
        self.retry_refetch = Some(self.client.playlist_url().clone());
        self.pump_core();
        self.drain_outputs();
    }

    fn issue(
        &mut self,
        id: FetchId,
        url: &Url,
        byte_range: Option<broadcast_core::range::ByteRange>,
    ) -> Request {
        if let FetchId::Resource(resource) = id
            && resource != ResourceId::Init
        {
            self.window.issue(resource);
        }
        self.in_flight.insert(id, url.clone());
        Request::Fetch {
            id,
            url: url.clone(),
            byte_range,
        }
    }

    fn pump_core(&mut self) {
        while let Some(action) = self.client.poll() {
            let lane = match &action {
                HlsAction::FetchResource { id, .. } if *id != ResourceId::Init => {
                    if self.window.pending().contains(id) {
                        continue;
                    }
                    self.lanes.retain_resources(|queued| {
                        !matches!(queued, HlsAction::FetchResource { id: other, .. } if other == id)
                    });
                    if self.window.contains(id) {
                        Lane::Retry
                    } else {
                        Lane::Fresh
                    }
                }
                _ => Lane::Other,
            };
            self.lanes.push(lane, action);
        }
    }

    fn drain_outputs(&mut self) {
        let backlogged = self.client.output_backlogged();
        self.drain_queued_outputs();
        if backlogged {
            self.pump_core();
            self.drain_outputs();
        }
    }

    fn drain_queued_outputs(&mut self) {
        while let Some(output) = self.client.next_output() {
            if let Output::Samples { samples, .. } = &output
                && !samples.is_empty()
            {
                self.failures.reset();
                self.reported.clear();
            }
            if matches!(output, Output::Discontinuity)
                && let Some(error) = self.skip_error.take()
            {
                self.notices.push_back(Notice::Error {
                    error,
                    fatal: false,
                });
            }
            self.notices.push_back(Notice::Output(output));
        }
    }

    fn deliver_key(&mut self, key: KeyId, body: &[u8]) {
        let error = match self.client.on_key(key, body) {
            Ok(()) => {
                self.failures.reset();
                self.notices.push_back(Notice::Progress);
                self.pump_core();
                self.drain_outputs();
                return;
            }
            Err(Error::UnrequestedKey { .. }) => return,
            Err(Error::InitUndecodable) => {
                self.pump_core();
                self.drain_outputs();
                if !self.report(SessionError::InitUndecodable, false) {
                    self.retry_init_later();
                }
                return;
            }
            Err(e) => e,
        };
        self.pump_core();
        self.drain_outputs();
        if let Some(waited) = undecodable(&error) {
            self.fail_waiting(waited, &error);
            return;
        }
        if let Some((error, fatal)) = classify(error.clone())
            && self.report(error, fatal)
        {
            return;
        }
        if matches!(
            &error,
            Error::DecryptFailed {
                id: ResourceId::Init,
                ..
            }
        ) {
            self.retry_init_later();
            return;
        }
        self.fail_purpose(FetchId::Key(key), None, Failure::Transport);
    }

    fn deliver_now(&mut self, id: FetchId, body: &[u8], retry_url: Option<String>, now: Instant) {
        let result = match id {
            FetchId::Playlist => self.client.on_playlist_at(body, now),
            FetchId::Resource(resource) => self.client.on_resource(resource, body),
            _ => Ok(()),
        };
        if id == FetchId::Playlist {
            self.drop_unawaited();
        }
        let waited = result
            .as_ref()
            .err()
            .and_then(undecodable)
            .filter(|w| id != FetchId::Resource(*w));
        if let (Some(waited), Err(error)) = (waited, &result) {
            self.pump_core();
            self.drain_outputs();
            self.fail_waiting(waited, error);
            return;
        }
        let result = result.map_err(SessionError::Client);
        let delivered = result.is_ok();
        if delivered {
            if self.failures.is_zero() {
                self.notices.push_back(Notice::Progress);
            }
        } else if let FetchId::Resource(resource) = id
            && resource != ResourceId::Init
        {
            self.window.requeue(resource);
        }
        self.pump_core();
        self.drain_outputs();
        if delivered {
            if id == FetchId::Playlist {
                self.delta_refused = false;
                self.purge_unrequested();
                self.release_ready(now);
            }
            return;
        }
        let Err(error) = result else { return };
        if matches!(
            &error,
            SessionError::Client(Error::DeltaNotMergeable { .. })
        ) && !core::mem::replace(&mut self.delta_refused, true)
        {
            return;
        }
        if id == FetchId::Resource(ResourceId::Init)
            && matches!(&error, SessionError::Client(Error::InitUndecodable))
        {
            if !self.report(SessionError::InitUndecodable, false) {
                self.retry_init_later();
            }
            return;
        }
        if let SessionError::Client(client) = error
            && let Some((error, fatal)) = classify(client)
            && self.report(error, fatal)
        {
            return;
        }
        if id == FetchId::Resource(ResourceId::Init) {
            self.retry_init_later();
            return;
        }
        self.fail_purpose(id, retry_url, Failure::Transport);
    }

    fn release_ready(&mut self, now: Instant) {
        while let Some((resource, body)) = self.window.pop_ready() {
            self.deliver_now(FetchId::Resource(resource), &body, None, now);
        }
    }

    fn fail_waiting(&mut self, id: ResourceId, error: &Error) {
        self.window.requeue(id);
        if self.core_error(error) {
            return;
        }
        self.fail_purpose(FetchId::Resource(id), None, Failure::Transport);
    }

    fn core_error(&mut self, error: &Error) -> bool {
        let Some((error, fatal)) = classify(error.clone()) else {
            return false;
        };
        self.report(error, fatal)
    }

    fn fail(&mut self, id: FetchId, retry_url: Option<String>, failure: Failure) {
        let status = status_of(failure);
        if let FetchId::Key(_) = id
            && status != Some(STATUS_FORBIDDEN)
            && self.report(SessionError::KeyFetch(failure), false)
        {
            return;
        }
        if id == FetchId::Resource(ResourceId::Init) {
            if !self.report(SessionError::InitFetch(failure), false) {
                self.fail_init_fetch();
            }
            return;
        }
        if let FetchId::Resource(resource) = id {
            self.window.fail(resource);
        }
        self.fail_purpose(id, retry_url, failure);
    }

    fn fail_init_fetch(&mut self) {
        self.release_fetch(FetchId::Resource(ResourceId::Init));
        self.pump_core();
        self.drain_outputs();
        self.retry_init_later();
    }

    fn retry_init_later(&mut self) {
        self.init_retry = true;
        let refetch = (!self.chain_alive() && !self.client.endlist_seen())
            .then(|| self.client.playlist_url().to_string());
        self.schedule_retry(refetch, None);
    }

    fn fail_purpose(&mut self, id: FetchId, retry_url: Option<String>, failure: Failure) {
        let verdict = match id {
            FetchId::Key(key) => {
                self.client.on_key_failure(key);
                None
            }
            FetchId::Playlist => Some(self.client.on_failure(FailedFetch::Playlist, failure)),
            FetchId::Resource(resource) => Some(
                self.client
                    .on_failure(FailedFetch::Resource(resource), failure),
            ),
        };
        if let Some(Ok(FailureVerdict::Skipped { last })) = &verdict {
            self.skip_error = Some(SessionError::ResourceFetch(*last));
        }
        self.pump_core();
        self.drain_outputs();
        match verdict {
            Some(Ok(FailureVerdict::GiveUp { last })) => {
                self.give_up(id, last);
                return;
            }
            Some(Ok(FailureVerdict::Skipped { .. })) => {
                if let FetchId::Resource(resource) = id {
                    self.segment_skipped(resource);
                }
                return;
            }
            Some(Ok(FailureVerdict::Retry { attempt })) => {
                if let FetchId::Resource(resource) = id
                    && resource != ResourceId::Init
                {
                    self.retry_segment(resource, attempt);
                    return;
                }
            }
            Some(Err(_)) | None => {}
        }
        let refetch = match id {
            _ if self.chain_alive() => None,
            FetchId::Playlist => retry_url,
            FetchId::Resource(_) | FetchId::Key(_) => Some(self.client.playlist_url().to_string()),
        };
        self.schedule_retry(refetch, None);
    }

    fn segment_skipped(&mut self, id: ResourceId) {
        self.retire_resource(id);
        self.seg_retry.remove(&id);
        self.release_ready(Instant::ZERO);
    }

    fn retry_segment(&mut self, id: ResourceId, attempt: u32) {
        let refetch = if self.client.endlist_seen() {
            self.seg_retry.insert(id);
            None
        } else if self.chain_alive() {
            None
        } else {
            Some(self.client.playlist_url().to_string())
        };
        self.schedule_retry(refetch, Some(attempt));
    }

    fn give_up(&mut self, id: FetchId, last: Failure) {
        let error = match id {
            FetchId::Playlist => SessionError::PlaylistFetch(last),
            FetchId::Resource(_) | FetchId::Key(_) => SessionError::ResourceFetch(last),
        };
        self.go_fatal(error);
    }

    fn chain_alive(&self) -> bool {
        self.retry_refetch.is_some()
            || self
                .lanes
                .any_other(|a| matches!(a, HlsAction::FetchPlaylist { .. }))
            || self.in_flight.contains_key(&FetchId::Playlist)
    }

    fn schedule_retry(&mut self, refetch: Option<String>, segment_attempt: Option<u32>) {
        self.notices.push_back(Notice::Retry {
            attempt: segment_attempt,
        });
        if let Some(url) = refetch
            && self.retry_refetch.is_none()
            && let Ok(url) = Url::parse(&url)
        {
            self.retry_refetch = Some(url);
        }
    }

    fn drop_unawaited(&mut self) {
        let unawaited = |id: &FetchId| matches!(id, FetchId::Resource(r) if *r != ResourceId::Init && !self.client.awaits(*r));
        let dropped: Vec<FetchId> = self
            .in_flight
            .keys()
            .filter(|id| unawaited(id))
            .copied()
            .collect();
        for id in dropped {
            self.in_flight.remove(&id);
            self.notices.push_back(Notice::Cancel(id));
        }
        self.lanes.retain_resources(|action| match action {
            HlsAction::FetchResource { id, .. } => self.client.awaits(*id),
            _ => true,
        });
        for resource in self.window.pending() {
            if !self.client.awaits(resource) {
                self.retire_resource(resource);
                self.seg_retry.remove(&resource);
            }
        }
    }

    fn purge_unrequested(&mut self) {
        let failed = self.window.failed();
        if failed.is_empty() {
            return;
        }
        let requested: BTreeSet<ResourceId> = self
            .lanes
            .resource_actions()
            .filter_map(|action| match action {
                HlsAction::FetchResource { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        for id in failed {
            if !requested.contains(&id) {
                self.retire_resource(id);
                self.seg_retry.remove(&id);
            }
        }
    }

    fn retire_resource(&mut self, id: ResourceId) {
        self.window.retire(&id);
        self.notices
            .push_back(Notice::Cancel(FetchId::Resource(id)));
    }

    fn release_fetch(&mut self, id: FetchId) {
        match id {
            FetchId::Playlist => self.client.on_abandoned(None),
            FetchId::Resource(resource) => self.client.on_abandoned(Some(resource)),
            FetchId::Key(key) => self.client.on_key_failure(key),
        }
    }

    fn report(&mut self, error: SessionError, fatal: bool) -> bool {
        if fatal || verdict(self.failures.bump(), self.max_failures) == Verdict::GiveUp {
            self.go_fatal(error);
            return true;
        }
        if self.reported.insert(error.name()) {
            self.notices.push_back(Notice::Error { error, fatal });
        }
        false
    }

    fn go_fatal(&mut self, error: SessionError) {
        self.notices.push_back(Notice::Error { error, fatal: true });
        self.fatal = true;
        self.reset();
    }
}

fn undecodable(error: &Error) -> Option<ResourceId> {
    match error {
        Error::DecryptFailed { id, .. } | Error::NotMedia { id, .. } => {
            Some(*id).filter(|id| *id != ResourceId::Init)
        }
        _ => None,
    }
}

fn status_of(failure: Failure) -> Option<u16> {
    match failure {
        Failure::Status(code) => Some(code),
        _ => None,
    }
}

fn classify(error: Error) -> Option<(SessionError, bool)> {
    match &error {
        Error::NotFragmented { .. }
        | Error::UnsupportedEncryption { .. }
        | Error::PlaylistParse(broadcast_hls::Error::UnsupportedKeyFormat { .. })
        | Error::PlaylistParse(broadcast_hls::Error::KeyWithoutUri { .. })
        | Error::PlaylistTooLarge { .. } => Some((SessionError::Client(error), true)),
        Error::DecryptFailed { .. } | Error::BadKeyLength { .. } => {
            Some((SessionError::Client(error), false))
        }
        _ => None,
    }
}
