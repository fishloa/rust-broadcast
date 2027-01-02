use std::collections::BTreeSet;

use broadcast_client::PauseReason;

use crate::stale_clock::{Capture, Outcome, play};
use crate::support::ts_shift::{PACKET, Shift, packet_has_pcr, packet_pid};

const SEC: u64 = 1_000_000;
const MS: u64 = 1_000;

fn config() -> broadcast_client::Config {
    test_harness::client::config()
}

fn without_audio_pes(c: &Capture, at: &[u64]) -> Capture {
    let mut drop = BTreeSet::new();
    for &us in at {
        let start = c.pes_start(c.packet_at(us), Shift::Audio);
        let next = c.pes_start(start + 1, Shift::Audio);
        let pid = packet_pid(&c.bytes[start * PACKET..]);
        for i in start..next {
            if packet_pid(&c.bytes[i * PACKET..]) == pid {
                drop.insert(i);
            }
        }
    }
    let mut bytes = Vec::with_capacity(c.bytes.len());
    let mut due = Vec::with_capacity(c.due.len());
    for (i, (p, d)) in c.bytes.chunks_exact(PACKET).zip(&c.due).enumerate() {
        if !drop.contains(&i) {
            bytes.extend_from_slice(p);
            due.push(*d);
        }
    }
    Capture { bytes, due }
}

fn samples_of(o: &Outcome, track: u32) -> Vec<i64> {
    o.samples
        .iter()
        .filter(|(t, _)| *t == track)
        .map(|(_, pts)| *pts)
        .collect()
}

fn assert_only_a_run_missing(clean: &[i64], loss: &[i64]) {
    let mut missing = Vec::new();
    let mut j = 0;
    for (i, &pts) in clean.iter().enumerate() {
        if j < loss.len() && loss[j] == pts {
            j += 1;
        } else {
            missing.push(i);
        }
    }
    assert_eq!(
        j,
        loss.len(),
        "the loss run delivered a sample not in the clean run"
    );
    assert!(
        !missing.is_empty(),
        "the removed audio frame still delivered its samples"
    );
    assert!(
        missing.windows(2).all(|w| w[1] == w[0] + 1),
        "the missing samples are not one contiguous run: {missing:?}"
    );
    assert!(
        missing[0] > 0 && missing[missing.len() - 1] + 1 < clean.len(),
        "samples remain before and after the loss: {missing:?}"
    );
}

fn report(name: &str, o: &Outcome) {
    println!(
        "{name}: pauses {:?}, starts {:?}, discontinuities {:?}, playing {}",
        o.pauses, o.starts, o.discontinuity_times, o.playing
    );
}

#[test]
fn one_audio_access_unit_lost_at_pcr_pace_does_not_pause() {
    let clean = play(&Capture::load(), config(), 0);
    assert!(clean.pauses.is_empty(), "{:?}", clean.pauses);
    let lost = without_audio_pes(&Capture::load(), &[10 * SEC]);
    let o = play(&lost, config(), 0);
    report("one audio access unit lost", &o);
    assert!(o.pauses.is_empty(), "{:?}", o.pauses);
    assert!(o.playing);
    for &(track, video) in &clean.tracks {
        let clean_pts = samples_of(&clean, track);
        let loss_pts = samples_of(&o, track);
        if video {
            assert_eq!(loss_pts, clean_pts, "video track {track}");
        } else {
            assert_only_a_run_missing(&clean_pts, &loss_pts);
        }
    }
}

#[test]
fn ten_audio_access_units_lost_within_five_seconds_do_not_pause() {
    let at: Vec<u64> = (0..10).map(|k| 10 * SEC + k * 500 * MS).collect();
    let lost = without_audio_pes(&Capture::load(), &at);
    let o = play(&lost, config(), 0);
    report("ten audio access units lost", &o);
    assert!(o.pauses.is_empty(), "{:?}", o.pauses);
    assert!(o.playing);
}

