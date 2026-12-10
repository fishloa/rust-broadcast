//! MPEG-2 Program Stream streaming demuxer - the PS input side of the
//! any-to-any container hub.
//!
//! [`StreamingPsDemux`] is a [`Stage`] over [`mpeg_ps::PsScanner`]: it is fed
//! the Program Stream in pieces and emits the hub's [`DemuxEvent`] vocabulary
//! (track additions and one [`Sample`] per completed access unit) as each PES
//! packet / access unit completes. It never holds the input: the scanner holds
//! at most one incomplete PES, and each elementary stream holds one access unit
//! of lookahead (the sample's duration is the gap to the next decode time).
//!
//! Pipeline: PS pack layer ([`mpeg_ps`]) -> per-`stream_id` PES reassembly
//! ([`mpeg_pes`]) -> codec-config recovery (H.264 in-band SPS/PPS -> `avcC`,
//! MPEG-2 `sequence_header()`, AC-3 syncframe BSI -> `dac3`, MPEG audio frame
//! header -> `esds`) -> length-prefixed video / raw audio samples.
//!
//! Unlike a Transport Stream, a Program Stream carries no PMT here: the fixture
//! has no [`ProgramStreamMap`](mpeg_ps::ProgramStreamMap), so elementary streams
//! are mapped by `stream_id` (ISO/IEC 13818-1 Table 2-22): video from the video
//! range 0xE0-0xEF, MPEG-1/2 audio from the audio range 0xC0-0xDF (frames
//! carried directly in the PES payload, cut by their own frame length, the
//! unfinished tail of at most one frame held between PES packets), other audio
//! from `private_stream_1` (0xBD). A PSM, when present,
//! restricts the set to the elementary streams it lists. Unknown `stream_id`s
//! are skipped, never fatal.
//!
//! A `private_stream_1` `stream_id` is a *container*: it multiplexes several
//! independent substreams (AC-3, DTS, LPCM, subpictures), told apart by the
//! `substream_id` byte at the front of each PES payload's substream
//! header. Elementary streams are therefore keyed by `(stream_id,
//! substream_id)`. A substream is carried only when its own bytes identify it
//! as AC-3: the syncword is looked for at the header's
//! `first_access_unit_pointer`, and the DTS (`0x88..=0x8F`), LPCM
//! (`0xA0..=0xA7`) and subpicture (`0x20..=0x3F`) substream ids are skipped
//! explicitly rather than concatenated into the AC-3 track beside them.
//!
//! A PS also does not stamp every frame: one PES packet concatenates several
//! access units and carries a PTS/DTS only for the first one. Video access units
//! are therefore recovered incrementally by
//! [`broadcast_bitstream::au::AccessUnitSplitter`] (a boundary is a new picture, from
//! `first_mb_in_slice` as well as from an access-unit delimiter - an AUD is
//! *optional* in H.264 and absent from most PS captures), and MPEG-2 pictures by
//! their `picture_start_code` (`0x00000100`, ISO/IEC 13818-2 §6.2.3). Audio is
//! split into AC-3 syncframes by walking each frame's declared length rather
//! than scanning for the next syncword. Timing is anchored off the PES-level
//! PTS/DTS that are present and the constant frame duration derived from the
//! stamped decode timestamps.
//!
//! HEVC / DTS / other codecs are not carried here (skipped, never fatal).
//!
//! # Damaged input
//!
//! Best-effort by default: a damaged input plays as far as it can. A damaged
//! pack header, an unparsable PES, a PES length that overruns a pack boundary
//! and a truncated tail are reported as [`DemuxEvent::InputDegraded`]; the
//! scanner resynchronises on the next `pack_start_code` and every stream's
//! splitter is re-anchored so the timeline after the damage stays monotonic.
//! The errors that remain are: an MPEG-1 pack header
//! (`mpeg_ps::Error::Mpeg1NotSupported`, a format this crate does not
//! demux), a PES longer than the caller's `PsLimits::max_pes_bytes`, the
//! caller's held-sample cap, the Annex B splitter's open-NAL cap, and an input
//! in which no pack ever parsed (`finish` returns the scanner's first error:
//! playback is impossible).
//!
//! # Spec
//!
//! - **Program Stream framing (pack header / system header / PSM)**: ISO/IEC
//!   13818-1 (ITU-T H.222.0) §2.5 - via [`mpeg_ps`].
//! - **PES reassembly + PTS/DTS**: ISO/IEC 13818-1 §2.4.3.6 / §2.4.3.7 (via
//!   [`mpeg_pes`], 33-bit @ 90 kHz).
//! - **`stream_id` assignment**: ISO/IEC 13818-1 Table 2-22.
//! - **AC-3 in `private_stream_1`**: ETSI TS 101 154 - the 4-byte substream
//!   header (`substream_id` + `number_of_frames` + `first_access_unit_pointer`)
//!   precedes the AC-3 syncframes.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::vec::Vec;
use core::num::NonZeroU32;

use broadcast_core::damage::{Damage, DamageKind, DamagePolicy, Severity};

use broadcast_core::range::ByteRange;
use broadcast_core::stage::Instant;
use broadcast_core::stage::Stage;
use broadcast_core::timescale::Timescale;
use mpeg_ps::private_stream::{PrivateStream1Header, SubstreamId};
use mpeg_ps::{PsEvent, PsLimits, PsScanner};

use crate::demux_damage;
use crate::display_track::{SpsTracker, TrackCodec};
use crate::error::{Error, Result};
use crate::ir::{
    DemuxEvent, DisplayGeometry, EventProvenance, InputDegradation, Sample, SampleFlags, TrackSpec,
};
use crate::mpeg2_display::Mpeg2DisplayTracker;
use crate::pipeline::CodecConfig;
use broadcast_bitstream::Mpeg2SeqHeader;
use broadcast_bitstream::ac3_syncframe::{
    AC3_SAMPLES_PER_SYNCFRAME, AC3_SYNCWORD_WIRE_BYTES, Ac3SyncframeInfo,
};
use broadcast_bitstream::annexb::iter_annexb_nals;
use broadcast_bitstream::au::AccessUnitSplitter;
use broadcast_bitstream::frame::{MpegAudioSync, split_frames_with_tail};
use broadcast_bitstream::h262::mpeg2_is_sync;
use broadcast_bitstream::nal::{
    AVC_NAL_PPS, AVC_NAL_SPS, NAL_TYPE_MASK, NalCodec, is_idr_nal, parameter_set_is_valid,
};
use broadcast_bitstream::{MpegAudioFrameHeader, MpegAudioVersion};
use broadcast_common::modular::Unwrapper;
use broadcast_core::ids::TrackId;
use isobmff::avc_config::AVCConfigurationBox;
use isobmff::nalu_types::{AvcPps, AvcSps};

// -- stream_id -> codec (ISO/IEC 13818-1 Table 2-22) --------------------------

/// Low bound of the H.264/video `stream_id` range (`1110 xxxx`, 0xE0-0xEF).
const STREAM_ID_VIDEO_LO: u8 = 0xE0;
/// High bound of the video `stream_id` range.
const STREAM_ID_VIDEO_HI: u8 = 0xEF;
/// Low bound of the MPEG-1/2 audio `stream_id` range (`110x xxxx`, 0xC0-0xDF).
const STREAM_ID_AUDIO_LO: u8 = 0xC0;
/// High bound of the MPEG audio `stream_id` range.
const STREAM_ID_AUDIO_HI: u8 = 0xDF;
/// `private_stream_1` `stream_id` - carries user-private payloads, in practice
/// AC-3/E-AC-3/DTS/LPCM audio and subpictures (Table 2-22; H.222.0 §2.4.3.7
/// makes its `PES_packet_data_byte`s "user definable").
const STREAM_ID_PRIVATE_1: u8 = 0xBD;

/// The `substream_id` value used for a `stream_id` that is not a substream
/// container.
/// Audio substream ids start here (`0x80`); below it nothing is AC-3.
const SUBSTREAM_ID_AUDIO_LO: u8 = 0x80;
const SUBSTREAM_ID_NONE: SubstreamId = SubstreamId::Reserved(0);

/// Byte width of a start code: the `00 00 01` prefix plus its type byte.
const START_CODE_LEN: usize = core::mem::size_of::<u32>();

/// Byte offset of a start code's type byte within `00 00 01 xx`.
const START_CODE_BYTE_OFFSET: usize = core::mem::size_of::<u32>() - 1;

/// Samples a decode-time gap can be derived from.
const SAMPLES_PER_DURATION: usize = 2;

/// The video clock: 90 kHz, the PES/PS timestamp timescale
/// (ISO/IEC 13818-1 §2.4.3.7).
const VIDEO_TIMESCALE: Timescale = broadcast_core::timescale!(crate::rtp::VIDEO_CLOCK_RATE);

/// The caller's hostile-input bounds for [`StreamingPsDemux`].
///
/// Every bound is a cap on what one elementary stream may hold: a conformant
/// stream resolves its config in its first access unit and announces at
/// once, so the bounds are reached only by damaged or hostile input. There is
/// no default: the caller states each one. Reaching a bound is never fatal:
/// the stream that cannot proceed is reported as a [`Damage`] and dropped, and
/// the other streams play on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PsDemuxLimits {
    /// Largest elementary-stream prefix examined while a stream's codec or
    /// config is still undecided: the video probe, and the AC-3 bytes searched
    /// for a first syncframe. An AC-3 substream with no syncframe within it is
    /// dropped.
    pub max_probe_bytes: usize,
    /// Most samples (access units) one elementary stream may hold before its
    /// track is announced. Track order is first-seen order, so a stream that
    /// configures waits for the streams seen before it; past this bound the
    /// earlier streams that have not configured are dropped, and a stream that
    /// cannot configure itself is dropped.
    pub max_held_samples: usize,
    /// Most bytes of access units one elementary stream may hold before its
    /// track is announced, enforced as [`Self::max_held_samples`] is.
    pub max_held_bytes: usize,
    /// Most bytes all elementary streams together may hold before their tracks
    /// are announced, each held sample charged its record as well as its
    /// payload. Past it the stream that grew the hold is dropped and reported
    /// and the others play on.
    pub max_total_held_bytes: usize,
    /// Most distinct elementary streams tracked; one past it shares a single
    /// skipped stream, so what it carries is dropped and reported.
    pub max_streams: usize,
    /// Largest single access unit: one H.264 NAL or access unit still open,
    /// or one MPEG-2 picture without its next `picture_start_code`. A larger
    /// unit is dropped and the stream resynchronises on the next unit.
    pub max_unit_bytes: usize,
    /// The duration, in 90 kHz ticks, given to a video sample when fewer than
    /// two decode timestamps are known to measure one from.
    pub fallback_frame_duration: u32,
    /// The PES scanner's own bounds.
    pub scanner: PsLimits,
}

/// Codec class recovered from a `stream_id`. Data-carrying dispatch discriminant,
/// not a spec label enum - hence no `name()`/`Display` (see the
/// `workspace-guards/tests/guards/label.rs` policy).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Codec {
    /// A `stream_id` in the video range (Table 2-22, 0xE0-0xEF). This range
    /// carries H.264 *or* MPEG-2 video (or other video codecs this demuxer
    /// doesn't support) indistinguishably by `stream_id` alone - the actual
    /// codec is decided by probing the elementary bytes (C6, #1009).
    Video,
    /// A `private_stream_1` (0xBD) PES: a container for several substreams,
    /// each identified by the first byte of its substream header. Resolved
    /// per substream by [`Codec::classify_private1`] into [`Codec::Ac3`] or
    /// [`Codec::Skipped`].
    Private,
    Ac3,
    /// A `stream_id` in the audio range (Table 2-22, 0xC0-0xDF): MPEG-1/2
    /// audio frames carried directly in the PES payload.
    MpegAudio,
    /// A substream this demuxer does not carry. Skipped, never fatal - it
    /// produces no track and accumulates no bytes.
    Skipped,
}

impl Codec {
    /// Map a PES `stream_id` to a supported [`Codec`] *without* inspecting the
    /// payload, or `None` for a `stream_id` this demuxer never carries.
    fn from_stream_id(stream_id: u8) -> Option<Self> {
        match stream_id {
            STREAM_ID_VIDEO_LO..=STREAM_ID_VIDEO_HI => Some(Codec::Video),
            STREAM_ID_AUDIO_LO..=STREAM_ID_AUDIO_HI => Some(Codec::MpegAudio),
            STREAM_ID_PRIVATE_1 => Some(Codec::Private),
            _ => None,
        }
    }

    /// Classify one `private_stream_1` substream from its header and the payload
    /// that follows it, or `None` to skip it.
    fn classify_private1(header: &PrivateStream1Header, payload: &[u8]) -> Option<Self> {
        if skips_substream(header.substream_id) {
            return None;
        }
        let offset = header.first_access_unit_offset();
        let probe = payload.get(offset..)?;
        if probe.len() < AC3_SYNCWORD_WIRE_BYTES.len()
            || !probe.starts_with(&AC3_SYNCWORD_WIRE_BYTES)
        {
            return None;
        }
        Some(Codec::Ac3)
    }
}

/// True for a substream this demuxer never carries: subpictures, DTS and LPCM
/// by their id range, and any id below the audio ids (`0x80`).
fn skips_substream(id: SubstreamId) -> bool {
    match id {
        SubstreamId::Ac3(_) => false,
        SubstreamId::Reserved(raw) => raw < SUBSTREAM_ID_AUDIO_LO,
        _ => true,
    }
}

/// Identifies one elementary stream inside the program stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct StreamKey {
    stream_id: u8,
    /// The `private_stream_1` `substream_id`; meaningless (and
    /// [`SUBSTREAM_ID_NONE`]) for a `stream_id` that is not a
    /// substream container.
    substream_id: SubstreamId,
}

/// A PES-level timestamp anchored at a byte offset within a reassembled
/// elementary stream, already wrap-unrolled (90 kHz).
#[derive(Debug, Clone, Copy)]
struct Stamp {
    offset: u64,
    pts: Option<i128>,
    dts: Option<i128>,
}

/// A streaming MPEG-1/2 Program Stream demuxer.
///
/// Feed it bytes with [`Stage::feed`]; drain [`DemuxEvent`]s with
/// [`Stage::poll`]; call [`Stage::finish`] at end of input so the trailing
/// access unit and any pending samples are released.
pub struct StreamingPsDemux {
    scanner: PsScanner,
    state: DemuxState,
    finished: bool,
    /// Total bytes fed, for absolute degradation positions.
    fed: u64,
    /// What each [`Damage`] this demuxer publishes means to the caller.
    damage_policy: DamagePolicy,
}

impl StreamingPsDemux {
    /// A demuxer bounded by the caller's `limits`.
    #[must_use]
    pub fn new(limits: PsDemuxLimits) -> Self {
        Self {
            scanner: PsScanner::new(limits.scanner),
            state: DemuxState::new(limits),
            finished: false,
            fed: 0,
            damage_policy: DamagePolicy::default(),
        }
    }

    /// Set what each damage report this demuxer publishes means: the default
    /// reports everything and fails on nothing.
    #[must_use]
    pub fn with_damage_policy(mut self, damage_policy: DamagePolicy) -> Self {
        self.damage_policy = damage_policy;
        self
    }

    /// Drain every unit the scanner has ready, then hand the reports it
    /// queued to the caller's policy.
    fn drain(&mut self) -> Result<()> {
        let from = self.state.events.len();
        self.drain_units()?;
        demux_damage::admit_new(&self.state.events, &self.damage_policy, from)
    }

