//! [`KeyframeRequester`]: when a receiving media endpoint asks its RTP sender
//! for a keyframe with a Picture Loss Indication (RFC 4585 §6.3.1).
//!
//! Sans-IO: the caller reports what it observes on a track ("a video track is
//! known", "a picture arrived", "a picture was lost or cannot be decoded") and
//! reads the clock; the requester answers with the media SSRCs to send a PLI to
//! now. It sends nothing itself and holds no clock. The policy lives in this
//! crate because every WebRTC endpoint of the workspace already depends on it
//! (`webrtc-runtime`'s media transport, `multimux`, `rist-runtime`), and a
//! keyframe request is an RTCP decision about RTP packets; the caller that
//! depacketises the video (multimux's WHIP ingest) feeds it.
//!
//! # Rules
//!
//! Each video track (media SSRC) is tracked on its own:
//!
//! - **No keyframe yet.** Once video packets arrive on a track that has sent
//!   no keyframe, the sender is asked at once; a viewer of that track has
//!   nothing to start on until a keyframe arrives.
//! - **A loss.** A picture that was lost or cannot be decoded breaks the
//!   prediction chain; the sender is asked at once (RFC 4585 §6.3.1.1).
//! - **A keyframe interval too long.** With a segment target, a track without
//!   a keyframe for that long is asked at once: outputs cut at keyframes
//!   (HLS/DASH segments) are then about that long at least.
//! - **Spacing and repeats.** Two requests for one track are at least
//!   `minimum_spacing` apart, and a request not answered by a keyframe is
//!   repeated at that spacing while `repeat_while_unanswered` is set.
//! - **A stream that keys often enough gets no request at all**: with a
//!   keyframe inside the segment target and no loss, no rule asks for one.
//!
//! Every number is the caller's ([`RequestPolicy`]); this module has no
//! default.

use alloc::collections::BTreeMap;
use core::time::Duration;

use broadcast_core::stage::Instant;

use crate::ids::Ssrc;

/// The numbers [`KeyframeRequester`] applies to every track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RequestPolicy {
    /// Shortest time between two requests for one track.
    pub minimum_spacing: Duration,
    /// Ask again at each `minimum_spacing` while a request is unanswered by a
    /// keyframe.
    pub repeat_while_unanswered: bool,
    /// Longest a track is left without a keyframe before the sender is asked;
    /// `None` never asks for that reason.
    pub segment_target: Option<Duration>,
}

impl RequestPolicy {
    /// A policy with the given minimum spacing, no repeat and no segment
    /// target; the caller sets the rest with the `with_*` methods.
    #[must_use]
    pub const fn with_minimum_spacing(minimum_spacing: Duration) -> Self {
        Self {
            minimum_spacing,
            repeat_while_unanswered: false,
            segment_target: None,
        }
    }

    /// Repeat an unanswered request at each `minimum_spacing`.
    #[must_use]
    pub const fn with_repeat_while_unanswered(mut self, repeat: bool) -> Self {
        self.repeat_while_unanswered = repeat;
        self
    }

    /// Ask when no keyframe arrived for `segment_target`.
    #[must_use]
    pub const fn with_segment_target(mut self, segment_target: Option<Duration>) -> Self {
        self.segment_target = segment_target;
        self
    }
}

/// Why a track is being asked for a keyframe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RequestReason {
    /// Video packets arrived on a track that has sent no keyframe yet.
    NoKeyframeYet,
    /// A picture was lost or cannot be decoded.
    Loss,
    /// No keyframe arrived for the policy's segment target.
    Interval,
    /// A request still unanswered when the policy asks again.
    Unanswered,
}

impl RequestReason {
    /// Spec token.
    pub fn name(&self) -> &'static str {
        match self {
            RequestReason::NoKeyframeYet => "no-keyframe-yet",
            RequestReason::Loss => "loss",
            RequestReason::Interval => "interval",
            RequestReason::Unanswered => "unanswered",
        }
    }
}

broadcast_core::impl_spec_display!(RequestReason);

/// One request the caller is to send: a Picture Loss Indication naming
/// `media_ssrc` (RFC 4585 §6.3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct KeyframeRequest {
    /// The media SSRC the PLI names; the sender's SSRC is the caller's own.
    pub media_ssrc: Ssrc,
    /// Why the request is made.
    pub reason: RequestReason,
}

