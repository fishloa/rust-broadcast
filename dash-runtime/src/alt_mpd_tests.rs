//! The ISO/IEC 23009-1:2026 5.16.2 processing model of Alternative MPD
//! events, rule by rule, on the ISO Annex G examples (G23 preroll replace,
//! G29-1 replace with `RequestParam`), livesim2's ReplacePresentation MPD and
//! hand-built Insertion events (no public MPD carries one, 5.16.3).

use std::time::Duration;

use super::{AltEvent, AltKind, AltScheduler, AltStep, LiveWindow};
use crate::mpd::urls::alternative_mpd_request_params;
use broadcast_core::ParseWith;
use broadcast_dash::{EventStatus, Mpd};

fn s(secs: u64) -> Duration {
    Duration::from_secs(secs)
}

fn ms(millis: u64) -> Duration {
    Duration::from_millis(millis)
}

fn parse(bytes: &[u8]) -> Mpd {
    Mpd::parse_with(
        bytes,
        &broadcast_dash::limits::Limits::for_profile(broadcast_core::Profile::Server),
    )
    .expect("parse")
}

fn events(mpd: &Mpd, period_end: Option<Duration>) -> Vec<AltEvent> {
    mpd.periods[0]
        .event_streams
        .iter()
        .flat_map(|es| {
            es.events
                .iter()
                .filter_map(|e| AltEvent::from_mpd(es, e, period_end))
        })
        .collect::<Result<_, _>>()
        .expect("alternative MPD events")
}

/// Hand-built from 5.16.3 Table 59/60 and Table 63: an Insertion event at
/// 10 s, active 5 s, alternative presentation at most 15 s.
fn insert_mpd(extra: &str) -> Mpd {
    parse(format!(
        "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" minBufferTime=\"PT1S\" mediaPresentationDuration=\"PT60S\"><Period id=\"0\" duration=\"PT60S\"><EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:insert:2025\" timescale=\"1000\"><Event presentationTime=\"10000\" duration=\"5000\" id=\"7\"><InsertPresentation uri=\"https://ads.example/a.mpd\" maxDuration=\"15000\" {extra}/></Event></EventStream></Period></MPD>"
    ).as_bytes())
}

fn replace_mpd(attrs: &str) -> Mpd {
    parse(format!(
        "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" minBufferTime=\"PT1S\" mediaPresentationDuration=\"PT120S\"><Period id=\"0\"><EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:replace:2025\" timescale=\"1000\"><Event presentationTime=\"42000\" duration=\"15000\" id=\"42\"><ReplacePresentation uri=\"ad.mpd\" {attrs}/></Event></EventStream></Period></MPD>"
    ).as_bytes())
}

fn scheduler(ev: AltEvent, php: Duration, apd: Option<Duration>) -> AltScheduler {
    let id = ev.id;
    let mut sch = AltScheduler::default();
    sch.on_receive(ev, None, php);
    sch.on_resolved(id, apd);
    sch
}

fn execute(step: Option<AltStep>) -> (Duration, Option<Duration>) {
    match step {
        Some(AltStep::Execute {
            start_offset,
            duration,
            ..
        }) => (start_offset, duration),
        other => panic!("expected Execute, got {other:?}"),
    }
}

fn resume(step: Option<AltStep>) -> Duration {
    match step {
        Some(AltStep::Resume { at, .. }) => at,
        other => panic!("expected Resume, got {other:?}"),
    }
}

#[test]
fn iso_g29_1_reads_prt_eap_ert_and_attributes() {
    let Some(bytes) =
        test_fixtures::require_bytes("dash/iso-23009-1-ed6-examples/example_G29-1.mpd", "g29_1")
    else {
        return;
    };
    let ev = &events(&parse(&bytes), None)[0];
    assert_eq!(ev.kind, AltKind::Replace);
    assert_eq!(ev.prt, s(42));
    assert_eq!(ev.eap, Some(s(57)));
    assert_eq!(ev.ert, ms(37_800));
    assert_eq!(ev.apd_max, Some(s(15)));
    assert!(ev.clip && ev.execute_once);
    assert_eq!(ev.no_jump, 2);
}

