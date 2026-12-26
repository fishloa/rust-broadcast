//! #5224: an ingest upload that is quiet for longer than
//! `TakeoverTimings::max_silence` is not cut while its session runs: another
//! upload of the track is refused, and the first one goes on.

use std::sync::Arc;
use std::time::Duration;

use dash_runtime::ingest::takeover::TakeoverTimings;
use media_plane::ingress::HandshakePolicy;
use multimux::route::{RouteConfig, RouteHandle};
use multimux::source::dashif_ingest::{DashifIngestRoute, run_dashif_ingest};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use transmux::FragmentTrackData;
use transmux::pipeline::{build_init_segment, build_media_segment};

const QUIET: Duration = Duration::from_millis(300);
const CEILING: Duration = Duration::from_secs(20);

async fn post(address: &str, path: &str, body: &[u8]) -> TcpStream {
    let mut stream = TcpStream::connect(address).await.expect("connect");
    let head = format!(
        "POST /live/{path} HTTP/1.1\r\nHost: {address}\r\nTransfer-Encoding: chunked\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).await.expect("head");
    chunk(&mut stream, body).await;
    stream
}

async fn chunk(stream: &mut TcpStream, body: &[u8]) {
    let size = format!("{:X}\r\n", body.len());
    let whole = [size.as_bytes(), body, b"\r\n"].concat();
    stream.write_all(&whole).await.expect("chunk");
}

async fn finish(mut stream: TcpStream) -> String {
    let _ = stream.write_all(b"0\r\n\r\n").await;
    let mut status = [0; 12];
    tokio::time::timeout(CEILING, stream.read_exact(&mut status))
        .await
        .expect("an answer in time")
        .expect("an answer");
    String::from_utf8_lossy(&status[9..]).into_owned()
}

#[tokio::test]
async fn a_quiet_upload_goes_on() {
    let ts = test_fixtures::read("ts/h264-aac.ts");
    let media = test_harness::collect::media_from_ts(&ts[..]).expect("demux");
    let track = &media.tracks[0];
    let init =
        build_init_segment(std::slice::from_ref(&track.spec), media.movie_timescale).expect("init");
    let segment = |number: u32| {
        let time = track.start_decode_time + u64::from(number) * 4 * 3600;
        let data = FragmentTrackData::new(track.spec.track_id, time, &track.samples[..4]);
        build_media_segment(number, &[data]).expect("segment")
    };
    let mpd = "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"dynamic\" \
        minBufferTime=\"PT1S\" profiles=\"urn:mpeg:dash:profile:isoff-live:2011\"><Period \
        id=\"1\"><AdaptationSet mimeType=\"video/mp4\"><SegmentTemplate duration=\"1\" \
        initialization=\"$RepresentationID$/init.mp4\" media=\"$RepresentationID$/$Number$.m4s\"/>\
        <Representation id=\"v\" bandwidth=\"1\"/></AdaptationSet></Period></MPD>";

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address").to_string();
    let timings = TakeoverTimings::for_profile(broadcast_core::Profile::Server)
        .with_min_silence(QUIET)
        .with_max_silence(QUIET);
    let route =
        DashifIngestRoute::with_listener("cam", listener, "/live").with_takeover_timings(timings);
    let handle = Arc::new(RouteHandle::new(RouteConfig::default()));
    let server = tokio::spawn(async move {
        let handshake =
            HandshakePolicy::establish_by(broadcast_core::stage::Instant::from_nanos(u64::MAX));
        run_dashif_ingest(
            &route,
            test_harness::plane::trunk_config(),
            handshake,
            &handle,
        )
        .await
    });

    for (path, body) in [("live.mpd", mpd.as_bytes()), ("v/init.mp4", &init)] {
        assert_eq!(finish(post(&address, path, body).await).await, "200");
    }
    let mut quiet = post(&address, "v/1.m4s", &segment(1)).await;
    tokio::time::sleep(3 * QUIET).await;
    let other = post(&address, "v/2.m4s", &segment(2)).await;
    assert_eq!(finish(other).await, "409");
    chunk(&mut quiet, &segment(2)).await;
    assert_eq!(finish(quiet).await, "200");
    server.abort();
}
