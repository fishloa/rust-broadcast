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
use broadcast_core::units::NANOS_PER_SEC;
use dash_runtime::server::{
    DashFlavour, DashServing, DashState, DurationError, FIRST_SEGMENT_NUMBER, MpdRequest, MpdStamp,
    OpenSegment, PresentationEpoch, format_iso8601, render_mpd_at, select_representable_track,
    xs_duration_secs,
};
use jiff::Timestamp;
use media_plane::ids::{Generation, SegmentSeq};
use media_plane::trunk::{SegmentCursorItem, SegmentEntry};
use std::num::NonZeroUsize;
use std::time::Duration;
use transmux::CodecConfig;
use transmux::pipeline::{FragmentTrackData, Sample, TrackSpec, build_media_segment};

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

fn ticks(time: Duration) -> u64 {
    (time.as_nanos() * u128::from(TIMESCALE) / u128::from(NANOS_PER_SEC)) as u64
}

/// A media segment of one track that starts at `start` ticks and holds one
/// sample of each of `durations` ticks.
fn segment_bytes(seq: u32, track: u32, start: u64, durations: &[u32]) -> Vec<u8> {
    let mut at = start as i64;
    let samples: Vec<Sample> = durations
        .iter()
        .map(|d| {
            let sample =
                Sample::new(vec![7u8; 8], Some(at), Some(at), Some(*d), true).expect("sample");
            at += i64::from(*d);
            sample
        })
        .collect();
    build_media_segment(
        seq,
        &[FragmentTrackData::new(TrackId::new(track), start, &samples)],
    )
    .expect("segment")
}

/// A segment whose media starts `media_start` after the program's start, lasts
/// `duration` and sits at `position`.
fn entry_at(
    seq: u32,
    position: Duration,
    media_start: Duration,
    duration: Duration,
) -> SegmentEntry {
    let bytes = segment_bytes(
        seq,
        1,
        ticks(media_start),
        &[u32::try_from(ticks(duration)).expect("fits")],
    );
    SegmentEntry::new(
        bytes,
        SegmentSeq::new(seq),
        duration,
        broadcast_core::stage::Instant::from_nanos(position.as_nanos() as u64),
        false,
    )
}

fn entry(seq: u32, duration: Duration, gap: bool) -> SegmentEntry {
    let position = duration * (seq - 1);
    if gap {
        return SegmentEntry::new(
            Vec::new(),
            SegmentSeq::new(seq),
            duration,
            broadcast_core::stage::Instant::from_nanos(position.as_nanos() as u64),
            false,
        );
    }
    entry_at(seq, position, position, duration)
}

fn discontinuous_entry(seq: u32, position: Duration) -> SegmentEntry {
    let mut entry = entry_at(seq, position, position, TARGET);
    entry.discontinuous = true;
    entry
}

fn limits() -> isobmff::Limits {
    isobmff::Limits::for_profile(broadcast_core::Profile::Server)
}

fn drain(state: &DashState, items: Vec<SegmentCursorItem>) {
    let mut items = items.into_iter();
    state.drain(&mut items, &limits(), |_| Generation::new(1));
}

fn drain_with(
    state: &DashState,
    items: Vec<SegmentCursorItem>,
    generation_of: impl Fn(SegmentSeq) -> Generation,
) {
    let mut items = items.into_iter();
    state.drain(&mut items, &limits(), generation_of);
}

fn media(seq: u32) -> SegmentCursorItem {
    SegmentCursorItem::Segment(entry(seq, TARGET, false))
}

fn gap(seq: u32) -> SegmentCursorItem {
    SegmentCursorItem::Segment(entry(seq, TARGET, true))
}

/// Renders the window of `state` as `change` has it, every value the tests do not look at the same.
fn try_render(
    state: &DashState,
    change: impl for<'a> Fn(MpdRequest<'a>) -> MpdRequest<'a>,
) -> Result<Option<String>, DurationError> {
    render_with(state, &test_harness::limits::dash(), None, change)
}

fn render_with(
    state: &DashState,
    limits: &broadcast_dash::limits::Limits,
    serving: Option<&dyn DashServing>,
    change: impl for<'a> Fn(MpdRequest<'a>) -> MpdRequest<'a>,
) -> Result<Option<String>, DurationError> {
    let window = state.window_segments();
    let mut request = MpdRequest::new("cam", &window, origin(), limits)
        .with_target_duration(TARGET)
        .with_part_target(PART)
        .with_min_buffer_time(Duration::from_secs(2));
    request.serving = serving;
    render_mpd_at(state, &change(request))
}

fn render(state: &DashState, flavour: DashFlavour) -> Option<String> {
    try_render(state, |request| request.with_flavour(flavour)).expect("renderable")
}