/// G.29.1: the event executes at PRT (42 s) and the main presentation
/// resumes at 57 s.
#[test]
fn iso_g29_1_on_time_execution_resumes_at_57_s() {
    let Some(bytes) =
        test_fixtures::require_bytes("dash/iso-23009-1-ed6-examples/example_G29-1.mpd", "g29_1")
    else {
        return;
    };
    let ev = events(&parse(&bytes), None).remove(0);
    let mut sch = scheduler(ev, s(0), Some(s(15)));
    assert!(sch.on_playhead(s(41)).is_none());
    assert_eq!(
        execute(sch.on_playhead(s(42))),
        (Duration::ZERO, Some(s(15)))
    );
    assert_eq!(resume(sch.on_alt_ended(s(15), None)), s(57));
    assert_eq!(sch.execution_count(42), Some(1));
}

/// Table 62 `@returnOffset` (absent: RT = PRTA + APDA, its NOTE 1), the
/// 5.16.4 introduction and G.29.1 agree: a late join at 50 s plays 7 s and
/// resumes at 57 s. Table 57's clip line (`PRT + APDA`) is the outlier.
#[test]
fn iso_g29_1_late_join_resumes_at_prta_plus_apda() {
    let Some(bytes) =
        test_fixtures::require_bytes("dash/iso-23009-1-ed6-examples/example_G29-1.mpd", "g29_1")
    else {
        return;
    };
    let ev = events(&parse(&bytes), None).remove(0);
    let mut sch = scheduler(ev, s(50), Some(s(15)));
    assert_eq!(
        execute(sch.on_playhead(s(50))),
        (Duration::ZERO, Some(s(7)))
    );
    assert_eq!(resume(sch.on_alt_ended(s(7), None)), s(57));
}

fn two_events(outer: &str, inner: &str) -> Mpd {
    parse(format!(
        "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" minBufferTime=\"PT1S\" mediaPresentationDuration=\"PT900S\"><Period id=\"0\"><EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:replace:2025\"><Event presentationTime=\"0\" duration=\"600\" id=\"1\"><ReplacePresentation uri=\"a.mpd\" {outer}/></Event><Event presentationTime=\"100\" duration=\"30\" id=\"2\"><ReplacePresentation uri=\"b.mpd\" {inner}/></Event></EventStream></Period></MPD>"
    ).as_bytes())
}

fn loaded(mpd: &Mpd, resolve: bool) -> AltScheduler {
    let mut sch = AltScheduler::default();
    for ev in events(mpd, None) {
        let id = ev.id;
        sch.on_receive(ev, None, s(0));
        if resolve {
            sch.on_resolved(id, Some(s(10)));
        }
    }
    sch
}

/// 5.16.2.2.1: an event executes when the playhead enters its active
/// interval; returning into it is not an entry, also around a nested event.
#[test]
fn a_return_into_an_outer_event_does_not_execute_it_again() {
    let mpd = two_events("maxDuration=\"10\" clip=\"false\"", "maxDuration=\"10\"");
    let mut sch = loaded(&mpd, true);
    assert_eq!(execute(sch.on_playhead(s(0))).1, Some(s(10)));
    assert_eq!(resume(sch.on_alt_ended(s(10), None)), s(10));
    assert!(sch.on_playhead(s(50)).is_none());
    sch.on_resolved(2, Some(s(10)));
    assert!(matches!(
        sch.on_playhead(s(100)),
        Some(AltStep::Execute { id: 2, .. })
    ));
    assert_eq!(resume(sch.on_alt_ended(s(10), None)), s(110));
    sch.on_resolved(1, Some(s(10)));
    assert!(
        sch.on_playhead(s(130)).is_none(),
        "the outer event is not re-entered"
    );
    assert!(sch.on_playhead(s(600)).is_none());
    sch.on_seek_start(s(600));
    assert!(
        matches!(sch.on_seek_end(s(0)), Some(AltStep::Execute { id: 1, .. })),
        "a seek is an entry"
    );
}

