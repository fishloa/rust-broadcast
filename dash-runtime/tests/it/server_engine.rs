//! The DASH live-origin engine (`dash_runtime::server`): Period planning, the
//! per-program window state and the MPD assembly, tested without an HTTP
//! origin (issue #4229).
//!
//! Segments reach the state through [`DashState::drain`], which takes the
//! `Trunk` segment drain's own items (`media_plane::trunk::SegmentCursorItem`)
//! exactly as they arrive from a `Trunk` — so a gap placeholder, an init
//! generation change and a discontinuous segment are the real values, not a
//! re-implementation of them.

/// The instant `secs`, built the way a whole-second wall clock read builds it
/// (no epoch constant, which the crate's no-clock guard bans).
fn whole_second(secs: i64) -> Timestamp {
    Timestamp::from_millisecond(secs.saturating_mul(1000)).expect("in range")
}

use broadcast_core::ParseWith;
use broadcast_core::ids::TrackId;
use dash_runtime::server::{
    DashFlavour, DashServing, DashState, DashWindowSegment, FIRST_SEGMENT_NUMBER, MpdStamp,
    PeriodAnchor, PeriodDocument, PresentationEpoch, assemble_mpd, first_period, format_iso8601,
    period_plans, period_runs, publish_time, render_mpd_at, render_period_document,
    select_representable_track, start_number, xs_duration_secs,
};
use jiff::Timestamp;
use media_plane::ids::{Generation, SegmentSeq};
use media_plane::trunk::{SegmentCursorItem, SegmentEntry};
use std::num::NonZeroUsize;
use std::time::Duration;
use transmux::CodecConfig;
use transmux::pipeline::TrackSpec;

const TARGET: Duration = Duration::from_secs(4);
const PART: Duration = Duration::from_millis(500);
const TIMESCALE: u32 = 90_000;

fn state(window_segments: usize) -> DashState {
    DashState::new(
        NonZeroUsize::new(window_segments).expect("non-zero"),
        PresentationEpoch::of(0, 0, FIRST_SEGMENT_NUMBER, origin()),
        dash_runtime::server::PeriodCursor::default(),
        1,
        &[],
    )
}

fn origin() -> Timestamp {
    whole_second(1_700_000_000)
}

fn video_spec(track_id: u32) -> TrackSpec {
    TrackSpec::new(
        TrackId::new(track_id),
        broadcast_core::timescale::Timescale::try_new(TIMESCALE).expect("timescale"),
        CodecConfig::Vp8 {
            config: transmux::matroska_demux::webm_vpcc(),
            width: 1280,
            height: 720,
        },
    )
}

fn teletext_spec(track_id: u32) -> TrackSpec {
    TrackSpec::new(
        TrackId::new(track_id),
        broadcast_core::timescale::Timescale::try_new(TIMESCALE).expect("timescale"),
        CodecConfig::Data {
            identity: transmux::ir::DataIdentity::Ts {
                stream_type: 0x06,
                descriptors: Vec::new(),
                carriage: transmux::ir::DataCarriage::Pes,
            },
        },
    )
}

fn entry(seq: u32, duration: Duration, gap: bool) -> SegmentEntry {
    SegmentEntry::new(
        if gap { Vec::new() } else { vec![seq as u8; 8] },
        SegmentSeq::new(seq),
        duration,
        broadcast_core::stage::Instant::from_nanos(u64::from(seq - 1) * duration.as_nanos() as u64),
        false,
    )
}

fn discontinuous_entry(seq: u32, position: Duration) -> SegmentEntry {
    SegmentEntry::new(
        vec![seq as u8; 8],
        SegmentSeq::new(seq),
        TARGET,
        broadcast_core::stage::Instant::from_nanos(position.as_nanos() as u64),
        true,
    )
}

fn drain(state: &DashState, items: Vec<SegmentCursorItem>) {
    let mut items = items.into_iter();
    state.drain(&mut items, |_| Generation::new(1));
}

fn drain_with(
    state: &DashState,
    items: Vec<SegmentCursorItem>,
    generation_of: impl Fn(SegmentSeq) -> Generation,
) {
    let mut items = items.into_iter();
    state.drain(&mut items, generation_of);
}

fn media(seq: u32) -> SegmentCursorItem {
    SegmentCursorItem::Segment(entry(seq, TARGET, false))
}

fn gap(seq: u32) -> SegmentCursorItem {
    SegmentCursorItem::Segment(entry(seq, TARGET, true))
}

fn render(state: &DashState, flavour: DashFlavour) -> Option<String> {
    render_mpd_at(
        "cam",
        state,
        &state.window_segments(),
        origin(),
        TARGET,
        PART,
        core::time::Duration::from_secs(2),
        flavour,
        None,
        &test_harness::limits::dash(),
    )
    .expect("renderable")
}

