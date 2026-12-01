//! Parse -> render -> parse equality for keys and the other tags kept both
//! typed and raw (issues #4215, #4216).

use broadcast_hls::{DecimalSeconds, MediaPlaylist, MediaSegment};

const KEY_A: &str = "#EXT-X-KEY:METHOD=AES-128,URI=\"https://k/a.key\"";
const KEY_B: &str =
    "#EXT-X-KEY:METHOD=AES-128,URI=\"https://k/b.key\",IV=0x000102030405060708090A0B0C0D0E0F";
const KEY_NONE: &str = "#EXT-X-KEY:METHOD=NONE";
const HEADER: &str =
    "#EXTM3U\n#EXT-X-VERSION:5\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n";

fn playlist(segments: &[(&[&str], &str)]) -> String {
    let mut s = String::from(HEADER);
    for (tags, uri) in segments {
        for t in *tags {
            s.push_str(t);
            s.push('\n');
        }
        s.push_str("#EXTINF:4.0,\n");
        s.push_str(uri);
        s.push('\n');
    }
    s.push_str("#EXT-X-ENDLIST\n");
    s
}

fn normalised(mut p: MediaPlaylist) -> MediaPlaylist {
    p.version = p.computed_version().unwrap_or(0);
    p
}

fn round_trip(input: &str) -> (MediaPlaylist, String) {
    let first = normalised(MediaPlaylist::parse(input, &crate::support::limits()).expect("parses"));
    let text = first.to_m3u8().expect("renders");
    let second =
        normalised(MediaPlaylist::parse(&text, &crate::support::limits()).expect("re-parses"));
    assert_eq!(first, second, "model changed across render:\n{text}");
    (first, text)
}

fn line_index(text: &str, needle: &str) -> Vec<usize> {
    text.lines()
        .enumerate()
        .filter(|(_, l)| *l == needle)
        .map(|(i, _)| i)
        .collect()
}

fn index_of_uri(text: &str, uri: &str) -> usize {
    line_index(text, uri)[0]
}

#[test]
fn key_before_the_first_segment_renders_once_before_it() {
    let input =
        format!("{HEADER}{KEY_A}\n#EXTINF:4.0,\ns0.ts\n#EXTINF:4.0,\ns1.ts\n#EXT-X-ENDLIST\n");
    let (_, text) = round_trip(&input);
    let at = line_index(&text, KEY_A);
    assert_eq!(at.len(), 1, "{text}");
    assert!(at[0] < index_of_uri(&text, "s0.ts"), "{text}");
}

#[test]
fn key_change_mid_playlist_renders_each_key_once_in_place() {
    let input = playlist(&[
        (&[KEY_A], "s0.ts"),
        (&[], "s1.ts"),
        (&[KEY_B], "s2.ts"),
        (&[], "s3.ts"),
    ]);
    let (_, text) = round_trip(&input);
    let a = line_index(&text, KEY_A);
    let b = line_index(&text, KEY_B);
    assert_eq!((a.len(), b.len()), (1, 1), "{text}");
    assert!(a[0] < index_of_uri(&text, "s0.ts"), "{text}");
    assert!(
        index_of_uri(&text, "s1.ts") < b[0] && b[0] < index_of_uri(&text, "s2.ts"),
        "{text}"
    );
}

#[test]
fn method_none_after_a_keyed_run_renders_once_in_place() {
    let input = playlist(&[
        (&[KEY_A], "s0.ts"),
        (&[], "s1.ts"),
        (&[KEY_NONE], "s2.ts"),
        (&[], "s3.ts"),
    ]);
    let (_, text) = round_trip(&input);
    let none = line_index(&text, KEY_NONE);
    assert_eq!(line_index(&text, KEY_A).len(), 1, "{text}");
    assert_eq!(none.len(), 1, "{text}");
    assert!(
        index_of_uri(&text, "s1.ts") < none[0] && none[0] < index_of_uri(&text, "s2.ts"),
        "{text}"
    );
}

#[test]
fn a_hand_built_segment_with_no_tags_renders_and_reads_back_equal() {
    let segment = MediaSegment {
        uri: "s0.ts".into(),
        duration: DecimalSeconds::new(4.0).expect("valid"),
        ..MediaSegment::default()
    };
    let mut hand = MediaPlaylist {
        target_duration: 4,
        segments: vec![segment.clone(), segment],
        endlist: true,
        ..MediaPlaylist::default()
    };
    hand.version = hand.computed_version().unwrap_or(1);
    let record = hand
        .render_segment(0)
        .expect("a segment without tags renders");
    assert_eq!(record, "#EXTINF:4,\ns0.ts\n");
    let text = hand.to_m3u8().expect("renders");
    let back = MediaPlaylist::parse(&text, &crate::support::limits()).expect("re-parses");
    assert_eq!(back.segments, hand.segments);
}