/// What the caller reports about one video track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum KeyframeEvent {
    /// A coded picture of `media_ssrc` reached the receiver.
    Picture {
        /// The track's media SSRC.
        media_ssrc: Ssrc,
        /// Whether the picture is a keyframe (the start of a prediction chain).
        is_keyframe: bool,
    },
    /// A picture of `media_ssrc` was lost or cannot be decoded.
    Loss {
        /// The track's media SSRC.
        media_ssrc: Ssrc,
    },
    /// The track `media_ssrc` became known (its media section was negotiated).
    TrackKnown {
        /// The track's media SSRC.
        media_ssrc: Ssrc,
    },
}

impl KeyframeEvent {
    /// Spec token.
    pub fn name(&self) -> &'static str {
        match self {
            KeyframeEvent::Picture { .. } => "picture",
            KeyframeEvent::Loss { .. } => "loss",
            KeyframeEvent::TrackKnown { .. } => "track-known",
        }
    }
}

broadcast_core::impl_spec_display!(KeyframeEvent);

#[derive(Debug, Clone)]
struct Track {
    keyed: bool,
    since: Instant,
    last_request: Option<Instant>,
    answered: bool,
    loss: bool,
}

impl Track {
    fn new(now: Instant) -> Self {
        Self {
            keyed: false,
            since: now,
            last_request: None,
            answered: false,
            loss: false,
        }
    }
}

/// The keyframe request state of one receiving endpoint, per video track.
#[derive(Debug, Clone)]
pub struct KeyframeRequester {
    policy: RequestPolicy,
    tracks: BTreeMap<u32, Track>,
}

impl KeyframeRequester {
    /// A requester applying `policy`.
    #[must_use]
    pub fn new(policy: RequestPolicy) -> Self {
        Self {
            policy,
            tracks: BTreeMap::new(),
        }
    }

    /// The policy in force.
    #[must_use]
    pub fn policy(&self) -> RequestPolicy {
        self.policy
    }

