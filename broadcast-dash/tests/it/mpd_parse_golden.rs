//! Pins the parsed MPD model on every committed MPD fixture (#2355).
//!
//! Every fixture must yield byte-identical `{:#?}` of the parse result (`Ok`
//! model or `Err`) to the file recorded before the model moved here from
//! `dash-runtime`. Without a private checkout only the public rows are
//! compared.

use super::corpus;
use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use broadcast_dash::error::MpdError;

const GOLDEN: &str = "golden/dash/mpd-parse.golden";
const PUBLIC_PREFIX: &str = "fixtures/";
const REGENERATE: &str = "REGENERATE_MPD_PARSE_GOLDEN";

fn recorded(name: &str, text: &[u8]) -> String {
    let parsed: Result<Mpd, MpdError> = Mpd::parse_with(text, &crate::support::limits());
    format!("{name}\n{parsed:#?}\n")
}

/// The golden's lines for the rows a run can compare: every row when the
/// private tier is available, else only the rows whose name starts with
/// `fixtures/`. A row is its unindented name line followed by its rendered
/// body lines.
fn kept_rows<'a>(text: &'a str, have_private: bool) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut keep = true;
    for line in text.lines() {
        if !line.starts_with(' ') {
            keep = have_private || line.starts_with(PUBLIC_PREFIX);
        }
        if keep {
            out.push(line);
        }
    }
    out
}

fn goldens() -> String {
    let mut out = String::new();
    for (name, path) in corpus::corpus() {
        let text = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        out.push_str(&recorded(&name, &text));
    }
    out
}

#[test]
fn every_fixture_parses_to_the_recorded_model() {
    let got = goldens();
    if std::env::var_os(REGENERATE).is_some() {
        assert!(
            std::env::var_os("CI").is_none(),
            "refuse to re-record the MPD model under CI=true ({REGENERATE} is a local review step)"
        );
        std::fs::write(test_fixtures::path(GOLDEN), &got).expect("write golden");
        return;
    }
    let want = test_fixtures::read_to_string(GOLDEN);
    let have_private = test_fixtures::private_root().is_some();
    if !have_private {
        eprintln!(
            "mpd_parse_golden: SKIPPED private rows - the private MPD corpus is not available; \
             comparing the public rows only"
        );
    }
    let want: Vec<&str> = kept_rows(&want, have_private);
    let got: Vec<&str> = kept_rows(&got, have_private);
    assert!(
        !want.is_empty(),
        "golden is empty; regenerate it with {REGENERATE}=1"
    );
    assert_eq!(got, want, "parsed MPD model changed on the fixture corpus");
}

#[test]
fn a_refused_mpd_records_its_error() {
    let rows = recorded("fixtures/deliberately-unparseable.mpd", b"<MPD/>");
    assert!(rows.contains("Err("), "got {rows}");
}

#[test]
fn the_corpus_is_not_empty() {
    assert!(
        corpus::corpus()
            .iter()
            .any(|(n, _)| n.contains("/manifest.mpd")),
        "the public corpus must include the reference MPD"
    );
}

/// Re-recording the model is a local review step: under `CI=true` the switch
/// must fail the run (this re-runs this binary with both set, and on the old
/// code it would have written the golden and exited green).
#[test]
fn re_recording_the_model_is_refused_under_ci() {
    let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "mpd_parse_golden::every_fixture_parses_to_the_recorded_model",
            "--exact",
            "--nocapture",
        ])
        .env(REGENERATE, "1")
        .env("CI", "true")
        .output()
        .expect("run the test binary");
    assert!(
        !out.status.success(),
        "{REGENERATE} under CI must fail instead of re-recording the golden"
    );
}