fn publish_time_of(mpd: &str) -> String {
    let key = "publishTime=\"";
    let at = mpd.find(key).expect("dynamic MPD carries publishTime") + key.len();
    mpd[at..]
        .split('"')
        .next()
        .expect("closing quote")
        .to_string()
}

#[test]
fn no_track_specs_render_no_mpd() {
    let state = state(4);
    assert!(render(&state, DashFlavour::Standard).is_none());
}

#[test]
fn an_empty_window_still_renders_a_dynamic_mpd() {
    let state = state(4);
    state.set_track_specs(vec![video_spec(7)]);
    let mpd = render(&state, DashFlavour::Standard).expect("renders before any segment closes");
    assert!(mpd.contains("<MPD"));
    assert!(mpd.contains("type=\"dynamic\""));
}

#[test]
fn a_gap_ends_the_period_and_the_next_segments_open_a_new_one() {
    let state = state(8);
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![media(1), media(2), gap(3), media(4)]);
    let mpd = render(&state, DashFlavour::Standard).expect("renders");
    assert_eq!(mpd.matches("<Period ").count(), 2, "{mpd}");
    assert!(
        mpd.contains("<Period id=\"0\" start=\"PT0S\" duration=\"PT8S\">"),
        "{mpd}"
    );
    assert!(mpd.contains("<Period id=\"1\" start=\"PT12S\">"), "{mpd}");
    assert!(mpd.contains("startNumber=\"4\""), "{mpd}");
}

#[test]
fn a_window_of_only_gap_placeholders_renders_no_mpd() {
    let state = state(8);
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![gap(1)]);
    assert!(render(&state, DashFlavour::Standard).is_none());
}

#[test]
fn publish_time_is_stable_when_unchanged_and_later_per_new_segment() {
    let state = state(2);
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![media(1)]);
    let first = publish_time_of(&render(&state, DashFlavour::Standard).expect("renders"));
    assert_eq!(
        first,
        publish_time_of(&render(&state, DashFlavour::Standard).expect("renders"))
    );
    drain(
        &state,
        vec![SegmentCursorItem::Segment(SegmentEntry::new(
            vec![2_u8; 8],
            SegmentSeq::new(2),
            Duration::from_millis(500),
            broadcast_core::stage::Instant::from_nanos(4_000_000_000),
            false,
        ))],
    );
    let second = publish_time_of(&render(&state, DashFlavour::Standard).expect("renders"));
    let (t1, t2): (Timestamp, Timestamp) = (
        first.parse().expect("xs:dateTime"),
        second.parse().expect("xs:dateTime"),
    );
    assert!(t2 > t1, "{second} must be later than {first}");
    assert_eq!(first, "2023-11-14T22:13:24Z");
    assert_eq!(second, "2023-11-14T22:13:24.5Z");
}

#[test]
fn representation_id_is_forced_to_the_default_track() {
    let state = state(4);
    state.set_track_specs(vec![video_spec(7)]);
    drain(&state, vec![media(1)]);
    let mpd = render(&state, DashFlavour::Standard).expect("renders");
    assert!(
        mpd.contains("id=\"1\""),
        "Representation @id must be the default track, not 7: {mpd}"
    );
    assert!(!mpd.contains("id=\"7\""), "{mpd}");
}

#[test]
fn the_increment_wire_spellings_are_pinned() {
    // The strftime of the deleted hand-rolled formatter, for the exact
    // instants it was pinned on: an integral second and the epoch.
    assert_eq!(
        format_iso8601(Timestamp::from_second(1_700_000_000).expect("in range")).expect("renders"),
        "2023-11-14T22:13:20Z"
    );
    assert_eq!(
        format_iso8601(whole_second(0)).expect("renders"),
        "1970-01-01T00:00:00Z"
    );
    // The balanced `xs:duration` spelling the shared writer produces.
    assert_eq!(xs_duration_secs(60.0).expect("valid"), "PT1M");
    assert_eq!(xs_duration_secs(90.0).expect("valid"), "PT1M30S");
    assert_eq!(xs_duration_secs(3600.0).expect("valid"), "PT1H");
    assert_eq!(xs_duration_secs(3660.0).expect("valid"), "PT1H1M");
    // A finite `f64` beyond `i64` seconds renders the saturated maximum.
    let max =
        jiff::fmt::temporal::SpanPrinter::new().duration_to_string(&jiff::SignedDuration::MAX);
    assert_eq!(xs_duration_secs(1.0e19).expect("valid"), max);
    // The valid spellings the MPD renderer relies on.
    assert_eq!(xs_duration_secs(4.0).expect("valid"), "PT4S");
    assert_eq!(xs_duration_secs(60.0).expect("valid"), "PT1M");
}

#[test]
fn xs_duration_secs_refuses_every_value_that_is_not_a_positive_finite_duration() {
    for secs in [
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        -1.0,
        0.0,
        1.0e20,
    ] {
        let err = xs_duration_secs(secs).expect_err("refused");
        assert!(
            matches!(err, dash_runtime::server::DurationError::InvalidInput { secs: got, .. } if got.to_bits() == secs.to_bits()),
            "{secs}: {err:?}"
        );
    }
}

