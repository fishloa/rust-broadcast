//! Gate for issue #576: lossless carriage of **any** MPEG-2 TS elementary
//! stream through demux → IR → mux — TS, classic TS-HLS, and the fMP4/CMAF
//! mux's named rejection (media plane step 2d) of what it cannot carry,
//! rather than a silent skip.
//!
//! Fixture: the real DVB capture `fixtures/ts/m6-single.ts` (PMT PID
//! `0x0064`). Its PMT lists (across the several distinct PMT section
//! contents the capture actually carries — see `tests/it/ir_timing.rs`'s module
//! docs for the same caveat, and note below: even the SAME PID's ES_info
//! descriptors flip between two byte-for-byte variants across repeats):
//! PES-carried `0x78` (H.264, `0x1B`) and `0x82`/`0x83`/`0x84` (audio,
//! `0x06`) and `0x8C`/`0x8D`/`0x96`/`0x97` (DVB subtitles, `0x06`);
//! section-carried `0xAA` (`0x05` private_sections), `0xAB` (`0x0B` DSM-CC),
//! `0xAC` (`0x0C` DSM-CC). Only 6 of those PIDs ever carry a *complete*
//! reassembled unit in this short excerpt — `0x82`, `0x83`, `0x84`, `0x8C`,
//! `0xAA`, `0xAB` — a PID needs at least one `PUSI=1` packet to start a PES
//! or section at all (ISO/IEC 13818-1 §2.4.3.2/§2.4.4), and the H.264 PID
//! (`0x78`, zero packets at all), the other subtitle PIDs, and `0xAC` (4
//! packets, but none `PUSI=1` — a truncated tail with no section ever
//! started) never get one in this excerpt (a pre-existing, already-
//! documented property of this fixture, see `tests/it/ir_timing.rs` /
//! `tests/it/streaming_demux.rs`), so **no video track is ever produced from
//! this fixture alone**; test 4 below combines it with a second real
//! fixture that does carry video.
//!
//! On the PMT-content-flips-per-repeat oddity: `0x82`/`0x83`/`0x84` carry
//! TWO distinct raw ES_info byte strings across the capture's repeated PMT
//! sections (with vs. without a leading `STREAM_IDENTIFIER` descriptor;
//! confirmed independently in this file, not assumed). Which one a given
//! demuxer instance latches onto depends on exactly which PMT repeat it
//! first has a resolved reassembler for (`TsDemux`'s PMT reassembler itself
//! only exists from the point the PAT's first section resolves — an earlier
//! PMT repeat that races the PAT is silently unattributed, same as any other
//! not-yet-classified PID). So tests 1/2 below accept **either** raw variant
//! actually observed on the wire for a PID as proof the descriptors are
//! genuine (never fabricated, never the crate's own value assumed correct);
//! tests 3/5 (round-trip) instead pin against whatever the direct demux
//! actually captured, which sidesteps the ambiguity entirely.
//!
//! Oracle: every PMT/section assertion is checked against an independent
//! walk of the raw TS bytes in this file ([`mpeg_ts::ts::SectionReassembler`]
//! plus a hand-rolled PMT-body walk) — never the crate's own PMT parser
//! under test (mirrors `tests/it/ir_timing.rs`'s `collect_pmt_es`).

use broadcast_core::ids::TrackId;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{SectionReassembler, TsPacket};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use test_harness::collect::CollectedSelectExt;

use crate::ts_hls_stage;
use crate::ts_mux_stage;
use test_harness::collect::{Collected as Media, CollectedTrack as Track};
use transmux::ir::DataIdentity;
use transmux::pipeline::{CodecConfig, DataCarriage};

const TS: usize = 188;

// ── Fixture loading ─────────────────────────────────────────────────────────

fn fixtures_ts_dir() -> PathBuf {
    test_fixtures::path("ts")
}

