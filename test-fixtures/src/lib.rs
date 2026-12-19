//! Shared fixture loader for workspace test suites (unpublished).
//!
//! 448 test files resolve the workspace `fixtures/` directory with
//! `env!("CARGO_MANIFEST_DIR")` and ~65 of them hand-wrote their own
//! `fixture()` / `read_fixture()` / `fixture_path()` around it (each with a
//! slightly different panic message, relative-path shape and `Vec<u8>` vs
//! `String` flavour). The path arithmetic is the one thing that must be right
//! and it belongs in one place: because `env!("CARGO_MANIFEST_DIR")` is
//! evaluated HERE, in this crate, [`root`] resolves to `<workspace>/fixtures`
//! regardless of which crate's test calls it, so a caller can neither get the
//! `../` depth wrong nor silently fall back to a relative path under a
//! different working directory.
//!
//! A missing fixture PANICS with the full resolved path (the project rule:
//! never skip on a missing committed fixture - a skip would make the test
//! vacuous). The optional, non-redistributable corpus lives in the private
//! submodule and is reached through [`private`], which is `None` when the
//! submodule is not initialised so each caller makes the skip decision
//! explicitly. Setting `SKIP_PRIVATE_FIXTURES=1` disables that tier even when
//! a checkout exists (and it wins over `REQUIRE_PRIVATE_FIXTURES=1`).
//!
//! The third tier is MPEG's file-format conformance suite, a read-only git
//! submodule at `third_party/mpeg-ff-conformance` whose media is fetched with
//! Git LFS and never copied into this repository: [`conformance`] resolves it,
//! skipping loudly when it is not checked out (or still an LFS pointer) and
//! failing hard when `REQUIRE_MPEG_CONFORMANCE=1`.
//!
//! `publish = false` and no workspace-sibling dependencies: a path-only
//! dev-dependency on it never appears in a published manifest (same pattern as
//! `test-alloc`).

pub mod bits;
pub mod ffprobe;
pub mod fuzz;
pub mod process;
pub mod psi;
pub mod scratch;
pub mod vectors;

use std::path::{Path, PathBuf};

/// The workspace `fixtures/` directory (committed, redistributable fixtures).
#[must_use]
pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures")
}

/// `fixtures/<rel>` (`rel` uses `/` separators, e.g. `"ts/m6-single.ts"`).
#[must_use]
pub fn path(rel: &str) -> PathBuf {
    root().join(rel)
}

/// The bytes of `fixtures/<rel>`.
///
/// # Panics
/// With the full resolved path if the fixture cannot be read - a committed
/// fixture must exist, a skip would make the calling test vacuous.
#[must_use]
pub fn read(rel: &str) -> Vec<u8> {
    let p = path(rel);
    std::fs::read(&p).unwrap_or_else(|e| panic!("fixture {} must be committed: {e}", p.display()))
}

/// `fixtures/<rel>` as UTF-8 text.
///
/// # Panics
/// With the full resolved path if the fixture cannot be read or is not UTF-8.
#[must_use]
pub fn read_to_string(rel: &str) -> String {
    let p = path(rel);
    std::fs::read_to_string(&p)
        .unwrap_or_else(|e| panic!("fixture {} must be committed: {e}", p.display()))
}

const SDP_TRACK_EXISTING: &[&str] = &[
    "golden/rtp/rtp-sdp-conn-v4.sdp",
    "golden/rtp/rtp-sdp-conn-v6.sdp",
    "golden/rtp/rtp-sdp-h264-aac.sdp",
    "golden/rtsp/rtsp-announce.sdp",
    "golden/rtsp/sdp-push-mp2t-media.sdp",
    "golden/rtsp/sdp-push-mp2t-session.sdp",
    "golden/rtsp/sdp-transmux-h264-aac.sdp",
    "rtp/baseline-ffmpeg.sdp",
    "rtp/high-ffmpeg.sdp",
    "rtsp/sdp-sample.sdp",
];
const SDP_TRACK_INPUT_DIR: &str = "golden/sdp-tracks/in";