/// A zero target duration is refused where it enters the library, rather
/// than panicking in a debug build or rendering `PT0S` in a release one.
#[test]
fn a_zero_target_duration_is_refused_with_a_typed_error() {
    let error = PeriodDocument::new(
        1,
        true,
        1,
        Generation::new(1),
        origin(),
        Duration::ZERO,
        PART,
        Duration::from_secs(2),
        DashFlavour::Standard,
    )
    .expect_err("zero target duration");
    assert!(
        matches!(
            error,
            dash_runtime::server::DurationError::ZeroDuration {
                field: "target_duration",
                ..
            }
        ),
        "{error:?}"
    );
}

/// A duration shorter than half a tick rounds to zero and is refused, not
/// clamped to one tick.
#[test]
fn a_target_duration_below_one_tick_is_refused() {
    let state = state(1);
    let error = render_period_document(
        &state.window_segments(),
        &[video_spec(1)],
        PeriodDocument::new(
            1,
            true,
            1,
            Generation::new(1),
            origin(),
            Duration::from_nanos(5),
            PART,
            Duration::from_secs(2),
            DashFlavour::Standard,
        )
        .expect("nonzero duration"),
        &test_harness::limits::dash(),
    )
    .expect_err("zero ticks");
    assert!(
        matches!(error, dash_runtime::server::DurationError::ZeroTicks { .. }),
        "{error:?}"
    );
}

/// The typed duration error reaches a caller that renders through `render_mpd_at`.
#[test]
fn render_mpd_at_reports_a_zero_target_duration_to_the_caller() {
    let state = state(1);
    let error = render_mpd_at(
        "zero",
        &state,
        &state.window_segments(),
        origin(),
        Duration::ZERO,
        PART,
        Duration::from_secs(2),
        DashFlavour::Standard,
        None,
        &test_harness::limits::dash(),
    )
    .expect_err("zero target duration");
    assert!(
        matches!(
            error,
            dash_runtime::server::DurationError::ZeroDuration {
                field: "target_duration",
                ..
            }
        ),
        "{error:?}"
    );
}

/// A zero part target is refused for the same reason.
#[test]
fn a_zero_part_target_is_refused_with_a_typed_error() {
    let error = PeriodDocument::new(
        1,
        true,
        1,
        Generation::new(1),
        origin(),
        TARGET,
        Duration::ZERO,
        Duration::from_secs(2),
        DashFlavour::LowLatency,
    )
    .expect_err("zero part target");
    assert!(
        matches!(
            error,
            dash_runtime::server::DurationError::ZeroDuration {
                field: "part_target",
                ..
            }
        ),
        "{error:?}"
    );
}

#[test]
fn start_number_is_the_programs_own_first_number() {
    // `startNumber` advertises the program's epoch value, never a reset: a
    // program whose numbering begins above `FIRST_SEGMENT_NUMBER` (a DVR
    // archive floor) keeps it, and a program that recorded none falls back to
    // the first number a presentation serves.
    assert_eq!(start_number(Some(6)), 6);
    assert_eq!(start_number(None), FIRST_SEGMENT_NUMBER);
    let state = state(4);
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![media(1)]);
    let mpd = render(&state, DashFlavour::Standard).expect("renders");
    assert!(mpd.contains("startNumber=\"1\""), "{mpd}");
}

/// A program published under an archive floor renders that floor's first
/// number as `SegmentTemplate@startNumber`, from before its first segment and
/// after one closes.
#[test]
fn a_program_published_under_a_floor_advertises_its_first_number() {
    let state = DashState::new(
        NonZeroUsize::new(4).expect("non-zero"),
        PresentationEpoch::of(5, 0, 6, origin()),
        dash_runtime::server::PeriodCursor::default(),
        1,
        &[],
    );
    state.set_track_specs(vec![video_spec(1)]);
    let before = render(&state, DashFlavour::Standard).expect("renders");
    assert!(before.contains("startNumber=\"6\""), "{before}");
    drain(&state, vec![media(1)]);
    let after = render(&state, DashFlavour::Standard).expect("renders");
    assert!(after.contains("startNumber=\"6\""), "{after}");
}

#[test]
fn an_opaque_track_is_not_representable() {
    assert!(select_representable_track(&[teletext_spec(1)]).is_none());
    assert!(select_representable_track(&[video_spec(1)]).is_some());
    // An opaque track ahead of a video one is skipped, never chosen.
    let picked = select_representable_track(&[teletext_spec(1), video_spec(2)]).expect("video");
    assert_eq!(picked.track_id, TrackId::new(2));
    // A set without a video track still describes its first representable
    // track, and one with only opaque tracks describes none.
    let picked = select_representable_track(&[video_spec(3)]).expect("video only");
    assert_eq!(picked.track_id, TrackId::new(3));
    assert!(
        select_representable_track(&[teletext_spec(1), teletext_spec(2)]).is_none(),
        "no representable track at all"
    );
}

