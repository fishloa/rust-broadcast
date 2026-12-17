//! Issue #5020: RTSP push stamps every frame with its own RTP timestamp.
//!
//! The push used to set the RTP timestamp once at RECORD, so every pushed
//! packet carried the same value. Here a committed real capture (H.264 + AAC)
//! is pushed through the real `PushTransportEgress<RtspTransport>` to a
//! loopback RTSP record peer, and the interleaved RTP packets are read back
//! from the wire:
//!
//! - the first RTP timestamp equals the connection's random initial offset,
//!   read back from the zero-length RTCP sender report sent at RECORD
//!   (RFC 3550 §5.1);
//! - per track, each frame's RTP timestamp equals the initial offset plus the
//!   sample's presentation time rescaled to the 90 kHz payload clock
//!   (RFC 2250 §2), so consecutive frames advance by the rescaled source PTS
//!   deltas;
//! - a frame whose presentation time crosses 2^32 ticks wraps the timestamp
//!   modulo 2^32.

use std::time::Duration;

use broadcast_core::Parse as _;
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::{Rounding, Timescale, rescale_i64};
use media_plane::PushEgress;
use media_plane::SampleCursorItem;
use multimux::push::{PushTransport, PushTransportEgress, RtspTransport, RtspTransportConfig};
use rtp_packet::RtpPacket;
use rtp_packet::rtcp::SenderReport;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use transmux::ir::Sample;

/// Bound on the loopback handshake and push, so a wiring bug fails rather
/// than hangs.
const GUARD: Duration = Duration::from_secs(20);

/// The 90 kHz RTP payload clock of an MPEG-2 TS payload (RFC 2250 §2).
const RTP_CLOCK: Timescale = broadcast_core::timescale!(90_000);

/// A 2^32-tick RTP timestamp space, as an `i64` span for the wrap frame.
const RTP_TIMESTAMP_SPACE: i64 = 1 << 32;

/// The wrap frame shows one second past the 2^32 boundary.
const WRAP_FRAME_SPAN: i64 = RTP_CLOCK.get() as i64;

/// One interleaved frame captured from the push socket.
struct Frame {
    channel: u8,
    payload: Vec<u8>,
}

/// Parse one complete request out of `buf`; returns its method and `CSeq`,
/// or `None` when `buf` does not hold a whole request yet.
fn take_request(buf: &mut Vec<u8>) -> Option<(String, String)> {
    let end = buf.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let body_len = head
        .lines()
        .find_map(|l| {
            let (name, value) = l.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0);
    if buf.len() < end + 4 + body_len {
        return None;
    }
    buf.drain(..end + 4 + body_len);
    let method = head.split_whitespace().next()?.to_string();
    let cseq = head
        .lines()
        .find_map(|l| l.strip_prefix("CSeq:").map(|v| v.trim().to_string()))
        .unwrap_or_else(|| "1".to_string());
    Some((method, cseq))
}

/// A loopback RTSP record peer: answers OPTIONS/ANNOUNCE/SETUP/RECORD 200 and
/// sends every interleaved `$` frame it reads back over `frames`.
async fn scripted_record_peer(listener: TcpListener, frames: mpsc::Sender<Frame>) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let Ok((mut sock, _)) = listener.accept().await else {
        return;
    };
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; 8192];
    loop {
        let n = match sock.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
        loop {
            if buf.first() == Some(&b'$') {
                if buf.len() < 4 {
                    break;
                }
                let channel = buf[1];
                let len = usize::from(buf[2]) << 8 | usize::from(buf[3]);
                if buf.len() < 4 + len {
                    break;
                }
                let payload = buf[4..4 + len].to_vec();
                buf.drain(..4 + len);
                if frames.send(Frame { channel, payload }).await.is_err() {
                    return;
                }
                continue;
            }
            let Some((method, cseq)) = take_request(&mut buf) else {
                break;
            };
            let extra = if method == "SETUP" {
                "Transport: RTP/AVP/TCP;unicast;interleaved=0-1;mode=record\r\nSession: 1\r\n"
            } else {
                "Session: 1\r\n"
            };
            let resp = format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n{extra}\r\n");
            if sock.write_all(resp.as_bytes()).await.is_err() {
                return;
            }
        }
    }
}

/// `ticks` at `timescale` rescaled to the 90 kHz RTP clock, rounding to
/// nearest.
fn to_rtp_clock(ticks: i64, timescale: Timescale) -> i64 {
    rescale_i64(ticks, timescale, RTP_CLOCK, Rounding::Nearest)
}

/// One decoded elementary-stream frame as seen on the wire: the PES packet
/// start in the transport stream and the RTP timestamp of the packet that
/// carried it.
struct WireFrame {
    pid: u16,
    rtp_timestamp: u32,
}

