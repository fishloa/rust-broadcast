//! Independent oracles for the DASH inband SCTE-35 `emsg` injection (#969,
//! audit run 7 W9/E): the boxes `crate::origin::resource` splices into a
//! served fMP4 segment must be readable by **`mp4dump`** (Bento4) *and* the
//! `message_data` of each box must decode, with the independent
//! **`scte35-splice`** parser, back to the exact SCTE-35 section published.
//!
//! Drives the REAL production segmenting path — `ProgramSegmenter::pump`
//! (where `note_segment_start` records each segment's source-clock start) —
//! over real samples with a **non-zero PTS origin**, then serves the segment
//! over a real loopback HTTP socket and inspects the returned bytes.
//!
//! Skips cleanly when `mp4dump` is not on `PATH`.

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;
use multimux::route::RouteConfig;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use test_harness::values::timescale;

use broadcast_core::Parse;
use media_plane::ProgramId;
use media_plane::segmenter::ProgramSegmenter;
use media_plane::trunk::{EventAnchor, RetentionClass, Trunk};
use multimux::origin::{AppState, router};
use multimux::output::Output;
use multimux::output::hls::HlsOutput;
use multimux::route::RouteHandle;
use scte35_splice::SpliceInfoSection;
use timed_metadata::MediaTime;
use transmux::pipeline::{CodecConfig, Sample, TrackSpec};

const TARGET_DURATION: Duration = Duration::from_secs(1);
const TRACK_ID: u32 = 1;
const TIMESCALE: Timescale = broadcast_core::timescale!(90_000);
const FRAME_DUR: u32 = TIMESCALE.get() / 30;
const SYNC_INTERVAL: u32 = 15;

fn splice_insert() -> Vec<u8> {
    test_fixtures::read("scte35/splice-insert-2002.bin")
}

fn mp4dump_available() -> bool {
    std::process::Command::new("mp4dump")
        .arg("--version")
        .output()
        .is_ok()
}

/// Require an external oracle tool. A missing tool is a HARD FAILURE unless
/// `MULTIMUX_ALLOW_ORACLE_SKIP=1` is set in the environment — a silent skip
/// would let this oracle test pass without ever running the oracle (issue
/// #1083, item 5). The escape hatch exists only for environments that cannot
/// install the tool. Returns whether the oracle is present and must run.
fn assert_oracle(tool: &str) -> bool {
    let present = match tool {
        "mp4dump" => mp4dump_available(),
        other => panic!("no availability probe for oracle {other}"),
    };
    if present {
        return true;
    }
    if std::env::var("MULTIMUX_ALLOW_ORACLE_SKIP").as_deref() == Ok("1") {
        eprintln!(
            "SKIP: {tool} not on PATH (MULTIMUX_ALLOW_ORACLE_SKIP=1). This oracle did NOT run."
        );
        return false;
    }
    panic!(
        "required oracle tool `{tool}` is not on PATH. Install it, or set MULTIMUX_ALLOW_ORACLE_SKIP=1 to skip this oracle explicitly."
    );
}

fn track_spec() -> TrackSpec {
    let sprop = "Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==";
    let config = transmux::avc_config_from_sprop(sprop).expect("valid sprop");
    TrackSpec::new(
        TrackId::new(TRACK_ID),
        TIMESCALE,
        CodecConfig::Avc {
            config,
            width: 64,
            height: 64,
        },
    )
}

fn sample_at(pts: i64, is_sync: bool) -> Sample {
    let nal = [0x65u8, 0xAA, (pts % 256) as u8];
    let mut data = (nal.len() as u32).to_be_bytes().to_vec();
    data.extend_from_slice(&nal);
    Sample::new(data, Some(pts), Some(pts), Some(FRAME_DUR), is_sync).expect("valid timing")
}