#[test]
fn low_latency_adds_the_ll_fields_on_the_same_periods() {
    let state = state(4);
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![media(1)]);
    let mpd = render(&state, DashFlavour::LowLatency).expect("renders");
    assert!(mpd.contains("availabilityTimeOffset="), "{mpd}");
    assert!(mpd.contains("availabilityTimeComplete="), "{mpd}");
    assert!(
        mpd.contains("minimumUpdatePeriod=\"PT0.5S\""),
        "minimumUpdatePeriod = part target: {mpd}"
    );
    assert!(mpd.contains("<ServiceDescription"), "{mpd}");
    assert!(mpd.contains("<Latency target=\"1500\"/>"), "{mpd}");
}

#[test]
fn an_init_generation_change_opens_the_next_init_url() {
    let state = state(8);
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![media(1)]);
    drain_with(&state, vec![media(2)], |_| Generation::new(2));
    let mpd = render(&state, DashFlavour::Standard).expect("renders");
    assert!(mpd.contains("init-$RepresentationID$-1-1.mp4"), "{mpd}");
    assert!(mpd.contains("init-$RepresentationID$-1-2.mp4"), "{mpd}");
}

#[test]
fn a_segment_marked_discontinuous_opens_a_new_period() {
    let state = state(8);
    state.set_track_specs(vec![video_spec(1)]);
    drain(
        &state,
        vec![
            SegmentCursorItem::Segment(entry(1, TARGET, false)),
            SegmentCursorItem::Segment(discontinuous_entry(2, Duration::from_secs(4))),
        ],
    );
    let mpd = render(&state, DashFlavour::Standard).expect("renders");
    assert_eq!(mpd.matches("<Period ").count(), 2, "{mpd}");
}

#[test]
fn period_runs_split_at_a_gap_and_at_a_period_change() {
    let anchor = first_period(1);
    let later = anchor.with_ordinal(1);
    let segment = |seq: u32, gap: bool, period: Option<PeriodAnchor>| {
        let segment = DashWindowSegment::new(
            SegmentSeq::new(seq),
            4.0,
            u64::from(seq - 1) * 4_000_000_000,
            u64::from(seq),
        )
        .in_period(period, Generation::new(1))
        .of_instance(1);
        if gap { segment.as_gap() } else { segment }
    };
    let window = [
        segment(1, false, Some(anchor)),
        segment(2, false, Some(anchor)),
        segment(3, true, Some(anchor)),
        segment(4, false, Some(later)),
    ];
    let runs = period_runs(&window);
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].segments.len(), 2);
    assert!(runs[0].ended_by.is_some_and(|s| s.gap));
    assert_eq!(runs[1].segments.len(), 1);
    assert!(runs[1].ended_by.is_none());
}

#[test]
fn plan_ids_and_starts_are_fixed_for_the_life_of_the_window() {
    let state = state(2);
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![media(1)]);
    drain(&state, vec![gap(2)]);
    drain(&state, vec![media(3)]);
    let plans = period_plans(&state, &state.window_segments(), None);
    assert_eq!(plans.len(), 1, "the gap slid out of a 2-segment window");
    assert_eq!(plans[0].anchor.first_public_seq, 3);
    let mpd = render(&state, DashFlavour::Standard).expect("renders");
    assert!(mpd.contains("startNumber=\"3\""), "{mpd}");
}

#[test]
fn a_retained_program_keeps_its_period_listed() {
    let inherited = DashWindowSegment::new(SegmentSeq::new(1), 4.0, 0, 1)
        .in_period(Some(first_period(1)), Generation::new(1))
        .of_instance(9);
    let state = DashState::new(
        NonZeroUsize::new(8).expect("non-zero"),
        PresentationEpoch::of(0, 0, FIRST_SEGMENT_NUMBER, origin()).continued(1, 4_000_000_000),
        dash_runtime::server::PeriodCursor::default(),
        2,
        std::slice::from_ref(&inherited),
    );
    state.set_track_specs(vec![video_spec(1)]);

    struct Retained;
    impl DashServing for Retained {
        fn retained_track_specs_at(
            &self,
            instance: u64,
            _segment: SegmentSeq,
        ) -> Option<Vec<TrackSpec>> {
            (instance == 9).then(|| vec![video_spec(1)])
        }

        fn first_period(&self) -> PeriodAnchor {
            first_period(1)
        }

        fn current_init_generation(&self) -> Generation {
            Generation::new(1)
        }
    }

    let window = state.window_segments();
    let mpd = render_mpd_at(
        "cam",
        &state,
        &window,
        origin(),
        TARGET,
        PART,
        core::time::Duration::from_secs(2),
        DashFlavour::Standard,
        Some(&Retained),
        &test_harness::limits::dash(),
    )
    .expect("renders")
    .expect("MPD");
    assert!(mpd.contains("init-$RepresentationID$-9-1.mp4"), "{mpd}");
    assert!(
        !mpd.contains("init-$RepresentationID$-2-1.mp4"),
        "no Period of this program has opened yet: {mpd}"
    );
}

