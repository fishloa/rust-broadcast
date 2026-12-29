//! RTP de/packetisation + SDP — RFC 3550 / RFC 6184 / RFC 3640 / RFC 4566.
//!
//! The RTP spoke of the any-to-any container hub: it packetises a live sample
//! stream into RTP packets ([`RtpPacketiserStage`] : [`Stage`]) and, through
//! [`crate::rtp_stream::RtpStreamDepacketiser`], depacketises RTP packets back
//! to the IR, for H.264/AVC video and AAC (`AAC-hbr`) audio, plus SDP
//! (`m=`/`a=rtpmap`/`a=fmtp`) generation ([`sdp_media`]).
//!
//! # Wire formats
//!
//! - **RTP fixed header** (RFC 3550 §5.1, 12 bytes): `V=2 P=0 X=0 CC=0`, the
//!   marker bit on the last packet of an access unit, a dynamic payload type
//!   (96+), monotonic 16-bit sequence numbers, a media-clock 32-bit timestamp
//!   (H.264 → 90 kHz; AAC → the sample rate) and a fixed SSRC.
//! - **The timestamp is the presentation time, not the decode time**
//!   (RFC 6184 §5.1 sets the RTP timestamp to the sampling instant of the
//!   content; receivers should use it to synchronize the display process). So [`RtpPacketiserStage`] stamps each access unit with
//!   the sample's **`pts`**, and the depacketisers read it back into `pts` —
//!   a stream with B-frame reordering must not be presented in decode order at
//!   the wrong instants. RTP carries no second timestamp, so a decode time is
//!   not recoverable from the wire: the streaming depacketiser keeps the
//!   documented low-delay model (`dts == pts`) and reports it through
//!   [`crate::rtp_stream::RtpLossEvent::NonMonotonicTimestamp`].
//! - **H.264** (RFC 6184): single-NAL packets (NAL type 1–23), STAP-A
//!   (type 24) aggregation for the SPS+PPS parameter sets, and FU-A (type 28)
//!   fragmentation of any NAL larger than the MTU. Video IR samples are 4-byte
//!   length-prefixed NALs ([`broadcast_bitstream::annexb`]); the length prefixes are stripped
//!   on packetise and re-added on depacketise.
//! - **AAC** (RFC 3640, `AAC-hbr`): an AU-headers-length (16-bit, in bits)
//!   prefix + one 2-byte AU-header (`sizeLength=13; indexLength=3`) + the raw
//!   access unit.
//! - **SDP** (RFC 4566 + `fmtp`; the media section is a
//!   `broadcast_common::sdp::SdpMedia`, so [`sdp_media`] is `std`-only): `sprop-parameter-sets` carries base64
//!   SPS,PPS for video; `config` carries the hex AudioSpecificConfig for audio.
//! - **KLV** (RFC 6597, `smpte336m`): a SMPTE ST 336 KLV unit carried directly
//!   after the fixed header — no payload header — fragmented across sequential
//!   packets sharing one timestamp, marker on the last ([`packetise_klv`] /
//!   [`depacketise_klv`]).
//!
//! See `private/specs-verified/mpeg/transmux/rtp/rtp-payload-formats.md` for the full transcription.
//!
//! The packetiser stage holds only per-track sequence/timestamp state and one
//! access unit's packets; each packet leaves as one [`MuxOutput::Bytes`], the
//! whole RTP datagram. The depacketise side
//! ([`crate::rtp_stream::RtpStreamDepacketiser`]) reassembles fragments by
//! concatenation and may reasonably copy (issue #777).
//!
//! # Timeline discontinuity
//!
//! A [`MuxInput::Discontinuity`] is expressed, never dropped. RTP carries no
//! container-level discontinuity marker: the sequence numbers keep counting
//! (RFC 3550 §5.1 requires a monotonic increment, not a reset), and the
//! timestamp reports the jump as given — the sender's media clock may step and
//! RFC 3550 §5.1 leaves the increment between access units unconstrained. The
//! marker bit keeps its payload-format meaning throughout: RFC 3640 §3.1 and
//! RFC 6184 §5.1 both make it "last packet of the access unit", so a break
//! adds none. RFC 3551 §4.1's generic "first packet of a talkspurt" meaning
//! does not apply to either payload format.
//!
//! This module does **not** validate sequence-number continuity —
//! [`crate::rtp_stream`]'s stateful
//! [`crate::rtp_stream::RtpStreamDepacketiser`] does that (loss/
//! reorder detection, issue #779); see its module docs and
//! `private/specs-verified/mpeg/transmux/rtp/rtp-sequence-validation.md`.
//!
//! `no_std` + `alloc`.

#[cfg(feature = "rtp")]
use alloc::collections::VecDeque;
#[cfg(feature = "std")]
use alloc::format;
use alloc::vec::Vec;
use broadcast_core::error::InvalidValue;

#[cfg(feature = "std")]
use broadcast_common::sdp::{SdpMedia, SdpMediaType};
#[cfg(feature = "rtp")]
use broadcast_core::stage::{self, Stage};
use broadcast_core::timescale::{Rounding, Timescale, rescale_u64};
#[cfg(feature = "rtp")]
use broadcast_core::{Parse, Serialize};
#[cfg(feature = "rtp")]
use bytes::Bytes;
#[cfg(feature = "rtp")]
use rtp_packet::RtpPacket as RtpPacketWire;
#[cfg(feature = "rtp")]
use rtp_packet::payload::boundary::UnitHead;
#[cfg(all(feature = "std", feature = "rtp"))]
use rtp_packet::payload::mp2t::MAX_PAYLOAD;
#[cfg(feature = "rtp")]
use rtp_packet::payload::{aac, h264, klv};

use crate::error::{Error, Result};
#[cfg(feature = "rtp")]
use crate::ir::Sample;
#[cfg(any(feature = "std", feature = "rtp"))]
use crate::ir::TrackSpec;
#[cfg(feature = "rtp")]
use crate::mux_stage::{MuxInput, MuxOutput};
#[cfg(any(feature = "std", feature = "rtp"))]
use crate::pipeline::CodecConfig;
#[cfg(feature = "rtp")]
use broadcast_bitstream::annexb::NAL_LENGTH_SIZE;

// ---------------------------------------------------------------------------
// Named constants (no magic numbers — RFC 3550 §5.1 / RFC 6184 / RFC 3640)
// ---------------------------------------------------------------------------

/// RTP fixed-header length in bytes (no CSRC, no extension) — re-exported
/// from `rtp_packet` (RFC 3550 §5.1) so every existing `RTP_HEADER_LEN` use
/// site below keeps working unchanged. The fixed-header codec itself now
/// lives in the spec-complete `rtp-packet` crate (padding/CSRC/header
/// extension); transmux only ever emits/expects the simple `P=0 X=0 CC=0`
/// case, so this migration is internal-only (issue #646).
#[cfg(feature = "rtp")]
const RTP_HEADER_LEN: usize = rtp_packet::FIXED_HEADER_LEN;
/// Payload-type mask applied before handing a payload type to `rtp_packet`
/// (RFC 3550 §5.1, low 7 bits) — matches the masking this crate has always
/// applied here; transmux's dynamic payload types never legitimately exceed
/// 127, so this is defensive parity with the prior implementation.
#[cfg(feature = "rtp")]
const RTP_PT_MASK: u8 = 0x7F;

/// Default dynamic payload type for the H.264 video stream.
pub const DEFAULT_VIDEO_PT: u8 = 96;
/// Default dynamic payload type for the AAC audio stream.
pub const DEFAULT_AUDIO_PT: u8 = 97;
/// First payload type of the dynamic range (RFC 3551 §6).
#[cfg(feature = "rtp")]
const DYNAMIC_PT_MIN: u8 = 96;
/// Last payload type of the dynamic range (RFC 3551 §6).
#[cfg(feature = "rtp")]
const DYNAMIC_PT_MAX: u8 = 127;
/// Default video RTP clock rate (RFC 6184 — H.264 is carried at 90 kHz).
pub const VIDEO_CLOCK_RATE: u32 = 90_000;
/// [`VIDEO_CLOCK_RATE`] as a [`Timescale`], for the IR timescale of a 90 kHz track.
pub const VIDEO_CLOCK_TIMESCALE: Timescale = broadcast_core::timescale!(VIDEO_CLOCK_RATE);
/// Default audio RTP clock rate when the
/// caller does not supply the stream's own (RFC 3551 §4.5 lists 48000 as a
/// registered audio clock rate; the negotiated rate belongs in the SDP's
/// `a=rtpmap`, RFC 3640 §4.1 for `mpeg4-generic`).
pub const DEFAULT_AAC_CLOCK_RATE: u32 = 48_000;

/// Default dynamic payload type for a KLV metadata stream (RFC 6597).
pub const DEFAULT_KLV_PT: u8 = 98;

#[cfg(feature = "rtp")]
const DEFAULT_SSRC: u32 = 0x1234_5678;
const PAIR_WINDOW_LEN: usize = 2;

// ---------------------------------------------------------------------------
// RtpMediaKind — which payload format a stream carries
// ---------------------------------------------------------------------------

/// The payload format a single RTP stream carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum RtpMediaKind {
    /// H.264/AVC video (RFC 6184).
    H264,
    /// AAC audio, mode `AAC-hbr` (RFC 3640).
    Aac,
    /// H.265/HEVC video (RFC 7798).
    H265,
}

impl RtpMediaKind {
    /// Spec/SDP media token (`"video"` / `"audio"`).
    pub fn name(&self) -> &'static str {
        match self {
            RtpMediaKind::H264 | RtpMediaKind::H265 => "video",
            RtpMediaKind::Aac => "audio",
        }
    }

    /// Whether this is a video payload format (H.264 or H.265).
    #[must_use]
    pub fn is_video(&self) -> bool {
        matches!(self, RtpMediaKind::H264 | RtpMediaKind::H265)
    }
}

broadcast_core::impl_spec_display!(RtpMediaKind);

// ---------------------------------------------------------------------------
// Output types
// ---------------------------------------------------------------------------

/// One emitted RTP packet: a small, owned fixed header + a payload whose
/// [`Bytes`] is a zero-copy slice of the sample data on the single-NAL and
/// FU-A paths (the common cases). STAP-A aggregation and AAC AU-header
/// audio packets interleave header bytes with payload and are built in a
/// `BytesMut` (which copies); those paths are documented at each call site.
///
/// Callers that need a single contiguous `&[u8]` (e.g. the depacketise
/// path) can call [`RtpPacket::as_contiguous`].
#[cfg(feature = "rtp")]
#[derive(Debug, Clone)]
pub struct RtpPacket {
    /// The RTP fixed header (12 bytes) plus any payload-format headers
    /// (e.g. FU indicator + FU header, AAC AU-headers). Owned, small.
    pub header: Bytes,
    /// The payload. For single-NAL and FU-A packets this is a zero-copy
    /// [`Bytes::slice`] of the original sample data; for STAP-A and
    /// AAC-hbr it is an owned buffer.
    pub payload: Bytes,
}

#[cfg(feature = "rtp")]
impl RtpPacket {
    /// Split a whole RTP datagram into its fixed header (the first 12 bytes,
    /// RFC 3550 §5.1) and the payload that follows, borrowing the buffer.
    /// `None` for a datagram shorter than the fixed header.
    pub fn from_contiguous(datagram: Bytes) -> Option<Self> {
        if datagram.len() < RTP_HEADER_LEN {
            return None;
        }
        let payload = datagram.slice(RTP_HEADER_LEN..);
        Some(Self {
            header: datagram.slice(..RTP_HEADER_LEN),
            payload,
        })
    }

    /// Return a single contiguous [`Bytes`] for this packet: the fixed
    /// header followed by the payload, concatenated. Allocates exactly
    /// `header.len() + payload.len()` bytes.
    pub fn as_contiguous(&self) -> Bytes {
        use bytes::BytesMut;
        let mut buf = BytesMut::with_capacity(self.header.len() + self.payload.len());
        buf.extend_from_slice(&self.header);
        buf.extend_from_slice(&self.payload);
        buf.freeze()
    }
}

// ---------------------------------------------------------------------------
// RtpPacketiserStage — Stage<In = MuxInput, Out = MuxOutput>
// ---------------------------------------------------------------------------

/// Dynamic payload types (RFC 3551 §6) are per-session bindings, so one stage
/// allocates them for every stream it is given, never reusing a type and never
/// handing out one this crate binds to a fixed encoding.
///
/// Two streams sharing one type produce an SDP that describes both as the same
/// encoding — a receiver decodes the second as the first. Before this, a
/// *third* AVC (or AAC) track got `video_pt + 2` because only "has a video
/// track been seen" was tracked, so tracks 2 and 3 collided, and `96 + 2 = 98`
/// additionally collided with [`DEFAULT_KLV_PT`].
#[derive(Debug, Clone)]
#[cfg(feature = "rtp")]
struct PtAllocator {
    /// The next candidate type. Advanced past every allocation, so no value is
    /// ever handed out twice.
    next: u8,
}

/// The per-track packetising state.
#[derive(Debug, Clone)]
#[cfg(feature = "rtp")]
struct RtpTrackState {
    spec: TrackSpec,
    kind: RtpMediaKind,
    pt: u8,
    seq: SeqCounter,
    /// The first sample's presentation time; the emitted RTP timestamp series
    /// starts at 0 for the first access unit regardless of where the source
    /// timeline sits (RFC 3550 §5.1 only constrains the increments).
    first_pts: Option<i64>,
    /// The running sum of preceding durations — the timestamp fallback for a
    /// sample with no `pts`.
    ticks: u64,
}

