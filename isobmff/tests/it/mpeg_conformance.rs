//! MPEG's file-format conformance suite, read in place (issue #4264).
//!
//! The suite is a read-only submodule (`third_party/mpeg-ff-conformance`,
//! reached through `test_fixtures::conformance`); none of its media is copied
//! into a repository. Every media file in it, minus the files the licence
//! excludes, is checked three ways:
//!
//! 1. the reader reads it best-effort (movie reader for a file with a `moov` or
//!    `moof`, item reader for one with a `meta`) without panicking;
//! 2. every box the crate types parses and writes back byte for byte;
//! 3. the box tree this walk sees (types and sizes, per path, in document
//!    order) equals the tree the suite's own `*_gpac.json` dump records.
//!
//! A difference is a finding, not a failure to hide: every finding is a row in
//! `mpeg_conformance_baseline.txt` and the test compares against that file
//! exactly, so a new finding and a fixed one both fail until the baseline is
//! updated on purpose (`BLESS_MPEG_CONFORMANCE_BASELINE=1`, refused under `CI`).
//!
//! A file is read box by box through a seekable handle; `mdat` is never read.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use isobmff::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE};
use isobmff::driver::{DriverStep, FileReader};
use isobmff::item_reader::{ItemReader, ItemReaderConfig, ItemStep};
use isobmff::reader::{Mode, ReaderConfig, Source};
use serde_json::Value;

use super::box_audit::{find_child_region, fourcc_text, typed_parser, walk};

const BASELINE: &str = include_str!("../mpeg_conformance_baseline.txt");
const BASELINE_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/mpeg_conformance_baseline.txt"
);
const BLESS_ENV: &str = "BLESS_MPEG_CONFORMANCE_BASELINE";
const CI_ENV: &str = "CI";
const WHO: &str = "isobmff mpeg_conformance";

const FEATURES_DIR: &str = "data/file_features";
const DUMP_SUFFIX: &str = "_gpac.json";
const MEDIA_EXTENSIONS: [&str; 12] = [
    "mp4", "m4s", "heic", "3gp", "3gs", "mp4m", "iso3", "uvvu", "uvu", "isma", "ismv", "cmfm",
];

/// Fraunhofer HHI VVC streams (CC BY-NC-ND 4.0): never read by any test.
const EXCLUDED: [&str; 6] = [
    "data/file_features/under_consideration/vvc/RA_BodeMuseum_dcfi_1920x1080_qp37.mp4",
    "data/file_features/under_consideration/vvc/RA_BodeMuseum_inband_ps_1280x720_qp37.mp4",
    "data/file_features/under_consideration/vvc/RA_BodeMuseum_mixed_res_qp37.mp4",
    "data/file_features/under_consideration/vvc/RA_BodeMuseum_outband_ps_1920x1080_qp37.mp4",
    "data/file_features/under_consideration/vvc/RA_BodeMuseum_pase_unused_1280x720_qp37.mp4",
    "data/file_features/under_consideration/vvc/RA_BodeMuseum_pase_used_1920x1080_and_1280x720_qp37.mp4",
];

const MEDIA_DATA: [u8; BOX_TYPE_SIZE] = *b"mdat";
const MOVIE: [u8; BOX_TYPE_SIZE] = *b"moov";
const FRAGMENT: [u8; BOX_TYPE_SIZE] = *b"moof";
const FILE_META: [u8; BOX_TYPE_SIZE] = *b"meta";
const LARGE_SIZE_FIELD: usize = 8;
const FOURCC_AT: usize = 4;

/// A box this large is left unread and reported, so one file cannot make the
/// walk hold more than this at once.
const MAX_BOX_READ: u64 = 256 * 1024 * 1024;