/// [`render`] for an origin that answers `serving`.
fn render_serving(state: &DashState, flavour: DashFlavour, serving: &dyn DashServing) -> String {
    render_with(
        state,
        &test_harness::limits::dash(),
        Some(serving),
        |request| request.with_flavour(flavour),
    )
    .expect("renderable")
    .expect("an MPD")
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
fn representation_id_is_forced_to_the_default_track() {
    let state = state(4);
    state.set_track_specs(vec![video_spec(7)]);
    let bytes = segment_bytes(1, 7, 0, &[u32::try_from(ticks(TARGET)).expect("fits")]);
    let seven = SegmentEntry::new(
        bytes,
        SegmentSeq::new(1),
        TARGET,
        broadcast_core::stage::Instant::from_nanos(0),
        false,
    );
    drain(&state, vec![SegmentCursorItem::Segment(seven)]);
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

/// A target or part target of zero, or none given, is refused with an error that names it, rather
/// than panicking in a debug build or rendering `PT0S` in a release one.
#[test]
fn a_zero_target_is_refused_with_a_typed_error() {
    let state = state_with(&entries_lasting(&[TARGET]), 1);
    let refused = |error: Result<Option<String>, DurationError>| match error {
        Err(DurationError::ZeroDuration { field, .. }) => field,
        other => panic!("{other:?}"),
    };
    let without_target = try_render(&state, |request| {
        request.with_target_duration(Duration::ZERO)
    });
    assert_eq!(refused(without_target), "target_duration");
    let without_part = try_render(&state, |request| request.with_part_target(Duration::ZERO));
    assert_eq!(refused(without_part), "part_target");
}

/// A duration shorter than half a tick rounds to zero and is refused, not
/// clamped to one tick.
#[test]
fn a_target_duration_below_one_tick_is_refused() {
    let state = state_with(&entries_lasting(&[TARGET]), 1);
    let open = open_for(&state, Duration::from_nanos(1), Generation::new(1), false);
    let serving = Cutting {
        open,
        tracks: false,
    };
    let error = render_with(
        &state,
        &test_harness::limits::dash(),
        Some(&serving),
        |request| {
            request
                .with_flavour(DashFlavour::LowLatency)
                .with_target_duration(Duration::from_nanos(5))
                .with_part_target(Duration::from_nanos(5))
        },
    )
    .expect_err("zero ticks");
    assert!(
        matches!(error, DurationError::ZeroTicks { .. }),
        "{error:?}"
    );
}

#[test]
fn start_number_is_the_programs_own_first_number() {
    // `startNumber` advertises the program's epoch value, never a reset: a
    // program whose numbering begins above `FIRST_SEGMENT_NUMBER` (a DVR
    // archive floor) keeps it, and a program that recorded none falls back to
    // the first number a presentation serves.
    let state = state(4);
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![media(1)]);
    let mpd = render(&state, DashFlavour::Standard).expect("renders");
    assert!(mpd.contains("startNumber=\"1\""), "{mpd}");
}

/// A program published under an archive floor renders that floor's first
/// number as `SegmentTemplate@startNumber`.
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
fn plan_ids_and_starts_are_fixed_for_the_life_of_the_window() {
    let state = state(2);
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![media(1)]);
    drain(&state, vec![gap(2)]);
    drain(&state, vec![media(3)]);
    let mpd = render(&state, DashFlavour::Standard).expect("renders");
    assert_eq!(
        mpd.matches("<Period ").count(),
        1,
        "the gap slid out: {mpd}"
    );
    assert!(mpd.contains("<Period id=\"1\" start=\"PT8S\">"), "{mpd}");
    assert!(mpd.contains("startNumber=\"3\""), "{mpd}");
}

#[test]
fn a_retained_program_keeps_its_period_listed() {
    let replaced = DashState::new(
        NonZeroUsize::new(8).expect("non-zero"),
        PresentationEpoch::of(0, 0, FIRST_SEGMENT_NUMBER, origin()),
        dash_runtime::server::PeriodCursor::default(),
        9,
        &[],
    );
    drain(&replaced, vec![media(1)]);
    let state = DashState::new(
        NonZeroUsize::new(8).expect("non-zero"),
        PresentationEpoch::of(0, 0, FIRST_SEGMENT_NUMBER, origin()).continued(1, 4_000_000_000),
        dash_runtime::server::PeriodCursor::default(),
        2,
        &replaced.window_segments(),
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
    }

    let mpd = render_serving(&state, DashFlavour::Standard, &Retained);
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
    let mpd = render(&state, DashFlavour::Standard).expect("renders");
    assert!(mpd.contains("<Period id=\"1\" start=\"PT4S\">"), "{mpd}");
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
        format_iso8601(origin).expect("renders"),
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
            "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" profiles=\"urn:mpeg:dash:profile:isoff-live:2011\" type=\"dynamic\" minBufferTime=\"PT2S\" availabilityStartTime=\"2023-11-14T22:13:20Z\" publishTime=\"2023-11-14T22:13:20Z\" minimumUpdatePeriod=\"PT0S\" timeShiftBufferDepth=\"PT16S\">\n",
            "  <Period id=\"0\" start=\"PT0S\">\n",
            "    <AdaptationSet id=\"0\" contentType=\"video\" segmentAlignment=\"true\" startWithSAP=\"1\" mimeType=\"video/mp4\">\n",
            "      <InbandEventStream schemeIdUri=\"urn:scte:scte35:2013:bin\"/>\n",
            "      <Role schemeIdUri=\"urn:mpeg:dash:role:2011\" value=\"main\"/>\n",
            "      <Representation id=\"1\" bandwidth=\"280\" mimeType=\"video/mp4\" codecs=\"vp08.00.00.08\" width=\"1280\" height=\"720\">\n",
            "        <SegmentTemplate timescale=\"90000\" startNumber=\"1\" initialization=\"init-$RepresentationID$-1-1.mp4\" media=\"seg-$RepresentationID$-$Number$.m4s\">\n",
            "          <SegmentTimeline>\n",
            "            <S t=\"0\" d=\"360000\"/>\n",
            "          </SegmentTimeline>\n",
            "        </SegmentTemplate>\n",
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
        try_render(&state, |mut request| {
            request.origin = origin;
            request
        })
        .expect("renderable")
        .expect("an MPD")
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

#[test]
fn a_window_of_an_opaque_track_is_no_mpd_and_no_error() {
    let state = state(1);
    state.set_track_specs(vec![teletext_spec(1)]);
    drain(&state, vec![media(1)]);
    assert_eq!(render(&state, DashFlavour::Standard), None);
}

fn mpd_of(xml: &str) -> broadcast_dash::Mpd {
    broadcast_dash::Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash())
        .expect("the MPD parses")
}

fn template_of(
    representation: &broadcast_dash::Representation,
) -> &broadcast_dash::SegmentTemplate {
    representation
        .segment
        .template
        .as_ref()
        .expect("a SegmentTemplate")
}

/// The number, `S@t` and `S@d` of every segment `template` states.
fn numbered(template: &broadcast_dash::SegmentTemplate) -> Vec<(u64, u64, u64)> {
    let listed = test_harness::dash::timeline::listed_segments(template).into_iter();
    listed.map(|s| (s.number, s.t, s.d)).collect()
}