/// The RTP timestamps of the PES starts read back from the interleaved wire,
/// in wire order.
fn wire_frames(frames: &[Frame]) -> Vec<WireFrame> {
    let mut stream = Vec::new();
    let mut spans: Vec<(usize, u32)> = Vec::new();
    for frame in frames.iter().filter(|f| f.channel == 0) {
        let packet = RtpPacket::parse(&frame.payload).expect("an RTP packet");
        spans.push((stream.len(), packet.timestamp));
        stream.extend_from_slice(packet.payload);
    }
    let mut out = Vec::new();
    for start in transmux::mp2t_pes_starts(&stream) {
        let timestamp = spans
            .iter()
            .rev()
            .find(|(offset, _)| *offset <= start.offset)
            .map(|(_, timestamp)| *timestamp)
            .expect("a PES start lies in some RTP packet");
        out.push(WireFrame {
            pid: start.pid.value(),
            rtp_timestamp: timestamp,
        });
    }
    out
}

/// The frames `PushTransportEgress::send` admits from `media`: everything from
/// the first video sync sample onward, in decode-time order across tracks.
fn admitted_samples(media: &test_harness::collect::Collected) -> Vec<(TrackId, Sample)> {
    let mut items: Vec<(i128, TrackId, Sample)> = Vec::new();
    for track in &media.tracks {
        for sample in &track.samples {
            let dts = i128::from(sample.timing.and_then(|t| t.dts()).unwrap_or(0));
            items.push((dts, track.spec.track_id, sample.clone()));
        }
    }
    items.sort_by_key(|(dts, track, _)| (*dts, *track));
    let has_video = media.tracks.iter().any(|t| t.spec.config.is_video());
    let mut gate = transmux::live_join::SyncGate::new(has_video);
    items
        .into_iter()
        .filter(|(_, track, sample)| {
            let video = media
                .tracks
                .iter()
                .find(|t| t.spec.track_id == *track)
                .is_some_and(|t| t.spec.config.is_video());
            gate.admit(video, sample.flags.is_sync)
        })
        .map(|(_, track, sample)| (track, sample))
        .collect()
}

/// The PID the TS push muxer assigns each track: a fresh `TsMuxStage`
/// announced with `specs` exposes the same assignment.
fn track_pids(specs: &[transmux::TrackSpec]) -> std::collections::HashMap<TrackId, u16> {
    use broadcast_core::stage::{Instant, Stage as _};
    let mut stage = transmux::TsMuxStage::new(
        Some(transmux::DEFAULT_PSI_INTERVAL),
        1 << 30,
        Duration::from_secs(10),
    );
    for spec in specs {
        stage
            .feed(
                transmux::mux_stage::MuxInput::Track(Box::new(spec.clone())),
                Instant::ZERO,
            )
            .expect("announce track");
    }
    specs
        .iter()
        .filter_map(|spec| {
            stage
                .track_pid(spec.track_id)
                .map(|pid| (spec.track_id, pid.value()))
        })
        .collect()
}

/// The timescale of `track` in `specs`.
fn spec_ts(specs: &[transmux::TrackSpec], track: TrackId) -> Timescale {
    specs
        .iter()
        .find(|s| s.track_id == track)
        .expect("a known track")
        .timescale
}

