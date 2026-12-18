//! RTSP push wire golden (issue #2368): the exact requests and interleaved
//! RTP packets `RtspTransport` puts on the wire, recorded once against
//! rtsp-runtime's own sans-IO `ServerSession` and never regenerated.
//!
//! The recording pins the whole push choreography — `OPTIONS`, `ANNOUNCE`
//! (RFC 2326 §10.3) with its SDP body, `SETUP` (§10.4) on the `trackID=0`
//! control URL with `mode=record`, `RECORD` (§10.11) and every interleaved
//! `$`-framed RTP packet (§10.12) — so moving the RTP header, the RFC 2250 §2
//! MP2T packing and the RECORD flow into `rtp-packet`, `transmux` and
//! `rtsp-runtime` cannot change a single byte a real server sees.
//!
//! # Why a relay, and why `ServerSession` rather than `AsyncRtspServer`
//!
//! `AsyncRtspServer::next_request` returns parsed events, not the request
//! bytes a recording must pin. So the push talks to a loopback `TcpListener`
//! that reads every complete RTSP request off the socket, keeps its raw bytes,
//! hands them to a real `ServerSession` (which answers them) and writes that
//! response back; interleaved `$` frames pass straight through to it and are
//! recorded as they are. Both the requests and the payloads in the golden are
//! therefore the bytes that crossed the socket, produced by the real client.
//!
//! The SSRC is injected (`RtspTransportConfig::test_wire`); the initial
//! timestamp is random per connection and the timestamps are masked out of
//! the golden, so the second batch exercises the sequence-number increment and
//! every other byte of the wire is pinned.
//!
//! `GOLDEN_BLESS=<dir>` writes the recording instead of comparing it.

use crate::seam_tests::support::mux_ts;
use std::time::{Duration, Instant};