#[cfg(feature = "rtp")]
impl RtpTrackState {
    /// This sample's RTP timestamp, in `clock`.
    ///
    /// RFC 6184 §5.1 is explicit: the RTP timestamp is the sampling instant of
    /// the content, and receivers synchronize the display process from it.
    /// That is a *presentation* time,
    /// so a reordered stream (B-frames) must stamp each access unit with its
    /// **`pts`**, not its `dts`: stamping the decode time makes a receiver
    /// present in decode order at the wrong instants.
    fn timestamp(&mut self, sample: &Sample, clock: Timescale) -> u32 {
        let pts = match (self.first_pts, sample.timing.and_then(|t| t.pts())) {
            (None, Some(current)) => {
                self.first_pts = Some(current);
                0
            }
            (Some(first), Some(current)) => {
                u64::try_from(current.saturating_sub(first).max(0)).unwrap_or(0)
            }
            _ => self.ticks,
        };
        let duration = sample.timing.and_then(|t| t.duration()).unwrap_or(0);
        self.ticks = self.ticks.saturating_add(u64::from(duration));
        rescale_ts(pts, self.spec.timescale, clock)
    }
}

/// Packetise a live sample stream into RTP packets (RFC 3550), one
/// [`MuxOutput::Bytes`] per packet.
///
/// Per track: AVC → single-NAL / STAP-A (SPS+PPS) / FU-A packets on a 90 kHz
/// clock ([`VIDEO_CLOCK_TIMESCALE`]); AAC → `AAC-hbr` packets on the audio
/// sample-rate clock. All packets of one access unit share a timestamp and the
/// marker bit is set on the last. The stage holds one access unit's packets at
/// a time. A timeline break sets the marker on the first audio packet after it
/// (see the module's "Timeline discontinuity" section).
///
/// [`MuxInput::Track`] announcements assign the session's dynamic payload
/// types; the SDP media section for a track's format is
/// [`sdp_media`], rendered per track because the stage's packet output carries
/// the payload type, not the track.
#[derive(Debug, Clone)]
#[cfg(feature = "rtp")]
pub struct RtpPacketiserStage {
    /// MTU (payload budget): NALs larger than this are fragmented as FU-A.
    pub mtu: usize,
    /// Payload type assigned to the (first) video track.
    pub video_pt: u8,
    /// Payload type assigned to the (first) audio track.
    pub audio_pt: u8,
    /// Fixed SSRC used for every stream (deterministic tests).
    pub ssrc: u32,
    /// Aggregate the video SPS+PPS parameter sets into a leading STAP-A packet.
    pub stap_a_parameter_sets: bool,
    tracks: Vec<RtpTrackState>,
    pts: PtAllocator,
    next_video_pt: Option<u8>,
    next_audio_pt: Option<u8>,
    out: VecDeque<MuxOutput>,
}

#[cfg(feature = "rtp")]
impl RtpPacketiserStage {
    /// Create a packetiser whose payload budget is `mtu` bytes, with the
    /// default payload types and SSRC.
    pub fn new(mtu: usize) -> Self {
        let mut pts = PtAllocator::new(DEFAULT_VIDEO_PT.min(DEFAULT_AUDIO_PT));
        pts.reserve_through(DEFAULT_VIDEO_PT);
        pts.reserve_through(DEFAULT_AUDIO_PT);
        Self {
            mtu,
            video_pt: DEFAULT_VIDEO_PT,
            audio_pt: DEFAULT_AUDIO_PT,
            ssrc: DEFAULT_SSRC,
            stap_a_parameter_sets: true,
            tracks: Vec::new(),
            pts,
            next_video_pt: Some(DEFAULT_VIDEO_PT),
            next_audio_pt: Some(DEFAULT_AUDIO_PT),
            out: VecDeque::new(),
        }
    }

    /// Set the fixed SSRC on a freshly built stage.
    #[must_use]
    pub fn with_ssrc(mut self, ssrc: u32) -> Self {
        self.ssrc = ssrc;
        self
    }

    /// Set whether SPS+PPS are aggregated into a leading STAP-A packet.
    #[must_use]
    pub fn with_stap_a_parameter_sets(mut self, aggregate: bool) -> Self {
        self.stap_a_parameter_sets = aggregate;
        self
    }

    /// Set the video track's preferred dynamic payload type.
    #[must_use]
    pub fn with_video_pt(mut self, pt: u8) -> Self {
        self.video_pt = pt;
        self.next_video_pt = Some(pt);
        self.pts.reserve_through(pt);
        self
    }

    /// Set the audio track's preferred dynamic payload type.
    #[must_use]
    pub fn with_audio_pt(mut self, pt: u8) -> Self {
        self.audio_pt = pt;
        self.next_audio_pt = Some(pt);
        self.pts.reserve_through(pt);
        self
    }

    /// Announce one track, assigning its payload type.
    fn announce(&mut self, spec: TrackSpec) -> Result<()> {
        if self.tracks.iter().any(|t| t.spec.track_id == spec.track_id) {
            return Err(Error::DuplicateTrack {
                track: spec.track_id,
            });
        }
        let (kind, pt) = match &spec.config {
            CodecConfig::Avc { .. } | CodecConfig::Hevc { .. } => {
                // A caller-supplied base is used only if nothing has claimed
                // it; allocation then continues from there, so a third video
                // track gets its own type instead of colliding with the second.
                let pt = match self.next_video_pt.take() {
                    Some(base) => {
                        self.pts.reserve_through(base);
                        base
                    }
                    None => self.pts.allocate().ok_or(Error::LimitExceeded(
                        broadcast_core::error::LimitExceeded::new(
                            "dynamic RTP payload types",
                            u64::from(DYNAMIC_PT_MAX),
                            u64::from(DYNAMIC_PT_MAX) + 1,
                        ),
                    ))?,
                };
                let kind = if matches!(spec.config, CodecConfig::Hevc { .. }) {
                    RtpMediaKind::H265
                } else {
                    RtpMediaKind::H264
                };
                (kind, pt)
            }
            CodecConfig::Aac { .. } => {
                let pt = match self.next_audio_pt.take() {
                    Some(base) => {
                        self.pts.reserve_through(base);
                        base
                    }
                    None => self.pts.allocate().ok_or(Error::LimitExceeded(
                        broadcast_core::error::LimitExceeded::new(
                            "dynamic RTP payload types",
                            u64::from(DYNAMIC_PT_MAX),
                            u64::from(DYNAMIC_PT_MAX) + 1,
                        ),
                    ))?,
                };
                (RtpMediaKind::Aac, pt)
            }
            _ => {
                return Err(Error::InvalidInput(
                    "RTP packetiser supports only AVC video and AAC audio tracks",
                ));
            }
        };
        let mut seq = SeqCounter::new(0);
        // Optional leading STAP-A carrying SPS+PPS (parameter sets).
        // STAP-A aggregation interleaves header bytes with payload — built in
        // a `BytesMut` (which copies); the parameter sets are small (typically
        // <1 kB total).
        let stap = if self.stap_a_parameter_sets
            && let CodecConfig::Avc { config, .. } = &spec.config
        {
            stap_a_packet(config, pt, self.ssrc, &mut seq, 0)?
        } else {
            None
        };
        self.tracks.push(RtpTrackState {
            spec,
            kind,
            pt,
            seq,
            first_pts: None,
            ticks: 0,
        });
        if let Some(packet) = stap {
            self.out.push_back(MuxOutput::Bytes(packet.as_contiguous()));
        }
        Ok(())
    }

    /// Packetise one video access unit.
    fn video_packets(
        &mut self,
        index: usize,
        sample: &Sample,
        timestamp: u32,
    ) -> Result<Vec<RtpPacket>> {
        // RFC 3640 §3.1 and RFC 6184 §5.1 both make the marker "last packet
        // of the access unit"; RFC 3551 §4.1's talkspurt meaning is for a
        // generic audio stream and does not apply here.
        let pt = self.tracks[index].pt;
        let track = &mut self.tracks[index];
        let mut au = AccessUnit::new(
            &sample.data,
            self.mtu,
            pt,
            self.ssrc,
            timestamp,
            &mut track.seq,
        );
        if track.kind == RtpMediaKind::H265 {
            push_h265_nals(&mut au)?;
        } else {
            push_video_nals(&mut au)?;
        }
        Ok(au.packets)
    }

    /// Packetise one AAC access unit (`AAC-hbr`).
    ///
    /// The AAC-hbr payload header (AU-headers-length + AU-header) is
    /// interleaved with the audio access unit, so the full packet is built in a
    /// `BytesMut` (which copies). The header is small (4 bytes) and audio AUs
    /// are typically <1 kB.
    ///
    /// An access unit that does not fit the payload budget is fragmented over
    /// consecutive packets per RFC 3640 §3.2.3.1: each fragment carries its own
    /// AU-header with the AU's **full** size (§3.2.3.2 — "the AU size indicates
    /// the size of the entire AU and not the size of the fragment"), they all
    /// share one RTP timestamp, and the marker bit is set on the last one only
    /// (§3.1).
    fn audio_packets(&mut self, index: usize, sample: &Sample) -> Result<Vec<RtpPacket>> {
        let pt = self.tracks[index].pt;
        let sample_data = &sample.data;
        let per_packet = self
            .mtu
            .checked_sub(RTP_HEADER_LEN + aac::SINGLE_AU_SECTION_LEN)
            .filter(|&b| b > 0)
            .ok_or(Error::invalid_config(
                "mtu",
                "too small for an AAC-hbr packet header",
            ))?;
        let au = sample_data;
        let section = aac::au_headers_section(au.len()).map_err(map_rtp_error)?;
        let clock = self.tracks[index].spec.timescale;
        let timestamp = self.tracks[index].timestamp(sample, clock);
        let mut packets = Vec::new();
        let fragments = aac::fragments(au.len(), per_packet).map_err(map_rtp_error)?;
        let last_fragment = fragments.len() - 1;
        for (f, range) in fragments.into_iter().enumerate() {
            let seq = self.tracks[index].seq.next();
            let marker = f == last_fragment;
            let rtp_hdr = rtp_header(pt, marker, seq, timestamp, self.ssrc);
            let frag = &au[range];
            let mut buf = bytes::BytesMut::with_capacity(
                rtp_hdr.len() + aac::SINGLE_AU_SECTION_LEN + frag.len(),
            );
            buf.extend_from_slice(&rtp_hdr);
            buf.extend_from_slice(&section);
            buf.extend_from_slice(frag);
            let full = buf.freeze();
            let header_len = rtp_hdr.len() + aac::SINGLE_AU_SECTION_LEN;
            packets.push(RtpPacket {
                header: full.slice(0..header_len),
                payload: full.slice(header_len..),
            });
        }
        Ok(packets)
    }
}

#[cfg(feature = "rtp")]
impl Stage for RtpPacketiserStage {
    type In<'a> = MuxInput;
    type Out = MuxOutput;
    type Error = Error;

    fn feed(&mut self, input: MuxInput, _now: stage::Instant) -> Result<()> {
        input.require_clear("the RTP packetiser")?;
        let (track, sample) = match input {
            MuxInput::Track(spec) => return self.announce(*spec),
            MuxInput::Sample { track, sample } => {
                sample.require_no_key_group(track, "the RTP packetiser")?;
                (track, sample)
            }
            MuxInput::Discontinuity { .. } => return Ok(()),
            MuxInput::Flush => return Ok(()),
            MuxInput::TrackRemoved { .. } => {
                return Err(Error::TrackRemovalNotCarried { stage: "rtp" });
            }
        };
        let Some(index) = self.tracks.iter().position(|t| t.spec.track_id == track) else {
            return Err(Error::UnannouncedTrack { track });
        };
        let packets = match self.tracks[index].kind {
            RtpMediaKind::H264 | RtpMediaKind::H265 => {
                let timestamp = self.tracks[index].timestamp(&sample, VIDEO_CLOCK_TIMESCALE);
                self.video_packets(index, &sample, timestamp)?
            }
            RtpMediaKind::Aac => self.audio_packets(index, &sample)?,
        };
        for packet in &packets {
            self.out.push_back(MuxOutput::Bytes(packet.as_contiguous()));
        }
        Ok(())
    }

    fn poll(&mut self) -> Option<MuxOutput> {
        self.out.pop_front()
    }

    fn finish(&mut self) -> Result<()> {
        if self.tracks.is_empty() && self.out.is_empty() {
            return Err(Error::invalid_config(
                "tracks",
                "RTP needs at least one AVC or AAC track",
            ));
        }
        Ok(())
    }
}

#[cfg(feature = "rtp")]
const AVC_NAL_HEADER_LEN: usize = 1;

/// The packets of one access unit being built: single NAL unit packets
/// (zero-copy `Bytes::slice` of the sample) and FU fragments.
#[cfg(feature = "rtp")]
struct AccessUnit<'a> {
    sample: &'a Bytes,
    mtu: usize,
    pt: u8,
    ssrc: u32,
    timestamp: u32,
    seq: &'a mut SeqCounter,
    packets: Vec<RtpPacket>,
}

#[cfg(feature = "rtp")]
impl<'a> AccessUnit<'a> {
    fn new(
        sample: &'a Bytes,
        mtu: usize,
        pt: u8,
        ssrc: u32,
        timestamp: u32,
        seq: &'a mut SeqCounter,
    ) -> Self {
        Self {
            sample,
            mtu,
            pt,
            ssrc,
            timestamp,
            seq,
            packets: Vec::new(),
        }
    }

