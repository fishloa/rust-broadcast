//! The T-STD numbers and the TR 101 290 mapping, checked against the
//! transcribed source documents read at runtime from the private tier.

use core::time::Duration;

use dvb_conformance::Indicator;
use dvb_conformance::tstd_model::{
    BS_ADTS_STEREO_SIZE, BS_ADTS_SURROUND_SIZE, BS_DVB_AC3_SIZE, BS_DVB_DTS_SIZE, Buffer, Event,
    Unmodelled,
};
use mpeg_ts::pid::Pid;

const TS_101_154: &str = "dvb/dvb-conformance/ts_101_154_4_1_6_11_audio_buffers.md";
const TABLE_5_0C: &str = "dvb/dvb-si/text/tr_101_290/5_0c-mpeg-2-ts-parameters-of-3rd-priority-third-priority-application-dependant-monitoring.md";
const WHO: &str = "tstd_spec";

/// The bullet of TS 101 154 §4.1.6.11 that names `audio`: whether it is a
/// recommendation, and its byte values ("5 696 bytes" -> 5696).
fn bsn_bullet(text: &str, audio: &str) -> (bool, Vec<u64>) {
    let line = text
        .lines()
        .find(|line| {
            line.to_lowercase().contains(&format!(
                "for {} audio in a dvb system",
                audio.to_lowercase()
            ))
        })
        .unwrap_or_else(|| panic!("no §4.1.6.11 bullet for {audio}"));
    let mut values = Vec::new();
    let mut rest = line;
    while let Some(end) = rest.find(" bytes") {
        let digits: String = rest[..end]
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_digit() || *c == ' ')
            .collect::<String>()
            .chars()
            .rev()
            .filter(char::is_ascii_digit)
            .collect();
        values.push(
            digits
                .parse()
                .unwrap_or_else(|_| panic!("number in {line}")),
        );
        rest = &rest[end + " bytes".len()..];
    }
    (line.contains("It is recommended that"), values)
}

/// The doc comment directly above `name` in `src/tstd_model.rs`.
fn doc_of(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/tstd_model.rs");
    let source = std::fs::read_to_string(path).expect("read tstd_model.rs");
    let lines: Vec<&str> = source.lines().collect();
    let at = lines
        .iter()
        .position(|line| line.contains(&format!("pub const {name}:")))
        .unwrap_or_else(|| panic!("{name} not in tstd_model.rs"));
    lines[..at]
        .iter()
        .rev()
        .take_while(|line| line.trim_start().starts_with("///"))
        .copied()
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn dvb_audio_buffer_sizes_are_ts_101_154_recommendations() {
    let Some(text) = test_fixtures::spec_string(TS_101_154, WHO) else {
        return;
    };
    assert!(text.contains("4.1.6.11 STD audio buffer size"));
    for (audio, constant, name) in [
        ("AC-3 and Enhanced AC-3", BS_DVB_AC3_SIZE, "BS_DVB_AC3_SIZE"),
        ("DTS", BS_DVB_DTS_SIZE, "BS_DVB_DTS_SIZE"),
    ] {
        let (recommended, values) = bsn_bullet(&text, audio);
        assert_eq!(values, vec![constant], "{audio}: {name}");
        assert!(
            recommended,
            "{audio}: the clause recommends, it does not require"
        );
        assert!(
            doc_of(name).contains("recommend"),
            "{name} must say the value is a recommendation: {}",
            doc_of(name)
        );
    }
    let (_, aac) = bsn_bullet(&text, "MPEG-4 AAC, MPEG-4 HE AAC and MPEG-4 HE AAC v2");
    assert_eq!(aac, vec![BS_ADTS_STEREO_SIZE, BS_ADTS_SURROUND_SIZE]);
}

/// The Table 5.0c row of indicator `number`: (name cell, definition cell).
fn row<'a>(table: &'a str, number: &str) -> Option<(&'a str, &'a str)> {
    table.lines().find_map(|line| {
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        (cells.len() > 3 && cells[1] == number).then(|| (cells[2], cells[3]))
    })
}

fn findings() -> Vec<(Event, Option<&'static str>)> {
    let pid = Pid::from_const(0x0100);
    let at = Duration::ZERO;
    let overflow = |buffer| Event::Overflow {
        buffer,
        pid,
        occupancy: 1,
        capacity: 0,
        at,
    };
    let underflow = |buffer| Event::Underflow {
        buffer,
        pid,
        missing: 1,
        at,
    };
    vec![
        (
            overflow(Buffer::Mbn),
            Some("overflow of multiplexing buffer (MBn)"),
        ),
        (
            overflow(Buffer::Ebn),
            Some("overflow of elementary stream buffer (EBn)"),
        ),
        (
            overflow(Buffer::Bn),
            Some("overflow or underflow of main buffer (Bn)"),
        ),
        (
            overflow(Buffer::Bsys),
            Some("overflow of PSI input buffer (Bsys)"),
        ),
        (
            underflow(Buffer::Ebn),
            Some("if the leak method is used: underflow of elementary stream buffer (EBn)"),
        ),
        (
            underflow(Buffer::Bn),
            Some("overflow or underflow of main buffer (Bn)"),
        ),
        (
            Event::NotEmptied { pid, at },
            Some(
                "if the leak method is used multiplexing buffer (MBn) not empty at least once per second",
            ),
        ),
        (
            Event::DataDelay {
                buffer: Buffer::Ebn,
                pid,
                delay: Duration::from_secs(2),
                limit: Duration::from_secs(1),
                at,
            },
            Some("Delay of data (except still picture video data) through the TSTD buffers"),
        ),
        (
            Event::HoldLimit {
                pid,
                packets: 1,
                timed: true,
            },
            None,
        ),
        (
            Event::Unmodelled {
                pid,
                buffer: Buffer::Ebn,
                reason: Unmodelled::MissingBufferSize,
            },
            None,
        ),
    ]
}

#[test]
fn tstd_findings_map_to_the_table_5_0c_rows_that_define_them() {
    let Some(table) = test_fixtures::spec_string(TABLE_5_0C, WHO) else {
        return;
    };
    assert!(table.contains("| 3.3 |"), "Table 5.0c rows expected");
    for (finding, definition) in findings() {
        let indicator = Indicator::for_tstd(&finding);
        let Some(definition) = definition else {
            assert_eq!(indicator, None, "{finding:?} has no Table 5.0c row");
            continue;
        };
        let indicator = indicator.unwrap_or_else(|| panic!("{finding:?} must map"));
        let clause = indicator.clause();
        let number = clause
            .strip_prefix("TR 101 290 v1.4.1 Table 5.0c indicator ")
            .unwrap_or_else(|| panic!("{finding:?} maps outside Table 5.0c: {clause}"));
        let (name, text) =
            row(&table, number).unwrap_or_else(|| panic!("Table 5.0c has no row {number}"));
        assert_eq!(
            name.trim_matches('`'),
            indicator.name(),
            "{finding:?}: row {number} name"
        );
        assert!(
            text.contains(definition),
            "{finding:?}: row {number} must define it as `{definition}`: {text}"
        );
    }
}