use crate::push::rtsp::RtpWireState;
use crate::push::{PushTransport, RtspTransport, RtspTransportConfig};
use crate::support::shared_it::fixture_path;
use rtsp_runtime::{RtspServerConfig, ServerSession, SessionIdSource};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// Seconds to wait after RECORD, so its response is read before the first
/// media packet and every frame lands under the right request.
#[tokio::test]
async fn pushed_sender_reports_carry_the_rtp_identity_and_live_counts() {
    use crate::push::rtsp::RTCP_SENDER_REPORT_INTERVAL;
    use broadcast_core::Parse as _;
    use rtp_packet::RtpPacket;
    use rtp_packet::rtcp::SenderReport;

    const MARGIN: Duration = Duration::from_millis(300);
    const RTP_CLOCK_HZ: i128 = 90_000;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        serve(sock).await
    });
    let url = format!("rtsp://{addr}/live/key");
    let cfg = RtspTransportConfig::default().with_test_wire(RtpWireState {
        ssrc: GOLDEN_SSRC,
        started: Instant::now(),
    });
    let mut transport = tokio::time::timeout(GUARD, RtspTransport::connect(&url, &cfg))
        .await
        .expect("connect")
        .expect("connect");
    tokio::time::timeout(GUARD, transport.setup(&[]))
        .await
        .expect("setup")
        .expect("setup");

    // Push one second of media paced in real time (what a live push does), so
    // each packet's transmission-time timestamp tracks the wall clock.
    let (specs, samples) = paced_second();
    let mut last_send_window = (tokio::time::Instant::now(), tokio::time::Instant::now());
    // The instant the first media message started going out: the push muxer
    // interleaves its input in decode order, so it holds the first rows until
    // every track has a sample, and the transport's PCR pacer then decides
    // when each later row leaves. The first row leaves at once.
    let mut first_sent_at = None;
    let start = tokio::time::Instant::now();
    transport
        .media_muxer()
        .expect("a TS push carries its own mux")
        .set_tracks(&specs)
        .expect("announce tracks");
    for (at, track_id, sample) in &samples {
        tokio::time::sleep_until(start + *at).await;
        let messages = transport
            .media_muxer()
            .expect("a TS push carries its own mux")
            .encode_sample(*track_id, sample)
            .expect("encode sample");
        for message in messages {
            let before = tokio::time::Instant::now();
            tokio::time::timeout(GUARD, transport.send(&message))
                .await
                .expect("send")
                .expect("send");
            if !message.is_empty() {
                last_send_window = (before, tokio::time::Instant::now());
                first_sent_at.get_or_insert(before);
            }
        }
    }
    let held = transport
        .media_muxer()
        .expect("a TS push carries its own mux")
        .finish()
        .expect("finish muxer");
    for message in held {
        let before = tokio::time::Instant::now();
        tokio::time::timeout(GUARD, transport.send(&message))
            .await
            .expect("send")
            .expect("send");
        if !message.is_empty() {
            last_send_window = (before, tokio::time::Instant::now());
        }
    }
    tokio::time::sleep(RTCP_SENDER_REPORT_INTERVAL + MARGIN).await;
    // An empty send triggers the periodic report without adding media.
    tokio::time::timeout(GUARD, transport.send(&[]))
        .await
        .expect("send after the report interval")
        .expect("send after the report interval");
    transport.close();
    let recorded = tokio::time::timeout(GUARD, server)
        .await
        .expect("server")
        .expect("server task");
    let frames: Vec<(u8, Vec<u8>)> = recorded
        .into_iter()
        .flat_map(|entity| entity.frames)
        .collect();

    let first_report_at = frames
        .iter()
        .position(|(channel, _)| *channel == 1)
        .expect("a sender report on interleaved channel 1");
    assert!(
        first_report_at > 0
            && frames[..first_report_at]
                .iter()
                .all(|(channel, _)| *channel == 0),
        "the RECORD sender report follows the first RTP rows"
    );

    let mut packet_count = 0u32;
    let mut octet_count = 0u32;
    let mut reports = Vec::new();
    let mut rtp_timestamps: Vec<u32> = Vec::new();
    for (channel, payload) in &frames {
        match channel {
            0 => {
                let packet = RtpPacket::parse(payload).expect("RTP packet");
                assert_eq!(packet.ssrc.get(), GOLDEN_SSRC, "RTP SSRC");
                packet_count = packet_count.saturating_add(1);
                octet_count = octet_count.saturating_add(packet.payload.len() as u32);
                rtp_timestamps.push(packet.timestamp);
            }
            1 => {
                let report = SenderReport::parse(payload).expect("RTCP sender report");
                assert_eq!(report.ssrc.get(), GOLDEN_SSRC, "sender report SSRC");
                assert_eq!(report.packet_count, packet_count, "report packet count");
                assert_eq!(report.octet_count, octet_count, "report octet count");
                if reports.is_empty() {
                    assert_eq!(
                        report.rtp_timestamp,
                        *rtp_timestamps.first().expect("the first RTP packet"),
                        "the RECORD report pairs NTP with the first row actually sent"
                    );
                }
                reports.push(report);
            }
            other => panic!("unexpected interleaved channel {other}"),
        }
    }
    assert!(reports.len() >= 2, "want an initial and a periodic report");

    // RFC 3550 §6.4.1: the NTP and RTP fields of a report describe the same
    // instant, so between two reports the NTP delta (on the 90 kHz clock) and
    // the RTP delta agree to within one packet interval.
    let first = &reports[0];
    let last = reports.last().expect("at least one report");
    let ntp_fixed =
        |report: &SenderReport| (i128::from(report.ntp_msw) << 32) | i128::from(report.ntp_lsw);
    let ntp_delta = ntp_fixed(last) - ntp_fixed(first);
    let rtp_delta = i128::from(last.rtp_timestamp) - i128::from(first.rtp_timestamp);
    let ntp_ticks = (ntp_delta * RTP_CLOCK_HZ) >> 32;
    let packet_interval = match (rtp_timestamps.first(), rtp_timestamps.last()) {
        (Some(first_packet), Some(last_packet)) if rtp_timestamps.len() > 1 => {
            i128::from(last_packet.wrapping_sub(*first_packet)).abs()
                / i128::try_from(rtp_timestamps.len() - 1).unwrap_or(1)
        }
        _ => 0,
    };
    // The sender's instant of the last packet is only known to the test to
    // within the duration of the call that wrote it, so that window is added
    // to the tolerance.
    let send_window = i128::try_from(
        last_send_window
            .1
            .saturating_duration_since(last_send_window.0)
            .as_nanos(),
    )
    .unwrap_or(i128::MAX)
        * RTP_CLOCK_HZ
        / 1_000_000_000;
    // The first report is paired with the first row (sent at
    // `first_sent_at`), the last one extrapolates from the last row (sent at
    // the end of `last_send_window`) by the wall time since. So the NTP delta
    // differs from the RTP delta by exactly how far the rows' sending drifted
    // from their RTP timestamps: the wall span from the first row to the last
    // minus their RTP span. That drift is measured, not modelled: the
    // decode-order interleave's initial hold and the transport's PCR pacing
    // both enter it.
    let wall_span = first_sent_at.map_or(0, |first| {
        i128::try_from(
            last_send_window
                .1
                .saturating_duration_since(first)
                .as_nanos(),
        )
        .unwrap_or(i128::MAX)
            * RTP_CLOCK_HZ
            / 1_000_000_000
    });
    let rtp_span = match (rtp_timestamps.first(), rtp_timestamps.last()) {
        (Some(first_packet), Some(last_packet)) => {
            i128::from(last_packet.wrapping_sub(*first_packet))
        }
        _ => 0,
    };
    let drift = wall_span - rtp_span;
    assert!(
        (ntp_ticks - rtp_delta - drift).abs() <= packet_interval + send_window,
        "NTP/RTP deltas disagree: {ntp_ticks} vs {rtp_delta}, the rows' send drift {drift} (one packet interval is {packet_interval} ticks, send window {send_window})"
    );
}

