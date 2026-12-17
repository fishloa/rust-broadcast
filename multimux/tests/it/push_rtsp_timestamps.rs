//! Issue #5020: RTSP push stamps each RTP packet with its transmission time.
//!
//! The push used to set the RTP timestamp once at RECORD, so every pushed
//! packet carried the same value. For MP2T the RTP timestamp is the target
//! transmission time of the first byte of the packet's payload on the 90 kHz
//! clock (RFC 2250 §2; ETSI TS 102 034 Annex A), not a presentation time.
//! Here a committed real capture (H.264 with B-frames + AAC) is pushed
//! through the real `PushTransportEgress<RtspTransport>` to a loopback RTSP
//! record peer and the interleaved RTP packets are read back from the wire:
//!
//! - the first packet's timestamp equals the connection's random initial
//!   offset, read back from the zero-length RTCP sender report sent at RECORD
//!   (RFC 3550 §5.1);
//! - timestamps are monotonic across B-frames and the audio/video interleave
//!   (modulo 2^32);
//! - each packet's timestamp equals `initial_offset + T / 300`, where `T` is
//!   the 27 MHz transmission time of the packet's first TS byte, interpolated
//!   linearly by byte position between the neighbouring PCR anchors the TS
//!   mux wrote;
//! - the span over the whole capture equals the PCR span divided by 300;
//! - across a source discontinuity the clock stays monotonic and continuous,
//!   and every frame still reaches the wire.

use std::collections::HashMap;
use std::time::Duration;

use broadcast_common::clock33::{pcr_forward_distance, pcr_signed_distance};
use broadcast_common::modular::Modulus;
use broadcast_core::Parse as _;
use broadcast_core::ids::TrackId;
use media_plane::PushEgress;
use media_plane::SampleCursorItem;
use mpeg_ts::TsPacket;
use multimux::push::{PushTransport, PushTransportEgress, RtspTransport, RtspTransportConfig};
use rtp_packet::RtpPacket;
use rtp_packet::rtcp::SenderReport;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use transmux::ir::Sample;

/// Bound on the loopback handshake and push, so a wiring bug fails rather
/// than hangs.
const GUARD: Duration = Duration::from_secs(20);

/// The 32-bit RTP timestamp space (RFC 3550 §5.1).
const RTP_TIMESTAMP_SPACE: Modulus = Modulus::new::<32>();

/// The byte offset, within a 188-byte TS packet, of the last byte of the PCR
/// field (ISO/IEC 13818-1 §2.4.3.4, §2.4.3.5).
const PCR_LAST_BYTE: u64 = 11;

/// 27 MHz ticks per 90 kHz tick (ISO/IEC 13818-1 §2.4.3.5).
const TICKS_27MHZ_PER_90KHZ: i128 = 300;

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

/// One RTP packet read back from the wire: the byte offset of its first TS
/// byte in the concatenated TS stream and its RTP timestamp.
struct WirePacket {
    start: usize,
    timestamp: u32,
}

/// One PCR anchor read from the wire: the stream byte index of the byte
/// holding the last bit of the PCR field, its 27 MHz value, and whether its
/// packet sets `discontinuity_indicator`.
#[derive(Clone, Copy)]
struct WireAnchor {
    pos: u64,
    pcr_27mhz: u64,
    discontinuity: bool,
}

/// The parsed wire of one push: the concatenated TS stream, its RTP packets
/// in order, and the PCR anchors found in it.
struct Wire {
    stream: Vec<u8>,
    packets: Vec<WirePacket>,
    anchors: Vec<WireAnchor>,
    discontinuity_packets: usize,
}