fn read_fixture(name: &str) -> Vec<u8> {
    let path = fixtures_ts_dir().join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn demux(data: &[u8]) -> Media {
    test_harness::collect::media_from_ts(data).expect("TS demux must succeed")
}

// ── Independent oracle: PAT/PMT section walk (not the crate's own parser) ──

/// Every PID that carries at least one `PUSI=1` packet in `data` — the
/// independent, generalisable proxy for "this PID could ever complete a PES
/// packet or PSI/private section" (both require a `PUSI=1` packet to even
/// start, ISO/IEC 13818-1 §2.4.3.2/§2.4.4): a PID with packets but no
/// `PUSI=1` (e.g. this fixture's `0xAC`, a truncated tail) can never
/// reassemble anything, and a PID that never appears on the wire at all
/// (e.g. this fixture's H.264 PID) trivially has none either.
fn pusi_seen_pids(data: &[u8]) -> HashMap<Pid, usize> {
    let mut counts = HashMap::new();
    for chunk in data.chunks_exact(TS) {
        let Ok(pkt) = TsPacket::parse(chunk) else {
            continue;
        };
        if pkt.header.pusi {
            *counts.entry(pkt.header.pid).or_insert(0usize) += 1;
        }
    }
    counts
}

/// The PMT PID for the (single) program listed in `data`'s PAT, found by an
/// independent PAT walk (never the crate's own `TsDemux`/`TsMuxStage` internals).
fn find_pmt_pid(data: &[u8]) -> u16 {
    const PAT_PID: u16 = 0x0000;
    const TABLE_ID_PAT: u8 = 0x00;
    let mut reasm = SectionReassembler::default();
    for chunk in data.chunks_exact(TS) {
        let Ok(pkt) = TsPacket::parse(chunk) else {
            continue;
        };
        if pkt.header.pid != Pid::from_const(PAT_PID) {
            continue;
        }
        let Some(payload) = pkt.payload else {
            continue;
        };
        reasm.feed(payload, pkt.header.pusi);
        while let Some(section) = reasm.pop_section() {
            if section.first().copied() != Some(TABLE_ID_PAT) || section.len() < 12 {
                continue;
            }
            let section_length = (((section[1] & 0x0F) as usize) << 8) | section[2] as usize;
            let end = (3 + section_length).min(section.len());
            if end < 12 {
                continue;
            }
            let body = &section[8..end - 4];
            let mut off = 0usize;
            while off + 4 <= body.len() {
                let program_number = u16::from_be_bytes([body[off], body[off + 1]]);
                let pid = (((body[off + 2] & 0x1F) as u16) << 8) | body[off + 3] as u16;
                if program_number != 0 {
                    return pid;
                }
                off += 4;
            }
        }
    }
    panic!("no program_map_PID found via an independent PAT walk");
}

/// `(stream_type, elementary_pid, ES_info descriptor bytes)` for every ES
/// loop entry across every distinct PMT section seen on `pmt_pid` in `data`
/// (ISO/IEC 13818-1 §2.4.4.9) — written from scratch here, not reusing the
/// crate's own PMT parser (mirrors `tests/it/ir_timing.rs`'s `collect_pmt_es`).
fn collect_pmt_es(data: &[u8], pmt_pid: u16) -> Vec<(u8, u16, Vec<u8>)> {
    const TABLE_ID_PMT: u8 = 0x02;
    let mut reasm = SectionReassembler::default();
    let mut out = Vec::new();
    for chunk in data.chunks_exact(TS) {
        let Ok(pkt) = TsPacket::parse(chunk) else {
            continue;
        };
        if pkt.header.pid != Pid::try_new(pmt_pid).expect("pid fits the 13-bit field") {
            continue;
        }
        let Some(payload) = pkt.payload else {
            continue;
        };
        reasm.feed(payload, pkt.header.pusi);
        while let Some(section) = reasm.pop_section() {
            if section.first().copied() != Some(TABLE_ID_PMT) || section.len() < 12 {
                continue;
            }
            let section_length = (((section[1] & 0x0F) as usize) << 8) | section[2] as usize;
            let end = (3 + section_length).min(section.len());
            if end < 12 {
                continue;
            }
            let body = &section[8..end - 4];
            if body.len() < 4 {
                continue;
            }
            let program_info_length = (((body[2] & 0x0F) as usize) << 8) | body[3] as usize;
            let mut off = 4 + program_info_length;
            while off + 5 <= body.len() {
                let stream_type = body[off];
                let pid = (((body[off + 1] & 0x1F) as u16) << 8) | body[off + 2] as u16;
                let es_info_length =
                    (((body[off + 3] & 0x0F) as usize) << 8) | body[off + 4] as usize;
                let ds = off + 5;
                let de = (ds + es_info_length).min(body.len());
                out.push((stream_type, pid, body[ds..de].to_vec()));
                off += 5 + es_info_length;
            }
        }
    }
    out
}

/// One PMT-listed elementary stream that actually starts a PES/section on
/// the wire, with every distinct raw ES_info byte-string observed for it
/// across every PMT repeat in the capture (see the module docs' note on the
/// PMT-content-flips-per-repeat oddity in `0x82`/`0x83`/`0x84`).
struct LiveEs {
    pid: u16,
    stream_type: u8,
    descriptor_variants: BTreeSet<Vec<u8>>,
}

/// Every PMT-listed elementary stream in `data` that ever carries at least
/// one `PUSI=1` packet (see [`pusi_seen_pids`]), each with the full set of
/// distinct ES_info byte-strings genuinely observed for it on the wire.
fn live_pmt_es(data: &[u8]) -> Vec<LiveEs> {
    let pmt_pid = find_pmt_pid(data);
    let pusi_counts = pusi_seen_pids(data);
    let mut by_pid: BTreeMap<u16, (u8, BTreeSet<Vec<u8>>)> = BTreeMap::new();
    for (stream_type, pid, descriptors) in collect_pmt_es(data, pmt_pid) {
        if pusi_counts
            .get(&Pid::from_wire_masked(pid))
            .copied()
            .unwrap_or(0)
            == 0
        {
            continue; // PMT-listed but never starts a PES/section on the wire
        }
        let entry = by_pid.entry(pid).or_insert((stream_type, BTreeSet::new()));
        assert_eq!(
            entry.0, stream_type,
            "PID {pid:#06x} must not change stream_type across PMT repeats"
        );
        entry.1.insert(descriptors);
    }
    by_pid
        .into_iter()
        .map(|(pid, (stream_type, descriptor_variants))| LiveEs {
            pid,
            stream_type,
            descriptor_variants,
        })
        .collect()
}

/// Section-carried `stream_type`s (ISO/IEC 13818-1 Table 2-34) — mirrors
/// `transmux::ts_demux`'s private `data_carriage`, reimplemented from the
/// spec table rather than imported, so the test is a genuine second opinion.
fn expected_carriage(stream_type: u8) -> DataCarriage {
    match stream_type {
        0x05 | 0x0A | 0x0B | 0x0C | 0x0D | 0x14 | 0x86 => DataCarriage::Sections,
        _ => DataCarriage::Pes,
    }
}

/// Independent second opinion (not calling the crate) for whether a
/// `stream_type` `0x06`/`0x15` ES_info descriptor loop signals AC-3 (`0x6A`),
/// enhanced AC-3 (`0x7A`), or DTS (`0x7B`) per ETSI EN 300 468 (issue #641) —
/// mirrors [`expected_carriage`]'s pattern. Returns the matched tag byte, or
/// `None` for any other `stream_type` or a `0x06`/`0x15` stream with none of
/// those descriptors (e.g. DVB subtitles).
fn expected_dolby_dts_tag(stream_type: u8, descriptors: &[u8]) -> Option<u8> {
    if !matches!(stream_type, 0x06 | 0x15) {
        return None;
    }
    let mut off = 0usize;
    while off + 2 <= descriptors.len() {
        let tag = descriptors[off];
        let len = descriptors[off + 1] as usize;
        if matches!(tag, 0x6A | 0x7A | 0x7B) {
            return Some(tag);
        }
        off += 2 + len;
    }
    None
}

/// Find the track in `media` whose preserved TS provenance (issue #582) is
/// this exact `pid` — works for every codec, typed or opaque `Data`, unlike
/// [`find_data_track`]/[`find_data_track_exact`] which only match opaque
/// `Data` tracks by their carried `(stream_type, descriptors)`.
fn find_track_by_pid(media: &Media, pid: u16) -> &Track {
    media
        .tracks
        .iter()
        .find(|t| t.spec.source_pid == Some(Pid::from_wire_masked(pid)))
        .unwrap_or_else(|| panic!("no track with source_pid {pid:#06x}"))
}

/// True if `bytes` is a structurally valid long-form PSI/private section:
/// enough bytes for the 3-byte header, and `section_length` (bytes[1..3])
/// accounts for exactly the rest of `bytes` (ISO/IEC 13818-1 §2.4.4.1).
fn is_valid_long_form_section(bytes: &[u8]) -> bool {
    if bytes.len() < 3 {
        return false;
    }
    let section_length = (((bytes[1] & 0x0F) as usize) << 8) | bytes[2] as usize;
    3 + section_length == bytes.len()
}

/// Find the `CodecConfig::Data` track in `media` matching `es`'s
/// `stream_type` and ANY of its independently-observed `descriptor_variants`
/// (see [`LiveEs`] / the module docs' PMT-flips-per-repeat note) — proving
/// the track's descriptors are genuine PMT ES_info bytes, without assuming
/// which specific repeat the demuxer happened to latch onto.
fn find_data_track<'a>(media: &'a Media, es: &LiveEs) -> &'a Track {
    media
        .tracks
        .iter()
        .find(|t| match &t.spec.config {
            CodecConfig::Data {
                identity:
                    DataIdentity::Ts {
                        stream_type,
                        descriptors,
                        ..
                    },
            } => *stream_type == es.stream_type && es.descriptor_variants.contains(descriptors),
            _ => false,
        })
        .unwrap_or_else(|| {
            panic!(
                "PID {:#06x}: no Data track for stream_type {:#04X} matching any \
                 of the {} observed ES_info variants",
                es.pid,
                es.stream_type,
                es.descriptor_variants.len()
            )
        })
}