/// One second of the fixture's media, as `(media time after the first sample,
/// track spec, sample)` in decode order, for a real-time paced push.
fn paced_second() -> (
    Vec<transmux::TrackSpec>,
    Vec<(Duration, broadcast_core::ids::TrackId, transmux::Sample)>,
) {
    let ts = std::fs::read(fixture_path("ts/h264-aac.ts")).expect("h264-aac.ts fixture");
    let media = test_harness::collect::media_from_ts(&ts).expect("demux h264-aac.ts");
    let specs: Vec<transmux::TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let mut items: Vec<(i128, transmux::TrackSpec, transmux::Sample)> = Vec::new();
    for track in &media.tracks {
        for sample in &track.samples {
            let dts = i128::from(sample.timing.and_then(|t| t.dts()).unwrap_or(0));
            let dts_90k = dts * i128::from(SECOND) / i128::from(track.spec.timescale.get());
            items.push((dts_90k, track.spec.clone(), sample.clone()));
        }
    }
    items.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(a.1.track_id.value().cmp(&b.1.track_id.value()))
    });
    let origin = items.first().map_or(0, |(dts, _, _)| *dts);
    items.retain(|(dts, _, _)| *dts - origin < i128::from(SECOND));
    let paced = items
        .into_iter()
        .map(|(dts_90k, spec, sample)| {
            let at = u64::try_from((dts_90k - origin).max(0)).unwrap_or(0);
            let nanos = at.saturating_mul(1_000_000_000 / SECOND);
            (Duration::from_nanos(nanos), spec.track_id, sample)
        })
        .collect();
    (specs, paced)
}

const BEFORE_MEDIA: Duration = Duration::from_millis(100);

/// Boundary between two recorded requests.
const REQUEST_SEPARATOR: &str = "\n===\n";
/// The separator before one interleaved payload.
const FRAME_SEPARATOR: &str = "\n--- frame ";

/// Stands in for the loopback address in the golden, so the recording keeps
/// its exact bytes without pinning an ephemeral port.
const DEST_PLACEHOLDER: &str = "<loopback>";

/// Placeholder for the interleaved RTP timestamp (RFC 3550 §5.1), the one
/// field a wall-clock read still sets: it is the elapsed time since the
/// connection, so only its presence is pinned, never a value in it.
const RTP_TIMESTAMP_PLACEHOLDER: &str = "xxxx";
/// Placeholder for the NTP timestamp of an RTCP sender report (bytes 8..16).
const NTP_TIMESTAMP_PLACEHOLDER: &str = "nnnnnnnnnnnnnnnn";
/// Byte range of the NTP timestamp after an SR's common header.
const RTCP_NTP_AT: std::ops::Range<usize> = 8..16;
/// Byte range of the RTP timestamp after an SR's common header.
const RTCP_RTP_AT: std::ops::Range<usize> = 16..20;