impl Wire {
    fn parse(frames: &[Frame]) -> Self {
        let mut stream = Vec::new();
        let mut packets = Vec::new();
        for frame in frames.iter().filter(|f| f.channel == 0) {
            let packet = RtpPacket::parse(&frame.payload).expect("an RTP packet");
            packets.push(WirePacket {
                start: stream.len(),
                timestamp: packet.timestamp,
            });
            stream.extend_from_slice(packet.payload);
        }
        let mut anchors = Vec::new();
        let mut discontinuity_packets = 0;
        for (index, raw) in stream.chunks_exact(mpeg_ts::TS_PACKET_SIZE).enumerate() {
            let Ok(packet) = TsPacket::parse(raw) else {
                continue;
            };
            let Some(Ok(field)) = packet.adaptation_field() else {
                continue;
            };
            if field.discontinuity_indicator {
                discontinuity_packets += 1;
            }
            if let Some(pcr) = field.pcr
                && let Ok(clock) = pcr.to_clock27()
            {
                anchors.push(WireAnchor {
                    pos: (index as u64) * (mpeg_ts::TS_PACKET_SIZE as u64) + PCR_LAST_BYTE,
                    pcr_27mhz: clock.ticks(),
                    discontinuity: field.discontinuity_indicator,
                });
            }
        }
        Self {
            stream,
            packets,
            anchors,
            discontinuity_packets,
        }
    }

    /// The anchors' transmission times on the 27 MHz timeline: a normal PCR
    /// advances by the PCR difference; a packet whose `discontinuity_indicator`
    /// is set (or whose PCR steps back) continues at the previous interval's
    /// byte rate, and following PCRs advance from there.
    fn anchor_times(&self) -> Vec<i128> {
        let mut times: Vec<i128> = Vec::with_capacity(self.anchors.len());
        for (i, anchor) in self.anchors.iter().enumerate() {
            let t = match i.checked_sub(1).map(|p| (p, times[p])) {
                None => i128::from(anchor.pcr_27mhz),
                Some((last, last_t)) => {
                    let last_anchor = self.anchors[last];
                    let stepped_back =
                        pcr_signed_distance(last_anchor.pcr_27mhz, anchor.pcr_27mhz) < 0;
                    if anchor.discontinuity || stepped_back {
                        match last.checked_sub(1).map(|p| (p, times[p])) {
                            Some((prev, prev_t)) if last_anchor.pos > self.anchors[prev].pos => {
                                let span = i128::from(last_anchor.pos - self.anchors[prev].pos);
                                let ahead = i128::from(anchor.pos - last_anchor.pos);
                                last_t + (last_t - prev_t) * ahead / span
                            }
                            _ => last_t,
                        }
                    } else {
                        last_t
                            + i128::from(pcr_forward_distance(
                                last_anchor.pcr_27mhz,
                                anchor.pcr_27mhz,
                            ))
                    }
                }
            };
            times.push(t);
        }
        times
    }

    /// The transmission time `T` (27 MHz ticks) of stream byte `pos`: clamped
    /// to the first anchor before it and the last anchor after it, linearly
    /// interpolated by byte position between neighbouring anchors otherwise.
    fn transmission_time(&self, times: &[i128], pos: u64) -> i128 {
        let (Some(first), Some(last)) = (self.anchors.first(), self.anchors.last()) else {
            return 0;
        };
        if pos <= first.pos {
            return times[0];
        }
        if pos > last.pos {
            return *times.last().expect("a last anchor time");
        }
        let upper = self
            .anchors
            .partition_point(|a| a.pos <= pos)
            .min(self.anchors.len() - 1);
        let lower = upper.saturating_sub(1);
        let (lo, hi) = (self.anchors[lower], self.anchors[upper]);
        if hi.pos <= lo.pos {
            return times[lower];
        }
        let span = i128::from(hi.pos - lo.pos);
        let ahead = i128::from(pos - lo.pos);
        times[lower] + (times[upper] - times[lower]) * ahead / span
    }

    /// The RTP timestamp expected on a packet whose first TS byte is at
    /// `start`: `initial_offset + T / 300`, wrapped to 32 bits.
    fn expected_timestamp(&self, times: &[i128], start: usize, initial_offset: u32) -> u32 {
        let ticks_27mhz = self.transmission_time(times, start as u64);
        let ticks_90k = i64::try_from(ticks_27mhz.div_euclid(TICKS_27MHZ_PER_90KHZ)).unwrap_or(0);
        u32::try_from(RTP_TIMESTAMP_SPACE.add_signed(u64::from(initial_offset), ticks_90k))
            .expect("reduced modulo 2^32")
    }

    /// The initial timestamp offset: the first zero-length sender report's
    /// RTP field (sent at RECORD, before any packet, RFC 3550 §6.4.1).
    fn initial_offset(frames: &[Frame]) -> u32 {
        let first_report = frames
            .iter()
            .find(|f| f.channel == 1)
            .expect("the sender report sent at RECORD");
        SenderReport::parse(&first_report.payload)
            .expect("RTCP sender report")
            .rtp_timestamp
    }

