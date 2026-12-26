//! `ac4_dsi_v1()` on the committed fixtures (`fixtures/ts/ac4/`, ETSI TS 103
//! 190-2 V1.3.1 Annex E: §E.6.1 syntax, §E.7 bitrate, §E.10 presentation
//! v1, §E.11 substream group).
//!
//! Two gates:
//! - the `dac4-oracle.md` bytes (a real Dolby stream's `dac4`, a different
//!   stream) parse and re-serialize byte-exact;
//! - the DSI built from `ac4-channel.ac4`'s first sync frame's `ac4_toc()`
//!   equals GPAC's `dac4` in `gpac-ac4.mp4` up to the two differences
//!   documented in the test: GPAC writes `b_presentation_core_differs = 0`
//!   where Table E.11 requires 1; `de_indicator` has no TOC source and is
//!   written false here where GPAC writes 1 unconditionally.

use broadcast_bitstream::ac4_dsi::{Ac4DsiPresentation, Ac4DsiV1, UNSOURCED_DSI_FIELDS};
use broadcast_bitstream::ac4_syncframe::split_syncframes;
use broadcast_bitstream::ac4_toc::Ac4Toc;

const DAC4_ORACLE: &str = "20a401400000001fffffffe0010ff88000004200000250100000030080";
/// The `dac4` box body of `gpac-ac4.mp4` (GPAC built it from `ac4-channel.ac4`'s
/// TOC; see `fixtures/ts/ac4/PROVENANCE.md`).
const GPAC_DAC4: &str = "209a01600000001fffffffe0010ef9000009000011ca02000011c080";
/// What [`Ac4DsiV1::from_toc`] builds from each frame of `ac4-channel.ac4`.
const BUILT_DAC4: &str = "209a01600000001fffffffe0010ef9000009000011e501000008e000";

#[test]
fn oracle_dac4_parses_and_re_serializes_byte_exact() {
    let bytes = test_fixtures::hex_bytes(DAC4_ORACLE);
    let dsi = Ac4DsiV1::parse(&bytes).expect("the Dolby oracle parses");
    assert_eq!(dsi.ac4_dsi_version(), 1);
    assert_eq!(dsi.to_bytes().expect("serializes"), bytes);
}

#[test]
fn real_ac4_toc_builds_the_gpac_dsi_up_to_the_documented_deviations() {
    let es = test_fixtures::read("ts/ac4/ac4-channel.ac4");
    let frames = split_syncframes(&es);
    let toc = Ac4Toc::parse(frames[0].raw_frame()).expect("first TOC");
    let build = Ac4DsiV1::from_toc(&toc);
    let built = build.dsi().to_bytes().expect("serialize the built DSI");
    let gpac = test_fixtures::hex_bytes(GPAC_DAC4);

    // Where they differ: from the bit after the presentation channel-group
    // field on, because `b_presentation_core_differs` is set here where GPAC
    // writes 0 (below), and the tail's `de_indicator` differs too.
    let diffs: Vec<usize> = built
        .iter()
        .zip(&gpac)
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(built.len(), gpac.len(), "same length");
    assert_eq!(
        diffs,
        vec![21, 22, 25, 26, 27],
        "the presentation tail differs: core_differs (which shifts the fields after it) and de_indicator"
    );
    // Field-by-field (the header through `presentation_key_id`, and both
    // channel-group fields, are identical):
    //  - b_presentation_core_differs: spec 1, GPAC 0
    //  - de_indicator: spec 0 (no TOC source), GPAC 1
    let dsi_parsed = Ac4DsiV1::parse(&built).expect("built DSI parses");
    assert_eq!(dsi_parsed.n_presentations(), 1);
    let Ac4DsiPresentation::V1(p) = &dsi_parsed.presentations()[0] else {
        panic!("a presentation_version 1 record");
    };
    assert_eq!(p.presentation_config_v1(), 0x1f);
    assert_eq!(p.md_compat(), 1);
    assert_eq!(p.dsi_frame_rate_multiply_info(), 0);
    assert_eq!(p.dsi_frame_rate_fraction_info(), 0);
    assert_eq!(p.channel().unwrap().ch_mode(), 4);
    // pres_ch_mode 4 (5.1): channel groups L R (0), C (1), Ls Rs (2) per
    // pseudocode E.3 and LFE (6, Table A.27) per the owner decision of
    // 2026-12-19 -> value 0b1000111 = 71, GPAC's own value.
    assert_eq!(p.channel().unwrap().channel_groups(), 0b1000111);
    let g = &p.substream_groups()[0];
    assert_eq!(
        g.substreams()[0].channel().unwrap().channel_groups(),
        0b1000111
    );
    // Table E.11: b_presentation_core_differs = true because
    // pres_ch_mode_core (pseudocode 26) is -1 for a channel-coded 5.1
    // substream (Table 71: ch_mode 4 is not in [11,13] / [12,14] -> N/A -1).
    // GPAC writes 0 here.
    assert!(p.b_presentation_core_differs());
    assert!(!p.core().unwrap().b_channel_coded());
    // de_indicator has no TOC source (UNSOURCED): written false. GPAC writes 1
    // unconditionally.
    assert_eq!(p.de_indicator(), Some(false));
    assert!(!build.unsourced_fields().is_empty());
    assert!(UNSOURCED_DSI_FIELDS.contains(&"de_indicator"));
}