/// The `(t, d)` of every segment a `SegmentTimeline` states.
fn stated(template: &broadcast_dash::SegmentTemplate) -> Vec<(u64, u64)> {
    let numbered = numbered(template).into_iter();
    numbered.map(|(_, t, d)| (t, d)).collect()
}

/// What the fragments of `window`'s segments say, one `(tfdt, spacing)` per
/// segment of `track`: the last segment lasts what its samples last.
fn tfdt_of(entries: &[SegmentEntry], track: u32) -> Vec<(u64, u64)> {
    let spans: Vec<_> = entries
        .iter()
        .map(|entry| {
            isobmff::track_select::segment_track_spans(&entry.bytes, &limits())
                .expect("spans")
                .into_iter()
                .find(|(id, _)| *id == TrackId::new(track))
                .expect("the track")
                .1
        })
        .collect();
    spans
        .iter()
        .enumerate()
        .map(|(at, span)| {
            let lasting = spans
                .get(at + 1)
                .map_or(span.duration, |next| next.start - span.start);
            (span.start, lasting)
        })
        .collect()
}

fn millis(values: &[u64]) -> Vec<Duration> {
    values.iter().map(|ms| Duration::from_millis(*ms)).collect()
}

fn entries_lasting(lasting: &[Duration]) -> Vec<SegmentEntry> {
    let mut at = Duration::ZERO;
    lasting
        .iter()
        .zip(1..)
        .map(|(duration, seq)| {
            let entry = entry_at(seq, at, at, *duration);
            at += *duration;
            entry
        })
        .collect()
}

fn state_with(entries: &[SegmentEntry], capacity: usize) -> DashState {
    let state = state(capacity);
    state.set_track_specs(vec![video_spec(1)]);
    drain(
        &state,
        entries
            .iter()
            .cloned()
            .map(SegmentCursorItem::Segment)
            .collect(),
    );
    state
}

/// Every segment the window lists is stated with its own `tfdt` and real
/// duration, and the numbers the MPD lists are the numbers served, whatever
/// the key frames made the segments last: 2 s that match the target, 3.84 s
/// (two pictures 1.92 s apart against a target of 2 s), 5 s, and an irregular
/// run.
#[test]
fn every_segment_is_stated_as_it_is() {
    let patterns: [(&str, Vec<Duration>); 4] = [
        ("2 s", millis(&[2000; 12])),
        ("3.84 s", millis(&[3840; 12])),
        ("5 s", millis(&[5000; 12])),
        (
            "irregular",
            millis(&[
                1000, 4000, 2400, 5000, 1920, 3000, 2000, 4400, 1000, 3840, 2000, 5000,
            ]),
        ),
    ];
    for (name, lasting) in patterns {
        let entries = entries_lasting(&lasting);
        for flavour in [DashFlavour::Standard, DashFlavour::LowLatency] {
            let state = state_with(&entries, 12);
            let xml = render(&state, flavour).expect("renders");
            let mpd = mpd_of(&xml);
            assert_eq!(mpd.periods.len(), 1, "{name}: {xml}");
            let template = template_of(&mpd.periods[0].adaptation_sets[0].representations[0]);
            assert_eq!(template.multi.duration, None, "{name}: {xml}");
            assert_eq!(template.multi.start_number, Some(1), "{name}: {xml}");
            assert!(
                template
                    .media
                    .as_deref()
                    .is_some_and(|m| m.contains("$Number$")),
                "{name}: {xml}"
            );
            assert_eq!(stated(template), tfdt_of(&entries, 1), "{name}: {xml}");
            let total: Duration = lasting.iter().sum();
            assert_eq!(
                mpd.time_shift_buffer_depth,
                Some(total),
                "{name}: the buffer is what the window spans: {xml}"
            );
        }
    }
}

/// A window that has slid keeps the Period's `@start` and
/// `@presentationTimeOffset`, and names its oldest segment as `startNumber`
/// and its `S@t`.
#[test]
fn a_sliding_window_moves_the_timeline_and_nothing_else() {
    let entries = entries_lasting(&millis(&[5000; 12]));
    let few = state_with(&entries[..6], 4);
    let many = state_with(&entries, 4);
    let period_of = |state: &DashState| {
        let mpd = mpd_of(&render(state, DashFlavour::Standard).expect("renders"));
        let period = mpd.periods[0].clone();
        let template = template_of(&period.adaptation_sets[0].representations[0]).clone();
        (period.id.clone(), period.start, template)
    };
    let (id_a, start_a, a) = period_of(&few);
    let (id_b, start_b, b) = period_of(&many);
    assert_eq!((id_a, start_a), (id_b, start_b));
    assert_eq!(
        a.multi.base.presentation_time_offset,
        b.multi.base.presentation_time_offset
    );
    assert_eq!(
        (a.multi.start_number, stated(&a)[0].0),
        (Some(3), 2 * 5 * u64::from(TIMESCALE))
    );
    assert_eq!(
        (b.multi.start_number, stated(&b)[0].0),
        (Some(9), 8 * 5 * u64::from(TIMESCALE))
    );
}

/// Over 2 000 segments of 3.84 s and of an irregular run the newest segment
/// ends where the wall clock says it does: the MPD neither lags nor leads
/// after a day, which `@duration` did by 1.84 s a segment.
#[test]
fn the_presentation_neither_lags_nor_leads_over_two_thousand_segments() {
    let irregular = millis(&[1000, 4000, 2400, 5000, 1920, 3000, 2000, 4400, 1000, 3840]);
    for lasting in [millis(&[3840]), irregular] {
        let all: Vec<Duration> = lasting.iter().cycle().take(2000).copied().collect();
        let total: Duration = all.iter().sum();
        let entries = entries_lasting(&all);
        let state = state_with(&entries, 2000);
        let xml = render(&state, DashFlavour::Standard).expect("renders");
        let mpd = mpd_of(&xml);
        let template = template_of(&mpd.periods[0].adaptation_sets[0].representations[0]);
        let (t, d) = *stated(template).last().expect("segments");
        assert_eq!(stated(template).len(), 2000);
        assert_eq!(
            Duration::from_secs_f64((t + d) as f64 / f64::from(TIMESCALE)),
            total
        );
        assert_eq!(mpd.time_shift_buffer_depth, Some(total));
    }
}

