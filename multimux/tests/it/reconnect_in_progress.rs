//! After a source reconnect the origin's numbering continues above the old
//! one (the Media Sequence offset), and the part and in-progress-segment
//! requests of a viewer still resolve (R11-h, #4711). Driven over the real
//! axum router with the route replaced the way a reconnect replaces it.

use crate::support::origin::{body_bytes, get};
use axum::Router;
use axum::http::StatusCode;
use media_plane::ProgramId;
use multimux::origin::{AppState, router};
use multimux::output::Output;
use multimux::output::hls::HlsOutput;
use multimux::output::ll_dash::LlDashOutput;
use multimux::route::{RouteConfig, RouteHandle};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use transmux::ll_hls::{PartInfo, SegmentInfo};

const STREAM: &str = "cam";
const PROGRAM: ProgramId = ProgramId::new(0);

async fn fetch(app: &Router, uri: &str) -> axum::response::Response {
    app.clone().oneshot(get(uri)).await.expect("response")
}

fn part(seq: u32, idx: u32) -> PartInfo {
    PartInfo::new(
        vec![0x10 + idx as u8; 4],
        Duration::from_millis(500),
        seq,
        broadcast_hls::PartIndex::new(idx),
    )
    .with_independent(idx == 0)
}

fn segment(seq: u32) -> SegmentInfo {
    SegmentInfo::new(vec![0x20 + seq as u8; 8], Duration::from_secs(4), seq).with_part_count(2)
}

#[tokio::test]
async fn parts_and_the_in_progress_segment_resolve_after_a_reconnect() {
    let route = Arc::new(RouteHandle::new(
        RouteConfig::default()
            .with_target_duration(Duration::from_secs(4))
            .with_part_target(Duration::from_millis(500))
            .with_window_segments(8),
    ));
    let first = route.publish_new_program(PROGRAM);
    route.set_init(PROGRAM, vec![0xAA; 8]);
    for seq in 1..=12 {
        route.add_segment(PROGRAM, segment(seq)).expect("segment");
    }
    route.release_program(PROGRAM, &first);
    route.publish_new_program(PROGRAM);
    route.set_init(PROGRAM, vec![0xAA; 8]);
    route.add_segment(PROGRAM, segment(1)).expect("segment");
    route.add_part(PROGRAM, part(2, 0));
    route.add_part(PROGRAM, part(2, 1));

    let mut streams = HashMap::new();
    streams.insert(
        STREAM.to_string(),
        (
            Arc::clone(&route),
            vec![
                Arc::new(HlsOutput::low_latency("media.m3u8")) as Arc<dyn Output>,
                Arc::new(LlDashOutput) as Arc<dyn Output>,
            ],
        ),
    );
    let app = router(Arc::new(AppState::new(streams)));

    let response = fetch(&app, &format!("/{STREAM}/media.m3u8")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let playlist = String::from_utf8(body_bytes(response).await).expect("utf-8 playlist");
    let sequence: u64 = playlist
        .lines()
        .find_map(|l| l.strip_prefix("#EXT-X-MEDIA-SEQUENCE:"))
        .and_then(|v| v.parse().ok())
        .expect("a media sequence");
    assert!(
        sequence > 3,
        "the numbering continues above the old route: {playlist}"
    );

    let part_uri = playlist
        .lines()
        .find_map(|l| l.split_once("URI=\"part-").map(|(_, r)| r))
        .and_then(|r| r.split('"').next())
        .map(|r| format!("part-{r}"))
        .expect("a part the playlist lists");
    let response = fetch(&app, &format!("/{STREAM}/{part_uri}")).await;
    assert_eq!(response.status(), StatusCode::OK, "{part_uri}");
    assert_eq!(body_bytes(response).await.len(), 4);

    let in_progress = part_uri
        .replacen("part-", "seg-", 1)
        .rsplit_once('.')
        .and_then(|(head, _)| head.rsplit_once('.').map(|(h, _)| format!("{h}.m4s")))
        .expect("a segment name");
    let response = fetch(&app, &format!("/{STREAM}/{in_progress}")).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "the in-progress segment {in_progress} streams after a reconnect"
    );
}