#[test]
fn the_cached_mpd_is_rendered_once_per_stamp_and_flavour() {
    let state = state(4);
    let stamp = MpdStamp::of(&state, 1, 0);
    let mut renders = 0;
    let first = state.cached_mpd(&stamp, DashFlavour::Standard, || {
        renders += 1;
        Some("one".to_string())
    });
    let again = state.cached_mpd(&stamp, DashFlavour::Standard, || {
        renders += 1;
        Some("two".to_string())
    });
    assert_eq!(first.as_deref(), Some("one"));
    assert_eq!(again.as_deref(), Some("one"));
    assert_eq!(renders, 1);
    let other_flavour = state.cached_mpd(&stamp, DashFlavour::LowLatency, || {
        renders += 1;
        Some("ll".to_string())
    });
    assert_eq!(other_flavour.as_deref(), Some("ll"));
    let later = stamp.clone().with_media(2);
    let refreshed = state.cached_mpd(&later, DashFlavour::Standard, || {
        renders += 1;
        Some("three".to_string())
    });
    assert_eq!(refreshed.as_deref(), Some("three"));
    assert_eq!(renders, 3);
    // A newer render that comes out identical is still the new render: the
    // cache is keyed by the stamp, not by the text it happened to produce.
    let same = state.cached_mpd(&later, DashFlavour::Standard, || {
        renders += 1;
        Some("three".to_string())
    });
    assert_eq!(same.as_deref(), Some("three"));
    assert_eq!(renders, 3);
}

#[test]
fn presentation_time_offset_is_the_period_starts_media_time() {
    // A Period opened at a discontinuous segment takes that segment's media
    // start as its `@presentationTimeOffset`, in its Representation's
    // timescale (90000 ticks a second here; the first Period's is absent).
    let state = state(8);
    state.set_track_specs(vec![video_spec(1)]);
    drain(
        &state,
        vec![
            SegmentCursorItem::Segment(entry(1, TARGET, false)),
            SegmentCursorItem::Segment(discontinuous_entry(2, Duration::from_secs(4))),
        ],
    );
    let window = state.window_segments();
    let plans = period_plans(&state, &window, None);
    assert_eq!(plans.len(), 2, "the discontinuity opens a second Period");
    assert_eq!(plans[1].anchor.media_start_ns, 4_000_000_000);
    let mpd = render(&state, DashFlavour::Standard).expect("renders");
    assert!(
        mpd.contains("presentationTimeOffset=\"360000\""),
        "the second Period's offset is 4 s in 90 kHz ticks: {mpd}"
    );
    assert_eq!(
        mpd.matches("presentationTimeOffset=").count(),
        1,
        "only the Period that starts off zero carries the attribute: {mpd}"
    );
}

#[test]
fn track_spec_history_is_retired_only_once_the_window_passes_it() {
    let state = state(2);
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![media(1)]);
    state.begin_track_specs(SegmentSeq::new(2), vec![video_spec(1), video_spec(2)]);
    drain(&state, vec![media(2)]);
    assert_eq!(state.track_spec_log_len(), 2);
    // Segment 1 ages out of a two-segment window; its entry is retired only
    // once the window's oldest own segment has passed it.
    drain(&state, vec![media(3)]);
    assert_eq!(state.track_spec_log_len(), 1);
    assert_eq!(state.track_specs_at(SegmentSeq::new(3)).len(), 2);
}

#[test]
fn track_specs_describe_the_segments_of_the_entry_that_set_them() {
    let state = state(8);
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![media(1), media(2)]);
    state.begin_track_specs(SegmentSeq::new(3), vec![video_spec(1), video_spec(2)]);
    drain(&state, vec![media(3), media(4)]);
    assert_eq!(state.track_spec_log_len(), 2);
    assert_eq!(state.track_specs().len(), 2);
    assert_eq!(state.track_specs_at(SegmentSeq::new(1)).len(), 1);
    assert_eq!(state.track_specs_at(SegmentSeq::new(4)).len(), 2);
}

#[test]
fn iso8601_and_publish_time_wire_strings_are_pinned() {
    let origin = Timestamp::from_millisecond(1_700_000_000_900).expect("in range");
    // The one `xs:dateTime` writer spells what it is given: a whole-second
    // origin keeps the `...20Z` form the MPD goldens pin.
    assert_eq!(
        format_iso8601(whole_second(1_700_000_000)).expect("renders"),
        "2023-11-14T22:13:20Z"
    );
    assert_eq!(
        format_iso8601(whole_second(0)).expect("renders"),
        "1970-01-01T00:00:00Z"
    );
    // `availabilityStartTime` and `publishTime` are the full `xs:dateTime`
    // the MPD model writes, so a fractional origin is reproduced exactly.
    assert_eq!(
        publish_time(origin, &[]).expect("renders"),
        "2023-11-14T22:13:20.9Z"
    );
}

