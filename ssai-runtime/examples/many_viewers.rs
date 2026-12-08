//! Serve one live playlist to many viewers, some of them in an ad break:
//! render the shared playlist once with `SessionPlaylistBase` and splice each
//! viewer's interstitial tag in, then resume, end and expire their breaks on
//! the caller's clock.
//!
//! Run with: `cargo run -p ssai-runtime --example many_viewers`

use std::time::Duration;

use broadcast_common::clock33::Clock33;
use broadcast_core::stage::Instant;
use broadcast_hls::{DecimalSeconds, MediaPlaylist, MediaSegment};
use ssai_runtime::{
    AdBreakDecision, AssetSource, BreakState, InterstitialDateRange, SessionLimits,
    SessionPlaylistBase, SessionStore, SnapMode, condition_splice_point,
};

const TOLERANCE: Duration = Duration::from_millis(100);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut base = MediaPlaylist {
        target_duration: 6,
        ..Default::default()
    };
    for (i, pdt) in ["2026-08-09T19:25:04.000Z", "2026-08-09T19:25:10.000Z"]
        .iter()
        .enumerate()
    {
        base.segments.push(MediaSegment {
            duration: DecimalSeconds::new(6.0)?,
            uri: format!("main{i}.ts"),
            pre_tags: vec![format!("#EXT-X-PROGRAM-DATE-TIME:{pdt}")],
            ..Default::default()
        });
    }
    let shared = SessionPlaylistBase::new(&base)?;

    let boundaries = [Clock33::try_new(540_000)?, Clock33::try_new(1_080_000)?];
    let entered = condition_splice_point(Clock33::try_new(541_000)?, &boundaries, TOLERANCE)?;
    let resumed = condition_splice_point(Clock33::try_new(1_079_500)?, &boundaries, TOLERANCE)?;

    let mut uri_break = AdBreakDecision::single_asset("break-7", "https://ads.example/a.m3u8");
    uri_break.snap = vec![SnapMode::Out];
    let list_break = AdBreakDecision {
        asset: AssetSource::List("https://ads.example/list.json".to_string()),
        ..AdBreakDecision::single_asset("break-7b", "")
    };

    let mut sessions = SessionStore::new(
        SessionLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_sessions(1024)
            .with_max_decision_items(16)
            .with_max_decision_text_bytes(4096),
    );
    sessions.advance(Instant::from_millis(1_000));
    sessions.begin_break("viewer-a", BreakState::new(uri_break, entered))?;
    sessions.begin_break("viewer-b", BreakState::new(list_break, entered))?;

    for viewer in ["viewer-a", "viewer-b", "viewer-c"] {
        let tag = sessions.get(viewer).map(|state| {
            InterstitialDateRange::from_decision(
                &state.decision,
                "2026-08-09T19:25:10.000Z",
                Some(6.0),
            )
        });
        let mut text = String::new();
        shared.render_into(&mut text, tag.as_ref())?;
        let line = text.lines().find(|l| l.starts_with("#EXT-X-DATERANGE"));
        println!("{viewer}: {}", line.unwrap_or("(no break)"));
        if let Some(line) = line {
            let back = InterstitialDateRange::parse_tag_line(line)?;
            assert_eq!(Some(back), tag);
        }
    }

    sessions.advance(Instant::from_millis(7_000));
    sessions.resume("viewer-a", resumed)?;
    println!(
        "viewer-a resumed: {}",
        sessions.get("viewer-a").is_some_and(BreakState::is_resumed)
    );
    let ended = sessions.end("viewer-a");
    println!("viewer-a ended: {}", ended.is_some());

    sessions.advance(Instant::from_millis(70_000));
    let expired = sessions.expire_idle(Duration::from_secs(60));
    println!("expired idle sessions: {expired}, left: {}", sessions.len());
    assert!(sessions.is_empty());
    Ok(())
}