fn corpus() -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let mut roots = vec![test_fixtures::path("hls")];
    if let Some(private) = test_fixtures::require("hls", "render_roundtrip") {
        roots.push(private);
    }
    let mut stack = roots;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "m3u8") {
                found.push(path);
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

#[test]
fn every_committed_playlist_the_parser_accepts_round_trips_to_an_equal_model() {
    let mut checked = 0;
    for path in corpus() {
        let Ok(input) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(first) = MediaPlaylist::parse(&input, &crate::support::limits()) else {
            continue;
        };
        let first = normalised(first);
        let text = first
            .to_m3u8()
            .unwrap_or_else(|e| panic!("{}: render: {e}", path.display()));
        let second = normalised(
            MediaPlaylist::parse(&text, &crate::support::limits())
                .unwrap_or_else(|e| panic!("{}: re-parse: {e}", path.display())),
        );
        assert_eq!(first, second, "{}", path.display());
        checked += 1;
    }
    assert!(checked > 0, "no playlist in the corpus parsed as media");
}

fn count(text: &str, prefix: &str) -> usize {
    text.lines().filter(|l| l.starts_with(prefix)).count()
}

fn assert_once_and_equal(body: &str, prefixes: &[&str]) -> String {
    let input = format!("{HEADER}{body}#EXT-X-ENDLIST\n");
    let (_, text) = round_trip(&input);
    for prefix in prefixes {
        assert_eq!(
            count(&text, prefix),
            count(&input, prefix),
            "{prefix} count changed:\n{text}"
        );
    }
    text
}

#[test]
fn program_date_time_with_an_offset_and_fractions_renders_once() {
    let text = assert_once_and_equal(
        "#EXT-X-PROGRAM-DATE-TIME:2010-02-19T14:54:23.0310+08:00\n#EXTINF:4.0,\ns0.ts\n#EXTINF:4.0,\ns1.ts\n",
        &["#EXT-X-PROGRAM-DATE-TIME"],
    );
    assert_eq!(count(&text, "#EXT-X-PROGRAM-DATE-TIME"), 1);
}

#[test]
fn map_with_reordered_attributes_and_a_repeat_renders_once() {
    let text = assert_once_and_equal(
        "#EXT-X-MAP:BYTERANGE=\"720@0\",URI=\"init.mp4\"\n#EXTINF:4.0,\ns0.m4s\n#EXT-X-MAP:URI=\"init.mp4\",BYTERANGE=\"720@0\"\n#EXTINF:4.0,\ns1.m4s\n",
        &[],
    );
    assert_eq!(count(&text, "#EXT-X-MAP"), 1, "{text}");
}

#[test]
fn bitrate_gap_discontinuity_and_byterange_render_once() {
    assert_once_and_equal(
        "#EXT-X-BITRATE:1500\n#EXTINF:4.0,\ns0.ts\n#EXT-X-DISCONTINUITY\n#EXT-X-GAP\n#EXTINF:4.0,\ns1.ts\n#EXT-X-BYTERANGE:100\n#EXTINF:4.0,\ns2.ts\n#EXT-X-BYTERANGE:100@500\n#EXTINF:4.0,\ns2.ts\n",
        &[
            "#EXT-X-BITRATE",
            "#EXT-X-GAP",
            "#EXT-X-DISCONTINUITY",
            "#EXT-X-BYTERANGE",
        ],
    );
}

#[test]
fn daterange_with_reordered_attributes_and_lowercase_hex_renders_once() {
    assert_once_and_equal(
        "#EXT-X-DATERANGE:START-DATE=\"2024-01-01T00:00:00Z\",ID=\"a\",X-FOO=0xabcd,SCTE35-OUT=0xFC30\n#EXTINF:4.0,\ns0.ts\n",
        &["#EXT-X-DATERANGE"],
    );
}

#[test]
fn custom_and_unknown_tags_render_once_in_place() {
    assert_once_and_equal(
        "#EXT-X-CUE-OUT:DURATION=30\n#EXTINF:4.0,\ns0.ts\n#EXT-X-CUE-IN\n#EXTINF:4.0,\ns1.ts\n",
        &["#EXT-X-CUE"],
    );
}

#[test]
fn low_latency_parts_with_extra_attributes_render_once() {
    let body = "#EXT-X-PART-INF:PART-TARGET=1.0\n#EXT-X-SERVER-CONTROL:PART-HOLD-BACK=3.0\n#EXT-X-PART:DURATION=1.0,URI=\"p0.m4s\",INDEPENDENT=YES\n#EXT-X-PART:URI=\"p1.m4s\",DURATION=1.0\n#EXTINF:2.0,\ns0.m4s\n";
    let input = format!("{HEADER}{body}");
    let first =
        normalised(MediaPlaylist::parse(&input, &crate::support::limits()).expect("parses"));
    let text = first.to_m3u8().expect("renders");
    let second =
        normalised(MediaPlaylist::parse(&text, &crate::support::limits()).expect("re-parses"));
    assert_eq!(first, second, "{text}");
    assert_eq!(count(&text, "#EXT-X-PART:"), 2, "{text}");
}

#[test]
fn a_hand_built_program_date_time_in_pre_tags_renders_once() {
    let pdt = broadcast_hls::ProgramDateTime::parse("2024-01-01T00:00:00Z").expect("valid");
    let line = format!("#EXT-X-PROGRAM-DATE-TIME:{pdt}");
    let segment = MediaSegment {
        uri: "s0.ts".into(),
        duration: DecimalSeconds::new(4.0).expect("valid"),
        program_date_time: Some(pdt),
        pre_tags: vec![line.clone()],
        ..MediaSegment::default()
    };
    let playlist = MediaPlaylist {
        target_duration: 4,
        segments: vec![segment],
        ..MediaPlaylist::default()
    };
    let record = playlist.render_segment(0).expect("renders");
    assert_eq!(record.matches(&line).count(), 1, "{record}");
}