/// 5.16.2.2.7: a forward seek over a no-jump event that was never resolved
/// still executes it once its alternative MPD resolves.
#[test]
fn an_unresolved_no_jump_event_is_resolved_and_executed_after_a_seek() {
    let mpd = two_events("noJump=\"1\"", "noJump=\"1\"");
    let mut sch = loaded(&mpd, false);
    sch.on_seek_start(s(0));
    assert!(sch.on_seek_end(s(700)).is_none(), "nothing resolved yet");
    let due: Vec<u64> = sch
        .due_resolutions(s(700))
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(due, [1, 2]);
    sch.on_resolved(1, Some(s(5)));
    sch.on_resolved(2, Some(s(5)));
    assert!(matches!(
        sch.on_playhead(s(700)),
        Some(AltStep::Execute { id: 1, .. })
    ));
    resume(sch.on_alt_ended(s(5), None));
    assert!(
        matches!(
            sch.on_playhead(s(700)),
            Some(AltStep::Execute { id: 2, .. })
        ),
        "every skipped noJump=1 event runs, in order"
    );
}

#[test]
fn no_jump_2_runs_only_the_latest_skipped_event() {
    let mpd = two_events("noJump=\"2\"", "noJump=\"2\"");
    let mut sch = loaded(&mpd, true);
    sch.on_seek_start(s(0));
    assert!(matches!(
        sch.on_seek_end(s(700)),
        Some(AltStep::Execute { id: 2, .. })
    ));
    resume(sch.on_alt_ended(s(5), None));
    assert!(sch.on_playhead(s(700)).is_none());
}

/// A seek during an alternative presentation abandons it; later events of
/// the Period still execute.
#[test]
fn a_seek_during_an_alternative_presentation_does_not_stick() {
    let mpd = two_events("maxDuration=\"10\" clip=\"false\"", "maxDuration=\"10\"");
    let mut sch = loaded(&mpd, true);
    execute(sch.on_playhead(s(0)));
    sch.on_seek_start(s(5));
    assert!(
        sch.on_alt_ended(s(1), None).is_none(),
        "the seek abandoned it"
    );
    assert!(
        matches!(sch.on_seek_end(s(99)), Some(AltStep::Execute { id: 1, .. })),
        "landing inside event 1 is an entry"
    );
}

/// Annex I.4.2: G.29.1's `prta=$urn:mpeg:dash:state:execution-delta#42$`
/// tells the ad server how late the execution is.
#[test]
fn iso_g29_1_request_param_carries_the_execution_delta() {
    let Some(bytes) =
        test_fixtures::require_bytes("dash/iso-23009-1-ed6-examples/example_G29-1.mpd", "g29_1")
    else {
        return;
    };
    let mpd = parse(&bytes);
    let ev = events(&mpd, None).remove(0);
    let sch = scheduler(ev, s(50), Some(s(15)));
    let stream = &mpd.periods[0].event_streams[0];
    let at = ms(50_500);
    let state = |name: &str| sch.state(name, at);
    let params =
        alternative_mpd_request_params(&mpd, &mpd.periods[0], stream, None, &state).unwrap();
    assert!(params.includes("altmpd"));
    assert_eq!(params.query().as_deref(), Some("prta=8.5"));
    assert!(!params.includes("segment"));
    assert_eq!(
        sch.state("urn:mpeg:dash:state:execution-delta#42", s(30))
            .as_deref(),
        Some("0")
    );
    assert_eq!(
        sch.state("urn:mpeg:dash:state:execution-count#9", s(30))
            .as_deref(),
        Some("-1")
    );
    assert_eq!(sch.state("urn:mpeg:dash:state:video", s(30)), None);
}