#[test]
fn a_signalled_discontinuity_and_pcr_step_still_pauses_and_restarts() {
    let mut c = Capture::load();
    let cut = c.packet_at(10 * SEC);
    let ticks = 10 * 90_000;
    let pcr_pid = c
        .bytes
        .chunks_exact(PACKET)
        .find(|p| packet_has_pcr(p))
        .map(packet_pid)
        .expect("a PCR packet");
    let flag_at = (cut..c.due.len())
        .find(|&i| {
            let p = &c.bytes[i * PACKET..(i + 1) * PACKET];
            packet_has_pcr(p) && packet_pid(p) == pcr_pid
        })
        .expect("a PCR packet at the cut");
    c.edit(flag_at, |i, p| {
        if i == flag_at {
            p[5] |= 0x80;
        }
    });
    c.shift_pcrs(cut, ticks);
    let end = c.due.len();
    for kind in [Shift::Video, Shift::Audio] {
        let first = c.pes_start(cut, kind);
        c.shift_media(first, end, ticks, kind);
    }
    let o = play(&c, config(), 0);
    report("signalled +10 s", &o);
    assert_eq!(o.pauses.len(), 1, "{:?}", o.pauses);
    let paused = o
        .pauses
        .iter()
        .find(|(_, reason, _)| *reason == PauseReason::Discontinuity)
        .expect("a Discontinuity pause");
    assert!(
        o.starts.iter().any(|(at, _)| *at >= paused.0),
        "a restart after the pause"
    );
    assert!(o.playing);
}

#[test]
fn a_minute_step_of_all_tracks_without_the_indicator_discontinues_and_restarts() {
    for ticks in [60 * 90_000, -60 * 90_000] {
        let mut c = Capture::load();
        let cut = c.packet_at(10 * SEC);
        let end = c.due.len();
        for kind in [Shift::Video, Shift::Audio] {
            let first = c.pes_start(cut, kind);
            c.shift_media(first, end, ticks, kind);
        }
        let o = play(&c, config(), 0);
        report(&format!("all tracks {ticks}"), &o);
        assert_eq!(o.discontinuities, 1, "{ticks}: {:?}", o.discontinuity_times);
        let at = o.discontinuity_times[0];
        assert_eq!(o.pauses.len(), 1, "{ticks}: {:?}", o.pauses);
        assert!(
            o.pauses
                .iter()
                .all(|(_, reason, _)| *reason == PauseReason::Discontinuity),
            "{ticks}: {:?}",
            o.pauses
        );
        assert!(
            o.starts.iter().any(|(start, _)| *start >= at),
            "{ticks}: no fresh start after the discontinuity at {at}: {:?}",
            o.starts
        );
        assert!(o.playing);
    }
}

#[test]
fn one_audio_track_step_around_the_discontinuity_threshold() {
    const ONE_MS_AT_90K: i64 = 90;
    let limit = config().buffer.jitter.discontinuity;
    let limit_ticks = i64::try_from(limit.as_micros() * 90_000 / 1_000_000).unwrap();
    for (delta, want) in [
        (limit_ticks - ONE_MS_AT_90K, 0),
        (limit_ticks + ONE_MS_AT_90K, 1),
    ] {
        let mut c = Capture::load();
        let first = c.pes_start(c.packet_at(10 * SEC), Shift::Audio);
        let end = c.due.len();
        c.shift_media(first, end, delta, Shift::Audio);
        let o = play(&c, config(), 0);
        report(&format!("one audio track step {delta} ticks"), &o);
        let pauses = o
            .pauses
            .iter()
            .filter(|(_, reason, _)| *reason == PauseReason::Discontinuity)
            .count();
        assert_eq!(pauses, want, "delta {delta} ticks: {:?}", o.pauses);
        assert!(o.playing);
    }
}

#[test]
fn an_audio_track_stepping_up_one_frame_and_back_does_not_pause() {
    let clean = play(&Capture::load(), config(), 0);
    let mut c = Capture::load();
    let up = c.pes_start(c.packet_at(10 * SEC), Shift::Audio);
    let back = c.pes_start(c.packet_at(10 * SEC + 280 * MS), Shift::Audio);
    let end = c.due.len();
    const FRAME_TICKS_90K: i64 = 2160;
    c.shift_media(up, back, FRAME_TICKS_90K, Shift::Audio);
    c.shift_media(back, end, -FRAME_TICKS_90K, Shift::Audio);
    let o = play(&c, config(), 0);
    report("audio +2160 then -2160 after 0.28 s", &o);
    assert!(o.pauses.is_empty(), "{:?}", o.pauses);
    assert!(o.playing);
    for &(track, _) in &clean.tracks {
        assert_eq!(
            samples_of(&o, track).len(),
            samples_of(&clean, track).len(),
            "track {track} sample count"
        );
    }
}
