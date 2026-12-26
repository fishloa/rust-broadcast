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
//! the same URLs (§6.9), so a changed header or MPD alone proves nothing. The
//! running source comes first, and is replaced only when all of this holds:
//!
//! - **It is silent.** Every track has had no media for
//!   [`MISSED_SEGMENTS`] of its segments, never less than
//!   [`TakeoverTimings::min_silence`] nor more than
//!   [`TakeoverTimings::max_silence`]. A track that came back under its
//!   unchanged header with a timeline that does not go on ([`Timeline`]) is the
//!   new source's and need not be silent.
//! - **No upload of it is open.** One no byte has arrived on for
//!   [`TakeoverTimings::max_silence`] is a dead connection.
//! - **The new source sends media.** The swap comes with the first segment of
//!   a track whose header was posted for the new presentation
//!   ([`Takeover::segment`]), and not with one that continues the running
//!   timeline: that is the old source back after a stall, and what was posted
//!   meanwhile is dropped. So does a repeat of the old header or MPD, and
//!   [`TakeoverTimings::max_silence`] without a segment.
//!
//! A header is changed when the tracks it describes are, whatever its bytes.
//!
//! The host runs one [`DashifIngestSession`](super::DashifIngestSession) for the
//! running presentation, asks here first, and builds a new session from the
//! [`Successor`].

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use broadcast_dash::template::{match_url, substitute};
use bytes::Bytes;
use transmux::pipeline::TrackSpec;

use super::session::{DashifIngestConfig, SegmentMedia, Timeline};
use super::{ManifestFormat, ManifestGrouping, ObjectKind};
use crate::client::demux;

/// How many segments a source has missed when it counts as gone: DASH-IF Live
/// Media Ingest v1.3 §5.3 item 2 has a source resend after an outage of less
/// than three average segment durations, and go on at the live edge after a
/// longer one.
pub const MISSED_SEGMENTS: u32 = 3;

/// How many of a track's last uploads its cadence is read from, so one short
/// segment does not make the track look faster than it is.
const CADENCE_UPLOADS: usize = 3;

/// Every profile: longer than the stalls a live encoder recovers from by
/// itself, such as three TCP retransmission timeouts in a row (1, 2 and 4
/// seconds, RFC 6298 §2 and §5.5).
const TAKEOVER_MIN_SILENCE: Duration = Duration::from_secs(10);

/// Every profile: long enough for a source that posts finished segments of up
/// to ten seconds, the longest in common use, to miss [`MISSED_SEGMENTS`] of
/// them.
const TAKEOVER_MAX_SILENCE: Duration = Duration::from_secs(30);

/// The durations of a [`Takeover`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TakeoverTimings {
    /// The shortest silence asked of the running source before a changed
    /// header or MPD is taken, however short its segments or chunks are; also
    /// the shortest time between two presentations.
    pub min_silence: Duration,
    /// The longest silence asked of it: the wait when its segment cadence is
    /// not known or is longer. Also the time without a byte after which an open
    /// upload counts as a dead connection, and the time after which a header or
    /// MPD no segment followed is forgotten.
    pub max_silence: Duration,
}

impl TakeoverTimings {
    /// The [`broadcast_core::Profile`] preset. The same on every profile: it
    /// follows the source, not the deployment.
    #[must_use]
    pub const fn for_profile(_profile: Profile) -> Self {
        Self {
            min_silence: TAKEOVER_MIN_SILENCE,
            max_silence: TAKEOVER_MAX_SILENCE,
        }
    }

    /// Replace [`Self::min_silence`].
    #[must_use]
    pub const fn with_min_silence(mut self, min_silence: Duration) -> Self {
        self.min_silence = min_silence;
        self
    }

    /// Replace [`Self::max_silence`].
    #[must_use]
    pub const fn with_max_silence(mut self, max_silence: Duration) -> Self {
        self.max_silence = max_silence;
        self
    }
}

/// One manifest, header or probe, read once however often it is offered.
#[derive(Debug, Clone)]
pub struct Posted {
    kind: ObjectKind,
    body: Bytes,
    content: Content,
}

#[derive(Debug, Clone)]
enum Content {
    Manifest(ManifestGrouping),
    Header(String, Header),
    /// Nothing a presentation starts with, or unreadable: the running session
    /// answers it.
    Other,
}

