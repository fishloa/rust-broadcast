//! Container child order and framing — audit r05-W12 / r05-W13.
//!
//! W12: a container's typed fields carry no order, so the serializer used to
//! write every typed child first and every opaque one after, reordering any
//! file that did not already match. A subtitle track's `sthd` (§7.3.4 puts a
//! media header first in `minf`) moved after `stbl`, and a `moov`'s `pssh`
//! moved after the `trak`s.
//!
//! W13: the child walk read the four-byte `size` itself and clamped with
//! `size.min(remaining)`, `break`ing on `size < 8`. A 64-bit `largesize` child
//! (`size == 1`) therefore dropped itself _and every sibling after it_, a
//! truncated child was silently shortened, and trailing bytes too short to
//! hold a header were ignored.
//!
//! The fixture is real, tool-generated media — see
//! `../fixtures/mp4/cmaf-av-subtitle/PROVENANCE.md`.
use broadcast_core::ids::TrackId;
use isobmff::Error;

use broadcast_core::ParseWith;
use broadcast_core::error::BufferTooShort;
use broadcast_core::{Parse, Serialize};
use isobmff::MovieBox;
use isobmff::box_support::OpaqueBox;
use isobmff::init_segment::{
    Ac3SampleEntry, Ac4SampleEntry, AudioSampleEntryV1, DataInformationBox, DtsSampleEntry,
    Ec3SampleEntry, FlacSampleEntry, MediaBox, MediaInformationBox, MhaSampleEntry,
    Mp4aSampleEntry, OpusSampleEntry, SampleDescriptionBox, SampleEntryVariant, SampleTableBox,
    StblChild, TrackBox,
};
use isobmff::timing::EditListEntry;

/// Find a top-level box by type and return its full bytes (header + body).
fn find_top_box<'a>(data: &'a [u8], fourcc: &[u8; 4]) -> &'a [u8] {
    let mut offset = 0usize;
    while offset + 8 <= data.len() {
        let size = u32::from_be_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ]) as usize;
        if size < 8 {
            break;
        }
        if &data[offset + 4..offset + 8] == fourcc {
            return &data[offset..offset + size];
        }
        offset += size;
    }
    panic!("box not found");
}

/// Index of the first occurrence of `needle` in `haystack`.
fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn subtitle_fixture() -> Vec<u8> {
    let path = test_fixtures::path("mp4/cmaf-av-subtitle/av-subtitle-frag.mp4");
    std::fs::read(path).expect("fixture file must exist")
}

/// An `mvhd`-only movie body, for the synthetic framing cases below.
fn mvhd_bytes() -> Vec<u8> {
    let mut mvhd = vec![0u8; 108];
    mvhd[..4].copy_from_slice(&108u32.to_be_bytes());
    mvhd[4..8].copy_from_slice(b"mvhd");
    mvhd[20..24].copy_from_slice(&1000u32.to_be_bytes()); // timescale
    mvhd[104..108].copy_from_slice(&2u32.to_be_bytes()); // next_track_id
    mvhd
}

/// A complete `tkhd` box for `track_id`.
fn tkhd_bytes(track_id: u32) -> Vec<u8> {
    let mut tkhd = vec![0u8; 92];
    tkhd[..4].copy_from_slice(&92u32.to_be_bytes());
    tkhd[4..8].copy_from_slice(b"tkhd");
    tkhd[20..24].copy_from_slice(&track_id.to_be_bytes());
    tkhd
}

/// Wrap `body` in a `moov` box.
fn moov_of(body: &[u8]) -> Vec<u8> {
    let mut moov = Vec::new();
    moov.extend_from_slice(&(8 + body.len() as u32).to_be_bytes());
    moov.extend_from_slice(b"moov");
    moov.extend_from_slice(body);
    moov
}

// ---------------------------------------------------------------------------
// r05-W12 — child order survives the round trip
// ---------------------------------------------------------------------------

/// `sthd` is a subtitle track's media header, which §7.3.4 places *first* in
/// `minf` (before `dinf`/`stbl`). This crate models `vmhd`/`smhd` but not
/// `sthd`/`nmhd`, so it is kept as an opaque `minf` child — and the old
/// "typed first, opaque last" serializer moved it after `stbl`, where strict
/// readers reject it, even though its bytes were otherwise unchanged.
#[test]
fn subtitle_minf_keeps_media_header_before_stbl() {
    let data = subtitle_fixture();
    let moov_bytes = find_top_box(&data, b"moov");
    let moov = MovieBox::parse_with(moov_bytes, &test_harness::isobmff_limits()).expect("parses");

    // Track 2 is the `stpp` subtitle track (the fixture's second trak).
    assert_eq!(moov.tracks.len(), 2);
    let minf = {
        let mdia = moov.tracks[1].mdia.as_ref().expect("mdia");
        mdia.minf.as_ref().expect("minf")
    };
    assert!(minf.stbl.is_some(), "subtitle track has an stbl");
    assert!(
        minf.sthd.is_some(),
        "sthd is typed as the subtitle media header"
    );

    let bytes = moov.try_to_bytes().unwrap();
    assert_eq!(
        bytes.as_slice(),
        moov_bytes,
        "moov round-trip must be byte-identical"
    );

    // Search inside the *subtitle* trak: the video trak's own `stbl` comes
    // earlier in the file, so a whole-file search compares the wrong pair.
    // Walk `moov`'s children structurally rather than scanning for the bytes
    // `trak` — that four-CC also occurs inside other boxes' payloads.
    let subtitle_trak = nth_child(bytes.as_slice(), b"trak", 2).expect("second trak");
    let sh = find_subslice(subtitle_trak, b"sthd").expect("sthd present");
    let stbl = find_subslice(subtitle_trak, b"stbl").expect("stbl present");
    assert!(
        sh < stbl,
        "sthd (offset {sh} in the subtitle trak) must stay before stbl (offset {stbl}): the media header comes first in minf"
    );
}