/// Build a real trunk filled with `frames` samples starting at `pts_origin`,
/// driven through the production `ProgramSegmenter::pump`.
fn build_real_trunk(pts_origin: i64, frames: u32) -> (Arc<RouteHandle>, Arc<Trunk>) {
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(std::num::NonZeroUsize::new(4096).unwrap())
            .with_sparse_capacity(std::num::NonZeroUsize::new(64).unwrap())
            .with_segment_capacity(std::num::NonZeroUsize::new(64).unwrap())
            .with_event_capacity(std::num::NonZeroUsize::new(64).unwrap())
            .with_part_capacity(std::num::NonZeroUsize::new(64).unwrap()),
    );
    let writer = trunk.writer().expect("trunk writer");
    writer.set_tracks(vec![track_spec()]);

    let route = RouteHandle::new(
        RouteConfig::default()
            .with_target_duration(TARGET_DURATION)
            .with_part_target(std::time::Duration::from_millis(200))
            .with_window_segments(8),
    );
    // Publish the program into a route's serving state FIRST, so its
    // `HlsOrigin` subscribes from the backlog and observes every segment the
    // segmenter below produces — otherwise its live-edge cursor starts after
    // the segments already written and serves them via the in-progress
    // (chunked) path instead of the resource path that injects emsg.
    route.publish_program(ProgramId::new(0), Arc::clone(&trunk));

    let mut segmenter = ProgramSegmenter::try_new_with_siblings(
        &trunk,
        route.segmenter_config(),
        route.as_ref(),
        broadcast_core::stage::Instant::ZERO,
    )
    .0
    .expect("segmenter");

    for i in 0..frames {
        let pts = pts_origin + i64::from(i) * i64::from(FRAME_DUR);
        writer.publish(
            TrackId::new(TRACK_ID),
            RetentionClass::Timed,
            sample_at(pts, i % SYNC_INTERVAL == 0),
        );
    }
    multimux::source::segment::pump_segmenter(
        &mut segmenter,
        ProgramId::new(0),
        &trunk,
        &route,
        broadcast_core::stage::Instant::ZERO,
    );
    segmenter.flush(broadcast_core::stage::Instant::ZERO);
    (Arc::new(route), trunk)
}

/// Serve `trunk`'s `seg-{TRACK_ID}-{seq}.m4s` over a real loopback socket.
async fn fetch_segment(route: Arc<RouteHandle>, seq: u32) -> Vec<u8> {
    let mut streams = HashMap::new();
    streams.insert(
        "live".to_string(),
        (
            route,
            vec![Arc::new(HlsOutput::default()) as Arc<dyn Output>],
        ),
    );
    let app = router(Arc::new(AppState::new(streams)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = crate::support::http::client();
    let resp = client
        .get(format!("http://{addr}/live/seg-{TRACK_ID}-{seq}.m4s"))
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .expect("fetch segment");
    assert_eq!(resp.status(), reqwest::StatusCode::OK, "segment must serve");
    let bytes = resp.bytes().await.expect("bytes").to_vec();
    server.abort();
    bytes
}

fn parse_emsg_boxes(bytes: &[u8]) -> Vec<isobmff::emsg::EmsgBox<'_>> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 8 <= bytes.len() {
        let size =
            u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]) as usize;
        if size < 8 || i + size > bytes.len() {
            break;
        }
        if &bytes[i + 4..i + 8] == b"emsg"
            && let Ok(e) = isobmff::emsg::EmsgBox::parse(&bytes[i..i + size])
        {
            out.push(e);
        }
        i += size;
    }
    out
}

