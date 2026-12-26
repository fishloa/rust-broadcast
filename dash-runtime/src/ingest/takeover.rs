//! When a pushed presentation takes the place of the running one: an
//! Interface-1 source that stopped and started again with other settings
//! (#5224).
//!
//! DASH-IF Live Media Ingest v1.3
//! (`private/specs-verified/dash/dashif-ingest/dashif-live-media-ingest-v1.3.md`)
//! asks a restarted track for the same header properties at the same URL
//! (§6.2 item 19) and a failover instance for the same header (§6.8), and lets
//! a receiver ignore an updated MPD (§6.2 item 16g). It names no way to say
//! "the old session is over", and redundant sources post the same objects to
//! the same URLs (§6.9), so a changed header or MPD alone proves nothing. What
//! tells a restart from a second source is that the running source is silent:
//!
//! - **An open upload** of the running session refuses the change, as long as
//!   it was begun before the track fell silent. An upload no byte has arrived
//!   on for [`TakeoverTimings::max_silence`] is a dead connection.
//! - **Silence**: a source is gone once it has missed
//!   [`MISSED_SEGMENTS`] segments, the "three average segment durations" after
//!   which §5.3 item 2 no longer counts it as the same connection. It is
//!   measured from the uploads themselves ([`SegmentMedia`]): the media one
//!   upload carried, less the time the upload took. Never longer than
//!   [`TakeoverTimings::max_silence`].
//! - **A changed header** asks that of its own track only: the other tracks of
//!   a restarted source go on under their unchanged headers meanwhile.
//! - **A different MPD** asks it of the whole session. Its headers wait
//!   ([`Offer::Wait`]) until that is known. A source that is still running
//!   never waits, its next segment settles it.
//! - **The new presentation replaces the running one at its first segment**
//!   ([`Takeover::segment`]), not before: a header or an MPD nobody follows up
//!   changes nothing.
//!
//! The host runs one [`DashifIngestSession`](super::DashifIngestSession) for the
//! running presentation, asks here first, and builds a new session from the
//! [`Successor`].

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use bytes::Bytes;

use super::session::{DashifIngestConfig, SegmentMedia, SessionError};
use super::{IngestError, ManifestFormat, ManifestGrouping, ObjectKind};
use crate::client::demux;

/// How many segments a source has missed when it counts as gone: DASH-IF Live
/// Media Ingest v1.3 §5.3 item 2 has a source resend after an outage of less
/// than three average segment durations, and go on at the live edge after a
/// longer one.
pub const MISSED_SEGMENTS: u32 = 3;

/// How many of a track's last uploads its cadence is read from, so one short
/// segment does not make the track look faster than it is.
const CADENCE_UPLOADS: usize = 3;

/// Every profile: long enough for a source that posts finished segments of up
/// to ten seconds, the longest in common use, to miss [`MISSED_SEGMENTS`] of
/// them.
const TAKEOVER_MAX_SILENCE: Duration = Duration::from_secs(30);

/// The durations of a [`Takeover`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TakeoverTimings {
    /// The longest silence asked of the running source before a changed header
    /// or MPD is taken: the wait when its segment cadence is not known or is
    /// longer, and the time without a byte after which an open upload counts
    /// as a dead connection.
    pub max_silence: Duration,
}

impl TakeoverTimings {
    /// The [`broadcast_core::Profile`] preset. The same on every profile: it
    /// follows the source's segment duration, not the deployment.
    #[must_use]
    pub const fn for_profile(_profile: Profile) -> Self {
        Self {
            max_silence: TAKEOVER_MAX_SILENCE,
        }
    }

    /// Replace [`Self::max_silence`].
    #[must_use]
    pub const fn with_max_silence(mut self, max_silence: Duration) -> Self {
        self.max_silence = max_silence;
        self
    }
}

/// What becomes of one manifest or header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Offer {
    /// It is the running session's: feed it there and answer what the session
    /// says, then tell [`Takeover::accepted`] when it was taken.
    Running,
    /// Kept for the next presentation: answer success.
    Taken,
    /// Not known yet whether the running source is gone: offer it again at
    /// this time, or after any segment began before then.
    Wait(Instant),
}