/// livesim2 sgai_30:15: `useMPDUrlQuery` plus `$querypart$` keeps the MPD
/// URL's query after the delta.
#[test]
fn livesim2_request_param_keeps_the_mpd_query() {
    let Some(bytes) =
        test_fixtures::require_bytes("dash/alt-mpd/livesim2-sgai_30_15-replace.mpd", "livesim2")
    else {
        return;
    };
    let mpd = parse(&bytes);
    let ev = events(&mpd, None).remove(0);
    assert_eq!(
        (ev.prt, ev.eap, ev.ert),
        (s(30), Some(s(45)), Duration::ZERO)
    );
    let sch = scheduler(ev, s(0), Some(s(15)));
    let state = |name: &str| sch.state(name, s(31));
    let stream = &mpd.periods[0].event_streams[0];
    let params =
        alternative_mpd_request_params(&mpd, &mpd.periods[0], stream, Some("a=1"), &state).unwrap();
    assert_eq!(params.query().as_deref(), Some("prta=1&a=1"));
}

/// G23: a preroll active from 0 with `@clip` false: a join at 100 s plays
/// up to 15 s and resumes at `PRTA + APDA` (Table 57).
#[test]
fn iso_g23_preroll_with_clip_false_resumes_after_the_full_duration() {
    let Some(bytes) =
        test_fixtures::require_bytes("dash/iso-23009-1-ed6-examples/example_G23.mpd", "g23")
    else {
        return;
    };
    let ev = events(&parse(&bytes), None).remove(0);
    assert!(!ev.clip);
    let mut sch = scheduler(ev, s(100), Some(s(20)));
    assert_eq!(
        execute(sch.on_playhead(s(100))),
        (Duration::ZERO, Some(s(15)))
    );
    assert_eq!(resume(sch.on_alt_ended(s(15), None)), s(115));
}

#[test]
fn an_unresolved_event_is_not_executed() {
    let ev = events(&replace_mpd(""), None).remove(0);
    let mut sch = AltScheduler::default();
    sch.on_receive(ev, None, s(0));
    assert!(sch.on_playhead(s(42)).is_none());
}

#[test]
fn a_failed_resolution_drops_the_event_from_the_queue() {
    let ev = events(&replace_mpd(""), None).remove(0);
    let mut sch = AltScheduler::default();
    sch.on_receive(ev, None, s(0));
    assert_eq!(sch.due_resolutions(s(0)), [(42, "ad.mpd".to_owned())]);
    sch.on_resolution_failed(42);
    sch.on_resolved(42, Some(s(10)));
    assert!(sch.on_playhead(s(42)).is_none());
}

#[test]
fn resolution_is_due_from_ert_which_defaults_to_60_s_before_prt() {
    let ev = events(&replace_mpd("earliestResolutionTimeOffset=\"2000\""), None).remove(0);
    let mut sch = AltScheduler::default();
    sch.on_receive(ev, None, s(0));
    assert!(sch.due_resolutions(s(39)).is_empty());
    assert_eq!(sch.due_resolutions(s(40)).len(), 1);
    let default = events(&replace_mpd(""), None).remove(0);
    assert_eq!(default.ert, Duration::ZERO);
}

#[test]
fn an_event_past_eap_is_ignored() {
    let ev = events(&replace_mpd(""), None).remove(0);
    let mut sch = scheduler(ev, s(0), Some(s(10)));
    assert!(sch.on_playhead(s(57)).is_none());
}

#[test]
fn max_duration_zero_is_never_executed() {
    let ev = events(&replace_mpd("maxDuration=\"0\""), None).remove(0);
    let mut sch = scheduler(ev, s(0), Some(s(10)));
    assert!(sch.on_playhead(s(42)).is_none());
}

#[test]
fn execute_once_skips_a_second_traversal_and_repeats_otherwise() {
    for (attrs, again) in [("executeOnce=\"true\"", false), ("", true)] {
        let ev = events(&replace_mpd(attrs), None).remove(0);
        let mut sch = scheduler(ev, s(0), Some(s(5)));
        execute(sch.on_playhead(s(42)));
        resume(sch.on_alt_ended(s(5), None));
        sch.on_seek_start(s(48));
        let step = sch.on_seek_end(s(40));
        assert!(step.is_none());
        assert_eq!(sch.on_playhead(s(42)).is_some(), again, "{attrs}");
    }
}