/// The bytes of the RTP fixed header up to the timestamp, and of one field.
const RTP_HEADER_BEFORE_TIMESTAMP: usize = 4;
const RTP_FIELD_LEN: usize = 4;

/// The pinned SSRC and clock origin (see the module doc).
const GOLDEN_SSRC: u32 = 0x5EED_2368;

/// Bound on the whole loopback exchange, so a wiring bug fails rather than
/// hangs.
const GUARD: Duration = Duration::from_secs(20);

/// RFC 2326 §10.12: the `$` byte that starts an interleaved frame, whose
/// next byte is the channel and the two after it the payload length.
const INTERLEAVED_PREFIX: u8 = b'$';
/// Bytes of a frame between its `$` and its payload.
const INTERLEAVED_HEADER_LEN: usize = 4;

/// The response `session` answers `request` with, or `None` when the session
/// rejects it outright.
fn answer(session: &mut ServerSession, request: &[u8]) -> Option<Vec<u8>> {
    session
        .handle_request(request)
        .ok()
        .map(|(response, _)| response)
}

/// The recorded media batch: one second of `fixtures/ts/h264-aac.ts`, so the
/// packetiser covers whole seven-packet RTP packets and a final partial one.
fn ts_batch() -> Vec<bytes::Bytes> {
    let ts = std::fs::read(fixture_path("ts/h264-aac.ts")).expect("h264-aac.ts fixture");
    let media = test_harness::collect::media_from_ts(&ts).expect("demux h264-aac.ts");
    let mut second = media.clone();
    for track in &mut second.tracks {
        track.samples.retain(|sample| {
            sample
                .timing
                .and_then(|t| t.pts())
                .is_some_and(|pts| u64::try_from(pts).is_ok_and(|p| p < SECOND))
        });
    }
    let bytes = mux_ts(&second);
    vec![bytes.into()]
}

/// One second on the fixture's 90 kHz clock.
const SECOND: u64 = 90_000;

/// Masks the RTP timestamp of an interleaved payload's hex rendering.
fn mask_timestamp(hex: &str) -> String {
    let start = RTP_HEADER_BEFORE_TIMESTAMP * 2;
    let end = start + RTP_FIELD_LEN * 2;
    match hex.get(..start).zip(hex.get(end..)) {
        Some((before, after)) => format!("{before}{RTP_TIMESTAMP_PLACEHOLDER}{after}"),
        None => hex.to_string(),
    }
}

/// Masks the NTP timestamp of a sender report's hex rendering.
fn mask_sender_report(hex: &str) -> String {
    let ntp_start = RTCP_NTP_AT.start * 2;
    let rtp_end = RTCP_RTP_AT.end * 2;
    match hex.get(..ntp_start).zip(hex.get(rtp_end..)) {
        Some((before, after)) => {
            format!("{before}{NTP_TIMESTAMP_PLACEHOLDER}{RTP_TIMESTAMP_PLACEHOLDER}{after}")
        }
        None => hex.to_string(),
    }
}

/// Lowercase hex with no separators.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// One recorded request with the interleaved payloads that followed it.
#[derive(Default)]
struct Recorded {
    head: String,
    frames: Vec<(u8, Vec<u8>)>,
}

impl Recorded {
    /// Appends this request's head and payloads to `out`.
    fn render(&self, out: &mut String) {
        out.push_str(&self.head);
        for (channel, payload) in &self.frames {
            out.push_str(FRAME_SEPARATOR);
            let hex = if *channel == 1 {
                mask_sender_report(&hex(payload))
            } else {
                mask_timestamp(&hex(payload))
            };
            out.push_str(&format!("channel {channel} === {hex}\n"));
        }
        out.push_str(REQUEST_SEPARATOR);
    }
}

/// Replaces CRLF with LF and drops a trailing blank line, so the golden is
/// diff-friendly; the request bytes themselves are unchanged otherwise.
fn flatten(head: &[u8]) -> String {
    String::from_utf8_lossy(head)
        .replace("\r\n", "\n")
        .trim_end()
        .to_string()
}