/// Boxes whose body is a run of child boxes (ISO/IEC 14496-12:2026), with the
/// bytes of FullBox header and entry count that precede the first child.
const CONTAINERS: [([u8; BOX_TYPE_SIZE], usize); 33] = [
    (*b"moov", 0),
    (*b"trak", 0),
    (*b"mdia", 0),
    (*b"minf", 0),
    (*b"stbl", 0),
    (*b"dinf", 0),
    (*b"edts", 0),
    (*b"udta", 0),
    (*b"mvex", 0),
    (*b"moof", 0),
    (*b"traf", 0),
    (*b"mfra", 0),
    (*b"tref", 0),
    (*b"trgr", 0),
    (*b"sinf", 0),
    (*b"schi", 0),
    (*b"rinf", 0),
    (*b"iprp", 0),
    (*b"ipco", 0),
    (*b"grpl", 0),
    (*b"strk", 0),
    (*b"hinf", 0),
    (*b"hnti", 0),
    (*b"ilst", 0),
    (*b"otyp", 0),
    (*b"paen", 0),
    (*b"tapt", 0),
    (*b"fiin", FULL_BOX_HEADER + ENTRY_COUNT_16),
    (*b"trep", FULL_BOX_HEADER + TRACK_ID),
    (*b"iref", FULL_BOX_HEADER),
    (*b"meta", FULL_BOX_HEADER),
    (*b"stsd", FULL_BOX_HEADER + ENTRY_COUNT),
    (*b"dref", FULL_BOX_HEADER + ENTRY_COUNT),
];
const SAMPLE_DESCRIPTION: [u8; BOX_TYPE_SIZE] = *b"stsd";
const ITEM_REFERENCE: [u8; BOX_TYPE_SIZE] = *b"iref";
const TIMED_METADATA_ENTRY: [u8; BOX_TYPE_SIZE] = *b"mebx";
const KEY_TABLE: [u8; BOX_TYPE_SIZE] = *b"keys";
const ITEM_LIST: [u8; BOX_TYPE_SIZE] = *b"ilst";

/// The `keys` table of a `mebx` entry and the key boxes inside it (`redd`,
/// `labl`, ...): plain boxes whose body is a run of children.
fn is_key_table_part(path: &[[u8; BOX_TYPE_SIZE]]) -> bool {
    let table_at = path.iter().rposition(|fourcc| *fourcc == KEY_TABLE);
    table_at
        .is_some_and(|at| at > 0 && path[at - 1] == TIMED_METADATA_ENTRY && path.len() <= at + 2)
}

/// Where a four-character code names a different box than the crate's typed
/// parser for that code (#4308), so the round-trip check does not apply: the
/// children of `iref` are item reference boxes whose type is the kind of
/// reference (`iloc` is one), and `keys` inside a `mebx` entry is the
/// timed-metadata key table, a plain box of key boxes (`labl` is one), not the
/// QuickTime `keys` atom.
fn typed_in_context(path: &[[u8; BOX_TYPE_SIZE]]) -> bool {
    let Some((_, parents)) = path.split_last() else {
        return true;
    };
    parents.last() != Some(&ITEM_REFERENCE) && !is_key_table_part(path)
}
/// Containers whose entry count is 16 or 32 bits wide by version, so their
/// first child is searched for rather than computed.
const COUNTED: [[u8; BOX_TYPE_SIZE]; 2] = [*b"iinf", *b"ipro"];
const FULL_BOX_HEADER: usize = 4;
const SIZE_FIELD: usize = 4;
const ENTRY_COUNT: usize = 4;
const ENTRY_COUNT_16: usize = 2;
const TRACK_ID: usize = 4;

fn children_of(path: &[[u8; BOX_TYPE_SIZE]], _bytes: &[u8], body: &[u8]) -> Option<usize> {
    let (fourcc, parents) = path.split_last()?;
    if let Some((_, skip)) = CONTAINERS.iter().find(|(known, _)| known == fourcc) {
        return Some(*skip);
    }
    if is_key_table_part(path) || parents.last() == Some(&ITEM_LIST) {
        return Some(0);
    }
    (parents.last() == Some(&SAMPLE_DESCRIPTION) || COUNTED.contains(fourcc))
        .then(|| {
            find_child_region(body, |skip| {
                body.get(skip..skip + SIZE_FIELD) != Some(&[0; SIZE_FIELD][..])
            })
        })
        .flatten()
}