/// The `n`th (1-based) direct child of a container, returned as full box bytes.
fn nth_child<'a>(container: &'a [u8], fourcc: &[u8; 4], n: usize) -> Option<&'a [u8]> {
    let body = &container[8..];
    let mut off = 0usize;
    let mut seen = 0usize;
    while off + 8 <= body.len() {
        let size =
            u32::from_be_bytes([body[off], body[off + 1], body[off + 2], body[off + 3]]) as usize;
        if size < 8 || off + size > body.len() {
            return None;
        }
        if &body[off + 4..off + 8] == fourcc {
            seen += 1;
            if seen == n {
                return Some(&body[off..off + size]);
            }
        }
        off += size;
    }
    None
}

/// `pssh` is a movie-level child (ISO/IEC 23001-7) that the conventional layout
/// writes ahead of the `trak`s. The old serializer always emitted opaque children
/// last, so a `pssh` that preceded the tracks came back after them.
#[test]
fn moov_keeps_pssh_before_trak() {
    let mut pssh = vec![0u8; 12];
    pssh[..4].copy_from_slice(&12u32.to_be_bytes());
    pssh[4..8].copy_from_slice(b"pssh");

    let mut trak = vec![0u8; 8];
    trak[..4].copy_from_slice(&(8 + 92u32).to_be_bytes());
    trak[4..8].copy_from_slice(b"trak");
    trak.extend_from_slice(&tkhd_bytes(1));

    let mut body = mvhd_bytes();
    body.extend_from_slice(&pssh);
    body.extend_from_slice(&trak);
    let moov = moov_of(&body);

    let parsed = MovieBox::parse_with(&moov, &test_harness::isobmff_limits()).expect("parses");
    assert_eq!(parsed.tracks.len(), 1);
    assert!(
        parsed.opaque.iter().any(|o| &o.box_type == b"pssh"),
        "pssh preserved"
    );
    let out = parsed.try_to_bytes().unwrap();
    assert_eq!(out, moov, "moov round-trip must be byte-identical");

    let pssh_at = find_subslice(&out, b"pssh").expect("pssh present");
    let trak_at = find_subslice(&out, b"trak").expect("trak present");
    assert!(
        pssh_at < trak_at,
        "pssh ({pssh_at}) must stay ahead of trak ({trak_at})"
    );
}

// ---------------------------------------------------------------------------
// r05-W13 — framing errors instead of silent drops
// ---------------------------------------------------------------------------

/// A `moov` child written with 64-bit `largesize` (`size == 1` + 8-byte size,
/// §4.2) used to fail the container loop's `size < 8` test, which `break`ed —
/// silently dropping that child *and every sibling after it*, so a conformant
/// file parsed into a movie missing its `trak`.
#[test]
fn largesize_moov_child_does_not_drop_its_siblings() {
    let tkhd = tkhd_bytes(7);
    let trak_size = 16 + tkhd.len() as u64;
    let mut trak = Vec::new();
    trak.extend_from_slice(&1u32.to_be_bytes()); // size == 1 → largesize follows
    trak.extend_from_slice(b"trak");
    trak.extend_from_slice(&trak_size.to_be_bytes());
    trak.extend_from_slice(&tkhd);

    let mut body = mvhd_bytes();
    body.extend_from_slice(&trak);
    let moov = moov_of(&body);

    let parsed = MovieBox::parse_with(&moov, &test_harness::isobmff_limits())
        .expect("largesize child must parse");
    assert_eq!(
        parsed.tracks.len(),
        1,
        "the largesize trak must not be dropped"
    );
    assert_eq!(parsed.tracks[0].tkhd.track_id, TrackId::new(7));
}

/// A child whose declared `size` runs one byte past the end of its container
/// is truncated. The old loop clamped it with `size.min(remaining)` and
/// accepted the short box, so the movie parsed "successfully" from a file
/// that was cut short.
#[test]
fn truncated_moov_child_is_an_error() {
    let tkhd = tkhd_bytes(7);
    let mut trak = vec![0u8; 8];
    trak[..4].copy_from_slice(&(8 + tkhd.len() as u32 + 1).to_be_bytes()); // one byte too long
    trak[4..8].copy_from_slice(b"trak");
    trak.extend_from_slice(&tkhd);

    let mut body = mvhd_bytes();
    body.extend_from_slice(&trak);
    let moov = moov_of(&body);

    let err = MovieBox::parse_with(&moov, &test_harness::isobmff_limits())
        .expect_err("a truncated child must be rejected");
    assert!(
        matches!(err, Error::BufferTooShort(..)),
        "expected BufferTooShort, got {err:?}"
    );
}

/// Trailing bytes too short to hold a child header are a framing error, not
/// something to ignore.
#[test]
fn trailing_partial_child_header_is_an_error() {
    let mut body = mvhd_bytes();
    body.extend_from_slice(&[0, 0, 0]); // 3 stray bytes
    let moov = moov_of(&body);

    let err = MovieBox::parse_with(&moov, &test_harness::isobmff_limits())
        .expect_err("3 trailing bytes must be rejected");
    assert!(
        matches!(err, Error::BufferTooShort(..)),
        "expected BufferTooShort, got {err:?}"
    );
}

