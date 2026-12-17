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
//! - each packet's timestamp equals `initial_offset + (T - T0) / 300`, where
//!   `T0` is the first PCR's time and `T` is the 27 MHz transmission time of
//!   the packet's first TS byte, interpolated linearly by byte position
//!   between the neighbouring PCR anchors the TS mux wrote;
//! - the span over the whole capture equals the PCR span divided by 300;
//! - across a source discontinuity the clock stays monotonic and continuous,
//!   and every frame still reaches the wire.

use std::collections::HashMap;
use std::time::Duration;

use broadcast_common::clock33::pcr_forward_distance;
use broadcast_common::modular::Modulus;
use broadcast_core::Parse as _;
use broadcast_core::ids::TrackId;
use media_plane::PushEgress;
use media_plane::SampleCursorItem;
use mpeg_ts::TsPacket;
use mpeg_ts::pcr::PcrTimeline;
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

/// The byte offset, within a 188-byte TS packet, of the byte holding the
/// last bit of `program_clock_reference_base` (ISO/IEC 13818-1 §2.4.2.3,
/// §2.4.3.5): `mpeg_ts::pcr::PCR_BASE_LAST_BYTE`.
const PCR_BASE_LAST_BYTE: u64 = mpeg_ts::pcr::PCR_BASE_LAST_BYTE;

/// multimux's PCR step bound (`multimux::defaults::PCR_MAX_STEP`, TR 101 290
/// indicator 2.3b).
const PCR_MAX_STEP: Duration = Duration::from_millis(100);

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

/// One RTP packet read back from the wire: the byte range of its payload in
/// the concatenated TS stream and its RTP timestamp.
struct WirePacket {
    start: usize,
    end: usize,
    timestamp: u32,
}

/// One PCR anchor read from the wire: the stream byte index of the byte
/// whose last bit is the last bit of `program_clock_reference_base`, the PID
/// that carried it, its 27 MHz value, and whether its packet sets
/// `discontinuity_indicator`.
#[derive(Clone, Copy)]
struct WireAnchor {
    pos: u64,
    pid: u16,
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
            let start = stream.len();
            stream.extend_from_slice(packet.payload);
            packets.push(WirePacket {
                start,
                end: stream.len(),
                timestamp: packet.timestamp,
            });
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
                    pos: (index as u64) * (mpeg_ts::TS_PACKET_SIZE as u64) + PCR_BASE_LAST_BYTE,
                    pid: packet.header.pid.value(),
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

    /// The PCR PID of the pushed programme: the PID that carried the first
    /// PCR on the wire.
    fn pcr_pid(&self) -> mpeg_ts::pid::Pid {
        let pid = self.anchors.first().expect("a first PCR on the wire").pid;
        mpeg_ts::pid::Pid::try_new(pid).expect("a valid PID")
    }

    /// Each RTP packet's expected timestamp: `initial_offset + (T - T0) / 300
    /// mod 2^32`, where `T` is the arrival time of the packet's first TS byte
    /// on the pushed programme's PCR timeline (ISO/IEC 13818-1 §2.4.2.3),
    /// fed the wire one RTP packet at a time as the sender fed it one row at
    /// a time, and `T0` the first PCR's; a packet before the first PCR takes
    /// `initial_offset`, and no stamp goes before the previous one.
    fn expected_timestamps(&self, initial_offset: u32) -> Vec<u32> {
        let mut timeline = PcrTimeline::new(self.pcr_pid(), PCR_MAX_STEP);
        let mut out = Vec::with_capacity(self.packets.len());
        let mut last: Option<i128> = None;
        let first_pcr = i128::from(self.anchors.first().expect("a first PCR").pcr_27mhz);
        for packet in &self.packets {
            timeline.push(&self.stream[packet.start..packet.end], |_| {});
            let since_first = timeline
                .time_at(packet.start as u64)
                .map(|time| time - first_pcr);
            let time = match (since_first, last) {
                (Some(time), Some(held)) => Some(time.max(held)),
                (time, held) => time.or(held),
            };
            last = time;
            let timestamp = match time {
                Some(ticks_27mhz) => {
                    let ticks_90k =
                        i64::try_from(ticks_27mhz.div_euclid(TICKS_27MHZ_PER_90KHZ)).unwrap_or(0);
                    u32::try_from(
                        RTP_TIMESTAMP_SPACE.add_signed(u64::from(initial_offset), ticks_90k),
                    )
                    .expect("reduced modulo 2^32")
                }
                None => initial_offset,
            };
            out.push(timestamp);
        }
        out
    }