    /// The number of PES packet starts per PID in the concatenated TS stream.
    fn pes_starts_per_pid(&self) -> HashMap<u16, usize> {
        let mut counts = HashMap::new();
        for raw in self.stream.chunks_exact(mpeg_ts::TS_PACKET_SIZE) {
            let Ok(packet) = TsPacket::parse(raw) else {
                continue;
            };
            if packet.header.pusi
                && packet
                    .payload
                    .is_some_and(|payload| payload.starts_with(&[0, 0, 1]))
            {
                *counts.entry(packet.header.pid.value()).or_insert(0) += 1;
            }
        }
        counts
    }
}

/// The samples `PushTransportEgress::send` admits from `media`: everything
/// from the first video sync sample onward, in decode-time order across
/// tracks.
fn admitted_samples(media: &test_harness::collect::Collected) -> Vec<(TrackId, Sample)> {
    let mut items: Vec<(i128, i128, TrackId, Sample)> = Vec::new();
    for track in &media.tracks {
        let ts = i128::from(track.spec.timescale.get());
        for sample in &track.samples {
            let dts = i128::from(sample.timing.and_then(|t| t.dts()).unwrap_or(0));
            items.push((
                dts * 90_000 / ts,
                dts * 90_000 % ts,
                track.spec.track_id,
                sample.clone(),
            ));
        }
    }
    items.sort_by_key(|(clock, rem, track, _)| (*clock, *rem, *track));
    let has_video = media.tracks.iter().any(|t| t.spec.config.is_video());
    let mut gate = transmux::live_join::SyncGate::new(has_video);
    items
        .into_iter()
        .filter(|(_, _, track, sample)| {
            let video = media
                .tracks
                .iter()
                .find(|t| t.spec.track_id == *track)
                .is_some_and(|t| t.spec.config.is_video());
            gate.admit(video, sample.flags.is_sync)
        })
        .map(|(_, _, track, sample)| (track, sample))
        .collect()
}

/// Push each batch of samples through a real
/// `PushTransportEgress<RtspTransport>` to a loopback record peer, with a
/// cursor discontinuity between consecutive batches. Returns every
/// interleaved frame the peer captured.
async fn push_batches(
    specs: &[transmux::TrackSpec],
    batches: &[Vec<(TrackId, Sample)>],
) -> Vec<Frame> {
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
        egress.negotiate(specs),
        media_plane::NegotiationOutcome::Accepted(_)
    ));
    let selected = egress.selected_tracks().to_vec();
    tokio::time::timeout(GUARD, egress.transport_mut().setup(&selected))
        .await
        .expect("setup must not hang")
        .expect("setup");

    for (batch_index, batch) in batches.iter().enumerate() {
        if batch_index > 0 {
            egress
                .send(&SampleCursorItem::Discontinuity)
                .expect("send discontinuity");
        }
        for (track, sample) in batch {
            let item = SampleCursorItem::Timed {
                track_id: *track,
                sample: sample.clone(),
            };
            egress.send(&item).expect("encode sample");
            egress.flush_transmit().await.expect("flush");
        }
    }
    egress.flush_mux().await.expect("flush muxer");
    egress.flush_transmit().await.expect("flush");
    egress.transport_mut().close();

    tokio::time::timeout(GUARD, collect)
        .await
        .expect("the frame collector must finish")
        .expect("frame collector task")
}

/// `fixtures/ts/h264-aac.ts` demuxed: the track specs and the samples the
/// push egress admits, in decode-time order.
fn fixture() -> (Vec<transmux::TrackSpec>, Vec<(TrackId, Sample)>) {
    let ts = test_fixtures::read("ts/h264-aac.ts");
    let media = test_harness::collect::media_from_ts(&ts).expect("demux h264-aac.ts");
    let specs: Vec<transmux::TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    (specs, admitted_samples(&media))
}