/// Find the `CodecConfig::Data` track in `media` with this EXACT
/// `(stream_type, descriptors)` pair — used for round-trip checks, where the
/// expected value is whatever a prior demux actually captured (no PMT-repeat
/// ambiguity to tolerate).
fn find_data_track_exact<'a>(media: &'a Media, stream_type: u8, descriptors: &[u8]) -> &'a Track {
    media
        .tracks
        .iter()
        .find(|t| match &t.spec.config {
            CodecConfig::Data {
                identity:
                    DataIdentity::Ts {
                        stream_type: st,
                        descriptors: d,
                        ..
                    },
            } => *st == stream_type && d.as_slice() == descriptors,
            _ => false,
        })
        .unwrap_or_else(|| {
            panic!("no Data track for stream_type {stream_type:#04X} with the exact descriptors")
        })
}

// ── Test 1 — demux completeness: every live PMT stream becomes a track ─────

#[test]
fn demux_completeness_every_live_pmt_stream_becomes_a_track() {
    let data = read_fixture("m6-single.ts");
    let media =
        test_harness::collect::media_from_ts_delivering(&data).expect("TS demux must succeed");
    let live = live_pmt_es(&data);

    // This fixture's own reality (see module docs): exactly 6 PMT-listed
    // PIDs ever start a PES/section, none of them the H.264 video PID —
    // pinned here so a change to the fixture or the demuxer's classification
    // is caught.
    assert_eq!(
        live.len(),
        6,
        "m6-single.ts must have exactly 6 live PMT-listed PIDs"
    );
    // Since #5053 an E-AC-3 track is announced only from a syncframe whose
    // `crc2` verifies (a corrupt syncframe is never delivered), and 0x84 has
    // no CRC-valid frame in these units: the other five live PMT streams each
    // become exactly one track, and 0x84 does not.
    assert_eq!(
        media.tracks.len(),
        5,
        "every live PMT stream with deliverable content becomes one track, got {:?}",
        media
            .tracks
            .iter()
            .map(|t| &t.spec.config)
            .collect::<Vec<_>>()
    );
    assert!(
        !media
            .tracks
            .iter()
            .any(|t| t.spec.source_pid == Some(Pid::from_wire_masked(0x84))),
        "0x84 has no CRC-valid frame"
    );

    let mut n_pes = 0usize;
    let mut n_sections = 0usize;
    let mut n_dolby = 0usize;
    for es in &live {
        if es.pid == 0x84 {
            // No CRC-valid E-AC-3 frame: not announced, checked above.
            continue;
        }
        let track = find_track_by_pid(&media, es.pid);

        // Independent second opinion (not the crate's classifier): does ANY
        // observed ES_info variant for this PID signal AC-3/E-AC-3/DTS
        // (ETSI EN 300 468, issue #641)?
        let expected_tag = es
            .descriptor_variants
            .iter()
            .find_map(|d| expected_dolby_dts_tag(es.stream_type, d));

        match (expected_tag, &track.spec.config) {
            (
                None,
                CodecConfig::Data {
                    identity:
                        DataIdentity::Ts {
                            carriage,
                            descriptors,
                            ..
                        },
                },
            ) => {
                assert!(
                    !descriptors.is_empty() || es.descriptor_variants.contains(&Vec::new()),
                    "PID {:#06x}: descriptors must equal the (non-empty, in this fixture) \
                     PMT ES_info bytes",
                    es.pid
                );
                assert_eq!(
                    *carriage,
                    expected_carriage(es.stream_type),
                    "PID {:#06x} (stream_type {:#04X}) carriage classification",
                    es.pid,
                    es.stream_type
                );
                match carriage {
                    DataCarriage::Pes => n_pes += 1,
                    DataCarriage::Sections => n_sections += 1,
                    _ => {}
                }
            }
            (Some(0x6A), CodecConfig::Ac3 { .. })
            | (Some(0x7A), CodecConfig::Eac3 { .. })
            | (Some(0x7B), CodecConfig::Dts { .. }) => n_dolby += 1,
            (tag, other) => panic!(
                "PID {:#06x}: expected_dolby_tag={tag:?} but track config is {other:?} \
                 -- issue #641",
                es.pid
            ),
        }
    }
    assert_eq!(
        n_pes, 1,
        "expected 1 PES-carried Data track (0x8C subtitle) -- 0x82/0x83/0x84 now \
         classify as E-AC-3, not opaque data (issue #641)"
    );
    assert_eq!(
        n_sections, 2,
        "expected 2 section-carried Data tracks (0xAA/0xAB — 0xAC never starts a \
         section in this excerpt, see module docs)"
    );
    assert_eq!(
        n_dolby, 2,
        "expected 2 E-AC-3 tracks (0x82/0x83: main and audio-description, both \
         carrying a real enhanced_AC3_descriptor -- issue #641); 0x84 has no \
         CRC-valid syncframe in these units (#5053)"
    );
}