    /// The initial timestamp offset: the RTP field of the sender report sent
    /// after the first RTP packet, paired with that first packet's own
    /// timestamp (RFC 3550 §6.4.1).
    fn initial_offset(frames: &[Frame], wire: &Wire) -> u32 {
        let first_report = frames
            .iter()
            .find(|f| f.channel == 1)
            .expect("the sender report paired with the first RTP packet");
        let offset = SenderReport::parse(&first_report.payload)
            .expect("RTCP sender report")
            .rtp_timestamp;
        assert_eq!(
            offset, wire.packets[0].timestamp,
            "the RECORD report pairs NTP with the first RTP packet's timestamp"
        );
        offset
    }

    /// The stream byte index of every PES packet start on `pid`.
    fn pes_starts_on(&self, pid: u16) -> Vec<usize> {
        self.stream
            .chunks_exact(mpeg_ts::TS_PACKET_SIZE)
            .enumerate()
            .filter_map(|(index, raw)| {
                let packet = TsPacket::parse(raw).ok()?;
                (packet.header.pid.value() == pid
                    && packet.header.pusi
                    && packet.payload.is_some_and(|p| p.starts_with(&[0, 0, 1])))
                .then_some(index * mpeg_ts::TS_PACKET_SIZE)
            })
            .collect()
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

/// How a test drains the egress's queued wire messages.
#[derive(Clone, Copy)]
enum Drain {
    /// `PushTransportEgress::flush_transmit`, as `drive_push` does.
    Flush,
    /// `PushEgress::poll_transmit`, each message written with the
    /// transport's own `write_message`.
    Poll,
}

/// Write out what `egress` has queued, by `drain`.
async fn drain(egress: &mut PushTransportEgress<RtspTransport>, drain: Drain) {
    match drain {
        Drain::Flush => egress.flush_transmit().await.expect("flush"),
        Drain::Poll => {
            while let Some(message) = egress.poll_transmit() {
                egress
                    .transport_mut()
                    .write_message(&message)
                    .await
                    .expect("write");
            }
        }
    }
}

/// Push each batch of samples through a real
/// `PushTransportEgress<RtspTransport>` to a loopback record peer, with a
/// cursor discontinuity between consecutive batches. Returns every
/// interleaved frame the peer captured.
async fn push_batches(
    specs: &[transmux::TrackSpec],
    batches: &[Vec<(TrackId, Sample)>],
) -> Vec<Frame> {
    push_batches_draining(specs, batches, Drain::Flush).await
}

/// [`push_batches`], draining the queued wire messages by `mode`.
async fn push_batches_draining(
    specs: &[transmux::TrackSpec],
    batches: &[Vec<(TrackId, Sample)>],
    mode: Drain,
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
            if matches!(mode, Drain::Poll) {
                egress.flush_mux().await.expect("flush muxer");
            }
            drain(&mut egress, mode).await;
        }
    }
    egress.flush_mux().await.expect("flush muxer");
    drain(&mut egress, mode).await;
    assert!(egress.poll_transmit().is_none(), "the queue is empty");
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
    assert!(wire.anchors.len() > 1, "the stream must carry PCRs");
    for (index, pair) in wire.packets.windows(2).enumerate() {
        assert!(
            RTP_TIMESTAMP_SPACE.signed(u64::from(pair[0].timestamp), u64::from(pair[1].timestamp))
                >= 0,
            "RTP packets must not step backwards at packet {}: {} -> {}",
            index + 1,
            pair[0].timestamp,
            pair[1].timestamp
        );
    }
    let expected = wire.expected_timestamps(initial_offset);
    for (index, packet) in wire.packets.iter().enumerate() {
        assert_eq!(
            packet.timestamp, expected[index],
            "RTP packet {index} (first TS byte at {})",
            packet.start
        );
    }
}