/// The presentation that replaces the running one.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Successor {
    /// Its MPD.
    pub manifest: Bytes,
    /// The tracks whose CMAF header is held so far, in MPD order, each with it.
    pub tracks: Vec<(String, Bytes)>,
    /// The tracks that go on under an unchanged header: their open uploads
    /// belong to the new session
    /// ([`DashifIngestSession::resume_segment`](super::DashifIngestSession::resume_segment)),
    /// every other open upload is dead.
    pub unchanged: Vec<String>,
}

#[derive(Clone)]
struct Track {
    header: Option<Bytes>,
    /// The header was posted since the track's last media: its source started
    /// or started again.
    posted: bool,
    since: Instant,
    /// When its last segment began.
    began: Option<Instant>,
    /// When its last media arrived.
    media: Option<Instant>,
    cadence: VecDeque<Duration>,
}

impl Track {
    fn new(now: Instant) -> Self {
        Self {
            header: None,
            posted: false,
            since: now,
            began: None,
            media: None,
            cadence: VecDeque::new(),
        }
    }

    fn hear(&mut self, now: Instant) {
        self.media = Some(now);
        self.posted = false;
    }

    fn last_heard(&self) -> Instant {
        self.media.map_or(self.since, |at| at.max(self.since))
    }

    fn post(&mut self, header: &Bytes, now: Instant) {
        if self.header.as_ref() != Some(header) {
            self.header = Some(header.clone());
            self.since = now;
        }
        self.posted = true;
    }
}

struct Presentation {
    grouping: ManifestGrouping,
    manifest: Bytes,
    created: Instant,
    tracks: HashMap<String, Track>,
}

impl Presentation {
    fn new(grouping: ManifestGrouping, manifest: Bytes, now: Instant) -> Self {
        let tracks = grouping
            .switching_sets
            .iter()
            .flatten()
            .map(|id| (id.clone(), Track::new(now)))
            .collect();
        Self {
            grouping,
            manifest,
            created: now,
            tracks,
        }
    }

    fn header(&self, id: &str) -> Option<&Bytes> {
        self.tracks.get(id)?.header.as_ref()
    }

    fn is_complete(&self) -> bool {
        self.tracks.values().all(|t| t.header.is_some())
    }
}

struct Proposal {
    grouping: ManifestGrouping,
    manifest: Bytes,
    since: Instant,
}

struct Upload {
    track: String,
    began: Instant,
    heard: Instant,
}

/// Decides when a changed header or MPD starts a new presentation. No I/O and
/// no clock: every instant is the host's.
pub struct Takeover {
    config: DashifIngestConfig,
    timings: TakeoverTimings,
    running: Option<Presentation>,
    next: Option<Presentation>,
    proposal: Option<Proposal>,
    uploads: HashMap<u64, Upload>,
}

/// The same tracks at the same URLs: a repeated MPD, whatever else in it was
/// updated.
fn same_layout(a: &ManifestGrouping, b: &ManifestGrouping) -> bool {
    let ids = |g: &ManifestGrouping| {
        let mut ids: Vec<String> = g.switching_sets.iter().flatten().cloned().collect();
        ids.sort_unstable();
        ids
    };
    a.init_template == b.init_template && a.media_template == b.media_template && ids(a) == ids(b)
}

fn after(at: Instant, span: Duration) -> Instant {
    at.checked_add(span).unwrap_or(at)
}

impl Takeover {
    /// No presentation runs yet. `config` is the one the sessions are built
    /// with.
    #[must_use]
    pub fn new(config: DashifIngestConfig, timings: TakeoverTimings) -> Self {
        Self {
            config,
            timings,
            running: None,
            next: None,
            proposal: None,
            uploads: HashMap::new(),
        }
    }

