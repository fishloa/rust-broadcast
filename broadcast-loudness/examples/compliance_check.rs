//! Measure a 5.1 programme and check it against the Chinese NRTA targets:
//! interleaved six-channel frames into a `LoudnessMeter`, one
//! `TruePeakMeter` per channel, the result checked against every GY/T
//! profile, and a run of 3-second monitoring units classified the way GY/T
//! 379 monitors a channel.
//!
//! Run with: `cargo run -p broadcast-loudness --example compliance_check`

use std::f64::consts::PI;

use broadcast_loudness::{
    CHINESE_PROFILES, ChannelLayout, LoudnessMeter, MonitorUnit, ProfileReport, TruePeakMeter,
    classify_units, over_limit_ratio,
};

const SAMPLE_RATE: u32 = 48_000;
const SECONDS: usize = 10;
const CHANNELS: usize = 6;
const LFE: usize = 3;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut meter = LoudnessMeter::new(SAMPLE_RATE, ChannelLayout::Surround51)?;
    let mut peaks: Vec<TruePeakMeter> = (0..CHANNELS).map(|_| TruePeakMeter::new()).collect();

    let amplitude = 10.0_f64.powf(-30.0 / 20.0);
    let mut frame = [0.0_f32; CHANNELS];
    for i in 0..SECONDS * SAMPLE_RATE as usize {
        let t = i as f64 / f64::from(SAMPLE_RATE);
        for (ch, sample) in frame.iter_mut().enumerate() {
            let level = if ch == LFE { 0.0 } else { amplitude };
            *sample = (level * (2.0 * PI * 1000.0 * t).sin()) as f32;
        }
        meter.push_f32(&frame)?;
        for (peak, &sample) in peaks.iter_mut().zip(&frame) {
            peak.push_f32(sample)?;
        }
    }
    meter.finish();
    let true_peak = peaks
        .iter_mut()
        .map(TruePeakMeter::finish)
        .fold(f64::NEG_INFINITY, f64::max);
    println!(
        "integrated {:.1} LUFS, true peak {:.1} dBTP",
        meter.integrated_lufs(),
        true_peak
    );

    for profile in CHINESE_PROFILES {
        let report: ProfileReport = profile.check_meters(&meter, true_peak);
        println!(
            "{:<24} compliant {:<5} deviation {:+.1} LU, headroom {:+.1} dB",
            profile.name,
            report.is_compliant(),
            report.deviation_lu,
            report.true_peak_headroom_db
        );
    }

    let units = [-24.0, -21.5, -21.0, -23.0, -20.5, -24.5, -23.5, -22.5];
    let share = over_limit_ratio(&units).ok_or("no units")?;
    let (s3, verdict) = classify_units(MonitorUnit::ThreeSeconds, &units).ok_or("no units")?;
    println!(
        "GY/T 379 monitoring: {:.0}% of units over the limit, S3 {:.0}%: {verdict}",
        share * 100.0,
        s3 * 100.0
    );
    Ok(())
}
