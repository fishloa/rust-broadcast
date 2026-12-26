//! The H.264 picture timing SEI message's clock timestamps (ITU-T H.264
//! §D.1.3, §D.2.3) against a real capture.
//!
//! `tf1-data-pid-pts0-head-2-mb-zenith-tv.ts` carries an H.264 stream whose
//! SPS has `pic_struct_present_flag` 1 and `nal_hrd_parameters_present_flag` 0,
//! `vcl_hrd_parameters_present_flag` 0 (`CpbDpbDelaysPresentFlag` 0), and each
//! `pic_timing` message states one clock timestamp. `ffmpeg -i
//! private/fixtures/ts/tf1-data-pid-pts0-head-2-mb-zenith-tv.ts -c copy -bsf:v
//! trace_headers -f null -` reads, per message in order, `pic_struct` 1 with
//! `clock_timestamp_flag[0]` 1, `ct_type` 1, `nuit_field_based_flag` 1,
//! `counting_type` 0, `full_timestamp_flag` 0, `discontinuity_flag` 0,
//! `cnt_dropped_flag` 0, `n_frames` 10, `seconds_flag` 1, `seconds_value` 29,
//! `minutes_flag` 1, `minutes_value` 23, `hours_flag` 1, `hours_value` 12,
//! `time_offset_length` 24 and `time_offset` 0; then a message with `n_frames`
//! 8, another with 7, another with 9 and another with 14.

#![cfg(feature = "h264")]

use broadcast_bitstream::timecode::{
    CountingType, CtType, PictureTimingSei, SEI_PAYLOAD_PIC_TIMING, picture_timing_from_avc_sei_nal,
};
use broadcast_bitstream::{Findings, NalCodec, iter_annexb_nals, nal_unit_type};

mod support;

use support::pes_payloads;

const AVC_SPS: u8 = 7;
const AVC_SEI: u8 = 6;
const CAPTURE: &str = "ts/tf1-data-pid-pts0-head-2-mb-zenith-tv.ts";

/// The first `pic_timing` messages of the capture, read against its SPS.
fn picture_timings(limit: usize) -> Option<Vec<PictureTimingSei>> {
    let file = test_fixtures::require_bytes(CAPTURE, "avc_timecode")?;
    let es = pes_payloads(&file).into_values().find(|es| {
        iter_annexb_nals(es).any(|n| nal_unit_type(NalCodec::Avc, n) == Some(AVC_SPS))
    })?;
    let sps: Vec<u8> = iter_annexb_nals(&es)
        .find(|n| nal_unit_type(NalCodec::Avc, n) == Some(AVC_SPS))
        .map(<[u8]>::to_vec)?;
    let mut found = Vec::new();
    for nal in iter_annexb_nals(&es) {
        if found.len() >= limit {
            break;
        }
        if nal_unit_type(NalCodec::Avc, nal) != Some(AVC_SEI) {
            continue;
        }
        let messages = broadcast_bitstream::nal::sei_messages(&nal[1..], &mut Findings::new());
        if !messages.iter().any(|(t, _)| *t == SEI_PAYLOAD_PIC_TIMING) {
            continue;
        }
        if let Some(parsed) = picture_timing_from_avc_sei_nal(nal, &sps, &mut Findings::new()) {
            found.push(parsed);
        }
    }
    Some(found)
}

#[test]
fn the_picture_timing_clock_timestamps_match_the_ffmpeg_trace() {
    let Some(messages) = picture_timings(5) else {
        return;
    };
    assert!(
        messages.len() >= 2,
        "the capture carries pic_timing messages"
    );
    let first = &messages[0];
    assert_eq!(first.pic_struct(), Some(1), "pic_struct");
    let sets = first.clock_timestamps();
    assert_eq!(sets.len(), 1, "pic_struct 1 has NumClockTS 1");
    let set = &sets[0];
    assert_eq!(set.ct_type(), CtType::Interlaced, "ct_type 1");
    assert!(set.units_field_based(), "nuit_field_based_flag 1");
    assert_eq!(set.counting_type(), CountingType::NoDroppingNoOffset);
    assert!(!set.full_timestamp(), "full_timestamp_flag 0");
    assert!(!set.discontinuity());
    assert!(!set.cnt_dropped());
    assert_eq!(set.n_frames(), 10, "n_frames");
    assert_eq!(
        (set.seconds(), set.minutes(), set.hours()),
        (Some(29), Some(23), Some(12)),
        "seconds, minutes, hours"
    );
    assert_eq!(set.time_offset(), Some(0), "24-bit time_offset 0");
    let frames: Vec<u16> = messages
        .iter()
        .filter_map(|m| m.clock_timestamps().first().map(|s| s.n_frames()))
        .collect();
    assert_eq!(&frames[..3], &[10, 8, 7], "n_frames of the first messages");
}

#[test]
fn a_sei_nal_without_pic_timing_states_none() {
    let Some(file) = test_fixtures::require_bytes(CAPTURE, "avc_timecode") else {
        return;
    };
    let es = pes_payloads(&file)
        .into_values()
        .find(|es| iter_annexb_nals(es).any(|n| nal_unit_type(NalCodec::Avc, n) == Some(AVC_SPS)))
        .expect("an H.264 elementary stream");
    let sps: Vec<u8> = iter_annexb_nals(&es)
        .find(|n| nal_unit_type(NalCodec::Avc, n) == Some(AVC_SPS))
        .map(<[u8]>::to_vec)
        .expect("an SPS");
    let sei = iter_annexb_nals(&es)
        .find(|n| {
            nal_unit_type(NalCodec::Avc, n) == Some(AVC_SEI)
                && !broadcast_bitstream::nal::sei_messages(&n[1..], &mut Findings::new())
                    .iter()
                    .any(|(t, _)| *t == SEI_PAYLOAD_PIC_TIMING)
        })
        .map(<[u8]>::to_vec);
    let Some(sei) = sei else { return };
    let mut findings = Findings::new();
    assert!(picture_timing_from_avc_sei_nal(&sei, &sps, &mut findings).is_none());
}

#[test]
fn a_damaged_payload_is_a_finding_and_never_a_panic() {
    let Some(file) = test_fixtures::require_bytes(CAPTURE, "avc_timecode") else {
        return;
    };
    let es = pes_payloads(&file)
        .into_values()
        .find(|es| iter_annexb_nals(es).any(|n| nal_unit_type(NalCodec::Avc, n) == Some(AVC_SPS)))
        .expect("an H.264 elementary stream");
    let sps: Vec<u8> = iter_annexb_nals(&es)
        .find(|n| nal_unit_type(NalCodec::Avc, n) == Some(AVC_SPS))
        .map(<[u8]>::to_vec)
        .expect("an SPS");
    let sei = iter_annexb_nals(&es)
        .find(|n| {
            nal_unit_type(NalCodec::Avc, n) == Some(AVC_SEI)
                && broadcast_bitstream::nal::sei_messages(&n[1..], &mut Findings::new())
                    .iter()
                    .any(|(t, _)| *t == SEI_PAYLOAD_PIC_TIMING)
        })
        .map(<[u8]>::to_vec)
        .expect("a pic_timing SEI NAL");
    for cut in 0..6 {
        let mut findings = Findings::new();
        let _ = picture_timing_from_avc_sei_nal(&sei[..cut], &sps, &mut findings);
    }
    let mut findings = Findings::new();
    let truncated = picture_timing_from_avc_sei_nal(&sei[..sei.len() / 3], &sps, &mut findings);
    assert!(truncated.is_none());
    assert!(!findings.is_empty(), "a truncated payload is a finding");
}