/// After an outage a Period opens with a short segment, and the one before
/// the break was short as well: the timeline states both, the break's hole is
/// in `Period@start` once, and each Period's media time starts where its first
/// segment's `tfdt` does.
#[test]
fn short_segments_at_a_break_and_the_hole_between_two_periods() {
    let secs = Duration::from_secs;
    let ms = Duration::from_millis;
    let clock = secs(1000);
    let entries = vec![
        entry_at(1, secs(0), secs(0), secs(4)),
        entry_at(2, secs(4), secs(4), ms(1960)),
        {
            let position = secs(4) + ms(1960) + secs(3);
            let mut entry = entry_at(3, position, clock + position, ms(451));
            entry.discontinuous = true;
            entry
        },
        {
            let position = secs(4) + ms(1960) + secs(3) + ms(451);
            entry_at(4, position, clock + position, secs(1))
        },
    ];
    let state = state_with(&entries, 8);
    let xml = render(&state, DashFlavour::Standard).expect("renders");
    let mpd = mpd_of(&xml);
    assert_eq!(mpd.periods.len(), 2, "{xml}");
    let (one, two) = (&mpd.periods[0], &mpd.periods[1]);
    assert_eq!(one.start, Some(Duration::ZERO));
    assert_eq!(one.duration, Some(secs(4) + ms(1960)), "{xml}");
    assert_eq!(two.start, Some(secs(4) + ms(1960) + secs(3)), "{xml}");
    let template = template_of(&two.adaptation_sets[0].representations[0]);
    assert_eq!(
        stated(template),
        [
            (ticks(clock + secs(8) + ms(960)), ticks(ms(451))),
            (ticks(clock + secs(9) + ms(411)), ticks(secs(1))),
        ],
        "{xml}"
    );
    assert_eq!(
        template.multi.base.presentation_time_offset,
        Some(ticks(clock + secs(8) + ms(960))),
        "{xml}"
    );
    assert_eq!(template.multi.start_number, Some(3), "{xml}");
    let first = template_of(&one.adaptation_sets[0].representations[0]);
    assert_eq!(
        stated(first),
        [(0, ticks(secs(4))), (ticks(secs(4)), ticks(ms(1960)))],
        "{xml}"
    );
}

fn aac_spec(track_id: u32) -> TrackSpec {
    const AUDIO_SCALE: u32 = 44_100;
    TrackSpec::new(
        TrackId::new(track_id),
        broadcast_core::timescale::Timescale::try_new(AUDIO_SCALE).expect("timescale"),
        CodecConfig::Aac {
            esds: isobmff::mp4esds::EsdsBox::new(isobmff::mp4esds::ESDescriptor::new(
                1,
                0,
                Some(isobmff::mp4esds::DecoderConfigDescriptor::new(
                    0x40,
                    0x05,
                    false,
                    0,
                    0,
                    0,
                    Some(isobmff::mp4esds::DecoderSpecificInfo::new(vec![0x12, 0x10])),
                )),
                Some(isobmff::mp4esds::SLConfigDescriptor::predefined_two()),
            )),
            channel_count: 2,
            sample_rate: AUDIO_SCALE,
            sample_size: 16,
        },
    )
}

struct ServedByTrack;

impl DashServing for ServedByTrack {
    fn retained_track_specs_at(&self, _: u64, _: SegmentSeq) -> Option<Vec<TrackSpec>> {
        None
    }

    fn serves_tracks(&self) -> bool {
        true
    }
}

/// Sound is stated by its own fragments: its segments last whole AAC frames,
/// 5.0155 s and 4.9921 s against the video's 5 s, it starts 20 ms after the
/// picture, and the Period's media time is the picture's.
#[test]
fn sound_states_its_own_times() {
    const FRAME: u32 = 1024;
    let secs = Duration::from_secs;
    let video_start = secs(10);
    let audio_start = 10 * 44_100 + 882;
    let frames_of = |count: usize| vec![FRAME; count];
    let build = |seq: u32, audio_at: u64, frames: usize| {
        let position = secs(5) * (seq - 1);
        let video_samples = [Sample::new(
            vec![1u8; 8],
            Some(ticks(video_start + position) as i64),
            Some(ticks(video_start + position) as i64),
            Some(u32::try_from(ticks(secs(5))).expect("fits")),
            true,
        )
        .expect("sample")];
        let mut at = audio_at as i64;
        let audio_samples: Vec<Sample> = frames_of(frames)
            .into_iter()
            .map(|d| {
                let sample =
                    Sample::new(vec![2u8; 8], Some(at), Some(at), Some(d), true).expect("sample");
                at += i64::from(d);
                sample
            })
            .collect();
        let bytes = build_media_segment(
            seq,
            &[
                FragmentTrackData::new(
                    TrackId::new(1),
                    ticks(video_start + position),
                    &video_samples,
                ),
                FragmentTrackData::new(TrackId::new(2), audio_at, &audio_samples),
            ],
        )
        .expect("segment");
        SegmentEntry::new(
            bytes,
            SegmentSeq::new(seq),
            secs(5),
            broadcast_core::stage::Instant::from_nanos(position.as_nanos() as u64),
            false,
        )
    };
    let first = build(1, audio_start, 216);
    let second = build(2, audio_start + 216 * u64::from(FRAME), 215);
    let third = build(3, audio_start + 431 * u64::from(FRAME), 216);
    let state = state(8);
    state.set_track_specs(vec![video_spec(1), aac_spec(2)]);
    drain(
        &state,
        [first, second, third]
            .into_iter()
            .map(SegmentCursorItem::Segment)
            .collect(),
    );
    let xml = render_serving(&state, DashFlavour::Standard, &ServedByTrack);
    let mpd = mpd_of(&xml);
    let sets = &mpd.periods[0].adaptation_sets;
    assert_eq!(sets.len(), 2, "{xml}");
    let video = template_of(&sets[0].representations[0]);
    let audio = template_of(&sets[1].representations[0]);
    let picture = ticks(secs(5));
    let rate = u64::from(FRAME);
    assert_eq!(
        stated(video),
        [
            (ticks(video_start), picture),
            (ticks(video_start + secs(5)), picture),
            (ticks(video_start + secs(10)), picture)
        ],
        "{xml}"
    );
    assert_eq!(
        stated(audio),
        [
            (audio_start, 216 * rate),
            (audio_start + 216 * rate, 215 * rate),
            (audio_start + 431 * rate, 216 * rate),
        ],
        "{xml}"
    );
    assert_eq!(
        video.multi.base.presentation_time_offset,
        Some(ticks(video_start))
    );
    assert_eq!(audio.multi.base.presentation_time_offset, Some(10 * 44_100));
}