/// Every SDP body the SDP-to-track interpretation goldens run over, as
/// `(fixture path, bytes)`: each committed `.sdp` fixture plus the cases under
/// `golden/sdp-tracks/in/`, in a stable order.
///
/// `Debug` text of a codec configuration with the reserved runs of `avcC`,
/// `vvcC` and the `esds` decoder configuration descriptor removed when they
/// hold the value the specification fixes. Those fields were added after the
/// goldens that render configurations were recorded, and every file those
/// goldens read carries the fixed value, so removing the default rendering
/// keeps each golden proving the interpretation itself is unchanged.
#[must_use]
pub fn without_default_reserved_debug(rendered: &str) -> String {
    const AVC: &str = ", reserved: AvcCReserved { length_size: 63, num_sps: 7, chroma_format: 63, bit_depth_luma: 31, bit_depth_chroma: 31 }";
    const VVC: &str = ", reserved: VvcCReserved { head: 31, tail: 31, arrays: [], ptl_lead: 0, ptl_constraint_pad: 0, ptl_sublayer_pad: 0 }";
    const ESDS: &str = ", reserved: Reserved(1)";
    rendered.replace(AVC, "").replace(VVC, "").replace(ESDS, "")
}

/// # Panics
/// If a listed fixture or the input directory cannot be read.
#[must_use]
pub fn sdp_track_fixtures() -> Vec<(String, Vec<u8>)> {
    let mut names: Vec<String> = SDP_TRACK_EXISTING
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let dir = path(SDP_TRACK_INPUT_DIR);
    let mut inputs: Vec<String> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("fixture dir {} must exist: {e}", dir.display()))
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".sdp"))
        .map(|name| format!("{SDP_TRACK_INPUT_DIR}/{name}"))
        .collect();
    inputs.sort();
    names.extend(inputs);
    names
        .into_iter()
        .map(|name| {
            let bytes = read(&name);
            (name, bytes)
        })
        .collect()
}

/// Environment variable that points at a checkout of the private repo (the
/// directory that contains `fixtures/`), e.g. from a CI deploy-key job or a
/// worktree whose own `private/` is not initialised.
pub const PRIVATE_ENV: &str = "RUST_BROADCAST_PRIVATE";

/// Environment variable CI sets to `1` when it has the private-repo deploy key:
/// a private fixture that cannot be found is then a hard failure, never a
/// (vacuous) skip.
pub const REQUIRE_PRIVATE_ENV: &str = "REQUIRE_PRIVATE_FIXTURES";

/// Environment variable that disables the private tier when it is exactly `1`:
/// [`private_root`] then resolves to `None` (a loud skip) even when a checkout
/// exists, and even when [`REQUIRE_PRIVATE_ENV`] is set - the skip wins. Set
/// per job in CI, or locally to run only the redistributable suite.
pub const SKIP_PRIVATE_ENV: &str = "SKIP_PRIVATE_FIXTURES";

/// `true` when `v` is exactly `1` (the value of [`REQUIRE_PRIVATE_ENV`]).
pub(crate) fn flag_set(v: Option<&std::ffi::OsStr>) -> bool {
    v.is_some_and(|v| v == "1")
}

/// [`private_root`]'s body with the two environment flags passed in, so the
/// precedence (skip over require) is testable without touching process-global
/// env vars.
fn private_root_with(checkout: Option<PathBuf>, skip: bool) -> Option<PathBuf> {
    if skip {
        return None;
    }
    checkout
}

/// The workspace root (the directory holding `Cargo.toml`, `fixtures/`, `private/`).
pub(crate) fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// Root of the private fixtures repo (`.../private`), if it is checked out.
///
/// Resolution order: `$RUST_BROADCAST_PRIVATE`; `<workspace>/private`; and, for
/// a linked git worktree (whose own `private/` is an empty directory), the
/// `private/` of the main checkout the worktree belongs to. `None` means the
/// private repo is simply not available (public / CI clones).
///
/// `None` also when [`SKIP_PRIVATE_ENV`] is exactly `1`, whatever exists and
/// whatever [`REQUIRE_PRIVATE_ENV`] says.
#[must_use]
pub fn private_root() -> Option<PathBuf> {
    let skip = flag_set(std::env::var_os(SKIP_PRIVATE_ENV).as_deref());
    private_root_with(private_checkout(), skip)
}