    /// The groupings of the presentations that may follow the running one,
    /// newest first. A request path is matched against these before the
    /// running session's.
    pub fn groupings(&self) -> impl Iterator<Item = &ManifestGrouping> {
        self.proposal
            .iter()
            .map(|p| &p.grouping)
            .chain(self.next.iter().map(|n| &n.grouping))
    }

    /// One manifest or header, first offered at `since`, at `now`. An
    /// unreadable header is refused with the error a session gives it.
    pub fn offer(
        &mut self,
        kind: &ObjectKind,
        body: &Bytes,
        since: Instant,
        now: Instant,
    ) -> Result<Offer, SessionError> {
        self.settle(now);
        match kind {
            ObjectKind::Manifest(ManifestFormat::Dash) => Ok(self.offer_manifest(body, now)),
            ObjectKind::Header { representation_id } => {
                self.offer_header(representation_id, body, since, now)
            }
            _ => Ok(Offer::Running),
        }
    }

    /// The running session took this object.
    pub fn accepted(&mut self, kind: &ObjectKind, body: &Bytes, now: Instant) {
        match kind {
            ObjectKind::Manifest(ManifestFormat::Dash) if self.running.is_none() => {
                self.running = ManifestGrouping::from_mpd(body, &self.config.mpd_limits)
                    .ok()
                    .map(|grouping| Presentation::new(grouping, body.clone(), now));
            }
            ObjectKind::Header { representation_id } => {
                if let Some(track) = self
                    .running
                    .as_mut()
                    .and_then(|r| r.tracks.get_mut(representation_id))
                {
                    track.post(body, now);
                }
            }
            _ => {}
        }
    }

    /// A segment of `track` is about to begin. `Some` when it is the first of
    /// a new presentation: the host ends the running session and begins the
    /// segment in one built from the [`Successor`].
    pub fn segment(&mut self, track: &str, now: Instant) -> Option<Successor> {
        self.settle(now);
        let running = self.running.as_ref()?;
        let next = self.next.as_ref()?;
        let posted = next.tracks.get(track).is_some_and(|t| t.posted);
        let shared = running.header(track) == next.header(track);
        if !posted || (shared && !next.is_complete()) {
            let abandoned = after(next.created, self.timings.max_silence) < now;
            if abandoned && !next.is_complete() {
                self.next = None;
            }
            return None;
        }
        self.promote()
    }

    /// Upload `upload` of `track` was begun.
    pub fn began(&mut self, upload: u64, track: &str, now: Instant) {
        self.uploads.insert(
            upload,
            Upload {
                track: track.to_string(),
                began: now,
                heard: now,
            },
        );
        if let Some(track) = self.running.as_mut().and_then(|r| r.tracks.get_mut(track)) {
            track.began = Some(now);
            track.hear(now);
        }
    }

    /// Bytes of `upload` arrived.
    pub fn received(&mut self, upload: u64, now: Instant) {
        let Some(open) = self.uploads.get_mut(&upload) else {
            return;
        };
        open.heard = now;
        if let Some(track) = self
            .running
            .as_mut()
            .and_then(|r| r.tracks.get_mut(&open.track))
        {
            track.hear(now);
        }
    }

    /// `upload` is over, however it ended, having carried `media`.
    pub fn ended(&mut self, upload: u64, media: SegmentMedia, now: Instant) {
        let Some(open) = self.uploads.remove(&upload) else {
            return;
        };
        let Some(track) = self
            .running
            .as_mut()
            .and_then(|r| r.tracks.get_mut(&open.track))
        else {
            return;
        };
        let idle = media
            .duration
            .saturating_sub(now.saturating_duration_since(open.began))
            .max(media.longest_fragment);
        if !idle.is_zero() {
            track.cadence.truncate(CADENCE_UPLOADS - 1);
            track.cadence.push_front(idle);
        }
    }