#[test]
fn built_dsi_round_trips_through_parse_and_serialize() {
    let es = test_fixtures::read("ts/ac4/ac4-channel.ac4");
    let frames = split_syncframes(&es);
    let toc = Ac4Toc::parse(frames[0].raw_frame()).expect("first TOC");
    let built = Ac4DsiV1::from_toc(&toc).into_dsi();
    let bytes = built.to_bytes().unwrap();
    let parsed = Ac4DsiV1::parse(&bytes).expect("built DSI parses back");
    assert_eq!(parsed, built);
    assert_eq!(parsed.to_bytes().unwrap(), bytes);
}

#[test]
fn a_toc_presentation_that_is_not_version_1_is_not_emitted() {
    // A `presentation_config == 6` (EMDF-only) TOC presentation with
    // presentation_version 0 (TS 103 190-1's syntax): the DSI builder writes
    // no record for it, and `n_presentations` counts what is written.
    // bitstream_version 2, sequence_counter 0, b_wait_frames 0, fs_index 0,
    // frame_rate_index 13, b_iframe_global 1, b_single_presentation 1,
    // b_payload_base 0, b_program_id 0; presentation_config 6 with
    // presentation_version 0 (b_add_emdf_substreams = 1 forced), one
    // emdf_info, substream_index_table n_substreams 1, byte_align.
    let raw = [0x80u8, 0x03, 0x71, 0x88, 0x00, 0x80];
    let toc = Ac4Toc::parse(&raw).expect("a tiny EMDF-only TOC");
    assert_eq!(toc.presentations()[0].presentation_version(), 0);
    let build = Ac4DsiV1::from_toc(&toc);
    let dsi = build.dsi();
    assert_eq!(dsi.n_presentations(), 0);
    assert!(dsi.presentations().is_empty());
    let bytes = dsi.to_bytes().unwrap();
    let again = Ac4DsiV1::parse(&bytes).expect("the built DSI parses back");
    assert_eq!(again, *dsi);
}

/// The records built from every frame of the real stream, as they were before
/// `Ac4Toc` held the whole table of contents.
#[test]
fn the_dsi_of_every_real_frame_is_what_it_was() {
    let es = test_fixtures::read("ts/ac4/ac4-channel.ac4");
    let expected = test_fixtures::hex_bytes(BUILT_DAC4);
    let frames = split_syncframes(&es);
    assert_eq!(frames.len(), 88);
    for (i, frame) in frames.iter().enumerate() {
        let toc = Ac4Toc::parse(frame.raw_frame()).expect("a TOC");
        let built = Ac4DsiV1::from_toc(&toc).into_dsi().to_bytes();
        assert_eq!(built.expect("serializes"), expected, "frame {i}");
    }
}