/// #5020: every pushed frame carries its own RTP timestamp — the connection's
/// initial offset plus its presentation time rescaled to the 90 kHz payload
/// clock, per track.
#[tokio::test]
async fn rtsp_push_stamps_each_frame_with_its_rescaled_presentation_time() {
    let ts = test_fixtures::read("ts/h264-aac.ts");
    let media = test_harness::collect::media_from_ts(&ts).expect("demux h264-aac.ts");
    let specs: Vec<transmux::TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let video = specs
        .iter()
        .find(|s| s.config.is_video())
        .expect("the fixture carries a video track")
        .clone();
    let admitted = admitted_samples(&media);
    assert!(
        admitted.len() > specs.len(),
        "the fixture must deliver many samples"
    );
    let (origin_track, origin_sample) = admitted[0].clone();
    let origin_point = (
        origin_sample
            .timing
            .expect("timed sample")
            .pts()
            .expect("pts"),
        spec_ts(&specs, origin_track),
    );

    let last_video = admitted
        .iter()
        .rev()
        .find(|(track, _)| *track == video.track_id)
        .expect("a video sample");
    let last_video_pts = last_video
        .1
        .timing
        .expect("timed sample")
        .pts()
        .expect("pts");
    let last_video_ts = spec_ts(&specs, video.track_id);
    let origin_video_clock = to_rtp_clock(origin_point.0, origin_point.1);
    let last_video_clock = to_rtp_clock(last_video_pts, last_video_ts);
    let wrap_pts = last_video_pts
        + rescale_to_track(
            RTP_TIMESTAMP_SPACE + WRAP_FRAME_SPAN - (last_video_clock - origin_video_clock),
            last_video_ts,
        );
    let mut wrap_sample = admitted
        .iter()
        .find(|(track, sample)| *track == video.track_id && sample.flags.is_sync)
        .map(|(_, sample)| sample.clone())
        .expect("a sync video sample to clone");
    wrap_sample = Sample::timed(
        wrap_sample.data.clone(),
        wrap_pts,
        wrap_pts,
        std::num::NonZeroU32::new(3_000),
    );
    wrap_sample.flags.is_sync = true;

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let (frame_tx, mut frame_rx) = mpsc::channel(64);
    tokio::spawn(scripted_record_peer(listener, frame_tx));
    let collect = tokio::spawn(async move {
        let mut frames = Vec::new();
        while let Some(frame) = frame_rx.recv().await {
            frames.push(frame);
        }
        frames
    });

    let url = format!("rtsp://{addr}/live/key");
    let transport = tokio::time::timeout(
        GUARD,
        RtspTransport::connect(&url, &RtspTransportConfig::default()),
    )
    .await
    .expect("connect must not hang")
    .expect("connect");
    let mut egress = PushTransportEgress::new(transport);
    assert!(matches!(
        egress.negotiate(&specs),
        media_plane::NegotiationOutcome::Accepted(_)
    ));
    let selected = egress.selected_tracks().to_vec();
    tokio::time::timeout(GUARD, egress.transport_mut().setup(&selected))
        .await
        .expect("setup must not hang")
        .expect("setup");

    for (track, sample) in &admitted {
        let item = SampleCursorItem::Timed {
            track_id: *track,
            sample: sample.clone(),
        };
        egress.send(&item).expect("encode sample");
        egress.flush_transmit().await.expect("flush");
    }
    let item = SampleCursorItem::Timed {
        track_id: video.track_id,
        sample: wrap_sample,
    };
    egress.send(&item).expect("encode wrap sample");
    egress.flush_transmit().await.expect("flush wrap sample");
    egress.flush_mux().await.expect("flush muxer");
    egress.flush_transmit().await.expect("flush");
    egress.transport_mut().close();

    let frames = tokio::time::timeout(GUARD, collect)
        .await
        .expect("the frame collector must finish")
        .expect("frame collector task");
    assert!(!frames.is_empty(), "the peer captured nothing");

    let report_at = frames
        .iter()
        .position(|f| f.channel == 1)
        .expect("the zero-length sender report sent at RECORD");
    let report = SenderReport::parse(&frames[report_at].payload).expect("RTCP sender report");
    assert!(
        frames[..report_at].iter().all(|f| f.channel != 0),
        "the sender report precedes the first RTP packet"
    );
    let initial_offset = report.rtp_timestamp;

    let wire = wire_frames(&frames);
    assert_eq!(
        wire.first().expect("at least one frame").rtp_timestamp,
        initial_offset,
        "the first frame carries the connection's initial offset"
    );

    let pids = track_pids(&specs);
    let mut expected: Vec<(TrackId, Vec<(i64, Timescale)>)> = Vec::new();
    for (track, sample) in &admitted {
        let pts = sample.timing.expect("timed sample").pts().expect("pts");
        let entry = expected
            .iter_mut()
            .find(|(t, _)| t == track)
            .map(|(_, list)| list);
        let list = match entry {
            Some(list) => list,
            None => {
                expected.push((*track, Vec::new()));
                &mut expected.last_mut().expect("just pushed").1
            }
        };
        list.push((pts, spec_ts(&specs, *track)));
    }
    expected
        .iter_mut()
        .find(|(t, _)| *t == video.track_id)
        .expect("video track")
        .1
        .push((wrap_pts, video.timescale));

    let origin_clock = to_rtp_clock(origin_point.0, origin_point.1);
    let mut wrap_seen = None;
    for (track, points) in &expected {
        let pid = pids.get(track).expect("the track has an elementary PID");
        let timestamps: Vec<u32> = wire
            .iter()
            .filter(|f| f.pid == *pid)
            .map(|f| f.rtp_timestamp)
            .collect();
        assert_eq!(
            timestamps.len(),
            points.len(),
            "track {track:?}: one PES start per pushed sample"
        );
        for (i, (pts, timescale)) in points.iter().enumerate() {
            let delta = to_rtp_clock(*pts, *timescale) - origin_clock;
            let expected_ts = u64::from(initial_offset).wrapping_add_signed(delta) as u32;
            assert_eq!(
                timestamps[i], expected_ts,
                "track {track:?} frame {i}: pts {pts} at {timescale} Hz"
            );
            if *track == video.track_id && i + 1 == points.len() {
                wrap_seen = Some((timestamps[i], delta));
            }
        }
    }
    let (wrap_timestamp, wrap_delta) = wrap_seen.expect("the wrap frame was pushed");
    assert!(
        wrap_delta >= RTP_TIMESTAMP_SPACE,
        "the wrap frame's span crosses 2^32 ticks (delta {wrap_delta})"
    );
    assert_eq!(
        wrap_timestamp,
        u64::from(initial_offset).wrapping_add_signed(wrap_delta) as u32,
        "the frame past 2^32 ticks wraps the RTP timestamp"
    );
}

/// `ticks` on the 90 kHz clock converted back to `timescale` ticks.
fn rescale_to_track(ticks: i64, timescale: Timescale) -> i64 {
    rescale_i64(ticks, RTP_CLOCK, timescale, Rounding::Nearest)
}