    /// The silence after which `track` of the running session is gone.
    fn patience(&self, track: &str) -> Duration {
        let cap = self.timings.max_silence;
        let Some(running) = &self.running else {
            return cap;
        };
        let longest = |t: &Track| t.cadence.iter().max().copied();
        running
            .tracks
            .get(track)
            .and_then(longest)
            .or_else(|| running.tracks.values().filter_map(longest).max())
            .and_then(|idle| idle.checked_mul(MISSED_SEGMENTS))
            .map_or(cap, |silence| silence.min(cap))
    }

    fn silent_from(&self, id: &str, track: &Track) -> Instant {
        after(track.last_heard(), self.patience(id))
    }

    /// Whether `track` goes on after `since`: it began a segment, or an upload
    /// begun before still delivers when it should have been silent. What
    /// arrives sooner may be the last bytes of a source that is gone.
    fn went_on(&self, id: &str, track: &Track, since: Instant) -> bool {
        track.began.is_some_and(|at| at > since)
            || track
                .media
                .is_some_and(|at| at > after(since, self.patience(id)))
    }

    fn is_live(&self, upload: &Upload, now: Instant) -> bool {
        after(upload.heard, self.timings.max_silence) > now
    }

    /// When the whole running session, and what was posted for the next one,
    /// will have been silent long enough if nothing more arrives.
    fn all_silent_from(&self, now: Instant) -> Instant {
        let tracks = [&self.running, &self.next]
            .into_iter()
            .flatten()
            .flat_map(|p| &p.tracks)
            .map(|(id, track)| self.silent_from(id, track));
        let uploads = self
            .uploads
            .values()
            .filter(|u| self.is_live(u, now))
            .map(|u| after(u.heard, self.timings.max_silence));
        tracks.chain(uploads).max().unwrap_or(now)
    }

    fn settle(&mut self, now: Instant) {
        let Some(since) = self.proposal.as_ref().map(|p| p.since) else {
            return;
        };
        let went_on = self.running.as_ref().is_some_and(|r| {
            r.tracks
                .iter()
                .any(|(id, track)| self.went_on(id, track, since))
        });
        if went_on {
            self.proposal = None;
        } else if self.all_silent_from(now) <= now {
            self.next = self.proposal.take().map(|p| self.gather(p, now));
        }
    }

    /// The proposed presentation, with the headers its source posted before
    /// its MPD.
    fn gather(&self, proposal: Proposal, now: Instant) -> Presentation {
        let mut next = Presentation::new(proposal.grouping, proposal.manifest, now);
        for (id, track) in &mut next.tracks {
            let posted = [&self.next, &self.running]
                .into_iter()
                .flatten()
                .filter_map(|p| p.tracks.get(id))
                .find(|t| t.posted && t.header.is_some());
            if let Some(posted) = posted {
                track.header.clone_from(&posted.header);
                track.posted = true;
                track.since = posted.since;
            }
        }
        next
    }

    fn offer_manifest(&mut self, body: &Bytes, now: Instant) -> Offer {
        let Some(running) = &self.running else {
            return Offer::Running;
        };
        let Ok(grouping) = ManifestGrouping::from_mpd(body, &self.config.mpd_limits) else {
            return Offer::Running;
        };
        if same_layout(&running.grouping, &grouping) {
            return Offer::Running;
        }
        if self.groupings().any(|g| same_layout(g, &grouping)) {
            return Offer::Taken;
        }
        self.proposal = Some(Proposal {
            grouping,
            manifest: body.clone(),
            since: now,
        });
        self.settle(now);
        Offer::Taken
    }

    /// Whether an open upload of the running session speaks against a changed
    /// header for `id`: its own, or any begun before that track fell silent.
    fn upload_refuses(&self, id: &str, track: &Track, since: Instant, now: Instant) -> bool {
        let before = self.silent_from(id, track).min(since);
        self.uploads
            .values()
            .any(|u| self.is_live(u, now) && (u.track == id || u.began <= before))
    }