/// The private checkout without the [`SKIP_PRIVATE_ENV`] override.
fn private_checkout() -> Option<PathBuf> {
    let has_fixtures = |p: &Path| p.join("fixtures").is_dir();
    if let Some(v) = std::env::var_os(PRIVATE_ENV) {
        let p = PathBuf::from(v);
        if has_fixtures(&p) {
            return Some(p);
        }
    }
    let ws = workspace();
    let own = ws.join("private");
    if has_fixtures(&own) {
        return Some(own);
    }
    let p = main_checkout()?.join("private");
    has_fixtures(&p).then_some(p)
}

/// The main checkout a linked git worktree belongs to: its `.git` is a file
/// `gitdir: <main>/.git/worktrees/<name>`. `None` outside a linked worktree.
pub(crate) fn main_checkout() -> Option<PathBuf> {
    let dot_git = std::fs::read_to_string(workspace().join(".git")).ok()?;
    let gitdir = PathBuf::from(dot_git.strip_prefix("gitdir:")?.trim());
    gitdir.ancestors().nth(3).map(Path::to_path_buf)
}

/// `private/fixtures/<rel>` in the private repo, or `None` when the repo is not
/// checked out or lacks that entry.
#[must_use]
pub fn private(rel: &str) -> Option<PathBuf> {
    let p = private_root()?.join("fixtures").join(rel);
    p.exists().then_some(p)
}

/// Whether `dir` is the checked-out private repo (resolved by [`private_root`]).
///
/// A "committed fixtures only" walk of the workspace tree must skip it by
/// *identity*, not by directory name: the private checkout is `private/` in a
/// developer clone but `private-fixtures/` in CI (and wherever
/// [`PRIVATE_ENV`] points), and a name list misses the second.
#[must_use]
pub fn is_private_checkout(dir: &Path) -> bool {
    let Some(root) = private_root() else {
        return false;
    };
    match (dir.canonicalize(), root.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

mod conformance;
pub use conformance::{
    CONFORMANCE_ENV, CONFORMANCE_SUBMODULE, LFS_POINTER_PREFIX, REQUIRE_CONFORMANCE_ENV,
    conformance, conformance_root, is_lfs_pointer,
};

/// Directory of the mirrored tsduck-test files under `private/fixtures/suites/tsduck/`,
/// if the private repo is checked out.
#[must_use]
pub fn tsduck_dir() -> Option<PathBuf> {
    private("suites/tsduck")
}

/// Where a located fixture came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Committed, redistributable `fixtures/`.
    Public,
    /// `private/fixtures/` (private repo).
    Private,
}

/// Locate `rel` in, in order: the committed `fixtures/`, `private/fixtures/`,
#[must_use]
pub fn find(rel: &str) -> Option<(PathBuf, Source)> {
    let public = path(rel);
    if public.exists() {
        return Some((public, Source::Public));
    }
    if let Some(p) = private(rel) {
        return Some((p, Source::Private));
    }
    None
}

/// The single entry point for tests that need a non-redistributable fixture
/// (a real broadcast capture etc.): `Some(path)` when found, `None` after a
/// loud `SKIPPED` line when the private tier is **not available** (the private
/// repo is not checked out: public / CI clones, or `SKIP_PRIVATE_FIXTURES=1`).
///
/// # Panics
/// If the private tier *is* available (or `REQUIRE_PRIVATE_FIXTURES=1`) but
/// `rel` is in none of the tiers: a missing fixture with the private tier
/// available is a repository error, never a skip.
#[must_use]
pub fn require(rel: &str, who: &str) -> Option<PathBuf> {
    if let Some((p, _)) = find(rel) {
        return Some(p);
    }
    let root = private_tier_root("fixture", rel, who)?;
    panic!(
        "{who}: fixture `{rel}` is in none of fixtures/, {}/fixtures/",
        root.display()
    )
}

fn private_tier_root(kind: &str, rel: &str, who: &str) -> Option<PathBuf> {
    if flag_set(std::env::var_os(SKIP_PRIVATE_ENV).as_deref()) {
        eprintln!(
            "{who}: SKIPPED - private {kind} `{rel}`: the private tier is disabled by \
             {SKIP_PRIVATE_ENV}=1"
        );
        return None;
    }
    match private_root() {
        None if flag_set(std::env::var_os(REQUIRE_PRIVATE_ENV).as_deref()) => panic!(
            "{who}: private {kind} `{rel}` unavailable but {REQUIRE_PRIVATE_ENV}=1 (CI has the \
             deploy key, so the private checkout must exist - a skip here would hide the test)"
        ),
        None => {
            eprintln!(
                "{who}: SKIPPED - private {kind} `{rel}` unavailable: the private repo is not \
                 checked out (git submodule update --init private, or set {PRIVATE_ENV})"
            );
            None
        }
        Some(root) => Some(root),
    }
}

/// `private/specs-verified/<rel>` (spec text, notes and registries moved out of
/// the public tree): `Some(path)` when present, `None` after a loud `SKIPPED`
/// line when the private repo is not checked out or the private tier is disabled.
///
/// # Panics
/// If the private repo is checked out but `rel` is missing from it, or when
/// [`REQUIRE_PRIVATE_ENV`] is `1` and the private repo is unavailable.
#[must_use]
pub fn spec(rel: &str, who: &str) -> Option<PathBuf> {
    let root = private_tier_root("spec", rel, who)?;
    let p = root.join("specs-verified").join(rel);
    assert!(
        p.exists(),
        "{who}: private spec `{rel}` missing at {}",
        p.display()
    );
    Some(p)
}

/// UTF-8 text of [`spec`]`(rel, who)`, or `None` on a loud skip.
#[must_use]
pub fn spec_string(rel: &str, who: &str) -> Option<String> {
    let p = spec(rel, who)?;
    Some(std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{who}: read {}: {e}", p.display())))
}

/// Whether the private tier is available and `rel` exists in it, without
/// printing: the shape a test uses to decide between the full check and a
/// loud skip when only part of its inputs is private.
///
/// # Panics
/// If the private tier is available (or `REQUIRE_PRIVATE_FIXTURES=1`) and
/// `rel` is in neither tier: the same rule as [`require`].
#[must_use]
pub fn private_available(rel: &str, who: &str) -> bool {
    require(rel, who).is_some()
}

/// Print `who`'s loud skip line once per test process: for a test that walks a
/// corpus and skips every private row, so the reason is named without one line
/// per row.
pub fn note_private_skipped(who: &str, why: &str) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        eprintln!("{who}: SKIPPED private fixtures - {why}");
    });
}