struct Cutting {
    open: OpenSegment,
    tracks: bool,
}

impl DashServing for Cutting {
    fn retained_track_specs_at(&self, _: u64, _: SegmentSeq) -> Option<Vec<TrackSpec>> {
        None
    }

    fn open_segment(&self) -> Option<OpenSegment> {
        Some(self.open.clone())
    }

    fn serves_tracks(&self) -> bool {
        self.tracks
    }
}

/// The segment after the newest closed one of `state`, holding `held` of video from where the
/// closed ones end.
fn open_for(
    state: &DashState,
    held: Duration,
    generation: Generation,
    discontinuous: bool,
) -> OpenSegment {
    let newest = state.window_segments().pop().expect("a closed segment");
    let at = Duration::from_nanos(newest.end_ns());
    let seq = newest.segment_seq.value() + 1;
    let spans =
        isobmff::track_select::segment_track_spans(&entry_at(seq, at, at, held).bytes, &limits())
            .expect("spans");
    OpenSegment::new(newest.place.number + 1, generation, discontinuous, spans)
}

fn render_cutting(state: &DashState, flavour: DashFlavour, held: Duration) -> String {
    let open = open_for(state, held, Generation::new(1), false);
    render_cutting_open(state, flavour, open, false)
}

fn render_cutting_open(
    state: &DashState,
    flavour: DashFlavour,
    open: OpenSegment,
    tracks: bool,
) -> String {
    render_serving(state, flavour, &Cutting { open, tracks })
}

/// The segments the first `Representation` of `xml` lists.
fn listed(xml: &str) -> Vec<(u64, u64, u64)> {
    representations(xml).remove(0)
}

/// A low-latency MPD lists the segment under way last, as long as the target or, when it
/// holds more, as what it holds and one part more; the closed ones keep their times from one
/// MPD to the next, so nothing a player has been told moves when the open one closes.
#[test]
fn the_segment_under_way_is_listed_last_and_never_stated_shorter_than_it_holds() {
    let secs = Duration::from_secs;
    let lasting = millis(&[5000, 10_000, 4000, 5000, 1920]);
    let mut told: std::collections::BTreeMap<u64, u64> = std::collections::BTreeMap::new();
    for closed in 1..=lasting.len() {
        let entries = entries_lasting(&lasting[..closed]);
        let state = state_with(&entries, 16);
        let end: Duration = lasting[..closed].iter().sum();
        let next = lasting.get(closed).copied().unwrap_or(secs(4));
        for held_ms in (500..=next.as_millis() as u64).step_by(500) {
            let held = Duration::from_millis(held_ms);
            let xml = render_cutting(&state, DashFlavour::LowLatency, held);
            let segments = listed(&xml);
            assert_eq!(segments.len(), closed + 1, "{xml}");
            let (number, t, d) = *segments.last().expect("open segment");
            assert_eq!(number, closed as u64 + 1, "{xml}");
            assert_eq!(t, ticks(end), "{xml}");
            assert!(d >= ticks(TARGET), "{xml}");
            assert!(
                d >= ticks(held),
                "stated {d} ticks, the segment holds {held:?}: {xml}"
            );
            for (number, t, _) in &segments {
                assert_eq!(*told.entry(*number).or_insert(*t), *t, "{xml}");
            }
        }
        let standard = render_cutting(&state, DashFlavour::Standard, secs(1));
        assert_eq!(listed(&standard).len(), closed, "{standard}");
    }
}

/// Over two thousand segments of key frames 1 to 5 s apart, the segment under way starts where
/// the closed ones end: the open-last timeline does not drift from the media.
#[test]
fn the_segment_under_way_starts_at_the_end_of_two_thousand_closed_ones() {
    let irregular = millis(&[1000, 4000, 2400, 5000, 1920, 3000, 2000, 4400, 1000, 3840]);
    let all: Vec<Duration> = irregular.iter().cycle().take(2000).copied().collect();
    let total: Duration = all.iter().sum();
    let state = state_with(&entries_lasting(&all), 2000);
    let xml = render_cutting(&state, DashFlavour::LowLatency, Duration::from_millis(1500));
    let segments = listed(&xml);
    assert_eq!(segments.len(), 2001);
    let (_, t, d) = segments[1999];
    assert_eq!(t + d, ticks(total), "{xml}");
    assert_eq!(segments[2000].1, ticks(total), "{xml}");
}

/// The segments each `Representation` of the first Period of `xml` lists.
fn representations(xml: &str) -> Vec<Vec<(u64, u64, u64)>> {
    mpd_of(xml).periods[0]
        .adaptation_sets
        .iter()
        .flat_map(|set| &set.representations)
        .map(|representation| numbered(template_of(representation)))
        .collect()
}