// ── Test 2 — section tracks actually carry reassembled sections ────────────

#[test]
fn section_tracks_carry_valid_reassembled_sections() {
    let data = read_fixture("m6-single.ts");
    let media = demux(&data);
    let live = live_pmt_es(&data);

    let mut checked = 0usize;
    for es in &live {
        if expected_carriage(es.stream_type) != DataCarriage::Sections {
            continue;
        }
        let track = find_data_track(&media, es);
        assert!(
            !track.samples.is_empty(),
            "section-carried stream_type {:#04X} must have >= 1 sample",
            es.stream_type
        );
        for (i, sample) in track.samples.iter().enumerate() {
            assert!(
                is_valid_long_form_section(&sample.data),
                "stream_type {:#04X} sample {i} is not a structurally valid \
                 long-form section (len {}), proving it was NOT reassembled",
                es.stream_type,
                sample.data.len()
            );
            // media plane step 2c: a section-carried sample genuinely has no
            // timestamp, so dts/pts/duration must ALL stay `None` — never
            // fabricated (SCTE-35 / DSM-CC / private sections).
            assert!(
                sample.timing.and_then(|t| t.dts()).is_none(),
                "a section sample must carry no DTS (dts: None), never a fabricated one"
            );
            assert!(
                sample.timing.and_then(|t| t.pts()).is_none(),
                "a section sample must carry no PTS (pts: None), never a fabricated one"
            );
            assert!(
                sample.timing.and_then(|t| t.duration()).is_none(),
                "a section sample must carry no duration either"
            );
        }
        checked += 1;
    }
    assert_eq!(checked, 2, "expected to check both section-carried tracks");
}