/// A CMAF header: its bytes and the tracks they describe.
#[derive(Debug, Clone)]
struct Header {
    body: Bytes,
    specs: Vec<TrackSpec>,
}

impl PartialEq for Header {
    fn eq(&self, other: &Self) -> bool {
        self.specs == other.specs
    }
}

impl Posted {
    /// Read `body` under the limits of `config`.
    #[must_use]
    pub fn read(kind: ObjectKind, body: Bytes, config: &DashifIngestConfig) -> Self {
        let content = match &kind {
            ObjectKind::Manifest(ManifestFormat::Dash) => {
                ManifestGrouping::from_mpd(&body, &config.mpd_limits)
                    .map_or(Content::Other, Content::Manifest)
            }
            ObjectKind::Header { representation_id } => {
                match demux::init_info(&body, config.isobmff_limits) {
                    Ok(info) if !info.specs.is_empty() => Content::Header(
                        representation_id.clone(),
                        Header {
                            body: body.clone(),
                            specs: info.specs,
                        },
                    ),
                    _ => Content::Other,
                }
            }
            _ => Content::Other,
        };
        Self {
            kind,
            body,
            content,
        }
    }

    /// What it is.
    #[must_use]
    pub fn kind(&self) -> &ObjectKind {
        &self.kind
    }

    /// Its bytes.
    #[must_use]
    pub fn body(&self) -> &Bytes {
        &self.body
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
    /// The open uploads that go on in the new session, because their track
    /// keeps its header
    /// ([`DashifIngestSession::resume_segment`](super::DashifIngestSession::resume_segment)).
    /// Every other open upload is dead.
    pub uploads: Vec<u64>,
}

#[derive(Clone)]
struct Track {
    header: Option<Header>,
    /// The header was posted since the track's last segment began: its source
    /// started or started again.
    posted: bool,
    posted_at: Instant,
    /// When its last segment began.
    began: Option<Instant>,
    /// When its last media arrived.
    media: Option<Instant>,
    /// When a source came back under the unchanged header with another
    /// timeline. Not set while the running source is the only one.
    restarted: Option<Instant>,
    /// A changed header that waits to be taken.
    asked: Option<Header>,
    cadence: VecDeque<Duration>,
}

impl Track {
    fn new(now: Instant) -> Self {
        Self {
            header: None,
            posted: false,
            posted_at: now,
            began: None,
            media: None,
            restarted: None,
            asked: None,
            cadence: VecDeque::new(),
        }
    }

    fn post(&mut self, header: &Header, now: Instant) {
        if self.header.as_ref() != Some(header) {
            self.header = Some(header.clone());
        }
        self.posted = true;
        self.posted_at = now;
    }

    fn restarted_after(&self, since: Instant) -> bool {
        self.restarted.is_some_and(|at| at > since)
    }
}

struct Presentation {
    grouping: ManifestGrouping,
    manifest: Bytes,
    /// Media of the old source is older than this.
    since: Instant,
    created: Instant,
    /// When something was last posted for it.
    touched: Instant,
    tracks: HashMap<String, Track>,
}

impl Presentation {
    fn new(grouping: ManifestGrouping, manifest: Bytes, since: Instant, now: Instant) -> Self {
        let tracks = ids(&grouping)
            .map(|id| (id.clone(), Track::new(now)))
            .collect();
        Self {
            grouping,
            manifest,
            since,
            created: now,
            touched: now,
            tracks,
        }
    }

