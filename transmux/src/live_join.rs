//! Live-join helper: find the first usable random-access point of a video
//! stream joined mid-flight and flag the pictures that cannot be decoded
//! (issue #1162, R4).
//!
//! A player that tunes into a broadcast starts at an arbitrary sample.
//! [`LiveJoin`] is fed the track's samples in **decode order** and answers one
//! [`JoinDecision`] per sample: keep it, or drop it and why. It is sans-IO and
//! allocation-free after construction.
//!
//! # Random-access points ([`RapKind`])
//!
//! Which NAL types and SEI signals open one is
//! [`rap_kind_of_access_unit`]'s
//! classification (the bitstream crate owns those parsers); this helper only
//! decides what to do with the answer:
//!
//! - **IDR** ([`RapKind::Idr`]) is self-contained.
//! - **H.264 recovery point** ([`RapKind::RecoveryPoint`]) is the open-GOP
//!   random access point broadcast streams use instead; decoding from it "may
//!   contain references to pictures not available in the decoded picture
//!   buffer", and output is "correct or approximately correct" only from the
//!   recovery point in output order — so it is **not necessarily
//!   self-contained**. An SPS plus an I slice without either signal is the
//!   pragmatic fallback ([`RapKind::SpsIntra`]).
//! - **H.265 BLA / CRA** ([`RapKind::Bla`], [`RapKind::Cra`]): the first
//!   picture of a join has `NoRaslOutputFlag` = 1, so the RASL pictures that
//!   follow "can be non-correctly-decodable, as the RASL picture can contain
//!   references to pictures that are not present in the bitstream" and are
//!   dropped; RADL pictures reference only the IRAP and are kept. Reserved
//!   IRAP types are not random-access points (decoders ignore them).
//! - **H.266**: IDR and CRA; leading pictures are detected by presentation
//!   time only (no VVC spec transcription for RASL here).
//!
//! # Leading pictures
//!
//! After the join point a run of *leading* pictures can follow in decode order
//! that precede the random-access point in output order (open GOP B pictures).
//! They reference pictures from before the join. They are dropped:
//! H.265 by NAL type (RASL) through
//! [`is_leading_picture`], every other
//! codec by `pts < pts of the join point`. The run ends at the first sample
//! that is not leading, after which every sample is kept.
//!
//! # Asking for the next random-access point
//!
//! Joining at a non-self-contained point can still produce garbage (a
//! recovery point whose recovery distance has not elapsed, a CRA whose RASL the
//! decoder mishandles). Two controls:
//!
//! - [`JoinPolicy::SelfContainedOnly`] — accept only IDR/IRAP points; a recovery
//!   point or SPS+I fallback is reported as [`DropReason::NotSelfContained`].
//!   Set it up front or switch later with [`LiveJoin::set_policy`].
//! - [`LiveJoin::rejoin`] — forget the current join and wait for the next
//!   acceptable point. Call it when the decoder reports a failure after the join
//!   or on [`DemuxEvent::Discontinuity`](crate::DemuxEvent::Discontinuity)
//!   (timestamps and references no longer continue), typically together with
//!   `set_policy(JoinPolicy::SelfContainedOnly)` to escalate.

use crate::ir::{CodecConfig, Sample};
use broadcast_bitstream::RapKind;
use broadcast_bitstream::annexb::{iter_length_prefixed_nals_with, normalise_nal_length_size};
use broadcast_bitstream::nal::{NalCodec, is_leading_picture, rap_kind_of_access_unit};

/// The canonical NAL length-prefix width the NAL helpers read.
const CANONICAL_LENGTH_SIZE: usize = 4;

/// Which random-access points [`LiveJoin`] accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum JoinPolicy {
    /// Join at the first random-access point of any kind (fastest start).
    #[default]
    AnyRap,
    /// Join only at a self-contained point ([`RapKind::is_self_contained`]).
    SelfContainedOnly,
}