    /// Report the bytes the input left incomplete at end of stream: a tail
    /// that ends inside a pack (or a PES) is dropped, never silently.
    fn report_tail(&mut self) {
        let have = self.scanner.buffered_len();
        let Ok(have) = u64::try_from(have) else {
            return;
        };
        if have == 0 {
            return;
        }
        let position = self.fed.saturating_sub(have);
        self.state.events.push_back(DemuxEvent::input_degraded(
            None,
            InputDegradation::TruncatedUnit { position },
            EventProvenance::default(),
        ));
        self.state.events.push_back(DemuxEvent::damage(
            Damage::new(
                DamageKind::InputTruncated,
                Severity::Degraded,
                "Program Stream pack",
            )
            .with_byte_range(ByteRange::new(position, have)),
        ));
    }

    fn drain_units(&mut self) -> Result<()> {
        loop {
            let buffered = self.scanner.buffered_len();
            let position = self.fed.saturating_sub(buffered as u64);
            let Some(event) = self.scanner.poll()? else {
                break;
            };
            match event {
                PsEvent::Pack(header) => {
                    self.state.packs_seen += 1;
                    let _ = header;
                }
                PsEvent::SystemHeader(_) => {}
                PsEvent::ProgramStreamMap(map) => self.state.on_psm(&map),
                PsEvent::Pes { stream_id, packet } => {
                    self.state.on_pes(stream_id, packet, position)?;
                }
                PsEvent::Resync { skipped } => {
                    self.state.on_resync(position, skipped);
                }
                PsEvent::End => {}
                _ => {}
            }
        }
        let mut findings = broadcast_bitstream::Findings::new();
        for stream in &mut self.state.streams {
            findings.absorb(stream.take_findings());
            self.state
                .events
                .extend(stream.reports.drain(..).map(DemuxEvent::damage));
        }
        for finding in findings.into_vec() {
            self.state
                .events
                .push_back(DemuxEvent::damage(Damage::from(finding)));
        }
        Ok(())
    }
}

impl Stage for StreamingPsDemux {
    type In<'a> = &'a [u8];
    type Out = DemuxEvent;
    type Error = Error;

    fn feed(&mut self, input: &'_ [u8], _now: Instant) -> Result<()> {
        if self.finished {
            return Ok(());
        }
        self.fed += input.len() as u64;
        self.scanner.feed(input);
        self.drain()
    }

    fn poll(&mut self) -> Option<DemuxEvent> {
        self.state.events.pop_front()
    }

    fn finish(&mut self) -> Result<()> {
        if self.finished {
            return Ok(());
        }
        let from = self.state.events.len();
        self.scanner.finish();
        self.drain_units()?;
        if self.state.packs_seen == 0
            && let Some(error) = self.scanner.first_error()
        {
            return Err(Error::Ps(error.clone()));
        }
        self.report_tail();
        self.state.finish_streams()?;
        self.finished = true;
        demux_damage::admit_new(&self.state.events, &self.damage_policy, from)
    }
}

/// Everything the demuxer owns except the byte scanner.
struct DemuxState {
    events: VecDeque<DemuxEvent>,
    streams: Vec<Stream>,
    by_key: BTreeMap<StreamKey, usize>,
    overflow: Option<usize>,
    next_track: TrackId,
    /// Streams below this index have announced (or can never announce): the
    /// track order is first-seen order, as the whole-buffer demuxer's was.
    announce_cursor: usize,
    limits: PsDemuxLimits,
    packs_seen: u64,
    /// When a Program Stream Map is present, the elementary streams it lists.
    psm_ids: Option<BTreeSet<u8>>,
}

impl DemuxState {
    fn new(limits: PsDemuxLimits) -> Self {
        Self {
            events: VecDeque::new(),
            streams: Vec::new(),
            by_key: BTreeMap::new(),
            overflow: None,
            next_track: TrackId::new(1),
            announce_cursor: 0,
            limits,
            packs_seen: 0,
            psm_ids: None,
        }
    }

    fn on_psm(&mut self, map: &mpeg_ps::ProgramStreamMap<'_>) {
        self.psm_ids = Some(
            map.elementary_stream_map
                .iter()
                .map(|entry| entry.elementary_stream_id)
                .collect(),
        );
    }

    fn on_resync(&mut self, position: u64, skipped: u64) {
        for stream in &mut self.streams {
            stream.reanchor();
        }
        self.events.push_back(DemuxEvent::input_degraded(
            None,
            InputDegradation::MalformedUnit { position },
            EventProvenance::default(),
        ));
        let range = ByteRange::new(position, skipped);
        self.events.push_back(DemuxEvent::damage(
            Damage::new(
                DamageKind::Resynchronised,
                Severity::Degraded,
                "Program Stream pack",
            )
            .with_byte_range(range),
        ));
    }

    fn stream_index(&mut self, key: StreamKey) -> usize {
        if let Some(&index) = self.by_key.get(&key) {
            return index;
        }
        if self.streams.len() >= self.limits.max_streams {
            return self.overflow_stream();
        }
        let index = self.streams.len();
        let (codec, body) = if key.stream_id == STREAM_ID_PRIVATE_1 {
            (Codec::Private, Body::Ac3(Ac3State::new()))
        } else if matches!(Codec::from_stream_id(key.stream_id), Some(Codec::MpegAudio)) {
            (Codec::MpegAudio, Body::MpegAudio(MpegAudioState::new()))
        } else {
            (Codec::Video, Body::VideoProbe(Vec::new()))
        };
        self.streams.push(Stream::new(codec, body));
        self.by_key.insert(key, index);
        index
    }

    fn overflow_stream(&mut self) -> usize {
        if let Some(index) = self.overflow {
            return index;
        }
        let index = self.streams.len();
        let mut stream = Stream::new(Codec::Video, Body::Skipped);
        stream.abandon();
        self.streams.push(stream);
        self.overflow = Some(index);
        self.events.push_back(DemuxEvent::damage(Damage::new(
            DamageKind::LimitReached,
            Severity::Degraded,
            "Program Stream elementary streams past the caller's stream limit",
        )));
        index
    }

    fn on_pes(&mut self, stream_id: u8, packet: &[u8], position: u64) -> Result<()> {
        let Some(codec) = Codec::from_stream_id(stream_id) else {
            return Ok(());
        };
        if let Some(ids) = &self.psm_ids
            && !ids.contains(&stream_id)
        {
            return Ok(());
        }
        let pes = match mpeg_pes::PesPacket::parse(packet) {
            Ok(pes) => pes,
            Err(_) => {
                self.events.push_back(DemuxEvent::input_degraded(
                    None,
                    InputDegradation::MalformedUnit { position },
                    EventProvenance::default(),
                ));
                let len = u64::try_from(packet.len()).unwrap_or(u64::MAX);
                self.events.push_back(DemuxEvent::damage(
                    Damage::new(
                        DamageKind::MediaUnitDropped,
                        Severity::Degraded,
                        "PES packet",
                    )
                    .with_byte_range(ByteRange::new(position, len)),
                ));
                return Ok(());
            }
        };
        let (pts, dts) = pes
            .header
            .as_ref()
            .map(|header| {
                (
                    header.pts.map(|pts| pts.ticks()),
                    header.dts.map(|dts| dts.ticks()),
                )
            })
            .unwrap_or((None, None));
        match codec {
            Codec::Video => {
                if pes.payload.is_empty() {
                    return Ok(());
                }
                let key = StreamKey {
                    stream_id,
                    substream_id: SUBSTREAM_ID_NONE,
                };
                let index = self.stream_index(key);
                self.streams[index].findings_base = position;
                self.streams[index].push_video(pes.payload, pts, dts, &self.limits)?;
                self.try_announce();
                self.enforce_hold(index);
                Ok(())
            }
            Codec::MpegAudio => {
                if pes.payload.is_empty() {
                    return Ok(());
                }
                let key = StreamKey {
                    stream_id,
                    substream_id: SUBSTREAM_ID_NONE,
                };
                let index = self.stream_index(key);
                self.streams[index].findings_base = position;
                self.streams[index].push_mpeg_audio(pes.payload, pts, dts, &self.limits)?;
                self.try_announce();
                self.enforce_hold(index);
                Ok(())
            }
            Codec::Private => self.on_private_pes(stream_id, &pes, pts, dts),
            Codec::Ac3 | Codec::Skipped => Ok(()),
        }
    }

    fn on_private_pes(
        &mut self,
        stream_id: u8,
        pes: &mpeg_pes::PesPacket<'_>,
        pts: Option<u64>,
        dts: Option<u64>,
    ) -> Result<()> {
        let Ok((header, body)) = PrivateStream1Header::split(pes.payload) else {
            return Ok(());
        };
        let key = StreamKey {
            stream_id,
            substream_id: header.substream_id,
        };
        let index = self.stream_index(key);
        let stream = &mut self.streams[index];
        if stream.codec == Codec::Private {
            if skips_substream(header.substream_id) {
                stream.codec = Codec::Skipped;
                stream.resolved = true;
                self.try_announce();
                return Ok(());
            }
            match Codec::classify_private1(&header, body) {
                Some(codec) => stream.codec = codec,
                None if header.is_consistent(pes.payload.len()) => {}
                None => {
                    self.try_announce();
                    return Ok(());
                }
            }
        }
        if stream.codec != Codec::Ac3 {
            self.try_announce();
            return Ok(());
        }
        let body = if stream.es_len == 0 && header.is_consistent(pes.payload.len()) {
            let prefix = header.first_access_unit_offset().min(body.len());
            &body[prefix..]
        } else {
            body
        };
        if !body.is_empty() {
            let stream = &mut self.streams[index];
            stream.push_ac3(body, pts, dts, &self.limits)?;
        }
        self.try_announce();
        self.enforce_hold(index);
        Ok(())
    }

    /// Announce every stream whose config has resolved, in first-seen order.
    fn try_announce(&mut self) {
        loop {
            let index = self.announce_cursor;
            let Some(stream) = self.streams.get_mut(index) else {
                break;
            };
            if stream.announced {
                self.announce_cursor += 1;
                continue;
            }
            if stream.resolved && stream.track_id.is_none() {
                self.announce_cursor += 1;
                continue;
            }
            if !stream.config_ready() {
                break;
            }
            let track_id = self.next_track;
            match crate::ir::following_track_id(track_id) {
                Ok(next) => self.next_track = next,
                Err(overflow) => {
                    self.events.push_back(DemuxEvent::damage(
                        Damage::new(
                            DamageKind::TrackDropped,
                            Severity::Degraded,
                            "Program Stream track",
                        )
                        .with_cause(overflow.into()),
                    ));
                    break;
                }
            }
            let Some(spec) = stream.build_spec(track_id) else {
                break;
            };
            stream.track_id = Some(track_id);
            stream.announced = true;
            self.events.push_back(DemuxEvent::TrackAdded(spec));
            while let Some(sample) = stream.pending.pop_front() {
                self.events.push_back(DemuxEvent::sample(track_id, sample));
            }
            self.announce_cursor += 1;
        }
        self.flush_announced();
    }

    /// Move every announced stream's pending samples into the event queue.
    fn flush_announced(&mut self) {
        for stream in &mut self.streams {
            let Some(track_id) = stream.track_id else {
                continue;
            };
            if !stream.announced {
                continue;
            }
            while let Some(sample) = stream.pending.pop_front() {
                self.events.push_back(DemuxEvent::sample(track_id, sample));
            }
        }
    }

    /// Keep what the stream at `index` holds before its announcement within
    /// the caller's [`PsDemuxLimits`]: past the bound, the earlier streams it
    /// waits for are dropped, and then the stream itself when it still cannot
    /// announce.
    fn enforce_hold(&mut self, index: usize) {
        let Some(stream) = self.streams.get(index) else {
            return;
        };
        if stream.announced || stream.resolved {
            return;
        }
        let total = self
            .streams
            .iter()
            .filter(|held| !held.announced && !held.resolved)
            .fold(0usize, |sum, held| sum.saturating_add(held.held_cost()));
        if total > self.limits.max_total_held_bytes {
            self.abandon(index);
            self.try_announce();
            return;
        }
        if !stream.over_hold(&self.limits) {
            return;
        }
        if stream.config_ready() {
            for blocking in self.announce_cursor..index {
                let head = &self.streams[blocking];
                if !head.announced && !head.resolved {
                    self.abandon(blocking);
                }
            }
            self.try_announce();
        }
        let stream = &self.streams[index];
        if !stream.announced && !stream.resolved && stream.over_hold(&self.limits) {
            self.abandon(index);
            self.try_announce();
        }
    }

    /// Drop a stream that will not be announced, and say so.
    fn abandon(&mut self, index: usize) {
        self.streams[index].abandon();
        self.events.push_back(DemuxEvent::damage(Damage::new(
            DamageKind::TrackDropped,
            Severity::Degraded,
            "Program Stream elementary stream held past the caller's limit before its track was announced",
        )));
    }

    fn finish_streams(&mut self) -> Result<()> {
        for stream in &mut self.streams {
            stream.finish(&self.limits)?;
        }
        self.try_announce();
        for stream in &mut self.streams {
            if !stream.announced && !stream.config_ready() {
                stream.resolved = true;
            }
        }
        self.try_announce();
        // Samples of a track that never resolved cannot be emitted; the
        // whole-buffer demuxer dropped them too.
        Ok(())
    }
}

/// One elementary stream discovered by its [`StreamKey`].
struct Stream {
    codec: Codec,
    body: Body,
    /// Bytes of the reassembled elementary stream appended so far.
    es_len: u64,
    /// PES-level stamps not yet applied, ordered by stream offset.
    stamps: VecDeque<Stamp>,
    /// The stream's one unrolled 33-bit timeline: the last raw stamp it saw
    /// (the DTS, or the PTS of a PTS-only PES) and its unrolled value.
    clock: Unwrapper,
    track_id: Option<TrackId>,
    announced: bool,
    /// No track will ever be produced for this stream.
    resolved: bool,
    pending: HeldSamples,
    video: VideoTiming,
    ac3_info: Option<Ac3SyncframeInfo>,
    mpeg_audio_info: Option<MpegAudioFrameHeader>,
    audio_timescale: Timescale,
    audio_next_dts: Option<i64>,
    audio_anchor_wire90: i128,
    audio_ticks_since_anchor: i64,
    /// Structures a bitstream parser skipped on this stream's bytes.
    findings: broadcast_bitstream::Findings,
    /// Input position of the PES whose bytes produced the current findings.
    findings_base: u64,
    /// Damage this stream met that the demuxer has not yet published.
    reports: Vec<Damage>,
}

/// The samples one stream holds until its track is announced, with their
/// byte total.
struct HeldSamples {
    samples: VecDeque<Sample>,
    bytes: usize,
}

impl HeldSamples {
    fn new() -> Self {
        Self {
            samples: VecDeque::new(),
            bytes: 0,
        }
    }

    fn push_back(&mut self, sample: Sample) {
        self.bytes = self.bytes.saturating_add(sample.data.len());
        self.samples.push_back(sample);
    }

    fn pop_front(&mut self) -> Option<Sample> {
        let sample = self.samples.pop_front()?;
        self.bytes = self.bytes.saturating_sub(sample.data.len());
        Some(sample)
    }

    fn len(&self) -> usize {
        self.samples.len()
    }

    fn clear(&mut self) {
        self.samples.clear();
        self.bytes = 0;
    }
}

