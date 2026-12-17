#![no_main]

use core::time::Duration;

use broadcast_core::stage::Instant;
use buffering_runtime::pacer::{PacerConfig, RtpSendError, RtpSendPacer, RtpSpreadConfig};
use libfuzzer_sys::fuzz_target;

const CONFIG_LEN: usize = 12;
const OP_LEN: usize = 14;
const MAX_FRAMES: usize = 256;

fn millis(bytes: &[u8], field: usize) -> Duration {
    Duration::from_millis(u64::from(u16::from_le_bytes([
        bytes[field * 2],
        bytes[field * 2 + 1],
    ])))
}

fn config(bytes: &[u8]) -> Option<(PacerConfig, RtpSpreadConfig)> {
    let mut core = PacerConfig::for_rtp_profile(broadcast_core::Profile::Server);
    let core_setters = [
        PacerConfig::with_max_anchor_offset,
        PacerConfig::with_drift_rebase_interval,
        PacerConfig::with_drift_rebase_tolerance,
        PacerConfig::with_pcr_step_max,
        PacerConfig::with_behind_threshold,
        PacerConfig::with_offset_settle,
    ];
    for (field, setter) in core_setters.into_iter().enumerate() {
        core = setter(core, millis(bytes, field)).ok()?;
    }
    let mut spread = RtpSpreadConfig::for_profile(broadcast_core::Profile::Server);
    let numerator = u32::from(bytes[10] % 4);
    let denominator = u32::from(bytes[11] % 4);
    if denominator == 0 || numerator > denominator {
        return None;
    }
    spread = spread.with_spread(numerator, denominator).ok()?;
    let spread_setters = [
        RtpSpreadConfig::with_max_hold,
        RtpSpreadConfig::with_late_threshold,
        RtpSpreadConfig::with_initial_interval,
    ];
    for (field, setter) in spread_setters.into_iter().enumerate() {
        spread = setter(spread, millis(bytes, field)).ok()?;
    }
    let burst = usize::from(bytes[0]) % 64 + 1;
    spread = spread.with_max_burst_packets(burst).ok()?;
    Some((core, spread))
}

fuzz_target!(|data: &[u8]| {
    let Some((head, ops)) = data.split_at_checked(CONFIG_LEN) else {
        return;
    };
    let Some((core, spread)) = config(head) else {
        return;
    };
    let Ok(mut pacer) = RtpSendPacer::<u64, 90_000>::new(core, spread) else {
        return;
    };
    let max_hold = spread.max_hold;
    let mut now = Instant::from_nanos(1_000);
    let mut send_ts = 0u32;
    let mut accepted: Option<u32> = None;
    let mut frames = 0u32;
    let mut frame_due: Vec<Option<Instant>> = Vec::new();
    let mut last_packet: Vec<Option<u64>> = Vec::new();
    for op in ops.chunks_exact(OP_LEN) {
        if frames as usize >= MAX_FRAMES {
            break;
        }
        let count = usize::from(u16::from_le_bytes([op[0], op[1]])) % 32;
        let advance = u32::from_le_bytes([op[2], op[3], op[4], op[5]]);
        let backwards = op[10] & 1 == 1;
        let delta_ts = u32::from_le_bytes([op[10], op[11], op[12], op[13]]);
        now = now.saturating_add(Duration::from_nanos(u64::from(advance)));
        if backwards {
            send_ts = send_ts.wrapping_sub(delta_ts % 9_000);
        } else {
            send_ts = send_ts.wrapping_add(delta_ts % 9_000);
        }
        let tag = frames;
        let packets: Vec<u64> = (0..count as u64)
            .map(|index| u64::from(tag) * 1_000 + index)
            .collect();
        let queued = pacer.queued();
        match pacer.push_frame(packets, send_ts, now) {
            Ok(()) => accepted = Some(send_ts),
            Err(RtpSendError::EmptyFrame) => {
                assert_eq!(count, 0, "a non-empty frame is not refused as empty");
                assert_eq!(pacer.queued(), queued);
                continue;
            }
            Err(RtpSendError::SendClockWentBack {
                previous,
                send_ts: refused,
                ..
            }) => {
                assert_eq!(Some(previous), accepted, "refused against the last accepted reading");
                assert!(
                    i32::from_ne_bytes(refused.wrapping_sub(previous).to_ne_bytes()) < 0,
                    "only a backward step is refused"
                );
                assert_eq!(refused, send_ts);
                assert_eq!(pacer.queued(), queued, "a refused frame queues nothing");
                continue;
            }
            Err(RtpSendError::DuplicateSendTs { send_ts: refused, .. }) => {
                assert_eq!(Some(refused), accepted, "only an unmoved send clock is a duplicate");
                assert_eq!(refused, send_ts);
                assert_eq!(pacer.queued(), queued, "a refused frame queues nothing");
                continue;
            }
            Err(other) => panic!("unexpected refusal {other:?}"),
        }
        frames += 1;
        frame_due.push(None);
        last_packet.push(None);

        // Release a fuzz-chosen number of packets, so frames are left partly
        // drained when the next one arrives.
        let drain = usize::from(op[6]);
        now = release(&mut pacer, now, drain, max_hold, &mut frame_due, &mut last_packet);
        let _ = pacer.take_events();
    }
    release(&mut pacer, now, usize::MAX, max_hold, &mut frame_due, &mut last_packet);
    assert_eq!(pacer.queued(), 0, "every packet leaves");
});

/// Release up to `limit` packets at their deadlines: each leaves at its
/// deadline, a frame's packets leave in ordinal order, and no packet is due
/// later than its frame's first deadline plus `max_hold`.
fn release(
    pacer: &mut RtpSendPacer<u64, 90_000>,
    mut now: Instant,
    limit: usize,
    max_hold: Duration,
    frame_due: &mut [Option<Instant>],
    last_packet: &mut [Option<u64>],
) -> Instant {
    let mut released = 0usize;
    while released < limit
        && let Some(deadline) = pacer.next_deadline()
    {
        let at = deadline.max(now);
        let packet = pacer.poll(at).expect("a packet is due at its deadline");
        let frame = (packet / 1_000) as usize;
        let ordinal = packet % 1_000;
        let due = *frame_due
            .get_mut(frame)
            .expect("a known frame")
            .get_or_insert(deadline);
        let limit_at = due.checked_add(max_hold).unwrap_or(Instant::from_nanos(u64::MAX));
        assert!(
            deadline <= limit_at,
            "packet {packet} due {deadline:?} held past its frame start {due:?} + {max_hold:?}"
        );
        if let Some(last) = last_packet[frame] {
            assert_eq!(ordinal, last % 1_000 + 1, "packets of a frame keep their order");
        } else {
            assert_eq!(ordinal, 0, "a frame starts at its first packet");
        }
        last_packet[frame] = Some(packet);
        now = at.max(now);
        released += 1;
    }
    now
}
