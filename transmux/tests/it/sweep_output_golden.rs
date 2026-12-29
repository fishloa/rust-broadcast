//! Before/after output-equality guard for the transmux optimization sweep
//! (#1079/#1080/#1081). Each refactor of a demux/mux output path must leave the
//! output byte-identical on the committed real fixtures. The expected values
//! below were captured from the pre-refactor code (FNV-1a 64 over the full
//! `Debug` rendering of the produced IR / bytes), so a changed byte anywhere
//! fails here.
#![cfg(feature = "std")]

use crate::ts_mux_stage;
use broadcast_core::ids::TrackId;
use core::time::Duration;
use test_harness::collect::CollectedSelectExt;

use test_harness::values::timescale;
fn fnv1a(bytes: &[u8]) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    bytes
        .iter()
        .fold(OFFSET, |h, &b| (h ^ u64::from(b)).wrapping_mul(PRIME))
}

/// `Sample` formerly carried three flat optional timestamp fields (`dts`,
/// `pts`, `duration`, each `Option<i64>`/`Option<u32>`); #2657 folds them
/// into one `timing: Option<SampleTiming { dts, pts, duration }>` (the inner
/// values are then bare, not `Option`). The goldens were captured against the
/// flat form. Render the flat shape again so every hash still proves the
/// demux output itself is unchanged: the values are identical, only the
/// wrapper shape differs.
fn sample_timing_debug(s: &str) -> String {
    const FIELD: &str = ", timing: ";
    let mut out = String::with_capacity(s.len() + s.len() / 8);
    let mut rest = s;
    while let Some(i) = rest.find(FIELD) {
        out.push_str(&rest[..i]);
        let after = &rest[i + FIELD.len()..];
        if let Some(brace) = after.strip_prefix("Some(Timed { ") {
            // The three fields are fixed and in this order: dts, pts, duration.
            let Some(dts_i) = brace.find("dts: ") else {
                out.push_str(FIELD);
                rest = after;
                continue;
            };
            let body = &brace[dts_i + 5..];
            let Some(pts_i) = body.find(", pts: ") else {
                out.push_str(FIELD);
                rest = after;
                continue;
            };
            let dts = &body[..pts_i];
            let dur_body = &body[pts_i + 7..];
            let Some(dur_i) = dur_body.find(", duration: ") else {
                out.push_str(FIELD);
                rest = after;
                continue;
            };
            let pts = &dur_body[..dur_i];
            let after_dur = &dur_body[dur_i + 12..];
            let Some(close_i) = after_dur.find(" })") else {
                out.push_str(FIELD);
                rest = after;
                continue;
            };
            let duration = &after_dur[..close_i];
            // The old flat form stored a zero duration (the "no span" sentinel)
            // as `duration: Some(0)`; the enum now states `None` for it. Map
            // back so the goldens captured against the flat shape keep proving
            // the demux/mux output itself is unchanged.
            let duration = if duration == "None" {
                "Some(0)"
            } else {
                duration
            };
            out.push_str(&format!(
                ", dts: Some({dts}), pts: Some({pts}), duration: {duration}"
            ));
            // `close_i` points at the ` })` closing `Timed { .. }` and
            // the `Some(..)` wrapper; skip all three characters.
            rest = &after_dur[close_i + 3..];
        } else if let Some(brace) = after.strip_prefix("Some(DurationOnly { ") {
            // A duration-only sample has no timestamps: render the flat shape
            // the goldens captured before the enum split.
            let Some(dur_i) = brace.find("duration: ") else {
                out.push_str(FIELD);
                rest = after;
                continue;
            };
            let body = &brace[dur_i + 10..];
            let Some(close_i) = body.find(" })") else {
                out.push_str(FIELD);
                rest = after;
                continue;
            };
            let duration = &body[..close_i];
            out.push_str(&format!(
                ", dts: None, pts: None, duration: Some({duration})"
            ));
            rest = &body[close_i + 3..];
        } else if let Some(none) = after.strip_prefix("None") {
            out.push_str(", dts: None, pts: None, duration: None");
            rest = none;
        } else {
            out.push_str(FIELD);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// `Debug` of a `Media` minus the trailing `degraded` field added by #1144,
/// so the goldens captured before that field keep proving the demux output
/// itself is unchanged. `degraded` is the last field; the TS demux now fills
/// it (continuity gaps on `m6-single.ts`), which is pinned by
/// `ts_sync_loss_degraded.rs` instead.
/// `HEVCConfigurationBox` gained `reserved: HvcCReserved { .. }` (the hvcC
/// reserved runs carried as read, #4304), which renders in `Debug`. The
/// goldens were captured before the field existed, and every source file these
/// goldens read carries the all-ones runs the field defaults to, so dropping
/// the field keeps each hash proving the demux output itself is unchanged.
fn no_hvcc_reserved_debug(s: &str) -> String {
    const FIELD: &str = ", reserved: HvcCReserved { ";
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find(FIELD) {
        out.push_str(&rest[..at]);
        let after = &rest[at + FIELD.len()..];
        match after.find(" }") {
            Some(end) => rest = &after[end + " }".len()..],
            None => {
                rest = &rest[at..];
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `HEVCConfigurationBox::trailing`, `Ac3SpecificBox::reserved` and
/// `Ec3Substream::reserved` (the bytes and reserved bits carried as read, and the `avcC`, `vvcC` and `esds` reserved bits of #4642,
/// #4615/#4619) render in `Debug`. The goldens were captured before they
/// existed and every source file they read has no bytes after its `hvcC` and
/// zero reserved bits in its `dac3`/`dec3`, so removing the empty or zero
/// renderings keeps each hash proving the demux output itself is unchanged.
fn no_carried_config_bits_debug(s: &str) -> String {
    test_fixtures::without_default_reserved_debug(s)
        .replace(", trailing: []", "")
        .replace(", reserved: Reserved(0)", "")
        .replace(
            ", reserved: Ec3SubstreamReserved { after_bsid: Reserved(0), after_lfeon: Reserved(0), in_place_of_chan_loc: Reserved(0) }",
            "",
        )
}

fn media_debug(media: &test_harness::collect::Collected) -> String {
    // The collected form moved out of the library and was renamed; the goldens
    // were captured with the old type names in `Debug`, so normalise them back
    // rather than re-blessing every hash for a test-only rename.
    let rendered = format!("{media:?}")
        .replace("CollectedTrack", "Track")
        .replace("Collected", "Media");
    let rendered = no_carried_config_bits_debug(&no_hvcc_reserved_debug(&rendered));
    let s = legacy_pcr_debug(&legacy_pid_debug(&no_track_encryption_debug(
        &no_protection_debug(&no_display_debug(&sample_timing_debug(&no_trim_debug(
            &legacy_data_config_debug(&rendered),
        )))),
    )));
    match s.rfind(", degraded: [") {
        Some(i) => format!("{} }}", &s[..i]),
        None => s,
    }
}

/// `TrackSpec::display` (the display-geometry Phase 1a field) and
/// `Sample::display` (Phase 2's per-access-unit tag) render in `Debug` as
/// `, display: <value>` (`None` or `Some(..)` with nested commas); the goldens
/// were captured before either field existed. Drop the field (the value runs
/// to the next comma or closing brace at nesting depth 0) so every hash still
/// proves the demux output itself is unchanged: no golden is re-captured for
/// these fields. The geometry is pinned by `display_geometry.rs` and
/// `display_change.rs`. The pattern is removed from the *whole* rendering,
/// Sample fields included, because `Sample::display` is a `DisplayInfo` that
/// may itself hold a `Sample` (an encoder-config record); that is why the RTP
/// golden renders its samples through this mask too.
fn no_display_debug(s: &str) -> String {
    const FIELD: &str = ", display: ";
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(FIELD) {
        out.push_str(&rest[..i]);
        let after = &rest[i + FIELD.len()..];
        let mut depth = 0usize;
        let mut end = after.len();
        for (j, c) in after.char_indices() {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' => depth = depth.saturating_sub(1),
                '}' if depth == 0 => {
                    // keep the space `Debug` puts before the closing brace
                    end = after[..j].trim_end().len();
                    break;
                }
                '}' => depth -= 1,
                ',' if depth == 0 => {
                    end = j;
                    break;
                }
                _ => {}
            }
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// Remove one `Debug` field (`, name: ` up to the next comma or closing brace
/// at nesting depth 0) from a whole rendering.
fn drop_debug_field(s: &str, field: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(field) {
        out.push_str(&rest[..i]);
        let after = &rest[i + field.len()..];
        let mut depth = 0usize;
        let mut end = after.len();
        for (j, c) in after.char_indices() {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' => depth = depth.saturating_sub(1),
                '}' if depth == 0 => {
                    end = after[..j].trim_end().len();
                    break;
                }
                '}' => depth -= 1,
                ',' if depth == 0 => {
                    end = j;
                    break;
                }
                _ => {}
            }
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// `Sample::trim` and `TrackSpec::padding` are the IR's gapless trim,
/// `TrackSpec::pre_roll` its decoder pre-roll requirement, and the collected
/// form carries the gapless-signal disagreements. The goldens were captured
/// before those fields existed, and every hash must keep proving that the
/// demuxed bytes and timing are unchanged; the values themselves are pinned
/// field by field in `gapless.rs`.
fn no_trim_debug(s: &str) -> String {
    let s = drop_debug_field(s, ", trim: ");
    let s = drop_debug_field(&s, ", padding: ");
    let s = drop_debug_field(&s, ", pre_roll: ");
    drop_debug_field(&s, ", gapless_conflicts: ")
}

/// `CodecConfig::Data` used to render its TS fields directly (`Data {
/// stream_type: 6, descriptors: [...], carriage: Pes }`); they now sit inside
/// `identity: DataIdentity::Ts { .. }`. Flatten that one wrapper back so the
/// goldens keep proving the demux output itself is unchanged.
fn legacy_data_config_debug(s: &str) -> String {
    const OPEN: &str = "Data { identity: Ts { ";
    const CLOSE: &str = " } }";
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(OPEN) {
        out.push_str(&rest[..i]);
        out.push_str("Data { ");
        let after = &rest[i + OPEN.len()..];
        match after.find(CLOSE) {
            Some(end) => {
                out.push_str(&after[..end]);
                out.push_str(" }");
                rest = &after[end + CLOSE.len()..];
            }
            None => {
                out.push_str(after);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// `Sample::protection` and `TrackSpec::protection` render in `Debug` as
/// `, protection: <value>`; the goldens were captured before either field
/// existed. Drop the field (the value runs to the next comma or closing brace
/// at nesting depth 0), exactly as [`no_display_debug`] does for `display`, so
/// every hash still proves the demux output itself is unchanged.
fn no_protection_debug(s: &str) -> String {
    const FIELD: &str = ", protection: ";
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(FIELD) {
        out.push_str(&rest[..i]);
        let after = &rest[i + FIELD.len()..];
        let mut depth = 0usize;
        let mut end = after.len();
        for (j, c) in after.char_indices() {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' => depth = depth.saturating_sub(1),
                '}' if depth == 0 => {
                    end = after[..j].trim_end().len();
                    break;
                }
                '}' => depth -= 1,
                ',' if depth == 0 => {
                    end = j;
                    break;
                }
                _ => {}
            }
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// `Track` used to carry an `encryption` field that rendered as
/// `, encryption: None`; it is gone (protection now rides on the samples and
/// the track spec), but the goldens were captured with it. Re-insert the
/// absent field so every hash still proves the demux output itself is
/// unchanged.
fn no_track_encryption_debug(s: &str) -> String {
    const FIELD: &str = ", start_decode_time: ";
    let mut out = String::with_capacity(s.len() + s.len() / 16);
    let mut rest = s;
    while let Some(i) = rest.find(FIELD) {
        out.push_str(&rest[..i + FIELD.len()]);
        let after = &rest[i + FIELD.len()..];
        match after.find('}') {
            Some(end) => {
                out.push_str(after[..end].trim_end());
                out.push_str(", encryption: None ");
                rest = &after[end..];
            }
            None => {
                out.push_str(after);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// Typed PIDs (#1159) render as `Pid(0x0100)` in `Debug`; the goldens were
/// captured when the same field was a bare `u16` (`256`). Rewrite every
/// `Pid(0xNNNN)` back to the decimal it used to print, so the hash keeps
/// proving the demux output itself is unchanged (a differing PID *value*
/// still changes the text and fails).
fn legacy_pid_debug(s: &str) -> String {
    const OPEN: &str = "Pid(0x";
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(OPEN) {
        out.push_str(&rest[..i]);
        let after = &rest[i + OPEN.len()..];
        match after.find(')') {
            Some(end) if u16::from_str_radix(&after[..end], 16).is_ok() => {
                out.push_str(&u16::from_str_radix(&after[..end], 16).unwrap().to_string());
                rest = &after[end + 1..];
            }
            _ => {
                out.push_str(OPEN);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `PcrSample::pcr` was a flat `pcr_27mhz: u64` (#2652) and now carries the
/// wire `mpeg_ts::Pcr`, which `Debug` renders as `pcr: Pcr(Clock27(<ticks>))`.
/// Rewrite that back to `pcr_27mhz: <ticks>` so the goldens keep proving the
/// recovered PCR timeline itself is unchanged: a different base/extension
/// still changes the ticks and fails.
fn legacy_pcr_debug(s: &str) -> String {
    const OPEN: &str = "pcr: Pcr(Clock27(";
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(OPEN) {
        out.push_str(&rest[..i]);
        let after = &rest[i + OPEN.len()..];
        match after.find("))") {
            Some(end) if after[..end].parse::<u64>().is_ok() => {
                out.push_str("pcr_27mhz: ");
                out.push_str(&after[..end]);
                rest = &after[end + 2..];
            }
            _ => {
                out.push_str(OPEN);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn fixture(rel: &str) -> Option<Vec<u8>> {
    let p = test_fixtures::root().join("../fixtures").join(rel);
    std::fs::read(p).ok()
}

/// Record a mismatch (every fixture is reported, not just the first).
fn check(bad: &mut Vec<String>, name: &str, got: u64, want: u64) {
    eprintln!("golden {name}: {got:#018x}");
    if got != want {
        bad.push(format!("{name}: {got:#018x} != {want:#018x}"));
    }
}

// Re-pinned for #4572 (0x8310cf8cecaa56f7 and 0x008239034562de4c before): ONLY
// the two Program Streams that carry an MPEG-1 audio stream (`stream_id` 0xC0)
// move, because the demuxer now announces it as a track of its own (39 layer II
// frames each, ffprobe's packet count); their video track is unchanged
// (`fixtures/ps/demux-baseline.txt` keeps its track=0 lines).
const PS_FIXTURES: &[(&str, u64)] = &[
    ("ps/h264-ac3.ps", 0xe24863d1ee914de7),
    ("ps/ffmpeg-h264-noaud.ps", 0x0f41a64caef35ce5),
    ("ps/ffmpeg-mpeg2video-mp2.ps", 0xb0f9410ba2c09a1f),
    ("ps/ffmpeg-mpeg2video-2xac3.ps", 0xa7dbc0815658589c),
    ("ps/ffmpeg-ac3-dts.ps", 0x4f5d8d8a7f521ba2),
    ("ps/ffmpeg-mpeg2-ps.mpg", 0xbbbb1ffc08889707),
];

#[test]
fn ps_demux_output_is_unchanged() {
    let mut bad = Vec::new();
    for &(rel, want) in PS_FIXTURES {
        let Some(bytes) = fixture(rel) else {
            eprintln!("SKIPPED {rel}: fixture missing");
            continue;
        };
        let media = test_harness::collect::media_from_ps(bytes.as_slice(), 4096).expect(rel);
        check(&mut bad, rel, fnv1a(media_debug(&media).as_bytes()), want);
    }
    assert!(bad.is_empty(), "output changed: {bad:?}");
}

// Note: `mkv/vp9-opus.webm` and `mkv/vp9-opus.mkv` hash identically on purpose.
// The two files carry the same VP9 + Opus content (same encode, remuxed between
// the WebM and Matroska container flavours), and the demuxer's `Media` IR (which
// is what is hashed) holds codec config + samples + timing only, nothing about
// the container flavour, so the `Debug` rendering is genuinely identical.
// Re-pinned for #4422 (0x9847beadbf70bead and 0xd77d3469e7e72cf3 before): ONLY
// the AAC `esds` `ES_ID` moves, 0 -> 1 (the one audio `ES_ID`,
// `isobmff::mp4esds::AUDIO_ES_ID`, the demuxers already used); the video-AAC
// fixtures `h264-aac.mkv` and `hevc-aac.mkv` are the two that carry AAC.
// Re-pinned for the VP8 `vp08` carriage (0x44663f064ecc766b before): ONLY
// `vp8-opus.webm` moves, because `CodecConfig::Vp8` gained its `vpcC` record
// (`config`) and the hash is of the IR `Debug`; no sample byte, timestamp or
// flag changed (`fixtures/mkv/golden/vp8-opus.webm.txt` still passes).
// Re-pinned for #4545 (0xfec110a63d715331 and 0xc16795161aa8e4d4 before): ONLY
// the Opus `dOps` `Version` moves, 1 -> 0 (it was copied from the `OpusHead`
// version, which is 1; the Opus-in-ISOBMFF box is `Version` 0). The three
// fixtures that carry Opus are the three that move; no sample byte, timestamp
// or flag changed.
// Re-pinned for #4570 (0x18e235bb7fa9ae0a and 0x218694e0ed89a90e before): ONLY
// the two Matroska fixtures with B-frame video move (`h264-aac.mkv`,
// `hevc-aac.mkv`, reorder depth 2). Their video samples now carry a decode
// time (-57 ms, -17 ms, 23 ms, 63 ms ... for the first, where `dts` was `pts`)
// and the 40 ms duration of the step to the next decode time (it was the gap to
// the next Block in storage order: 160 ms, 0 ms ...); `pts`, sample bytes and
// flags are unchanged, as are the audio tracks and the five fixtures without
// reordering.
const WEBM_FIXTURES: &[(&str, u64)] = &[
    ("mkv/vp9-opus.webm", 0xaf692e9df0eed1a4),
    ("mkv/vp8-opus.webm", 0x34aafe8bf142d9db),
    ("mkv/vorbis.webm", 0x67143f51c09cf65e),
    ("mkv/h264-aac.mkv", 0xa70301442b8f932e),
    ("mkv/vp9-opus.mkv", 0xaf692e9df0eed1a4),
    ("mkv/hevc-aac.mkv", 0xb6dc8a8e27e95983),
];

#[test]
fn webm_demux_output_is_unchanged() {
    let mut bad = Vec::new();
    for &(rel, want) in WEBM_FIXTURES {
        let Some(bytes) = fixture(rel) else {
            eprintln!("SKIPPED {rel}: fixture missing");
            continue;
        };
        let media = test_harness::collect::media_from_matroska(
            bytes.as_slice(),
            test_harness::collect::CollectMode::Seekable,
        )
        .expect(rel);
        check(&mut bad, rel, fnv1a(media_debug(&media).as_bytes()), want);
    }
    assert!(bad.is_empty(), "output changed: {bad:?}");
}

const TS_FIXTURES: &[(&str, u64)] = &[
    ("ts/h264/main.ts", 0xe8a04393ee137ee8),
    ("ts/h264-aac.ts", 0x51871212618d1ded),
    // Re-captured for #1160: the real capture's three E-AC-3 tracks gain the
    // syncframes that straddled PES boundaries (4/5/1 -> 7/6/3 samples).
    // Re-blessed for #1186 (0x3f5fdf623443b19f before): ONLY the second E-AC-3
    // track's `dec3` `bsmod` changes (2 -> 0); every sample (bytes, dts, pts,
    // duration) and every other track is identical (diffed field by field).
    // E-AC-3 config recovery now requires the first access unit to be
    // provably complete (an independent frame followed by a valid next
    // independent frame, ETSI TS 102 366 §E.1.3.1.2). This capture's first
    // PES holds an isolated frame (`bsmod` 2) that is NOT followed by another
    // valid syncframe at its end (the following frames sit at non-contiguous
    // offsets), so the old code built the `dec3` from an unverified frame;
    // the chain-verified frames of the stream, and 6 of its 7 samples, are
    // `bsmod` 0, which is what the config now says.
    // Re-captured for #1255: one more real E-AC-3 frame is recovered on the
    // first track (7 -> 8 samples, `audio_pes_straddle` pins the counts). A `0B 77`
    // pair inside the payload whose byte 5 reads as bsid <= 8 used to be parsed as
    // an E-AC-3 header with a garbage length and swallow it; it is now an
    // AC-3-shaped candidate rejected by its CRC. The other tracks are unchanged.
    // Re-blessed for the StreamingTsDemux E-AC-3 promotion fix (0x9f5eebcfded0fbdd
    // before): ONLY the second E-AC-3 track's `dec3` `bsmod` changes (0 -> 2),
    // diffed field by field; every sample and every other track is identical.
    // The probe no longer waits for a chain-verified first access unit when the
    // frame chain after the first whole frame is broken (lost packets): waiting
    // stalled that track, and in PMT order every track behind it, on a live feed
    // (zenith regression). The config is built from that first frame, as 0.26.0
    // did, so its `bsmod` is the isolated frame's (see #1186 note above).
    // Re-pinned for #4717 (0xf1c0bc83662f59e7 before): the default policy drops
    // a unit that lost packets, pre-PMT units included, so the three E-AC-3
    // tracks (every unit damaged) are absent and the Data track on PID 140
    // loses one unit; no surviving sample changed (verified sample by sample
    // against the previous output).
    // Re-pinned again (0x424e322fec26c74c before): the Data track whose only
    // access unit is unstamped is now untimed instead of stamped 0; the bytes
    // and every other track are unchanged (`fixtures/ts/demux-baseline.txt`).
    // Re-pinned for #5048 (0x71e402a43adf0a93 before): `PesAssembler` now
    // closes a bounded PES at its stated `PES_packet_length` and discards a
    // unit a continuity gap caught. The Data track on PID 140 (0x8C) goes from
    // 1 sample to 6: each of its bounded PES completes at its stated length as
    // a whole unit instead of being spliced to the next PUSI and cut by a gap
    // (five `padding_stream` units of 1, 1, 8, 1, 8 payload bytes beside the
    // 28-byte subtitle PES); the two E-AC-3 tracks and the other Data track are
    // unchanged.
    // Re-pinned for #5053 (0xe8e4bb3b504f8d05 before): a damaged AC-3 /
    // E-AC-3 PES unit is salvaged frame by frame under `Drop` (the policy here)
    // — each syncframe whose `crc2` verifies is delivered, the broken ones
    // dropped. The E-AC-3 PIDs 0x82 (1 sample) and 0x83 (1 sample) are back
    // (every frame of their damaged units fails the CRC except those two), the
    // Data track on 0x8C and the other Data tracks are unchanged.
    // Re-pinned for #5037 (0xb534cef8d6036562 before): a `padding_stream` PES
    // (`stream_id` 0xBE) is stuffing and is dropped at demux, never delivered.
    // ONLY the Data track on PID 0x8C (140) changes: its six samples were the
    // twenty-eight-byte `private_stream_1` subtitle PES and five 8-byte `0xFF`
    // `padding_stream` PES (#5048's bounded-PES count); it is now 1 sample,
    // the subtitle PES alone, timed at its own wire PTS 7418703136 (the
    // padding units ahead of it used to anchor the track untimed at 0). The
    // two E-AC-3 tracks (0x82, 0x83) and the Data tracks on 170 and 171 are
    // byte-identical, and so is every other fixture's hash.
    ("ts/m6-single.ts", 0x26e6c3fc0e4fe6b7),
    // 0x322faa14c5c28795 before #1161: the capture is field-coded (PAFF), and
    // is now one sample per field pair (293 fields -> 147 samples) instead of
    // one per field. Every other fixture is unchanged.
    ("ts/gulli-opengop.ts", 0xb0b2ccb9bf3c83e7),
    ("ts/pts-wrap.ts", 0x446b6222520c1313),
    ("ts/aac-5-1-640k.ts", 0x0c69bd29aae724c7),
    ("ts/dts/dts-core.ts", 0x049622d2b28d2388),
    // Re-captured for #1160 (cross-PES audio carry): this fixture re-chunks 39
    // real MP2 frames at 2000-byte PES payloads, so the old per-PES splitter
    // dropped every straddling frame; the carry now recovers all 39 (see
    // `mpeg_audio_resyncs_across_pes_boundaries`). Every other fixture here
    // is frame-aligned and is byte-identical to before.
    // Re-captured again for #1162 R2: the MPEG audio `esds` now carries
    // `maxBitrate`/`avgBitrate` from the first frame header (was 0), so the
    // IR `Debug` text changes; the samples are unchanged.
    ("ts/legacy/mpeg2-mp2-pes-misaligned.ts", 0x3459220532f49676),
];

#[test]
fn ts_demux_output_is_unchanged() {
    let mut bad = Vec::new();
    for &(rel, want) in TS_FIXTURES {
        let Some(bytes) = fixture(rel) else {
            eprintln!("SKIPPED {rel}: fixture missing");
            continue;
        };
        let media = test_harness::collect::media_from_ts(bytes.as_slice()).expect(rel);
        check(&mut bad, rel, fnv1a(media_debug(&media).as_bytes()), want);
    }
    assert!(bad.is_empty(), "output changed: {bad:?}");
}

#[test]
fn rtp_stream_depacketiser_output_is_unchanged() {
    use transmux::pipeline::CodecConfig;
    use transmux::rtp::RtpMediaKind;
    use transmux::{RtpPacketiserStage, RtpStreamDepacketiser, RtpStreamTrack};
    let Some(data) = fixture("ts/h264-aac.ts") else {
        eprintln!("SKIPPED ts/h264-aac.ts");
        return;
    };
    let media = test_harness::collect::media_from_ts(data.as_slice()).unwrap();
    let video_only = media
        .select_tracks_by(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
        .unwrap();
    let config = video_only.tracks[0].spec.config.clone();
    let out = crate::rtp_run::packetise(
        &video_only,
        RtpPacketiserStage::new(1400).with_ssrc(0x1234_5678),
    );
    let stream = out
        .streams
        .iter()
        .find(|s| s.kind == RtpMediaKind::H264)
        .unwrap();
    let mut d = RtpStreamDepacketiser::new(
        vec![RtpStreamTrack::new(
            TrackId::new(1),
            RtpMediaKind::H264,
            config,
            timescale(90_000),
        )],
        test_harness::collect::rtp_limits(),
    );
    let mut samples = Vec::new();
    for p in &stream.packets {
        samples.extend(d.push(TrackId::new(1), &p.as_contiguous()).unwrap());
    }
    samples.extend(d.flush(TrackId::new(1)).unwrap());
    let mut bad = Vec::new();
    check(
        &mut bad,
        "rtp-stream",
        fnv1a(
            no_trim_debug(&no_protection_debug(&no_display_debug(
                &sample_timing_debug(&format!("{samples:?}")),
            )))
            .as_bytes(),
        ),
        0x22e1_7964_99e2_9ce6,
    );
    assert!(bad.is_empty(), "output changed: {bad:?}");
}

fn h264_aac_media() -> Option<test_harness::collect::Collected> {
    let data = fixture("ts/h264-aac.ts")?;
    Some(test_harness::collect::media_from_ts(data.as_slice()).unwrap())
}

#[test]
fn muxer_outputs_are_unchanged() {
    let Some(media) = h264_aac_media() else {
        eprintln!("SKIPPED ts/h264-aac.ts");
        return;
    };
    let mut bad = Vec::new();
    let faststart = crate::progressive_support::package(&media, true);
    check(
        &mut bad,
        "progressive-faststart",
        fnv1a(&faststart),
        0x0d60444d4345e766,
    );
    let tail = crate::progressive_support::package(&media, false);
    check(
        &mut bad,
        "progressive-moov-last",
        fnv1a(&tail),
        0x88ca21e79f4aa26c,
    );
    let mkv = crate::mkv_bytes::mux_pts_ordered(&mut crate::mkv_bytes::stage(&media), &media);
    let mkv = crate::mkv_bytes::whole_file_equivalent(&mkv);
    check(&mut bad, "mkv", fnv1a(&mkv), 0xf3db485ac205dbe1);
    // The golden pins the once-only-PSI layout (PAT/PMT at the start only). The
    // default `TsMuxStage` now repeats PAT/PMT periodically (R7); that default is
    // covered by tests/it/ts_mux_psi_repeat.rs, which proves the default output is
    // exactly this once-only output plus the PSI repeats.
    // #5022 re-pinned this hash: PCR-only fills are emitted as the stream
    // advances instead of when the next PCR-carrying sample arrives, so the
    // fixture's audio tail past its last video frame carries the two fill
    // PCRs it was owed and had never received.
    let ts = ts_mux_stage::mux_with(&media, None);
    check(&mut bad, "ts", fnv1a(&ts), 0xc25a_13ea_80d7_7736);
    assert!(bad.is_empty(), "output changed: {bad:?}");
}

/// The LL-DASH segmenter's per-chunk byte lengths on `origin/main`, in order,
/// recorded before the chunk type became `MuxOutput` (the one golden re-pin
/// this slice permits).
const LL_CHUNK_LENGTHS: [usize; 16] = [
    6880, 3651, 3347, 3104, 3400, 6799, 3573, 3202, 3193, 5546, 6512, 3555, 3266, 3192, 3051, 1355,
];

#[test]
fn fragment_writer_outputs_are_unchanged() {
    use transmux::{LlSegmenter, SmoothPackager};
    let Some(media) = h264_aac_media() else {
        eprintln!("SKIPPED ts/h264-aac.ts");
        return;
    };
    let mut bad = Vec::new();
    let cmaf = crate::cmaf::package(&media).unwrap();
    check(&mut bad, "cmaf", fnv1a(&cmaf), 0x3239_d780_231b_7851);
    let (_, smooth_fragments) =
        crate::packagers::smooth_parts(&media, Duration::from_secs(2)).unwrap();
    let _manifest = crate::packagers::smooth(&SmoothPackager, &media).unwrap();
    // The golden groups fragments per track; the segmenter emits them in
    // decode order, so group them the same way before hashing.
    let mut grouped = smooth_fragments.clone();
    grouped.sort_by_key(|f| {
        (
            media
                .tracks
                .iter()
                .position(|t| t.spec.track_id == f.summary.track)
                .unwrap_or(usize::MAX),
            f.summary.sequence,
        )
    });
    let mut smooth_bytes = Vec::new();
    for fragment in &grouped {
        smooth_bytes.extend_from_slice(
            format!(
                "{}|{}|{}|{}|",
                fragment.summary.track.value(),
                fragment.summary.sequence,
                fragment.summary.start,
                fragment.summary.duration
            )
            .as_bytes(),
        );
        smooth_bytes.extend_from_slice(&fragment.bytes);
    }
    check(
        &mut bad,
        "smooth",
        fnv1a(&smooth_bytes),
        0x2e13_6cb1_5ae0_1c66,
    );
    let specs: Vec<_> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let mut ll = LlSegmenter::new(
        specs,
        timescale(1000),
        Duration::from_secs(2),
        5,
        transmux::segment_log::LogCapacity::Unbounded,
        test_harness::pending_limits(),
    )
    .unwrap();
    let chunks = crate::packagers::drive_samples(&mut ll, &media).unwrap();
    let mut chunk_lens = Vec::new();
    let mut chunk_bytes = Vec::new();
    for chunk in &chunks {
        if let transmux::mux_stage::MuxOutput::Bytes(bytes) = chunk {
            chunk_lens.push(bytes.len());
            chunk_bytes.extend_from_slice(bytes);
        }
    }
    assert_eq!(
        chunk_lens, LL_CHUNK_LENGTHS,
        "ll-dash chunk byte lengths differ from origin/main's"
    );
    check(
        &mut bad,
        "ll-dash-chunks",
        fnv1a(&chunk_bytes),
        0x7633_d3f5_160c_1b06,
    );
    assert!(bad.is_empty(), "output changed: {bad:?}");
}

/// FNV-1a of an output that is bytes (hashed as bytes), or of the error text when
/// the muxer rejects the input (so a changed rejection is also caught).
fn hash_result<E: std::fmt::Display>(r: Result<Vec<u8>, E>) -> u64 {
    match r {
        Ok(bytes) => fnv1a(&bytes),
        Err(e) => fnv1a(format!("ERR:{e}").as_bytes()),
    }
}

/// Muxer / fragment-writer bytes on HEVC and (E-)AC-3 fixtures.
const CODEC_MUX_FIXTURES: &[&str] = &["ts/hevc/main.ts", "ts/dolby/ac3.ts", "ts/dolby/eac3.ts"];

#[test]
fn hevc_and_dolby_muxer_outputs_are_unchanged() {
    let want: &[(&str, u64)] = CODEC_MUX_GOLDEN;
    let mut bad = Vec::new();
    let mut i = 0;
    for &rel in CODEC_MUX_FIXTURES {
        let Some(data) = fixture(rel) else {
            eprintln!("SKIPPED {rel}");
            i += 4;
            continue;
        };
        let media = test_harness::collect::media_from_ts(data.as_slice()).unwrap();
        let outs = [
            (
                "progressive",
                fnv1a(&crate::progressive_support::package(&media, true)),
            ),
            (
                "mkv",
                fnv1a(&crate::mkv_bytes::whole_file_equivalent(
                    &crate::mux_bytes::mux_bytes(&mut crate::mkv_bytes::stage(&media), &media),
                )),
            ),
            // Once-only PSI: see muxer_outputs_are_unchanged.
            ("ts", hash_result(ts_mux_stage::try_mux_with(&media, None))),
            ("cmaf", hash_result(crate::cmaf::package(&media))),
        ];
        for (kind, got) in outs {
            let name = format!("{rel}:{kind}");
            let w = want.get(i).map_or(0, |x| x.1);
            check(&mut bad, &name, got, w);
            i += 1;
        }
    }
    assert!(bad.is_empty(), "output changed: {bad:?}");
}

/// The `ts/hevc/main.ts` rows other than `ts` were re-pinned for #5132, when
/// `temporalIdNested` of the `hvcC` started to follow the SPS. One byte of each
/// file changed, `0x0B` to `0x0F`: with it put back, each hash is the old one.
const CODEC_MUX_GOLDEN: &[(&str, u64)] = &[
    ("ts/hevc/main.ts:progressive", 0xdacd0d3ca55255db),
    ("ts/hevc/main.ts:mkv", 0xb004d88c23fb3f80),
    ("ts/hevc/main.ts:ts", 0xd23cfa1eeeb4653a),
    ("ts/hevc/main.ts:cmaf", 0xa91aa0ac0460d4fa),
    ("ts/dolby/ac3.ts:progressive", 0x89dd710415beb811),
    ("ts/dolby/ac3.ts:mkv", 0xce08b347c090b364),
    ("ts/dolby/ac3.ts:ts", 0x4264345c1902e667),
    ("ts/dolby/ac3.ts:cmaf", 0x525262d795da3eb7),
    ("ts/dolby/eac3.ts:progressive", 0xa743e6f48ccebd10),
    ("ts/dolby/eac3.ts:mkv", 0xff3f75dbedd01593),
    ("ts/dolby/eac3.ts:ts", 0x8b7254c6d433dc37),
    ("ts/dolby/eac3.ts:cmaf", 0x4ccb98673af16ab2),
];

/// Drop the `@sar` / `@par` aspect-ratio attributes (display geometry
/// Phase 4c, ETSI TS 103 285 §4.4) so the pre-existing MPD hashes keep
/// guarding everything else about the output; the attributes themselves are
/// pinned by `display_dash.rs` and the `golden/*.mpd` files.
/// Drop the `@sar` / `@par` aspect-ratio attributes (display geometry
/// Phase 4c, ETSI TS 103 285 §4.4) so the pre-existing MPD hashes keep
/// guarding everything else about the output; the attributes themselves are
/// pinned by `display_dash.rs` and the `golden/*.mpd` files.
fn strip_aspect_attrs(mpd: &str) -> String {
    let mut out = mpd.to_string();
    for name in [" sar=\"", " par=\""] {
        while let Some(start) = out.find(name) {
            let value = start + name.len();
            let end = value + out[value..].find('"').expect("closing quote") + 1;
            out.replace_range(start..end, "");
        }
    }
    out
}

/// Map the new numeric `AdaptationSet@id` values back to the legacy `tN`
/// spelling before hashing, so the pre-existing MPD hashes (which were
/// captured when ids looked like `t0`, `t1`, …) keep guarding everything
/// else about the output. `AdaptationSet@id` is now an unsigned integer
/// (ISO/IEC 23009-1:2022 Table 5, printed p. 41); the sweep hashes are
/// historical and must not be re-blessed, hence this compatibility shim.
fn restore_legacy_adaptation_set_ids(mpd: &str) -> String {
    let needle = "<AdaptationSet id=\"";
    let mut out = String::with_capacity(mpd.len());
    let mut rest = mpd;
    while let Some(pos) = rest.find(needle) {
        out.push_str(&rest[..pos]);
        out.push_str(needle);
        rest = &rest[pos + needle.len()..];
        // copy the digits
        let digits_end = rest.find('"').unwrap_or(rest.len());
        let digits = &rest[..digits_end];
        // emit legacy spelling only if purely numeric
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            out.push('t');
        }
        out.push_str(digits);
        rest = &rest[digits_end..];
    }
    out.push_str(rest);
    out
}

#[test]
fn dash_mpd_output_is_unchanged() {
    use transmux::DashPackager;
    let mut bad = Vec::new();
    for (i, rel) in ["ts/h264-aac.ts", "ts/hevc/main.ts", "ts/dolby/ac3.ts"]
        .into_iter()
        .enumerate()
    {
        let Some(data) = fixture(rel) else {
            eprintln!("SKIPPED {rel}");
            continue;
        };
        let media = test_harness::collect::media_from_ts(data.as_slice()).unwrap();
        let got = match crate::packagers::dash(
            &DashPackager::new(core::time::Duration::from_secs(2)),
            &media,
        ) {
            Ok(mpd) => {
                fnv1a(strip_aspect_attrs(&restore_legacy_adaptation_set_ids(&mpd)).as_bytes())
            }
            Err(e) => fnv1a(format!("ERR:{e}").as_bytes()),
        };
        let want = DASH_GOLDEN.get(i).copied().unwrap_or(0);
        check(&mut bad, &format!("mpd:{rel}"), got, want);
    }
    assert!(bad.is_empty(), "output changed: {bad:?}");
}

// Re-captured for #5349: the common attributes are written in one order, no other byte moves.
// Intentionally re-captured in W1-T: `xs:duration` attributes are written by
// jiff in their shortest form (`PT2.0S` -> `PT2S`, `PT0.0S` -> `PT0S`,
// `PT3.0S` -> `PT3S`). Which spellings occur differs per fixture (ac3 has
// `PT2S` for both minBufferTime and mediaPresentationDuration, hevc a
// `PT0.6S` that is unchanged). The `ts/hevc/main.ts` entry was re-blessed when
// `rfc6381_hvc1` was fixed (decimal profile and level, issue #1428).
// Re-pinned for #4585 (0xd2dcfb26a908fc39 and 0xa779291f14d039d8 before; now 0x17eda95d31e4499d and 0xd5cd787735bd73b9): ONLY
// the two MPDs of `ts/h264-aac.ts` and `ts/dolby/ac3.ts` move, and only in
// `mediaPresentationDuration` (`PT3S` -> `PT3.042S` and the ac3 stream's
// likewise): it is now the longest track's total rounded up to the millisecond,
// where it was rounded to the nearest tenth and so fell below the audio's span.
// Re-pinned for #4586 (0x17eda95d31e4499d and 0xd5cd787735bd73b9 before; now 0xe0dcc7d9218bb2b5 and 0xd2907d4327c5e319): the same
// two MPDs gain `endNumber` on the Representation shorter than the Period
// (the video, one 3 s segment against a 3.042 s presentation), so a reader
// deriving the count from the Period duration does not derive a segment that
// was never written.
const DASH_GOLDEN: &[u64] = &[0x5f86526471b7869f, 0x46481b68ae0b4f92, 0xc766c94cca35629d];

#[cfg(feature = "cenc")]
#[test]
fn cenc_decrypted_output_is_unchanged() {
    use transmux::cenc_decrypt::{CencDecryptStage, KeyMap};
    const KID: [u8; 16] = [
        0xa7, 0xe6, 0x1c, 0x37, 0x3e, 0x21, 0x90, 0x33, 0xc2, 0x10, 0x91, 0xfa, 0x60, 0x7b, 0xf3,
        0xb8,
    ];
    const KEY: [u8; 16] = [
        0x76, 0xa6, 0xc6, 0x5c, 0x5e, 0xa7, 0x62, 0x04, 0x6b, 0xd7, 0x49, 0xa2, 0xe6, 0x32, 0xcc,
        0xbb,
    ];
    let Some(file) = fixture("mp4/cenc.mp4") else {
        eprintln!("SKIPPED mp4/cenc.mp4");
        return;
    };
    let media = test_harness::collect::media_from_mp4(
        file.as_slice(),
        test_harness::collect::CollectMode::Seekable,
    )
    .unwrap();
    let mut bad = Vec::new();
    check(
        &mut bad,
        "cenc-demux-encrypted",
        fnv1a(media_debug(&media).as_bytes()),
        CENC_GOLDEN[0],
    );
    let mut stage = CencDecryptStage::new(
        KeyMap::new().with_key(KID, KEY),
        test_harness::isobmff_limits().max_need_bytes(),
    );
    let media = crate::cenc_support::run(&mut stage, &media).unwrap();
    let mut bytes = Vec::new();
    for t in &media.tracks {
        for smp in &t.samples {
            bytes.extend_from_slice(&smp.data);
        }
    }
    check(
        &mut bad,
        "cenc-decrypted-bytes",
        fnv1a(&bytes),
        CENC_GOLDEN[1],
    );
    check(
        &mut bad,
        "cenc-decrypted-media",
        fnv1a(media_debug(&media).as_bytes()),
        CENC_GOLDEN[2],
    );
    assert!(bad.is_empty(), "output changed: {bad:?}");
}

#[cfg(feature = "cenc")]
/// The two Media *debug* digests changed with Phase 4 slice 6: a protected
/// `encv` entry now maps to its wrapped codec (real `width`/`height`) and the
/// reader supplies real sample timing, where the old decrypt-only walk had
/// neither. The decrypted *sample bytes* digest is unchanged, which is the
/// byte-identity gate.
const CENC_GOLDEN: [u64; 3] = [0x28cf140cfbdeb576, 0xfb42a9ef77a663dd, 0x82cca5514eee7a2d];