impl JoinPolicy {
    /// The short label.
    pub fn name(&self) -> &'static str {
        match self {
            JoinPolicy::AnyRap => "any RAP",
            JoinPolicy::SelfContainedOnly => "self-contained only",
        }
    }
}

broadcast_core::impl_spec_display!(JoinPolicy);

/// Why [`LiveJoin`] dropped a sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DropReason {
    /// Decoded before any acceptable random-access point.
    BeforeRandomAccessPoint,
    /// A random-access point that [`JoinPolicy::SelfContainedOnly`] rejected.
    NotSelfContained,
    /// A leading picture of the join point: it precedes the join point in
    /// output order and references pictures from before the join.
    LeadingPicture,
}

impl DropReason {
    /// The short label.
    pub fn name(&self) -> &'static str {
        match self {
            DropReason::BeforeRandomAccessPoint => "before random-access point",
            DropReason::NotSelfContained => "not self-contained",
            DropReason::LeadingPicture => "leading picture",
        }
    }
}

broadcast_core::impl_spec_display!(DropReason);

/// What to do with one sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum JoinDecision {
    /// Drop the sample: it cannot be decoded (or was rejected by the policy).
    Drop(DropReason),
    /// This sample is the join point; keep it and start decoding here.
    JoinPoint(RapKind),
    /// Keep the sample (it follows the join point).
    Keep,
}

impl JoinDecision {
    /// Whether the sample should be passed on to the decoder.
    pub fn is_keep(&self) -> bool {
        !matches!(self, JoinDecision::Drop(_))
    }
}

/// Where the join state machine is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum JoinState {
    /// Waiting for an acceptable random-access point.
    Waiting,
    /// Joined at a random-access point.
    Joined {
        /// The kind of the join point.
        kind: RapKind,
        /// Presentation timestamp of the join point (track timescale), if it
        /// had one.
        pts: Option<i64>,
        /// Whether the leading-picture run after the join point is still open.
        in_leading_run: bool,
    },
}

/// Live-join state machine for one video track; see the [module docs](self).
#[derive(Debug, Clone)]
pub struct LiveJoin {
    codec: NalCodec,
    length_size: usize,
    policy: JoinPolicy,
    state: JoinState,
}

impl LiveJoin {
    /// A join helper for `codec` samples whose NAL length prefix is
    /// `length_size` bytes (1, 2 or 4; the demuxers emit 4).
    pub fn new(codec: NalCodec, length_size: usize) -> Self {
        Self {
            codec,
            length_size,
            policy: JoinPolicy::default(),
            state: JoinState::Waiting,
        }
    }

    /// A join helper for a track's config; `None` unless it is AVC, HEVC or VVC.
    pub fn for_config(config: &CodecConfig) -> Option<Self> {
        let (codec, minus_one) = match config {
            CodecConfig::Avc { config, .. } => (NalCodec::Avc, config.config.length_size_minus_one),
            CodecConfig::Hevc { config, .. } => {
                (NalCodec::Hevc, config.config.length_size_minus_one)
            }
            CodecConfig::Vvc { config, .. } => (NalCodec::Vvc, config.config.length_size_minus_one),
            _ => return None,
        };
        Some(Self::new(codec, usize::from(minus_one) + 1))
    }

    /// Change which random-access points are accepted from the next sample on
    /// (the one way to set it, up front or later). Does not undo a join
    /// already made; combine with [`LiveJoin::rejoin`].
    pub fn set_policy(&mut self, policy: JoinPolicy) {
        self.policy = policy;
    }

    /// The current policy.
    pub fn policy(&self) -> JoinPolicy {
        self.policy
    }

    /// The current state.
    pub fn state(&self) -> JoinState {
        self.state
    }

    /// Forget the current join and wait for the next acceptable
    /// random-access point (the "ask for the next RAP" request).
    pub fn rejoin(&mut self) {
        self.state = JoinState::Waiting;
    }