type Tree = BTreeMap<String, Vec<u64>>;

fn path_text(path: &[[u8; BOX_TYPE_SIZE]]) -> String {
    path.iter().map(fourcc_text).collect::<Vec<_>>().join("/")
}

pub(crate) fn is_excluded(root: &Path, file: &Path) -> bool {
    EXCLUDED
        .iter()
        .any(|excluded| file == root.join(excluded).as_path())
}

fn media_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            media_files(&path, out);
        } else if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| MEDIA_EXTENSIONS.contains(&ext))
        {
            out.push(path);
        }
    }
}

fn suite_media(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    media_files(&root.join(FEATURES_DIR), &mut files);
    files.sort();
    files
}

fn read_at(file: &mut File, offset: u64, len: u64) -> std::io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))?;
    let mut out = vec![0u8; usize::try_from(len).unwrap_or(usize::MAX)];
    file.read_exact(&mut out)?;
    Ok(out)
}

/// What one file yielded.
#[derive(Default)]
struct Outcome {
    findings: BTreeSet<(String, String)>,
    tree: Tree,
    top_level: Vec<[u8; BOX_TYPE_SIZE]>,
}

impl Outcome {
    fn finding(&mut self, path: &str, kind: String) {
        self.findings.insert((path.to_string(), kind));
    }
}

fn top_level_boxes(file: &mut File, outcome: &mut Outcome) -> std::io::Result<()> {
    let total = file.seek(SeekFrom::End(0))?;
    let mut at = 0u64;
    while at < total {
        let room = (total - at).min((BOX_HEADER_MIN_SIZE + LARGE_SIZE_FIELD) as u64);
        let head = read_at(file, at, room)?;
        let Some(fourcc) = head
            .get(FOURCC_AT..BOX_HEADER_MIN_SIZE)
            .and_then(|b| <[u8; BOX_TYPE_SIZE]>::try_from(b).ok())
        else {
            outcome.finding("-", "walk: truncated top-level header".into());
            return Ok(());
        };
        let declared = u64::from(u32::from_be_bytes([head[0], head[1], head[2], head[3]]));
        let len = match declared {
            0 => total - at,
            1 => head
                .get(BOX_HEADER_MIN_SIZE..BOX_HEADER_MIN_SIZE + LARGE_SIZE_FIELD)
                .map_or(0, |b| u64::from_be_bytes(b.try_into().unwrap_or_default())),
            size => size,
        };
        if len < BOX_HEADER_MIN_SIZE as u64 || at + len > total {
            outcome.finding(
                &path_text(&[fourcc]),
                "walk: top-level box runs past the file".into(),
            );
            return Ok(());
        }
        outcome.top_level.push(fourcc);
        outcome
            .tree
            .entry(path_text(&[fourcc]))
            .or_default()
            .push(len);
        if fourcc != MEDIA_DATA {
            if len > MAX_BOX_READ {
                outcome.finding(&path_text(&[fourcc]), "walk: box too large to read".into());
            } else {
                let bytes = read_at(file, at, len)?;
                inside(&bytes, at, fourcc, outcome);
            }
        }
        at += len;
    }
    Ok(())
}