    /// The NALs of the sample that carry their header: a shorter one (RFC 6184
    /// §5.6, RFC 7798 §4.4.1 put the header in the packet) is left out.
    fn nals(&self, header_len: usize) -> Result<Vec<&'a [u8]>> {
        let mut nals = split_length_prefixed(self.sample)?;
        nals.retain(|nal| nal.len() >= header_len);
        Ok(nals)
    }

    fn fits(&self, nal: &[u8]) -> bool {
        nal.len() + RTP_HEADER_LEN <= self.mtu
    }

    fn payload_of(&self, nal: &[u8], range: core::ops::Range<usize>) -> Bytes {
        let offset = nal.as_ptr() as usize - self.sample.as_ptr() as usize;
        self.sample.slice(offset + range.start..offset + range.end)
    }

    fn single(&mut self, nal: &[u8], marker: bool) {
        let header = rtp_header(self.pt, marker, self.seq.next(), self.timestamp, self.ssrc);
        let payload = self.payload_of(nal, 0..nal.len());
        self.packets.push(RtpPacket { header, payload });
    }

    /// The body bytes one FU packet of `head_len` leading octets can carry.
    fn fragment_budget(&self, head_len: usize) -> Result<usize> {
        self.mtu
            .checked_sub(RTP_HEADER_LEN + head_len)
            .filter(|&budget| budget > 0)
            .ok_or(Error::invalid_config(
                "mtu",
                "too small for FU fragmentation",
            ))
    }

    fn fragment(&mut self, nal: &[u8], head: &[u8], range: core::ops::Range<usize>, marker: bool) {
        let rtp_hdr = rtp_header(self.pt, marker, self.seq.next(), self.timestamp, self.ssrc);
        let mut header = bytes::BytesMut::with_capacity(rtp_hdr.len() + head.len());
        header.extend_from_slice(&rtp_hdr);
        header.extend_from_slice(head);
        self.packets.push(RtpPacket {
            header: header.freeze(),
            payload: self.payload_of(nal, range),
        });
    }
}

/// Append one AVC access unit's packets: a single-NAL packet (RFC 6184 §5.6)
/// or an FU-A fragmentation (§5.8) of a NAL larger than the MTU.
#[cfg(feature = "rtp")]
fn push_video_nals(au: &mut AccessUnit<'_>) -> Result<()> {
    let nals = au.nals(AVC_NAL_HEADER_LEN)?;
    for (n, nal) in nals.iter().enumerate() {
        let is_last_nal = n + 1 == nals.len();
        if au.fits(nal) {
            au.single(nal, is_last_nal);
            continue;
        }
        let budget = au.fragment_budget(h264::FU_A_HEADER_LEN)?;
        for fragment in h264::fu_a(nal, budget).map_err(map_rtp_error)? {
            let head = [fragment.indicator, fragment.header];
            au.fragment(nal, &head, fragment.range, fragment.last && is_last_nal);
        }
    }
    Ok(())
}

/// Append one H.265 access unit's packets: single NAL unit packets (RFC 7798
/// §4.4.1) or FU fragmentation (§4.4.3) of a NAL larger than the MTU.
#[cfg(feature = "rtp")]
fn push_h265_nals(au: &mut AccessUnit<'_>) -> Result<()> {
    use rtp_packet::payload::h265;
    let nals = au.nals(h265::NAL_HEADER_LEN)?;
    for (n, nal) in nals.iter().enumerate() {
        let is_last_nal = n + 1 == nals.len();
        if au.fits(nal) {
            au.single(nal, is_last_nal);
            continue;
        }
        let budget = au.fragment_budget(h265::FU_HEADER_LEN)?;
        for fragment in h265::fu(nal, budget).map_err(map_rtp_error)? {
            let last = fragment.range.end == nal.len();
            au.fragment(nal, &fragment.head, fragment.range, last && is_last_nal);
        }
    }
    Ok(())
}

/// The optional leading STAP-A packet aggregating an AVC track's SPS+PPS
/// parameter sets (RFC 6184 §5.7.1), or `None` when the record carries none.
#[cfg(feature = "rtp")]
fn stap_a_packet(
    config: &isobmff::avc_config::AVCConfigurationBox,
    pt: u8,
    ssrc: u32,
    seq: &mut SeqCounter,
    timestamp: u32,
) -> Result<Option<RtpPacket>> {
    let mut param_nals: Vec<Vec<u8>> = Vec::new();
    for sps in &config.config.sps {
        param_nals.push(sps.get().to_vec());
    }
    for pps in &config.config.pps {
        param_nals.push(pps.get().to_vec());
    }
    if param_nals.is_empty() {
        return Ok(None);
    }
    build_stap_a(pt, &param_nals, seq, timestamp, ssrc).map(Some)
}

/// Packetise **one** AVC sample into RTP packets, as a self-contained packet
/// group on a fresh sequence counter with RTP timestamp 0.
///
/// This is the per-sample form an egress that already tracks its own sequence
/// numbers and timestamps needs (a WebRTC viewer session patches both fields
/// onto the packet it actually sends); [`RtpPacketiserStage`] is the stateful
/// form that numbers a whole stream itself. `stap_a` leads the group with a
/// fresh STAP-A of the track's parameter sets, so a viewer joining at this
/// sample can resynchronise its decoder.
///
/// # Errors
///
/// [`Error::InvalidInput`] for a non-AVC track, and whatever the NAL split
/// reports for damaged sample data.
#[cfg(feature = "rtp")]
pub fn packetise_video_sample(
    spec: &TrackSpec,
    sample: &Sample,
    mtu: usize,
    pt: u8,
    ssrc: u32,
    stap_a: bool,
) -> Result<Vec<RtpPacket>> {
    let mut seq = SeqCounter::new(0);
    let mut au = AccessUnit::new(&sample.data, mtu, pt, ssrc, 0, &mut seq);
    match &spec.config {
        CodecConfig::Avc { config, .. } => {
            if stap_a && let Some(packet) = stap_a_packet(config, pt, ssrc, au.seq, 0)? {
                au.packets.push(packet);
            }
            push_video_nals(&mut au)?;
        }
        CodecConfig::Hevc { .. } => push_h265_nals(&mut au)?,
        _ => {
            return Err(Error::InvalidInput(
                "packetise_video_sample takes an AVC or HEVC track",
            ));
        }
    }
    Ok(au.packets)
}

#[cfg(feature = "rtp")]
impl PtAllocator {
    /// Start allocating at `base`. A base outside the dynamic range (as an
    /// explicit dynamic value, not a static one) yields types in the dynamic
    /// range rather than a static assignment silently overwriting one.
    fn new(base: u8) -> Self {
        let next = if (DYNAMIC_PT_MIN..=DYNAMIC_PT_MAX).contains(&base) {
            base
        } else {
            DYNAMIC_PT_MIN
        };
        Self { next }
    }

    /// Claim `base` for a caller that asked for it, so no automatic allocation
    /// ever returns it again.
    fn reserve_through(&mut self, base: u8) {
        self.next = self.next.max(base.saturating_add(1));
    }

    /// The next unused payload type, skipping the ones this crate binds to a
    /// fixed encoding ([`DEFAULT_KLV_PT`]) and the static range entirely.
    fn allocate(&mut self) -> Option<u8> {
        loop {
            if self.next > DYNAMIC_PT_MAX {
                return None;
            }
            let pt = self.next;
            self.next = self.next.checked_add(1)?;
            if pt != DEFAULT_KLV_PT {
                return Some(pt);
            }
        }
    }
}

/// Write an RTP fixed header into a new packet buffer and return it as
/// owned [`Bytes`].
///
/// Delegates the wire encoding to [`rtp_packet::RtpPacket`] (RFC 3550 §5.1);
/// transmux only ever emits the simple `P=0 X=0 CC=0` case (no CSRC list, no
/// header extension, no padding) — see issue #646.
#[cfg(feature = "rtp")]
fn rtp_header(pt: u8, marker: bool, seq: u16, timestamp: u32, ssrc: u32) -> Bytes {
    let pkt = RtpPacketWire {
        marker,
        payload_type: pt & RTP_PT_MASK,
        sequence_number: seq.into(),
        timestamp,
        ssrc: ssrc.into(),
        csrc: Vec::new(),
        extension: None,
        padding: None,
        payload: &[],
    };
    let len = pkt.serialized_len();
    let mut buf = bytes::BytesMut::with_capacity(len);
    buf.resize(len, 0);
    pkt.serialize_into(&mut buf)
        .expect("simple V=2 P=0 X=0 CC=0 header always serializes");
    buf.freeze()
}

/// Per-stream monotonic sequence-number counter (wraps at 16 bits).
#[derive(Debug, Clone)]
#[cfg(feature = "rtp")]
struct SeqCounter(u16);

#[cfg(feature = "rtp")]
impl SeqCounter {
    fn new(start: u16) -> Self {
        Self(start)
    }
    /// Return the next sequence number, advancing (with 16-bit wrap).
    fn next(&mut self) -> u16 {
        let v = self.0;
        self.0 = self.0.wrapping_add(1);
        v
    }
}

/// Rescale a tick count from `from` to `to` timescale (round to nearest).
///
/// RTP timestamps are modulo 2^32 (RFC 3550 §5.1), so the result wraps
/// into the 32-bit range rather than saturating or erroring.
pub fn rescale_ts(
    ticks: u64,
    from: broadcast_core::timescale::Timescale,
    to: broadcast_core::timescale::Timescale,
) -> u32 {
    let v = rescale_u64(ticks, from, to, Rounding::Nearest);
    (v & u64::from(u32::MAX)) as u32
}

/// Split a 4-byte length-prefixed IR video sample into its NAL slices.
#[cfg(feature = "rtp")]
fn split_length_prefixed(data: &[u8]) -> Result<Vec<&[u8]>> {
    Ok(broadcast_bitstream::annexb::iter_length_prefixed_nals(
        data,
    )?)
}

/// Build a STAP-A packet aggregating several (small) NALs (RFC 6184 §5.7.1).
#[cfg(feature = "rtp")]
fn build_stap_a(
    pt: u8,
    nals: &[Vec<u8>],
    seq: &mut SeqCounter,
    timestamp: u32,
    ssrc: u32,
) -> Result<RtpPacket> {
    let stap = h264::stap_a(nals).map_err(map_rtp_error)?;
    let header = rtp_header(pt, false, seq.next(), timestamp, ssrc);
    Ok(RtpPacket {
        header,
        payload: Bytes::from(stap),
    })
}

/// Extract the AudioSpecificConfig bytes from an `esds` box.
#[cfg(feature = "std")]
fn asc_bytes(esds: &isobmff::mp4esds::EsdsBox) -> Result<&[u8]> {
    esds.es_descriptor
        .decoder_config
        .as_ref()
        .and_then(|dc| dc.decoder_specific_info.as_ref())
        .map(|dsi| dsi.data.as_slice())
        .ok_or(Error::InvalidInput(
            "AAC esds has no DecoderSpecificInfo (AudioSpecificConfig)",
        ))
}

// ---------------------------------------------------------------------------
// SDP generation (RFC 4566)
// ---------------------------------------------------------------------------

/// The SDP media section (`m=` with its `a=rtpmap`/`a=fmtp`) describing one
/// AVC video (RFC 6184 §8.1) or AAC (RFC 3640 §4.1) track's RTP payload
/// format, bound to payload type `pt`.
///
/// The packetiser stage emits whole RTP datagrams, which carry the payload
/// type but not the track, so a caller that needs a session description asks
/// for each track's section here with the same payload type it configured (or
/// read back off that track's first packet). Session-level lines are not
/// transmux's: build the session with
/// `rtsp_runtime::sdp::session_description` over these. `std` only.
///
/// # Errors
///
/// [`Error::InvalidInput`] for a codec RTP does not packetise, and for an
/// `esds` without a DecoderSpecificInfo (the AAC-hbr `config`).
#[cfg(feature = "std")]
pub fn sdp_media(spec: &TrackSpec, pt: u8) -> Result<SdpMedia> {
    match &spec.config {
        CodecConfig::Avc { config, .. } => Ok(sdp_video(pt, &config.config)),
        CodecConfig::Hevc { config, .. } => Ok(sdp_video_h265(pt, &config.config)),
        CodecConfig::Aac {
            esds,
            channel_count,
            ..
        } => {
            let asc = asc_bytes(esds)?;
            Ok(sdp_audio(pt, spec.timescale.get(), *channel_count, asc))
        }
        _ => Err(Error::InvalidInput(
            "only AVC, HEVC video and AAC audio have an RTP payload format in this crate",
        )),
    }
}

/// SDP media section for an H.264 video stream (RFC 6184 §8.1).
#[cfg(feature = "std")]
fn sdp_video(pt: u8, config: &isobmff::avc_config::AVCDecoderConfigurationRecord) -> SdpMedia {
    let profile_level_id = rtp_packet::payload::h264::profile_level_id(
        config.profile_indication,
        config.profile_compatibility,
        config.level_indication,
    );
    let sprop = rtp_packet::payload::h264::sprop_parameter_sets(
        config.sps.iter().map(|n| n.get()),
        config.pps.iter().map(|n| n.get()),
    );
    let mut media = SdpMedia::rtp_avp(SdpMediaType::Video, pt.to_string());
    media.add_attribute_with_value("rtpmap", format!("{pt} H264/{VIDEO_CLOCK_RATE}"));
    media.add_attribute_with_value(
        "fmtp",
        rtp_packet::payload::h264::fmtp(pt, &profile_level_id, &sprop),
    );
    media
}