#[tokio::test]
async fn served_segment_carries_a_decodable_emsg_with_a_nonzero_pts_origin() {
    let run_mp4dump = assert_oracle("mp4dump");
    // A deliberately NON-ZERO PTS origin: the segment start must be anchored
    // to the real source clock, not to a 0-based internal timeline.
    const PTS_ORIGIN: i64 = 5 * 90_000; // 5 s in

    let (route, trunk) = build_real_trunk(PTS_ORIGIN, 90);

    let writer = trunk.writer().expect("trunk writer");
    let mut timeline = timed_metadata::Timeline::default();
    let ev = timeline
        .push_scte35(&splice_insert())
        .expect("parse splice");
    let declared_id = ev.id.expect("a splice_insert has an event id");
    writer.publish_event(
        ev,
        EventAnchor::Media(MediaTime::from_90khz_ticks(PTS_ORIGIN as u64)),
    );
    let last = trunk.last_closed_segment().expect("a segment closed");

    let attributed: Vec<u32> = (1..=last.value())
        .filter(|seq| {
            !trunk
                .events_in_segment(media_plane::ids::SegmentSeq::new(*seq))
                .is_empty()
        })
        .collect();
    assert_eq!(
        attributed,
        vec![1],
        "the event at the PTS origin must attribute to segment 1 only, got {attributed:?}"
    );

    let bytes = fetch_segment(Arc::clone(&route), 1).await;

    // mp4dump (independent) must see the box, between styp and moof. The
    // independent scte35-splice decode below runs regardless.
    if run_mp4dump {
        let dir = test_fixtures::process::scratch_dir("multimux-emsg-e2e");
        let file = dir.join("seg.m4s");
        std::fs::write(&file, &bytes).expect("write");
        let dump = std::process::Command::new("mp4dump")
            .args(["--verbosity", "2"])
            .arg(file.to_str().expect("path"))
            .output()
            .expect("mp4dump");
        let _ = std::fs::remove_dir_all(&dir);
        let text = String::from_utf8_lossy(&dump.stdout).into_owned();
        assert!(
            text.contains("[emsg]"),
            "mp4dump must see the emsg box: {text}"
        );
        let styp = text.find("[styp]").expect("styp");
        let emsg = text.find("[emsg]").expect("emsg");
        let moof = text.find("[moof]").expect("moof");
        assert!(
            styp < emsg && emsg < moof,
            "emsg must sit between styp and moof: {text}"
        );
    }

    // `message_data` must decode (with the INDEPENDENT `scte35-splice`
    // parser) back to the exact source section.
    let boxes = parse_emsg_boxes(&bytes);
    assert_eq!(boxes.len(), 1, "exactly one emsg box");
    let box0 = &boxes[0];
    assert_eq!(box0.scheme_id_uri, "urn:scte:scte35:2013:bin");
    assert_eq!(
        box0.id, declared_id,
        "the declared splice_event_id is kept verbatim"
    );
    assert_eq!(
        box0.message_data,
        splice_insert().as_slice(),
        "message_data must be the source section, byte-for-byte"
    );
    let reparsed = SpliceInfoSection::parse(box0.message_data).expect("independent parse");
    assert_eq!(
        reparsed,
        SpliceInfoSection::parse(&splice_insert()).expect("source parse"),
        "the message_data must decode to the source section"
    );

    // `presentation_time` is the event's media presentation time on the
    // movie timeline of the track carrying the box — the same timeline as
    // the samples of its segment (ANSI/SCTE 214-1:2024 §7.7.3(3),
    // `private/specs-verified/scte/dash/scte-214-1-2024.md`; ISO/IEC 23009-1
    // §5.10.3.3.4): the segment's start on the served timeline plus the
    // event's distance from the segment's source start. The event is
    // anchored at the source PTS origin, which is the segment's own source
    // start, so it sits at the segment's start: 0 on the served timeline,
    // NOT the source PTS origin (that would fire a player whose Period
    // starts at 0 at 5 s).
    let pt = match box0.presentation_time {
        isobmff::emsg::PresentationTime::Absolute(t) => t,
        other => panic!("expected an absolute presentation time, got {other:?}"),
    };
    assert_eq!(
        pt, 0,
        "presentation_time must be the event's time on the served timeline, not the source PTS origin"
    );
    assert_eq!(
        box0.timescale,
        Some(timescale(90_000)),
        "the emsg timescale is the carrying track's 90 kHz timescale"
    );
}