    /// The media SSRCs with state, in ascending order.
    pub fn media_ssrcs(&self) -> impl Iterator<Item = Ssrc> + '_ {
        self.tracks.keys().map(|&ssrc| Ssrc::new(ssrc))
    }

    /// A track goes on under another media SSRC (its sender restarted, RFC 3550 §8.2): its state,
    /// the spacing of its requests included, moves from `from` to `to`, and nothing is asked of
    /// `from` any more. Without it the state of every SSRC ever seen stays.
    pub fn change_ssrc(&mut self, from: Ssrc, to: Ssrc) {
        if let Some(track) = self.tracks.remove(&from.get()) {
            self.tracks.insert(to.get(), track);
        }
    }

    /// Report `event` observed at `now`; the request to send now, if one is
    /// due for that track.
    pub fn on_event(&mut self, event: KeyframeEvent, now: Instant) -> Option<KeyframeRequest> {
        match event {
            KeyframeEvent::TrackKnown { media_ssrc } => {
                self.tracks
                    .entry(media_ssrc.get())
                    .or_insert_with(|| Track::new(now));
                None
            }
            KeyframeEvent::Picture {
                media_ssrc,
                is_keyframe,
            } => {
                let track = self
                    .tracks
                    .entry(media_ssrc.get())
                    .or_insert_with(|| Track::new(now));
                if is_keyframe {
                    *track = Track::new(now);
                    track.keyed = true;
                    track.answered = true;
                    return None;
                }
                let reason = if track.loss {
                    RequestReason::Loss
                } else if !track.keyed {
                    RequestReason::NoKeyframeYet
                } else {
                    return None;
                };
                self.ask(media_ssrc, now, reason)
            }
            KeyframeEvent::Loss { media_ssrc } => {
                let track = self
                    .tracks
                    .entry(media_ssrc.get())
                    .or_insert_with(|| Track::new(now));
                track.loss = true;
                self.ask(media_ssrc, now, RequestReason::Loss)
            }
        }
    }

    /// Advance to `now` with no new event; every track that becomes due then,
    /// in ascending SSRC order.
    pub fn on_timer(&mut self, now: Instant) -> impl Iterator<Item = KeyframeRequest> + '_ {
        let ssrcs: alloc::vec::Vec<u32> = self.tracks.keys().copied().collect();
        ssrcs
            .into_iter()
            .filter_map(move |ssrc| self.timer_due(Ssrc::new(ssrc), now))
    }

    /// The earliest instant at which a track becomes due with no new event:
    /// a loss held back by the spacing, a repeat, or the segment target
    /// passing. `None` when nothing is pending.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        let mut earliest: Option<Instant> = None;
        for track in self.tracks.values() {
            let Some(ready) = self.spacing_ready(track) else {
                continue;
            };
            let mut due: Option<Instant> = None;
            if track.loss {
                due = earliest_of(due, ready);
            }
            if self.policy.repeat_while_unanswered
                && !track.answered
                && let Some(last) = track.last_request
                && let Some(repeat) = last.checked_add(self.policy.minimum_spacing)
            {
                due = earliest_of(due, repeat.max(ready));
            }
            if let Some(target) = self.policy.segment_target
                && let Some(end) = track.since.checked_add(target)
            {
                due = earliest_of(due, end.max(ready));
            }
            if let Some(at) = due {
                earliest = Some(match earliest {
                    Some(current) => current.min(at),
                    None => at,
                });
            }
        }
        earliest
    }

    fn spacing_ready(&self, track: &Track) -> Option<Instant> {
        match track.last_request {
            None => Some(Instant::ZERO),
            Some(last) => last.checked_add(self.policy.minimum_spacing),
        }
    }

    fn ask(
        &mut self,
        media_ssrc: Ssrc,
        now: Instant,
        reason: RequestReason,
    ) -> Option<KeyframeRequest> {
        let track = self.tracks.get(&media_ssrc.get())?;
        if now < self.spacing_ready(track)? {
            return None;
        }
        self.record(media_ssrc, now, reason)
    }

    fn timer_due(&mut self, media_ssrc: Ssrc, now: Instant) -> Option<KeyframeRequest> {
        let track = self.tracks.get(&media_ssrc.get())?.clone();
        if now < self.spacing_ready(&track)? {
            return None;
        }
        let reason = if track.loss {
            RequestReason::Loss
        } else if self.repeat_due(&track, now) {
            RequestReason::Unanswered
        } else if self.interval_due(&track, now) {
            RequestReason::Interval
        } else {
            return None;
        };
        self.record(media_ssrc, now, reason)
    }

    fn repeat_due(&self, track: &Track, now: Instant) -> bool {
        self.policy.repeat_while_unanswered
            && !track.answered
            && track
                .last_request
                .and_then(|last| last.checked_add(self.policy.minimum_spacing))
                .is_some_and(|repeat| now >= repeat)
    }

    fn interval_due(&self, track: &Track, now: Instant) -> bool {
        self.policy
            .segment_target
            .and_then(|target| track.since.checked_add(target))
            .is_some_and(|end| now >= end)
    }

    fn record(
        &mut self,
        media_ssrc: Ssrc,
        now: Instant,
        reason: RequestReason,
    ) -> Option<KeyframeRequest> {
        let entry = self.tracks.get_mut(&media_ssrc.get())?;
        entry.last_request = Some(now);
        entry.answered = false;
        entry.loss = false;
        Some(KeyframeRequest { media_ssrc, reason })
    }
}