/// SDP media section for an H.265 video stream (RFC 7798 §7.2.1): `rtpmap`
/// `H265/90000` and an `a=fmtp` carrying the `hvcC` record's parameter sets as
/// `sprop-vps`/`sprop-sps`/`sprop-pps`.
#[cfg(feature = "std")]
fn sdp_video_h265(
    pt: u8,
    config: &isobmff::hevc_config::HEVCDecoderConfigurationRecord,
) -> SdpMedia {
    use isobmff::nalu_types::{HEVC_PPS_NUT, HEVC_SPS_NUT, HEVC_VPS_NUT};
    let whole = |kind: u8| -> Vec<&[u8]> {
        config
            .arrays
            .iter()
            .filter(|array| array.nal_unit_type == kind)
            .flat_map(|array| array.nalus.iter().map(|n| n.get()))
            .collect()
    };
    let vps = whole(HEVC_VPS_NUT);
    let sps = whole(HEVC_SPS_NUT);
    let pps = whole(HEVC_PPS_NUT);
    let sets = rtp_packet::payload::h265::SpropParameterSets::new(&vps, &sps, &pps);
    let mut media = SdpMedia::rtp_avp(SdpMediaType::Video, pt.to_string());
    media.add_attribute_with_value("rtpmap", format!("{pt} H265/{VIDEO_CLOCK_RATE}"));
    if let Some(fmtp) = rtp_packet::payload::h265::fmtp(pt, &sets) {
        media.add_attribute_with_value("fmtp", fmtp);
    }
    media
}

/// SDP media section for an AAC audio stream (`mpeg4-generic`, RFC 3640 §4.1).
#[cfg(feature = "std")]
fn sdp_audio(pt: u8, clock: u32, channels: u16, asc: &[u8]) -> SdpMedia {
    let config = hex_encode(asc);
    let mut media = SdpMedia::rtp_avp(SdpMediaType::Audio, pt.to_string());
    media.add_attribute_with_value("rtpmap", format!("{pt} mpeg4-generic/{clock}/{channels}"));
    media.add_attribute_with_value("fmtp", rtp_packet::payload::aac::fmtp(pt, &config));
    media
}

/// A reassembled access unit with its RTP presentation timestamp and a
/// random-access (sync) flag. RFC 6184 §5.7 (video) / RFC 3640 §3.2 (audio).
#[cfg(feature = "rtp")]
pub(crate) struct ReassembledAu {
    /// The AU's raw 32-bit RTP timestamp (RFC 3550 §5.1). Read by the
    /// streaming depayloader (rtp_stream, #700 Task 4) and, since media plane
    /// step 2c, by the batch path too — [`rtp_tracks_to_media`] unwraps it
    /// into the sample's absolute `dts`/`pts`.
    pub timestamp: u32,
    /// Whether this AU is a random-access point (an IDR for video).
    pub is_sync: bool,
    pub data: Vec<u8>,
}

/// H.264 access-unit reassembly (RFC 6184 §5.7/§5.8) from [`rtp_packet::payload::h264`],
/// each unit's NALs length-prefixed into an IR video sample.
#[cfg(feature = "rtp")]
pub(crate) fn reassemble_video(
    packets: &[Vec<u8>],
    first: UnitHead,
) -> Result<rtp_packet::payload::Reassembly<ReassembledAu>> {
    Ok(h264::reassemble_from(packets, first)
        .map_err(map_rtp_error)?
        .map(|au| ReassembledAu {
            timestamp: au.timestamp,
            is_sync: au.is_sync,
            data: length_prefix_nals(&au.nals),
        }))
}

/// H.265 access-unit reassembly (RFC 7798 §4.4) from [`rtp_packet::payload::h265`],
/// each unit's NALs length-prefixed into an IR video sample.
#[cfg(feature = "rtp")]
pub(crate) fn reassemble_video_h265(
    packets: &[Vec<u8>],
    first: UnitHead,
) -> Result<rtp_packet::payload::Reassembly<ReassembledAu>> {
    Ok(rtp_packet::payload::h265::reassemble_from(packets, first)
        .map_err(map_rtp_error)?
        .map(|au| ReassembledAu {
            timestamp: au.timestamp,
            is_sync: au.is_sync,
            data: length_prefix_nals(&au.nals),
        }))
}

/// AAC-hbr access-unit reassembly (RFC 3640 §3.2) from [`rtp_packet::payload::aac`].
/// Audio access units are always sync points.
#[cfg(feature = "rtp")]
pub(crate) fn reassemble_audio(packets: &[Vec<u8>]) -> Result<Vec<ReassembledAu>> {
    Ok(aac::reassemble(packets)
        .map_err(map_rtp_error)?
        .into_iter()
        .map(|au| ReassembledAu {
            timestamp: au.timestamp,
            is_sync: true,
            data: au.data,
        })
        .collect())
}

/// 4-byte length-prefix a list of NALs into an IR video sample.
#[cfg(feature = "rtp")]
fn length_prefix_nals(nals: &[Vec<u8>]) -> Vec<u8> {
    let total: usize = nals.iter().map(|n| NAL_LENGTH_SIZE + n.len()).sum();
    broadcast_bitstream::annexb::length_prefix(total, nals.iter().map(Vec::as_slice))
}

/// A parsed RTP fixed header (RFC 3550 §5.1) — the fields the spoke needs.
/// Delegates the wire decode to [`rtp_packet::RtpPacket`]; transmux only ever
/// depacketises the simple `P=0 X=0 CC=0` case it itself emits, so only
/// `marker`/`sequence`/`timestamp`/`ssrc` are read at call sites —
/// see #646. `sequence`/`ssrc` were dead until issue #779 gave
/// [`crate::rtp_stream::RtpStreamDepacketiser`] a reason to read them (loss
/// and reorder detection).
#[derive(Debug, Clone, Copy)]
#[cfg(feature = "rtp")]
pub(crate) struct RtpHeader<'a> {
    pub(crate) marker: bool,
    /// 16-bit sequence number (RFC 3550 §5.1), incrementing by one per
    /// packet and wrapping mod 65536 — read by
    /// [`crate::rtp_stream::RtpStreamDepacketiser`] for loss/reorder
    /// detection (issue #779).
    pub(crate) sequence: u16,
    pub(crate) timestamp: u32,
    /// Synchronization source identifier (RFC 3550 §5.1) — read by
    /// [`crate::rtp_stream::RtpStreamDepacketiser`] to detect a stream
    /// restart (a new SSRC is a new source, not a sequence gap; RFC 3550
    /// §8.2).
    pub(crate) ssrc: u32,
    pub(crate) payload: &'a [u8],
}

/// Parse and validate the RTP fixed header, rejecting bad versions.
#[cfg(feature = "rtp")]
pub(crate) fn parse_rtp_header(pkt: &[u8]) -> Result<RtpHeader<'_>> {
    let parsed = RtpPacketWire::parse(pkt).map_err(map_rtp_error)?;
    Ok(RtpHeader {
        marker: parsed.marker,
        sequence: parsed.sequence_number.get(),
        timestamp: parsed.timestamp,
        ssrc: parsed.ssrc.get(),
        payload: parsed.payload,
    })
}

/// Map an [`rtp_packet::Error`] onto this crate's [`Error`].
#[cfg(feature = "rtp")]
fn map_rtp_error(e: rtp_packet::Error) -> Error {
    match e {
        rtp_packet::Error::BufferTooShort(e) => Error::BufferTooShort(e),
        rtp_packet::Error::UnsupportedVersion(e) => Error::InvalidValue(InvalidValue::new(
            "rtp_version",
            u64::from(e.found),
            "must be 2",
        )),
        rtp_packet::Error::InvalidValue(e) => Error::InvalidValue(e),
        rtp_packet::Error::InvalidPadding { count, reason, .. } => {
            Error::InvalidValue(InvalidValue::new("rtp_padding", u64::from(count), reason))
        }
        rtp_packet::Error::ExtensionNotWordAligned { data_len, .. } => {
            Error::InvalidValue(InvalidValue::new(
                "rtp_extension_length",
                data_len as u64,
                "extension data length is not a multiple of 4 bytes",
            ))
        }
        _ => Error::InvalidInput("invalid RTP header"),
    }
}

// ---------------------------------------------------------------------------
// KLV-over-RTP (RFC 6597) — SMPTE ST 336 KLV units
// ---------------------------------------------------------------------------

/// Packetise one KLV unit into RTP packets (RFC 6597).
///
/// The KLV unit bytes are placed directly after the 12-byte fixed header (no
/// payload header). A unit larger than the MTU payload budget is fragmented in
/// sequential byte order across packets that **share `timestamp`**; the marker
/// bit is set only on the final (or only) packet, signalling a complete KLV
/// unit. `seq_start` is the sequence number of the first packet.
///
/// Returns at least one packet; `klv_unit` must be non-empty. Each fragment's
/// payload is a zero-copy [`Bytes::slice`] of the input.
#[cfg(feature = "rtp")]
pub fn packetise_klv(
    klv_unit: &Bytes,
    pt: u8,
    seq_start: u16,
    timestamp: u32,
    ssrc: u32,
    mtu: usize,
) -> Result<Vec<RtpPacket>> {
    if klv_unit.is_empty() {
        return Err(Error::InvalidInput("cannot packetise an empty KLV unit"));
    }
    let per_packet = mtu
        .checked_sub(RTP_HEADER_LEN)
        .filter(|&b| b > 0)
        .ok_or(Error::invalid_config("mtu", "too small for KLV-over-RTP"))?;
    let fragments = klv::fragments(klv_unit.len(), per_packet).map_err(map_rtp_error)?;
    let last = fragments.len() - 1;
    let mut seq = SeqCounter::new(seq_start);
    let mut packets = Vec::with_capacity(fragments.len());
    for (f, range) in fragments.into_iter().enumerate() {
        let header = rtp_header(pt, f == last, seq.next(), timestamp, ssrc);
        packets.push(RtpPacket {
            header,
            payload: klv_unit.slice(range),
        });
    }
    Ok(packets)
}

/// Reassemble KLV units from a stream of RTP packets (RFC 6597), one `Vec<u8>`
/// per unit, with a report of every unit a lost packet cost; see
/// [`rtp_packet::payload::klv::reassemble_reporting`].
#[cfg(feature = "rtp")]
pub fn depacketise_klv(packets: &[Vec<u8>]) -> Result<rtp_packet::payload::Reassembly<Vec<u8>>> {
    klv::reassemble_reporting(packets).map_err(map_rtp_error)
}

/// The 16-bit space an RTP sequence number counts in (RFC 3550 §5.1).
#[cfg(feature = "rtp")]
pub(crate) const RTP_SEQUENCE_SPACE: broadcast_common::modular::Modulus =
    broadcast_common::modular::Modulus::new::<16>();

/// The 32-bit space an RTP timestamp counts in (RFC 3550 §5.1).
#[cfg(feature = "rtp")]
pub(crate) const RTP_TIMESTAMP_SPACE: broadcast_common::modular::Modulus =
    broadcast_common::modular::Modulus::new::<32>();

/// A per-connection RTP clock origin: the SSRC a sender stamps on every
/// packet, and the instant its 90 kHz timestamp (RFC 2250 §2) counts from.
#[cfg(all(feature = "std", feature = "rtp"))]
#[derive(Debug, Clone, Copy)]
pub struct RtpClockOrigin {
    /// The fixed RTP SSRC (RFC 3550 §5.1).
    pub ssrc: u32,
    /// The RTP timestamp origin (RFC 2250 §2's 90 kHz clock).
    pub started: std::time::Instant,
}

#[cfg(all(feature = "std", feature = "rtp"))]
impl RtpClockOrigin {
    /// A clock origin under `ssrc`, counting from `started`.
    #[must_use]
    pub fn new(ssrc: u32, started: std::time::Instant) -> Self {
        Self { ssrc, started }
    }

    /// The 90 kHz timestamp `elapsed` after the origin, wrapping at 32 bits
    /// (RFC 3550 §5.1).
    #[must_use]
    pub fn timestamp_after(&self, elapsed: std::time::Duration) -> u32 {
        let ticks = elapsed.as_micros() * u128::from(rtp_packet::payload::mp2t::CLOCK_RATE)
            / u128::from(broadcast_core::units::MICROS_PER_SEC);
        (ticks & u128::from(RTP_TIMESTAMP_SPACE.mask())) as u32
    }

    /// The 90 kHz timestamp for packets sent now.
    #[must_use]
    pub fn timestamp(&self) -> u32 {
        self.timestamp_after(self.started.elapsed())
    }
}

/// One RTP packet's payload of an MPEG-2 TS stream and the RTP timestamp that
/// belongs on it.
#[cfg(all(feature = "std", feature = "rtp"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mp2tRtpRow {
    /// Whole 188-byte TS packets, at most
    /// [`rtp_packet::payload::mp2t::MAX_PAYLOAD`] bytes.
    pub payload: Bytes,
    /// The RTP timestamp of this row's first byte (RFC 2250 §2).
    pub timestamp: u32,
}

/// The transmission-time RTP clock of an MPEG-2 TS payload (RFC 2250 §2;
/// ISO/IEC 13818-1 §2.4.2.3, §2.4.3.5).
///
/// For MP2T the RTP timestamp is the instant at which the first byte of the
/// packet's payload is meant to be sent, on the 90 kHz clock, not a presentation
/// time: a receiver rebuilds the TS clock and measures jitter from it
/// (RFC 2250 §2; ETSI TS 102 034 Annex A.1). Each RTP row's timestamp is
/// `initial_offset + (T - T0) / 300 mod 2^32`, where `T` is the arrival time
/// of the row's first byte on the sending programme's PCR timeline
/// ([`mpeg_ts::pcr::PcrTimeline`]: the PCRs on `pcr_pid`, interpolated
/// linearly by byte position between successive PCRs and extrapolated at the
/// last measured rate after the latest one) and `T0` is the first PCR's.
///
/// Every row is stamped the moment its payload is pushed: nothing waits for
/// a PCR that has not arrived and nothing is queued. A row whose first byte
/// comes before the first PCR (including the first PCR's own row) takes
/// `initial_offset`, so the clock starts there and runs on continuously. The
/// stamps never step back: when a PCR lands earlier than an extrapolation
/// already stamped, later rows hold at the last stamp until the timeline
/// catches up.
#[cfg(all(feature = "std", feature = "rtp"))]
#[derive(Debug, Clone)]
pub struct Mp2tTransmissionClock {
    initial_offset: u32,
    timeline: mpeg_ts::pcr::PcrTimeline,
    /// The last stamped time on the 27 MHz timeline, counted from the first
    /// PCR: no later row goes before it.
    last: Option<i128>,
    /// The leading bytes of a TS packet the last push ended inside of.
    partial: Vec<u8>,
}

