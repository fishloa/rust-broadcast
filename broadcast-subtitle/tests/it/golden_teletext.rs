//! Event goldens on real teletext captures.
//!
//! **TSDuck `test-012.ts`** (private, `tsduck("input/test-012.ts")`): the PMT
//! lists page 889 (magazine 8, teletext_type 0x02). Its nine pages are the
//! nine cues of TSDuck's own `tsp -P teletext --pid 0x42C --page 889` SRT
//! output (`reference/test-012/test-012.tsp344.srt`, the independent oracle):
//! the text of each Show, row for row, is the oracle's cue text (its two
//! display lines joined by one space), in the oracle's order and with its
//! start times ascending.
//!
//! **Hot Bird** (private, `ts/hotbird-mhp-si.ts`): PID 0x6F3 carries page 770
//! (magazine 7, page 0x70), PID 0x653 carries page 774 (magazine 7, page
//! 0x74). Both pages are pinned: every completed transmission is one Show,
//! with the rows, spans and colours. Both have the same cause: the capture is
//! 6 s long. PID 0x6F3 carries ONLY the page-770 subtitle page (re-transmitted
//! once per PES, 1473 transmissions, the carrier's "not a subtitled
//! programme" notice). PID 0x653 is an MHP teletext carousel carrying
//! hundreds of pages per rotation; its subtitle pages 0x74-0x77 are published
//! once per rotation (5.9 s), so page 774 completes 8 times in the capture
//! (the `tsp -P teletext --page 774` rotation count, not a decoder shortfall:
//! every completion yields a Show with the Italian subtitle-page directory).

use broadcast_subtitle::{
    Item, Span, SubtitleDecoder, SubtitleEvent, SubtitleLimits, SubtitleSource,
};

use super::capture_support::{HOTBIRD, capture, pes_pts_and_payload, pes_units, teletext_pes};

fn limits() -> SubtitleLimits {
    SubtitleLimits::for_profile(broadcast_core::Profile::Device).with_max_pending_events(4096)
}

fn decode_pes(source: SubtitleSource, pes: &[(u64, Vec<u8>)]) -> (Vec<SubtitleEvent>, usize) {
    let mut decoder = SubtitleDecoder::new(source, &limits());
    let mut events = Vec::new();
    let mut damage = 0;
    for (pts, payload) in pes {
        decoder.push_pes(*pts, payload).expect("push accepted");
        while let Some(event) = decoder.poll() {
            events.push(event);
        }
        damage += decoder.take_damage().len();
    }
    decoder.finish().expect("drained before finish");
    while let Some(event) = decoder.poll() {
        events.push(event);
    }
    (events, damage)
}

/// One span as `(start column, width, foreground, background, double
/// height, text)`.
type SpanPrint = (u8, usize, &'static str, &'static str, bool, String);

fn row_print(row: &Item) -> (u8, bool, Vec<SpanPrint>) {
    let Item::TextRow {
        row,
        double_height,
        spans,
    } = row
    else {
        panic!("expected TextRow, got {row:?}");
    };
    let spans = spans
        .iter()
        .map(|span: &Span| {
            let text: String = span
                .cells()
                .iter()
                .map(|cell| match *cell {
                    dvb_vbi::teletext::StyledCell::Char(c) => c,
                    _ => ' ',
                })
                .collect();
            (
                span.start_col(),
                span.width(),
                span.style().foreground.name(),
                span.style().background.name(),
                span.style().double_height,
                text.trim_end().to_string(),
            )
        })
        .collect();
    (*row, *double_height, spans)
}

const PAGE_770: (u16, u8, u8) = (0x06F3, 7, 0x70);
const PAGE_774: (u16, u8, u8) = (0x0653, 7, 0x74);