fn earliest_of(current: Option<Instant>, candidate: Instant) -> Option<Instant> {
    Some(match current {
        Some(at) => at.min(candidate),
        None => candidate,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    const MS: Duration = Duration::from_millis(1);
    const SEC: Duration = Duration::from_secs(1);

    fn at(ms: u64) -> Instant {
        Instant::from_millis(ms)
    }

    const SSRC: Ssrc = Ssrc::new(0x1234);

    fn picture(is_keyframe: bool, ms: u64) -> (KeyframeEvent, Instant) {
        (
            KeyframeEvent::Picture {
                media_ssrc: SSRC,
                is_keyframe,
            },
            at(ms),
        )
    }

    fn policy() -> RequestPolicy {
        RequestPolicy::with_minimum_spacing(SEC)
            .with_repeat_while_unanswered(true)
            .with_segment_target(Some(2 * SEC))
    }

    #[test]
    fn no_keyframe_yet_asks_at_the_first_video_picture() {
        let mut r = KeyframeRequester::new(policy());
        let (event, now) = picture(false, 100);
        let request = r.on_event(event, now).expect("a request at once");
        assert_eq!(request.media_ssrc, SSRC);
        assert_eq!(request.reason, RequestReason::NoKeyframeYet);
        let (event, now) = picture(false, 500);
        assert!(r.on_event(event, now).is_none(), "spaced");
    }

    #[test]
    fn a_keyframe_first_never_asks() {
        let mut r = KeyframeRequester::new(policy());
        let (event, now) = picture(true, 0);
        assert!(r.on_event(event, now).is_none());
        for step in 1..=18u64 {
            let ms = step * 500;
            let is_keyframe = step % 3 == 0;
            let (event, now) = picture(is_keyframe, ms);
            assert!(r.on_event(event, now).is_none(), "{ms}");
            assert!(r.on_timer(at(ms)).next().is_none(), "{ms}");
        }
    }

    #[test]
    fn a_stream_that_keys_offen_enough_gets_no_request() {
        let mut r = KeyframeRequester::new(policy());
        for sec in 0..10u64 {
            let (event, now) = picture(true, sec * 1500);
            assert!(r.on_event(event, now).is_none());
            let (event, now) = picture(false, sec * 1500 + 500);
            assert!(r.on_event(event, now).is_none());
            assert!(r.on_timer(at(sec * 1500 + 500)).next().is_none());
        }
    }

    #[test]
    fn a_loss_asks_once_and_the_spacing_holds_the_next() {
        let mut r = KeyframeRequester::new(policy());
        let (event, now) = picture(true, 100);
        assert!(r.on_event(event, now).is_none());
        let request = r
            .on_event(KeyframeEvent::Loss { media_ssrc: SSRC }, at(200))
            .expect("the loss asks");
        assert_eq!(request.reason, RequestReason::Loss);
        let (event, now) = picture(false, 300);
        assert!(r.on_event(event, now).is_none(), "within the spacing");
        assert!(
            r.on_event(KeyframeEvent::Loss { media_ssrc: SSRC }, at(900))
                .is_none()
        );
    }

    #[test]
    fn a_flood_of_losses_is_bounded_by_the_spacing() {
        let mut r = KeyframeRequester::new(policy());
        let (event, now) = picture(true, 0);
        r.on_event(event, now);
        let mut asked = 0;
        for ms in (1..=10_000u64).step_by(10) {
            if r.on_event(KeyframeEvent::Loss { media_ssrc: SSRC }, at(ms))
                .is_some()
            {
                asked += 1;
            }
            for _ in r.on_timer(at(ms)) {
                asked += 1;
            }
        }
        assert!(
            asked <= 11,
            "at most one per second and one extra at start: {asked}"
        );
        assert!(asked >= 10, "{asked}");
    }

    #[test]
    fn an_unanswered_request_repeats_at_the_spacing_until_a_keyframe() {
        let mut r = KeyframeRequester::new(policy());
        let (event, now) = picture(false, 0);
        assert_eq!(
            r.on_event(event, now).unwrap().reason,
            RequestReason::NoKeyframeYet
        );
        assert!(r.on_timer(at(999)).next().is_none());
        let repeats: Vec<_> = r.on_timer(at(1000)).collect();
        assert_eq!(repeats.len(), 1);
        assert_eq!(repeats[0].reason, RequestReason::Unanswered);
        let (event, now) = picture(false, 1100);
        assert!(
            r.on_event(event, now).is_none(),
            "a picture does not reset the spacing"
        );
        let repeats: Vec<_> = r.on_timer(at(2000)).collect();
        assert_eq!(repeats.len(), 1);
        assert_eq!(repeats[0].reason, RequestReason::Unanswered);
        let (event, now) = picture(true, 2100);
        assert!(r.on_event(event, now).is_none());
        assert!(r.on_timer(at(3100)).next().is_none(), "answered");
        let requests: Vec<_> = r.on_timer(at(4100)).collect();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].reason, RequestReason::Interval);
    }

    #[test]
    fn no_repeat_when_the_policy_does_not_repeat() {
        let mut r = KeyframeRequester::new(
            RequestPolicy::with_minimum_spacing(SEC).with_segment_target(Some(2 * SEC)),
        );
        let (event, now) = picture(false, 0);
        let request = r.on_event(event, now).unwrap();
        assert_eq!(request.reason, RequestReason::NoKeyframeYet);
        assert!(r.on_timer(at(900)).next().is_none());
        let requests: Vec<_> = r.on_timer(at(2000)).collect();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].reason, RequestReason::Interval);
        assert!(r.on_timer(at(2500)).next().is_none());
    }

    #[test]
    fn no_keyframe_for_the_segment_target_asks_even_after_a_keyed_stretch() {
        let mut r = KeyframeRequester::new(
            RequestPolicy::with_minimum_spacing(SEC).with_segment_target(Some(2 * SEC)),
        );
        let (event, now) = picture(true, 100);
        r.on_event(event, now);
        for ms in (200..=1800).step_by(200) {
            let (event, now) = picture(false, ms);
            assert!(r.on_event(event, now).is_none(), "{ms}");
        }
        assert_eq!(r.next_deadline(), Some(at(2100)));
        let requests: Vec<_> = r.on_timer(at(2100)).collect();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].reason, RequestReason::Interval);
        // The answer is not in yet: the spacing holds the next request back.
        let requests: Vec<_> = r.on_timer(at(3100)).collect();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].reason, RequestReason::Interval);
    }

    #[test]
    fn the_deadline_predicts_the_next_request() {
        let mut r = KeyframeRequester::new(policy());
        assert_eq!(r.next_deadline(), None);
        let (event, now) = picture(true, 100);
        r.on_event(event, now);
        assert_eq!(r.next_deadline(), Some(at(2100)));
        let (event, now) = picture(false, 200);
        assert!(r.on_event(event, now).is_none());
        let loss = r
            .on_event(KeyframeEvent::Loss { media_ssrc: SSRC }, at(300))
            .unwrap();
        assert_eq!(loss.reason, RequestReason::Loss);
        assert_eq!(r.next_deadline(), Some(at(1300)));
        let mut hits = 0;
        let mut ms = 300;
        while ms <= 10_000 {
            let deadline = r.next_deadline().unwrap();
            ms = deadline.as_millis();
            hits += r.on_timer(deadline).count();
            if hits == 3 {
                break;
            }
        }
        assert!(hits >= 2);
    }

    #[test]
    fn each_video_track_is_asked_on_its_own() {
        let other = Ssrc::new(0x5678);
        let mut r = KeyframeRequester::new(policy());
        let (event, now) = picture(true, 100);
        r.on_event(event, now);
        let request = r
            .on_event(KeyframeEvent::Loss { media_ssrc: other }, at(400))
            .unwrap();
        assert_eq!(request.media_ssrc, other);
        assert_eq!(request.reason, RequestReason::Loss);
        let (event, now) = picture(true, 500);
        assert!(r.on_event(event, now).is_none());
        let request = r
            .on_event(KeyframeEvent::Loss { media_ssrc: SSRC }, at(600))
            .unwrap();
        assert_eq!(request.media_ssrc, SSRC);
        let ssrcs: Vec<_> = r.media_ssrcs().collect();
        assert_eq!(ssrcs, [SSRC, other]);
    }

    #[test]
    fn a_track_known_first_asks_at_its_first_picture() {
        let mut r = KeyframeRequester::new(policy());
        assert!(
            r.on_event(KeyframeEvent::TrackKnown { media_ssrc: SSRC }, at(0))
                .is_none()
        );
        assert_eq!(r.media_ssrcs().collect::<Vec<_>>(), [SSRC]);
        let (event, now) = picture(false, 50);
        assert_eq!(
            r.on_event(event, now).unwrap().reason,
            RequestReason::NoKeyframeYet
        );
        let _ = MS;
    }

    #[test]
    fn a_track_that_changes_its_ssrc_keeps_one_state_and_its_spacing() {
        let mut requester = KeyframeRequester::new(
            RequestPolicy::with_minimum_spacing(SEC).with_repeat_while_unanswered(true),
        );
        let picture = |ssrc: u32| KeyframeEvent::Picture {
            media_ssrc: Ssrc::new(ssrc),
            is_keyframe: false,
        };
        assert!(requester.on_event(picture(0), at(0)).is_some());
        for ssrc in 1..500u32 {
            requester.change_ssrc(Ssrc::new(ssrc - 1), Ssrc::new(ssrc));
            assert_eq!(requester.on_event(picture(ssrc), at(u64::from(ssrc))), None);
        }
        assert_eq!(requester.media_ssrcs().count(), 1);
        let asked: Vec<u32> = requester
            .on_timer(at(1000))
            .map(|request| request.media_ssrc.get())
            .collect();
        assert_eq!(asked, [499], "only the SSRC in use is asked");
    }
}