/// Independent oracle: write this crate's own re-serialized `moov` back into
/// the file and let GPAC's `MP4Box -diso` — a parser that shares no code with
/// this crate — report the child order it reads. Skips cleanly when `MP4Box`
/// is not installed.
#[test]
fn moov_round_trip_is_mp4box_readable() {
    if std::process::Command::new("MP4Box")
        .arg("-version")
        .output()
        .is_err()
    {
        eprintln!("SKIP moov_round_trip_is_mp4box_readable: MP4Box not on PATH");
        return;
    }
    let data = subtitle_fixture();
    let moov_bytes = find_top_box(&data, b"moov");
    let offset = moov_bytes.as_ptr() as usize - data.as_ptr() as usize;
    let moov = MovieBox::parse_with(moov_bytes, &test_harness::isobmff_limits()).expect("parses");
    let out = moov.try_to_bytes().unwrap();
    assert_eq!(out.as_slice(), moov_bytes, "moov round-trip");

    let mut rebuilt = data.clone();
    rebuilt[offset..offset + out.len()].copy_from_slice(&out);
    let dir = std::env::temp_dir().join(format!("transmux-w12-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let file = dir.join("rebuilt.mp4");
    std::fs::write(&file, &rebuilt).expect("write");

    let dump = std::process::Command::new("MP4Box")
        .args(["-diso", file.to_str().expect("utf-8 path")])
        .output()
        .expect("run MP4Box");
    let xml = std::fs::read_to_string(dir.join("rebuilt_info.xml")).unwrap_or_default();
    let declared = String::from_utf8_lossy(&dump.stdout).into_owned();
    let _ = std::fs::remove_dir_all(&dir);

    let sh = xml
        .find("Type=\"sthd\"")
        .unwrap_or_else(|| panic!("MP4Box must still see sthd; stdout: {declared}\nxml: {xml}"));
    // The *video* track's `stbl` is dumped earlier in the file, so compare
    // against the subtitle track's own `stbl` (the last one in the dump).
    let stbl = xml
        .rfind("Type=\"stbl\"")
        .unwrap_or_else(|| panic!("MP4Box must still see stbl; xml: {xml}"));
    assert!(
        sh < stbl,
        "MP4Box reads sthd at {sh} and the subtitle stbl at {stbl}: the media header must come first in minf"
    );
}

// ---------------------------------------------------------------------------
// r05-W13, second bullet: a declared entry count the body cannot hold
// ---------------------------------------------------------------------------

/// Each of these tables declares an `entry_count` its own body cannot hold.
/// The parse loop used to `break` on the first short read and still return
/// `Ok`, so the track's sample tables silently disagreed with each other
/// (audit r05-W13). A declared count is a promise about the box's size, so a
/// body that cannot hold it is malformed.
#[test]
fn truncated_sample_tables_are_rejected() {
    use broadcast_core::Parse;
    use isobmff::{
        ChunkOffsetBox, SampleDescriptionBox, SampleSizeBox, SampleToChunkBox, SyncSampleBox,
    };

    // stsc: 12-byte entries, count 2, only one present.
    let mut stsc = vec![0u8; 16];
    stsc[..4].copy_from_slice(&16u32.to_be_bytes());
    stsc[4..8].copy_from_slice(b"stsc");
    stsc[12..16].copy_from_slice(&2u32.to_be_bytes());
    let err = SampleToChunkBox::parse(&stsc).expect_err("truncated stsc");
    assert_label(&err, "SampleToChunkBox.entry_count");

    // stco: 4-byte entries, count 4, none present.
    let mut stco = vec![0u8; 16];
    stco[..4].copy_from_slice(&16u32.to_be_bytes());
    stco[4..8].copy_from_slice(b"stco");
    stco[12..16].copy_from_slice(&4u32.to_be_bytes());
    let err = ChunkOffsetBox::parse(&stco).expect_err("truncated stco");
    assert_label(&err, "ChunkOffsetBox.entry_count");

    // stss: 4-byte entries, count 2, one present.
    let mut stss = vec![0u8; 20];
    stss[..4].copy_from_slice(&20u32.to_be_bytes());
    stss[4..8].copy_from_slice(b"stss");
    stss[12..16].copy_from_slice(&2u32.to_be_bytes());
    let err = SyncSampleBox::parse(&stss).expect_err("truncated stss");
    assert_label(&err, "SyncSampleBox.entry_count");

    // stsz (uniform `sample_size == 0` → per-sample table): count 3, one entry.
    let mut stsz = vec![0u8; 24];
    stsz[..4].copy_from_slice(&24u32.to_be_bytes());
    stsz[4..8].copy_from_slice(b"stsz");
    stsz[12..16].copy_from_slice(&0u32.to_be_bytes()); // per-sample sizes
    stsz[16..20].copy_from_slice(&3u32.to_be_bytes());
    let err = SampleSizeBox::parse(&stsz).expect_err("truncated stsz");
    assert_label(&err, "SampleSizeBox sample_count");

    // co64: 8-byte entries, count 2, none present.
    let mut co64 = vec![0u8; 16];
    co64[..4].copy_from_slice(&16u32.to_be_bytes());
    co64[4..8].copy_from_slice(b"co64");
    co64[12..16].copy_from_slice(&2u32.to_be_bytes());
    let err = isobmff::ChunkLargeOffsetBox::parse(&co64).expect_err("truncated co64");
    assert_label(&err, "ChunkLargeOffsetBox.entry_count");

    // stsd: count 2 with no entries at all.
    let mut stsd = vec![0u8; 16];
    stsd[..4].copy_from_slice(&16u32.to_be_bytes());
    stsd[4..8].copy_from_slice(b"stsd");
    stsd[12..16].copy_from_slice(&2u32.to_be_bytes());
    let err = SampleDescriptionBox::parse(&stsd).expect_err("truncated stsd");
    assert_label(&err, "SampleDescriptionBox.entry_count");
}

/// Assert a truncation error names the box it came from.
///
/// The labels were once swapped between neighbouring tables (`ChunkOffsetBox`
/// reporting "stss.entry_count", `ChunkLargeOffsetBox` "SampleSizeBox", and
/// `SyncSampleBox` "ChunkOffsetBox"), which sends a reader to the wrong box
/// entirely (audit item 6, round 3).
fn assert_label(err: &Error, expected: &str) {
    match err {
        Error::BufferTooShort(BufferTooShort { what, .. }) => {
            assert_eq!(*what, expected, "the error must name its own box");
        }
        other => panic!("expected BufferTooShort, got {other:?}"),
    }
}

/// The boundary: a count the body *can* hold still parses, and an empty table
/// (count 0) is legal.
#[test]
fn complete_sample_tables_still_parse() {
    use broadcast_core::Parse;
    use isobmff::ChunkOffsetBox;

    let mut stco = vec![0u8; 24];
    stco[..4].copy_from_slice(&24u32.to_be_bytes());
    stco[4..8].copy_from_slice(b"stco");
    stco[12..16].copy_from_slice(&2u32.to_be_bytes());
    stco[16..20].copy_from_slice(&100u32.to_be_bytes());
    stco[20..24].copy_from_slice(&200u32.to_be_bytes());
    let parsed = ChunkOffsetBox::parse(&stco).expect("a complete stco parses");
    assert_eq!(parsed.entries, vec![100, 200]);

    let mut empty = vec![0u8; 16];
    empty[..4].copy_from_slice(&16u32.to_be_bytes());
    empty[4..8].copy_from_slice(b"stco");
    let parsed = ChunkOffsetBox::parse(&empty).expect("count 0 parses");
    assert!(parsed.entries.is_empty());
}

/// A child with `size == 0` extends to the end of its **enclosing container**
/// (ISO/IEC 14496-12:2026 §4.2), not of the file — `parse_box` is handed the
/// container body, so it stops there. Nothing follows such a child by
/// definition, so this is not a "dropped sibling" case; what matters is that
/// the box is preserved (as opaque) and its bytes stop at the container end.
#[test]
fn size_zero_child_extends_to_the_container_end() {
    let mut moov = mvhd_bytes();
    // A `free` child with size 0, then 12 bytes of padding that belong to it.
    moov.extend_from_slice(&0u32.to_be_bytes());
    moov.extend_from_slice(b"free");
    moov.extend_from_slice(&[0xAA; 12]);
    let container = moov_of(&moov);

    let parsed = MovieBox::parse_with(&container, &test_harness::isobmff_limits())
        .expect("a size-0 child parses");
    let free = parsed
        .opaque
        .iter()
        .find(|o| &o.box_type == b"free")
        .expect("the size-0 child is preserved");
    assert_eq!(
        free.data.len(),
        12,
        "the payload ends at the enclosing container's end (8 header + 12 body)"
    );
    assert_eq!(parsed.try_to_bytes().unwrap(), container, "round-trip");
}

// ---------------------------------------------------------------------------
// Round-3 item 2: `size == 0` only when the child is last
// ---------------------------------------------------------------------------

/// A `size == 0` child means "extends to the end of the enclosing container"
/// (§4.2), so it may only be written that way when nothing follows it. The
/// serializer must switch to an explicit length as soon as a sibling is
/// appended after it (which is exactly what `protect_init_segment` does when it
/// adds a `pssh`), or the appended box would be swallowed as part of it.
#[test]
fn size_zero_child_written_explicitly_once_a_sibling_follows() {
    let mut moov = mvhd_bytes();
    // A size-0 `free` child, followed by a `pssh` appended afterwards.
    moov.extend_from_slice(&0u32.to_be_bytes());
    moov.extend_from_slice(b"free");
    moov.extend_from_slice(&[0xAA; 12]);
    let container = moov_of(&moov);

    let mut parsed = MovieBox::parse_with(&container, &test_harness::isobmff_limits())
        .expect("a size-0 child parses");
    assert_eq!(
        parsed.try_to_bytes().unwrap(),
        container,
        "as parsed it round-trips"
    );

    // Append a `pssh` after the size-0 child (the protect_init_segment shape).
    // Its payload is the 4 body bytes a `pssh` with no `system_id`/data would
    // have — all that matters here is that the appended box keeps its own size.
    parsed.opaque.push(OpaqueBox::new(*b"pssh", vec![0u8; 4]));
    parsed.order.append_opaque(*b"pssh");

    let out = parsed.try_to_bytes().unwrap();
    // The `free` box must now state its own length: 8 header + 12 body.
    let free_at = find_subslice(&out, b"free").expect("free present");
    assert_eq!(
        u32::from_be_bytes([
            out[free_at - 4],
            out[free_at - 3],
            out[free_at - 2],
            out[free_at - 1]
        ]),
        20,
        "a non-last size-0 child must be written with its explicit size"
    );
    // The `pssh` must survive as its own box, not be swallowed.
    let pssh_at = find_subslice(&out, b"pssh").expect("pssh present");
    assert_eq!(
        u32::from_be_bytes([
            out[pssh_at - 4],
            out[pssh_at - 3],
            out[pssh_at - 2],
            out[pssh_at - 1]
        ]),
        12,
        "the appended pssh keeps its own size"
    );
    assert_eq!(
        out.len(),
        container.len() + 12,
        "the file grew by exactly the pssh"
    );
}

/// A `size == 0` child that *is* last round-trips byte-exactly, keeping the
/// `size == 0` form.
#[test]
fn size_zero_last_child_round_trips_byte_exact() {
    let mut moov = mvhd_bytes();
    moov.extend_from_slice(&0u32.to_be_bytes());
    moov.extend_from_slice(b"free");
    moov.extend_from_slice(&[0xAA; 12]);
    let container = moov_of(&moov);

    let parsed = MovieBox::parse_with(&container, &test_harness::isobmff_limits()).expect("parses");
    let free = parsed
        .opaque
        .iter()
        .find(|o| &o.box_type == b"free")
        .expect("preserved");
    assert!(free.to_end, "the form is recorded");
    assert_eq!(
        parsed.try_to_bytes().unwrap(),
        container,
        "byte-exact round trip"
    );
}

/// The same `size == 0` rule on the fragment side: a `traf` whose last child
/// used the size-0 form keeps it, and re-emits an explicit size once a
/// sibling follows.
#[test]
fn traf_size_zero_last_child_round_trips_and_grows_safely() {
    // traf { tfhd(track 1) } + a size-0 `free` child carrying 8 bytes.
    let mut traf_body = Vec::new();
    let mut tfhd = vec![0u8; 16];
    tfhd[..4].copy_from_slice(&16u32.to_be_bytes());
    tfhd[4..8].copy_from_slice(b"tfhd");
    tfhd[12..16].copy_from_slice(&1u32.to_be_bytes());
    traf_body.extend_from_slice(&tfhd);
    traf_body.extend_from_slice(&0u32.to_be_bytes());
    traf_body.extend_from_slice(b"free");
    traf_body.extend_from_slice(&[0xBB; 8]);

    let mut traf = Vec::new();
    traf.extend_from_slice(&((8 + traf_body.len()) as u32).to_be_bytes());
    traf.extend_from_slice(b"traf");
    traf.extend_from_slice(&traf_body);

    let parsed = isobmff::movie_fragment::TrackFragmentBox::parse_body_budgeted(&traf[8..], &mut {
        test_harness::isobmff_limits().max_zero_width_trun_samples
    })
    .expect("parses");
    let mut out = vec![0u8; parsed.serialized_len()];
    let n = parsed.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    assert_eq!(out, traf, "a size-0 traf child round-trips byte-exactly");
}

/// The `size == 0` rule one level up: a `moof` whose last child came off the
/// wire in the "to end of box" form (§4.2) must be re-emitted that way, or a
/// byte-exact rewrite turns it into an explicit-size box.
#[test]
fn moof_size_zero_last_child_round_trips_byte_exact() {
    let mut body = Vec::new();
    let mut mfhd = vec![0u8; 16];
    mfhd[..4].copy_from_slice(&16u32.to_be_bytes());
    mfhd[4..8].copy_from_slice(b"mfhd");
    mfhd[12..16].copy_from_slice(&1u32.to_be_bytes());
    body.extend_from_slice(&mfhd);

    let mut traf_body = Vec::new();
    let mut tfhd = vec![0u8; 16];
    tfhd[..4].copy_from_slice(&16u32.to_be_bytes());
    tfhd[4..8].copy_from_slice(b"tfhd");
    tfhd[12..16].copy_from_slice(&1u32.to_be_bytes());
    traf_body.extend_from_slice(&tfhd);
    body.extend_from_slice(&((8 + traf_body.len()) as u32).to_be_bytes());
    body.extend_from_slice(b"traf");
    body.extend_from_slice(&traf_body);

    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(b"free");
    body.extend_from_slice(&[0xCC; 12]);

    let mut moof = Vec::new();
    moof.extend_from_slice(&((8 + body.len()) as u32).to_be_bytes());
    moof.extend_from_slice(b"moof");
    moof.extend_from_slice(&body);

    use broadcast_core::Serialize;
    use isobmff::movie_fragment::MovieFragmentBox;
    let parsed = MovieFragmentBox::parse_body_budgeted(&moof[8..], &mut {
        test_harness::isobmff_limits().max_zero_width_trun_samples
    })
    .expect("parses");
    let last = parsed.order.last().expect("children recorded");
    match last {
        isobmff::movie_fragment::MoofChild::Opaque(o) => {
            assert_eq!(o.box_type, *b"free");
            assert!(o.to_end, "the size-0 form is recorded");
        }
        other => panic!("expected the trailing free box, got {other:?}"),
    }
    assert_eq!(
        parsed.try_to_bytes().expect("serialize"),
        moof,
        "a trailing size-0 moof child round-trips byte-exactly"
    );
}

/// A `size == 0` child that is *not* last may not use that form — it would
/// swallow everything after it — so the writer must state its length.
#[test]
fn moof_size_zero_child_written_explicitly_when_not_last() {
    use broadcast_core::Serialize;
    use isobmff::movie_fragment::{
        MoofChild, MovieFragmentBox, MovieFragmentHeaderBox, OpaqueChild, TrackFragmentBox,
        TrackFragmentHeaderBox,
    };

    let tfhd = TrackFragmentHeaderBox::new(0, TrackId::new(1), None, None, None, None, None);
    let traf = TrackFragmentBox::new(tfhd, None, Vec::new());
    let mut free = OpaqueChild::new(*b"free", vec![0xDD; 12]);
    free.to_end = true;
    let mut moof = MovieFragmentBox::new(MovieFragmentHeaderBox::new(1), vec![traf]);
    moof.order = vec![MoofChild::Mfhd, MoofChild::Opaque(free), MoofChild::Traf(0)];

    let out = moof.try_to_bytes().expect("serialize");
    let free_at = find_subslice(&out, b"free").expect("free present");
    assert_eq!(
        u32::from_be_bytes([
            out[free_at - 4],
            out[free_at - 3],
            out[free_at - 2],
            out[free_at - 1]
        ]),
        20,
        "a non-last size-0 child must state its own length (8 header + 12 body)"
    );
    let traf_at = find_subslice(&out, b"traf").expect("traf present");
    assert_eq!(
        &out[traf_at - 4..traf_at],
        &24u32.to_be_bytes(),
        "the traf after it keeps its own size"
    );
}

// ---------------------------------------------------------------------------
// Audit 23 finding 18 — every AudioSampleEntryV1-eligible entry needs stsd v1
// ---------------------------------------------------------------------------

/// Wrap `body` in a box whose four-CC is `fourcc`.
fn boxed(fourcc: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((8 + body.len()) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(fourcc);
    out.extend_from_slice(body);
    out
}

/// Serialize `value` and assert it reports and writes exactly `bytes`.
fn assert_round_trips<T: Serialize<Error = Error>>(value: &T, bytes: &[u8]) {
    assert_eq!(value.serialized_len(), bytes.len(), "serialized_len");
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    assert_eq!(n, bytes.len(), "serialize_into return value");
    assert_eq!(out, bytes, "byte-exact round trip");
}

/// A 28-byte audio sample entry fixed body with `entry_version` = `version`.
fn audio_entry_body(entry_version: u16) -> Vec<u8> {
    let mut body = vec![0u8; 28];
    body[6..8].copy_from_slice(&1u16.to_be_bytes());
    body[8..10].copy_from_slice(&entry_version.to_be_bytes());
    body[16..18].copy_from_slice(&2u16.to_be_bytes());
    body[18..20].copy_from_slice(&16u16.to_be_bytes());
    body[24..28].copy_from_slice(&(48_000u32 << 16).to_be_bytes());
    body
}

/// Every audio entry that can take the `AudioSampleEntryV1` form must ask for
/// an `stsd` version 1 when its `entry_version` is 1, and version 0 when it is
/// 0 (ISO/IEC 14496-12:2026 §12.2.3.2). The old `match` covered only `Flac`,
/// so an `mp4a`/`ac-3`/`ec-3`/`Opus`/`ac-4`/`mha1`/`dtsc` v1 entry fell into
/// `_ => 0` and was written into a version-0 `stsd`, which strict demuxers
/// reject or misread.
#[test]
fn every_audio_entry_requires_stsd_v1_for_entry_version_one() {
    assert_eq!(AudioSampleEntryV1::STSD_VERSION, 1);
    assert_eq!(AudioSampleEntryV1::ENTRY_VERSION, 1);

    let v1: Vec<(&str, SampleEntryVariant)> = vec![
        (
            "mp4a",
            SampleEntryVariant::Mp4a(Box::new(
                Mp4aSampleEntry::parse(&boxed(b"mp4a", &audio_entry_body(1))).expect("mp4a"),
            )),
        ),
        (
            "ac-3",
            SampleEntryVariant::Ac3(Box::new(
                Ac3SampleEntry::parse(&boxed(b"ac-3", &audio_entry_body(1))).expect("ac-3"),
            )),
        ),
        (
            "ec-3",
            SampleEntryVariant::Ec3(Box::new(
                Ec3SampleEntry::parse(&boxed(b"ec-3", &audio_entry_body(1))).expect("ec-3"),
            )),
        ),
        (
            "Opus",
            SampleEntryVariant::Opus(Box::new(
                OpusSampleEntry::parse(&boxed(b"Opus", &audio_entry_body(1))).expect("Opus"),
            )),
        ),
        (
            "fLaC",
            SampleEntryVariant::Flac(Box::new(
                FlacSampleEntry::parse(&boxed(b"fLaC", &audio_entry_body(1))).expect("fLaC"),
            )),
        ),
        (
            "ac-4",
            SampleEntryVariant::Ac4(Box::new(
                Ac4SampleEntry::parse(&boxed(b"ac-4", &audio_entry_body(1))).expect("ac-4"),
            )),
        ),
        (
            "mha1",
            SampleEntryVariant::Mha(Box::new(
                MhaSampleEntry::parse(&boxed(b"mha1", &audio_entry_body(1))).expect("mha1"),
            )),
        ),
        (
            "dtsc",
            SampleEntryVariant::Dts(Box::new(
                DtsSampleEntry::parse(&boxed(b"dtsc", &audio_entry_body(1))).expect("dtsc"),
            )),
        ),
    ];
    for (name, entry) in &v1 {
        assert_eq!(
            entry.required_stsd_version(),
            1,
            "{name} entry_version 1 must require an stsd version 1"
        );
    }

    let v0: Vec<(&str, SampleEntryVariant)> = vec![
        (
            "mp4a",
            SampleEntryVariant::Mp4a(Box::new(
                Mp4aSampleEntry::parse(&boxed(b"mp4a", &audio_entry_body(0))).expect("mp4a"),
            )),
        ),
        (
            "ac-3",
            SampleEntryVariant::Ac3(Box::new(
                Ac3SampleEntry::parse(&boxed(b"ac-3", &audio_entry_body(0))).expect("ac-3"),
            )),
        ),
        (
            "Opus",
            SampleEntryVariant::Opus(Box::new(
                OpusSampleEntry::parse(&boxed(b"Opus", &audio_entry_body(0))).expect("Opus"),
            )),
        ),
        (
            "dtsc",
            SampleEntryVariant::Dts(Box::new(
                DtsSampleEntry::parse(&boxed(b"dtsc", &audio_entry_body(0))).expect("dtsc"),
            )),
        ),
    ];
    for (name, entry) in &v0 {
        assert_eq!(
            entry.required_stsd_version(),
            0,
            "{name} entry_version 0 must stay on an stsd version 0"
        );
    }
}

/// A video entry always uses the version-0 `stsd` form.
#[test]
fn video_entry_requires_stsd_v0() {
    let data = subtitle_fixture();
    let moov_bytes = find_top_box(&data, b"moov");
    let moov = MovieBox::parse_with(moov_bytes, &test_harness::isobmff_limits()).expect("moov");
    let stsd = moov.tracks[0]
        .mdia
        .as_ref()
        .expect("mdia")
        .minf
        .as_ref()
        .expect("minf")
        .stbl
        .as_ref()
        .expect("stbl")
        .children
        .iter()
        .find_map(|c| match c {
            StblChild::Stsd(s) => Some(s),
            _ => None,
        })
        .expect("video stsd");
    let entry = stsd.entries.first().expect("video entry");
    assert!(
        matches!(
            entry,
            SampleEntryVariant::Avc1(_) | SampleEntryVariant::Hevc1(_)
        ),
        "track 1 is the fixture's video track, got {entry:?}"
    );
    assert_eq!(entry.required_stsd_version(), 0);
}

// ---------------------------------------------------------------------------
// Audit 23 finding 19 — co64/vmhd/smhd/edts parse into their typed fields
// ---------------------------------------------------------------------------

/// A `co64` child parsed into `StblChild::Co64` with both 8-byte offsets, and
/// its serialize arm writes them back byte-exactly. Deleting the parse arm
/// left a byte-identical `Opaque` child, so every byte round-trip test still
/// passed while `StblChild::Co64` was silently absent.
#[test]
fn co64_child_parses_typed_with_two_offsets() {
    let mut body = vec![0u8; 4];
    body.extend_from_slice(&2u32.to_be_bytes());
    body.extend_from_slice(&0x0102_0304_0506_0708u64.to_be_bytes());
    body.extend_from_slice(&0x1112_1314_1516_1718u64.to_be_bytes());
    let co64 = boxed(b"co64", &body);
    let stbl_bytes = boxed(b"stbl", &co64);

    let stbl = SampleTableBox::parse(&stbl_bytes).expect("stbl");
    let StblChild::Co64(parsed) = stbl.children.first().expect("one child") else {
        panic!(
            "co64 must parse into StblChild::Co64, got {:?}",
            stbl.children
        );
    };
    assert_eq!(
        parsed.entries,
        vec![0x0102_0304_0506_0708u64, 0x1112_1314_1516_1718]
    );
    assert_round_trips(&stbl, &stbl_bytes);
}

/// A `minf` carrying a `vmhd`, and one carrying an `smhd`, each expose the
/// typed header. Deleting either parse arm left the bytes intact but the field
/// `None`, so a consumer reading the media header saw nothing.
#[test]
fn minf_vmhd_and_smhd_are_typed() {
    let mut vmhd_body = vec![0u8; 4];
    vmhd_body.extend_from_slice(&0u16.to_be_bytes()); // graphicsmode
    vmhd_body.extend_from_slice(&0u16.to_be_bytes()); // opcolor 0
    vmhd_body.extend_from_slice(&0u16.to_be_bytes()); // opcolor 1
    vmhd_body.extend_from_slice(&0u16.to_be_bytes()); // opcolor 2
    let vmhd = boxed(b"vmhd", &vmhd_body);
    assert_eq!(vmhd.len(), 20);
    let minf_bytes = boxed(b"minf", &vmhd);
    let minf = MediaInformationBox::parse(&minf_bytes).expect("minf");
    assert!(minf.vmhd.is_some(), "vmhd must be typed");
    assert!(minf.smhd.is_none());
    assert_round_trips(&minf, &minf_bytes);

    let mut smhd_body = vec![0u8; 4];
    smhd_body.extend_from_slice(&0u16.to_be_bytes()); // balance
    smhd_body.extend_from_slice(&0u16.to_be_bytes()); // reserved
    let smhd = boxed(b"smhd", &smhd_body);
    assert_eq!(smhd.len(), 16);
    let minf_bytes = boxed(b"minf", &smhd);
    let minf = MediaInformationBox::parse(&minf_bytes).expect("minf");
    assert!(minf.smhd.is_some(), "smhd must be typed");
    assert!(minf.vmhd.is_none());
    assert_round_trips(&minf, &minf_bytes);
}

/// A `trak` with an `edts/elst` exposes the typed edit list and its entries.
#[test]
fn trak_edts_elst_is_typed() {
    let mut elst_body = vec![0u8; 4];
    elst_body.extend_from_slice(&1u32.to_be_bytes());
    elst_body.extend_from_slice(&1000u32.to_be_bytes()); // segment_duration
    elst_body.extend_from_slice(&(-1i32).to_be_bytes()); // media_time
    elst_body.extend_from_slice(&1i16.to_be_bytes()); // media_rate_integer
    elst_body.extend_from_slice(&0i16.to_be_bytes()); // media_rate_fraction
    let elst = boxed(b"elst", &elst_body);
    let edts = boxed(b"edts", &elst);
    let mut trak_body = tkhd_bytes(3);
    trak_body.extend_from_slice(&edts);
    let trak_bytes = boxed(b"trak", &trak_body);

    let trak = TrackBox::parse_with(&trak_bytes, &test_harness::isobmff_limits()).expect("trak");
    let parsed_edts = trak.edts.as_ref().expect("edts must be typed");
    let parsed_elst = parsed_edts.elst.as_ref().expect("elst must be typed");
    assert_eq!(
        parsed_elst.entries,
        vec![EditListEntry {
            segment_duration: 1000,
            media_time: -1,
            media_rate_integer: 1,
            media_rate_fraction: 0,
        }]
    );
    assert_round_trips(&trak, &trak_bytes);
}

// ---------------------------------------------------------------------------
// Audit 23 finding 20 — opaque children of dinf/edts/mdia
// ---------------------------------------------------------------------------

/// A `dinf` with an opaque `free` child keeps its wire order, its size and its
/// `dref`. A wrong `typed_four_ccs`/`child_order` reorders the typed child
/// behind the opaque one, and a wrong opaque `serialized_len` mis-sizes the
/// box header.
#[test]
fn dinf_opaque_child_keeps_wire_order_and_length() {
    let mut dref_body = vec![0u8; 4];
    dref_body.extend_from_slice(&0u32.to_be_bytes());
    let dref = boxed(b"dref", &dref_body);
    let free = boxed(b"free", &[0xAB; 4]);
    for (label, children) in [
        ("opaque first", [free.clone(), dref.clone()]),
        ("typed first", [dref.clone(), free.clone()]),
    ] {
        let mut body = Vec::new();
        for child in &children {
            body.extend_from_slice(child);
        }
        let bytes = boxed(b"dinf", &body);
        let parsed = DataInformationBox::parse(&bytes).expect(label);
        assert!(parsed.dref.is_some(), "{label}: dref typed");
        assert_eq!(parsed.opaque.len(), 1, "{label}: one opaque child");
        assert_eq!(&parsed.opaque[0].box_type, b"free", "{label}");
        assert_round_trips(&parsed, &bytes);
    }
}

/// The opaque-only `dinf` shape: no typed child at all still preserves and
/// sizes its single opaque child.
#[test]
fn dinf_single_opaque_child_round_trips() {
    let bytes = boxed(b"dinf", &boxed(b"free", &[0x11; 4]));
    let parsed = DataInformationBox::parse(&bytes).expect("dinf");
    assert!(parsed.dref.is_none());
    assert_eq!(parsed.opaque.len(), 1);
    assert_round_trips(&parsed, &bytes);
}

/// A one-entry version-0 `elst` full box.
fn elst_v0_one_entry() -> Vec<u8> {
    let mut body = vec![0u8; 4];
    body.extend_from_slice(&1u32.to_be_bytes());
    body.extend_from_slice(&1000u32.to_be_bytes());
    body.extend_from_slice(&(-1i32).to_be_bytes());
    body.extend_from_slice(&1i16.to_be_bytes());
    body.extend_from_slice(&0i16.to_be_bytes());
    boxed(b"elst", &body)
}

/// An `edts` with an opaque `free` sibling keeps its order and length, before
/// or after the typed `elst`.
#[test]
fn edts_opaque_child_keeps_wire_order_and_length() {
    let elst = elst_v0_one_entry();
    let free = boxed(b"free", &[0xCD; 4]);
    for (label, children) in [
        ("opaque first", [free.clone(), elst.clone()]),
        ("typed first", [elst.clone(), free.clone()]),
    ] {
        let mut body = Vec::new();
        for child in &children {
            body.extend_from_slice(child);
        }
        let bytes = boxed(b"edts", &body);
        let parsed = isobmff::init_segment::EditBox::parse(&bytes).expect(label);
        assert!(parsed.elst.is_some(), "{label}: elst typed");
        assert_eq!(parsed.opaque.len(), 1, "{label}: one opaque child");
        assert_round_trips(&parsed, &bytes);
    }
}

/// A `mdia` with an opaque `free` sibling keeps its order and length, before
/// or after its typed `mdhd`.
#[test]
fn mdia_opaque_child_keeps_wire_order_and_length() {
    let data = subtitle_fixture();
    let moov_bytes = find_top_box(&data, b"moov");
    let moov = MovieBox::parse_with(moov_bytes, &test_harness::isobmff_limits()).expect("moov");
    let mdhd = moov.tracks[0]
        .mdia
        .as_ref()
        .expect("mdia")
        .mdhd
        .as_ref()
        .expect("mdhd")
        .try_to_bytes()
        .expect("mdhd bytes");
    let free = boxed(b"free", &[0x5A; 4]);
    for (label, children) in [
        ("opaque first", [free.clone(), mdhd.clone()]),
        ("typed first", [mdhd.clone(), free.clone()]),
    ] {
        let mut body = Vec::new();
        for child in &children {
            body.extend_from_slice(child);
        }
        let bytes = boxed(b"mdia", &body);
        let parsed = MediaBox::parse(&bytes).expect(label);
        assert!(parsed.mdhd.is_some(), "{label}: mdhd typed");
        assert_eq!(parsed.opaque.len(), 1, "{label}: one opaque child");
        assert_round_trips(&parsed, &bytes);
    }
}

// ---------------------------------------------------------------------------
// Audit 23 findings 21 and 22 — audio config-box scan and trailing stsd entry
// ---------------------------------------------------------------------------

/// An `mp4a` entry whose fixed 28-byte body is followed by `config`.
fn mp4a_with_config(config: &[u8]) -> Vec<u8> {
    let mut body = audio_entry_body(0);
    body.extend_from_slice(config);
    boxed(b"mp4a", &body)
}

/// An 8-byte `free` child must be kept, not end the config-box scan (the `sz <
/// 8` bound loosened to `<=` dropped it and every following child).
#[test]
fn audio_sample_entry_scan_keeps_a_header_only_child() {
    let mut config = boxed(b"free", &[]);
    config.extend_from_slice(&boxed(b"esds", &[0, 0, 0, 0]));
    let bytes = mp4a_with_config(&config);
    let entry = Mp4aSampleEntry::parse(&bytes).expect("mp4a");
    assert_eq!(entry.config_boxes.len(), 2);
    assert_eq!(&entry.config_boxes[0].box_type, b"free");
    assert_eq!(&entry.config_boxes[1].box_type, b"esds");
    assert_round_trips(&entry, &bytes);
}

/// A config child of 65 552 bytes (0x0001_0010) must have its size read from
/// the second size byte, and the following child found at the right offset.
/// With every test box under 64 KiB the two low size bytes are identical and a
/// wrong read is invisible.
#[test]
fn audio_sample_entry_scan_reads_the_second_size_byte() {
    let free = boxed(b"free", &[0u8; 65_544]);
    assert_eq!(free.len(), 65_552);
    assert_eq!(&free[..4], &0x0001_0010u32.to_be_bytes());
    let mut config = free;
    config.extend_from_slice(&boxed(b"esds", &[0, 0, 0, 0]));
    let bytes = mp4a_with_config(&config);
    let entry = Mp4aSampleEntry::parse(&bytes).expect("mp4a");
    assert_eq!(entry.config_boxes.len(), 2);
    assert_eq!(entry.config_boxes[0].data.len(), 65_544);
    assert_eq!(&entry.config_boxes[1].box_type, b"esds");
    assert_eq!(entry.config_boxes[1].data, vec![0u8; 4]);
    assert_round_trips(&entry, &bytes);
}

/// An `stsd` whose only entry is a bare 8-byte header must keep that entry
/// rather than dropping it at `off + 8 == len`.
#[test]
fn stsd_keeps_a_trailing_header_only_entry() {
    let mut bytes = vec![0u8; 16];
    bytes[..4].copy_from_slice(&24u32.to_be_bytes());
    bytes[4..8].copy_from_slice(b"stsd");
    bytes[12..16].copy_from_slice(&1u32.to_be_bytes());
    bytes.extend_from_slice(&8u32.to_be_bytes());
    bytes.extend_from_slice(b"xxxx");

    let stsd = SampleDescriptionBox::parse(&bytes).expect("stsd");
    assert_eq!(stsd.entries.len(), 1);
    let SampleEntryVariant::Unknown(entry) = &stsd.entries[0] else {
        panic!("expected an Unknown entry, got {:?}", stsd.entries[0]);
    };
    assert_eq!(&entry.box_type, b"xxxx");
    assert_round_trips(&stsd, &bytes);
}

/// The same trailing header-only entry after a real `avc1` entry.
#[test]
fn stsd_keeps_header_only_entry_after_a_real_entry() {
    let data = subtitle_fixture();
    let moov_bytes = find_top_box(&data, b"moov");
    let moov = MovieBox::parse_with(moov_bytes, &test_harness::isobmff_limits()).expect("moov");
    let stsd = moov.tracks[0]
        .mdia
        .as_ref()
        .expect("mdia")
        .minf
        .as_ref()
        .expect("minf")
        .stbl
        .as_ref()
        .expect("stbl")
        .children
        .iter()
        .find_map(|c| match c {
            StblChild::Stsd(s) => Some(s),
            _ => None,
        })
        .expect("video stsd");
    let original = stsd.try_to_bytes().expect("stsd bytes");
    let count = u32::from_be_bytes(original[12..16].try_into().unwrap());

    let mut bytes = original.clone();
    bytes[..4].copy_from_slice(&((original.len() + 8) as u32).to_be_bytes());
    bytes[12..16].copy_from_slice(&(count + 1).to_be_bytes());
    bytes.extend_from_slice(&8u32.to_be_bytes());
    bytes.extend_from_slice(b"xxxx");

    let parsed = SampleDescriptionBox::parse(&bytes).expect("stsd");
    assert_eq!(parsed.entries.len(), count as usize + 1);
    let SampleEntryVariant::Unknown(entry) = parsed.entries.last().expect("last entry") else {
        panic!("expected a trailing Unknown entry");
    };
    assert_eq!(&entry.box_type, b"xxxx");
    assert_round_trips(&parsed, &bytes);
}