#[test]
fn return_offset_sets_the_resumption_time() {
    let ev = events(
        &replace_mpd("maxDuration=\"10000\" returnOffset=\"20000\""),
        None,
    )
    .remove(0);
    let mut sch = scheduler(ev, s(0), Some(s(30)));
    execute(sch.on_playhead(s(42)));
    assert_eq!(resume(sch.on_alt_ended(s(10), None)), s(62));
}

#[test]
fn start_with_offset_starts_the_alternative_late_and_shortens_it() {
    let ev = events(
        &replace_mpd("maxDuration=\"10000\" startWithOffset=\"true\""),
        None,
    )
    .remove(0);
    let mut sch = scheduler(ev, s(45), Some(s(12)));
    assert_eq!(execute(sch.on_playhead(s(45))), (s(3), Some(s(7))));
}

#[test]
fn a_live_resumption_is_clipped_to_the_time_shift_buffer() {
    let ev = events(&replace_mpd("returnOffset=\"100000\""), None).remove(0);
    let mut sch = scheduler(ev, s(0), Some(s(5)));
    execute(sch.on_playhead(s(42)));
    let window = LiveWindow::new(s(30), s(60));
    assert_eq!(resume(sch.on_alt_ended(s(5), Some(window))), s(60));
    let ev = events(&replace_mpd("returnOffset=\"0\""), None).remove(0);
    let mut sch = scheduler(ev, s(0), Some(s(5)));
    execute(sch.on_playhead(s(42)));
    let window = LiveWindow::new(s(44), s(90));
    assert_eq!(resume(sch.on_alt_ended(s(5), Some(window))), s(44));
}

#[test]
fn an_update_shortens_the_playing_presentation_but_a_repeat_does_not() {
    let ev = events(&replace_mpd("maxDuration=\"10000\""), None).remove(0);
    let mut sch = scheduler(ev, s(0), Some(s(30)));
    execute(sch.on_playhead(s(42)));
    let shorter = events(&replace_mpd("maxDuration=\"4000\""), None).remove(0);
    sch.on_receive(shorter.clone(), Some(EventStatus::Repeat), s(44));
    sch.on_receive(shorter, Some(EventStatus::Update), s(44));
    assert_eq!(sch.expected_duration(42), Some(s(4)));
    assert_eq!(resume(sch.on_alt_ended(s(5), None)), s(46));
}

#[test]
fn an_early_end_resumes_after_what_was_played() {
    let ev = events(&replace_mpd("maxDuration=\"10000\" clip=\"false\""), None).remove(0);
    let mut sch = scheduler(ev, s(0), Some(s(30)));
    execute(sch.on_playhead(s(42)));
    assert_eq!(resume(sch.on_alt_ended(s(3), None)), s(45));
}

#[test]
fn a_failed_start_takes_the_count_back() {
    let ev = events(&replace_mpd("executeOnce=\"true\""), None).remove(0);
    let mut sch = scheduler(ev, s(0), Some(s(5)));
    execute(sch.on_playhead(s(42)));
    sch.on_start_failed(42);
    assert_eq!(sch.execution_count(42), Some(0));
}