/// What the Period presents each listed segment at, in seconds: `Period@start` plus its
/// `S@t` less the offset.
fn presented(xml: &str) -> Vec<(u64, f64)> {
    let mpd = mpd_of(xml);
    let period = &mpd.periods[0];
    let representation = &period.adaptation_sets[0].representations[0];
    let template = template_of(representation);
    let offset = template.multi.base.presentation_time_offset.unwrap_or(0);
    let start = period.start.unwrap_or_default().as_secs_f64();
    let scale = f64::from(TIMESCALE);
    numbered(template)
        .into_iter()
        .map(|(number, t, _)| (number, start + (t as f64 - offset as f64) / scale))
        .collect()
}

fn two_track_segment(seq: u32, video_secs: u64, audio: bool) -> SegmentEntry {
    two_track_segment_shifted(seq, video_secs, audio.then_some(0))
}

/// [`two_track_segment`] whose sound starts `audio_shift` ticks from where its time says, when it has any.
fn two_track_segment_shifted(seq: u32, video_secs: u64, audio: Option<i64>) -> SegmentEntry {
    const FRAME: u32 = 1024;
    const AUDIO_SCALE: u64 = 44_100;
    let video_samples = [Sample::new(
        vec![1u8; 8],
        Some(ticks(Duration::from_secs(video_secs)) as i64),
        Some(ticks(Duration::from_secs(video_secs)) as i64),
        Some(u32::try_from(ticks(TARGET)).expect("fits")),
        true,
    )
    .expect("sample")];
    let audio_start = (video_secs * AUDIO_SCALE).saturating_add_signed(audio.unwrap_or(0));
    let mut at = audio_start as i64;
    let audio_samples: Vec<Sample> = (0..172)
        .map(|_| {
            let sample =
                Sample::new(vec![2u8; 8], Some(at), Some(at), Some(FRAME), true).expect("sample");
            at += i64::from(FRAME);
            sample
        })
        .collect();
    let video = FragmentTrackData::new(
        TrackId::new(1),
        ticks(Duration::from_secs(video_secs)),
        &video_samples,
    );
    let sound = FragmentTrackData::new(TrackId::new(2), audio_start, &audio_samples);
    let bytes = if audio.is_some() {
        build_media_segment(seq, &[video, sound])
    } else {
        build_media_segment(seq, &[video])
    }
    .expect("segment");
    SegmentEntry::new(
        bytes,
        SegmentSeq::new(seq),
        TARGET,
        broadcast_core::stage::Instant::from_nanos(
            Duration::from_secs(video_secs).as_nanos() as u64
        ),
        false,
    )
}

fn two_track_state(entries: &[SegmentEntry]) -> DashState {
    let state = state(16);
    state.set_track_specs(vec![video_spec(1), aac_spec(2)]);
    drain(
        &state,
        entries
            .iter()
            .cloned()
            .map(SegmentCursorItem::Segment)
            .collect(),
    );
    state
}

/// The first MPD of a route whose window has slid (it was watched over HLS first): the Period
/// starts where its first listed segment does and the offset is that segment's own time.
#[test]
fn the_first_mpd_after_the_window_slid_presents_each_segment_where_it_is() {
    let entries = entries_lasting(&[TARGET; 8]);
    let state = state(3);
    state.set_track_specs(vec![video_spec(1)]);
    drain(
        &state,
        entries[5..]
            .iter()
            .cloned()
            .map(SegmentCursorItem::Segment)
            .collect(),
    );
    let xml = render(&state, DashFlavour::Standard).expect("renders");
    for (number, at) in presented(&xml) {
        assert_eq!(
            at,
            (number - 1) as f64 * TARGET.as_secs_f64(),
            "{number}: {xml}"
        );
    }
    let mpd = mpd_of(&xml);
    assert_eq!(mpd.time_shift_buffer_depth, Some(TARGET * 3), "{xml}");
}

/// Before the first segment of a Period closes there is nothing to address, so no MPD: one
/// that named segments by `@duration` named some that never existed.
#[test]
fn no_mpd_states_a_period_without_a_closed_segment() {
    let state = state(8);
    state.set_track_specs(vec![video_spec(1)]);
    assert_eq!(render(&state, DashFlavour::Standard), None);
}

/// A track with no sample in the listed segments has no timeline to state, so its set is left
/// out; the other track keeps its own.
#[test]
fn a_track_without_a_sample_in_the_period_is_left_out() {
    let entries = [1, 2, 3].map(|seq| two_track_segment(seq, 4 * u64::from(seq - 1), false));
    let state = two_track_state(&entries);
    let xml = render_serving(&state, DashFlavour::Standard, &ServedByTrack);
    let mpd = mpd_of(&xml);
    assert_eq!(mpd.periods[0].adaptation_sets.len(), 1, "{xml}");
    assert!(!xml.contains("<SegmentTemplate duration"), "{xml}");
}

/// A track missing from the newest closed segments is stated up to its last: nothing is listed
/// that holds none of it, and the segment under way is offered after the newest closed one only
/// to a track that has it.
#[test]
fn the_open_segment_is_numbered_after_the_newest_closed_one_in_every_track() {
    let entries = [
        two_track_segment(1, 0, true),
        two_track_segment(2, 4, true),
        two_track_segment(3, 8, false),
    ];
    let state = two_track_state(&entries);
    let spans = isobmff::track_select::segment_track_spans(
        &two_track_segment(4, 12, true).bytes,
        &limits(),
    )
    .expect("spans");
    let open = OpenSegment::new(4, Generation::new(1), false, spans);
    let xml = render_cutting_open(&state, DashFlavour::LowLatency, open, true);
    let numbers: Vec<u64> = representations(&xml)
        .iter()
        .map(|listed| listed.last().expect("listed").0)
        .collect();
    assert_eq!(numbers, [4, 2], "{xml}");
}