/// The loud skip line for a test whose private inputs are unavailable: prints
/// why and returns `true` otherwise, so a caller writes
/// `if !private_tier_available(who, why) { return; }`. Equivalent to
/// `private_root().is_some()` with the reason named when it is not.
#[must_use]
pub fn private_tier_available(who: &str, why: &str) -> bool {
    if private_root().is_some() {
        return true;
    }
    eprintln!("{who}: SKIPPED - {why}");
    false
}

/// Parse the `[[entry]]` records of a spec enum mirror (`value = 0xNN` or
/// `value = "0xNN"`, `variant = "..."`, `spec = "..."`) into
/// `(value, variant, spec)`. Blank lines, `#` comments and unknown keys are
/// skipped.
///
/// # Panics
/// If a `value` is not hex or does not fit `T`.
#[must_use]
pub fn parse_spec_entries<T: TryFrom<u64>>(toml: &str) -> Vec<(T, String, String)> {
    let mut results = Vec::new();
    let mut cur_value: Option<T> = None;
    let mut cur_variant: Option<String> = None;
    let mut cur_spec: Option<String> = None;

    let flush = |v: &mut Option<T>,
                 var: &mut Option<String>,
                 sp: &mut Option<String>,
                 out: &mut Vec<(T, String, String)>| {
        if let (Some(value), Some(variant), Some(spec)) = (v.take(), var.take(), sp.take()) {
            out.push((value, variant, spec));
        }
    };

    for raw in toml.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line == "[[entry]]" {
            flush(
                &mut cur_value,
                &mut cur_variant,
                &mut cur_spec,
                &mut results,
            );
            continue;
        }
        if let Some(eq) = line.find('=') {
            let key = line[..eq].trim();
            let val = line[eq + 1..].trim();
            match key {
                "value" => {
                    let hex = val
                        .trim_matches('"')
                        .trim_start_matches("0x")
                        .trim_start_matches("0X");
                    let parsed = u64::from_str_radix(hex, 16)
                        .unwrap_or_else(|_| panic!("bad hex in TOML: {val:?}"));
                    cur_value = Some(
                        T::try_from(parsed)
                            .unwrap_or_else(|_| panic!("TOML value out of range: {val:?}")),
                    );
                }
                "variant" => {
                    cur_variant = Some(val.trim_matches('"').replace("\\\"", "\"").to_string());
                }
                "spec" => {
                    cur_spec = Some(val.trim_matches('"').replace("\\\"", "\"").to_string());
                }
                _ => {}
            }
        }
    }
    flush(
        &mut cur_value,
        &mut cur_variant,
        &mut cur_spec,
        &mut results,
    );
    results
}