#[test]
fn hotbird_page_770_events() {
    let Some(ts) = capture(HOTBIRD) else {
        eprintln!("SKIP hotbird_page_770_events: private fixture {HOTBIRD} not available");
        return;
    };
    let (pid, magazine, page) = PAGE_770;
    let (events, damage) = decode_pes(
        SubtitleSource::Teletext { magazine, page },
        &teletext_pes(ts, pid),
    );
    assert_eq!(damage, 0, "page 770: damage");
    // One Show per completed transmission: the page is re-transmitted once
    // per PES and the next transmission's header completes the previous one,
    // so every PES after the first completes a page.
    assert_eq!(events.len(), 1473, "page 770: events");
    assert!(
        events
            .iter()
            .all(|e| matches!(e, SubtitleEvent::Show { timeout: None, .. })),
        "page 770: every event is a Show with no timeout"
    );
    let mut first = None;
    let mut last_pts = 0;
    for event in &events {
        let SubtitleEvent::Show {
            pts,
            display,
            items,
            ..
        } = event
        else {
            unreachable!("checked above");
        };
        assert_eq!((display.width, display.height), (720, 576));
        assert_eq!(items.len(), 1, "page 770 has one displayed row");
        let row = row_print(&items[0]);
        if first.is_none() {
            first = Some(row);
        }
        last_pts = *pts;
    }
    // Every transmission carries the same page: the carrier's "not a
    // subtitled programme" notice, white then yellow in the boxed row.
    assert_eq!(
        first,
        Some((
            22,
            false,
            vec![
                (6, 1, "White", "Black", false, String::new()),
                (
                    7,
                    27,
                    "Yellow",
                    "Black",
                    false,
                    "programma non sottotitolato".to_string()
                ),
            ]
        )),
        "page 770 row 22"
    );
    assert_eq!(
        (events[0].pts(), last_pts),
        (5_999_733_868, 6_005_252_668),
        "page 770 Show PTS range"
    );
}

#[test]
fn hotbird_page_774_events() {
    let Some(ts) = capture(HOTBIRD) else {
        eprintln!("SKIP hotbird_page_774_events: private fixture {HOTBIRD} not available");
        return;
    };
    let (pid, magazine, page) = PAGE_774;
    let (events, damage) = decode_pes(
        SubtitleSource::Teletext { magazine, page },
        &teletext_pes(ts, pid),
    );
    assert_eq!(damage, 0, "page 774: damage");
    assert_eq!(
        events.len(),
        8,
        "page 774: events (one per carousel rotation)"
    );
    let expected_pts: [u64; 8] = [
        3_603_637_097,
        3_604_328_297,
        3_605_023_097,
        3_605_750_297,
        3_606_437_897,
        3_607_121_897,
        3_607_816_697,
        3_608_511_497,
    ];
    for (event, pts) in events.iter().zip(expected_pts) {
        let SubtitleEvent::Show {
            pts: got,
            timeout: None,
            display,
            items,
        } = event
        else {
            panic!("page 774: expected Show with no timeout, got {event:?}");
        };
        assert_eq!(*got, pts, "page 774 Show PTS");
        assert_eq!((display.width, display.height), (720, 576));
        let rows: Vec<_> = items.iter().map(row_print).collect();
        assert_eq!(
            rows,
            vec![
                (
                    21,
                    false,
                    vec![
                        (6, 1, "White", "Black", false, String::new()),
                        (
                            7,
                            25,
                            "Yellow",
                            "Black",
                            false,
                            "I programmi sottotitolati".to_string()
                        ),
                    ]
                ),
                (
                    22,
                    false,
                    vec![(
                        6,
                        26,
                        "White",
                        "Black",
                        false,
                        " sono visibili alle pagine".to_string()
                    )]
                ),
                (
                    23,
                    false,
                    vec![
                        (2, 1, "White", "Black", false, String::new()),
                        (
                            3,
                            35,
                            "Yellow",
                            "Black",
                            false,
                            "777 C5 - 776 I1 - 775 R4 - 774 IRIS".to_string()
                        ),
                    ]
                ),
            ],
            "page 774 rows at pts {pts}"
        );
    }
}

/// One cue of TSDuck's oracle SRT (`reference/test-012/test-012.tsp344.srt`):
/// the two display lines joined by a space (each teletext row is one line of
/// the oracle's two-line cue) and the SRT start time in milliseconds.
const TSP344_ORACLE: [(&str, u64); 9] = [
    (
        "Un train met dix secondes pour dépasser un point donné.",
        2_480,
    ),
    (
        "Comme la dame a vu le crime par les derniers wagons,",
        7_640,
    ),
    (
        "on peut supposer que le corps est tombé pendant le passage du train.",
        10_800,
    ),
    ("Donc, le train hurlait à la fenêtre du vieil homme", 15_960),
    ("dix bonnes secondes avant que le corps ne tombe.", 20_120),
    (
        "Le vieillard qui a entendu tomber le corps une seconde après le cri,",
        23_480,
    ),
    (
        "aurait donc entendu le garçon alors que le train passait !",
        28_680,
    ),
    ("Il ne peut pas l'avoir entendu ! - Mais si.", 32_720),
    ("- Vous croyez ? - Il hurlait à pleins poumons.", 35_560),
];