    /// Decide one sample. Samples must be fed in decode order.
    pub fn push(&mut self, sample: &Sample) -> JoinDecision {
        if sample.protection.is_some()
            && !sample
                .readable_nals(self.length_size)
                .is_some_and(|readable| readable.complete)
        {
            return self.push_protected(sample);
        }
        let Some(au) = self.canonical(&sample.data) else {
            // A malformed access unit is never a random-access point and
            // cannot be proven decodable.
            return match self.state {
                JoinState::Waiting => JoinDecision::Drop(DropReason::BeforeRandomAccessPoint),
                JoinState::Joined { .. } => JoinDecision::Keep,
            };
        };
        match self.state {
            JoinState::Waiting => match rap_kind_of_access_unit(self.codec, &au) {
                None => JoinDecision::Drop(DropReason::BeforeRandomAccessPoint),
                Some(kind)
                    if self.policy == JoinPolicy::SelfContainedOnly
                        && !kind.is_self_contained() =>
                {
                    JoinDecision::Drop(DropReason::NotSelfContained)
                }
                Some(kind) => {
                    self.state = JoinState::Joined {
                        kind,
                        pts: sample.timing.and_then(|t| t.pts()),
                        in_leading_run: true,
                    };
                    JoinDecision::JoinPoint(kind)
                }
            },
            JoinState::Joined {
                kind,
                pts,
                in_leading_run: true,
            } => {
                if is_leading_picture(self.codec, &au, sample.timing.and_then(|t| t.pts()), pts) {
                    JoinDecision::Drop(DropReason::LeadingPicture)
                } else {
                    self.state = JoinState::Joined {
                        kind,
                        pts,
                        in_leading_run: false,
                    };
                    JoinDecision::Keep
                }
            }
            JoinState::Joined { .. } => JoinDecision::Keep,
        }
    }

    /// A sample whose slice headers or SEI are partly ciphertext: no recovery
    /// point, I slice or leading picture is read from it. It joins only where
    /// its readable NAL headers (or, when they are not readable, the
    /// container's sync-sample statement) say IDR, and once joined every
    /// sample is kept.
    fn push_protected(&mut self, sample: &Sample) -> JoinDecision {
        match self.state {
            JoinState::Waiting if sample.opens_idr(self.codec, self.length_size) => {
                self.state = JoinState::Joined {
                    kind: RapKind::Idr,
                    pts: sample.timing.and_then(|t| t.pts()),
                    in_leading_run: false,
                };
                JoinDecision::JoinPoint(RapKind::Idr)
            }
            JoinState::Waiting => JoinDecision::Drop(DropReason::BeforeRandomAccessPoint),
            JoinState::Joined { .. } => JoinDecision::Keep,
        }
    }

    /// The sample in canonical 4-byte-prefixed form, or `None` if malformed.
    fn canonical<'a>(&self, data: &'a [u8]) -> Option<alloc::borrow::Cow<'a, [u8]>> {
        if self.length_size == CANONICAL_LENGTH_SIZE {
            iter_length_prefixed_nals_with(data, CANONICAL_LENGTH_SIZE).ok()?;
            Some(alloc::borrow::Cow::Borrowed(data))
        } else {
            normalise_nal_length_size(data, self.length_size).ok()
        }
    }
}

/// The sync-sample gate of an output joined mid-flight: nothing is admitted
/// until the first sync sample of a video track, so the output opens on a
/// random-access point; a selection with no video track admits everything.
///
/// One gate over a whole multiplex holds every track back until the first
/// video sync sample (audio does not run ahead of video); one gate per track
/// starts each video track on its own sync sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncGate {
    awaiting: bool,
}

impl SyncGate {
    /// A gate that waits for a video sync sample when `has_video`, and is
    /// open otherwise.
    #[must_use]
    pub const fn new(has_video: bool) -> Self {
        Self {
            awaiting: has_video,
        }
    }

    /// Whether the gate still waits for a video sync sample.
    #[must_use]
    pub const fn is_awaiting(&self) -> bool {
        self.awaiting
    }

