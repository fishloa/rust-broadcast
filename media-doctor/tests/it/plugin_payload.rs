//! `media-doctor check --plugin <name>` (Phase 4 slice 8c): a data track's
//! samples decoded through a payload plug-in.
//!
//! No plug-in is compiled in (the MISB ST 0601 one returns after the release,
//! #4266), so a test plug-in keeps the registry and the TS reporter exercised.
//! The TS carrier is built at test time with `TsMuxStage`; its `stream_type`
//! is the PMT-table constant for PES private data
//! (`StreamType::PesPrivateData`, ISO/IEC 13818-1 Table 2-34).

use std::process::Command;
use std::time::Duration;

use broadcast_core::ids::TrackId;
use broadcast_core::stage::Instant;
use media_doctor::payload::decode_ts;
use test_harness::collect::drive;
use test_harness::collect::{Collected as Media, CollectedTrack as Track};
use transmux::TsMuxStage;
use transmux::ir::{CodecConfig, DataCarriage, DataIdentity, Sample, TrackSpec};
use transmux::mux_stage::MuxOutput;
use transmux::payload::{PayloadDecoder, PayloadRegistry, PayloadScalar, PayloadValue};

const RUN_DEADLINE: Duration = Duration::from_secs(60);
const MEDIA_TIMESCALE: u32 = 90_000;

/// A one-track TS carrying `packets` as a PES-private-data elementary stream.
fn build_ts(packets: &[Vec<u8>]) -> Vec<u8> {
    let spec = TrackSpec::new(
        TrackId::new(1),
        test_harness::values::timescale(MEDIA_TIMESCALE),
        CodecConfig::Data {
            identity: DataIdentity::Ts {
                stream_type: dvb_si::tables::pmt::StreamType::PesPrivateData.to_u8(),
                descriptors: Vec::new(),
                carriage: DataCarriage::Pes,
            },
        },
    );
    let samples: Vec<Sample> = packets
        .iter()
        .enumerate()
        .map(|(index, packet)| {
            let dts = i64::try_from(index)
                .expect("a small sample index")
                .saturating_mul(i64::from(MEDIA_TIMESCALE));
            Sample::timed(packet.clone(), dts, dts, None)
        })
        .collect();
    let media = Media::new(
        vec![Track::new(spec, samples)],
        test_harness::values::timescale(MEDIA_TIMESCALE),
    );
    let mut stage = TsMuxStage::new(None, u64::MAX, test_harness::limits::ts_max_pcr_fill());
    let outputs = drive(&mut stage, &media, Instant::ZERO).expect("mux the data track");
    let mut ts = Vec::new();
    for output in outputs {
        if let MuxOutput::Bytes(bytes) = output {
            ts.extend_from_slice(&bytes);
        }
    }
    assert!(!ts.is_empty(), "the muxer produced TS bytes");
    ts
}

fn run_media_doctor(args: &[&str]) -> std::process::Output {
    let exe = env!("CARGO_BIN_EXE_media-doctor");
    test_fixtures::process::output_bounded(Command::new(exe).args(args), RUN_DEADLINE)
        .expect("run media-doctor")
}

struct LengthPlugin;

impl PayloadDecoder for LengthPlugin {
    fn name(&self) -> &'static str {
        "test-length"
    }

    fn claims(&self, spec: &TrackSpec, _sample: &Sample) -> bool {
        matches!(spec.config, CodecConfig::Data { .. })
    }

    fn decode(&self, sample: &Sample) -> transmux::Result<Vec<PayloadValue>> {
        Ok(vec![PayloadValue::new(
            "length",
            PayloadScalar::Unsigned(sample.data.len() as u64),
        )])
    }
}

#[test]
fn a_registered_plugin_decodes_each_ts_data_track_sample() {
    let ts = build_ts(&[vec![0xAA; 7], vec![0xBB; 11]]);
    let mut registry = PayloadRegistry::new();
    registry.register(Box::new(LengthPlugin));
    let limits = transmux::TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_pes_unit_bytes(std::num::NonZeroUsize::MAX)
        .with_max_probe_backlog_bytes(1 << 20)
        .with_max_probe_backlog_total_bytes(1 << 22)
        .with_max_unattributed_bytes(1 << 20)
        .with_max_degraded_events(1 << 10)
        .with_max_programs(512)
        .with_max_es_pids(2048)
        .with_max_pes_total_bytes(64 << 20)
        .with_damaged_units(transmux::UnitLossPolicy::Drop);
    let mut decoded = Vec::new();
    decode_ts(&ts, limits, &registry, &mut |sample| {
        decoded.push((
            sample.track,
            sample.sample,
            sample.plugin,
            sample.values.to_vec(),
        ));
    });
    let lengths: Vec<u64> = decoded
        .iter()
        .map(|(_, _, _, values)| match values[0].value {
            PayloadScalar::Unsigned(length) => length,
            ref other => panic!("a length, got {other:?}"),
        })
        .collect();
    assert_eq!(lengths, vec![7, 11]);
    assert!(
        decoded
            .iter()
            .all(|(track, _, plugin, _)| *track == 1 && *plugin == "test-length")
    );
    assert_eq!(decoded[1].1, 1);
}

#[test]
fn an_unknown_plugin_is_a_usage_error_when_none_is_compiled_in() {
    let out = run_media_doctor(&[
        "check",
        "-i",
        "does-not-exist.ts",
        "--plugin",
        "not-a-plugin",
    ]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "a usage error exits 2: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("no plug-ins are compiled into this build")
            || stderr.contains("compiled-in plug-ins: motion-imagery-metadata"),
        "the error lists the compiled-in plug-ins: {stderr}"
    );
}