fn inside(bytes: &[u8], at: u64, top: [u8; BOX_TYPE_SIZE], outcome: &mut Outcome) {
    let mut findings = Vec::new();
    let mut tree = Tree::new();
    walk(bytes, at, 0, &mut Vec::new(), &children_of, &mut |visit| {
        let mut path = vec![top];
        path.extend_from_slice(&visit.path[1..]);
        let name = path_text(&path);
        if visit.path.len() > 1 {
            tree.entry(name.clone())
                .or_default()
                .push(visit.bytes.len() as u64);
        }
        let Some(&fourcc) = visit.path.last() else {
            return;
        };
        if let Some(typed) = typed_parser(&fourcc).filter(|_| typed_in_context(visit.path)) {
            let want = typed.expected(visit.bytes, visit.body_start);
            match (typed.parser)(visit.bytes) {
                Ok(out) if out == want => {}
                Ok(_) => findings.push((name, "round-trip: rewrite differs".to_string())),
                Err(err) => findings.push((name, format!("round-trip: parse refused: {err}"))),
            }
        }
    });
    for (name, kind) in findings {
        outcome.finding(&name, kind);
    }
    for (name, sizes) in tree {
        outcome.tree.entry(name).or_default().extend(sizes);
    }
}

fn read_movie(file: File, outcome: &mut Outcome) {
    let config = ReaderConfig::new(test_harness::isobmff_limits())
        .with_source(Source::Seekable)
        .with_mode(Mode::Permissive);
    let mut reader = match FileReader::new(file, config) {
        Ok(reader) => reader,
        Err(err) => {
            outcome.finding("-", format!("reader: {err}"));
            return;
        }
    };
    loop {
        match reader.step() {
            Ok(DriverStep::Done) => return,
            Ok(DriverStep::Damage(damage)) => {
                outcome.finding(
                    &damage
                        .fourcc()
                        .map_or_else(|| "-".to_string(), |f| fourcc_text(&f)),
                    format!(
                        "reader damage: {} in {}",
                        damage.kind().name(),
                        damage.what()
                    ),
                );
            }
            Ok(_) => {}
            Err(err) => {
                outcome.finding("-", format!("reader: {err}"));
                return;
            }
        }
    }
}

fn read_items(file: &mut File, outcome: &mut Outcome) {
    let total = match file.seek(SeekFrom::End(0)) {
        Ok(total) => total,
        Err(err) => {
            outcome.finding("-", format!("item reader: {err}"));
            return;
        }
    };
    let mut reader = ItemReader::new(
        ItemReaderConfig::new(test_harness::isobmff_limits()).with_total_len(Some(total)),
    );
    loop {
        match reader.step() {
            Ok(ItemStep::Need(range)) => {
                let supplied = read_at(file, range.offset(), range.len())
                    .map_err(|err| err.to_string())
                    .and_then(|bytes| {
                        reader
                            .supply(range.offset(), &bytes)
                            .map_err(|e| e.to_string())
                    });
                if let Err(err) = supplied {
                    outcome.finding("-", format!("item reader: {err}"));
                    return;
                }
            }
            Ok(ItemStep::Done) => return,
            Ok(_) => {}
            Err(err) => {
                outcome.finding("-", format!("item reader: {err}"));
                return;
            }
        }
    }
}

const UNKNOWN_SPEC: &str = "unknown";

/// The dump spells the byte 0xA9 that opens a four-character code (`(c)swr`,
/// `(c)too`) as the two characters `A9`; the walk shows the byte (#4314).
const DUMP_COPYRIGHT_SPELLING: &str = "A9";
const COPYRIGHT_BYTE: char = '\u{a9}';
const DUMP_SPELT_FOURCC_LEN: usize = BOX_TYPE_SIZE - 1 + DUMP_COPYRIGHT_SPELLING.len();

fn dump_fourcc(text: &str) -> String {
    match text.strip_prefix(DUMP_COPYRIGHT_SPELLING) {
        Some(rest) if text.len() == DUMP_SPELT_FOURCC_LEN => format!("{COPYRIGHT_BYTE}{rest}"),
        _ => text.to_string(),
    }
}

/// The size the dump gives a box of a type it does not know: `0` next to
/// `"@Specification": "unknown"`, meaning it did not measure the box (#4313).
const NOT_MEASURED: u64 = u64::MAX;

/// Box types the dump does not model at all, so it never lists them (#4313):
/// `maxr` (ISO/IEC 14496-12:2026 §9.1.5, hint statistics).
const DUMP_OMITS: [&str; 1] = ["maxr"];