#[cfg(all(feature = "std", feature = "rtp"))]
impl Mp2tTransmissionClock {
    /// A clock whose RTP timestamps start at `initial_offset` (RFC 3550
    /// §5.1's random origin) for the programme whose PCRs are carried on
    /// `pcr_pid` (ISO/IEC 13818-1 §2.4.4.9). An unflagged PCR step outside
    /// `0..=max_step` re-anchors the timeline
    /// ([`mpeg_ts::pcr::PcrTimeline::new`]).
    #[must_use]
    pub fn new(
        initial_offset: u32,
        pcr_pid: mpeg_ts::pid::Pid,
        max_step: core::time::Duration,
    ) -> Self {
        Self {
            initial_offset,
            timeline: mpeg_ts::pcr::PcrTimeline::new(pcr_pid, max_step),
            last: None,
            partial: Vec::new(),
        }
    }

    /// The clock's initial timestamp offset.
    #[must_use]
    pub const fn initial_offset(&self) -> u32 {
        self.initial_offset
    }

    /// The PID the clock reads PCRs from.
    #[must_use]
    pub fn pcr_pid(&self) -> mpeg_ts::pid::Pid {
        self.timeline.pcr_pid()
    }

    /// Follow the programme's PCR to `pcr_pid` (ISO/IEC 13818-1 §2.4.4.9):
    /// the first PCR on it re-anchors the timeline so the stamps continue
    /// from the last one ([`mpeg_ts::pcr::PcrTimeline::set_pid`]).
    pub fn set_pcr_pid(&mut self, pcr_pid: mpeg_ts::pid::Pid) {
        self.timeline.set_pid(pcr_pid);
    }

    /// Ingest the next bytes of the TS stream, in pieces of any size, and
    /// return the RTP rows of the whole TS packets they complete, in order,
    /// at most [`rtp_packet::payload::mp2t::MAX_PAYLOAD`] bytes each, every
    /// one stamped immediately: one row at a time, its bytes first (its PCRs
    /// update the timeline), then its first byte's arrival time. A packet
    /// split across pushes goes out with the push that completes it. Every
    /// re-anchor and unreadable PCR of the timeline goes to `on_event`.
    pub fn push(
        &mut self,
        data: &[u8],
        mut on_event: impl FnMut(mpeg_ts::pcr::PcrEvent),
    ) -> Vec<Mp2tRtpRow> {
        let joined;
        let bytes: &[u8] = if self.partial.is_empty() {
            data
        } else {
            joined = [self.partial.as_slice(), data].concat();
            &joined
        };
        let (packets, tail) = bytes.split_at(bytes.len() - bytes.len() % mpeg_ts::TS_PACKET_SIZE);
        let mut out = Vec::with_capacity(packets.len().div_ceil(MAX_PAYLOAD));
        for row in packets.chunks(MAX_PAYLOAD) {
            let start = self.timeline.ingested();
            self.timeline.push(row, &mut on_event);
            let since_first = self
                .timeline
                .time_at(start)
                .zip(self.timeline.first_time())
                .map(|(time, first)| time - first);
            let time = match (since_first, self.last) {
                (Some(time), Some(last)) => Some(time.max(last)),
                (time, last) => time.or(last),
            };
            self.last = time;
            let timestamp = time.map_or(self.initial_offset, |ticks| self.timestamp_at(ticks));
            out.push(Mp2tRtpRow {
                payload: Bytes::copy_from_slice(row),
                timestamp,
            });
        }
        self.partial.clear();
        self.partial.extend_from_slice(tail);
        out
    }

    /// The RTP timestamp `ticks` (27 MHz) after the first PCR:
    /// `initial_offset + ticks / 300`, wrapped to 32 bits.
    fn timestamp_at(&self, ticks: i128) -> u32 {
        let ticks_90k = ticks.div_euclid(i128::from(broadcast_common::clock33::PCR_EXT_MODULUS));
        let add = i64::try_from(ticks_90k).unwrap_or(i64::MAX);
        RTP_TIMESTAMP_SPACE.add_signed(u64::from(self.initial_offset), add) as u32
    }
}

#[cfg(all(feature = "std", feature = "rtp"))]
mod ts_sender;
#[cfg(all(feature = "std", feature = "rtp"))]
pub use ts_sender::{
    NotTsAligned, RTCP_SENDER_REPORT_INTERVAL, TsRtpPacket, TsRtpSender, TsRtpSenderConfig,
};

// ---------------------------------------------------------------------------
// base64 + hex (RFC 4648) via the `base64` and `hex` crates
// ---------------------------------------------------------------------------

/// Base64-decode a string (RFC 4648 §4); padding is optional and non-canonical
/// trailing bits are tolerated; any other invalid input is an error.
pub(crate) fn base64_decode(s: &str) -> Result<Vec<u8>> {
    broadcast_common::base64::base64_decode_lenient(s).map_err(|e| match e {
        broadcast_common::base64::Base64DecodeError::InvalidByte { byte, .. } => {
            Error::InvalidValue(InvalidValue::new(
                "base64",
                u64::from(byte),
                "not a base64 character",
            ))
        }
        _ => Error::InvalidValue(InvalidValue::new(
            "base64",
            s.len() as u64,
            "invalid base64 length",
        )),
    })
}

/// Hex-encode bytes (lowercase).
///
/// Re-exported from [`broadcast_common::hex`], which holds the single
/// definition: `broadcast-hls` renders an `#EXT-X-KEY:KEYID=0x…` attribute
/// with the same encoder (issue #878) and cannot reach into this crate for it
/// (the dependency runs the other way). Only the *encoder* is shared —
/// [`hex_decode`] below stays here because it reports through this crate's
/// own [`Error`].
///
/// Imported privately, NOT re-exported: `transmux::rtp::hex_encode` is gone as
/// a public path. Callers use `broadcast_common::hex::hex_encode` directly —
/// one owner, one name, no compatibility alias to keep in step.
#[cfg(any(feature = "std", test))]
use broadcast_common::hex::hex_encode;

/// Hex-decode a string; rejects odd lengths and invalid nibbles.
pub(crate) fn hex_decode(s: &str) -> Result<Vec<u8>> {
    broadcast_common::hex::hex_decode(s).ok_or_else(|| {
        if !s.len().is_multiple_of(PAIR_WINDOW_LEN) {
            return Error::InvalidValue(InvalidValue::new(
                "hex",
                s.len() as u64,
                "odd-length hex string",
            ));
        }
        match s.bytes().find(|b| !b.is_ascii_hexdigit()) {
            Some(b) => {
                Error::InvalidValue(InvalidValue::new("hex", u64::from(b), "not a hex digit"))
            }
            None => Error::InvalidValue(InvalidValue::new(
                "hex",
                s.len() as u64,
                "invalid hex string length",
            )),
        }
    })
}

#[cfg(test)]
#[cfg(feature = "rtp")]
fn test_placeholder_avc_config() -> CodecConfig {
    use isobmff::avc_config::{AVCConfigurationBox, AVCDecoderConfigurationRecord};
    CodecConfig::Avc {
        config: AVCConfigurationBox::new(AVCDecoderConfigurationRecord {
            configuration_version: 1,
            profile_indication: 0,
            profile_compatibility: 0,
            level_indication: 0,
            length_size_minus_one: 3,
            sps: alloc::vec::Vec::new(),
            pps: alloc::vec::Vec::new(),
            chroma_format: None,
            bit_depth_luma_minus8: None,
            bit_depth_chroma_minus8: None,
            sps_ext: alloc::vec::Vec::new(),
        }),
        width: 0,
        height: 0,
    }
}

#[cfg(test)]
#[cfg(feature = "rtp")]
mod tests {
    #[test]
    fn hex_decode_reports_each_failure_class_as_before() {
        assert_eq!(hex_decode("00Ff").unwrap(), [0x00, 0xff]);
        let reason = |s: &str| match hex_decode(s) {
            Err(Error::InvalidValue(v)) => (v.value, v.reason),
            other => panic!("{other:?}"),
        };
        assert_eq!(reason("abc"), (3, "odd-length hex string"));
        assert_eq!(reason("0g"), (u64::from(b'g'), "not a hex digit"));
    }

    use super::*;

    /// Reconstruct the IR timing pair (`dts`, `pts`) of a stream from its wire
    /// (presentation) timestamps, in wire order.
    ///
    /// RTP carries exactly one timestamp per access unit and it is the *sampling /
    /// presentation* time (RFC 6184 §5.1 for H.264, RFC 3640 §3.3.1 for AAC); no
    /// decode time exists on the wire, and the sequence number carries no timing.
    /// The IR, however, wants an absolute `dts`, an exactly-representable
    /// composition offset (`pts >= dts`, always), and a non-decreasing `dts`.
    ///
    /// Two cases:
    ///
    /// - **Presentation order is wire order** (`pts` non-decreasing): there is no
    ///   reordering, so decode time *is* presentation time and `dts = pts`
    ///   unchanged. This is also the only correct answer for a variable-frame-rate
    ///   or lossy stream, where the steps are not a fixed grid — laying one down
    ///   would misplace every sample after the first irregular step.
    /// - **Reordered** (some `pts` earlier than one already sent — B-frames): the
    ///   decode timeline is its own uniform grid, one frame period apart in wire
    ///   order, starting `latch` periods *before* the first presentation instant
    ///   so that `dts <= pts` holds at every sample (a frame cannot be presented
    ///   before it is decoded). The frame period is the **greatest common divisor**
    ///   of the presented steps: every step of a uniform grid is a whole number of
    ///   periods, so the smallest *positive* step alone is wrong (a pyramid group's
    ///   adjacent same-reference frames are two periods apart) while the gcd
    ///   recovers the true period. `latch` is the largest number of earlier-sent
    ///   frames any one frame is presented before, i.e. exactly how far the decode
    ///   schedule has to run ahead.
    ///
    /// The whole timeline is then translated so its first decode instant is 0 —
    /// the IR's `Track::start_decode_time` is a `u64` anchor that must equal
    /// `samples[0].timing.and_then(|t| t.dts())`, and both series shift together, so every delta, the
    /// ordering, and `dts <= pts` are preserved exactly.
    ///
    /// Returns `(dts, pts)` per sample, in wire order.
    fn decode_timeline(pts: &[i64]) -> (Vec<i64>, Vec<i64>) {
        if pts.windows(PAIR_WINDOW_LEN).all(|w| w[1] >= w[0]) {
            return (pts.to_vec(), pts.to_vec());
        }
        // The decode instants are the *presentation* instants, re-laid in wire
        // (decode) order: every frame is presented exactly once, so the set of
        // decode times equals the set of presentation times, and only the
        // assignment changes. That is exact for a real reordered stream — the
        // durations come out as the encoder's own (a 23.976 fps stream at 90 kHz
        // alternates 3753/3754 ticks, which a fixed arithmetic step cannot
        // reproduce: the gcd of those steps is 1, so a "period" estimate would
        // declare a 1-tick frame and every duration would be 1 or 2).
        let mut sorted: Vec<i64> = pts.to_vec();
        sorted.sort_unstable();

        // The smallest constant delay that puts every decode instant at or before
        // its own presentation instant: the decoder must be able to have produced
        // the frame by the time it is presented. It is bounded by the real reorder
        // depth, because `sorted[i] - pts[i]` is at most as large as the interval
        // the reorder spans.
        let latch = sorted
            .iter()
            .zip(pts.iter())
            .map(|(s, p)| s.saturating_sub(*p))
            .max()
            .unwrap_or(0)
            .max(0);

        // The series stay on the wire's own absolute media-clock timeline — the
        // same timeline a non-reordered track keeps (its `dts == pts == the
        // unwrapped RTP timestamp`) — so every track in one `Media` shares one
        // epoch. Zero-basing only the reordered tracks would put them on a
        // different epoch from their own siblings, which is worse than either
        // choice made consistently; a consumer wanting a zero origin feeds the
        // samples through `crate::rebase::RebaseStage`, which shifts every track
        // in lockstep.
        let mut dts: Vec<i64> = Vec::with_capacity(pts.len());
        let mut shifted_pts: Vec<i64> = Vec::with_capacity(pts.len());
        for (s, p) in sorted.iter().zip(pts.iter()) {
            let d = *s - latch;
            dts.push(d);
            shifted_pts.push((*p).max(d));
        }
        (dts, shifted_pts)
    }