impl Stream {
    fn new(codec: Codec, body: Body) -> Self {
        Self {
            codec,
            body,
            es_len: 0,
            stamps: VecDeque::new(),
            clock: Unwrapper::new(broadcast_common::clock33::PTS_SPACE),
            track_id: None,
            announced: false,
            resolved: false,
            pending: HeldSamples::new(),
            video: VideoTiming::new(),
            ac3_info: None,
            mpeg_audio_info: None,
            audio_timescale: VIDEO_TIMESCALE,
            audio_next_dts: None,
            audio_anchor_wire90: 0,
            audio_ticks_since_anchor: 0,
            findings: broadcast_bitstream::Findings::new(),
            findings_base: 0,
            reports: Vec::new(),
        }
    }

    /// What the stream holds before its announcement, counting each held
    /// sample's record as well as its payload.
    fn held_cost(&self) -> usize {
        let samples = self
            .pending
            .len()
            .saturating_add(self.video.units.len())
            .saturating_add(self.video.ready.len());
        let probe = match &self.body {
            Body::VideoProbe(probe) => probe.len(),
            Body::Ac3(state) => state.buf.len().saturating_sub(state.start),
            _ => 0,
        };
        self.pending
            .bytes
            .saturating_add(self.video.held_bytes)
            .saturating_add(probe)
            .saturating_add(samples.saturating_mul(core::mem::size_of::<Sample>()))
    }

    /// Whether the stream holds more than the caller allows before its track
    /// is announced.
    fn over_hold(&self, limits: &PsDemuxLimits) -> bool {
        let samples = self
            .pending
            .len()
            .saturating_add(self.video.units.len())
            .saturating_add(self.video.ready.len());
        let bytes = self.pending.bytes.saturating_add(self.video.held_bytes);
        samples > limits.max_held_samples || bytes > limits.max_held_bytes
    }

    /// Give the stream up: it will produce no track, and nothing it carries
    /// later is kept.
    fn abandon(&mut self) {
        self.codec = Codec::Skipped;
        self.body = Body::Skipped;
        self.resolved = true;
        self.stamps.clear();
        self.pending.clear();
        self.video.clear_held();
    }

    /// Drop every queued stamp at or before `offset` except the first: the
    /// next unit starts at or after `offset` and takes only the first of them.
    fn prune_stamps(&mut self, offset: u64) {
        let mut first = true;
        self.stamps.retain(|stamp| {
            if stamp.offset > offset {
                return true;
            }
            core::mem::replace(&mut first, false)
        });
    }

    /// Take what the codec splitters on this stream skipped.
    fn take_findings(&mut self) -> broadcast_bitstream::Findings {
        core::mem::take(&mut self.findings)
    }

    /// A container-level resync lost the bytes between the last delivered
    /// unit and the next one: drop the partial elementary-stream state and
    /// re-anchor every splitter's absolute offset to the bytes actually
    /// delivered, so the next PES timestamp is bound to the unit it belongs
    /// to instead of drifting.
    fn reanchor(&mut self) {
        self.stamps.clear();
        let offset = self.es_len;
        match &mut self.body {
            Body::H264(state) => state.reanchor(offset),
            Body::Mpeg2(state) => state.reanchor(offset),
            Body::Ac3(state) => state.reanchor(offset),
            Body::MpegAudio(state) => state.reanchor(offset),
            _ => {}
        }
    }

    /// Queue a PES stamp on the stream's one timeline: the DTS unrolls
    /// against the previous stamp and the PTS sits the wrap-correct signed
    /// distance from it (ISO/IEC 13818-1 §2.4.3.7), so a pair straddling 2^33
    /// keeps its composition offset; a PTS-only stamp unrolls on the same
    /// chain.
    fn push_stamp(&mut self, offset: u64, pts: Option<u64>, dts: Option<u64>) {
        let (pts, dts) = match (pts, dts) {
            (pts, Some(dts)) => {
                let dts_uw = self.unroll(dts);
                let pts_uw = pts.map(|pts| {
                    dts_uw + i128::from(broadcast_common::clock33::signed_distance(dts, pts))
                });
                (pts_uw, Some(dts_uw))
            }
            (Some(pts), None) => (Some(self.unroll(pts)), None),
            (None, None) => return,
        };
        self.stamps.push_back(Stamp { offset, pts, dts });
    }

    fn unroll(&mut self, raw: u64) -> i128 {
        self.clock.unwrap(raw)
    }

    /// The stamp the access unit starting at `offset` carries: the first pending
    /// stamp at or before it, with every later stamp in the same fragment
    /// consumed too (the whole-buffer `assign_stamps` semantics).
    fn take_stamp(&mut self, offset: u64) -> (Option<i128>, Option<i128>) {
        let mut applied: Option<Stamp> = None;
        while let Some(front) = self.stamps.front() {
            if front.offset > offset {
                break;
            }
            let Some(stamp) = self.stamps.pop_front() else {
                break;
            };
            if applied.is_none() {
                applied = Some(stamp);
            }
        }
        applied.map_or((None, None), |stamp| (stamp.pts, stamp.dts))
    }

    fn config_ready(&self) -> bool {
        match &self.body {
            Body::H264(_) => self.video.sps.is_some() && self.video.pps.is_some(),
            Body::Mpeg2(_) => true,
            Body::Ac3(_) => self.ac3_info.is_some(),
            Body::MpegAudio(_) => self.mpeg_audio_info.is_some(),
            Body::VideoProbe(_) | Body::Skipped => false,
        }
    }

    fn build_spec(&self, track_id: TrackId) -> Option<TrackSpec> {
        match &self.body {
            Body::H264(_) => {
                let config = self.video.avc_config()?;
                Some(TrackSpec::new(
                    track_id,
                    VIDEO_TIMESCALE,
                    CodecConfig::Avc {
                        config,
                        width: 0,
                        height: 0,
                    },
                ))
            }
            Body::Mpeg2(state) => Some(TrackSpec::new(
                track_id,
                VIDEO_TIMESCALE,
                CodecConfig::Mpeg2Video {
                    esds: crate::ts_demux::mpeg2_video_esds(),
                    width: state.width,
                    height: state.height,
                },
            )),
            Body::Ac3(_) => {
                let info = self.ac3_info?;
                Some(TrackSpec::new(
                    track_id,
                    self.audio_timescale,
                    crate::ir::CodecConfig::ac3_from_syncframe(&info),
                ))
            }
            Body::MpegAudio(_) => {
                let header = self.mpeg_audio_info?;
                Some(TrackSpec::new(
                    track_id,
                    self.audio_timescale,
                    crate::ts_demux::mpeg_audio_config(
                        &header,
                        header.version() != MpegAudioVersion::Mpeg1,
                    ),
                ))
            }
            Body::VideoProbe(_) | Body::Skipped => None,
        }
    }

    // -- video ---------------------------------------------------------------

    fn push_video(
        &mut self,
        payload: &[u8],
        pts: Option<u64>,
        dts: Option<u64>,
        limits: &PsDemuxLimits,
    ) -> Result<()> {
        if matches!(self.body, Body::Skipped) {
            return Ok(());
        }
        let offset = self.es_len;
        self.push_stamp(offset, pts, dts);
        self.es_len += payload.len() as u64;
        if let Body::VideoProbe(probe) = &mut self.body {
            probe.extend_from_slice(payload);
            let decision = classify_video(probe, limits.max_probe_bytes);
            match decision {
                Some(VideoKind::H264) => {
                    let Body::VideoProbe(probe) = core::mem::replace(&mut self.body, Body::Skipped)
                    else {
                        return Ok(());
                    };
                    self.body = Body::H264(H264State::new(limits.max_unit_bytes));
                    self.push_h264(&probe);
                }
                Some(VideoKind::Mpeg2) => {
                    let Body::VideoProbe(probe) = core::mem::replace(&mut self.body, Body::Skipped)
                    else {
                        return Ok(());
                    };
                    self.body = Body::Mpeg2(Mpeg2State::new(&probe, limits.max_unit_bytes)?);
                }
                None => return Ok(()),
            }
            return self.collect_video_units(limits);
        }
        match &mut self.body {
            Body::H264(_) => self.push_h264(payload),
            Body::Mpeg2(state) => state.push(payload),
            _ => return Ok(()),
        }
        self.collect_video_units(limits)
    }

    /// Feed the H.264 splitter. A NAL or access unit past the caller's
    /// [`PsDemuxLimits::max_unit_bytes`] is dropped and reported, and the
    /// splitter starts again at the next start code.
    fn push_h264(&mut self, payload: &[u8]) {
        let es_len = self.es_len;
        let Body::H264(state) = &mut self.body else {
            return;
        };
        let overflow = state.push(payload).is_err();
        let findings = core::mem::take(&mut state.findings);
        self.findings.absorb(findings);
        if overflow {
            let dropped = state.drop_open_unit(es_len);
            self.stamps.clear();
            self.reports.push(unit_limit_damage(dropped));
        }
    }

    fn is_h264(&self) -> bool {
        matches!(self.body, Body::H264(_))
    }

    fn collect_video_units(&mut self, limits: &PsDemuxLimits) -> Result<()> {
        loop {
            let unit = match &mut self.body {
                Body::H264(state) => state.pop(),
                Body::Mpeg2(state) => state.pop(),
                _ => None,
            };
            let Some((start, data)) = unit else {
                break;
            };
            let index = self.video.next_index;
            self.video.next_index += 1;
            let (pts, dts) = self.take_stamp(start);
            let h264 = matches!(self.body, Body::H264(_));
            if h264 {
                self.video.scan_parameter_sets(&data);
            }
            let display = match &mut self.body {
                Body::Mpeg2(state) => {
                    state.tracker.observe(&data);
                    state.tracker.state().cloned()
                }
                _ => None,
            };
            let is_sync = if h264 {
                au_is_idr(&data)
            } else {
                mpeg2_is_sync(&data)
            };
            self.video.note_stamp(index, dts);
            self.video.held_bytes = self.video.held_bytes.saturating_add(data.len());
            self.video.units.push_back(PendingAu {
                index,
                data,
                pts,
                dts,
                is_sync,
                display,
            });
        }
        if let Body::Mpeg2(state) = &mut self.body {
            for dropped in state.dropped.drain(..) {
                self.reports.push(unit_limit_damage(dropped));
            }
        }
        let h264 = self.is_h264();
        self.video.finalize(h264, false, limits, &mut self.findings);
        let drained = self.video.drain_samples(h264, &mut self.pending);
        self.report_saturated_durations();
        drained
    }

    fn report_saturated_durations(&mut self) {
        let count = core::mem::take(&mut self.video.saturated_durations);
        if count > 0 {
            self.reports.push(
                Damage::new(
                    DamageKind::LimitReached,
                    Severity::Degraded,
                    "sample duration",
                )
                .with_ordinal(count),
            );
        }
    }

    // -- AC-3 ----------------------------------------------------------------

    fn push_ac3(
        &mut self,
        payload: &[u8],
        pts: Option<u64>,
        dts: Option<u64>,
        limits: &PsDemuxLimits,
    ) -> Result<()> {
        if !matches!(self.body, Body::Ac3(_)) {
            return Ok(());
        }
        let offset = self.es_len;
        self.push_stamp(offset, pts, dts);
        self.es_len += payload.len() as u64;
        let decision = {
            let Body::Ac3(state) = &mut self.body else {
                return Ok(());
            };
            state.push(payload);
            if self.ac3_info.is_some() {
                Decision::Pending
            } else {
                match state.decide() {
                    Decision::Pending if state.probed > limits.max_probe_bytes => {
                        self.reports.push(Damage::new(
                            DamageKind::TrackDropped,
                            Severity::Degraded,
                            "AC-3 substream with no syncframe within the caller's probe limit",
                        ));
                        Decision::Failed
                    }
                    decision => decision,
                }
            }
        };
        match decision {
            Decision::Failed => {
                self.abandon();
                return Ok(());
            }
            Decision::Decided(info) if self.ac3_info.is_none() => {
                self.ac3_info = Some(info);
                self.audio_timescale = Timescale::try_new(info.sample_rate())?;
            }
            Decision::Pending if self.ac3_info.is_none() => {
                if let Body::Ac3(state) = &self.body {
                    let base = state.base;
                    self.prune_stamps(base);
                }
                return Ok(());
            }
            _ => {}
        }
        let mut frames = Vec::new();
        let mut base = None;
        if let Body::Ac3(state) = &mut self.body {
            while let Some(frame) = state.pop_frame() {
                frames.push(frame);
            }
            base = Some(state.base);
        }
        for (frame_offset, frame) in frames {
            let sample = self.build_ac3_sample(frame_offset, frame);
            self.pending.push_back(sample);
        }
        if let Some(base) = base {
            self.prune_stamps(base);
        }
        Ok(())
    }

    fn build_ac3_sample(&mut self, offset: u64, frame: Vec<u8>) -> Sample {
        self.build_audio_sample(offset, frame, AC3_SAMPLES_PER_SYNCFRAME)
    }

    // -- MPEG-1/2 audio ------------------------------------------------------

    fn push_mpeg_audio(
        &mut self,
        payload: &[u8],
        pts: Option<u64>,
        dts: Option<u64>,
        limits: &PsDemuxLimits,
    ) -> Result<()> {
        if !matches!(self.body, Body::MpegAudio(_)) {
            return Ok(());
        }
        let offset = self.es_len;
        self.push_stamp(offset, pts, dts);
        self.es_len += payload.len() as u64;
        let Body::MpegAudio(state) = &mut self.body else {
            return Ok(());
        };
        let had_header = state.first.is_some();
        let frames = state.push(payload, &mut self.findings);
        if let Some(header) = state.first
            && self.mpeg_audio_info.is_none()
        {
            self.mpeg_audio_info = Some(header);
            self.audio_timescale = Timescale::try_new(header.sample_rate())?;
        }
        if !had_header && state.first.is_none() && state.probed > limits.max_probe_bytes {
            self.reports.push(Damage::new(
                DamageKind::TrackDropped,
                Severity::Degraded,
                "MPEG audio stream with no frame header within the caller's probe limit",
            ));
            self.abandon();
            return Ok(());
        }
        let base = state.base;
        for (frame_offset, frame, samples) in frames {
            let sample = self.build_audio_sample(frame_offset, frame, samples);
            self.pending.push_back(sample);
        }
        self.prune_stamps(base);
        Ok(())
    }

    fn build_audio_sample(
        &mut self,
        offset: u64,
        frame: Vec<u8>,
        samples_per_frame: u32,
    ) -> Sample {
        let (pts, dts) = self.take_stamp(offset);
        let sample_rate = self.audio_timescale.get();
        let rescale = |ticks_90k: i128| -> i64 {
            ((ticks_90k * i128::from(sample_rate)) / i128::from(VIDEO_TIMESCALE.get())) as i64
        };
        let stamp90 = dts.or(pts);
        let dts = match (stamp90, self.audio_next_dts) {
            (Some(stamp), Some(running)) => {
                let expected_wire90 = self.audio_anchor_wire90
                    + (i128::from(self.audio_ticks_since_anchor)
                        * i128::from(VIDEO_TIMESCALE.get()))
                        / i128::from(sample_rate.max(1));
                let drift = (stamp - expected_wire90).abs();
                if drift > crate::ts_demux::audio_discontinuity_threshold_90k(self.audio_timescale)
                {
                    self.audio_anchor_wire90 = stamp;
                    self.audio_ticks_since_anchor = 0;
                    rescale(stamp)
                } else {
                    running
                }
            }
            (Some(stamp), None) => {
                self.audio_anchor_wire90 = stamp;
                self.audio_ticks_since_anchor = 0;
                rescale(stamp)
            }
            (None, Some(running)) => running,
            (None, None) => {
                let data = bytes::Bytes::from(frame);
                return match Sample::from_raw(data.clone(), None, None, Some(samples_per_frame)) {
                    Ok(sample) => sample,
                    Err(_) => Sample::timed_raw(data, 0, 0, NonZeroU32::new(samples_per_frame)),
                };
            }
        };
        self.audio_next_dts = Some(dts + i64::from(samples_per_frame));
        self.audio_ticks_since_anchor += i64::from(samples_per_frame);
        Sample::timed_raw(frame, dts, dts, NonZeroU32::new(samples_per_frame))
    }