/// Serves one push connection until the client closes it, returning every
/// request with the interleaved payloads that followed it.
async fn serve(mut sock: tokio::net::TcpStream) -> Vec<Recorded> {
    let mut session = ServerSession::new(
        RtspServerConfig::new(
            rtsp_runtime::RtspLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_head_bytes(64 * 1024)
                .with_max_message_bytes(2 * 1024 * 1024)
                .with_max_inbound_bytes(1024 * 1024)
                .with_max_pending_requests(64)
                .with_max_session_warnings(16)
                .with_min_keepalive_interval(std::time::Duration::from_secs(1))
                .with_max_pending_media_frames(1024)
                .with_max_drain_items(64)
                .with_max_auth_retries(3)
                .with_max_auth_challenges(16),
            broadcast_net::timeouts::Timeouts::for_profile(broadcast_core::Profile::Headend)
                .with_connect(std::time::Duration::from_secs(10))
                .with_handshake(std::time::Duration::from_secs(10))
                .with_read_idle(std::time::Duration::from_secs(30))
                .with_write(std::time::Duration::from_secs(10)),
        )
        .with_session_ids(SessionIdSource::counter(1)),
    )
    .expect("a server session");
    let mut recorded: Vec<Recorded> = Vec::new();
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; 8192];
    loop {
        let n = match sock.read(&mut chunk).await {
            Ok(0) | Err(_) => return recorded,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
        loop {
            if buf.first() == Some(&INTERLEAVED_PREFIX) {
                if buf.len() < INTERLEAVED_HEADER_LEN {
                    break;
                }
                let channel = buf[1];
                let len = usize::from(buf[2]) << 8 | usize::from(buf[3]);
                if buf.len() < INTERLEAVED_HEADER_LEN + len {
                    break;
                }
                let payload = buf[INTERLEAVED_HEADER_LEN..INTERLEAVED_HEADER_LEN + len].to_vec();
                buf.drain(..INTERLEAVED_HEADER_LEN + len);
                if let Some(last) = recorded.last_mut() {
                    last.frames.push((channel, payload));
                }
                continue;
            }
            let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
                break;
            };
            let head_len = end + 4;
            let headers = String::from_utf8_lossy(&buf[..head_len]).into_owned();
            let body_len = headers
                .lines()
                .find_map(|l| {
                    let (name, value) = l.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            if buf.len() < head_len + body_len {
                break;
            }
            let request: Vec<u8> = buf.drain(..head_len + body_len).collect();
            recorded.push(Recorded {
                head: flatten(&request),
                frames: Vec::new(),
            });
            let Some(response) = answer(&mut session, &request) else {
                return recorded;
            };
            if sock.write_all(&response).await.is_err() {
                return recorded;
            }
        }
    }
}

#[tokio::test]
async fn push_wire_matches_the_recorded_golden() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        serve(sock).await
    });

    let url = format!("rtsp://{addr}/live/key");
    let cfg = RtspTransportConfig::default().with_test_wire(RtpWireState {
        ssrc: GOLDEN_SSRC,
        started: Instant::now(),
    });
    let mut transport = tokio::time::timeout(GUARD, RtspTransport::connect(&url, &cfg))
        .await
        .expect("connect must not hang")
        .expect("connect");
    tokio::time::timeout(GUARD, transport.setup(&[]))
        .await
        .expect("setup must not hang")
        .expect("setup");

    tokio::time::sleep(BEFORE_MEDIA).await;

    let batch = ts_batch();
    for _ in 0..2 {
        for message in &batch {
            tokio::time::timeout(GUARD, transport.send(message))
                .await
                .expect("send must not hang")
                .expect("send");
        }
    }
    transport.close();
    let recorded = tokio::time::timeout(GUARD, server)
        .await
        .expect("server must finish")
        .expect("server task");
    let mut rendered = String::new();
    for entity in &recorded {
        entity.render(&mut rendered);
    }

    let file = "golden/rtsp/push-wire.golden";
    if let Ok(dir) = std::env::var("GOLDEN_BLESS") {
        std::fs::create_dir_all(&dir).expect("create golden dir");
        std::fs::write(std::path::Path::new(&dir).join(file), &rendered).expect("write");
        return;
    }
    let recorded = rendered.replace(&addr.to_string(), DEST_PLACEHOLDER);
    let expected = std::fs::read_to_string(test_fixtures::path(file)).expect("read golden");
    assert_eq!(recorded, expected, "{file} differs from the recorded wire");
}