/// Locate `rel` (e.g. `input/test-002.ts`, `reference/test-147/test-147.ts`) in
/// the `private/fixtures/suites/tsduck/` mirror. Same skip/panic contract as [`require`].
///
/// # Panics
/// If the private repo is checked out but `rel` is in neither location.
#[must_use]
pub fn tsduck(rel: &str, who: &str) -> Option<PathBuf> {
    require(&format!("suites/tsduck/{rel}"), who)
}

/// Bytes of [`require`]`(rel, who)`, or `None` on a loud skip.
#[must_use]
pub fn require_bytes(rel: &str, who: &str) -> Option<Vec<u8>> {
    let p = require(rel, who)?;
    Some(std::fs::read(&p).unwrap_or_else(|e| panic!("{who}: read {}: {e}", p.display())))
}

fn walk_files(d: &Path, exts: &[&str], out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(d) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk_files(&p, exts, out);
        } else if p
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| exts.contains(&x))
        {
            out.push(p);
        }
    }
}

/// Every regular file under `private/fixtures/<dir>` (recursive, sorted) with
/// one of the given extensions; empty when the private repo is not checked out.
#[must_use]
pub fn private_files(dir: &str, exts: &[&str]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(d) = private(dir) {
        walk_files(&d, exts, &mut out);
    }
    out.sort();
    out
}

/// The whole real-capture corpus for the scan/survey tests: every file with
/// one of `exts` under `private/fixtures/`. Sorted; empty when the private
/// repo is not checked out.
#[must_use]
pub fn corpus(exts: &[&str]) -> Vec<PathBuf> {
    let mut out = private_files("", exts);
    out.sort();
    out
}

/// Serialize-into-a-too-short-buffer check shared by the `OutputBufferTooSmall`
/// tests.
///
/// Calls `serialize` once with a full-length buffer (to learn the length it
/// writes), then with every shorter buffer `0..len`, and asserts each call
/// returns the error `too_small` recognises, carrying `have == buffer length`
/// and `have < need <= len`. Takes closures rather than the `Serialize` trait
/// so this crate keeps no workspace-sibling dependency.
///
/// # Panics
/// Panics on the first short buffer that succeeds, returns a different error
/// variant, or reports inconsistent `need`/`have` fields.
pub fn assert_short_buffers_rejected<E: std::fmt::Debug>(
    serialized_len: usize,
    serialize: impl Fn(&mut [u8]) -> Result<usize, E>,
    too_small: impl Fn(&E) -> Option<(usize, usize)>,
) {
    let mut full = vec![0u8; serialized_len];
    let written = serialize(&mut full).expect("a full-length buffer must serialize");
    assert_eq!(written, serialized_len, "serialize wrote != serialized_len");
    for have in 0..serialized_len {
        let mut short = vec![0u8; have];
        match serialize(&mut short) {
            Ok(n) => panic!("a {have}-byte buffer (need {serialized_len}) serialized {n} bytes"),
            Err(e) => {
                let (need_field, have_field) = too_small(&e).unwrap_or_else(|| {
                    panic!("{have}-byte buffer gave {e:?}, not OutputBufferTooSmall")
                });
                assert_eq!(have_field, have, "have field for a {have}-byte buffer");
                assert!(
                    need_field > have && need_field <= serialized_len,
                    "need {need_field} must be in ({have}, {serialized_len}] for a {have}-byte buffer"
                );
            }
        }
    }
}