    fn finish(&mut self, limits: &PsDemuxLimits) -> Result<()> {
        match &mut self.body {
            Body::H264(state) => state.finish(),
            Body::Mpeg2(state) => state.finish(),
            _ => {}
        }
        if matches!(self.body, Body::H264(_) | Body::Mpeg2(_)) {
            self.collect_video_units(limits)?;
            if self.config_ready() {
                let h264 = self.is_h264();
                self.video.finalize(h264, true, limits, &mut self.findings);
                let drained = self
                    .video
                    .drain_samples(h264, &mut self.pending)
                    .and_then(|()| self.video.emit_tail(h264, limits, &mut self.pending));
                self.report_saturated_durations();
                drained?;
            }
        }
        if matches!(self.body, Body::Ac3(_)) && self.ac3_info.is_none()
            || matches!(self.body, Body::MpegAudio(_)) && self.mpeg_audio_info.is_none()
        {
            self.resolved = true;
        }
        if !self.config_ready() {
            self.resolved = true;
            self.video.clear_held();
        }
        Ok(())
    }
}

/// One video access unit waiting for its decode time (which needs the frame
/// duration, derived from the first two PES stamps).
struct PendingAu {
    index: u64,
    data: Vec<u8>,
    pts: Option<i128>,
    dts: Option<i128>,
    is_sync: bool,
    display: Option<alloc::sync::Arc<crate::ir::DisplayInfo>>,
}

/// One access unit with its decode/presentation times resolved.
struct ReadyAu {
    data: Vec<u8>,
    dts: i128,
    pts: i128,
    is_sync: bool,
    display: Option<alloc::sync::Arc<crate::ir::DisplayInfo>>,
}

/// The duration a sample states when the true span does not fit its 32-bit
/// field: every bit set, the largest the field holds.
const SATURATED_SAMPLE_DURATION: u32 = !0;

/// The incremental video timing and display state of one elementary stream.
struct VideoTiming {
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    tracker: Option<SpsTracker>,
    units: VecDeque<PendingAu>,
    ready: VecDeque<ReadyAu>,
    next_index: u64,
    first_stamp: Option<(u64, i128)>,
    frame_dur: Option<i128>,
    last_dts: Option<i128>,
    /// The last decode time resolved from a held access unit, so a stamp that
    /// a resync bound to the wrong unit cannot move the timeline backwards.
    last_resolved: Option<i128>,
    /// Bytes of the access units in `units` and `ready`.
    held_bytes: usize,
    /// Durations that did not fit 32 bits and were stated as the largest value
    /// the field holds, not yet reported.
    saturated_durations: u64,
}

impl VideoTiming {
    fn new() -> Self {
        Self {
            sps: None,
            pps: None,
            tracker: None,
            units: VecDeque::new(),
            ready: VecDeque::new(),
            next_index: 0,
            first_stamp: None,
            frame_dur: None,
            last_dts: None,
            last_resolved: None,
            held_bytes: 0,
            saturated_durations: 0,
        }
    }

    /// The 32-bit sample duration for a decode-time `span`: a span past the
    /// field is the largest value it holds, counted for the report.
    fn duration_of(&mut self, span: i128) -> u32 {
        u32::try_from(span.max(0)).unwrap_or_else(|_| {
            self.saturated_durations = self.saturated_durations.saturating_add(1);
            SATURATED_SAMPLE_DURATION
        })
    }

    fn clear_held(&mut self) {
        self.units.clear();
        self.ready.clear();
        self.held_bytes = 0;
    }

    fn pop_ready(&mut self) -> Option<ReadyAu> {
        let au = self.ready.pop_front()?;
        self.held_bytes = self.held_bytes.saturating_sub(au.data.len());
        Some(au)
    }

    fn scan_parameter_sets(&mut self, data: &[u8]) {
        for nal in iter_annexb_nals(data) {
            let Some(&header) = nal.first() else {
                continue;
            };
            match header & NAL_TYPE_MASK {
                AVC_NAL_SPS if self.sps.is_none() && parameter_set_is_valid(NalCodec::Avc, nal) => {
                    self.sps = Some(nal.to_vec());
                }
                AVC_NAL_PPS if self.pps.is_none() && parameter_set_is_valid(NalCodec::Avc, nal) => {
                    self.pps = Some(nal.to_vec());
                }
                _ => {}
            }
        }
    }

    fn avc_config(&self) -> Option<AVCConfigurationBox> {
        let sps = self.sps.as_ref()?;
        let pps = self.pps.as_ref()?;
        broadcast_bitstream::codec_config_ext::avc_config_from_sps_pps(
            alloc::vec![AvcSps::new(sps.clone())],
            alloc::vec![AvcPps::new(pps.clone())],
        )
        .ok()
    }

    /// Derive the constant frame duration from the first two stamped access
    /// units, exactly the span the whole-buffer demuxer averaged.
    fn note_stamp(&mut self, index: u64, dts: Option<i128>) {
        let Some(dts) = dts else {
            return;
        };
        match self.first_stamp {
            None => self.first_stamp = Some((index, dts)),
            Some((first_index, first_dts)) if self.frame_dur.is_none() && index > first_index => {
                let span_index = (index - first_index) as i128;
                let span_dts = dts - first_dts;
                if span_index > 0 && span_dts > 0 {
                    self.frame_dur = Some((span_dts / span_index).max(1));
                }
            }
            Some(_) => {}
        }
    }

    fn seed_tracker(&mut self) {
        if self.tracker.is_some() {
            return;
        }
        let Some(config) = self.avc_config() else {
            return;
        };
        let mut tracker = SpsTracker::new(TrackCodec::Avc);
        tracker.seed_state(DisplayGeometry::from_codec_config(&CodecConfig::Avc {
            config,
            width: 0,
            height: 0,
        }));
        self.tracker = Some(tracker);
    }

    /// Resolve every held access unit's timing once it is knowable, then (when
    /// `force`) everything that is left.
    fn finalize(
        &mut self,
        h264: bool,
        force: bool,
        limits: &PsDemuxLimits,
        findings: &mut broadcast_bitstream::Findings,
    ) {
        if self.units.is_empty() {
            return;
        }
        let timing_ready = self.first_stamp.is_some() && self.frame_dur.is_some();
        let within_hold =
            self.units.len() < limits.max_held_samples && self.held_bytes <= limits.max_held_bytes;
        if !force && !timing_ready && within_hold {
            return;
        }
        if h264 {
            self.seed_tracker();
            if self.tracker.is_none() {
                return;
            }
        }
        let anchor = self.first_stamp.unwrap_or((0, 0));
        let duration = self
            .frame_dur
            .unwrap_or(i128::from(limits.fallback_frame_duration));
        while let Some(au) = self.units.pop_front() {
            let dts = au.dts.unwrap_or_else(|| {
                anchor.1 + (i128::from(au.index) - i128::from(anchor.0)) * duration
            });
            let dts = match self.last_resolved {
                Some(previous) if dts < previous => previous.saturating_add(duration),
                _ => dts,
            };
            self.last_resolved = Some(dts);
            let pts = au.pts.unwrap_or(dts);
            let display = if h264 {
                let Some(tracker) = self.tracker.as_mut() else {
                    self.held_bytes = self.held_bytes.saturating_sub(au.data.len());
                    continue;
                };
                tracker.observe(&au.data);
                findings.absorb(tracker.take_findings());
                tracker.state().cloned()
            } else {
                au.display
            };
            self.ready.push_back(ReadyAu {
                data: au.data,
                dts,
                pts,
                is_sync: au.is_sync,
                display,
            });
        }
    }

    /// Emit every sample whose duration (the gap to the next decode time) is
    /// now known.
    fn drain_samples(&mut self, h264: bool, out: &mut HeldSamples) -> Result<()> {
        while self.ready.len() >= SAMPLES_PER_DURATION {
            let Some(front) = self.pop_ready() else {
                break;
            };
            let next_dts = self.ready.front().map_or(front.dts, |next| next.dts);
            let duration = self.duration_of(next_dts - front.dts);
            self.last_dts = Some(front.dts);
            out.push_back(make_video_sample(front, duration, h264)?);
        }
        Ok(())
    }

    /// Emit the final sample: its duration is the previous decode gap, as the
    /// whole-buffer `frame_duration` did.
    fn emit_tail(
        &mut self,
        h264: bool,
        limits: &PsDemuxLimits,
        out: &mut HeldSamples,
    ) -> Result<()> {
        let Some(front) = self.pop_ready() else {
            return Ok(());
        };
        let duration = match self.last_dts {
            Some(previous) => self.duration_of(front.dts - previous),
            None => limits.fallback_frame_duration,
        };
        out.push_back(make_video_sample(front, duration, h264)?);
        Ok(())
    }
}

fn make_video_sample(au: ReadyAu, duration: u32, h264: bool) -> Result<Sample> {
    let dts = to_ticks(au.dts);
    let pts = to_ticks(au.pts);
    let duration = NonZeroU32::new(duration);
    if h264 {
        let mut sample = Sample::timed_annexb(&au.data, dts, pts, duration, au.is_sync)?;
        sample.display = au.display;
        Ok(sample)
    } else {
        let mut sample = Sample::timed(au.data, dts, pts, duration);
        sample.flags = SampleFlags::new(au.is_sync);
        sample.display = au.display;
        Ok(sample)
    }
}

/// The elementary-stream splitter in force for one stream.
enum Body {
    /// Video bytes accumulated until the codec (H.264 or MPEG-2) is decided.
    VideoProbe(Vec<u8>),
    H264(H264State),
    Mpeg2(Mpeg2State),
    Ac3(Ac3State),
    MpegAudio(MpegAudioState),
    Skipped,
}

/// Which video codec an elementary stream carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VideoKind {
    H264,
    Mpeg2,
}

/// Decide a video stream's codec from its buffered prefix.
///
/// A valid MPEG-2 `sequence_header()` (`0x000001B3`, ISO/IEC 13818-2 §6.2.2.1)
/// is structural evidence no H.264 NAL stream produces by chance, and is
/// checked first (C6, #1009). Otherwise a valid in-band H.264 SPS decides it.
/// A stream that shows neither stays undecided until the bound is reached, when
/// it takes the H.264 path (which then recovers no config and produces no
/// track, as the whole-buffer demuxer did).
fn classify_video(probe: &[u8], cap: usize) -> Option<VideoKind> {
    if Mpeg2SeqHeader::find(probe).is_ok() {
        return Some(VideoKind::Mpeg2);
    }
    if has_valid_avc_sps(probe) {
        return Some(VideoKind::H264);
    }
    (probe.len() >= cap).then_some(VideoKind::H264)
}

fn has_valid_avc_sps(data: &[u8]) -> bool {
    iter_annexb_nals(data).any(|nal| {
        nal.first().is_some_and(|header| {
            header & NAL_TYPE_MASK == AVC_NAL_SPS && parameter_set_is_valid(NalCodec::Avc, nal)
        })
    })
}

/// Incremental H.264 Annex B access-unit splitter plus the absolute elementary
/// stream offset of the next unit.
struct H264State {
    splitter: AccessUnitSplitter,
    /// The caller's [`PsDemuxLimits::max_unit_bytes`].
    max_unit_bytes: usize,
    cursor: Option<u64>,
    /// Access units completed before the splitter was restarted, with their
    /// offsets.
    carried: VecDeque<(u64, Vec<u8>)>,
    /// Access units the splitter could not delimit.
    findings: broadcast_bitstream::Findings,
}

impl H264State {
    fn new(max_unit_bytes: usize) -> Self {
        Self {
            splitter: AccessUnitSplitter::new(NalCodec::Avc, max_unit_bytes),
            max_unit_bytes,
            cursor: None,
            carried: VecDeque::new(),
            findings: broadcast_bitstream::Findings::new(),
        }
    }

    /// Move what the splitter skipped into this stream's findings.
    fn absorb_findings(&mut self) {
        let findings = self.splitter.take_findings();
        self.findings.absorb(findings);
    }

    fn reanchor(&mut self, offset: u64) {
        self.splitter = AccessUnitSplitter::new(NalCodec::Avc, self.max_unit_bytes);
        self.cursor = Some(offset);
    }

    /// The splitter refused a unit past the caller's bound: keep the units it
    /// had completed, drop the open one and restart at `es_len`. Returns the
    /// dropped byte range of the elementary stream.
    fn drop_open_unit(&mut self, es_len: u64) -> ByteRange {
        while let Some(unit) = self.pop() {
            self.carried.push_back(unit);
        }
        let from = self.cursor.unwrap_or(0).min(es_len);
        self.reanchor(es_len);
        ByteRange::new(from, es_len - from)
    }

    fn push(&mut self, payload: &[u8]) -> Result<()> {
        let pushed = self.splitter.push(payload);
        self.absorb_findings();
        pushed?;
        if self.cursor.is_none()
            && let Some(first) = self.splitter.first_start_offset()
        {
            self.cursor = Some(first as u64);
        }
        Ok(())
    }

    fn pop(&mut self) -> Option<(u64, Vec<u8>)> {
        if let Some(unit) = self.carried.pop_front() {
            return Some(unit);
        }
        let unit = self.splitter.pop()?;
        let start = self.cursor.unwrap_or(0);
        self.cursor = Some(start.saturating_add(unit.len() as u64));
        Some((start, unit))
    }

    fn finish(&mut self) {
        self.splitter.finish();
        self.absorb_findings();
    }
}

/// Incremental MPEG-2 picture splitter.
struct Mpeg2State {
    width: u16,
    height: u16,
    tracker: Mpeg2DisplayTracker,
    buf: Vec<u8>,
    /// Absolute ES offset of `buf[0]`.
    base: u64,
    /// Whether a `picture_start_code` has passed: the prologue before the first
    /// picture belongs to the first unit.
    first_picture: bool,
    /// Where the next `picture_start_code` search starts: every earlier
    /// position is known not to begin one.
    search_from: usize,
    flushing: bool,
    /// The caller's [`PsDemuxLimits::max_unit_bytes`].
    max_unit_bytes: usize,
    /// While a unit past the bound is being dropped: the ES offset the drop
    /// began at. Bytes are discarded up to the next `picture_start_code`.
    dropping_from: Option<u64>,
    /// Byte ranges dropped since the stream last collected them.
    dropped: Vec<ByteRange>,
}

impl Mpeg2State {
    fn new(probe: &[u8], max_unit_bytes: usize) -> Result<Self> {
        let Ok(seq) = Mpeg2SeqHeader::find(probe) else {
            return Err(Error::InvalidInput("ps: MPEG-2 sequence header not found"));
        };
        let mut tracker = Mpeg2DisplayTracker::new();
        if let Ok(geometry) = DisplayGeometry::from_mpeg2_es(probe) {
            tracker.seed_state(Some(geometry));
        }
        Ok(Self {
            width: seq.width(),
            height: seq.height(),
            tracker,
            buf: probe.to_vec(),
            base: 0,
            first_picture: false,
            search_from: 0,
            flushing: false,
            max_unit_bytes,
            dropping_from: None,
            dropped: Vec::new(),
        })
    }