    fn header(&self, id: &str) -> Option<&Header> {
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
    /// The first upload after its track's header was posted, whose timeline
    /// is not known yet: it may be the running source's or a new one's.
    fresh: bool,
    /// Its timeline has been taken into account.
    judged: bool,
}

/// Decides when a changed header or MPD starts a new presentation. No I/O and
/// no clock: every instant is the host's.
pub struct Takeover {
    timings: TakeoverTimings,
    running: Option<Presentation>,
    next: Option<Presentation>,
    proposal: Option<Proposal>,
    uploads: HashMap<u64, Upload>,
    replaced_at: Option<Instant>,
}

fn ids(grouping: &ManifestGrouping) -> impl Iterator<Item = &String> {
    grouping.switching_sets.iter().flatten()
}

/// The same tracks at the same URLs: a repeated MPD, whatever else in it was
/// updated.
fn same_layout(a: &ManifestGrouping, b: &ManifestGrouping) -> bool {
    let sorted = |g: &ManifestGrouping| {
        let mut ids: Vec<String> = ids(g).cloned().collect();
        ids.sort_unstable();
        ids
    };
    a.init_template == b.init_template
        && a.media_template == b.media_template
        && sorted(a) == sorted(b)
}

/// Whether a URL of `names` is a different kind of object, or another track's,
/// under `other`.
fn misread(names: &ManifestGrouping, other: &ManifestGrouping) -> bool {
    let known: Vec<&str> = ids(other).map(String::as_str).collect();
    ids(names).any(|id| {
        [
            (
                &names.init_template,
                &other.init_template,
                &other.media_template,
            ),
            (
                &names.media_template,
                &other.media_template,
                &other.init_template,
            ),
        ]
        .into_iter()
        .any(|(template, same, opposite)| {
            let Ok(url) = substitute(template, id, Some(1), Some(1), 1) else {
                return true;
            };
            match_url(opposite, &url, &known).is_some()
                || match_url(same, &url, &known).is_some_and(|m| m.representation_id != *id)
        })
    })
}

fn after(at: Instant, span: Duration) -> Instant {
    at.checked_add(span).unwrap_or(at)
}

impl Takeover {
    /// No presentation runs yet.
    #[must_use]
    pub fn new(timings: TakeoverTimings) -> Self {
        Self {
            timings,
            running: None,
            next: None,
            proposal: None,
            uploads: HashMap::new(),
            replaced_at: None,
        }
    }

    /// The groupings of the presentations that may follow the running one,
    /// newest first. A request path that names no object of the running
    /// session is matched against these.
    pub fn groupings(&self) -> impl Iterator<Item = &ManifestGrouping> {
        self.proposal
            .iter()
            .map(|p| &p.grouping)
            .chain(self.next.iter().map(|n| &n.grouping))
    }

    /// One object, first offered at `since`, at `now`.
    pub fn offer(&mut self, posted: &Posted, since: Instant, now: Instant) -> Offer {
        self.settle(now);
        match &posted.content {
            Content::Manifest(grouping) => self.offer_manifest(grouping, &posted.body, now),
            Content::Header(id, header) => self.offer_header(id, header, since, now),
            Content::Other => Offer::Running,
        }
    }

    /// The running session took this object.
    pub fn accepted(&mut self, posted: &Posted, now: Instant) {
        match &posted.content {
            Content::Manifest(grouping) if self.running.is_none() => {
                self.running = Some(Presentation::new(
                    grouping.clone(),
                    posted.body.clone(),
                    now,
                    now,
                ));
            }
            Content::Header(id, header) => {
                if let Some(track) = self.track_mut(id) {
                    track.post(header, now);
                }
            }
            _ => {}
        }
    }

    fn track_mut(&mut self, id: &str) -> Option<&mut Track> {
        self.running.as_mut()?.tracks.get_mut(id)
    }

    /// Whether what the next segment of `track` is depends on its
    /// [`Timeline`]: the host then reads its first fragment before it begins
    /// the segment.
    #[must_use]
    pub fn is_open_question(&self, track: &str) -> bool {
        self.next.is_some()
            || self
                .running
                .as_ref()
                .and_then(|r| r.tracks.get(track))
                .is_some_and(|t| t.asked.is_some())
    }

    /// A segment of `track` begins with `timeline`. `Some` when it is the
    /// first of a new presentation: the host ends the running session and
    /// begins the segment in one built from the [`Successor`].
    pub fn segment(
        &mut self,
        track: &str,
        timeline: Option<Timeline>,
        now: Instant,
    ) -> Option<Successor> {
        self.settle(now);
        let running = self.running.as_ref()?;
        let current = running.tracks.get(track);
        let Some(next) = &self.next else {
            return self.starts_again(track, timeline, now);
        };
        if timeline == Some(Timeline::Continues)
            && current.is_some_and(|t| !t.restarted_after(next.since))
        {
            self.next = None;
            return None;
        }
        let posted = next.tracks.get(track).is_some_and(|t| t.posted);
        let shared = running.header(track) == next.header(track);
        if !posted || (shared && !next.is_complete()) {
            return None;
        }
        self.promote(now)
    }