fn dump_omits(path: &str) -> bool {
    DUMP_OMITS
        .iter()
        .any(|fourcc| path.rsplit('/').next() == Some(fourcc))
}

fn dump_boxes(value: &Value, path: &mut Vec<String>, out: &mut Tree) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| dump_boxes(item, path, out)),
        Value::Object(map) => {
            let boxed = map.get("@Type").and_then(Value::as_str).zip(
                map.get("@Size")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<u64>().ok()),
            );
            if let Some((fourcc, size)) = boxed {
                let unmeasured = size == 0
                    && map.get("@Specification").and_then(Value::as_str) == Some(UNKNOWN_SPEC);
                let size = if unmeasured { NOT_MEASURED } else { size };
                path.push(dump_fourcc(fourcc));
                out.entry(path.join("/")).or_default().push(size);
            }
            for (key, child) in map {
                if !key.starts_with('@') {
                    dump_boxes(child, path, out);
                }
            }
            if boxed.is_some() {
                path.pop();
            }
        }
        _ => {}
    }
}

fn dump_tree(dump: &Path) -> Result<Tree, String> {
    let text = std::fs::read_to_string(dump).map_err(|err| err.to_string())?;
    let value: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
    let mut tree = Tree::new();
    dump_boxes(&value, &mut Vec::new(), &mut tree);
    Ok(tree)
}

/// Places where the suite's dump does not list every box of a type under one
/// parent (#4312): it lists a repeated `ftab` twice over (inside its
/// `DefaultBox` element), only one of two `colr` boxes, and only the second of
/// two `strk` sub-track boxes with their children. For these the dump must
/// still list the box and every size it lists must be one the file has.
const DUMP_LISTS_SOME: [&str; 5] = [
    "tx3g/ftab",
    "hev1/colr",
    "udta/strk",
    "strk/stri",
    "strk/stsg",
];

fn dump_lists_some(path: &str) -> bool {
    DUMP_LISTS_SOME
        .iter()
        .any(|suffix| path.ends_with(suffix) && path.len() > suffix.len())
}

fn sizes_agree(path: &str, walked: &[u64], dumped: &[u64]) -> bool {
    if dump_lists_some(path) {
        return !dumped.is_empty() && dumped.iter().all(|size| walked.contains(size));
    }
    walked.len() == dumped.len()
        && walked
            .iter()
            .zip(dumped)
            .all(|(walk, dump)| walk == dump || *dump == NOT_MEASURED)
}

fn compare(walked: &Tree, dumped: &Tree, outcome: &mut Outcome) {
    for (path, sizes) in walked {
        match dumped.get(path) {
            None if dump_omits(path) => {}
            None => outcome.finding(path, "tree: box not in the suite dump".into()),
            Some(want) if !sizes_agree(path, sizes, want) => outcome.finding(
                path,
                format!("tree: sizes differ (walk {sizes:?}, dump {want:?})"),
            ),
            Some(_) => {}
        }
    }
    for path in dumped.keys().filter(|path| !walked.contains_key(*path)) {
        outcome.finding(path, "tree: box in the suite dump not found".into());
    }
}

/// A suite file that is damaged as published, with the damage the walk and the
/// reader must report for it (#4311): `(path, finding)` pairs. The damage is
/// the right outcome, so it is recorded in the baseline as expected; a file
/// that stops reporting it, or is refused instead, is a finding.
struct KnownInvalid {
    file: &'static str,
    reason: &'static str,
    damage: &'static [(&'static str, &'static str)],
}