#[test]
fn a_seek_over_no_jump_events_executes_them() {
    for (no_jump, want) in [("1", Some(10)), ("2", Some(30)), ("0", None)] {
        let mpd = parse(format!(
            "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" minBufferTime=\"PT1S\" mediaPresentationDuration=\"PT120S\"><Period id=\"0\"><EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:replace:2025\"><Event presentationTime=\"10\" duration=\"5\" id=\"1\"><ReplacePresentation uri=\"a.mpd\" noJump=\"{no_jump}\"/></Event><Event presentationTime=\"30\" duration=\"5\" id=\"2\"><ReplacePresentation uri=\"b.mpd\" noJump=\"{no_jump}\"/></Event></EventStream></Period></MPD>"
        ).as_bytes());
        let mut sch = AltScheduler::default();
        for ev in events(&mpd, None) {
            let id = ev.id;
            sch.on_receive(ev, None, s(0));
            sch.on_resolved(id, Some(s(5)));
        }
        sch.on_seek_start(s(5));
        let got = match sch.on_seek_end(s(60)) {
            Some(AltStep::Execute { uri, .. }) => Some(if uri == "a.mpd" { 10 } else { 30 }),
            None => None,
            other => panic!("{other:?}"),
        };
        assert_eq!(got, want, "noJump={no_jump}");
    }
}

#[test]
fn hand_built_insertion_resumes_where_it_left() {
    let ev = events(&insert_mpd(""), Some(s(60))).remove(0);
    assert_eq!(ev.kind, AltKind::Insert);
    assert_eq!(ev.eap, Some(s(15)));
    let mut sch = scheduler(ev, s(0), Some(s(20)));
    assert_eq!(
        execute(sch.on_playhead(s(11))),
        (Duration::ZERO, Some(s(15)))
    );
    assert_eq!(resume(sch.on_alt_ended(s(15), None)), s(11));
}

#[test]
fn hand_built_insertion_without_duration_is_active_to_the_period_end() {
    let mpd = parse(b"<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" minBufferTime=\"PT1S\" mediaPresentationDuration=\"PT60S\"><Period id=\"0\" duration=\"PT60S\"><EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:insert:2025\"><Event presentationTime=\"10\" id=\"1\"><InsertPresentation uri=\"x.mpd\"/></Event></EventStream></Period></MPD>");
    let ev = events(&mpd, Some(s(60))).remove(0);
    assert_eq!(ev.eap, Some(s(60)));
    assert_eq!(ev.apd_max, None);
    let mut sch = scheduler(ev, s(0), Some(s(8)));
    assert_eq!(
        execute(sch.on_playhead(s(59))),
        (Duration::ZERO, Some(s(8)))
    );
}

#[test]
fn an_event_without_id_or_presentation_is_an_error() {
    let mpd = parse(b"<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" minBufferTime=\"PT1S\"><Period id=\"0\"><EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:insert:2025\"><Event presentationTime=\"10\"><InsertPresentation uri=\"x.mpd\"/></Event><Event presentationTime=\"10\" id=\"2\"/></EventStream></Period></MPD>");
    let es = &mpd.periods[0].event_streams[0];
    assert!(
        AltEvent::from_mpd(es, &es.events[0], None)
            .unwrap()
            .is_err()
    );
    assert!(
        AltEvent::from_mpd(es, &es.events[1], None)
            .unwrap()
            .is_err()
    );
}

/// Owner decision 2026-12-11: a no-jump event reached by seeking past it
/// plays its alternative content from the start for its whole allowed
/// duration (APDA computed as if on time), even when clip arithmetic at
/// PHPend gives 0, and the main presentation resumes at the seek target.
#[test]
fn a_skipped_no_jump_event_plays_in_full_and_returns_to_the_seek_target() {
    let mpd = parse(b"<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" minBufferTime=\"PT1S\" mediaPresentationDuration=\"PT60S\"><Period id=\"0\"><EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:replace:2025\" timescale=\"1000\"><Event presentationTime=\"1000\" duration=\"1000\" id=\"7\"><ReplacePresentation uri=\"a.mpd\" maxDuration=\"500\" noJump=\"1\" startWithOffset=\"true\"/></Event></EventStream></Period></MPD>");
    let ev = events(&mpd, None).remove(0);
    let mut sch = scheduler(ev, s(0), Some(s(3)));
    sch.on_seek_start(s(0));
    assert_eq!(
        execute(sch.on_seek_end(ms(2100))),
        (Duration::ZERO, Some(ms(500)))
    );
    assert_eq!(resume(sch.on_alt_ended(ms(500), None)), ms(2100));
}