    /// More of `upload` is about to be read. `Some` when it is the new source's
    /// already, sent under an unchanged header, and the next presentation has
    /// become complete: the host goes on with it in the new session.
    pub fn going_on(&mut self, upload: u64, now: Instant) -> Option<Successor> {
        self.settle(now);
        let next = self.next.as_ref()?;
        let id = &self.uploads.get(&upload)?.track;
        let running = self.running.as_ref()?.tracks.get(id)?;
        let track = next.tracks.get(id)?;
        let new = running.restarted_after(next.since) && track.posted;
        if !new || running.header != track.header || !next.is_complete() {
            return None;
        }
        self.promote(now)
    }

    /// A source that did not wait for the answer to its changed header: its
    /// media starts from the beginning, which the running source's does not
    /// without posting its own header first.
    fn starts_again(
        &mut self,
        id: &str,
        timeline: Option<Timeline>,
        now: Instant,
    ) -> Option<Successor> {
        let recent = self
            .replaced_at
            .is_some_and(|at| after(at, self.timings.min_silence) > now);
        let track = self.running.as_ref()?.tracks.get(id)?;
        if timeline != Some(Timeline::StartsAgain) || track.posted || recent {
            return None;
        }
        let header = track.asked.clone()?;
        self.follow_up(id, &header, now);
        self.promote(now)
    }

    /// Upload `upload` of `track` was begun.
    pub fn began(&mut self, upload: u64, track: &str, now: Instant) {
        let mut fresh = false;
        if let Some(track) = self.track_mut(track) {
            fresh = std::mem::take(&mut track.posted) && track.media.is_some();
            track.asked = None;
            if !fresh {
                track.began = Some(now);
                track.media = Some(now);
            }
        }
        self.uploads.insert(
            upload,
            Upload {
                track: track.to_string(),
                began: now,
                heard: now,
                fresh,
                judged: false,
            },
        );
    }

    /// Bytes of `upload` arrived; `timeline` once its first fragment is known.
    pub fn received(&mut self, upload: u64, timeline: Option<Timeline>, now: Instant) {
        let Some(open) = self.uploads.get_mut(&upload) else {
            return;
        };
        open.heard = now;
        let judges = !open.judged && timeline.is_some();
        open.judged |= judges;
        let fresh = open.fresh;
        open.fresh &= !judges;
        let began = open.began;
        let Some(track) = self
            .running
            .as_mut()
            .and_then(|r| r.tracks.get_mut(&open.track))
        else {
            return;
        };
        let goes_on = timeline.is_none_or(|t| t == Timeline::Continues);
        if judges && fresh {
            track.began = Some(began);
        }
        if judges && !goes_on {
            track.restarted = fresh.then_some(began);
        }
        if !open.fresh {
            track.media = Some(now);
        }
    }