    fn reanchor(&mut self, offset: u64) {
        self.finish_drop();
        self.buf.clear();
        self.base = offset;
        self.first_picture = false;
        self.search_from = 0;
    }

    fn push(&mut self, payload: &[u8]) {
        self.buf.extend_from_slice(payload);
    }

    /// Discard the first `len` buffered bytes.
    fn discard(&mut self, len: usize) {
        self.buf.drain(..len);
        self.base = self.base.saturating_add(len as u64);
        self.search_from = self.search_from.saturating_sub(len);
    }

    /// Record the range a finished drop covered.
    fn finish_drop(&mut self) {
        if let Some(from) = self.dropping_from.take() {
            self.dropped
                .push(ByteRange::new(from, self.base.saturating_sub(from)));
        }
    }

    fn pop(&mut self) -> Option<(u64, Vec<u8>)> {
        if self.flushing {
            if self.dropping_from.is_some() {
                let len = self.buf.len();
                self.discard(len);
                self.finish_drop();
            }
            if self.buf.is_empty() {
                return None;
            }
            let data = core::mem::take(&mut self.buf);
            let start = self.base;
            self.base = self.base.saturating_add(data.len() as u64);
            return Some((start, data));
        }
        loop {
            let Some(position) =
                broadcast_bitstream::h262::find_picture_start(&self.buf, self.search_from)
            else {
                self.search_from = self
                    .search_from
                    .max(self.buf.len().saturating_sub(START_CODE_BYTE_OFFSET));
                self.bound_open_unit();
                return None;
            };
            if self.dropping_from.is_some() {
                self.discard(position);
                self.finish_drop();
                self.first_picture = true;
                self.search_from = START_CODE_LEN;
                continue;
            }
            if !self.first_picture {
                self.first_picture = true;
                self.search_from = position.saturating_add(START_CODE_LEN);
                continue;
            }
            if position == 0 {
                self.search_from = START_CODE_LEN;
                continue;
            }
            let rest = self.buf.split_off(position);
            let data = core::mem::replace(&mut self.buf, rest);
            self.search_from = START_CODE_LEN;
            let start = self.base;
            self.base = self.base.saturating_add(data.len() as u64);
            return Some((start, data));
        }
    }

    /// Keep the open unit within the caller's bound: past it, drop what is
    /// buffered except the bytes a start code split across the next push could
    /// begin in.
    fn bound_open_unit(&mut self) {
        let len = self.buf.len();
        if self.dropping_from.is_none() && len <= self.max_unit_bytes {
            return;
        }
        if self.dropping_from.is_none() {
            self.dropping_from = Some(self.base);
        }
        self.discard(len.saturating_sub(START_CODE_BYTE_OFFSET));
    }

    fn finish(&mut self) {
        self.flushing = true;
    }
}

/// The result of trying to recover an AC-3 substream's configuration.
enum Decision {
    Decided(Ac3SyncframeInfo),
    Pending,
    Failed,
}

/// Incremental AC-3 syncframe splitter.
struct Ac3State {
    buf: Vec<u8>,
    /// Index of the first unconsumed byte in `buf`.
    start: usize,
    /// Absolute ES offset of `buf[start]`.
    base: u64,
    info: Option<Ac3SyncframeInfo>,
    checked: bool,
    /// Bytes examined for the first syncframe.
    probed: usize,
}

impl Ac3State {
    fn new() -> Self {
        Self {
            buf: Vec::new(),
            start: 0,
            base: 0,
            info: None,
            checked: false,
            probed: 0,
        }
    }

    fn reanchor(&mut self, offset: u64) {
        self.buf.clear();
        self.start = 0;
        self.base = offset;
    }

    fn push(&mut self, payload: &[u8]) {
        if self.start > 0 {
            self.buf.drain(..self.start);
            self.start = 0;
        }
        if self.info.is_none() {
            self.probed = self.probed.saturating_add(payload.len());
        }
        self.buf.extend_from_slice(payload);
    }

    /// Recover the substream's config from the first syncword, exactly as
    /// `Ac3SyncframeInfo::from_es` did over the whole buffer. Bytes that
    /// cannot begin a syncword are discarded, so each is searched once.
    fn decide(&mut self) -> Decision {
        if self.checked {
            return self.info.map_or(Decision::Failed, Decision::Decided);
        }
        let available = &self.buf[self.start..];
        let Ok(offset) = broadcast_bitstream::ac3_syncframe::find_syncword(available) else {
            self.skip_to_syncword(0);
            return Decision::Pending;
        };
        match Ac3SyncframeInfo::from_es(&available[offset..]) {
            Ok(info) => {
                self.info = Some(info);
                self.checked = true;
                Decision::Decided(info)
            }
            Err(broadcast_bitstream::Error::BufferTooShort(_)) => Decision::Pending,
            Err(_) => {
                self.checked = true;
                Decision::Failed
            }
        }
    }

    fn pop_frame(&mut self) -> Option<(u64, Vec<u8>)> {
        loop {
            let start = self.start;
            let available = self.buf.len() - start;
            if available < AC3_SYNCWORD_WIRE_BYTES.len() {
                return None;
            }
            let at = &self.buf[start..];
            if !at.starts_with(&AC3_SYNCWORD_WIRE_BYTES) {
                self.skip_to_syncword(0);
                continue;
            }
            match Ac3SyncframeInfo::parse_at(at, 0) {
                Ok(info) => match info.frame_len_bytes() {
                    Some(len) if len > 0 => {
                        if available < len {
                            return None;
                        }
                        let frame = self.buf[start..start + len].to_vec();
                        let frame_offset = self.base;
                        self.start += len;
                        self.base = self.base.saturating_add(len as u64);
                        return Some((frame_offset, frame));
                    }
                    _ => self.skip_to_syncword(1),
                },
                Err(broadcast_bitstream::Error::BufferTooShort(_)) => return None,
                Err(_) => self.skip_to_syncword(1),
            }
        }
    }

    /// Discard the buffered bytes before the next syncword at or after
    /// `from`, or, when none is buffered, all but the last byte (which may
    /// begin one).
    fn skip_to_syncword(&mut self, from: usize) {
        let available = self.buf.len() - self.start;
        let from = from.min(available);
        let consumed =
            match broadcast_bitstream::ac3_syncframe::find_syncword(&self.buf[self.start + from..])
            {
                Ok(position) => from + position,
                Err(_) => available.saturating_sub(AC3_SYNCWORD_WIRE_BYTES.len() - 1),
            };
        self.start += consumed;
        self.base = self.base.saturating_add(consumed as u64);
    }
}

#[cfg(test)]
mod ac3_offset_tests {
    use super::*;

    type Driven = (
        Vec<(u64, Vec<u8>)>,
        u64,
        Option<Ac3SyncframeInfo>,
        usize,
        Vec<usize>,
        Vec<Vec<usize>>,
    );

    fn held_cost_for(buf: Vec<u8>, start: usize) -> usize {
        let mut stream = Stream::new(Codec::Ac3, Body::Ac3(Ac3State::new()));
        if let Body::Ac3(state) = &mut stream.body {
            state.buf = buf;
            state.start = start;
        }
        stream.held_cost()
    }

    /// The drain-per-frame splitter `Ac3State` replaced, kept as a test oracle.
    struct LegacyAc3State {
        buf: Vec<u8>,
        base: u64,
        info: Option<Ac3SyncframeInfo>,
        checked: bool,
        probed: usize,
    }

    impl LegacyAc3State {
        fn new() -> Self {
            Self {
                buf: Vec::new(),
                base: 0,
                info: None,
                checked: false,
                probed: 0,
            }
        }

        fn push(&mut self, payload: &[u8]) {
            if self.info.is_none() {
                self.probed = self.probed.saturating_add(payload.len());
            }
            self.buf.extend_from_slice(payload);
        }

        fn decide(&mut self) -> Decision {
            if self.checked {
                return self.info.map_or(Decision::Failed, Decision::Decided);
            }
            let Ok(offset) = broadcast_bitstream::ac3_syncframe::find_syncword(&self.buf) else {
                self.skip_to_syncword(0);
                return Decision::Pending;
            };
            match Ac3SyncframeInfo::from_es(&self.buf[offset..]) {
                Ok(info) => {
                    self.info = Some(info);
                    self.checked = true;
                    Decision::Decided(info)
                }
                Err(broadcast_bitstream::Error::BufferTooShort(_)) => Decision::Pending,
                Err(_) => {
                    self.checked = true;
                    Decision::Failed
                }
            }
        }

        fn pop_frame(&mut self) -> Option<(u64, Vec<u8>)> {
            loop {
                if self.buf.len() < AC3_SYNCWORD_WIRE_BYTES.len() {
                    return None;
                }
                if !self.buf.starts_with(&AC3_SYNCWORD_WIRE_BYTES) {
                    self.skip_to_syncword(0);
                    continue;
                }
                match Ac3SyncframeInfo::parse_at(&self.buf, 0) {
                    Ok(info) => match info.frame_len_bytes() {
                        Some(len) if len > 0 => {
                            if self.buf.len() < len {
                                return None;
                            }
                            let frame: Vec<u8> = self.buf.drain(..len).collect();
                            let start = self.base;
                            self.base = self.base.saturating_add(len as u64);
                            return Some((start, frame));
                        }
                        _ => self.skip_to_syncword(1),
                    },
                    Err(broadcast_bitstream::Error::BufferTooShort(_)) => return None,
                    Err(_) => self.skip_to_syncword(1),
                }
            }
        }

        fn skip_to_syncword(&mut self, from: usize) {
            let from = from.min(self.buf.len());
            let len = match broadcast_bitstream::ac3_syncframe::find_syncword(&self.buf[from..]) {
                Ok(position) => from + position,
                Err(_) => self
                    .buf
                    .len()
                    .saturating_sub(AC3_SYNCWORD_WIRE_BYTES.len() - 1),
            };
            self.buf.drain(..len);
            self.base = self.base.saturating_add(len as u64);
        }
    }

    fn drive(chunks: &[Vec<u8>], legacy: bool) -> Driven {
        if legacy {
            let mut state = LegacyAc3State::new();
            let mut frames = Vec::new();
            let mut costs = Vec::new();
            let mut steps = Vec::new();
            for payload in chunks {
                state.push(payload);
                state.decide();
                let mut lengths = Vec::new();
                while let Some(frame) = state.pop_frame() {
                    lengths.push(frame.1.len());
                    frames.push(frame);
                }
                steps.push(lengths);
                costs.push(held_cost_for(state.buf.clone(), 0));
            }
            (frames, state.base, state.info, state.probed, costs, steps)
        } else {
            let mut state = Ac3State::new();
            let mut frames = Vec::new();
            let mut costs = Vec::new();
            let mut steps = Vec::new();
            for payload in chunks {
                state.push(payload);
                state.decide();
                let mut lengths = Vec::new();
                while let Some(frame) = state.pop_frame() {
                    lengths.push(frame.1.len());
                    frames.push(frame);
                }
                steps.push(lengths);
                costs.push(held_cost_for(state.buf.clone(), state.start));
            }
            (frames, state.base, state.info, state.probed, costs, steps)
        }
    }

    #[test]
    fn ac3_offset_splitting_matches_per_frame_drain() {
        let fixture = test_fixtures::read("ps/ffmpeg-ac3-dts.a0.ac3");
        let fake = test_fixtures::read("ps/ffmpeg-ac3-dts-with-fake-ac3-sync.ps");
        let mut streams = vec![Vec::new(), fixture, fake];
        let mut state = 0xC0FFEEu64;
        for len in [0usize, 1, 2, 3, 7, 64, 1024] {
            let mut data = Vec::new();
            for _ in 0..len {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                data.push((state >> 33) as u8);
            }
            if len >= AC3_SYNCWORD_WIRE_BYTES.len() {
                data[0..AC3_SYNCWORD_WIRE_BYTES.len()].copy_from_slice(&AC3_SYNCWORD_WIRE_BYTES);
            }
            streams.push(data);
        }
        for data in streams {
            for chunk_size in [1usize, 5, 1316, usize::MAX] {
                let chunks: Vec<Vec<u8>> =
                    data.chunks(chunk_size.max(1)).map(<[u8]>::to_vec).collect();
                assert_eq!(
                    drive(&chunks, false),
                    drive(&chunks, true),
                    "chunk size {chunk_size}"
                );
            }
        }
    }

    fn run_with_hold_limit(chunks: &[Vec<u8>], limit: usize) -> (usize, bool) {
        let limits = test_limits().with_max_total_held_bytes(limit);
        let mut state = DemuxState::new(limits);
        state
            .streams
            .push(Stream::new(Codec::Ac3, Body::Ac3(Ac3State::new())));
        for payload in chunks {
            state.streams[0]
                .push_ac3(payload, None, None, &limits)
                .expect("push AC-3");
            state.enforce_hold(0);
        }
        let dropped = state
            .events
            .iter()
            .filter(|event| {
                matches!(event, DemuxEvent::Damage(damage) if damage.kind() == DamageKind::TrackDropped)
            })
            .count();
        let resolved = state.streams[0].resolved;
        (dropped, resolved)
    }

    #[test]
    fn ac3_offset_hold_accounting_matches_per_frame_drain() {
        let data = test_fixtures::read("ps/ffmpeg-mpeg2video-2xac3.a0.ac3");
        let chunks: Vec<Vec<u8>> = data.chunks(1316).map(<[u8]>::to_vec).collect();
        let legacy = drive(&chunks, true);
        let mut samples = 0usize;
        let mut sample_bytes = 0usize;
        let mut threshold = 0usize;
        for (cost, lengths) in legacy.4.iter().zip(&legacy.5) {
            samples = samples.saturating_add(lengths.len());
            sample_bytes = sample_bytes.saturating_add(lengths.iter().sum::<usize>());
            let total = cost
                .saturating_add(sample_bytes)
                .saturating_add(samples.saturating_mul(core::mem::size_of::<Sample>()));
            threshold = threshold.max(total);
        }
        assert!(threshold > 0, "the fixture must hold something");
        assert_eq!(run_with_hold_limit(&chunks, threshold), (0, false));
        let (dropped, resolved) = run_with_hold_limit(&chunks, threshold - 1);
        assert!(
            dropped > 0 && resolved,
            "one byte below the oracle cost must drop"
        );
    }
}

/// Incremental MPEG-1/2 audio frame splitter: the bytes of at most one
/// unfinished frame are held between payloads.
struct MpegAudioState {
    buf: Vec<u8>,
    /// Absolute ES offset of `buf[0]`.
    base: u64,
    /// The first frame header seen, which names the track's parameters.
    first: Option<MpegAudioFrameHeader>,
    /// Bytes pushed before the first frame header was found.
    probed: usize,
}

impl MpegAudioState {
    fn new() -> Self {
        Self {
            buf: Vec::new(),
            base: 0,
            first: None,
            probed: 0,
        }
    }

    fn reanchor(&mut self, offset: u64) {
        self.buf.clear();
        self.base = offset;
    }

    /// Append `payload` and cut every whole frame out of the buffer, as
    /// `(ES offset, frame, samples per frame)`; the unfinished tail stays.
    fn push(
        &mut self,
        payload: &[u8],
        findings: &mut broadcast_bitstream::Findings,
    ) -> Vec<(u64, Vec<u8>, u32)> {
        if self.first.is_none() {
            self.probed = self.probed.saturating_add(payload.len());
        }
        self.buf.extend_from_slice(payload);
        let split = split_frames_with_tail::<MpegAudioSync>(&self.buf, findings);
        let base = self.base;
        let frames: Vec<(u64, Vec<u8>, u32)> = split
            .frames()
            .iter()
            .map(|&(start, frame, header)| {
                (
                    base.saturating_add(start as u64),
                    frame.to_vec(),
                    header.samples_per_frame(),
                )
            })
            .collect();
        if self.first.is_none() {
            self.first = split.frames().first().map(|&(_, _, header)| header);
        }
        let consumed = split.tail_start();
        self.buf.drain(..consumed);
        self.base = self.base.saturating_add(consumed as u64);
        frames
    }
}