    #[test]
    fn pt_allocator_hands_out_127_as_the_last_type_and_then_exhausts() {
        let mut allocator = PtAllocator::new(DYNAMIC_PT_MIN);
        let mut pts = alloc::vec::Vec::new();
        for _ in 0..40 {
            match allocator.allocate() {
                Some(pt) => pts.push(pt),
                None => break,
            }
        }
        assert_eq!(pts.len(), 31, "96..=127 minus the bound KLV type");
        assert_eq!(pts[0], 96);
        assert_eq!(pts.last(), Some(&127), "127 is still allocatable");
        assert!(!pts.contains(&DEFAULT_KLV_PT));
        assert!(pts.iter().all(|&pt| (96..=127).contains(&pt)));

        let mut allocator = PtAllocator::new(DYNAMIC_PT_MIN);
        for _ in 0..31 {
            assert!(allocator.allocate().is_some());
        }
        assert_eq!(allocator.allocate(), None);
    }

    const WRAPPED_AFTER_SECS: u64 = 47_723;
    const WRAPPED_AFTER_TICKS: u32 = 102_704;
    const JUST_PAST_WRAP_MICROS: u64 = 47_721_858_845;

    #[test]
    fn a_clock_origin_counts_ninety_kilohertz_and_wraps_at_32_bits() {
        let started = std::time::Instant::now();
        let origin = RtpClockOrigin::new(0xDEAD_BEEF, started);
        assert_eq!(origin.ssrc, 0xDEAD_BEEF);
        assert_eq!(
            origin.timestamp_after(std::time::Duration::from_secs(1)),
            rtp_packet::payload::mp2t::CLOCK_RATE
        );
        assert_eq!(
            origin.timestamp_after(std::time::Duration::from_micros(11_111)),
            999,
            "sub-tick time truncates"
        );
        let late = std::time::Duration::from_secs(
            u64::from(u32::MAX) / u64::from(rtp_packet::payload::mp2t::CLOCK_RATE),
        );
        assert!(origin.timestamp_after(late) < u32::MAX);
        assert_eq!(
            origin.timestamp_after(std::time::Duration::from_secs(WRAPPED_AFTER_SECS)),
            WRAPPED_AFTER_TICKS,
            "past 2^32 ticks the timestamp wraps instead of freezing"
        );
        assert_eq!(
            origin.timestamp_after(std::time::Duration::from_micros(JUST_PAST_WRAP_MICROS)),
            0,
        );
        assert!(
            origin
                .timestamp()
                .wrapping_sub(origin.timestamp_after(std::time::Duration::ZERO))
                < rtp_packet::payload::mp2t::CLOCK_RATE
        );
    }

    const PROGRAMME: mpeg_ts::pid::Pid = mpeg_ts::pid::Pid::from_const(0x0100);
    /// TR 101 290's 100 ms PCR step bound.
    const MAX_STEP: core::time::Duration = core::time::Duration::from_millis(100);

    /// A TS packet on `pid` carrying `pcr` (27 MHz ticks), adaptation-field
    /// only, optionally with the `discontinuity_indicator`.
    fn pcr_packet(
        pid: mpeg_ts::pid::Pid,
        pcr_27mhz: u64,
        discontinuity: bool,
    ) -> [u8; mpeg_ts::TS_PACKET_SIZE] {
        let mut pkt = [0xFFu8; mpeg_ts::TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = 0x40 | u8::try_from(pid.value() >> 8).unwrap_or(0);
        pkt[2] = u8::try_from(pid.value() & 0xFF).unwrap_or(0);
        pkt[3] = 0x20;
        pkt[4] = 183;
        pkt[5] = if discontinuity { 0x90 } else { 0x10 };
        let pcr = mpeg_ts::ts::Pcr::from_27mhz(pcr_27mhz).expect("a valid PCR");
        pkt[6..12].copy_from_slice(&pcr.to_field_bytes());
        pkt
    }

    /// A payload TS packet with no PCR.
    fn plain_packet(pid: mpeg_ts::pid::Pid) -> [u8; mpeg_ts::TS_PACKET_SIZE] {
        let mut pkt = [0xFFu8; mpeg_ts::TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = u8::try_from(pid.value() >> 8).unwrap_or(0);
        pkt[2] = u8::try_from(pid.value() & 0xFF).unwrap_or(0);
        pkt[3] = 0x10;
        pkt
    }

    /// A stream of `count` TS packets on `PROGRAMME` with a PCR anchor at the
    /// given `(packet index, 27 MHz value, discontinuity)` positions.
    fn ts_stream(count: usize, anchors: &[(usize, u64, bool)]) -> alloc::vec::Vec<u8> {
        let mut out = alloc::vec::Vec::with_capacity(count * mpeg_ts::TS_PACKET_SIZE);
        for index in 0..count {
            match anchors.iter().find(|(at, _, _)| *at == index) {
                Some((_, pcr, disc)) => out.extend_from_slice(&pcr_packet(PROGRAMME, *pcr, *disc)),
                None => out.extend_from_slice(&plain_packet(PROGRAMME)),
            }
        }
        out
    }

    #[test]
    fn rows_are_stamped_from_the_pcr_timeline_of_the_named_pid() {
        const OFFSET: u32 = 0x1000_0000;
        // Anchors at packets 1, 5 and 9 (the PCR base's last bit is byte
        // 188*i + 10): 90 kHz PCR values 1000, 1040 and 1080 — 40 ticks per
        // 4 packets (752 bytes).
        let stream = ts_stream(
            20,
            &[
                (1, 1000 * 300, false),
                (5, 1040 * 300, false),
                (9, 1080 * 300, false),
            ],
        );
        let mut clock = Mp2tTransmissionClock::new(OFFSET, PROGRAMME, MAX_STEP);
        let rows = clock.push(&stream, |_| {});
        // Rows of seven TS packets start at bytes 0, 1316 and 2632.
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].payload.len(), MAX_PAYLOAD);
        assert_eq!(
            rows[0].timestamp, OFFSET,
            "a row before the first PCR takes the initial offset"
        );
        // Byte 1316 lies between (5*188+10 = 950, 1040 ticks) and
        // (9*188+10 = 1702, 1080 ticks): 1040 + 40 * (1316 - 950) / 752 =
        // 1059.47 ticks, floored.
        assert_eq!(rows[1].timestamp, OFFSET + 59);
        // Byte 2632 extrapolates past the last PCR at the measured rate:
        // 1080 + 40 * (2632 - 1702) / 752 = 1129.47 ticks.
        assert_eq!(rows[2].timestamp, OFFSET + 129);
    }

    #[test]
    fn a_row_after_the_last_pcr_is_stamped_at_once_at_the_last_rate() {
        const OFFSET: u32 = 7;
        let mut clock = Mp2tTransmissionClock::new(OFFSET, PROGRAMME, MAX_STEP);
        let head = ts_stream(10, &[(1, 1000 * 300, false), (5, 1040 * 300, false)]);
        let head_rows = clock.push(&head, |_| {});
        // Starts 0 and 1316: 1000 ticks, then 1040 + 40 * (1316 - 950) / 752.
        assert_eq!(
            head_rows
                .iter()
                .map(|row| row.timestamp)
                .collect::<alloc::vec::Vec<_>>(),
            alloc::vec![OFFSET, OFFSET + 59]
        );
        // PCR-less packets keep arriving: every row is stamped at once, past
        // the last PCR, at the last measured rate (40 ticks per 752 bytes).
        let tail = ts_stream(20, &[]);
        let tail_rows = clock.push(&tail, |_| {});
        assert_eq!(tail_rows.len(), 3);
        // Starts 1880, 3196 and 4512.
        assert_eq!(
            tail_rows
                .iter()
                .map(|row| row.timestamp)
                .collect::<alloc::vec::Vec<_>>(),
            alloc::vec![OFFSET + 89, OFFSET + 159, OFFSET + 229]
        );
    }

    #[test]
    fn the_clock_stays_monotonic_and_continuous_across_a_discontinuity() {
        const OFFSET: u32 = 7;
        let mut clock = Mp2tTransmissionClock::new(OFFSET, PROGRAMME, MAX_STEP);
        let part = ts_stream(
            16,
            &[
                (1, 1000 * 300, false),
                (5, 1040 * 300, false),
                (9, 0, true),
                (13, 40 * 300, false),
            ],
        );
        let rows = clock.push(&part, |_| {});
        let stamps: alloc::vec::Vec<u32> = rows.iter().map(|r| r.timestamp).collect();
        assert!(stamps.windows(2).all(|w| w[0] <= w[1]), "{stamps:?}");
        // Byte 1316 interpolates toward the discontinuity anchor at
        // 9*188+10 = 1702, which continues the previous interval's rate
        // (40 ticks per 752 bytes): 1040 + 40 * (1316 - 950) / 752 = 1059.47.
        assert_eq!(stamps[1], OFFSET + 59);
        // Byte 2632 lies between the discontinuity anchor (1702, continuing at
        // 1080 ticks) and the next PCR (13*188+10 = 2454, 40 ticks on):
        // 1080 + 40 * (2632 - 1702) / 752 = 1129.47.
        assert_eq!(stamps[2], OFFSET + 129);
    }

    #[test]
    fn a_flagged_forward_jump_does_not_jump_the_rtp_clock() {
        const ONE_HOUR_90K: u64 = 3_600 * 90_000;
        let mut clock = Mp2tTransmissionClock::new(0, PROGRAMME, MAX_STEP);
        // Anchors at packets 1, 5, 9 (flagged, one hour ahead) and 13 (40
        // ticks on from the new base).
        let stream = ts_stream(
            16,
            &[
                (1, 1000 * 300, false),
                (5, 1040 * 300, false),
                (9, (1040 + ONE_HOUR_90K) * 300, true),
                (13, (1040 + ONE_HOUR_90K + 40) * 300, false),
            ],
        );
        let rows = clock.push(&stream, |_| {});
        let stamps: alloc::vec::Vec<u32> = rows.iter().map(|r| r.timestamp).collect();
        // The flagged jump re-anchors on the old rate: the clock stays at
        // ~1000..1160 ticks, never at 1000 + 3 600 * 90 000.
        assert!(
            stamps.iter().all(|&stamp| stamp < 2_000),
            "no jump on a flagged forward PCR jump: {stamps:?}"
        );
        assert!(stamps.windows(2).all(|w| w[0] <= w[1]), "{stamps:?}");
    }

    #[test]
    fn the_clock_wraps_at_32_bits() {
        let offset = u32::MAX - 1_000;
        let mut clock = Mp2tTransmissionClock::new(offset, PROGRAMME, MAX_STEP);
        // Two PCRs 24 packets apart, 0 and 2000 90 kHz ticks.
        let stream = ts_stream(30, &[(1, 0, false), (25, 2000 * 300, false)]);
        let rows = clock.push(&stream, |_| {});
        assert_eq!(rows[0].timestamp, offset, "first PCR's time");
        // The last row starts at 5264, past the PCR at 25*188+10 = 4710,
        // extrapolated at 600000 ticks per (4710 - 198) bytes: 2245.56 ticks.
        assert_eq!(
            rows.last().expect("rows").timestamp,
            offset.wrapping_add(2_245),
            "past 2^32 ticks the timestamp wraps"
        );
    }