#[test]
fn xs_duration_secs_rejects_invalid_inputs_and_renders_valid_ones() {
    for bad in [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        -1.0,
        0.0,
        f64::MAX,
    ] {
        assert!(
            matches!(
                xs_duration_secs(bad),
                Err(dash_runtime::server::DurationError::InvalidInput { .. })
            ),
            "{bad} must be rejected"
        );
    }
    assert_eq!(xs_duration_secs(4.0).expect("valid"), "PT4S");
    assert_eq!(xs_duration_secs(4.0).expect("valid"), "PT4S");
    assert_eq!(xs_duration_secs(60.0).expect("valid"), "PT1M");
}

#[test]
fn assembled_periods_keep_the_presentation_level_attributes() {
    let state = state(4);
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![media(1)]);
    let xml = render_period_document(
        &state.window_segments(),
        &state.track_specs(),
        PeriodDocument::new(
            1,
            true,
            1,
            Generation::new(1),
            origin(),
            TARGET,
            PART,
            core::time::Duration::from_secs(2),
            DashFlavour::Standard,
        )
        .expect("valid period"),
        &test_harness::limits::dash(),
    )
    .expect("renderable")
    .expect("MPD");
    let template = broadcast_dash::Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash())
        .expect("parses");
    let min_buffer_time = template.min_buffer_time;
    let period = template.periods.first().expect("one Period").clone();
    let assembled = assemble_mpd(&template, vec![period], origin(), &[]).expect("assembles");
    assert_eq!(
        broadcast_dash::Mpd::parse_with(assembled.as_bytes(), &test_harness::limits::dash())
            .expect("parses")
            .min_buffer_time,
        min_buffer_time
    );
}

#[test]
fn the_route_serves_the_presentation_origin_after_construction_not_at_it() {
    // `availabilityStartTime` is the epoch's presentation origin (when the
    // program's first Trunk was minted, #1187), never a later or earlier
    // clock: every render takes it as the `origin` argument.
    let state = state(4);
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![media(1)]);
    let later = whole_second(origin().as_second() + 60);
    let mpd = render_mpd_at(
        "cam",
        &state,
        &state.window_segments(),
        later,
        TARGET,
        PART,
        core::time::Duration::from_secs(2),
        DashFlavour::Standard,
        None,
        &test_harness::limits::dash(),
    )
    .expect("renders")
    .expect("MPD");
    assert!(
        mpd.contains("availabilityStartTime=\"2023-11-14T22:14:20Z\""),
        "the origin the caller passes is the one rendered: {mpd}"
    );
}

#[test]
fn no_clock_is_read_and_every_instant_is_a_parameter() {
    // The final revision: the same window renders the same bytes whatever the
    // wall clock says, because the only clock the engine uses is `origin`.
    let state = state(4);
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![media(1)]);
    let first = render(&state, DashFlavour::Standard).expect("renders");
    let second = render(&state, DashFlavour::Standard).expect("renders");
    assert_eq!(first, second);
}

#[test]
fn the_default_period_document_wire_spelling_is_pinned() {
    // Both golden-pinned by the HTTP origin's MPDs: one closed segment, the
    // default track, a 4 s target and a 500 ms part target.
    let state = state(4);
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![media(1)]);
    let standard = render(&state, DashFlavour::Standard).expect("renders");
    assert_eq!(
        standard,
        concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n",
            "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" profiles=\"urn:mpeg:dash:profile:isoff-live:2011\" type=\"dynamic\" minBufferTime=\"PT2S\" availabilityStartTime=\"2023-11-14T22:13:20Z\" publishTime=\"2023-11-14T22:13:24Z\" minimumUpdatePeriod=\"PT4S\" timeShiftBufferDepth=\"PT4S\">\n",
            "  <Period id=\"0\" start=\"PT0S\">\n",
            "    <AdaptationSet id=\"0\" contentType=\"video\" segmentAlignment=\"true\" startWithSAP=\"1\" mimeType=\"video/mp4\">\n",
            "      <InbandEventStream schemeIdUri=\"urn:scte:scte35:2013:bin\"/>\n",
            "      <Role schemeIdUri=\"urn:mpeg:dash:role:2011\" value=\"main\"/>\n",
            "      <Representation id=\"1\" bandwidth=\"16\" mimeType=\"video/mp4\" codecs=\"vp08.00.00.08\" width=\"1280\" height=\"720\">\n",
            "        <SegmentTemplate timescale=\"90000\" duration=\"360000\" startNumber=\"1\" initialization=\"init-$RepresentationID$-1-1.mp4\" media=\"seg-$RepresentationID$-$Number$.m4s\"/>\n",
            "      </Representation>\n",
            "    </AdaptationSet>\n",
            "  </Period>\n",
            "</MPD>\n",
        )
    );
}

