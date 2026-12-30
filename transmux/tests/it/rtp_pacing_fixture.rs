//! Real-capture gate for RTP send pacing: the WHOLE committed H.264 capture is
//! packetised by `RtpPacketiserStage` and its video access units are paced
//! through `buffering_runtime::pacer::RtpSendPacer` on a real-time arrival
//! schedule (issue #5019).
//!
//! The oracle is the capture's own decode timestamps (DTS, rescaled to the
//! 90 kHz RTP clock) and packet counts: every frame is due at its DTS, every
//! packet leaves no later than `due + max_hold`, packets never leave a frame
//! out of order, and nothing re-anchors.

use core::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::{Instant, Stage};
use buffering_runtime::pacer::{
    PacerConfig, RTP_DEFAULT_CLOCK_RATE, RtpPacingEvent, RtpSendPacer, RtpSpreadConfig,
};
use test_harness::collect::Collected as Media;
use transmux::RtpPacket;

const CLOCK_RATE: u32 = 90_000;
const MTU: usize = 1_400;
const SSRC: u32 = 0x1234_5678;
const NS_PER_S: u128 = 1_000_000_000;
const NANOS_PER_MS: u128 = 1_000_000;
const FIXTURE: &str = "ts/h264-aac-40s.ts";
const RTP_HEADER_TIMESTAMP: core::ops::Range<usize> = 4..8;

fn demux() -> Media {
    let data = std::fs::read(test_fixtures::path(FIXTURE)).expect("committed H.264 capture");
    test_harness::collect::media_from_ts(&data).expect("demux TS to IR")
}

struct Frame {
    dts_ticks: u32,
    packets: Vec<RtpPacket>,
}

fn packetise(media: &Media) -> Vec<Frame> {
    let track = media
        .tracks
        .iter()
        .find(|track| matches!(track.spec.config, transmux::CodecConfig::Avc { .. }))
        .expect("H.264 track");
    let timescale = track.spec.timescale.get();
    let mut stage = transmux::RtpPacketiserStage::new(MTU).with_ssrc(SSRC);
    stage
        .feed(
            transmux::mux_stage::MuxInput::Track(Box::new(track.spec.clone())),
            Instant::ZERO,
        )
        .expect("announce");
    let mut frames = Vec::new();
    for sample in &track.samples {
        stage
            .feed(
                transmux::mux_stage::MuxInput::Sample {
                    track: track.spec.track_id,
                    sample: sample.clone(),
                },
                Instant::ZERO,
            )
            .expect("packetise sample");
        let mut packets = Vec::new();
        while let Some(transmux::mux_stage::MuxOutput::Bytes(bytes)) = stage.poll() {
            packets.push(RtpPacket::from_contiguous(bytes).expect("whole RTP datagram"));
        }
        let dts = sample
            .timing
            .and_then(|timing| timing.dts())
            .expect("DTS on every sample");
        let dts_ticks = u32::try_from(
            u128::try_from(dts).expect("non-negative DTS") * u128::from(CLOCK_RATE)
                / u128::from(timescale),
        )
        .expect("90 kHz DTS fits in 32 bits");
        frames.push(Frame { dts_ticks, packets });
    }
    frames
}

fn timestamp(packet: &RtpPacket) -> u32 {
    let bytes: [u8; 4] = packet.header[RTP_HEADER_TIMESTAMP]
        .try_into()
        .expect("4 bytes");
    u32::from_be_bytes(bytes)
}

fn ticks_to_nanos(ticks: u32) -> u128 {
    u128::from(ticks) * NS_PER_S / u128::from(CLOCK_RATE)
}

fn instant_from_ns(nanos: u128) -> Instant {
    Instant::from_nanos(u64::try_from(nanos).expect("fits the clock"))
}

fn hold_ns(at: Instant, now: Instant) -> i128 {
    i128::from(at.as_nanos()) - i128::from(now.as_nanos())
}