/// The sender report owed at RECORD follows the first RTP packet and pairs
/// its NTP timestamp with that packet's RTP timestamp (RFC 3550 §6.4.1).
fn assert_record_report_pairs_with_first_packet(frames: &[Frame]) {
    let first_rtp = frames
        .iter()
        .position(|f| f.channel == 0)
        .expect("an RTP packet on the wire");
    let first_report = frames
        .iter()
        .position(|f| f.channel == 1)
        .expect("a sender report on the wire");
    assert!(
        first_report > first_rtp,
        "the RECORD sender report is sent after the first row"
    );
    let packet = RtpPacket::parse(&frames[first_rtp].payload).expect("RTP packet");
    let report = SenderReport::parse(&frames[first_report].payload).expect("RTCP sender report");
    assert_eq!(
        report.rtp_timestamp, packet.timestamp,
        "the RECORD report pairs NTP with the first row actually sent"
    );
    let rtp_before = frames[..first_report]
        .iter()
        .filter(|f| f.channel == 0)
        .count();
    assert_eq!(
        report.packet_count as usize, rtp_before,
        "the report counts every RTP packet sent before it"
    );
}

/// #5020: every pushed RTP packet carries the transmission time of its first
/// TS byte on the muxer's PCR schedule: `initial_offset + (T - T0) / 300`.
#[tokio::test]
async fn rtsp_push_timestamps_follow_the_pcr_schedule() {
    let (specs, samples) = fixture();
    let frames = push_batches(&specs, &[samples]).await;
    assert!(!frames.is_empty(), "the peer captured nothing");
    let wire = Wire::parse(&frames);
    assert!(wire.packets.len() > 1, "want many RTP packets");

    assert_record_report_pairs_with_first_packet(&frames);
    let initial_offset = Wire::initial_offset(&frames, &wire);
    assert_eq!(
        wire.packets[0].timestamp, initial_offset,
        "the first packet carries the connection's initial offset"
    );
    assert_timestamps_follow_the_schedule(&wire, initial_offset);

    // The PCR timeline spans exactly the PCR span on the 90 kHz clock: from
    // the first PCR's byte to the last PCR's byte its time advances by
    // (last PCR - first PCR) / 300.
    let mut timeline = PcrTimeline::new(wire.pcr_pid(), PCR_MAX_STEP);
    timeline.push(&wire.stream, |_| {});
    let first_anchor = wire.anchors.first().expect("a first PCR");
    let last_anchor = wire.anchors.last().expect("a last PCR");
    let pcr_span_90k = i128::from(pcr_forward_distance(
        first_anchor.pcr_27mhz,
        last_anchor.pcr_27mhz,
    )) / TICKS_27MHZ_PER_90KHZ;
    let at_first = timeline.time_at(first_anchor.pos).expect("time");
    let at_last = timeline.time_at(last_anchor.pos).expect("time");
    assert_eq!(at_last - at_first, pcr_span_90k * TICKS_27MHZ_PER_90KHZ);
    // The RTP timestamps span the timeline from the first byte to the last
    // packet's first byte: the PCR span plus the extrapolated tail past the
    // last PCR (at the last measured rate), on the 90 kHz clock.
    let last = wire.packets.last().expect("a last packet");
    let mut packet_timeline = PcrTimeline::new(wire.pcr_pid(), PCR_MAX_STEP);
    packet_timeline.push(&wire.stream, |_| {});
    let at_start = packet_timeline.time_at(first_anchor.pos).expect("time");
    let at_end = packet_timeline.time_at(last.start as u64).expect("time");
    let span = RTP_TIMESTAMP_SPACE.forward(
        u64::from(wire.packets[0].timestamp),
        u64::from(last.timestamp),
    );
    assert_eq!(span, ((at_end - at_start) / TICKS_27MHZ_PER_90KHZ) as u64);
    assert!(
        span > pcr_span_90k as u64,
        "the extrapolated tail past the last PCR is part of the span"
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
    assert_record_report_pairs_with_first_packet(&frames);
    let initial_offset = Wire::initial_offset(&frames, &wire);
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

    let post = wire
        .packets
        .iter()
        .zip(wire.expected_timestamps(initial_offset))
        .position(|(packet, _)| {
            wire.anchors.iter().any(|anchor| {
                anchor.discontinuity && (anchor.pos - PCR_BASE_LAST_BYTE) as usize >= packet.start
            })
        })
        .expect("a packet after the discontinuity");
    let after = wire.packets[post].timestamp;
    let last = wire.packets.last().expect("a last packet").timestamp;
    assert!(
        RTP_TIMESTAMP_SPACE.signed(u64::from(after), u64::from(last)) > 0,
        "the clock keeps advancing after the discontinuity: {after} -> {last}"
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

/// #5020, #5022: video stalls for about a second while audio continues, then
/// resumes. Packets keep flowing, the clock keeps advancing through the
/// stall, the stamps stay monotone, and no single step between consecutive
/// RTP packets exceeds one PCR interval: the fill PCRs follow the stream's
/// byte positions, so the interpolated clock never jumps over a bunch of
/// them.
#[tokio::test]
async fn rtsp_push_clock_through_a_video_stall_that_resumes() {
    let (specs, samples) = fixture();
    let video_spec = specs
        .iter()
        .find(|spec| spec.config.is_video())
        .expect("the fixture carries a video track");
    let video = video_spec.track_id;
    let stall_from = 30;
    let stall_frames = 25;
    let mut seen_video = 0usize;
    let mut dropped_dts: Vec<i64> = Vec::new();
    let mut batch: Vec<(TrackId, Sample)> = Vec::new();
    for (track, sample) in samples {
        if track == video {
            seen_video += 1;
            if (stall_from..stall_from + stall_frames).contains(&(seen_video - 1)) {
                dropped_dts.push(sample.timing.and_then(|t| t.dts()).unwrap_or(0));
                continue;
            }
        }
        batch.push((track, sample));
    }
    assert_eq!(
        dropped_dts.len(),
        stall_frames,
        "the stall lies within the fixture"
    );
    assert!(
        seen_video > stall_from + stall_frames,
        "video resumes after the stall"
    );
    let timescale = i64::from(video_spec.timescale.get());
    let frame = dropped_dts[1] - dropped_dts[0];
    let stall = dropped_dts[stall_frames - 1] - dropped_dts[0] + 2 * frame;
    let stall_90k = u64::try_from(stall * 90_000 / timescale).expect("a forward stall");

    let frames = push_batches(&specs, &[batch.clone()]).await;
    assert!(!frames.is_empty(), "the peer captured nothing");
    let wire = Wire::parse(&frames);
    assert_record_report_pairs_with_first_packet(&frames);
    let initial_offset = Wire::initial_offset(&frames, &wire);
    assert_timestamps_follow_the_schedule(&wire, initial_offset);

    let pcr_pid = wire.pcr_pid().value();
    let pcrs: Vec<&WireAnchor> = wire.anchors.iter().filter(|a| a.pid == pcr_pid).collect();
    let one_pcr_interval = pcrs
        .windows(2)
        .map(|pair| pcr_forward_distance(pair[0].pcr_27mhz, pair[1].pcr_27mhz))
        .max()
        .expect("two PCRs")
        / TICKS_27MHZ_PER_90KHZ as u64;
    let video_starts = wire.pes_starts_on(pcr_pid);
    let (stall_start, stall_end) = video_starts
        .windows(2)
        .map(|pair| (pair[0], pair[1]))
        .max_by_key(|(from, to)| to - from)
        .expect("two video PES");
    let during: Vec<u32> = wire
        .packets
        .iter()
        .filter(|packet| (stall_start..stall_end).contains(&packet.start))
        .map(|packet| packet.timestamp)
        .collect();
    let advance = RTP_TIMESTAMP_SPACE.forward(
        u64::from(*during.first().expect("packets during the stall")),
        u64::from(*during.last().expect("packets during the stall")),
    );
    assert!(
        advance >= stall_90k / 2,
        "the clock keeps advancing during the stall: {advance} over a {stall_90k}-tick stall"
    );
    for (index, pair) in wire.packets.windows(2).enumerate() {
        let step =
            RTP_TIMESTAMP_SPACE.signed(u64::from(pair[0].timestamp), u64::from(pair[1].timestamp));
        assert!(step >= 0, "monotone at packet {}", index + 1);
        assert!(
            step as u64 <= one_pcr_interval,
            "packet {}: a step of {step} exceeds one PCR interval ({one_pcr_interval})",
            index + 1
        );
    }
    let starts = wire.pes_starts_per_pid();
    let total: usize = starts.values().sum();
    assert_eq!(
        total,
        batch.len(),
        "every sample reaches the wire: {starts:?}"
    );
}

/// Push `audio_first` with only `audio` announced, then announce every track
/// of `specs` and push `then`, straight through the transport's own muxer,
/// to a loopback record peer. Returns every interleaved frame captured.
async fn push_audio_then_all(
    specs: &[transmux::TrackSpec],
    audio: &transmux::TrackSpec,
    audio_first: &[(TrackId, Sample)],
    then: &[(TrackId, Sample)],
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
    let mut transport = tokio::time::timeout(
        GUARD,
        RtspTransport::connect(&url, &RtspTransportConfig::default()),
    )
    .await
    .expect("connect must not hang")
    .expect("connect");
    tokio::time::timeout(GUARD, transport.setup(&[]))
        .await
        .expect("setup must not hang")
        .expect("setup");
    for (tracks, samples) in [(std::slice::from_ref(audio), audio_first), (specs, then)] {
        transport
            .media_muxer()
            .expect("a TS push carries its own mux")
            .set_tracks(tracks)
            .expect("announce tracks");
        for (track, sample) in samples {
            let messages = transport
                .media_muxer()
                .expect("a TS push carries its own mux")
                .encode_sample(*track, sample)
                .expect("encode sample");
            for message in messages {
                transport.send(&message).await.expect("send");
            }
        }
    }
    let held = transport
        .media_muxer()
        .expect("a TS push carries its own mux")
        .flush()
        .expect("flush muxer");
    for message in held {
        transport.send(&message).await.expect("send");
    }
    transport.close();
    tokio::time::timeout(GUARD, collect)
        .await
        .expect("the frame collector must finish")
        .expect("frame collector task")
}

/// #5020: when video joins an audio-only push, the muxer moves the PCR to the
/// video PID; the RTP clock follows it, staying monotone and on the new
/// PID's PCR schedule instead of freezing or running on at the audio rate.
#[tokio::test]
async fn rtsp_push_clock_follows_the_pcr_pid_when_video_joins_audio() {
    let (specs, samples) = fixture();
    let audio = specs
        .iter()
        .find(|spec| !spec.config.is_video())
        .expect("the fixture carries an audio track")
        .clone();
    let split = samples.len() / 3;
    let audio_first: Vec<(TrackId, Sample)> = samples[..split]
        .iter()
        .filter(|(track, _)| *track == audio.track_id)
        .cloned()
        .collect();
    let frames = push_audio_then_all(&specs, &audio, &audio_first, &samples[split..]).await;
    let wire = Wire::parse(&frames);
    let audio_pid = wire.anchors.first().expect("a first PCR").pid;
    let video_pid = wire.anchors.last().expect("a last PCR").pid;
    assert_ne!(audio_pid, video_pid, "the PCR moves to the video PID");
    let video_anchors: Vec<&WireAnchor> = wire
        .anchors
        .iter()
        .filter(|anchor| anchor.pid == video_pid)
        .collect();
    assert!(video_anchors.len() > 2, "video carries PCRs once it joins");

    for (index, pair) in wire.packets.windows(2).enumerate() {
        assert!(
            RTP_TIMESTAMP_SPACE.signed(u64::from(pair[0].timestamp), u64::from(pair[1].timestamp))
                >= 0,
            "RTP packets must not step backwards at packet {}: {} -> {}",
            index + 1,
            pair[0].timestamp,
            pair[1].timestamp
        );
    }
    let first = video_anchors.first().expect("a first video PCR");
    let last = video_anchors.last().expect("a last video PCR");
    let row_after = |pos: u64| {
        wire.packets
            .iter()
            .find(|packet| packet.start as u64 > pos)
            .expect("a row after the PCR")
            .timestamp
    };
    let rtp_span = RTP_TIMESTAMP_SPACE.forward(
        u64::from(row_after(first.pos)),
        u64::from(row_after(last.pos)),
    );
    let pcr_span =
        pcr_forward_distance(first.pcr_27mhz, last.pcr_27mhz) / TICKS_27MHZ_PER_90KHZ as u64;
    let tolerance = PCR_MAX_STEP.as_millis() as u64 * 90;
    assert!(
        rtp_span.abs_diff(pcr_span) <= tolerance,
        "neither frozen nor detached, the RTP clock follows the video PCRs: \
         RTP span {rtp_span} vs PCR span {pcr_span}"
    );
}

/// #5020: a caller that drains the push egress through
/// `PushEgress::poll_transmit` and writes each message with the transport's
/// `write_message` gets the same stamped wire as `flush_transmit`, and the
/// queue empties.
#[tokio::test]
async fn rtsp_push_drained_by_poll_transmit_is_stamped_on_the_pcr_schedule() {
    let (specs, samples) = fixture();
    let frames = push_batches_draining(&specs, &[samples], Drain::Poll).await;
    let wire = Wire::parse(&frames);
    assert!(
        wire.packets.len() > 1,
        "poll_transmit hands out the queued messages"
    );
    assert_record_report_pairs_with_first_packet(&frames);
    let initial_offset = Wire::initial_offset(&frames, &wire);
    assert_timestamps_follow_the_schedule(&wire, initial_offset);
    let flushed = Wire::parse(&push_batches(&specs, &[fixture().1]).await);
    assert_eq!(
        wire.stream, flushed.stream,
        "the same TS bytes as flush_transmit"
    );
}

/// One PCR read by hand from a raw TS packet (ISO/IEC 13818-1 §2.4.3.4,
/// §2.4.3.5): its PID, the stream index of the last byte of
/// `program_clock_reference_base`, `base * 300 + extension`, and the
/// `discontinuity_indicator`.
struct RawPcr {
    pid: u16,
    pos: u64,
    value: u64,
    discontinuity: bool,
}

/// Every PCR in `stream`, decoded from the packet bytes without the
/// workspace's parsers.
fn raw_pcrs(stream: &[u8]) -> Vec<RawPcr> {
    let mut out = Vec::new();
    for (index, p) in stream.chunks_exact(188).enumerate() {
        let has_adaptation = p[3] & 0x20 != 0;
        if p[0] != 0x47 || !has_adaptation || p[4] < 7 || p[5] & 0x10 == 0 {
            continue;
        }
        let base = u64::from(p[6]) << 25
            | u64::from(p[7]) << 17
            | u64::from(p[8]) << 9
            | u64::from(p[9]) << 1
            | u64::from(p[10]) >> 7;
        let extension = u64::from(p[10] & 0x01) << 8 | u64::from(p[11]);
        out.push(RawPcr {
            pid: u16::from(p[1] & 0x1F) << 8 | u16::from(p[2]),
            pos: index as u64 * 188 + 10,
            value: base * 300 + extension,
            discontinuity: p[5] & 0x80 != 0,
        });
    }
    out
}

/// #5020: an oracle independent of `PcrTimeline`. For rows whose first byte
/// lies between two PCRs that the sender had both seen when it stamped the
/// row (the later one inside the row), the stamp is worked out here from the
/// raw PCR fields and byte offsets: the byte time is linear between the two
/// PCRs (ISO/IEC 13818-1 §2.4.2.2), and the stamp is the initial offset plus
/// that time minus the first PCR, in 90 kHz ticks.
#[tokio::test]
async fn rtsp_push_stamps_match_a_hand_computed_pcr_interpolation() {
    let (specs, samples) = fixture();
    let frames = push_batches(&specs, &[samples]).await;
    let wire = Wire::parse(&frames);
    let initial_offset = Wire::initial_offset(&frames, &wire);
    let pcr_pid = wire.pcr_pid().value();
    let pcrs: Vec<RawPcr> = raw_pcrs(&wire.stream)
        .into_iter()
        .filter(|pcr| pcr.pid == pcr_pid)
        .collect();
    assert!(pcrs.iter().all(|pcr| !pcr.discontinuity), "one time base");
    let first = pcrs.first().expect("a first PCR").value;
    let mut checked = 0;
    for (index, packet) in wire.packets.iter().enumerate().skip(1) {
        let start = packet.start as u64;
        let end = packet.end as u64;
        let Some(next) = pcrs.iter().position(|pcr| pcr.pos > start) else {
            break;
        };
        if next == 0 || pcrs[next].pos >= end {
            continue;
        }
        let (lo, hi) = (&pcrs[next - 1], &pcrs[next]);
        let time = lo.value + (start - lo.pos) * (hi.value - lo.value) / (hi.pos - lo.pos);
        let expected =
            initial_offset.wrapping_add(u32::try_from((time - first) / 300).expect("fits"));
        if expected.wrapping_sub(wire.packets[index - 1].timestamp) > u32::MAX / 2 {
            continue;
        }
        assert_eq!(packet.timestamp, expected, "row {index} at byte {start}");
        checked += 1;
        if checked == 5 {
            break;
        }
    }
    assert_eq!(checked, 5, "five rows checked by hand");
}