#[test]
fn a_period_document_renders_the_low_latency_wire_spelling() {
    let state = state(4);
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![media(1)]);
    let low_latency = render(&state, DashFlavour::LowLatency).expect("renders");
    assert!(
        low_latency.contains("minimumUpdatePeriod=\"PT0.5S\""),
        "{low_latency}"
    );
    assert!(
        low_latency.contains("availabilityTimeOffset=\"3.5\""),
        "{low_latency}"
    );
    assert!(
        low_latency.contains("<InbandEventStream schemeIdUri=\"urn:scte:scte35:2013:bin\"/>"),
        "{low_latency}"
    );
}

/// `availabilityStartTime` is the presentation origin the renderer is given,
/// never a route-level creation time: two origins render two values.
#[test]
fn availability_start_time_is_the_presentation_origin() {
    let state = state(4);
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![media(1)]);
    let at = |origin: Timestamp| {
        render_mpd_at(
            "cam",
            &state,
            &state.window_segments(),
            origin,
            TARGET,
            PART,
            core::time::Duration::from_secs(2),
            DashFlavour::Standard,
            None,
            &test_harness::limits::dash(),
        )
        .expect("renders")
        .expect("MPD")
    };
    let first = at(whole_second(1_700_000_000));
    assert!(
        first.contains("availabilityStartTime=\"2023-11-14T22:13:20Z\""),
        "{first}"
    );
    let later = at(whole_second(1_700_000_000 + 1_000));
    assert!(
        later.contains("availabilityStartTime=\"2023-11-14T22:30:00Z\""),
        "{later}"
    );
}

fn render_with_origin(
    state: &DashState,
    specs_origin: Timestamp,
) -> Result<Option<String>, dash_runtime::server::DurationError> {
    render_mpd_at(
        "late",
        state,
        &state.window_segments(),
        specs_origin,
        TARGET,
        PART,
        Duration::from_secs(2),
        DashFlavour::Standard,
        None,
        &test_harness::limits::dash(),
    )
}

#[test]
fn a_period_document_for_an_opaque_track_is_none_not_an_error() {
    let state = state(1);
    let document = render_period_document(
        &state.window_segments(),
        &[teletext_spec(1)],
        PeriodDocument::new(
            1,
            true,
            1,
            Generation::new(1),
            origin(),
            TARGET,
            PART,
            Duration::from_secs(2),
            DashFlavour::Standard,
        )
        .expect("nonzero durations"),
        &test_harness::limits::dash(),
    );
    assert_eq!(document, Ok(None));
}

#[test]
fn a_period_document_that_cannot_be_dated_is_none_not_an_error() {
    let state = state(4);
    drain(&state, vec![media(1), media(2)]);
    let document = render_period_document(
        &state.window_segments(),
        &[video_spec(1)],
        PeriodDocument::new(
            1,
            true,
            1,
            Generation::new(1),
            Timestamp::MAX,
            TARGET,
            PART,
            Duration::from_secs(2),
            DashFlavour::Standard,
        )
        .expect("nonzero durations"),
        &test_harness::limits::dash(),
    );
    assert_eq!(document, Ok(None));
}

#[test]
fn an_unrepresentable_origin_is_a_missing_mpd_on_the_single_period_path() {
    let state = state(4);
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![media(1), media(2)]);
    assert_eq!(render_with_origin(&state, Timestamp::MAX), Ok(None));
}

#[test]
fn an_unrepresentable_origin_is_a_missing_mpd_on_the_multi_period_path() {
    let state = state(8);
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![media(1), media(2), gap(3), media(4)]);
    assert!(
        render_with_origin(&state, origin())
            .expect("renders")
            .is_some()
    );
    assert_eq!(render_with_origin(&state, Timestamp::MAX), Ok(None));
}

/// A segment after a break that starts later than the one before it ended opens a Period that
/// starts as much later, with the segment's own time as its offset (issue #5267).
#[test]
fn a_hole_before_a_break_moves_the_period_after_it() {
    let state = state(16);
    let secs = Duration::from_secs;
    for (seq, at, broke) in [(1, 0, false), (2, 4, false), (3, 13, true), (4, 17, false)] {
        let start = broadcast_core::stage::Instant::from_nanos(secs(at).as_nanos() as u64);
        let entry = SegmentEntry::new(
            vec![seq as u8; 8],
            SegmentSeq::new(seq),
            TARGET,
            start,
            broke,
        );
        drain(&state, vec![SegmentCursorItem::Segment(entry)]);
    }
    state.set_track_specs(vec![video_spec(1)]);
    let xml = render(&state, DashFlavour::Standard).expect("an MPD");
    let mpd = broadcast_dash::Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash())
        .expect("the MPD parses");
    let periods: Vec<_> = mpd
        .periods
        .iter()
        .map(|p| {
            let set = &p.adaptation_sets[0].representations[0].segment;
            let multi = &set.template.as_ref().expect("a template").multi;
            let offset = multi.base.presentation_time_offset.unwrap_or(0) / u64::from(TIMESCALE);
            (p.start, multi.start_number, offset)
        })
        .collect();
    let expected = [(Some(secs(0)), Some(1), 0), (Some(secs(13)), Some(3), 13)];
    assert_eq!(periods, expected, "{xml}");
}

