//! The cue surface caption-convert now owns, exercised through its public API:
//! a cue list rendered from `cue_block` into a standalone document, an HLS
//! segment, and SRT, with the shared timestamp grammar in both directions.
use caption_convert::{
    Cue, format_timestamp_with, hms_ms, parse_timestamp, unescape_payload, write_document,
    write_segment, write_srt,
};

use timed_metadata::MediaTime;
fn cue(start: u64, end: u64, text: &str) -> Cue {
    Cue {
        start: MediaTime::from_90khz_ticks(start),
        end: MediaTime::from_90khz_ticks(end),
        text: text.to_string(),
    }
}

#[test]
fn one_cue_renders_the_same_instant_in_every_output() {
    let cues = [cue(90_000, 180_000, "Hello & <world>")];
    let document = write_document(&cues);
    assert!(document.starts_with("WEBVTT\n\n"));
    assert!(document.contains("00:00:01.000 --> 00:00:02.000\nHello &amp; &lt;world&gt;\n"));

    let srt = write_srt(&cues);
    assert!(srt.starts_with("1\n00:00:01,000 --> 00:00:02,000\n"));
    assert!(
        srt.contains("Hello & <world>"),
        "SRT payload is unescaped: {srt}"
    );

    let segment = write_segment(&cues, MediaTime::from_90khz_ticks(45_000));
    assert!(segment.contains("X-TIMESTAMP-MAP=LOCAL:00:00:00.000,MPEGTS:45000"));
    assert!(
        segment.contains("00:00:00.500 --> 00:00:01.500"),
        "cue times are segment-local: {segment}"
    );
}

#[test]
fn the_timestamp_grammar_round_trips_in_both_separators() {
    for ticks in [0u64, 90, 90_000, 3_600 * 90_000 + 123 * 90] {
        for separators in ['.', ','] {
            let text = format_timestamp_with(MediaTime::from_90khz_ticks(ticks), separators);
            assert_eq!(
                parse_timestamp(&text, separators),
                Ok(MediaTime::from_90khz_ticks(ticks))
            );
            assert_eq!(
                hms_ms(MediaTime::from_90khz_ticks(ticks)).3,
                (ticks / 90) % 1_000
            );
        }
    }
}

#[test]
fn unescaping_is_the_inverse_of_the_escaping_the_writer_emits() {
    let text = "a < b & c > d";
    let written = write_document(&[cue(0, 90_000, text)]);
    let payload = written.lines().nth(3).expect("the payload line");
    assert_eq!(payload, "a &lt; b &amp; c &gt; d");
    assert_eq!(unescape_payload(payload), text);
}