/// Decode a hex literal (ASCII whitespace ignored) into bytes.
///
/// # Panics
/// If `s` is not valid even-length hex; the message carries the offending text.
#[must_use]
pub fn hex_bytes(s: &str) -> Vec<u8> {
    let digits: String = s.split_ascii_whitespace().collect();
    hex::decode(&digits).unwrap_or_else(|e| panic!("bad hex literal {s:?}: {e}"))
}

/// Lowercase hex of `bytes`, two digits per byte, no separators.
#[must_use]
pub fn hex_lower(bytes: &[u8]) -> String {
    hex::encode(bytes)
}

/// Uppercase hex of `bytes`, two digits per byte, no separators.
#[must_use]
pub fn hex_upper(bytes: &[u8]) -> String {
    hex::encode_upper(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_is_the_workspace_fixtures_directory() {
        assert!(root().is_dir(), "{}", root().display());
        assert!(root().join("ts").is_dir());
    }

    #[test]
    fn read_returns_the_real_bytes_of_a_committed_fixture() {
        // Every transport-stream fixture starts with the 0x47 sync byte.
        let ts = read("ts/m6-single.ts");
        assert_eq!(ts[0], 0x47);
        assert_eq!(ts.len() % 188, 0);
        assert_eq!(ts, std::fs::read(path("ts/m6-single.ts")).unwrap());
    }

    #[test]
    fn read_to_string_decodes_a_text_fixture() {
        let s = read_to_string("hls/bad-extinf.m3u8");
        assert!(!s.is_empty());
    }

    #[test]
    #[should_panic(expected = "must be committed")]
    fn a_missing_fixture_panics_with_the_resolved_path() {
        let _ = read("ts/no-such-fixture.ts");
    }

    #[test]
    fn private_is_none_for_an_absent_entry() {
        assert!(private("definitely/not/here.bin").is_none());
    }

    #[test]
    fn find_prefers_the_committed_fixture() {
        let (p, src) = find("ts/m6-single.ts").unwrap();
        assert_eq!(src, Source::Public);
        assert_eq!(p, path("ts/m6-single.ts"));
    }

    #[test]
    fn find_is_none_for_an_entry_in_no_location() {
        assert!(find("definitely/not/here.bin").is_none());
    }

    #[test]
    fn require_skips_loudly_only_without_the_private_repo() {
        if private_root().is_none() {
            assert!(require("definitely/not/here.bin", "unit").is_none());
        }
    }

    #[test]
    fn skip_private_flag_is_exactly_one() {
        use std::ffi::OsStr;
        assert!(flag_set(Some(OsStr::new("1"))));
        assert!(!flag_set(Some(OsStr::new("true"))));
        assert!(!flag_set(None));
    }

    #[test]
    fn skip_private_disables_a_present_checkout_and_wins_over_require() {
        let present = Some(PathBuf::from("/private"));
        assert_eq!(private_root_with(present.clone(), false), present);
        assert_eq!(private_root_with(present, true), None);
        assert_eq!(private_root_with(None, true), None);
        assert_eq!(private_root_with(None, false), None);
    }

    #[test]
    fn skip_private_env_disables_the_private_tier() {
        // Same thread-safety rule as the other tests here: assert the unset
        // case only when the variable is unset, and the disabled case always
        // (the helper is a pure function of the flag).
        if std::env::var_os(SKIP_PRIVATE_ENV).is_none() {
            assert_eq!(private_root(), private_checkout());
        } else if flag_set(std::env::var_os(SKIP_PRIVATE_ENV).as_deref()) {
            assert_eq!(private_root(), None);
            assert!(find("definitely/not/here.bin").is_none());
        }
    }

    #[test]
    fn require_private_flag_is_exactly_one() {
        use std::ffi::OsStr;
        assert!(flag_set(Some(OsStr::new("1"))));
        assert!(!flag_set(Some(OsStr::new("0"))));
        assert!(!flag_set(Some(OsStr::new("true"))));
        assert!(!flag_set(Some(OsStr::new(""))));
        assert!(!flag_set(None));
    }

    #[test]
    fn require_panics_when_private_is_present_but_the_entry_is_missing() {
        if private_root().is_none() {
            return; // nothing to assert without the private repo
        }
        let r = std::panic::catch_unwind(|| require("definitely/not/here.bin", "unit"));
        assert!(
            r.is_err(),
            "a missing entry in a checkout WITH private/ must panic"
        );
    }
}