const KNOWN_INVALID: [KnownInvalid; 3] = [
    KnownInvalid {
        file: "published/green/video_2500000bps_0.mp4",
        reason: "the last mdat declares 654034 bytes and ends 300610 bytes past the end of the file",
        damage: &[
            ("mdat", "walk: top-level box runs past the file"),
            (
                "moof",
                "reader damage: input truncated in truncated-fragment",
            ),
        ],
    },
    KnownInvalid {
        file: "published/isobmff/FX-VY-9436R.3_qhd.mp4",
        reason: "each fragment's run ends past its mdat: the first moof (offset 1069) states base_data_offset 5671 and data_offset 20 and its 72 samples total 512932 bytes, ending at 518623, 20 bytes past the payload's end at 518603",
        damage: &[
            (
                "moof",
                "reader damage: input truncated in truncated-fragment",
            ),
            (
                "moof",
                "reader damage: resynchronised in malformed-fragment",
            ),
        ],
    },
    KnownInvalid {
        file: "published/maf/vsaf/1.mp4",
        reason: "the metadata track's stsz states 248 samples of 1984 bytes where the mdat holds 1984 bytes in all",
        damage: &[("mdat", "reader damage: input truncated in truncated-mdat")],
    },
];

fn expect_known_damage(name: &str, outcome: &mut Outcome) {
    let Some(known) = KNOWN_INVALID.iter().find(|known| known.file == name) else {
        return;
    };
    for (path, kind) in known.damage {
        if outcome
            .findings
            .remove(&((*path).to_string(), (*kind).to_string()))
        {
            outcome.finding(
                path,
                format!("expected, the file is invalid ({}): {kind}", known.reason),
            );
        } else {
            outcome.finding(
                path,
                format!("known-invalid file no longer reports: {kind}"),
            );
        }
    }
}

/// What the reader reports for a media unit whose track no `moov` declares.
const UNDECLARED_TRACK: &str = "reader damage: media unit dropped in undeclared-track";

/// A file of media segments only (a `moof` and no `moov`; its initialisation
/// segment is another file of the suite) is read alone, so the reader must
/// report each fragment's track as undeclared (#4310). That report is the
/// expected outcome, not a finding; its absence is one.
fn expect_undeclared_tracks(outcome: &mut Outcome) {
    let before = outcome.findings.len();
    outcome
        .findings
        .retain(|(_, kind)| kind.as_str() != UNDECLARED_TRACK);
    if outcome.findings.len() == before {
        outcome.finding(
            "-",
            "segment-only file: the reader did not report an undeclared track".into(),
        );
    }
}

fn dump_path(file: &Path) -> PathBuf {
    let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned());
    file.with_file_name(format!("{}{DUMP_SUFFIX}", stem.unwrap_or_default()))
}

fn check_file(file: &Path, name: &str) -> Outcome {
    let mut outcome = Outcome::default();
    let mut handle = match File::open(file) {
        Ok(handle) => handle,
        Err(err) => {
            outcome.finding("-", format!("open: {err}"));
            return outcome;
        }
    };
    if let Err(err) = top_level_boxes(&mut handle, &mut outcome) {
        outcome.finding("-", format!("walk: {err}"));
    }
    let has = |fourcc| outcome.top_level.contains(&fourcc);
    let (movie, items) = (has(MOVIE) || has(FRAGMENT), has(FILE_META));
    let segment_only = has(FRAGMENT) && !has(MOVIE);
    if movie {
        match File::open(file) {
            Ok(second) => read_movie(second, &mut outcome),
            Err(err) => outcome.finding("-", format!("open: {err}")),
        }
    } else if items {
        read_items(&mut handle, &mut outcome);
    }
    if segment_only {
        expect_undeclared_tracks(&mut outcome);
    }
    expect_known_damage(name, &mut outcome);
    let dump = dump_path(file);
    if dump.is_file() {
        match dump_tree(&dump) {
            Ok(dumped) => {
                let walked = outcome.tree.clone();
                compare(&walked, &dumped, &mut outcome);
            }
            Err(err) => outcome.finding("-", format!("dump unreadable: {err}")),
        }
    }
    outcome
}