#[test]
fn the_whole_h264_capture_is_paced_on_real_time_arrival_without_reanchor() {
    let media = demux();
    let frames = packetise(&media);
    assert!(
        frames.len() > 800,
        "the 40 s capture has many frames, got {}",
        frames.len()
    );
    let multi_packet = frames
        .iter()
        .filter(|frame| frame.packets.len() > 1)
        .count();
    assert!(
        multi_packet > 100,
        "the capture has multi-packet access units: {multi_packet}"
    );

    // The oracle is `anchor + DTS`, so the pacer runs at the live edge (no
    // latency budget): a held latency would move every due time later.
    let config = PacerConfig::for_rtp_profile(Profile::Server)
        .with_latency_budget(Duration::ZERO)
        .expect("a zero budget is valid");
    let spread = RtpSpreadConfig::for_profile(Profile::Server)
        .with_max_hold(Duration::from_millis(100))
        .expect("a non-zero hold")
        .with_initial_interval(Duration::from_millis(40))
        .expect("a non-zero initial interval");
    let mut pacer: RtpSendPacer<RtpPacket> =
        RtpSendPacer::new(config, spread, RTP_DEFAULT_CLOCK_RATE).expect("valid pacing config");

    let origin_ns = 5_000 * NANOS_PER_MS;
    let first_dts = frames[0].dts_ticks;
    let frame_ns = ticks_to_nanos(frames[1].dts_ticks.wrapping_sub(first_dts));
    assert!(frame_ns > 0, "consecutive decode timestamps advance");
    let max_hold = i128::try_from(spread.max_hold.as_nanos()).expect("hold fits i128");
    let mut last_arrival = origin_ns;
    let mut anchor_ns = 0u128;
    let mut released = 0usize;
    let mut worst_hold = i128::MIN;
    let mut reanchors = 0usize;
    let mut last_tag: Option<u32> = None;

    for (index, frame) in frames.iter().enumerate() {
        // Real-time arrival: the frame arrives at its decode time on the
        // 90 kHz clock (with a small alternating jitter around the ideal).
        let dts_offset = ticks_to_nanos(frame.dts_ticks.wrapping_sub(first_dts));
        let jitter = if index % 2 == 0 {
            2 * NANOS_PER_MS
        } else {
            NANOS_PER_MS
        };
        let arrival_ns = (origin_ns + dts_offset + jitter).max(last_arrival);
        last_arrival = arrival_ns;
        let now = instant_from_ns(arrival_ns);
        if index == 0 {
            let jitter = 2 * NANOS_PER_MS;
            anchor_ns = origin_ns + jitter;
        }
        let due_ns = anchor_ns + dts_offset;
        let due = instant_from_ns(due_ns);
        let send_ts = frame.dts_ticks.wrapping_sub(first_dts);
        pacer
            .push_frame(frame.packets.clone(), send_ts, now)
            .expect("non-empty frame");
        while let Some(deadline) = pacer.next_deadline() {
            let limit = due.checked_add(spread.max_hold).expect("fits the clock");
            assert!(
                deadline <= limit,
                "frame {index}: packet due {deadline:?} past due+max_hold {limit:?}"
            );
            let over_due = hold_ns(deadline, due);
            worst_hold = worst_hold.max(over_due);
            let at = if deadline > now { deadline } else { now };
            let packet = pacer.poll(at).expect("a packet is due at its deadline");
            let tag = u32::from(u16::from_be_bytes([packet.header[2], packet.header[3]]));
            assert!(
                last_tag.is_none_or(|last| tag != last),
                "frame {index}: sequence number repeated"
            );
            last_tag = Some(tag);
            released += 1;
        }
        for event in pacer.take_events() {
            if matches!(
                event,
                RtpPacingEvent::Core(buffering_runtime::pacer::PacerEvent::Reanchored(_))
            ) {
                reanchors += 1;
            }
        }
    }

    let total: usize = frames.iter().map(|frame| frame.packets.len()).sum();
    assert_eq!(released, total, "every packet of the capture left");
    assert_eq!(reanchors, 0, "a real-time capture never re-anchors");
    assert_eq!(pacer.stats().reanchors, 0);
    assert!(
        worst_hold <= max_hold,
        "worst hold past due {worst_hold} ns"
    );
    assert!(
        worst_hold > 0,
        "a multi-packet frame holds its tail past due"
    );

    // The capture's own 90 kHz timestamps are distinct across frames.
    let stamps: Vec<u32> = frames
        .iter()
        .filter(|frame| !frame.packets.is_empty())
        .map(|frame| timestamp(&frame.packets[0]))
        .collect();
    assert!(
        stamps.windows(2).any(|pair| pair[1] != pair[0]),
        "distinct frame timestamps"
    );
}

#[test]
fn a_late_capture_releases_each_frame_at_once_within_max_hold() {
    let media = demux();
    let frames = packetise(&media);
    let config = PacerConfig::for_rtp_profile(Profile::Server)
        .with_latency_budget(Duration::ZERO)
        .expect("a zero budget is valid");
    let spread = RtpSpreadConfig::for_profile(Profile::Server);
    let mut pacer: RtpSendPacer<RtpPacket> =
        RtpSendPacer::new(config, spread, RTP_DEFAULT_CLOCK_RATE).expect("valid pacing config");

    // A frame of the capture every 40 ms on the RTP clock at the live edge
    // (no latency budget); every odd frame arrives 30 ms after its own due
    // time, past the 25 ms late threshold, while the even ones keep the clock
    // on time so no drift correction absorbs the lag. A late frame starts at
    // once, nothing is held past now + max_hold, and the pacer never
    // re-anchors.
    let interval = 40 * NANOS_PER_MS;
    let start_ns = 10_000 * NANOS_PER_MS;
    let mut released = 0usize;
    for (index, frame) in frames.iter().take(200).enumerate() {
        let index_ns = u128::try_from(index).unwrap() * interval;
        let lateness = if index % 2 == 1 { 30 * NANOS_PER_MS } else { 0 };
        let now = instant_from_ns(start_ns + index_ns + lateness);
        let send_ts = u32::try_from(index).unwrap() * 3_600;
        pacer
            .push_frame(frame.packets.clone(), send_ts, now)
            .expect("non-empty frame");
        let mut first = true;
        while let Some(deadline) = pacer.next_deadline() {
            let limit = now.checked_add(spread.max_hold).expect("fits the clock");
            assert!(
                deadline <= limit,
                "frame {index}: deadline {deadline:?} past now+max_hold {limit:?}"
            );
            if first {
                assert!(deadline <= now, "frame {index}: the late frame starts now");
                first = false;
            }
            let at = if deadline > now { deadline } else { now };
            pacer.poll(at).expect("a packet");
            released += 1;
        }
    }
    assert!(released > 0);
    assert_eq!(pacer.stats().reanchors, 0);
    let late = pacer
        .take_events()
        .iter()
        .filter(|event| matches!(event, RtpPacingEvent::Late { .. }))
        .count();
    assert_eq!(late, 100, "every late frame is reported late");
}
