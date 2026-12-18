//! Capture loading helpers for the golden tests (`golden_dvb`,
//! `golden_teletext`): a TS capture read through `test-fixtures` (loudly
//! skipped when a private capture is not checked out), its PMT descriptor
//! entries, and its subtitle PES data fields reassembled through
//! `mpeg-pes` `PesAssembler` fed each TS packet's payload, start flag and
//! continuity counter.

use broadcast_core::Profile;
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::descriptors::AnyDescriptor;
use dvb_si::tables::AnyTableSection;
use mpeg_pes::{PesAssembler, PesPacket, StreamId};
use mpeg_ts::unit::Continuity;
use mpeg_ts::{TS_PACKET_SIZE, TsPacket};
use std::sync::OnceLock;

/// Bound on one reassembled PES unit: the 16-bit `PES_packet_length` plus its
/// 6-byte header (ISO/IEC 13818-1 §2.4.3.7).
const PES_UNIT_CAP: usize = 6 + u16::MAX as usize;
/// `data_identifier` of a DVB subtitle PES data field (EN 300 743 §6.2).
const DVB_DATA_IDENTIFIER: u8 = 0x20;
/// The public m6 capture.
pub(crate) const M6: &str = "ts/m6-single.ts";
/// The private France TNT capture (`france_tnt` skips when unavailable).
pub(crate) const FRANCE_TNT: &str = "ts/france-tnt-uhf32-si-audio.ts";
/// The private Hot Bird capture (`hotbird` skips when unavailable).
pub(crate) const HOTBIRD: &str = "ts/hotbird-mhp-si.ts";

/// The capture bytes, cached per path so the large captures are read once per
/// test binary. `None` when the capture is not available (private checkout
/// absent or `SKIP_PRIVATE_FIXTURES=1`); callers print a loud skip.
pub(crate) fn capture(path: &'static str) -> Option<&'static [u8]> {
    static M6_BYTES: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    static FRANCE_BYTES: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    static HOTBIRD_BYTES: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    let slot: &OnceLock<Option<Vec<u8>>> = match path {
        M6 => &M6_BYTES,
        FRANCE_TNT => &FRANCE_BYTES,
        HOTBIRD => &HOTBIRD_BYTES,
        other => panic!("unknown capture {other}"),
    };
    slot.get_or_init(|| {
        if path == M6 {
            Some(std::fs::read(test_fixtures::path(M6)).expect("m6-single.ts is committed"))
        } else {
            test_fixtures::require_bytes(path, "broadcast-subtitle")
        }
    })
    .as_deref()
}

/// A subtitling descriptor entry (EN 300 468 §6.2.41, Table 26) found in a
/// capture's PMT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SubtitlingEntry {
    pub pid: u16,
    pub subtitling_type: u8,
    pub composition_page_id: u16,
    pub ancillary_page_id: u16,
}

/// Every subtitling descriptor entry of the capture's PMTs, in PMT and
/// descriptor order, through `dvb_si::demux::SiDemux` (PAT followed to its
/// PMT).
pub(crate) fn subtitling_entries(ts: &[u8]) -> Vec<SubtitlingEntry> {
    let mut demux = SiDemux::new(SiDemuxConfig::for_profile(Profile::Server));
    let mut out = Vec::new();
    for chunk in ts.chunks_exact(TS_PACKET_SIZE) {
        for event in demux.feed(chunk) {
            let Ok(AnyTableSection::PmtSection(pmt)) = event.table_section() else {
                continue;
            };
            for stream in &pmt.streams {
                for desc in stream.es_info.iter() {
                    let Ok(AnyDescriptor::Subtitling(sub)) = desc else {
                        continue;
                    };
                    for entry in &sub.entries {
                        out.push(SubtitlingEntry {
                            pid: stream.elementary_pid.value(),
                            subtitling_type: entry.subtitling_type.to_u8(),
                            composition_page_id: entry.composition_page_id,
                            ancillary_page_id: entry.ancillary_page_id,
                        });
                    }
                }
            }
        }
    }
    out
}

/// Reassemble the complete PES units on `pid` (each through the workspace's
/// one PES reassembler; a unit caught by a continuity gap is dropped).
pub(crate) fn pes_units(ts: &[u8], pid: u16) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut assembler = PesAssembler::new(PES_UNIT_CAP);
    for chunk in ts.chunks_exact(TS_PACKET_SIZE) {
        let Ok(packet) = TsPacket::parse(chunk) else {
            continue;
        };
        if packet.header.pid.value() != pid {
            continue;
        }
        let Some(payload) = packet.payload else {
            continue;
        };
        let discontinuity = packet
            .adaptation_field()
            .and_then(Result::ok)
            .is_some_and(|af| af.discontinuity_indicator);
        assembler.feed(
            packet.header.pusi,
            payload,
            Some(Continuity::new(
                packet.header.continuity_counter,
                discontinuity,
            )),
        );
        while let Some(unit) = assembler.pop() {
            out.push(unit);
        }
    }
    if let Some(unit) = assembler.flush() {
        out.push(unit);
    }
    out
}

/// A PES unit's `(pts, payload)`: the PTS ticks (0 when the header has none)
/// and the PES payload bytes.
pub(crate) fn pes_pts_and_payload(unit: &[u8]) -> Option<(u64, &[u8])> {
    let (packet, _) = PesPacket::parse_unit(unit).ok()?;
    let pts = packet
        .header
        .and_then(|h| h.pts)
        .map_or(0, |pts| pts.ticks());
    Some((pts, packet.payload))
}

/// The DVB subtitle PES data fields of `pid` in transmission order:
/// `private_stream_1` PES whose payload opens with `data_identifier` 0x20
/// (EN 300 743 Table 3; the `padding_stream` PES on the same PID are not
/// subtitle data).
pub(crate) fn dvb_subtitle_pes(ts: &[u8], pid: u16) -> Vec<(u64, Vec<u8>)> {
    let mut out = Vec::new();
    for unit in pes_units(ts, pid) {
        let Ok((packet, _)) = PesPacket::parse_unit(&unit) else {
            continue;
        };
        if packet.stream_id != StreamId::PRIVATE_STREAM_1
            || packet.payload.first() != Some(&DVB_DATA_IDENTIFIER)
        {
            continue;
        }
        let pts = packet
            .header
            .and_then(|h| h.pts)
            .map_or(0, |pts| pts.ticks());
        out.push((pts, packet.payload.to_vec()));
    }
    out
}

/// The teletext PES data fields of `pid` in transmission order: each
/// `private_stream_1` PES payload whose `data_identifier` is the EN 301 775
/// VBI one (0x10-0x1F or 0x99-0x9B), with its 90 kHz PTS.
pub(crate) fn teletext_pes(ts: &[u8], pid: u16) -> Vec<(u64, Vec<u8>)> {
    let mut out = Vec::new();
    for unit in pes_units(ts, pid) {
        let Some((pts, payload)) = pes_pts_and_payload(&unit) else {
            continue;
        };
        let Some(&identifier) = payload.first() else {
            continue;
        };
        if (0x10..=0x1F).contains(&identifier) || (0x99..=0x9B).contains(&identifier) {
            out.push((pts, payload.to_vec()));
        }
    }
    out
}