/// A segment under way that belongs to another init generation, opens a new timeline or does not
/// follow the newest closed segment (one closed after the window was read) is not listed.
#[test]
fn the_open_segment_is_listed_only_where_it_belongs() {
    let state = state_with(&entries_lasting(&[TARGET; 3]), 8);
    let held = Duration::from_millis(500);
    let mut closed_meanwhile = open_for(&state, held, Generation::new(1), false);
    closed_meanwhile.number += 1;
    for (open, listed) in [
        (open_for(&state, held, Generation::new(1), false), 4),
        (closed_meanwhile, 3),
        (open_for(&state, held, Generation::new(2), false), 3),
        (open_for(&state, held, Generation::new(1), true), 3),
    ] {
        let said = format!("{open:?}");
        let xml = render_cutting_open(&state, DashFlavour::LowLatency, open, false);
        assert_eq!(representations(&xml)[0].len(), listed, "{said}: {xml}");
    }
}

/// A segment's `S@d` is its own duration; time without media inside it shows as the step to
/// the next `S@t`, and a closed segment's `d` never changes.
#[test]
fn a_hole_shows_in_the_next_start_and_never_in_a_duration() {
    let secs = Duration::from_secs;
    let first = entry_at(1, secs(0), secs(0), secs(4));
    let second = entry_at(2, secs(4), secs(4), secs(4));
    let third = entry_at(3, secs(18), secs(18), secs(4));
    let state = state_with(&[first, second, third], 8);
    let xml = render(&state, DashFlavour::Standard).expect("renders");
    let listed = representations(&xml).remove(0);
    let scale = u64::from(TIMESCALE);
    assert_eq!(
        listed,
        [
            (1, 0, 4 * scale),
            (2, 4 * scale, 4 * scale),
            (3, 18 * scale, 4 * scale)
        ],
        "{xml}"
    );
}

/// The segments without the track, between two with it, share the time between them, so that the
/// second is stated where it is. Where the first holds all of that time (a pulled source whose
/// picture was lost has its sound in one segment), each gets a tick of the first one's end.
#[test]
fn segments_without_the_track_never_move_the_next_one_that_has_it() {
    let second = u64::from(TIMESCALE);
    let without = |seq: u32, at: u64| {
        let mut entry = entry(seq, TARGET, false);
        let lasts = u32::try_from(ticks(TARGET)).expect("fits");
        entry.bytes = segment_bytes(seq, 9, at * second, &[lasts]).into();
        entry
    };
    let secs = Duration::from_secs;
    let of = |seq, at, lasts| entry_at(seq, secs(at), secs(at), secs(lasts));
    for (lasts, next, expected) in [
        (
            10,
            14,
            [
                (2, 4 * second, 10 * second - 2),
                (3, 14 * second - 2, 1),
                (4, 14 * second - 1, 1),
            ],
        ),
        (
            4,
            13,
            [
                (2, 4 * second, 4 * second),
                (3, 8 * second, 4 * second),
                (4, 12 * second, second),
            ],
        ),
        (
            4,
            20,
            [
                (2, 4 * second, 4 * second),
                (3, 8 * second, 4 * second),
                (4, 12 * second, 4 * second),
            ],
        ),
    ] {
        let entries = [
            of(1, 0, 4),
            of(2, 4, lasts),
            without(3, 8),
            without(4, 12),
            of(5, next, 4),
        ];
        let state = state_with(&entries, 8);
        let xml = render(&state, DashFlavour::Standard).expect("renders");
        let listed = representations(&xml).remove(0);
        assert_eq!(listed[1..4], expected, "{xml}");
        assert_eq!(listed[4], (5, next * second, 4 * second), "{xml}");
    }
}

/// A segment whose time goes back, or that lasts nothing, costs the listing the segments
/// before it, not the MPD.
#[test]
fn one_bad_segment_does_not_take_the_mpd_with_it() {
    let secs = Duration::from_secs;
    let empty = {
        let bytes = segment_bytes(3, 1, ticks(secs(8)), &[0]);
        SegmentEntry::new(
            bytes,
            SegmentSeq::new(3),
            secs(4),
            broadcast_core::stage::Instant::from_nanos(secs(8).as_nanos() as u64),
            false,
        )
    };
    let backwards = entry_at(2, secs(4), secs(0), secs(4));
    let entries = [
        entry_at(1, secs(0), secs(8), secs(4)),
        backwards,
        empty,
        entry_at(4, secs(12), secs(12), secs(4)),
        entry_at(5, secs(16), secs(16), secs(4)),
    ];
    let state = state_with(&entries, 8);
    let xml = render(&state, DashFlavour::Standard).expect("renders");
    let numbers: Vec<u64> = representations(&xml)[0]
        .iter()
        .map(|(n, _, _)| *n)
        .collect();
    assert_eq!(numbers, [4, 5], "{xml}");
}

/// More segments than the limit allows `S` entries to state: the newest are stated.
#[test]
fn a_timeline_over_the_limit_states_the_newest_segments() {
    let lasting = millis(&(0..40).map(|i| 1000 + i * 37).collect::<Vec<_>>());
    let state = state_with(&entries_lasting(&lasting), 64);
    let limits = test_harness::limits::dash().with_max_timeline_entries(10);
    let xml = render_with(&state, &limits, None, |request| request)
        .expect("renderable")
        .expect("an MPD");
    let numbers: Vec<u64> = representations(&xml)[0]
        .iter()
        .map(|(n, _, _)| *n)
        .collect();
    assert_eq!(numbers, (31..=40).collect::<Vec<_>>(), "{xml}");
}

/// `publishTime` is what the caller says: the time the document is rendered.
#[test]
fn publish_time_is_the_callers() {
    let state = state_with(&entries_lasting(&[TARGET; 2]), 4);
    let published = whole_second(origin().as_second() + 7);
    let xml = try_render(&state, |request| request.with_published(published))
        .expect("renderable")
        .expect("an MPD");
    assert_eq!(publish_time_of(&xml), "2023-11-14T22:13:27Z", "{xml}");
}