    /// A real 23.976 fps H.264 stream at the 90 kHz RTP clock presents its
    /// frames at `round(i * 90000 * 1001 / 24000)` ticks — i.e. steps that
    /// alternate **3753 and 3754**. Estimating a "period" from those steps
    /// (their greatest common divisor is 1) would declare a one-tick frame and
    /// give every sample a duration of 1 or 2 ticks, which is 2000x too short.
    /// This is the shape `fixtures/ts/h264/high.ts` has in miniature.
    /// A deterministic pseudo-random reordered sequence, for the scale tests
    /// below (no external RNG dependency in a `no_std` crate's tests).
    fn pseudo_random_pts(n: usize, seed: u64) -> alloc::vec::Vec<i64> {
        let mut state = seed | 1;
        let mut next = move || {
            // xorshift64; the constants are the standard ones for the shift
            // triple (13, 7, 17).
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut out = alloc::vec::Vec::with_capacity(n);
        let mut t = 0i64;
        for _ in 0..n {
            // Presentation instants advance by 1..4 periods...
            t += 1000 * (1 + (next() % 4) as i64);
            out.push(t);
        }
        // ...but are *sent* in a shuffled order (the reorder).
        for i in (1..out.len()).rev() {
            let j = (next() % (i as u64 + 1)) as usize;
            out.swap(i, j);
        }
        out
    }

    /// The decode timeline must equal the brute-force definition (each decode
    /// instant is the i-th smallest presentation instant, shifted by the
    /// smallest delay that keeps `dts <= pts`) — checked on a random reordered
    /// sequence, so the O(n log n) sort-based implementation cannot drift from
    /// what it claims to compute.
    /// Two access units stamped with the *same* RTP timestamp give the decode
    /// timeline a zero step. A non-final frame must still carry a usable
    /// duration — every container writer in this crate rejects a zero-duration
    /// sample — so the fallback is the last non-zero duration, or 1 tick if
    /// there has not been one.
    #[test]
    fn equal_timestamp_aus_never_get_a_zero_duration() {
        // pts 0, 3000, 3000, 6000: the repeated instant is the wire saying two
        // AUs share one sampling time.
        let packets: alloc::vec::Vec<alloc::vec::Vec<u8>> = [0u32, 3000, 3000, 6000]
            .iter()
            .enumerate()
            .map(|(i, ts)| {
                let mut p = alloc::vec![0x80u8, 0x80 | 96];
                p.extend_from_slice(&(i as u16).to_be_bytes());
                p.extend_from_slice(&ts.to_be_bytes());
                p.extend_from_slice(&[0, 0, 0, 0]);
                p.extend_from_slice(&[0x41, 0xAA]);
                p
            })
            .collect();
        let track_id = broadcast_core::ids::TrackId::new(1);
        let mut depack = crate::rtp_stream::RtpStreamDepacketiser::new(
            alloc::vec![crate::rtp_stream::RtpStreamTrack::new(
                track_id,
                RtpMediaKind::H264,
                test_placeholder_avc_config(),
                VIDEO_CLOCK_TIMESCALE,
            ),],
            crate::rtp_stream::test_rtp_limits(),
        );
        let mut samples = alloc::vec::Vec::new();
        for packet in &packets {
            samples.extend(depack.push(track_id, packet).expect("depacketise"));
        }
        samples.extend(depack.flush(track_id).expect("flush"));
        assert_eq!(samples.len(), 4);
        for (i, s) in samples.iter().enumerate() {
            let d = s
                .timing
                .and_then(|t| t.duration())
                .expect("a multi-sample track times every sample");
            if i + 1 < samples.len() {
                assert!(
                    d > 0,
                    "non-final sample {i} must not have a zero duration: {:?}",
                    samples
                        .iter()
                        .map(|s| s.timing.and_then(|t| t.duration()))
                        .collect::<alloc::vec::Vec<_>>()
                );
            }
        }
        // The repeated instant's AU reuses the previous frame's period.
        assert_eq!(samples[1].timing.and_then(|t| t.duration()), Some(3000));
        assert_eq!(
            samples[2].timing.and_then(|t| t.duration()),
            Some(3000),
            "the duplicate instant must reuse the previous non-zero duration"
        );
    }

    /// Sorted presentation times of the seven-frame GOP below are
    /// 0/1000/.../6000 and the largest sorted-minus-wire offset is 3000, so
    /// decode times run -3000/.../3000 and the presentation times stay
    /// absolute.
    #[test]
    fn decode_timeline_matches_hand_derived_seven_frame_reorder() {
        let pts = [0i64, 6000, 3000, 1000, 4000, 2000, 5000];
        let (dts, shifted) = decode_timeline(&pts);
        assert_eq!(dts, alloc::vec![-3000, -2000, -1000, 0, 1000, 2000, 3000]);
        assert_eq!(shifted, alloc::vec![0, 6000, 3000, 1000, 4000, 2000, 5000]);
    }

    /// The latch used to be computed with a per-index scan of the preceding
    /// samples — O(n²) on a hostile batch input (90 000 access units is ~4e9
    /// comparisons). This must simply finish: 200 000 reordered access units
    /// is far past any real capture, and the old shape would take minutes in a
    /// debug build.
    #[test]
    fn decode_timeline_is_not_quadratic() {
        let pts = pseudo_random_pts(200_000, 0x1234_5678_9ABC_DEF0);
        let (dts, shifted) = decode_timeline(&pts);
        assert_eq!(dts.len(), 200_000);
        assert_eq!(shifted.len(), 200_000);
        assert!(
            dts.windows(2).all(|w| w[1] >= w[0]),
            "dts must be non-decreasing at scale"
        );
        assert!(
            dts.iter().zip(&shifted).all(|(d, p)| d <= p),
            "dts must stay at or behind presentation at scale"
        );
        // The latch is exactly the deepest reorder in the sequence: every
        // decode instant sits at or before its own presentation instant, and
        // the timeline is the sorted instants shifted by one constant — so the
        // *durations* still sum to the span, whatever the shuffle.
        let first = dts[0];
        let durations: i64 = dts.windows(2).map(|w| w[1] - w[0]).sum();
        let span = pts.iter().max().copied().unwrap_or(0) - pts.iter().min().copied().unwrap_or(0);
        assert_eq!(
            durations, span,
            "the decode timeline must span the wire's own instants exactly"
        );
        // The shift is the deepest reorder of the sequence, so a case that
        // shuffles every instant is legitimately as deep as the largest
        // instant itself; the bound that matters is that it cannot exceed the
        // data (the check is here so a future change that multiplies it is
        // caught).
        let max_instant = pts.iter().copied().max().unwrap_or(0);
        assert!(
            first >= pts[0] - max_instant - span,
            "the latch must be bounded by the sequence's own instants"
        );
    }

    #[test]
    fn decode_timeline_handles_23_976_fps_tick_jitter() {
        // The presentation instants of a 24-frame 23.976 fps stream.
        let times: alloc::vec::Vec<i64> = (0..24i64)
            .map(|i| (i * 90_000 * 1001 + 12_000) / 24_000)
            .collect();
        // A real reorder pattern (display order 0,3,1,2,6,4,5,... sent in
        // decode order), so `pts` is genuinely out of order on the wire.
        let order: [usize; 24] = [
            0, 3, 1, 2, 6, 4, 5, 9, 7, 8, 12, 10, 11, 15, 13, 14, 18, 16, 17, 21, 19, 20, 23, 22,
        ];
        let pts: alloc::vec::Vec<i64> = order.iter().map(|i| times[*i]).collect();
        let (dts, shifted) = decode_timeline(&pts);

        assert!(
            !pts.windows(PAIR_WINDOW_LEN).all(|w| w[1] >= w[0]),
            "the fixture must actually be reordered"
        );
        assert!(
            dts.windows(2).all(|w| w[1] >= w[0]),
            "dts must be non-decreasing: {dts:?}"
        );
        assert!(
            dts.iter().zip(&shifted).all(|(d, p)| d <= p),
            "dts must never run ahead of presentation"
        );
        // Durations are the encoder's own jittered frame times, not 1-2 ticks.
        let durations: alloc::vec::Vec<i64> = dts.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(
            durations.iter().all(|d| (3753..=3754).contains(d)),
            "every duration must be one jittered frame period, got {durations:?}"
        );
        assert!(
            durations.contains(&3753) && durations.contains(&3754),
            "the jitter must be preserved, not flattened: {durations:?}"
        );
    }

    #[test]
    fn decode_timeline_is_pts_when_presentation_order_is_wire_order() {
        // A variable-frame-rate series (a dropped frame, or a genuinely VFR
        // encoder): the steps are 3000 and 6000. There is no reordering, so
        // the decode timeline must be the presentation series itself — laying
        // down a uniform grid would misplace the third sample by 3000.
        let pts = [0i64, 3000, 9000];
        let (dts, shifted) = decode_timeline(&pts);
        assert_eq!(
            (dts.as_slice(), shifted.as_slice()),
            (&[0i64, 3000, 9000][..], &[0i64, 3000, 9000][..]),
            "a non-decreasing (VFR) series must leave dts == pts"
        );
        // The durations the caller derives from it are the real steps.
        assert_eq!(dts[1] - dts[0], 3000);
        assert_eq!(dts[2] - dts[1], 6000);
    }

    #[test]
    fn decode_timeline_recovers_the_standard_decode_order() {
        // A B-frame reorder: two frames sent out of presentation order.
        // Presentation instants are 0, 3, 1, 2 (x1000); the standard decode
        // order for that pattern is one frame period apart (the middle frames
        // are latched), which is exactly a zero-based uniform grid.
        let pts = [0i64, 3000, 1000, 2000];
        let (dts, shifted) = decode_timeline(&pts);
        assert_eq!(dts, alloc::vec![-1000, 0, 1000, 2000]);
        // The presentation instants are unchanged (the absolute timeline), so
        // the composition offsets (`pts - dts`) are 1000, 3000, 0, 0 — the
        // latch the reorder required (the two frames held back have no
        // offset).
        assert_eq!(shifted, alloc::vec![0, 3000, 1000, 2000]);

        // A pyramid GOP: 0, 4, 2, 1, 3, 8, 6, 5, 7 (x1000). The period is
        // 1000 — the smallest *positive* step here is 2000, so a "smallest
        // step" period would be wrong; the gcd of the steps is 1000.
        let pts = [0i64, 4000, 2000, 1000, 3000, 8000, 6000, 5000, 7000];
        let (dts, _) = decode_timeline(&pts);
        // The instants are zero-based here (the series starts at 0) and the
        // latch is one period, so the decode timeline runs one period ahead of
        // them.
        assert_eq!(
            dts,
            alloc::vec![-2000, -1000, 0, 1000, 2000, 3000, 4000, 5000, 6000],
            "a pyramid group must decode one period apart, in wire order"
        );
    }

    #[test]
    fn decode_timeline_properties_hold_for_reordered_series() {
        for pts in [
            alloc::vec![0i64, 3000, 1000, 2000],
            alloc::vec![0i64, 4000, 2000, 1000, 3000],
            alloc::vec![0i64, 4000, 2000, 1000, 3000, 8000, 6000, 5000, 7000],
            alloc::vec![100i64, 700, 400, 500],
        ] {
            let (dts, shifted) = decode_timeline(&pts);
            assert_eq!(dts.len(), pts.len());
            assert!(
                dts[0] >= pts[0] - 10_000,
                "the timeline stays on the wire's own epoch: {dts:?}"
            );
            assert!(
                dts.windows(2).all(|w| w[1] >= w[0]),
                "dts must be non-decreasing: {dts:?}"
            );
            assert!(
                dts.iter().zip(&shifted).all(|(d, p)| d <= p),
                "dts must never run ahead of presentation: {dts:?} vs {shifted:?}"
            );
            assert!(
                shifted.iter().all(|p| *p >= 0),
                "presentation instants must stay non-negative: {shifted:?}"
            );
        }
    }

    #[test]
    fn decode_timeline_never_advances_a_hostile_reorder() {
        // A hostile sequence whose first presentation instant is already past
        // the grid position of a later one: `pts[1] = 0` while the grid wants
        // 1000. The clamp gives that frame `dts = pts` (a zero offset) rather
        // than `pts < dts`, which no container can express, and the sequence
        // stays non-decreasing.
        let pts = [1000i64, 0, 500];
        let (dts, shifted) = decode_timeline(&pts);
        assert!(
            dts.windows(2).all(|w| w[1] >= w[0]),
            "must stay non-decreasing: {dts:?}"
        );
        assert!(
            dts.iter().zip(&shifted).all(|(d, p)| d <= p),
            "must stay at or behind presentation: {dts:?} vs {shifted:?}"
        );
    }

    #[test]
    fn decode_timeline_edge_cases_are_total() {
        let (dts, pts) = decode_timeline(&[]);
        assert!(dts.is_empty() && pts.is_empty());
        assert_eq!(
            decode_timeline(&[1234]),
            (alloc::vec![1234], alloc::vec![1234])
        );
        // All-equal instants: no positive step, so no grid — `pts` is already
        // non-decreasing and is returned as-is.
        let (dts, pts) = decode_timeline(&[7, 7, 7]);
        assert_eq!(dts, alloc::vec![7, 7, 7]);
        assert_eq!(pts, alloc::vec![7, 7, 7]);
    }

    #[test]
    fn reassemble_video_reports_timestamp_and_sync() {
        // Two single-NAL AUs at different RTP timestamps; first is an IDR (type 5),
        // second a non-IDR slice (type 1). Marker bit ends each AU.
        // RTP fixed header: V=2 (0x80), PT=96; seq; timestamp; ssrc=0.
        fn pkt(seq: u16, ts: u32, marker: bool, nal: &[u8]) -> Vec<u8> {
            let mut p = alloc::vec![0x80u8, if marker { 0x80 | 96 } else { 96 }];
            p.extend_from_slice(&seq.to_be_bytes());
            p.extend_from_slice(&ts.to_be_bytes());
            p.extend_from_slice(&[0, 0, 0, 0]); // ssrc
            p.extend_from_slice(nal);
            p
        }
        let idr = [0x65u8, 0xAA]; // nal_ref_idc=3, type=5 (IDR)
        let non = [0x41u8, 0xBB]; // nal_ref_idc=2, type=1 (non-IDR)
        let packets = alloc::vec![pkt(1, 1000, true, &idr), pkt(2, 4000, true, &non)];
        let aus = reassemble_video(&packets, UnitHead::First).unwrap().units;
        assert_eq!(aus.len(), 2);
        assert_eq!(aus[0].timestamp, 1000);
        assert!(aus[0].is_sync, "IDR AU must be sync");
        assert_eq!(aus[1].timestamp, 4000);
        assert!(!aus[1].is_sync, "non-IDR AU must not be sync");
        // data is length-prefixed NAL (4-byte length + NAL)
        assert_eq!(&aus[0].data[..4], &[0, 0, 0, 2]);
        assert_eq!(&aus[0].data[4..], &idr);
    }

    #[test]
    fn base64_round_trip() {
        let data = b"\x67\x42\xc0\x1e\xd9";
        let enc = broadcast_common::base64::base64_encode(data);
        assert_eq!(base64_decode(&enc).unwrap(), data);
    }

    #[test]
    fn base64_known_vector() {
        // RFC 4648 test vector.
        assert_eq!(
            broadcast_common::base64::base64_encode(b"foobar"),
            "Zm9vYmFy"
        );
        assert_eq!(broadcast_common::base64::base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_decode("Zm9vYmFy").unwrap(), b"foobar");
    }

    #[test]
    fn hex_round_trip() {
        let data = b"\x12\x08\x56\xe5\x00";
        let enc = hex_encode(data);
        assert_eq!(enc, "12085 6e500".replace(' ', ""));
        assert_eq!(hex_decode(&enc).unwrap(), data);
    }

    #[test]
    fn rtp_header_layout() {
        let h = rtp_header(96, true, 7, 0x0001_0000, 0xDEAD_BEEF);
        assert_eq!(h.len(), RTP_HEADER_LEN);
        assert_eq!(h[0], 0x80); // V=2
        assert_eq!(h[1], 0x80 | 96); // marker + PT
        assert_eq!(u16::from_be_bytes([h[2], h[3]]), 7);
        assert_eq!(u32::from_be_bytes([h[4], h[5], h[6], h[7]]), 0x0001_0000);
        let parsed = parse_rtp_header(&h).unwrap();
        assert!(parsed.marker);
        let wire = RtpPacketWire::parse(&h).unwrap();
        assert_eq!(wire.payload_type, 96);
    }

    fn rtp(seq: u16, ts: u32, marker: bool, payload: &[u8]) -> Vec<u8> {
        let mut p = alloc::vec![0x80u8, if marker { 0x80 | 96 } else { 96 }];
        p.extend_from_slice(&seq.to_be_bytes());
        p.extend_from_slice(&ts.to_be_bytes());
        p.extend_from_slice(&[0, 0, 0, 0]);
        p.extend_from_slice(payload);
        p
    }

    #[test]
    fn build_stap_a_carries_forbidden_and_max_nri_and_type_24() {
        let nals = alloc::vec![alloc::vec![0x27u8, 0xAA], alloc::vec![0x47u8, 0xBB]];
        let mut seq = SeqCounter::new(0);
        let pkt = build_stap_a(96, &nals, &mut seq, 0x1234, 0xDEAD_BEEF).expect("STAP-A");
        assert_eq!(pkt.payload[0], 0x58, "F=0, NRI=max(1,2)=2, type 24");

        let f = alloc::vec![alloc::vec![0x87u8, 0xCC]];
        let mut seq = SeqCounter::new(0);
        let pkt = build_stap_a(96, &f, &mut seq, 0, 1).expect("STAP-A");
        assert_eq!(pkt.payload[0], 0x98, "F=1, NRI=0, type 24");
        assert_ne!(pkt.payload[0] & 0x80, 0, "the F bit survives");
    }

    #[test]
    fn build_stap_a_bounds_the_16_bit_nal_size_prefix() {
        let at_max = alloc::vec![alloc::vec![0x67u8; 65_535]];
        let mut seq = SeqCounter::new(0);
        let pkt = build_stap_a(96, &at_max, &mut seq, 0, 0).expect("65535 fits the u16 prefix");
        assert_eq!(pkt.payload.len(), 1 + h264::STAP_A_SIZE_LEN + 65_535);

        let over = alloc::vec![alloc::vec![0x67u8; 65_536]];
        let mut seq = SeqCounter::new(0);
        match build_stap_a(96, &over, &mut seq, 0, 0) {
            Err(Error::InvalidValue(e)) => {
                assert_eq!(e.field, "stap_a_nal_size");
                assert_eq!(e.value, 65_536);
            }
            other => panic!("expected a 16-bit overflow, got {other:?}"),
        }
    }

    fn length_prefixed(nal: &[u8]) -> Bytes {
        let mut data = u32::try_from(nal.len()).unwrap().to_be_bytes().to_vec();
        data.extend_from_slice(nal);
        Bytes::from(data)
    }

    fn access_unit_markers(
        push: fn(&mut AccessUnit<'_>) -> Result<()>,
        nals: &[&[u8]],
    ) -> Vec<bool> {
        let mut data = Vec::new();
        for nal in nals {
            data.extend_from_slice(&u32::try_from(nal.len()).unwrap().to_be_bytes());
            data.extend_from_slice(nal);
        }
        let data = Bytes::from(data);
        let mut seq = SeqCounter::new(0);
        let mut au = AccessUnit::new(&data, 1200, 96, 0, 0, &mut seq);
        push(&mut au).expect("a broken NAL is skipped, not an error");
        au.packets.iter().map(|p| p.header[1] & 0x80 != 0).collect()
    }

    #[test]
    fn a_nal_without_its_header_is_left_out_and_the_marker_is_on_the_last_packet_sent() {
        let avc: &[u8] = &[0x65, 1, 2];
        let hevc: &[u8] = &[0x26, 0x01, 1, 2];
        let cases: [(fn(&mut AccessUnit<'_>) -> Result<()>, &[u8], &[&[u8]]); 2] = [
            (push_video_nals, avc, &[&[]]),
            (push_h265_nals, hevc, &[&[], &[0x40]]),
        ];
        for (push, nal, broken) in cases {
            for short in broken {
                assert_eq!(access_unit_markers(push, &[short, nal]), [true], "first");
                assert_eq!(
                    access_unit_markers(push, &[nal, short, nal]),
                    [false, true],
                    "middle"
                );
                assert_eq!(access_unit_markers(push, &[nal, short]), [true], "last");
                assert!(access_unit_markers(push, &[short]).is_empty(), "alone");
            }
        }
    }

    #[test]
    fn fu_a_fills_the_payload_budget_and_rejects_an_empty_one() {
        let mut raw = alloc::vec![0x65u8];
        raw.extend((0..499u16).map(|i| i as u8));
        let data = length_prefixed(&raw);
        let mut seq = SeqCounter::new(0);
        let mut au = AccessUnit::new(&data, 100, 96, 0, 0, &mut seq);
        push_video_nals(&mut au).expect("FU-A");
        let out = au.packets;
        let sizes: Vec<usize> = out.iter().map(|p| p.payload.len()).collect();
        assert_eq!(
            sizes,
            alloc::vec![86, 86, 86, 86, 86, 69],
            "mtu - 14 per packet"
        );
        for pkt in &out {
            assert!(
                pkt.header.len() + pkt.payload.len() <= 100,
                "never over the MTU"
            );
        }
        assert_eq!(out[0].header.len() + out[0].payload.len(), 100);

        let mut au = AccessUnit::new(&data, 14, 96, 0, 0, &mut seq);
        match push_video_nals(&mut au) {
            Err(Error::InvalidConfig { field, rule, .. }) => {
                assert_eq!(field, "mtu");
                assert_eq!(rule, "too small for FU fragmentation");
            }
            other => panic!("expected the MTU rejection, got {other:?}"),
        }
    }

    #[test]
    fn packetise_klv_requires_one_payload_byte() {
        let unit = Bytes::from_static(b"abcdef");
        match packetise_klv(&unit, 96, 0, 0, 0, RTP_HEADER_LEN) {
            Err(Error::InvalidConfig { field, rule, .. }) => {
                assert_eq!(field, "mtu");
                assert_eq!(rule, "too small for KLV-over-RTP");
            }
            other => panic!("expected the MTU rejection, got {other:?}"),
        }
        let packets =
            packetise_klv(&unit, 96, 0, 0, 0, RTP_HEADER_LEN + 1).expect("one byte per packet");
        assert_eq!(packets.len(), 6);
        assert!(packets.iter().all(|p| p.payload.len() == 1));
        assert!(
            packets
                .iter()
                .all(|p| p.header.len() + p.payload.len() <= 13)
        );
    }

    #[test]
    fn reassemble_video_flushes_on_a_timestamp_change_without_a_marker() {
        let packets = alloc::vec![
            rtp(0, 1, false, &[0x41, 0x91]),
            rtp(1, 2, true, &[0x41, 0xA2]),
        ];
        let aus = reassemble_video(&packets, UnitHead::First)
            .expect("reassemble")
            .units;
        assert_eq!(aus.len(), 2, "the timestamp change closes the first AU");
        assert_eq!(aus[0].timestamp, 1);
        assert_eq!(aus[1].timestamp, 2);
    }

    #[test]
    fn reassemble_video_accepts_a_zero_size_stap_a_and_bounds_its_prefix() {
        let aus = reassemble_video(&[rtp(0, 1, true, &[0x18, 0x00, 0x00])], UnitHead::First)
            .expect("a zero-size aggregate entry is accepted")
            .units;
        assert_eq!(aus.len(), 1);

        match reassemble_video(&[rtp(0, 1, true, &[0x18, 0x00])], UnitHead::First) {
            Err(Error::BufferTooShort(e)) => assert_eq!(e.what, "STAP-A size prefix"),
            _ => panic!("expected the truncated STAP-A prefix"),
        }
    }

    #[test]
    fn reassemble_video_bounds_the_fu_a_header() {
        let aus = reassemble_video(&[rtp(0, 1, true, &[0x7C, 0xC5])], UnitHead::First)
            .expect("a start+end fragment with an empty body is valid")
            .units;
        assert_eq!(aus.len(), 1);
        assert_eq!(aus[0].data, alloc::vec![0, 0, 0, 1, 0x65]);

        match reassemble_video(&[rtp(0, 1, true, &[0x7C])], UnitHead::First) {
            Err(Error::BufferTooShort(e)) => assert_eq!(e.what, "FU-A header"),
            _ => panic!("expected the missing FU header"),
        }
    }

    fn audio_payload(headers_bits: u16, headers: &[u16], body: &[u8]) -> Vec<u8> {
        let mut p = headers_bits.to_be_bytes().to_vec();
        for h in headers {
            p.extend_from_slice(&h.to_be_bytes());
        }
        p.extend_from_slice(body);
        p
    }

    #[test]
    fn reassemble_audio_reads_every_au_header() {
        let payload = audio_payload(
            48,
            &[(2u16) << aac::INDEX_LENGTH; 3],
            &[0x00, 0x10, 0x21, 0x22, 0x31, 0x32, 0x41, 0x42],
        );
        let aus = reassemble_audio(&[rtp(0, 1, true, &payload)]).expect("three AUs");
        assert_eq!(aus.len(), 3, "48 header bits declare exactly three AUs");
        assert_eq!(aus[0].data, alloc::vec![0x00, 0x10]);
        assert_eq!(aus[1].data, alloc::vec![0x21, 0x22]);
        assert_eq!(aus[2].data, alloc::vec![0x31, 0x32]);
    }

    #[test]
    fn reassemble_audio_bounds_the_headers_length_field() {
        let aus = reassemble_audio(&[rtp(0, 1, true, &[0, 0])])
            .expect("a headers-length-only packet carries no AU");
        assert!(aus.is_empty());

        match reassemble_audio(&[rtp(0, 1, true, &[0])]) {
            Err(Error::BufferTooShort(e)) => assert_eq!(e.what, "AAC AU-headers-length"),
            _ => panic!("expected the short headers length"),
        }
    }

    #[test]
    fn reassemble_audio_accepts_headers_exactly_filling_the_payload() {
        let payload = audio_payload(16, &[(2u16) << aac::INDEX_LENGTH], &[]);
        assert_eq!(payload.len(), 4);
        let aus = reassemble_audio(&[rtp(0, 1, true, &payload)])
            .expect("headers ending exactly at the payload end are valid");
        assert!(aus.is_empty(), "no AU bytes followed the headers");
    }

    #[test]
    fn reassemble_audio_restarts_on_a_size_mismatch() {
        let first = audio_payload(16, &[(100u16) << aac::INDEX_LENGTH], &[0xAA; 60]);
        let second = audio_payload(16, &[(80u16) << aac::INDEX_LENGTH], &[0xBB; 80]);
        let aus = reassemble_audio(&[rtp(0, 1, false, &first), rtp(1, 1, true, &second)])
            .expect("reassemble");
        assert_eq!(
            aus.len(),
            1,
            "the size-100 AU is dropped, the size-80 one kept"
        );
        assert_eq!(aus[0].data, alloc::vec![0xBB; 80]);
    }

    #[test]
    fn reassemble_audio_drops_a_partial_au_when_the_timestamp_changes() {
        let partial = audio_payload(16, &[(4u16) << aac::INDEX_LENGTH], &[0xAA; 2]);
        let complete = audio_payload(16, &[(4u16) << aac::INDEX_LENGTH], &[0xBB; 4]);
        let aus = reassemble_audio(&[rtp(0, 1, false, &partial), rtp(1, 2, true, &complete)])
            .expect("reassemble");
        assert_eq!(aus.len(), 1);
        assert_eq!(aus[0].timestamp, 2);
        assert_eq!(aus[0].data, alloc::vec![0xBB; 4]);
    }

    #[test]
    fn map_rtp_error_keeps_the_offending_field_and_value() {
        match map_rtp_error(rtp_packet::Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(12, 10, "RTP fixed header"),
        )) {
            Error::BufferTooShort(e) => {
                assert_eq!((e.need, e.have), (12, 10));
                assert_eq!(e.what, "RTP fixed header");
            }
            other => panic!("expected BufferTooShort, got {other:?}"),
        }
        match map_rtp_error(rtp_packet::Error::UnsupportedVersion(
            broadcast_core::error::UnsupportedVersion::new("RTP", 1),
        )) {
            Error::InvalidValue(e) => {
                assert_eq!(e.field, "rtp_version");
                assert_eq!(e.value, 1);
            }
            other => panic!("expected the version rejection, got {other:?}"),
        }
        match map_rtp_error(rtp_packet::Error::InvalidValue(InvalidValue::new(
            "csrc", 9, "too many",
        ))) {
            Error::InvalidValue(e) => {
                assert_eq!(e.field, "csrc");
                assert_eq!(e.value, 9);
            }
            other => panic!("expected InvalidValue, got {other:?}"),
        }
        match map_rtp_error(rtp_packet::Error::invalid_padding(0, "zero")) {
            Error::InvalidValue(e) => {
                assert_eq!(e.field, "rtp_padding");
                assert_eq!(e.value, 0);
            }
            other => panic!("expected the padding rejection, got {other:?}"),
        }
        match map_rtp_error(rtp_packet::Error::extension_not_word_aligned(3)) {
            Error::InvalidValue(e) => {
                assert_eq!(e.field, "rtp_extension_length");
                assert_eq!(e.value, 3);
            }
            other => panic!("expected the extension rejection, got {other:?}"),
        }
    }

    #[test]
    fn base64_decode_reports_the_offending_byte() {
        match base64_decode("@@@") {
            Err(Error::InvalidValue(e)) => {
                assert_eq!(e.field, "base64");
                assert_eq!(e.value, u64::from(b'@'));
            }
            other => panic!("expected an invalid-byte rejection, got {other:?}"),
        }
    }
}
