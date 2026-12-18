//! A continuity gap inside a PES over TS reaches neither the sample stream
//! nor the codec path in silence: the unit is dropped and reported.
//!
//! Built from the committed clean capture `ts/h264-aac.ts`: one TS packet of
//! its H.264 video PID (the first continuation packet after a
//! `payload_unit_start` whose PES spans more than one packet) is deleted
//! through `test_fixtures`, which leaves the PES that was in progress one
//! packet short and makes the next packet's `continuity_counter` skip a value
//! (ISO/IEC 13818-1 §2.4.3.3). `PesAssembler` hands the packet's continuity to
//! its `UnitReassembler`, which discards the unit in progress
//! (`OnGap::Discard`) and reports it; `StreamingTsDemux` publishes that report
//! as a [`broadcast_core::damage::Damage`] naming the gap.
//!
//! Both gap assertions fail if the continuity were not passed: without it the
//! assembler would splice the packets either side of the loss into one PES
//! and the demuxer would deliver it as a sample with no report.

use broadcast_core::damage::DamageKind;
use test_harness::collect::media_from_ts;

/// One MPEG-2 TS packet (ISO/IEC 13818-1 §2.4.3.2).
const TS_PACKET: usize = 188;
/// The capture: an MPEG-2 TS carrying H.264 video (PID 0x0100) and AAC audio.
const CAPTURE: &str = "ts/h264-aac.ts";
/// The capture's H.264 video PID.
const VIDEO_PID: u16 = 0x0100;

/// The PID of a 188-byte TS packet.
fn pid_of(packet: &[u8]) -> u16 {
    (u16::from(packet[1] & 0x1F) << 8) | u16::from(packet[2])
}

/// The 0-based index of the first continuation packet on `pid` in `ts`: the
/// packet after a `payload_unit_start` packet carrying that PID (a PES that
/// spans more than one TS packet).
fn first_continuation_after_a_start(ts: &[u8], pid: u16) -> Option<usize> {
    let mut started = false;
    for (index, packet) in ts.chunks_exact(TS_PACKET).enumerate() {
        if packet[0] != 0x47 || pid_of(packet) != pid {
            continue;
        }
        let pusi = packet[1] & 0x40 != 0;
        if pusi {
            started = true;
        } else if started {
            return Some(index);
        }
    }
    None
}

/// The first video sample of `ts` and the damage reports `media_from_ts`
/// published for it.
fn video_samples_and_damages(ts: &[u8]) -> (Vec<Vec<u8>>, Vec<broadcast_core::damage::Damage>) {
    let media = media_from_ts(ts).expect("demux the H.264/AAC capture");
    let samples = media
        .tracks
        .iter()
        .filter(|track| {
            track
                .spec
                .source_pid
                .is_some_and(|pid| pid.value() == VIDEO_PID)
        })
        .flat_map(|track| track.samples.iter().map(|s| s.data.to_vec()))
        .collect();
    (samples, media.damages)
}

#[test]
fn a_pes_spanning_a_continuity_gap_produces_no_sample_and_is_reported() {
    let clean = test_fixtures::read(CAPTURE);
    let (clean_samples, clean_damages) = video_samples_and_damages(&clean);
    assert!(
        !clean_samples.is_empty(),
        "the clean capture delivers video samples"
    );
    assert!(
        clean_damages
            .iter()
            .all(|damage| !damage.what().contains("continuity gap")),
        "no continuity gap in the clean capture: {clean_damages:?}"
    );
    let first = clean_samples[0].clone();
    assert!(
        clean_samples.contains(&first),
        "the same fixture without the deletion produces that sample"
    );

    // Delete the first continuation packet of the first multi-packet PES: the
    // unit in progress loses that packet's bytes and the next packet's
    // continuity_counter skips a value.
    let cut = first_continuation_after_a_start(&clean, VIDEO_PID)
        .expect("the capture's video PES spans more than one packet");
    let mut damaged = Vec::with_capacity(clean.len() - TS_PACKET);
    damaged.extend_from_slice(&clean[..cut * TS_PACKET]);
    damaged.extend_from_slice(&clean[(cut + 1) * TS_PACKET..]);

    let (damaged_samples, damaged_damages) = video_samples_and_damages(&damaged);
    assert!(
        !damaged_samples.contains(&first) && damaged_samples == clean_samples[1..],
        "the PES that spanned the continuity gap must produce no sample, and the \
         rest of the video is unchanged ({} damaged vs {} clean samples)",
        damaged_samples.len(),
        clean_samples.len()
    );
    assert!(
        damaged_damages.iter().any(|damage| {
            damage.kind() == DamageKind::MediaUnitDropped
                && damage.what().contains("continuity gap")
        }),
        "a Damage naming the continuity gap must be reported: {damaged_damages:?}"
    );
}