    /// Whether a sample of a `video` track with sync flag `sync` passes: the
    /// first video sync sample opens the gate and passes; every sample
    /// before it does not.
    pub fn admit(&mut self, video: bool, sync: bool) -> bool {
        if self.awaiting && video && sync {
            self.awaiting = false;
        }
        !self.awaiting
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use broadcast_bitstream::AvcRecoveryPoint;

    /// Length-prefix (`size` bytes) a list of NAL units into one sample.
    fn au(size: usize, nals: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        for n in nals {
            let len = (n.len() as u32).to_be_bytes();
            out.extend_from_slice(&len[4 - size..]);
            out.extend_from_slice(n);
        }
        out
    }

    fn sample(data: Vec<u8>, pts: i64) -> Sample {
        Sample::new(data, Some(pts), Some(pts), None, false).expect("valid timing")
    }

    // ── H.264 ──────────────────────────────────────────────────────────
    const SPS: [u8; 4] = [0x67, 66, 0, 30];
    /// I slice: first_mb ue(0)=1, slice_type ue(7)=0001000, then filler.
    const I_SLICE: [u8; 3] = [0x61, 0b1000_1000, 0x80];
    /// P slice: first_mb ue(0)=1, slice_type ue(5)=00110.
    const P_SLICE: [u8; 3] = [0x41, 0b1001_1000, 0x80];
    const IDR_SLICE: [u8; 3] = [0x65, 0b1000_1000, 0x80];

    /// SEI NAL with a recovery_point: ue(cnt), exact_match, broken_link, 2 bits.
    fn recovery_sei(cnt_ue_bits: &[bool], exact: bool, broken: bool) -> Vec<u8> {
        let mut bits: Vec<bool> = cnt_ue_bits.to_vec();
        bits.push(exact);
        bits.push(broken);
        bits.extend([false, false]); // changing_slice_group_idc
        let mut payload = vec![0u8; bits.len().div_ceil(8)];
        for (i, b) in bits.iter().enumerate() {
            if *b {
                payload[i / 8] |= 0x80 >> (i % 8);
            }
        }
        let mut nal = vec![0x06, 6, payload.len() as u8];
        nal.extend(payload);
        nal.push(0x80);
        nal
    }

    #[test]
    fn avc_drops_until_idr_and_keeps_everything_after() {
        let mut j = LiveJoin::new(NalCodec::Avc, 4);
        let p = sample(au(4, &[P_SLICE.to_vec()]), 10);
        assert_eq!(
            j.push(&p),
            JoinDecision::Drop(DropReason::BeforeRandomAccessPoint)
        );
        // An SPS alone (no I slice) is not a random-access point.
        let sps_p = sample(au(4, &[SPS.to_vec(), P_SLICE.to_vec()]), 11);
        assert_eq!(
            j.push(&sps_p),
            JoinDecision::Drop(DropReason::BeforeRandomAccessPoint)
        );
        let idr = sample(au(4, &[SPS.to_vec(), IDR_SLICE.to_vec()]), 12);
        assert_eq!(j.push(&idr), JoinDecision::JoinPoint(RapKind::Idr));
        // `p` (pts 10) precedes the IDR (pts 12) in output order: leading.
        assert_eq!(j.push(&p), JoinDecision::Drop(DropReason::LeadingPicture));
        let later = sample(au(4, &[P_SLICE.to_vec()]), 13);
        assert_eq!(j.push(&later), JoinDecision::Keep);
        assert_eq!(
            j.state(),
            JoinState::Joined {
                kind: RapKind::Idr,
                pts: Some(12),
                in_leading_run: false
            }
        );
    }

    #[test]
    fn avc_recovery_point_fields_and_leading_pictures() {
        // ue(3) = 00100, exact_match 1, broken_link 0.
        let sei = recovery_sei(&[false, false, true, false, false], true, false);
        let rp = sample(au(4, &[sei, I_SLICE.to_vec()]), 100);
        let mut j = LiveJoin::new(NalCodec::Avc, 4);
        let kind = RapKind::RecoveryPoint(AvcRecoveryPoint::new(3, true, false));
        assert_eq!(j.push(&rp), JoinDecision::JoinPoint(kind));
        assert!(!kind.is_self_contained());
        // Two B pictures that precede the join point in output order.
        for pts in [96, 98] {
            assert_eq!(
                j.push(&sample(au(4, &[P_SLICE.to_vec()]), pts)),
                JoinDecision::Drop(DropReason::LeadingPicture)
            );
        }
        assert_eq!(
            j.push(&sample(au(4, &[P_SLICE.to_vec()]), 104)),
            JoinDecision::Keep
        );
        // The run is closed: a later lower pts (e.g. a B picture of the next
        // GOP's reordering) is kept, never mistaken for a leading picture.
        assert_eq!(
            j.push(&sample(au(4, &[P_SLICE.to_vec()]), 50)),
            JoinDecision::Keep
        );
    }

    #[test]
    fn sps_plus_intra_without_sei_is_the_fallback_kind() {
        let mut j = LiveJoin::new(NalCodec::Avc, 4);
        let s = sample(au(4, &[SPS.to_vec(), I_SLICE.to_vec()]), 5);
        assert_eq!(j.push(&s), JoinDecision::JoinPoint(RapKind::SpsIntra));
    }

    #[test]
    fn self_contained_policy_waits_for_idr_and_rejoin_asks_for_the_next_rap() {
        let sei = recovery_sei(&[true], true, false); // recovery_frame_cnt 0
        let rp = |pts| sample(au(4, &[sei.clone(), I_SLICE.to_vec()]), pts);
        let idr = |pts| sample(au(4, &[IDR_SLICE.to_vec()]), pts);
        let p = |pts| sample(au(4, &[P_SLICE.to_vec()]), pts);

        let mut j = LiveJoin::new(NalCodec::Avc, 4);
        j.set_policy(JoinPolicy::SelfContainedOnly);
        assert_eq!(
            j.push(&rp(1)),
            JoinDecision::Drop(DropReason::NotSelfContained)
        );
        assert_eq!(
            j.push(&p(2)),
            JoinDecision::Drop(DropReason::BeforeRandomAccessPoint)
        );
        assert_eq!(j.push(&idr(3)), JoinDecision::JoinPoint(RapKind::Idr));

        // The consumer asks for the next RAP: state resets, everything up to
        // the next acceptable point is dropped again.
        j.rejoin();
        assert_eq!(j.state(), JoinState::Waiting);
        assert_eq!(
            j.push(&p(4)),
            JoinDecision::Drop(DropReason::BeforeRandomAccessPoint)
        );
        // Relax the policy and the recovery point is acceptable.
        j.set_policy(JoinPolicy::AnyRap);
        assert!(matches!(
            j.push(&rp(5)),
            JoinDecision::JoinPoint(RapKind::RecoveryPoint(_))
        ));
    }

    #[test]
    fn two_byte_length_prefix_and_malformed_samples() {
        let mut j = LiveJoin::new(NalCodec::Avc, 2);
        let idr = sample(au(2, &[SPS.to_vec(), IDR_SLICE.to_vec()]), 1);
        assert_eq!(j.push(&idr), JoinDecision::JoinPoint(RapKind::Idr));
        // A length running past the end is never a RAP while waiting.
        let mut j = LiveJoin::new(NalCodec::Avc, 4);
        let bad = sample(vec![0, 0, 0xFF, 0xFF, 0x65, 1], 1);
        assert_eq!(
            j.push(&bad),
            JoinDecision::Drop(DropReason::BeforeRandomAccessPoint)
        );
        assert_eq!(j.state(), JoinState::Waiting);
    }

    // ── H.265 / H.266 ──────────────────────────────────────────────────
    fn hevc(nal_type: u8) -> Vec<u8> {
        vec![nal_type << 1, 0x01, 0xAF]
    }

    #[test]
    fn hevc_cra_join_drops_rasl_keeps_radl_and_trailing() {
        let mut j = LiveJoin::new(NalCodec::Hevc, 4);
        // Leading RASL before any RAP: dropped as before-RAP.
        assert_eq!(
            j.push(&sample(au(4, &[hevc(9)]), 90)),
            JoinDecision::Drop(DropReason::BeforeRandomAccessPoint)
        );
        assert_eq!(
            j.push(&sample(au(4, &[hevc(21)]), 100)),
            JoinDecision::JoinPoint(RapKind::Cra)
        );
        // RASL_N, RASL_R dropped (even though pts alone would not say so for
        // the second); RADL_R kept — it references only the IRAP.
        assert_eq!(
            j.push(&sample(au(4, &[hevc(8)]), 96)),
            JoinDecision::Drop(DropReason::LeadingPicture)
        );
        assert_eq!(
            j.push(&sample(au(4, &[hevc(9)]), 140)),
            JoinDecision::Drop(DropReason::LeadingPicture)
        );
        assert_eq!(j.push(&sample(au(4, &[hevc(7)]), 98)), JoinDecision::Keep);
        // First trailing picture ends the leading run: a later CRA's RASL
        // (NoRaslOutputFlag 0) is decodable and kept.
        assert_eq!(j.push(&sample(au(4, &[hevc(1)]), 104)), JoinDecision::Keep);
        assert_eq!(j.push(&sample(au(4, &[hevc(9)]), 99)), JoinDecision::Keep);
    }

    #[test]
    fn hevc_irap_kinds_and_reserved_types() {
        for (t, want) in [
            (19, Some(RapKind::Idr)),
            (20, Some(RapKind::Idr)),
            (16, Some(RapKind::Bla)),
            (17, Some(RapKind::Bla)),
            (18, Some(RapKind::Bla)),
            (21, Some(RapKind::Cra)),
            (22, None),
            (23, None),
            (1, None),
            (6, None),
        ] {
            let a = au(4, &[hevc(t)]);
            assert_eq!(
                rap_kind_of_access_unit(NalCodec::Hevc, &a),
                want,
                "type {t}"
            );
        }
    }

    #[test]
    fn vvc_uses_pts_for_leading_pictures() {
        let vvc = |t: u8| vec![0x00, t << 3, 0x01];
        let mut j = LiveJoin::new(NalCodec::Vvc, 4);
        assert_eq!(
            j.push(&sample(au(4, &[vvc(9)]), 50)),
            JoinDecision::JoinPoint(RapKind::Cra)
        );
        assert_eq!(
            j.push(&sample(au(4, &[vvc(1)]), 40)),
            JoinDecision::Drop(DropReason::LeadingPicture)
        );
        assert_eq!(j.push(&sample(au(4, &[vvc(1)]), 60)), JoinDecision::Keep);
    }

    #[test]
    fn a_fully_protected_sample_joins_on_the_container_flag_never_on_ciphertext() {
        let protection = alloc::sync::Arc::new(crate::ir::SampleProtection {
            iv: bytes::Bytes::new(),
            subsamples: Vec::new(),
            key_group: None,
            keyed_entry: None,
        });
        let mut idr_looking = sample(au(4, &[IDR_SLICE.to_vec()]), 0);
        idr_looking.protection = Some(protection.clone());
        idr_looking.flags = crate::ir::SampleFlags::new(false);
        let mut join = LiveJoin::new(NalCodec::Avc, 4);
        assert_eq!(
            join.push(&idr_looking),
            JoinDecision::Drop(DropReason::BeforeRandomAccessPoint)
        );
        let mut sync = sample(au(4, &[P_SLICE.to_vec()]), 1);
        sync.protection = Some(protection);
        sync.flags = crate::ir::SampleFlags::new(true);
        assert_eq!(join.push(&sync), JoinDecision::JoinPoint(RapKind::Idr));
        assert_eq!(join.push(&sync), JoinDecision::Keep);
    }

    #[test]
    fn labels() {
        assert_eq!(RapKind::Idr.to_string(), "IDR");
        assert_eq!(DropReason::LeadingPicture.to_string(), "leading picture");
        assert_eq!(
            JoinPolicy::SelfContainedOnly.to_string(),
            "self-contained only"
        );
    }
}