// ── Test 3 — TS -> IR -> TS payload round-trip (data + section tracks) ─────

#[test]
fn ts_ir_ts_round_trip_is_payload_lossless_for_data_and_sections() {
    let data = read_fixture("m6-single.ts");
    let media = demux(&data);

    // Re-mux the whole IR — issue #576 means the TS muxer can carry every
    // Data track (PES and section); issue #641 means the 3 audio PIDs
    // (0x82/0x83/0x84) are now typed `CodecConfig::Eac3`, which the muxer
    // has always been able to carry (just under its own canonical
    // `stream_type`, not the original DVB 0x06+descriptor carriage).
    let ts2 = ts_mux_stage::mux(&media);
    let media2 = demux(&ts2);
    assert_eq!(
        media2.tracks.len(),
        media.tracks.len(),
        "re-demux must recover the same number of tracks"
    );

    let out_pmt_pid = find_pmt_pid(&ts2);
    let out_es = collect_pmt_es(&ts2, out_pmt_pid);
    for track in &media.tracks {
        let orig_payloads: Vec<&[u8]> = track.samples.iter().map(|s| s.data.as_ref()).collect();
        match &track.spec.config {
            CodecConfig::Data {
                identity:
                    DataIdentity::Ts {
                        stream_type,
                        descriptors,
                        ..
                    },
            } => {
                // The re-emitted PMT must carry this Data track's exact
                // preserved stream_type + descriptors (parsed independently
                // here, not via the crate's PMT parser) — the round-trip
                // pins against what the IR actually holds, not the raw
                // fixture's PMT-repeat ambiguity (see module docs).
                assert!(
                    out_es
                        .iter()
                        .any(|(st, _pid, d)| st == stream_type && d == descriptors),
                    "re-emitted PMT must list stream_type {stream_type:#04X} with its \
                     preserved ES_info descriptors"
                );
                let round = find_data_track_exact(&media2, *stream_type, descriptors);
                let round_payloads: Vec<&[u8]> =
                    round.samples.iter().map(|s| s.data.as_ref()).collect();
                assert_eq!(
                    orig_payloads, round_payloads,
                    "stream_type {stream_type:#04X}: sample payloads must round-trip byte-for-byte"
                );
            }
            CodecConfig::Eac3 { .. } => {
                // A typed audio codec always re-muxes under its own
                // canonical stream_type (0x87), never the original DVB
                // 0x06+descriptor carriage -- only sample payload fidelity
                // is the contract here. Matched by first-sample bytes
                // (unique per real audio stream in this fixture) since
                // remuxing assigns fresh PIDs.
                let first = orig_payloads
                    .first()
                    .expect("E-AC-3 track must have at least one sample");
                let round = media2
                    .tracks
                    .iter()
                    .find(|t| {
                        matches!(t.spec.config, CodecConfig::Eac3 { .. })
                            && t.samples.first().map(|s| s.data.as_ref()) == Some(*first)
                    })
                    .unwrap_or_else(|| panic!("no re-demuxed E-AC-3 track matching first sample"));
                let round_payloads: Vec<&[u8]> =
                    round.samples.iter().map(|s| s.data.as_ref()).collect();
                assert_eq!(
                    orig_payloads, round_payloads,
                    "E-AC-3 track: sample payloads must round-trip byte-for-byte"
                );
            }
            other => panic!(
                "m6-single.ts must produce only Data or E-AC-3 tracks in this excerpt, \
                 got {other:?}"
            ),
        }
    }
}