/// Clamp an unwrapped 33-bit-derived timestamp into `Sample::timing`'s range.
fn to_ticks(unwrapped: i128) -> i64 {
    unwrapped.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

/// True if an Annex B access unit contains an IDR slice NAL (type 5).
fn au_is_idr(access_unit: &[u8]) -> bool {
    iter_annexb_nals(access_unit).any(|nal| is_idr_nal(NalCodec::Avc, nal))
}

/// The damage a unit past [`PsDemuxLimits::max_unit_bytes`] is reported as.
fn unit_limit_damage(dropped: ByteRange) -> Damage {
    Damage::new(
        DamageKind::LimitReached,
        Severity::Degraded,
        "Program Stream access unit past the caller's unit limit",
    )
    .with_byte_range(dropped)
}

#[cfg(test)]
mod wrap_tests {
    use super::*;

    const WRAP: u64 = broadcast_common::clock33::WRAP_33BIT;

    fn ready_au(dts: i128) -> ReadyAu {
        ReadyAu {
            data: alloc::vec![0, 0, 1, 0],
            dts,
            pts: dts,
            is_sync: true,
            display: None,
        }
    }

    /// A decode-time gap of 2^32 ticks or more (13.25 h at 90 kHz) does not
    /// fit a sample duration: it is the field's largest value and reported, not
    /// truncated into a short duration.
    #[test]
    fn a_decode_gap_past_32_bits_saturates_and_is_reported() {
        let gap = 1i128 << 32;
        let mut stream = Stream::new(Codec::Video, Body::VideoProbe(Vec::new()));
        stream.video.ready.push_back(ready_au(0));
        stream.video.ready.push_back(ready_au(gap + 3_600));
        let mut held = HeldSamples::new();
        stream.video.drain_samples(false, &mut held).expect("drain");
        stream.report_saturated_durations();
        let first = held.pop_front().expect("the first sample");
        assert_eq!(
            first.timing.and_then(|t| t.duration()),
            Some(u32::MAX),
            "saturated, not wrapped to {}",
            (gap + 3_600) as u32
        );
        assert_eq!(stream.reports.len(), 1, "one report for the saturation");
        assert_eq!(stream.reports[0].kind(), DamageKind::LimitReached);
    }

    #[test]
    fn a_stamp_exactly_half_the_clock_ahead_resolves_forward() {
        let half = broadcast_common::clock33::WRAP_33BIT_HALF;
        let mut stream = Stream::new(Codec::Video, Body::VideoProbe(Vec::new()));
        stream.push_stamp(0, Some(90_000), Some(90_000));
        stream.push_stamp(10, Some(90_000 + half), Some(90_000 + half));
        assert_eq!(stream.take_stamp(0).0, Some(90_000));
        assert_eq!(stream.take_stamp(10).0, Some(i128::from(90_000 + half)));
    }

    /// PS stamps straddling 2^33 (ISO/IEC 13818-1 §2.4.3.7): PTS 2^33-90000,
    /// then 90000 (one wrap, +180000 ticks), then a B-frame style backward
    /// dip back across the wrap (2^33-45000) must unroll monotonically /
    /// bidirectionally, never jump by ~2^33.
    #[test]
    fn assign_stamps_unrolls_across_the_33bit_wrap() {
        let mut stream = Stream::new(Codec::Video, Body::VideoProbe(Vec::new()));
        stream.push_stamp(0, Some(WRAP - 90_000), Some(WRAP - 90_000));
        stream.push_stamp(10, Some(90_000), Some(90_000));
        stream.push_stamp(20, Some(WRAP - 45_000), Some(WRAP - 45_000));
        let first = stream.take_stamp(0);
        let second = stream.take_stamp(10);
        let third = stream.take_stamp(20);
        assert_eq!(first.0, Some(i128::from(WRAP - 90_000)));
        assert_eq!(second.0, Some(i128::from(WRAP + 90_000)));
        assert_eq!(third.0, Some(i128::from(WRAP - 45_000)));
        assert_eq!(second.1, Some(i128::from(WRAP + 90_000)));
    }

    /// A PTS/DTS pair straddling 2^33 keeps its composition offset, and a
    /// PTS-only stamp before the wrap carries the next DTS past it.
    #[test]
    fn a_stamp_pair_straddling_the_wrap_stays_on_one_timeline() {
        let mut stream = Stream::new(Codec::Video, Body::VideoProbe(Vec::new()));
        stream.push_stamp(0, Some(3_600), Some(WRAP - 3_600));
        assert_eq!(
            stream.take_stamp(0),
            (
                Some(i128::from(WRAP + 3_600)),
                Some(i128::from(WRAP - 3_600))
            )
        );

        let mut stream = Stream::new(Codec::Video, Body::VideoProbe(Vec::new()));
        stream.push_stamp(0, Some(WRAP - 1_000), None);
        stream.push_stamp(10, Some(8_200), Some(1_000));
        stream.take_stamp(0);
        assert_eq!(
            stream.take_stamp(10),
            (
                Some(i128::from(WRAP + 8_200)),
                Some(i128::from(WRAP + 1_000))
            )
        );
    }

    /// When a second PES stamp falls in the same access unit only the first
    /// applies. A PTS-only first stamp makes the `&&` visible: the second
    /// stamp's PTS must not replace it just because the DTS is still unknown.
    #[test]
    fn assign_stamps_keeps_the_first_stamp_of_an_access_unit() {
        let mut stream = Stream::new(Codec::Video, Body::VideoProbe(Vec::new()));
        stream.push_stamp(0, Some(180_000), None);
        stream.push_stamp(0, Some(270_000), Some(270_000));
        assert_eq!(
            stream.take_stamp(0),
            (Some(180_000), None),
            "the first stamp of the access unit wins"
        );

        stream.push_stamp(0, Some(1_000), Some(900));
        stream.push_stamp(0, Some(2_000), Some(1_900));
        assert_eq!(
            stream.take_stamp(0),
            (Some(1_000), Some(900)),
            "a fully stamped access unit keeps its first stamp"
        );
    }
}

#[cfg(test)]
mod h264_config_tests {
    use super::*;

    fn annexb(nals: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        for nal in nals {
            out.extend_from_slice(&[0, 0, 1]);
            out.extend_from_slice(nal);
        }
        out
    }

    /// Drive the stage over `data` and return its events.
    fn drive(data: &[u8]) -> Vec<DemuxEvent> {
        let mut demux = StreamingPsDemux::new(test_limits());
        demux
            .feed(data, broadcast_core::stage::Instant::ZERO)
            .expect("feed");
        demux.finish().expect("finish");
        let mut events = Vec::new();
        while let Some(event) = demux.poll() {
            events.push(event);
        }
        events
    }

    /// The real SPS, PPS and first coded slice of the committed PS fixture.
    fn fixture_parts() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let data = test_fixtures::read("ps/h264-ac3.ps");
        let events = drive(&data);
        let (track_id, config) = events
            .iter()
            .find_map(|event| match event {
                DemuxEvent::TrackAdded(spec) => match &spec.config {
                    CodecConfig::Avc { config, .. } => Some((spec.track_id, config.clone())),
                    _ => None,
                },
                _ => None,
            })
            .expect("track 0 must be AVC");
        let sps = config.config.sps[0].get().to_vec();
        let pps = config.config.pps[0].get().to_vec();
        let sample = events
            .iter()
            .find_map(|event| match event {
                DemuxEvent::Sample {
                    track_id: id,
                    sample,
                } if *id == track_id => Some(sample),
                _ => None,
            })
            .expect("the AVC track carries samples")
            .data
            .clone();
        let mut off = 0usize;
        let mut slice = Vec::new();
        while off + 4 <= sample.len() {
            let n = u32::from_be_bytes([
                sample[off],
                sample[off + 1],
                sample[off + 2],
                sample[off + 3],
            ]) as usize;
            off += 4;
            if off + n > sample.len() {
                break;
            }
            let nal = &sample[off..off + n];
            off += n;
            let nal_type = nal[0] & NAL_TYPE_MASK;
            if nal_type == 1 || nal_type == 5 {
                slice = nal.to_vec();
                break;
            }
        }
        assert!(
            !slice.is_empty(),
            "the fixture's first sample carries a coded slice"
        );
        (sps, pps, slice)
    }

    fn built_config(nals: &[&[u8]]) -> Option<(Vec<u8>, Vec<u8>)> {
        let mut timing = VideoTiming::new();
        timing.scan_parameter_sets(&annexb(nals));
        let config = timing.avc_config()?;
        Some((
            config.config.sps[0].get().to_vec(),
            config.config.pps[0].get().to_vec(),
        ))
    }

    /// A damaged parameter set (a set `forbidden_zero_bit`) must never reach
    /// the `avcC`, in either position, and a stream with only damaged sets is
    /// declined rather than built from garbage (issue #1171).
    #[test]
    fn damaged_parameter_sets_are_skipped() {
        let (sps, pps, slice) = fixture_parts();
        let garbage_sps = [0xE7u8, 0x01, 0x02, 0x03, 0xFF];
        let garbage_pps = [0xE8u8, 0x01, 0x02, 0x03, 0xFF];

        let (got_sps, got_pps) = built_config(&[&garbage_sps, &sps, &garbage_pps, &pps, &slice])
            .expect("the real SPS/PPS are present");
        assert_eq!(
            got_sps, sps,
            "the damaged SPS before the real one is skipped"
        );
        assert_eq!(
            got_pps, pps,
            "the damaged PPS before the real one is skipped"
        );
        assert_eq!(got_sps[0], 0x67, "the real SPS NAL header");

        let (got_sps, got_pps) = built_config(&[&sps, &garbage_sps, &pps, &garbage_pps, &slice])
            .expect("the real SPS/PPS are present");
        assert_eq!(
            got_sps, sps,
            "a damaged SPS after the real one must not replace it"
        );
        assert_eq!(
            got_pps, pps,
            "a damaged PPS after the real one must not replace it"
        );

        assert!(
            built_config(&[&garbage_sps, &garbage_pps, &slice]).is_none(),
            "a stream with only damaged parameter sets must not build a config"
        );
    }

    /// The first valid SPS/PPS is kept: a later valid set must not replace it.
    #[test]
    fn the_first_valid_parameter_set_wins() {
        let (sps, pps, slice) = fixture_parts();

        let mut other_sps = sps.clone();
        other_sps[3] = if sps[3] == 0x1E { 0x1F } else { 0x1E };
        let mut other_pps = pps.clone();
        let last = other_pps.len() - 1;
        other_pps[last] = if other_pps[last] == 0x7F { 0x7E } else { 0x7F };
        assert!(parameter_set_is_valid(NalCodec::Avc, &other_sps));
        assert!(parameter_set_is_valid(NalCodec::Avc, &other_pps));
        assert_ne!(other_sps, sps);
        assert_ne!(other_pps, pps);

        let (got_sps, got_pps) = built_config(&[&sps, &other_sps, &pps, &other_pps, &slice])
            .expect("a valid SPS/PPS is present");
        assert_eq!(got_sps, sps, "the first valid SPS is kept");
        assert_eq!(got_pps, pps, "the first valid PPS is kept");
    }
}

#[cfg(test)]
mod interpolate_tests {
    use super::*;

    fn pending(index: u64, dts: Option<i128>) -> PendingAu {
        PendingAu {
            index,
            data: Vec::new(),
            pts: dts,
            dts,
            is_sync: false,
            display: None,
        }
    }

    /// Audit #3570: the constant frame duration divides the stamp span by the
    /// **index** span, and the interpolation walks from the anchor by index
    /// distance. Stamps on access units 2 and 6 (not 0) make both signs visible:
    /// `i1 - i0` is 4 (not 8) and `i - anchor_idx` is negative before the anchor.
    #[test]
    fn stamped_frame_duration_uses_the_index_span_from_the_first_stamp() {
        let mut timing = VideoTiming::new();
        for index in 0..7 {
            timing.units.push_back(pending(index, None));
        }
        timing.note_stamp(2, Some(90_000));
        timing.note_stamp(6, Some(90_000 + 4 * 3_600));
        assert_eq!(timing.frame_dur, Some(3_600));

        timing.finalize(
            false,
            true,
            &test_limits(),
            &mut broadcast_bitstream::Findings::new(),
        );
        let dts: Vec<i128> = timing.ready.iter().map(|au| au.dts).collect();
        assert_eq!(dts[0], 90_000 - 2 * 3_600);
        assert_eq!(dts[1], 90_000 - 3_600);
        assert_eq!(dts[2], 90_000);
        assert_eq!(dts[4], 90_000 + 2 * 3_600);
        assert_eq!(dts[6], 90_000 + 4 * 3_600);
    }

    /// Audit #3570: a backwards or repeated stamp pair yields no usable frame
    /// period and must fall back to the 3 600-tick default (25 fps at 90 kHz).
    #[test]
    fn non_increasing_stamps_fall_back_to_the_default_frame_duration() {
        let mut descending = VideoTiming::new();
        for index in 0..3 {
            descending.units.push_back(pending(index, None));
        }
        descending.note_stamp(0, Some(90_000));
        descending.note_stamp(2, Some(90_000 - 7_200));
        assert_eq!(descending.frame_dur, None);
        descending.finalize(
            false,
            true,
            &test_limits(),
            &mut broadcast_bitstream::Findings::new(),
        );
        let dts: Vec<i128> = descending.ready.iter().map(|au| au.dts).collect();
        assert_eq!(dts[0], 90_000);
        assert_eq!(dts[1], 90_000 + 3_600);

        let mut repeated = VideoTiming::new();
        for index in 0..3 {
            repeated.units.push_back(pending(index, None));
        }
        repeated.note_stamp(0, Some(90_000));
        repeated.note_stamp(2, Some(90_000));
        assert_eq!(repeated.frame_dur, None);
        repeated.finalize(
            false,
            true,
            &test_limits(),
            &mut broadcast_bitstream::Findings::new(),
        );
        let dts: Vec<i128> = repeated.ready.iter().map(|au| au.dts).collect();
        assert_eq!(dts[2], 90_000 + 2 * 3_600);
    }

    #[test]
    fn the_fallback_frame_duration_is_the_callers() {
        let mut limits = test_limits();
        limits.fallback_frame_duration = 1800;
        let mut timing = VideoTiming::new();
        for index in 0..3 {
            timing.units.push_back(pending(index, None));
        }
        timing.note_stamp(0, Some(90_000));
        timing.finalize(
            false,
            true,
            &limits,
            &mut broadcast_bitstream::Findings::new(),
        );
        let dts: Vec<i128> = timing.ready.iter().map(|au| au.dts).collect();
        assert_eq!(dts[1], 90_000 + 1800);
    }

    const AC3_FIXTURE: &str = "ps/ffmpeg-mpeg2video-2xac3.a0.ac3";