/// A segment that lasts longer than its media ends its Period, and what follows starts as much later
/// (issue #5260).
#[test]
fn the_time_without_media_moves_the_periods_after_it() {
    use dash_runtime::server::PeriodCursor;
    let state = state(16);
    let mut at = Duration::ZERO;
    for seq in 1..=9 {
        let lost = Duration::from_secs(match seq {
            3 => 10,
            4 => 1,
            7 => 2,
            _ => 0,
        });
        let start = broadcast_core::stage::Instant::from_nanos(at.as_nanos() as u64);
        let bytes = vec![seq as u8; 8];
        let entry = SegmentEntry::new(bytes, SegmentSeq::new(seq), TARGET + lost, start, false);
        let entry = entry.with_time_without_media(lost);
        drain(&state, vec![SegmentCursorItem::Segment(entry)]);
        at += TARGET + lost;
    }
    state.set_track_specs(vec![video_spec(1)]);
    let xml = render(&state, DashFlavour::Standard).expect("an MPD");
    let mpd = broadcast_dash::Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash())
        .expect("the MPD parses");
    let secs = Duration::from_secs;
    let periods: Vec<_> = mpd
        .periods
        .iter()
        .map(|p| {
            let set = &p.adaptation_sets[0].representations[0].segment;
            let multi = &set.template.as_ref().expect("a template").multi;
            let offset = multi.base.presentation_time_offset.unwrap_or(0) / u64::from(TIMESCALE);
            (p.start, p.duration, multi.start_number, offset)
        })
        .collect();
    let expected = [
        (Some(secs(0)), Some(secs(22)), Some(1), 0),
        (Some(secs(22)), Some(secs(5)), Some(4), 22),
        (Some(secs(27)), Some(secs(14)), Some(5), 27),
        (Some(secs(41)), None, Some(8), 41),
    ];
    assert_eq!(periods, expected, "{xml}");

    let mut cursor = PeriodCursor::default();
    let init = Generation::new(1);
    cursor.advance(false, init, (1, 0), (1, 0), false);
    cursor.time_without_media(secs(10));
    let later = cursor
        .continued(2)
        .advance(false, init, (2, 14), (2, 14), false);
    let later = later.expect("a Period");
    assert_eq!((later.ordinal, later.connected_to), (1, Some(0)));
    assert_eq!(later.without_media_ns, 10_000_000_000);
}

/// Time the source did not deliver is a stretch between Periods: every run of
/// segments with media is a Period that starts at its first segment's own
/// position and numbers its segments from its first segment, and no Period
/// lists a segment without media, so no request gets an empty body.
#[test]
fn segments_without_media_leave_their_time_between_the_periods() {
    let patterns: [&[bool]; 6] = [
        &[false, true, false],
        &[false, true, true, false],
        &[true, false, false],
        &[false, false, true],
        &[true, true, false, true, true],
        &[false, true, true, false, true],
    ];
    for flavour in [DashFlavour::Standard, DashFlavour::LowLatency] {
        for pattern in patterns {
            let state = state(8);
            state.set_track_specs(vec![video_spec(1)]);
            let items = (1u32..)
                .zip(pattern)
                .map(|(seq, empty)| if *empty { gap(seq) } else { media(seq) })
                .collect();
            drain(&state, items);
            let xml = render(&state, flavour).expect("an MPD");
            let mpd =
                broadcast_dash::Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash())
                    .expect("the MPD parses");
            let got: Vec<_> = mpd
                .periods
                .iter()
                .map(|p| {
                    let set = &p.adaptation_sets[0].representations[0].segment;
                    let multi = &set.template.as_ref().expect("a template").multi;
                    (p.start, p.duration, multi.start_number)
                })
                .collect();
            let mut expected = Vec::new();
            let mut seq = 0u32;
            for run in pattern.chunk_by(|a, b| a == b) {
                let length = u32::try_from(run.len()).expect("short");
                if !run[0] {
                    let live_edge = usize::try_from(seq + length).expect("short") == pattern.len();
                    expected.push((
                        Some(TARGET * seq),
                        (!live_edge).then_some(TARGET * length),
                        Some(u64::from(seq) + 1),
                    ));
                }
                seq += length;
            }
            assert_eq!(got, expected, "{flavour:?} {pattern:?}\n{xml}");
        }
    }
}