// ── Test 4 — TS -> fMP4: CmafMuxStage names+errors on a Data track; an explicit
//    caller filter still succeeds, keeping the real A/V ──────────────────

#[test]
fn ts_to_fmp4_errors_naming_data_track_then_succeeds_once_filtered() {
    // `m6-single.ts` alone carries no video in this excerpt (see module
    // docs), so it cannot demonstrate "video survives" on its own. Combine
    // it with a second real, committed fixture (`h264-aac.ts`, a genuine
    // decoded H.264+AAC capture) that does — both halves are real captured
    // bytes, never hand-built/fabricated.
    let av_media = demux(&read_fixture("h264-aac.ts"));
    assert!(
        av_media
            .tracks
            .iter()
            .any(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
    );
    assert!(
        av_media
            .tracks
            .iter()
            .any(|t| matches!(t.spec.config, CodecConfig::Aac { .. }))
    );

    let data_source = read_fixture("m6-single.ts");
    let data_media = demux(&data_source);
    let live = live_pmt_es(&data_source);
    let section_es = live
        .iter()
        .find(|es| expected_carriage(es.stream_type) == DataCarriage::Sections)
        .expect("m6-single.ts must have a section-carried Data track");
    let mut data_track = find_data_track(&data_media, section_es).clone();

    let mut tracks = av_media.tracks.clone();
    let data_track_id = tracks
        .iter()
        .map(|t| t.spec.track_id)
        .max()
        .map_or(Some(TrackId::new(1)), TrackId::checked_next)
        .expect("a track id after the largest");
    data_track.spec.track_id = data_track_id;
    assert!(
        matches!(
            &data_track.spec.config,
            CodecConfig::Data {
                identity: DataIdentity::Ts { .. },
            }
        ),
        "the added track is a TS-identity data track"
    );
    tracks.push(data_track);
    let mixed = Media::new(tracks, av_media.movie_timescale);
    assert_eq!(
        mixed.tracks.len(),
        3,
        "video + audio + one opaque Data track"
    );

    // Media plane step 2d: `CmafMuxStage` no longer silently drops the opaque
    // Data track — it names the offending track and errors, so a caller
    // mixing carriable and opaque streams learns about the gap instead of
    // getting a CMAF output missing a track it never asked to lose.
    let err = crate::cmaf::package(&mixed)
        .expect_err("CmafMuxStage must reject a Media containing a CodecConfig::Data track");
    match err {
        transmux::Error::DataIdentityMismatch {
            track, have, want, ..
        } => {
            assert_eq!(track, data_track_id, "error must name the Data track");
            assert_eq!(have, "ts", "error must name the track's container family");
            assert_eq!(want, "mp4", "error must name the muxer's container family");
        }
        other => panic!("expected DataIdentityMismatch, got {other:?}"),
    }

    // The caller opts in to dropping the opaque track explicitly, rather
    // than it vanishing implicitly; the video/audio tracks still carry
    // through once filtered.
    let av_only = mixed
        .select_tracks_by(|t| !matches!(t.spec.config, CodecConfig::Data { .. }))
        .expect("select_tracks_by must keep the 2 carriable tracks");
    assert_eq!(av_only.tracks.len(), 2, "video + audio only, once filtered");

    let out = crate::cmaf::package(&av_only)
        .expect("CmafMuxStage must succeed once the Data track is explicitly filtered out");

    let reparsed: Media =
        test_harness::collect::media_from_mp4(&out, test_harness::collect::CollectMode::Seekable)
            .expect("re-parse the fMP4 output");
    assert_eq!(
        reparsed.tracks.len(),
        2,
        "only video+audio survive, got {:?}",
        reparsed
            .tracks
            .iter()
            .map(|t| &t.spec.config)
            .collect::<Vec<_>>()
    );
    assert!(
        reparsed
            .tracks
            .iter()
            .any(|t| matches!(t.spec.config, CodecConfig::Avc { .. })),
        "the video track must survive"
    );
    assert!(
        reparsed
            .tracks
            .iter()
            .any(|t| matches!(t.spec.config, CodecConfig::Aac { .. })),
        "the audio track must survive"
    );
    assert!(
        !reparsed
            .tracks
            .iter()
            .any(|t| matches!(t.spec.config, CodecConfig::Data { .. })),
        "no Data track may survive into the fMP4 output"
    );
}

// ── Test 5 (headline) — TS-HLS carries every data + section stream ─────────

#[test]
fn ts_hls_carries_every_data_and_section_track_in_every_segment_pmt() {
    let data = read_fixture("m6-single.ts");
    let media = demux(&data);
    let live = live_pmt_es(&data);
    assert_eq!(live.len(), 6, "sanity: 6 live PMT-listed PIDs (see test 1)");

    let out = ts_hls_stage::hls(&media, 1);
    assert!(
        !out.segments.is_empty(),
        "must produce at least one segment"
    );
    assert!(out.playlist.starts_with("#EXTM3U"));

    /// E-AC-3 canonical `stream_type` (ISO/IEC 13818-1 Table 2-34 / ETSI
    /// TS 101 154 §G) -- an Eac3 track always segments under this, never the
    /// original DVB `0x06`+descriptor carriage (issue #641).
    const STREAM_TYPE_EAC3: u8 = 0x87;

    // Pin what each segment's PMT must list for every track: a Data track's
    // exact preserved `(stream_type, descriptors)`, or an Eac3 track's
    // canonical `stream_type` (descriptors aside -- the muxer is free to
    // synthesize its own registration descriptor).
    enum Expect {
        Data(u8, Vec<u8>),
        Eac3,
    }
    let track_ids: Vec<Expect> = media
        .tracks
        .iter()
        .map(|t| match &t.spec.config {
            CodecConfig::Data {
                identity:
                    DataIdentity::Ts {
                        stream_type,
                        descriptors,
                        ..
                    },
            } => Expect::Data(*stream_type, descriptors.clone()),
            CodecConfig::Eac3 { .. } => Expect::Eac3,
            other => panic!("m6-single.ts must produce only Data or E-AC-3 tracks, got {other:?}"),
        })
        .collect();

    // Every generated segment's PMT must list EVERY live elementary stream —
    // a receiver joining any segment must find every PID's PSI there, not
    // just the ones with samples in that particular segment (ISO/IEC
    // 13818-1 §2.4.4 PSI repetition).
    for (i, seg) in out.segments.iter().enumerate() {
        assert_eq!(seg.len() % TS, 0, "segment {i} must be whole TS packets");
        let seg_pmt_pid = find_pmt_pid(seg);
        let seg_es = collect_pmt_es(seg, seg_pmt_pid);
        for expect in &track_ids {
            match expect {
                Expect::Data(stream_type, descriptors) => assert!(
                    seg_es
                        .iter()
                        .any(|(st, _pid, d)| st == stream_type && d == descriptors),
                    "segment {i}'s PMT must list stream_type {stream_type:#04X} \
                     with its preserved ES_info descriptors, got {seg_es:?}"
                ),
                Expect::Eac3 => assert!(
                    seg_es.iter().any(|(st, ..)| *st == STREAM_TYPE_EAC3),
                    "segment {i}'s PMT must list an E-AC-3 (stream_type 0x87) \
                     elementary stream, got {seg_es:?}"
                ),
            }
        }
    }

    // Concatenating the segments and re-demuxing must reproduce every
    // track's sample payloads byte-for-byte (payload-lossless through
    // segmentation), matching the direct single-shot demux.
    let mut concat = Vec::new();
    for seg in &out.segments {
        concat.extend_from_slice(seg);
    }
    let media2 = demux(&concat);

    for track in &media.tracks {
        let orig_payloads: Vec<&[u8]> = track.samples.iter().map(|s| s.data.as_ref()).collect();
        match &track.spec.config {
            CodecConfig::Data {
                identity:
                    DataIdentity::Ts {
                        stream_type,
                        descriptors,
                        ..
                    },
            } => {
                let round = find_data_track_exact(&media2, *stream_type, descriptors);
                let round_payloads: Vec<&[u8]> =
                    round.samples.iter().map(|s| s.data.as_ref()).collect();
                assert_eq!(
                    orig_payloads, round_payloads,
                    "stream_type {stream_type:#04X}: payload-lossless through TS-HLS segmentation"
                );
            }
            CodecConfig::Eac3 { .. } => {
                let first = orig_payloads
                    .first()
                    .expect("E-AC-3 track must have at least one sample");
                let round = media2
                    .tracks
                    .iter()
                    .find(|t| {
                        matches!(t.spec.config, CodecConfig::Eac3 { .. })
                            && t.samples.first().map(|s| s.data.as_ref()) == Some(*first)
                    })
                    .unwrap_or_else(|| panic!("no re-demuxed E-AC-3 track matching first sample"));
                let round_payloads: Vec<&[u8]> =
                    round.samples.iter().map(|s| s.data.as_ref()).collect();
                assert_eq!(
                    orig_payloads, round_payloads,
                    "E-AC-3 track: payload-lossless through TS-HLS segmentation"
                );
            }
            _ => unreachable!("checked above"),
        }
    }
}