    /// A real AC-3 elementary stream whose second syncframe carries `stamp90`,
    /// the first carrying 90 000. The fixture is 44.1 kHz mono, so one 1 536-
    /// sample syncframe is 3 134.7 ticks and the frame-exact running clock sits
    /// 1 536 track ticks per frame after the anchor.
    fn ac3_stream(stamp90: u64) -> (Stream, Vec<(usize, usize)>) {
        let data = std::fs::read(test_fixtures::path(AC3_FIXTURE))
            .expect("real AC-3 elementary stream fixture");
        let frames = broadcast_bitstream::ac3_syncframe::split_ac3_syncframe_ranges(
            &data,
            true,
            &mut broadcast_bitstream::Findings::new(),
        );
        assert!(frames.len() >= 3, "fixture carries several syncframes");
        let info = Ac3SyncframeInfo::from_es(&data).expect("AC-3 syncframe info");
        let mut stream = Stream::new(Codec::Ac3, Body::Ac3(Ac3State::new()));
        stream.ac3_info = Some(info);
        stream.audio_timescale = Timescale::try_new(info.sample_rate()).expect("sample rate");
        stream.push_stamp(frames[0].0 as u64, Some(90_000), Some(90_000));
        stream.push_stamp(frames[1].0 as u64, Some(stamp90), Some(stamp90));
        (stream, frames)
    }

    fn ac3_dts(stamp90: u64) -> Vec<i64> {
        let (mut stream, frames) = ac3_stream(stamp90);
        let mut out = Vec::new();
        for &(start, _) in frames.iter().take(3) {
            let sample = stream.build_ac3_sample(start as u64, Vec::new());
            out.push(
                sample
                    .timing
                    .and_then(|timing| timing.dts())
                    .expect("timed AC-3 sample"),
            );
        }
        out
    }

    /// The first stamp anchors at 44 100 track ticks (90 000/2 at 44.1 kHz);
    /// each following syncframe advances by its intrinsic 1 536 samples.
    #[test]
    fn ac3_stamp_exactly_on_the_frame_grid_keeps_the_running_clock() {
        let dts = ac3_dts(93_134);
        assert_eq!(dts[0], 44_100);
        assert_eq!(dts[1], 45_636);
        assert_eq!(dts[2], 47_172);
    }

    /// Audit #3571: a stamp exactly `audio_discontinuity_threshold_90k` (1 800
    /// ticks) off the predicted wire position is *not* a discontinuity.
    #[test]
    fn ac3_stamp_at_the_threshold_is_not_a_discontinuity() {
        let dts = ac3_dts(93_134 + 1_800);
        assert_eq!(
            dts[1], 45_636,
            "within the threshold the running clock wins"
        );
        assert_eq!(dts[2], 47_172);
    }

    /// One tick past the threshold re-anchors from the wire stamp: 94 935 ticks
    /// rescales to 46 518 at 44.1 kHz, and the clock continues from there.
    #[test]
    fn ac3_stamp_one_tick_past_the_threshold_reanchors() {
        let dts = ac3_dts(93_134 + 1_801);
        assert_eq!(dts[1], 46_518);
        assert_eq!(dts[2], 48_054);
    }

    /// The same drift with the opposite sign must also re-anchor (the drift is
    /// an absolute distance): 91 333 ticks rescale to 44 753.
    #[test]
    fn ac3_negative_drift_past_the_threshold_reanchors() {
        let dts = ac3_dts(93_134 - 1_801);
        assert_eq!(dts[1], 44_753);
        assert_eq!(dts[2], 46_289);
    }
}

#[cfg(test)]
mod private1_tests {
    use super::*;

    /// Drive the stage over `data` and return its events.
    fn drive(data: &[u8]) -> Vec<DemuxEvent> {
        let mut demux = StreamingPsDemux::new(test_limits());
        demux
            .feed(data, broadcast_core::stage::Instant::ZERO)
            .expect("feed");
        demux.finish().expect("finish");
        let mut events = Vec::new();
        while let Some(event) = demux.poll() {
            events.push(event);
        }
        events
    }

    fn header(substream_id: u8, number_of_frames: u8, pointer: u16) -> PrivateStream1Header {
        PrivateStream1Header {
            substream_id: SubstreamId::from_wire(substream_id),
            number_of_frame_headers: number_of_frames,
            first_access_unit_pointer: pointer,
            lpcm: None,
        }
    }

    /// The AC-3 probe: a payload whose probed bytes are not the 2-byte
    /// syncword is not AC-3, whatever its length, and a payload that is
    /// exactly the syncword is.
    #[test]
    fn classify_private1_probes_the_ac3_syncword() {
        assert_eq!(
            Codec::classify_private1(&header(0x80, 1, 1), &[0x12, 0x34, 0x56]),
            None
        );
        assert_eq!(
            Codec::classify_private1(&header(0x80, 1, 1), &AC3_SYNCWORD_WIRE_BYTES),
            Some(Codec::Ac3)
        );
        assert_eq!(Codec::classify_private1(&header(0x80, 1, 1), &[0x0B]), None);
    }

    /// A `picture_start_code` in the final three bytes is not a picture: the
    /// scan must not index past the end of the stream.
    #[test]
    fn split_mpeg2_pictures_handles_a_start_code_at_the_tail() {
        fn ranges(data: &[u8]) -> Vec<(u64, usize)> {
            let mut state = Mpeg2State {
                width: 0,
                height: 0,
                tracker: Mpeg2DisplayTracker::new(),
                buf: data.to_vec(),
                base: 0,
                first_picture: false,
                search_from: 0,
                flushing: false,
                max_unit_bytes: usize::MAX,
                dropping_from: None,
                dropped: Vec::new(),
            };
            let mut out = Vec::new();
            while let Some((start, unit)) = state.pop() {
                out.push((start, unit.len()));
            }
            state.finish();
            while let Some((start, unit)) = state.pop() {
                out.push((start, unit.len()));
            }
            out
        }

        let data = [0u8, 0, 1, 0xB3, 1, 2, 0, 0, 1];
        assert_eq!(ranges(&data), alloc::vec![(0, data.len())]);

        let data = [0u8, 0, 1, 0x00, 1, 2, 0, 0, 1, 0x00];
        assert_eq!(ranges(&data), alloc::vec![(0, 6), (6, data.len() - 6)]);
    }

    /// A complete, valid-looking AC-3 frame in the prefix the pointer skips
    /// past is *not* part of the track: the first packet of a substream
    /// starts the elementary stream at the access unit the pointer names.
    #[test]
    fn a_complete_frame_before_the_first_access_unit_is_not_emitted() {
        let es = std::fs::read(test_fixtures::path("ps/ffmpeg-mpeg2video-2xac3.a0.ac3"))
            .expect("real AC-3 elementary stream fixture");
        let frames = broadcast_bitstream::ac3_syncframe::split_ac3_syncframes(
            &es,
            &mut broadcast_bitstream::Findings::new(),
        );
        assert!(frames.len() >= 2, "fixture carries several syncframes");
        let (first, second) = (frames[0], frames[1]);

        let mut body = first.to_vec();
        body.extend_from_slice(second);
        let pointer = u16::try_from(first.len() + 1).expect("a small frame");
        let mut payload = alloc::vec![0x80u8, 1];
        payload.extend_from_slice(&pointer.to_be_bytes());
        payload.extend_from_slice(&body);

        let pack_header = &std::fs::read(test_fixtures::path("ps/ffmpeg-mpeg2video-2xac3.ps"))
            .expect("real PS fixture")[..14];
        let mut ps = pack_header.to_vec();
        ps.extend_from_slice(&[0, 0, 1, STREAM_ID_PRIVATE_1]);
        let pes_data_len = 3 + payload.len();
        ps.extend_from_slice(
            &u16::try_from(pes_data_len)
                .expect("a small PES")
                .to_be_bytes(),
        );
        ps.extend_from_slice(&[0x80, 0x00, 0x00]);
        ps.extend_from_slice(&payload);

        let events = drive(&ps);
        let track_id = events
            .iter()
            .find_map(|event| match event {
                DemuxEvent::TrackAdded(spec) if matches!(spec.config, CodecConfig::Ac3 { .. }) => {
                    Some(spec.track_id)
                }
                _ => None,
            })
            .expect("the AC-3 substream");
        let samples: Vec<&Sample> = events
            .iter()
            .filter_map(|event| match event {
                DemuxEvent::Sample {
                    track_id: id,
                    sample,
                } if *id == track_id => Some(sample),
                _ => None,
            })
            .collect();
        assert_eq!(
            samples.len(),
            1,
            "only the access unit the pointer names is emitted"
        );
        assert_eq!(
            samples[0].data.as_ref(),
            second,
            "the sample is the second frame, not the prefix frame"
        );
    }
}

/// The bounds the in-crate tests run with: the values the `transmux` CLI uses.
#[cfg(test)]
fn test_limits() -> PsDemuxLimits {
    PsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_probe_bytes(1 << 20)
        .with_max_held_samples(4096)
        .with_max_held_bytes(256 << 20)
        .with_max_total_held_bytes(512 << 20)
        .with_max_streams(256)
        .with_max_unit_bytes(64 << 20)
        .with_fallback_frame_duration(3600)
        .with_scanner(
            PsLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_pes_bytes(mpeg_ps::MAX_PES_BYTES),
        )
}

#[cfg(test)]
mod unit_limit_tests {
    use super::*;

    /// The caller's `max_unit_bytes` reaches the H.264 splitter: a unit past
    /// it is dropped and reported, not fatal.
    #[test]
    fn an_h264_unit_past_the_caller_bound_is_dropped_and_reported() {
        let limits = PsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_probe_bytes(1 << 20)
            .with_max_held_samples(4096)
            .with_max_held_bytes(256 << 20)
            .with_max_total_held_bytes(512 << 20)
            .with_max_streams(256)
            .with_max_unit_bytes(64)
            .with_fallback_frame_duration(3600)
            .with_scanner(
                PsLimits::for_profile(broadcast_core::Profile::Headend)
                    .with_max_pes_bytes(mpeg_ps::MAX_PES_BYTES),
            );
        let mut stream = Stream::new(
            Codec::Video,
            Body::H264(H264State::new(limits.max_unit_bytes)),
        );
        let mut unit = vec![0x00, 0x00, 0x01, 0x65, 0x88];
        unit.resize(200, 0x11);
        stream
            .push_video(&unit, Some(0), None, &limits)
            .expect("an over-long unit is not an error");
        assert_eq!(stream.reports.len(), 1);
        assert_eq!(stream.reports[0].kind(), DamageKind::LimitReached);
        assert_eq!(
            stream.reports[0].location().byte_range(),
            Some(ByteRange::new(0, 200))
        );
    }
}

/// Embedded: 256 KiB examined to decide a stream's codec. No run-time cost: a timing or retry count.
const PS_DEMUX_MAX_PROBE_BYTES_EMBEDDED: usize = 256 * 1024;
/// Device: 1 MiB, the probe the demuxer used before it became the caller's.
const PS_DEMUX_MAX_PROBE_BYTES_DEVICE: usize = crate::units::BYTES_PER_MIB;
/// Server: 1 MiB, the origin's file probe.
const PS_DEMUX_MAX_PROBE_BYTES_SERVER: usize = crate::units::BYTES_PER_MIB;
/// Headend: 1 MiB, the packager's probe.
const PS_DEMUX_MAX_PROBE_BYTES_HEADEND: usize = crate::units::BYTES_PER_MIB;
/// Embedded: 512 samples held per stream before its track is announced. Measured (#4834): exercised on a real fixture by the Embedded harness.
const PS_DEMUX_MAX_HELD_SAMPLES_EMBEDDED: usize = 512;
/// Device: 4096 samples, the value the demuxer used before it became the caller's.
const PS_DEMUX_MAX_HELD_SAMPLES_DEVICE: usize = 4096;
/// Server: 4096 samples, the origin's file value.
const PS_DEMUX_MAX_HELD_SAMPLES_SERVER: usize = 4096;
/// Headend: 4096 samples, the packager's value.
const PS_DEMUX_MAX_HELD_SAMPLES_HEADEND: usize = 4096;
/// Embedded: one 4K unit, 64 MiB, held per stream before its track is announced (#4809).
const PS_DEMUX_MAX_HELD_BYTES_EMBEDDED: usize = broadcast_core::units::UNIT_BYTES_4K;
/// Device: 64 MiB held per stream.
const PS_DEMUX_MAX_HELD_BYTES_DEVICE: usize = broadcast_core::units::UNIT_BYTES_4K;
/// Server: 256 MiB, the origin's file value.
const PS_DEMUX_MAX_HELD_BYTES_SERVER: usize = 256 * crate::units::BYTES_PER_MIB;
/// Headend: 256 MiB, the packager's value.
const PS_DEMUX_MAX_HELD_BYTES_HEADEND: usize = 256 * crate::units::BYTES_PER_MIB;
/// Every profile: the old maximum aggregate PES hold, 512 MiB (#4809).
const PS_DEMUX_MAX_TOTAL_HELD_BYTES: usize = 512 * crate::units::BYTES_PER_MIB;
/// Embedded: 16 elementary streams. Measured (#4834): exercised on a real fixture by the Embedded harness.
const PS_DEMUX_MAX_STREAMS_EMBEDDED: usize = 16;
/// Device: 64 elementary streams.
const PS_DEMUX_MAX_STREAMS_DEVICE: usize = 64;
/// Server: 256 elementary streams, the origin's file value.
const PS_DEMUX_MAX_STREAMS_SERVER: usize = 256;
/// Headend: 256 elementary streams, the packager's value.
const PS_DEMUX_MAX_STREAMS_HEADEND: usize = 256;
/// Every profile: the shared 4K-safe per-unit PES unit ceiling (#4809).
const PS_DEMUX_MAX_UNIT_BYTES: usize = broadcast_core::units::UNIT_BYTES_4K;
/// Every profile: 3600 ticks of 90 kHz, a 25 frames per second picture.
const PS_DEMUX_FALLBACK_FRAME_DURATION: u32 = 3600;

impl PsDemuxLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_probe_bytes: profile.select(
                PS_DEMUX_MAX_PROBE_BYTES_EMBEDDED,
                PS_DEMUX_MAX_PROBE_BYTES_DEVICE,
                PS_DEMUX_MAX_PROBE_BYTES_SERVER,
                PS_DEMUX_MAX_PROBE_BYTES_HEADEND,
            ),
            max_held_samples: profile.select(
                PS_DEMUX_MAX_HELD_SAMPLES_EMBEDDED,
                PS_DEMUX_MAX_HELD_SAMPLES_DEVICE,
                PS_DEMUX_MAX_HELD_SAMPLES_SERVER,
                PS_DEMUX_MAX_HELD_SAMPLES_HEADEND,
            ),
            max_held_bytes: profile.select(
                PS_DEMUX_MAX_HELD_BYTES_EMBEDDED,
                PS_DEMUX_MAX_HELD_BYTES_DEVICE,
                PS_DEMUX_MAX_HELD_BYTES_SERVER,
                PS_DEMUX_MAX_HELD_BYTES_HEADEND,
            ),
            max_total_held_bytes: PS_DEMUX_MAX_TOTAL_HELD_BYTES,
            max_streams: profile.select(
                PS_DEMUX_MAX_STREAMS_EMBEDDED,
                PS_DEMUX_MAX_STREAMS_DEVICE,
                PS_DEMUX_MAX_STREAMS_SERVER,
                PS_DEMUX_MAX_STREAMS_HEADEND,
            ),
            max_unit_bytes: PS_DEMUX_MAX_UNIT_BYTES,
            fallback_frame_duration: PS_DEMUX_FALLBACK_FRAME_DURATION,
            // Every profile holds the largest PES a 16-bit `PES_packet_length` describes.
            scanner: PsLimits::for_profile(profile).with_max_pes_bytes(mpeg_ps::MAX_PES_BYTES),
        }
    }

    /// Replace [`Self::max_probe_bytes`].
    #[must_use]
    pub const fn with_max_probe_bytes(mut self, max_probe_bytes: usize) -> Self {
        self.max_probe_bytes = max_probe_bytes;
        self
    }

    /// Replace [`Self::max_held_samples`].
    #[must_use]
    pub const fn with_max_held_samples(mut self, max_held_samples: usize) -> Self {
        self.max_held_samples = max_held_samples;
        self
    }

    /// Replace [`Self::max_held_bytes`].
    #[must_use]
    pub const fn with_max_held_bytes(mut self, max_held_bytes: usize) -> Self {
        self.max_held_bytes = max_held_bytes;
        self
    }

    /// Replace [`Self::max_total_held_bytes`].
    #[must_use]
    pub const fn with_max_total_held_bytes(mut self, max_total_held_bytes: usize) -> Self {
        self.max_total_held_bytes = max_total_held_bytes;
        self
    }

    /// Replace [`Self::max_streams`].
    #[must_use]
    pub const fn with_max_streams(mut self, max_streams: usize) -> Self {
        self.max_streams = max_streams;
        self
    }

    /// Replace [`Self::max_unit_bytes`].
    #[must_use]
    pub const fn with_max_unit_bytes(mut self, max_unit_bytes: usize) -> Self {
        self.max_unit_bytes = max_unit_bytes;
        self
    }

    /// Replace [`Self::fallback_frame_duration`].
    #[must_use]
    pub const fn with_fallback_frame_duration(mut self, fallback_frame_duration: u32) -> Self {
        self.fallback_frame_duration = fallback_frame_duration;
        self
    }

    /// Replace [`Self::scanner`].
    #[must_use]
    pub const fn with_scanner(mut self, scanner: PsLimits) -> Self {
        self.scanner = scanner;
        self
    }
}