    fn offer_header(
        &mut self,
        id: &str,
        body: &Bytes,
        since: Instant,
        now: Instant,
    ) -> Result<Offer, SessionError> {
        let Some(running) = &self.running else {
            return Ok(Offer::Running);
        };
        let current = running.tracks.get(id);
        if current.is_some() && !running.is_complete() && self.next.is_none() {
            return Ok(Offer::Running);
        }
        if let Some(track) = current
            && track.header.as_ref() != Some(body)
            && (self.went_on(id, track, since) || self.upload_refuses(id, track, since, now))
        {
            return Ok(Offer::Running);
        }
        if let Some(proposal) = &self.proposal {
            let mut named = proposal.grouping.switching_sets.iter().flatten();
            return Ok(if current.is_some() || named.any(|t| t == id) {
                Offer::Wait(self.all_silent_from(now))
            } else {
                Offer::Running
            });
        }
        if self.next.is_some() {
            return self.offer_to_next(id, body, now);
        }
        let Some(track) = current else {
            return Ok(Offer::Running);
        };
        if track.header.as_ref() == Some(body) {
            return Ok(Offer::Running);
        }
        let silent = self.silent_from(id, track);
        if silent > now {
            return Ok(Offer::Wait(silent));
        }
        self.check_header(body)?;
        let mut next = Presentation {
            grouping: running.grouping.clone(),
            manifest: running.manifest.clone(),
            created: now,
            tracks: running.tracks.clone(),
        };
        for track in next.tracks.values_mut() {
            track.posted = false;
        }
        if let Some(track) = next.tracks.get_mut(id) {
            track.post(body, now);
        }
        self.next = Some(next);
        Ok(Offer::Taken)
    }

    /// A header for the presentation being gathered. One that differs from the
    /// header already posted waits as it would on a running track, so a late
    /// retry of the old source does not undo the new one.
    fn offer_to_next(
        &mut self,
        id: &str,
        body: &Bytes,
        now: Instant,
    ) -> Result<Offer, SessionError> {
        let Some(track) = self.next.as_ref().and_then(|n| n.tracks.get(id)) else {
            return Ok(Offer::Running);
        };
        if track.header.as_ref() != Some(body) {
            let silent = self.silent_from(id, track);
            if track.header.is_some() && silent > now {
                return Ok(Offer::Wait(silent));
            }
            self.check_header(body)?;
        }
        if let Some(track) = self.next.as_mut().and_then(|n| n.tracks.get_mut(id)) {
            track.post(body, now);
        }
        self.drop_unchanged_next();
        Ok(Offer::Taken)
    }

    /// The old source came back with its old headers: nothing changes.
    fn drop_unchanged_next(&mut self) {
        if let (Some(running), Some(next)) = (&self.running, &self.next)
            && same_layout(&running.grouping, &next.grouping)
            && next
                .tracks
                .iter()
                .all(|(id, t)| running.header(id) == t.header.as_ref())
        {
            self.next = None;
        }
    }

    fn check_header(&self, body: &[u8]) -> Result<(), SessionError> {
        let info =
            demux::init_info(body, self.config.isobmff_limits).map_err(SessionError::Demux)?;
        if info.specs.is_empty() {
            return Err(SessionError::Ingest(IngestError::BadRequest));
        }
        Ok(())
    }

    fn promote(&mut self) -> Option<Successor> {
        let mut next = self.next.take()?;
        let running = self.running.take()?;
        let mut unchanged = Vec::new();
        for (id, track) in &mut next.tracks {
            track.posted = false;
            let Some(old) = running.tracks.get(id) else {
                continue;
            };
            track.cadence.clone_from(&old.cadence);
            track.media = None;
            track.began = None;
            if track.header.is_some() && track.header == old.header {
                track.media = old.media;
                track.began = old.began;
                unchanged.push(id.clone());
            }
        }
        self.uploads.retain(|_, u| unchanged.contains(&u.track));
        let tracks = next
            .grouping
            .switching_sets
            .iter()
            .flatten()
            .filter_map(|id| Some((id.clone(), next.header(id)?.clone())))
            .collect();
        let manifest = next.manifest.clone();
        self.running = Some(next);
        Some(Successor {
            manifest,
            tracks,
            unchanged,
        })
    }
}