    /// `upload` is over, however it ended, having carried `media`.
    pub fn ended(&mut self, upload: u64, media: SegmentMedia, now: Instant) {
        let Some(open) = self.uploads.remove(&upload) else {
            return;
        };
        let Some(track) = self.track_mut(&open.track) else {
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

    /// Whether bytes still arrive on `upload`; one that is not live is a dead
    /// connection the host may end.
    #[must_use]
    pub fn is_live(&self, upload: u64, now: Instant) -> bool {
        self.uploads
            .get(&upload)
            .is_some_and(|u| self.lives(u, now))
    }

    fn lives(&self, upload: &Upload, now: Instant) -> bool {
        after(upload.heard, self.timings.max_silence) > now
    }

    /// The silence after which `track` of the running session is gone.
    fn patience(&self, track: &Track) -> Duration {
        let longest = |t: &Track| t.cadence.iter().max().copied();
        longest(track)
            .or_else(|| {
                let tracks = self.running.iter().flat_map(|r| r.tracks.values());
                tracks.filter_map(longest).max()
            })
            .and_then(|idle| idle.checked_mul(MISSED_SEGMENTS))
            .map_or(self.timings.max_silence, |silence| {
                silence
                    .max(self.timings.min_silence)
                    .min(self.timings.max_silence)
            })
    }

    /// When the running source will have been silent long enough if no more
    /// of its media arrives. Tracks that started again after `since` are not
    /// its own any more.
    fn silent_from(&self, since: Instant, now: Instant) -> Instant {
        let tracks = self
            .running
            .iter()
            .flat_map(|r| r.tracks.values())
            .filter(|t| !t.restarted_after(since))
            .filter_map(|t| Some(after(t.media?, self.patience(t))));
        let uploads = self
            .live_uploads(since, now)
            .map(|u| after(u.heard, self.timings.max_silence));
        tracks.chain(uploads).max().unwrap_or(now)
    }

    /// The open uploads that may be the running source's.
    fn live_uploads(&self, since: Instant, now: Instant) -> impl Iterator<Item = &Upload> {
        self.uploads.values().filter(move |u| {
            let restarted = self
                .running
                .as_ref()
                .and_then(|r| r.tracks.get(&u.track))
                .is_some_and(|t| t.restarted_after(since));
            self.lives(u, now) && !restarted
        })
    }

    /// Whether the running source goes on after `since`: it began a segment,
    /// or an upload begun before still delivers when it should have been
    /// silent. What arrives sooner may be the last bytes of a source that is
    /// gone.
    fn went_on(&self, since: Instant) -> bool {
        self.running
            .iter()
            .flat_map(|r| r.tracks.values())
            .any(|t| {
                !t.restarted_after(since)
                    && (t.began.is_some_and(|at| at > since)
                        || t.media
                            .is_some_and(|at| at > after(since, self.patience(t))))
            })
    }

    /// Whether the running source began a segment while `next` was gathered. A
    /// new source posts its header first (§6.2 item 19).
    fn is_back(&self, next: &Presentation) -> bool {
        self.running
            .iter()
            .flat_map(|r| r.tracks.values())
            .any(|t| !t.restarted_after(next.since) && t.began.is_some_and(|at| at > next.created))
    }

    fn settle(&mut self, now: Instant) {
        if self
            .next
            .as_ref()
            .is_some_and(|n| after(n.touched, self.timings.max_silence) <= now || self.is_back(n))
        {
            self.next = None;
        }
        let Some(since) = self.proposal.as_ref().map(|p| p.since) else {
            return;
        };
        if self.went_on(since) {
            self.proposal = None;
        } else if self.proposal_settles(since, now) <= now {
            self.next = self.proposal.take().map(|p| self.gather(p, now));
        }
    }

    /// A source that already sends media for the new MPD waits as long after
    /// it as the old one's silence would take.
    fn proposal_settles(&self, since: Instant, now: Instant) -> Instant {
        let mut tracks = self.running.iter().flat_map(|r| r.tracks.values());
        let silent = self.silent_from(since, now);
        if tracks.any(|t| t.restarted_after(since)) {
            silent.max(after(since, self.timings.min_silence))
        } else {
            silent
        }
    }

    /// The proposed presentation, with the headers its source posted already.
    fn gather(&self, proposal: Proposal, now: Instant) -> Presentation {
        let since = proposal.since;
        let mut next = Presentation::new(proposal.grouping, proposal.manifest, since, now);
        for (id, track) in &mut next.tracks {
            let posted = [&self.next, &self.running]
                .into_iter()
                .flatten()
                .filter_map(|p| p.tracks.get(id))
                .find(|t| t.posted || t.restarted_after(since));
            if let Some(header) = posted.and_then(|t| t.header.as_ref()) {
                track.post(header, now);
            }
        }
        next
    }

    fn offer_manifest(&mut self, grouping: &ManifestGrouping, body: &Bytes, now: Instant) -> Offer {
        let Some(running) = &self.running else {
            return Offer::Running;
        };
        if same_layout(&running.grouping, grouping) {
            self.proposal = None;
            if self
                .next
                .as_ref()
                .is_some_and(|n| !same_layout(&n.grouping, grouping))
            {
                self.next = None;
            }
            return Offer::Running;
        }
        if self.groupings().any(|g| same_layout(g, grouping)) {
            return Offer::Taken;
        }
        if misread(&running.grouping, grouping) || misread(grouping, &running.grouping) {
            return Offer::Running;
        }
        self.proposal = Some(Proposal {
            grouping: grouping.clone(),
            manifest: body.clone(),
            since: now,
        });
        self.settle(now);
        Offer::Taken
    }

    fn offer_header(&mut self, id: &str, header: &Header, since: Instant, now: Instant) -> Offer {
        let Some(running) = &self.running else {
            return Offer::Running;
        };
        let current = running.tracks.get(id);
        if current.is_some() && !running.is_complete() && self.next.is_none() {
            return Offer::Running;
        }
        if let Some(track) = current
            && track.header.as_ref() == Some(header)
        {
            return self.offer_unchanged(id, header, now);
        }
        if let Some(track) = current {
            let quiet_since = track.media.unwrap_or(track.posted_at);
            let own = self
                .uploads
                .values()
                .any(|u| u.track == id && self.lives(u, now));
            let open = self.live_uploads(quiet_since, now).any(|u| !u.fresh);
            if own || open || self.went_on(since) {
                if let Some(track) = self.track_mut(id) {
                    track.asked = None;
                }
                return Offer::Running;
            }
        }
        if let Some(proposal) = &self.proposal {
            let named = ids(&proposal.grouping).any(|t| t == id);
            return if named {
                Offer::Wait(self.proposal_settles(proposal.since, now).max(now))
            } else {
                Offer::Running
            };
        }
        if self.next.is_some() {
            return self.offer_to_next(id, header, now);
        }
        let Some(track) = current else {
            return Offer::Running;
        };
        let quiet_since = track.media.unwrap_or(track.posted_at);
        let silent = self
            .silent_from(quiet_since, now)
            .max(after(track.posted_at, self.patience(track)));
        if silent > now {
            if let Some(track) = self.track_mut(id) {
                track.asked = Some(header.clone());
            }
            return Offer::Wait(silent);
        }
        self.follow_up(id, header, now);
        Offer::Taken
    }

    /// The running presentation again, `id` under a new `header`.
    fn follow_up(&mut self, id: &str, header: &Header, now: Instant) {
        let Some(running) = &self.running else {
            return;
        };
        let mut next = Presentation::new(
            running.grouping.clone(),
            running.manifest.clone(),
            running
                .tracks
                .get(id)
                .and_then(|t| t.media)
                .unwrap_or(running.since),
            now,
        );
        for (other, track) in &mut next.tracks {
            track.header = running.header(other).cloned();
        }
        if let Some(track) = next.tracks.get_mut(id) {
            track.post(header, now);
        }
        self.next = Some(next);
    }

    /// The header the running session has: its own source is back, unless the
    /// next presentation has the track under the same header.
    fn offer_unchanged(&mut self, id: &str, header: &Header, now: Instant) -> Offer {
        let Some(next) = &mut self.next else {
            return Offer::Running;
        };
        let Some(track) = next.tracks.get_mut(id) else {
            return Offer::Running;
        };
        if track.header.as_ref().is_some_and(|h| h != header) {
            self.next = None;
            return Offer::Running;
        }
        track.post(header, now);
        next.touched = now;
        if let Some(track) = self.track_mut(id) {
            track.post(header, now);
        }
        Offer::Taken
    }

    /// A header for the presentation being gathered. One that differs from the
    /// header already posted waits as it would on a running track.
    fn offer_to_next(&mut self, id: &str, header: &Header, now: Instant) -> Offer {
        let Some(track) = self.next.as_ref().and_then(|n| n.tracks.get(id)) else {
            return Offer::Running;
        };
        if track.posted && track.header.as_ref() != Some(header) {
            let rival = after(track.posted_at, self.patience(track));
            if rival > now {
                return Offer::Wait(rival);
            }
        }
        if let Some(next) = &mut self.next {
            next.touched = now;
            if let Some(track) = next.tracks.get_mut(id) {
                track.post(header, now);
            }
        }
        Offer::Taken
    }

    fn promote(&mut self, now: Instant) -> Option<Successor> {
        let mut next = self.next.take()?;
        let running = self.running.take()?;
        for (id, track) in &mut next.tracks {
            track.posted = false;
            track.posted_at = now;
            let Some(old) = running.tracks.get(id) else {
                continue;
            };
            track.cadence.clone_from(&old.cadence);
            if track.header == old.header {
                track.media = old.media;
                track.began = old.began;
            }
        }
        let kept = |id: &str| next.header(id).is_some() && next.header(id) == running.header(id);
        self.uploads.retain(|_, u| kept(&u.track));
        let tracks = ids(&next.grouping)
            .filter_map(|id| Some((id.clone(), next.header(id)?.body.clone())))
            .collect();
        let manifest = next.manifest.clone();
        self.running = Some(next);
        self.replaced_at = Some(now);
        Some(Successor {
            manifest,
            tracks,
            uploads: self.uploads.keys().copied().collect(),
        })
    }
}