#[cfg(test)]
mod ps_demux_limits_presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn every_field_is_its_named_constant() {
        {
            let limits = PsDemuxLimits::for_profile(Profile::Embedded);
            assert_eq!(
                limits.max_probe_bytes, PS_DEMUX_MAX_PROBE_BYTES_EMBEDDED,
                "max_probe_bytes"
            );
            assert_eq!(
                limits.max_held_samples, PS_DEMUX_MAX_HELD_SAMPLES_EMBEDDED,
                "max_held_samples"
            );
            assert_eq!(
                limits.max_held_bytes, PS_DEMUX_MAX_HELD_BYTES_EMBEDDED,
                "max_held_bytes"
            );
            assert_eq!(
                limits.max_total_held_bytes, PS_DEMUX_MAX_TOTAL_HELD_BYTES,
                "max_total_held_bytes"
            );
            assert_eq!(
                limits.max_streams, PS_DEMUX_MAX_STREAMS_EMBEDDED,
                "max_streams"
            );
            assert_eq!(
                limits.max_unit_bytes, PS_DEMUX_MAX_UNIT_BYTES,
                "max_unit_bytes"
            );
            assert_eq!(
                limits.fallback_frame_duration, PS_DEMUX_FALLBACK_FRAME_DURATION,
                "fallback_frame_duration"
            );
            assert_eq!(
                limits.scanner,
                PsLimits::for_profile(Profile::Embedded).with_max_pes_bytes(mpeg_ps::MAX_PES_BYTES),
                "scanner"
            );
        }
        {
            let limits = PsDemuxLimits::for_profile(Profile::Device);
            assert_eq!(
                limits.max_probe_bytes, PS_DEMUX_MAX_PROBE_BYTES_DEVICE,
                "max_probe_bytes"
            );
            assert_eq!(
                limits.max_held_samples, PS_DEMUX_MAX_HELD_SAMPLES_DEVICE,
                "max_held_samples"
            );
            assert_eq!(
                limits.max_held_bytes, PS_DEMUX_MAX_HELD_BYTES_DEVICE,
                "max_held_bytes"
            );
            assert_eq!(
                limits.max_total_held_bytes, PS_DEMUX_MAX_TOTAL_HELD_BYTES,
                "max_total_held_bytes"
            );
            assert_eq!(
                limits.max_streams, PS_DEMUX_MAX_STREAMS_DEVICE,
                "max_streams"
            );
            assert_eq!(
                limits.max_unit_bytes, PS_DEMUX_MAX_UNIT_BYTES,
                "max_unit_bytes"
            );
            assert_eq!(
                limits.fallback_frame_duration, PS_DEMUX_FALLBACK_FRAME_DURATION,
                "fallback_frame_duration"
            );
            assert_eq!(
                limits.scanner,
                PsLimits::for_profile(Profile::Device).with_max_pes_bytes(mpeg_ps::MAX_PES_BYTES),
                "scanner"
            );
        }
        {
            let limits = PsDemuxLimits::for_profile(Profile::Server);
            assert_eq!(
                limits.max_probe_bytes, PS_DEMUX_MAX_PROBE_BYTES_SERVER,
                "max_probe_bytes"
            );
            assert_eq!(
                limits.max_held_samples, PS_DEMUX_MAX_HELD_SAMPLES_SERVER,
                "max_held_samples"
            );
            assert_eq!(
                limits.max_held_bytes, PS_DEMUX_MAX_HELD_BYTES_SERVER,
                "max_held_bytes"
            );
            assert_eq!(
                limits.max_total_held_bytes, PS_DEMUX_MAX_TOTAL_HELD_BYTES,
                "max_total_held_bytes"
            );
            assert_eq!(
                limits.max_streams, PS_DEMUX_MAX_STREAMS_SERVER,
                "max_streams"
            );
            assert_eq!(
                limits.max_unit_bytes, PS_DEMUX_MAX_UNIT_BYTES,
                "max_unit_bytes"
            );
            assert_eq!(
                limits.fallback_frame_duration, PS_DEMUX_FALLBACK_FRAME_DURATION,
                "fallback_frame_duration"
            );
            assert_eq!(
                limits.scanner,
                PsLimits::for_profile(Profile::Server).with_max_pes_bytes(mpeg_ps::MAX_PES_BYTES),
                "scanner"
            );
        }
        {
            let limits = PsDemuxLimits::for_profile(Profile::Headend);
            assert_eq!(
                limits.max_probe_bytes, PS_DEMUX_MAX_PROBE_BYTES_HEADEND,
                "max_probe_bytes"
            );
            assert_eq!(
                limits.max_held_samples, PS_DEMUX_MAX_HELD_SAMPLES_HEADEND,
                "max_held_samples"
            );
            assert_eq!(
                limits.max_held_bytes, PS_DEMUX_MAX_HELD_BYTES_HEADEND,
                "max_held_bytes"
            );
            assert_eq!(
                limits.max_total_held_bytes, PS_DEMUX_MAX_TOTAL_HELD_BYTES,
                "max_total_held_bytes"
            );
            assert_eq!(
                limits.max_streams, PS_DEMUX_MAX_STREAMS_HEADEND,
                "max_streams"
            );
            assert_eq!(
                limits.max_unit_bytes, PS_DEMUX_MAX_UNIT_BYTES,
                "max_unit_bytes"
            );
            assert_eq!(
                limits.fallback_frame_duration, PS_DEMUX_FALLBACK_FRAME_DURATION,
                "fallback_frame_duration"
            );
            assert_eq!(
                limits.scanner,
                PsLimits::for_profile(Profile::Headend).with_max_pes_bytes(mpeg_ps::MAX_PES_BYTES),
                "scanner"
            );
        }
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let v = Profile::ALL.map(|p| PsDemuxLimits::for_profile(p).scanner.max_pes_bytes);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "scanner.max_pes_bytes: {v:?}"
        );
        let v = Profile::ALL.map(|p| PsDemuxLimits::for_profile(p).max_probe_bytes);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_probe_bytes: {v:?}");
        let v = Profile::ALL.map(|p| PsDemuxLimits::for_profile(p).max_held_samples);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_held_samples: {v:?}"
        );
        let v = Profile::ALL.map(|p| PsDemuxLimits::for_profile(p).max_held_bytes);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_held_bytes: {v:?}");
        let v = Profile::ALL.map(|p| PsDemuxLimits::for_profile(p).max_total_held_bytes);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_total_held_bytes: {v:?}"
        );
        let v = Profile::ALL.map(|p| PsDemuxLimits::for_profile(p).max_streams);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_streams: {v:?}");
        let v = Profile::ALL.map(|p| PsDemuxLimits::for_profile(p).max_unit_bytes);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_unit_bytes: {v:?}");
    }

    #[test]
    fn each_setter_changes_only_its_field() {
        {
            let base = PsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_probe_bytes(value);
            assert_eq!(changed.max_probe_bytes, value);
            assert_eq!(
                changed.max_held_samples, base.max_held_samples,
                "max_held_samples"
            );
            assert_eq!(
                changed.max_held_bytes, base.max_held_bytes,
                "max_held_bytes"
            );
            assert_eq!(
                changed.max_total_held_bytes, base.max_total_held_bytes,
                "max_total_held_bytes"
            );
            assert_eq!(changed.max_streams, base.max_streams, "max_streams");
            assert_eq!(
                changed.max_unit_bytes, base.max_unit_bytes,
                "max_unit_bytes"
            );
            assert_eq!(
                changed.fallback_frame_duration, base.fallback_frame_duration,
                "fallback_frame_duration"
            );
            assert_eq!(changed.scanner, base.scanner, "scanner");
        }
        {
            let base = PsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_held_samples(value);
            assert_eq!(changed.max_held_samples, value);
            assert_eq!(
                changed.max_probe_bytes, base.max_probe_bytes,
                "max_probe_bytes"
            );
            assert_eq!(
                changed.max_held_bytes, base.max_held_bytes,
                "max_held_bytes"
            );
            assert_eq!(
                changed.max_total_held_bytes, base.max_total_held_bytes,
                "max_total_held_bytes"
            );
            assert_eq!(changed.max_streams, base.max_streams, "max_streams");
            assert_eq!(
                changed.max_unit_bytes, base.max_unit_bytes,
                "max_unit_bytes"
            );
            assert_eq!(
                changed.fallback_frame_duration, base.fallback_frame_duration,
                "fallback_frame_duration"
            );
            assert_eq!(changed.scanner, base.scanner, "scanner");
        }
        {
            let base = PsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_held_bytes(value);
            assert_eq!(changed.max_held_bytes, value);
            assert_eq!(
                changed.max_probe_bytes, base.max_probe_bytes,
                "max_probe_bytes"
            );
            assert_eq!(
                changed.max_held_samples, base.max_held_samples,
                "max_held_samples"
            );
            assert_eq!(
                changed.max_total_held_bytes, base.max_total_held_bytes,
                "max_total_held_bytes"
            );
            assert_eq!(changed.max_streams, base.max_streams, "max_streams");
            assert_eq!(
                changed.max_unit_bytes, base.max_unit_bytes,
                "max_unit_bytes"
            );
            assert_eq!(
                changed.fallback_frame_duration, base.fallback_frame_duration,
                "fallback_frame_duration"
            );
            assert_eq!(changed.scanner, base.scanner, "scanner");
        }
        {
            let base = PsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_total_held_bytes(value);
            assert_eq!(changed.max_total_held_bytes, value);
            assert_eq!(
                changed.max_probe_bytes, base.max_probe_bytes,
                "max_probe_bytes"
            );
            assert_eq!(
                changed.max_held_samples, base.max_held_samples,
                "max_held_samples"
            );
            assert_eq!(
                changed.max_held_bytes, base.max_held_bytes,
                "max_held_bytes"
            );
            assert_eq!(changed.max_streams, base.max_streams, "max_streams");
            assert_eq!(
                changed.max_unit_bytes, base.max_unit_bytes,
                "max_unit_bytes"
            );
            assert_eq!(
                changed.fallback_frame_duration, base.fallback_frame_duration,
                "fallback_frame_duration"
            );
            assert_eq!(changed.scanner, base.scanner, "scanner");
        }
        {
            let base = PsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_streams(value);
            assert_eq!(changed.max_streams, value);
            assert_eq!(
                changed.max_probe_bytes, base.max_probe_bytes,
                "max_probe_bytes"
            );
            assert_eq!(
                changed.max_held_samples, base.max_held_samples,
                "max_held_samples"
            );
            assert_eq!(
                changed.max_held_bytes, base.max_held_bytes,
                "max_held_bytes"
            );
            assert_eq!(
                changed.max_total_held_bytes, base.max_total_held_bytes,
                "max_total_held_bytes"
            );
            assert_eq!(
                changed.max_unit_bytes, base.max_unit_bytes,
                "max_unit_bytes"
            );
            assert_eq!(
                changed.fallback_frame_duration, base.fallback_frame_duration,
                "fallback_frame_duration"
            );
            assert_eq!(changed.scanner, base.scanner, "scanner");
        }
        {
            let base = PsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_unit_bytes(value);
            assert_eq!(changed.max_unit_bytes, value);
            assert_eq!(
                changed.max_probe_bytes, base.max_probe_bytes,
                "max_probe_bytes"
            );
            assert_eq!(
                changed.max_held_samples, base.max_held_samples,
                "max_held_samples"
            );
            assert_eq!(
                changed.max_held_bytes, base.max_held_bytes,
                "max_held_bytes"
            );
            assert_eq!(
                changed.max_total_held_bytes, base.max_total_held_bytes,
                "max_total_held_bytes"
            );
            assert_eq!(changed.max_streams, base.max_streams, "max_streams");
            assert_eq!(
                changed.fallback_frame_duration, base.fallback_frame_duration,
                "fallback_frame_duration"
            );
            assert_eq!(changed.scanner, base.scanner, "scanner");
        }
        {
            let base = PsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_fallback_frame_duration(value);
            assert_eq!(changed.fallback_frame_duration, value);
            assert_eq!(
                changed.max_probe_bytes, base.max_probe_bytes,
                "max_probe_bytes"
            );
            assert_eq!(
                changed.max_held_samples, base.max_held_samples,
                "max_held_samples"
            );
            assert_eq!(
                changed.max_held_bytes, base.max_held_bytes,
                "max_held_bytes"
            );
            assert_eq!(
                changed.max_total_held_bytes, base.max_total_held_bytes,
                "max_total_held_bytes"
            );
            assert_eq!(changed.max_streams, base.max_streams, "max_streams");
            assert_eq!(
                changed.max_unit_bytes, base.max_unit_bytes,
                "max_unit_bytes"
            );
            assert_eq!(changed.scanner, base.scanner, "scanner");
        }
        {
            let base = PsDemuxLimits::for_profile(Profile::Server);
            let value =
                PsLimits::for_profile(broadcast_core::Profile::Headend).with_max_pes_bytes(1);
            let changed = base.with_scanner(value);
            assert_eq!(changed.scanner, value);
            assert_eq!(
                changed.max_probe_bytes, base.max_probe_bytes,
                "max_probe_bytes"
            );
            assert_eq!(
                changed.max_held_samples, base.max_held_samples,
                "max_held_samples"
            );
            assert_eq!(
                changed.max_held_bytes, base.max_held_bytes,
                "max_held_bytes"
            );
            assert_eq!(
                changed.max_total_held_bytes, base.max_total_held_bytes,
                "max_total_held_bytes"
            );
            assert_eq!(changed.max_streams, base.max_streams, "max_streams");
            assert_eq!(
                changed.max_unit_bytes, base.max_unit_bytes,
                "max_unit_bytes"
            );
            assert_eq!(
                changed.fallback_frame_duration, base.fallback_frame_duration,
                "fallback_frame_duration"
            );
        }
    }
}