fn assert_timestamps_follow_the_schedule(wire: &Wire, initial_offset: u32) {
    let times = wire.anchor_times();
    assert!(wire.anchors.len() > 1, "the stream must carry PCRs");
    for (index, packet) in wire.packets.iter().enumerate() {
        let expected = wire.expected_timestamp(&times, packet.start, initial_offset);
        assert_eq!(
            packet.timestamp, expected,
            "RTP packet {index} (first TS byte at {})",
            packet.start
        );
        if index > 0 {
            let previous = wire.packets[index - 1].timestamp;
            assert!(
                RTP_TIMESTAMP_SPACE.signed(u64::from(previous), u64::from(packet.timestamp)) >= 0,
                "RTP packets must not step backwards at packet {index}: {previous} -> {}",
                packet.timestamp
            );
        }
    }
    assert!(
        RTP_TIMESTAMP_SPACE.signed(
            u64::from(wire.packets[0].timestamp),
            u64::from(wire.packets[1].timestamp)
        ) >= 0
    );
}

/// #5020: every pushed RTP packet carries the transmission time of its first
/// TS byte on the muxer's PCR schedule: `initial_offset + T / 300`.
#[tokio::test]
async fn rtsp_push_timestamps_follow_the_pcr_schedule() {
    let (specs, samples) = fixture();
    let frames = push_batches(&specs, &[samples]).await;
    assert!(!frames.is_empty(), "the peer captured nothing");
    let wire = Wire::parse(&frames);
    assert!(wire.packets.len() > 1, "want many RTP packets");

    let initial_offset = Wire::initial_offset(&frames);
    assert_eq!(
        wire.packets[0].timestamp, initial_offset,
        "the first packet carries the connection's initial offset"
    );
    assert_timestamps_follow_the_schedule(&wire, initial_offset);

    let first_anchor = wire.anchors.first().expect("a first PCR");
    let last_anchor = wire.anchors.last().expect("a last PCR");
    let pcr_span_90k = i128::from(pcr_forward_distance(
        first_anchor.pcr_27mhz,
        last_anchor.pcr_27mhz,
    )) / TICKS_27MHZ_PER_90KHZ;
    let last = wire.packets.last().expect("a last packet");
    let span = RTP_TIMESTAMP_SPACE.forward(
        u64::from(wire.packets[0].timestamp),
        u64::from(last.timestamp),
    );
    assert_eq!(
        span, pcr_span_90k as u64,
        "the capture's timestamp span equals the PCR span / 300"
    );
}

/// #5020: across a source discontinuity the RTP clock stays monotonic and
/// continuous — no jump back, no frozen stamp — and every frame still reaches
/// the wire.
#[tokio::test]
async fn rtsp_push_clock_stays_monotonic_and_continuous_across_a_discontinuity() {
    let (specs, samples) = fixture();
    let half = samples.len() / 2;
    let part: Vec<(TrackId, Sample)> = samples[..half].to_vec();
    let frames = push_batches(&specs, &[part.clone(), part.clone()]).await;
    assert!(!frames.is_empty(), "the peer captured nothing");
    let wire = Wire::parse(&frames);
    let initial_offset = Wire::initial_offset(&frames);
    assert!(wire.anchors.len() > 2, "both parts must carry PCRs");
    assert!(
        wire.anchors.iter().any(|a| a.discontinuity),
        "the TS mux marks the discontinuity on the wire"
    );
    assert!(
        wire.discontinuity_packets >= 2,
        "the discontinuity indicator is carried on the wire"
    );

    // The timeline model (which continues the previous interval's byte rate
    // across the discontinuity) matches every packet: monotonic, continuous
    // and not frozen.
    assert_timestamps_follow_the_schedule(&wire, initial_offset);

    let times = wire.anchor_times();
    let post = wire
        .anchors
        .iter()
        .zip(&times)
        .find(|(anchor, _)| anchor.discontinuity)
        .expect("a discontinuity anchor");
    let last_time = *times.last().expect("a last anchor time");
    assert!(
        last_time > post.1 + i128::from(TICKS_27MHZ_PER_90KHZ),
        "the clock keeps advancing after the discontinuity: post {} last {last_time}",
        post.1
    );

    // Nothing is dropped silently: every sample of both parts is on the wire
    // (each sample is one PES packet).
    let starts = wire.pes_starts_per_pid();
    let total: usize = starts.values().sum();
    assert_eq!(
        total,
        part.len() * 2,
        "every sample of both parts reaches the wire: {starts:?}"
    );
}
