//! Which Representations `selection::select` accepts and refuses, over every
//! public MPD fixture and a set of inheritance conflicts, equals the outcome
//! recorded from `main` before the inherited values were borrowed (#5179),
//! and so does every Representation's resolved Segment information.

use std::fmt::Write as _;
use std::path::Path;

use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use broadcast_net::abr::Policy;
use dash_runtime::selection::select;

const GOLDEN: &str = include_str!("select_outcome.golden");
const REGENERATE: &str = "RUST_BROADCAST_REGEN_SELECT_OUTCOME";

const NS: &str = "urn:mpeg:dash:schema:mpd:2011";
const TIMELINE: &str = "<SegmentTimeline><S t=\"0\" d=\"2000\" r=\"3\"/></SegmentTimeline>";

fn mpds_under(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            mpds_under(&p, out);
        } else if p.extension().is_some_and(|e| e == "mpd") {
            out.push(p);
        }
    }
}

fn conflicts() -> Vec<(String, String)> {
    let tpl = |attrs: &str, body: &str| {
        format!(
            "<SegmentTemplate timescale=\"1000\" {attrs} media=\"$RepresentationID$-$Time$.m4s\" initialization=\"$RepresentationID$-i.mp4\">{body}</SegmentTemplate>"
        )
    };
    let rep = |id: &str, inner: &str| {
        format!(
            "<Representation id=\"{id}\" bandwidth=\"1000\" codecs=\"avc1.64001f\">{inner}</Representation>"
        )
    };
    let doc = |period: &str, set: &str, reps: &str| {
        format!(
            "<MPD xmlns=\"{NS}\" type=\"static\" mediaPresentationDuration=\"PT8S\" minBufferTime=\"PT2S\"><Period id=\"1\">{period}<AdaptationSet contentType=\"video\" mimeType=\"video/mp4\">{set}{reps}</AdaptationSet></Period></MPD>"
        )
    };
    let list = |body: &str| {
        format!(
            "<SegmentList timescale=\"1000\" duration=\"2000\">{body}<SegmentURL media=\"a.m4s\"/></SegmentList>"
        )
    };
    let timeline_list = format!(
        "<SegmentList timescale=\"1000\">{TIMELINE}<SegmentURL media=\"a.m4s\"/></SegmentList>"
    );
    vec![
        (
            "timeline_period_duration_rep".into(),
            doc(
                &tpl("", TIMELINE),
                "",
                &(rep("a", &tpl("duration=\"2000\"", "")) + &rep("b", "")),
            ),
        ),
        (
            "timeline_set_only".into(),
            doc("", &tpl("", TIMELINE), &(rep("a", "") + &rep("b", ""))),
        ),
        (
            "duration_period_timeline_rep".into(),
            doc(
                &tpl("duration=\"2000\"", ""),
                "",
                &(rep("a", &tpl("", TIMELINE)) + &rep("b", "")),
            ),
        ),
        (
            "timeline_rep_overrides_set".into(),
            doc(
                "",
                &tpl("", TIMELINE),
                &rep(
                    "a",
                    &tpl(
                        "",
                        "<SegmentTimeline><S t=\"0\" d=\"1000\"/></SegmentTimeline>",
                    ),
                ),
            ),
        ),
        (
            "template_and_list".into(),
            doc(&tpl("duration=\"2000\"", ""), "", &rep("a", &list(""))),
        ),
        (
            "list_timeline_with_duration".into(),
            doc(&timeline_list, "", &rep("a", "")),
        ),
        (
            "list_timeline_set".into(),
            doc("", &timeline_list, &(rep("a", "") + &rep("b", ""))),
        ),
        (
            "list_set_inherited_urls".into(),
            doc("", &list(""), &(rep("a", "") + &rep("b", ""))),
        ),
        (
            "list_period_urls_rep_overrides".into(),
            doc(&list(""), "", &(rep("a", &list("")) + &rep("b", ""))),
        ),
        (
            "list_set_timeline_rep_duration".into(),
            doc("", &timeline_list, &(rep("a", &list("")) + &rep("b", ""))),
        ),
        (
            "list_set_duration_rep_timeline".into(),
            doc("", &list(""), &(rep("a", &timeline_list) + &rep("b", ""))),
        ),
        (
            "list_without_urls".into(),
            doc(
                "",
                "<SegmentList timescale=\"1000\" duration=\"2000\"/>",
                &rep("a", ""),
            ),
        ),
        (
            "bad_media_at_set_good_at_rep".into(),
            doc(
                "",
                "<SegmentTemplate timescale=\"1000\" media=\"$Bogus$.m4s\" duration=\"2000\"/>",
                &(rep("a", "<SegmentTemplate media=\"$Number$.m4s\"/>") + &rep("b", "")),
            ),
        ),
        (
            "bad_init_at_period_good_at_rep".into(),
            doc(
                "<SegmentTemplate timescale=\"1000\" duration=\"2000\" media=\"$Number$.m4s\" initialization=\"$Number$-i.mp4\"/>",
                "",
                &(rep("a", "<SegmentTemplate initialization=\"i.mp4\"/>") + &rep("b", "")),
            ),
        ),
        (
            "bad_media_template".into(),
            doc(
                "",
                &format!(
                    "<SegmentTemplate timescale=\"1000\" media=\"$Bogus$.m4s\" initialization=\"i.mp4\">{TIMELINE}</SegmentTemplate>"
                ),
                &rep("a", ""),
            ),
        ),
        (
            "no_segment_info".into(),
            doc("", "", &(rep("a", "") + &rep("b", ""))),
        ),
        (
            "unsupported_timeline".into(),
            doc(
                "",
                &tpl(
                    "",
                    "<SegmentTimeline><S t=\"0\" d=\"0\" r=\"-1\"/></SegmentTimeline>",
                ),
                &rep("a", ""),
            ),
        ),
    ]
}

fn outcome(name: &str, xml: &[u8], out: &mut String) {
    let mpd = match Mpd::parse_with(xml, &test_harness::limits::dash()) {
        Ok(m) => m,
        Err(e) => {
            writeln!(out, "{name}: parse refused: {e}").unwrap();
            return;
        }
    };
    for pi in 0..mpd.periods.len() {
        let sel = select(&mpd, pi, &Policy::default(), None);
        writeln!(out, "{name} period {pi}: {sel:?}").unwrap();
        let period = &mpd.periods[pi];
        for (si, set) in period.adaptation_sets.iter().enumerate() {
            for (ri, rep) in set.representations.iter().enumerate() {
                let info = broadcast_dash::inherit::resolve_segment_info(period, set, rep);
                writeln!(out, "{name} {pi}/{si}/{ri}: {info:?}").unwrap();
            }
        }
    }
}

fn current() -> String {
    let mut files = Vec::new();
    mpds_under(&test_fixtures::root(), &mut files);
    assert!(files.len() > 30, "found only {} MPD fixtures", files.len());
    let root = test_fixtures::root();
    let mut out = String::new();
    for f in files {
        let rel = f.strip_prefix(&root).unwrap().display().to_string();
        outcome(&rel, &std::fs::read(&f).unwrap(), &mut out);
    }
    for (name, xml) in conflicts() {
        outcome(&name, xml.as_bytes(), &mut out);
    }
    out
}

#[test]
fn accepted_and_refused_representations_match_main() {
    let now = current();
    if std::env::var_os(REGENERATE).is_some() {
        std::fs::write(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/it/select_outcome.golden"),
            &now,
        )
        .unwrap();
        return;
    }
    assert_eq!(now, GOLDEN);
}