/// One tick of overlap between two segments of a track costs none of the older segments.
#[test]
fn a_tick_of_overlap_in_a_track_keeps_its_older_segments() {
    let entries = [(1, 0), (2, 0), (3, -273_i64), (4, 0)]
        .map(|(seq, shift)| two_track_segment_shifted(seq, 4 * u64::from(seq - 1), Some(shift)));
    let state = two_track_state(&entries);
    let xml = render_serving(&state, DashFlavour::Standard, &ServedByTrack);
    for set in representations(&xml) {
        assert_eq!(set.first().map(|(number, ..)| *number), Some(1), "{xml}");
        assert_eq!(set.len(), 4, "{xml}");
    }
}

/// The segment under way is stated for each track as long as that track's own samples in it, not
/// as the whole segment holds: a track that came late states the target, not the other's time.
#[test]
fn the_segment_under_way_is_stated_for_each_track_by_what_it_holds_of_it() {
    let entries = [
        two_track_segment(1, 0, true),
        two_track_segment(2, 4, true),
        two_track_segment(3, 8, true),
    ];
    let state = two_track_state(&entries);
    let mut spans = isobmff::track_select::segment_track_spans(
        &two_track_segment(4, 12, true).bytes,
        &limits(),
    )
    .expect("spans");
    spans[0].1.duration = 9 * u64::from(TIMESCALE);
    spans[1].1.duration = 44_100;
    let open = OpenSegment::new(4, Generation::new(1), false, spans);
    let xml = render_cutting_open(&state, DashFlavour::LowLatency, open, true);
    let open_of = |listed: &Vec<(u64, u64, u64)>| listed.last().expect("listed").2;
    let [video, sound]: [Vec<(u64, u64, u64)>; 2] =
        representations(&xml).try_into().expect("two tracks");
    assert!(open_of(&video) >= 9 * u64::from(TIMESCALE), "{xml}");
    assert_eq!(open_of(&sound), 4 * 44_100, "{xml}");
}

/// While the window is not full its depth is what it will hold, not the little it holds now: a
/// player that read the span would see a live edge older than the clock. Segments longer than the
/// target can span more than that before the window is full; once it is, the depth is their span.
#[test]
fn the_buffer_depth_covers_the_segments_listed_and_a_window_still_filling() {
    let lasting = millis(&[5000, 10_000, 4000, 5000, 1920]);
    let long = millis(&[12_000; 4]);
    for (closed, capacity, depth) in [
        (&lasting[..1], 8, TARGET * 8),
        (&lasting[..3], 8, TARGET * 8),
        (&long[..], 5, TARGET * 12),
        (&lasting[..], 3, lasting[2..].iter().sum()),
    ] {
        let state = state_with(&entries_lasting(closed), capacity);
        for flavour in [DashFlavour::Standard, DashFlavour::LowLatency] {
            let xml = render(&state, flavour).expect("renders");
            assert_eq!(
                mpd_of(&xml).time_shift_buffer_depth,
                Some(depth),
                "{closed:?} closed, window of {capacity}: {xml}"
            );
        }
    }
}

/// A player may not be asked to stay further behind than the buffer reaches.
#[test]
fn the_buffer_depth_covers_the_suggested_delay() {
    let state = state_with(&entries_lasting(&[TARGET]), 1);
    let xml = render_cutting(&state, DashFlavour::LowLatency, Duration::from_secs(30));
    let mpd = mpd_of(&xml);
    assert_eq!(
        mpd.suggested_presentation_delay,
        Some(Duration::from_secs(34))
    );
    assert_eq!(
        mpd.time_shift_buffer_depth, mpd.suggested_presentation_delay,
        "{xml}"
    );
}

/// A replaced program whose segments have expired leaves a short window behind, not one that is
/// filling for the first time.
#[test]
fn a_window_that_lost_its_replaced_segments_is_not_filling_again() {
    let state = DashState::new(
        NonZeroUsize::new(8).expect("non-zero"),
        PresentationEpoch::of(0, 0, FIRST_SEGMENT_NUMBER, origin()).continued(20, 80_000_000_000),
        dash_runtime::server::PeriodCursor::default(),
        2,
        &[],
    );
    state.set_track_specs(vec![video_spec(1)]);
    drain(&state, vec![media(1), media(2)]);
    let xml = render(&state, DashFlavour::Standard).expect("renders");
    assert_eq!(
        mpd_of(&xml).time_shift_buffer_depth,
        Some(TARGET * 2),
        "{xml}"
    );
}

/// A list of closed segments says nothing about the next one: the only update period that is
/// always true is none (ISO/IEC 23009-1 §5.4.1), and a low-latency player asks at each part.
#[test]
fn the_standard_mpd_may_change_at_any_time_and_the_low_latency_one_at_each_part() {
    let state = state_with(&entries_lasting(&[TARGET; 3]), 8);
    let standard = mpd_of(&render(&state, DashFlavour::Standard).expect("renders"));
    assert_eq!(standard.minimum_update_period, Some(Duration::ZERO));
    let low = mpd_of(&render(&state, DashFlavour::LowLatency).expect("renders"));
    assert_eq!(low.minimum_update_period, Some(PART));
}

/// The low-latency MPD asks a player to stay as far behind as the segment under way is long and
/// the part lead it is offered at, and more as the segment grows; the standard one asks nothing.
#[test]
fn the_low_latency_mpd_suggests_a_delay_that_follows_the_segment_under_way() {
    let state = state_with(&entries_lasting(&[TARGET; 3]), 8);
    let lead = TARGET - PART;
    let secs = Duration::from_secs;
    for (held, open) in [(secs(1), TARGET), (secs(7), secs(7) + PART)] {
        let xml = render_cutting(&state, DashFlavour::LowLatency, held);
        assert_eq!(
            mpd_of(&xml).suggested_presentation_delay,
            Some(open + lead),
            "{held:?}: {xml}"
        );
    }
    let standard = render_cutting(&state, DashFlavour::Standard, secs(1));
    assert_eq!(
        mpd_of(&standard).suggested_presentation_delay,
        None,
        "{standard}"
    );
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