fn rows(root: &Path) -> (usize, Vec<String>) {
    let mut lines = BTreeSet::new();
    let mut panicked = Vec::new();
    let files = suite_media(root);
    let mut tested = 0usize;
    for file in files.iter().filter(|file| !is_excluded(root, file)) {
        let name = file
            .strip_prefix(root.join(FEATURES_DIR))
            .unwrap_or(file)
            .to_string_lossy()
            .into_owned();
        tested += 1;
        match catch_unwind(AssertUnwindSafe(|| check_file(file, &name))) {
            Ok(outcome) => {
                for (path, kind) in outcome.findings {
                    lines.insert(format!("{name}\t{path}\t{kind}"));
                }
            }
            Err(_) => panicked.push(name),
        }
    }
    assert!(panicked.is_empty(), "the reader panicked on: {panicked:?}");
    (tested, lines.into_iter().collect())
}

#[test]
fn suite_files_read_round_trip_and_match_the_baseline() {
    let Some(root) = test_fixtures::conformance(WHO) else {
        return;
    };
    let (tested, found) = rows(&root);
    println!("{WHO}: {tested} files, {} findings", found.len());
    let text = found.join("\n") + "\n";
    if std::env::var_os(BLESS_ENV).is_some_and(|v| v == "1") {
        assert!(
            std::env::var_os(CI_ENV).is_none(),
            "{BLESS_ENV} is refused under CI"
        );
        std::fs::write(BASELINE_PATH, &text).expect("write baseline");
        return;
    }
    let baseline: BTreeSet<&str> = BASELINE.lines().filter(|l| !l.is_empty()).collect();
    let current: BTreeSet<&str> = found.iter().map(String::as_str).collect();
    let new: Vec<_> = current.difference(&baseline).collect();
    let fixed: Vec<_> = baseline.difference(&current).collect();
    assert!(
        new.is_empty() && fixed.is_empty(),
        "findings changed ({BLESS_ENV}=1 re-records them)\nnew:\n{}\nfixed:\n{}",
        new.iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
        fixed
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
    );
}

#[test]
fn the_exclusion_list_names_files_that_exist() {
    let Some(root) = test_fixtures::conformance(WHO) else {
        return;
    };
    for excluded in EXCLUDED {
        assert!(
            root.join(excluded).is_file(),
            "excluded file {excluded} is not in the suite"
        );
    }
    let present: Vec<_> = suite_media(&root)
        .into_iter()
        .filter(|file| is_excluded(&root, file))
        .collect();
    assert_eq!(present.len(), EXCLUDED.len());
}

#[test]
fn a_dump_flattens_wrapper_elements_and_compare_reports_each_difference() {
    let dump: Value = serde_json::from_str(
        r#"{"IsoMediaFile":{"MovieBox":{"@Type":"moov","@Size":"40",
            "Wrapper":{"TrackBox":[{"@Type":"trak","@Size":"10"},{"@Type":"trak","@Size":"12"}]}}}}"#,
    )
    .expect("json");
    let mut dumped = Tree::new();
    dump_boxes(&dump, &mut Vec::new(), &mut dumped);
    assert_eq!(dumped["moov"], vec![40]);
    assert_eq!(dumped["moov/trak"], vec![10, 12]);

    let mut walked = dumped.clone();
    walked.insert("moov/trak".into(), vec![10, 13]);
    walked.insert("moov/udta".into(), vec![8]);
    walked.remove("moov");
    let mut outcome = Outcome::default();
    compare(&walked, &dumped, &mut outcome);
    let kinds: Vec<_> = outcome
        .findings
        .iter()
        .map(|(p, k)| format!("{p}|{k}"))
        .collect();
    assert_eq!(kinds.len(), 3, "{kinds:?}");
    assert!(
        kinds
            .iter()
            .any(|k| k.starts_with("moov/trak|tree: sizes differ"))
    );
    assert!(
        kinds
            .iter()
            .any(|k| k == "moov/udta|tree: box not in the suite dump")
    );
    assert!(
        kinds
            .iter()
            .any(|k| k == "moov|tree: box in the suite dump not found")
    );
}