/// The TSDuck `test-012.ts` teletext PID (PMT teletext descriptor, page 889).
const TELETEXT_PID_TEST012: u16 = 0x42C;

#[test]
fn tsduck_test012_page_889_matches_the_reference_srt() {
    let Some(path) = test_fixtures::tsduck("input/test-012.ts", "broadcast-subtitle") else {
        eprintln!("SKIP tsduck_test012: private TSDuck fixture input/test-012.ts not available");
        return;
    };
    let ts = std::fs::read(&path).expect("read test-012.ts");
    let pes: Vec<(u64, Vec<u8>)> = pes_units(&ts, TELETEXT_PID_TEST012)
        .iter()
        .filter_map(|unit| pes_pts_and_payload(unit))
        .map(|(pts, payload)| (pts, payload.to_vec()))
        .collect();
    let (events, damage) = decode_pes(
        SubtitleSource::Teletext {
            magazine: 8,
            page: 0x89,
        },
        &pes,
    );
    assert_eq!(damage, 0, "test-012: damage");
    assert_eq!(events.len(), 18, "test-012 page 889: events");
    let shows: Vec<&SubtitleEvent> = events
        .iter()
        .filter(|e| matches!(e, SubtitleEvent::Show { .. }))
        .collect();
    assert_eq!(shows.len(), 9, "test-012 page 889: Shows");
    let clears: Vec<u64> = events
        .iter()
        .filter_map(|e| match e {
            SubtitleEvent::Clear { pts } => Some(*pts),
            _ => None,
        })
        .collect();
    assert_eq!(clears.len(), 9, "one Clear before each Show");
    // Each Show is the n-th Show's page completing (the terminator header) a
    // Clear-to-Show distance that is one of the capture's PES-grid steps:
    // 120 ms, 200 ms, 240 ms or 280 ms. All nine are pinned.
    const CLEAR_TO_SHOW: [u64; 9] = [
        21_600, 18_000, 18_000, 21_600, 10_800, 10_800, 25_200, 25_200, 10_800,
    ];
    for ((clear, show), expected) in clears.iter().zip(&shows).zip(CLEAR_TO_SHOW) {
        assert_eq!(
            show.pts() - clear,
            expected,
            "Clear-to-Show distance at {:?}",
            show.pts()
        );
    }
    // Start times ascending, and the Clear that opens each page precedes its
    // Show by the same teletext transmission cycle.
    for pair in shows.windows(2) {
        assert!(pair[0].pts() < pair[1].pts(), "Shows in PTS order");
    }
    let mut last_start = 0;
    for (show, (oracle_text, start_ms)) in shows
        .iter()
        .zip(TSP344_ORACLE.iter().map(|(t, ms)| (*t, *ms)))
    {
        assert!(start_ms > last_start, "oracle start times ascend");
        last_start = start_ms;
        let SubtitleEvent::Show {
            timeout: None,
            display,
            items,
            ..
        } = *show
        else {
            unreachable!();
        };
        assert_eq!((display.width, display.height), (720, 576));
        // The Clear opens the display and the Show is the terminator header
        // that completes it, so the Show follows the Clear (on the capture's
        // 40 ms PES grid) within one teletext transmission cycle.
        let rows: Vec<_> = items.iter().map(row_print).collect();
        assert_eq!(rows.len(), 2, "the cue's two lines");
        // Both lines are double height, yellow on black (EN 300 706 §12.2
        // Table 26: 0/3 alpha yellow, 0/D double height), each one span.
        for (row, double_height, spans) in &rows {
            assert!(*row == 20 || *row == 22, "row {row}");
            assert!(*double_height, "double height on row {row}");
            assert_eq!(spans.len(), 1, "one styled span per line");
            let (_, _, fg, bg, _, _) = &spans[0];
            assert_eq!((*fg, *bg), ("Yellow", "Black"));
        }
        let line1 = &rows[0].2[0].5;
        let line2 = &rows[1].2[0].5;
        let joined = format!("{line1} {line2}");
        assert_eq!(joined, oracle_text, "cue text equals TSDuck's SRT");
    }
}
