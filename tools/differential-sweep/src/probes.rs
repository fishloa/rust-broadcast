//! The probes. Each returns `None` when it does not apply to the fixture, else
//! a JSON object that is compared field-by-field between the two trees.

use crate::{
    Cfg, Fixture, PidRaw, bump, file_len_sha, hx, hx_opt, read_capped, sha, ts_packets,
    variant_name,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

// ---------------------------------------------------------------------------
// transmux
// ---------------------------------------------------------------------------

fn codec_identity(cfg: &transmux::pipeline::CodecConfig) -> String {
    let kind = variant_name(&format!("{cfg:?}"));
    let rfc = transmux::dash::rfc6381_codec_string(cfg)
        .unwrap_or_else(|e| format!("err:{}", variant_name(&format!("{e:?}"))));
    format!("{kind}|{rfc}")
}

#[derive(Default)]
struct TrackAgg {
    samples: u64,
    bytes: u64,
    no_dts: u64,
    first_dts: Option<i64>,
    last_dts: Option<i64>,
    hasher: Vec<u8>,
}

pub fn transmux_stream(fx: &Fixture, _: &Cfg) -> Option<Value> {
    if !fx.is_ts_ext() {
        return None;
    }
    let packets = ts_packets(&fx.data)?;
    let mut d = new_ts_demux();
    let mut events: Vec<Value> = Vec::new();
    let mut agg: BTreeMap<String, TrackAgg> = BTreeMap::new();
    let mut counters: BTreeMap<String, u64> = BTreeMap::new();
    let mut drain = |d: &mut transmux::ts_demux::StreamingTsDemux, phase: &str| {
        while let Some(ev) = d.poll_event() {
            use transmux::ir::DemuxEvent;
            match ev {
                DemuxEvent::TrackAdded(spec) => events.push(json!({
                    "ev": "added", "phase": phase,
                    "track_id": format!("{:?}", spec.track_id),
                    "pid": hx_opt(spec.source_pid),
                    "program": format!("{:?}", spec.program_number),
                    "codec": codec_identity(&spec.config),
                    "timescale": spec.timescale.get(),
                })),
                DemuxEvent::TrackUpdated(spec) => {
                    bump(&mut counters, format!("updated:{:?}", spec.track_id));
                }
                DemuxEvent::TrackRemoved { track_id, .. } => events.push(json!({
                    "ev": "removed", "phase": phase, "track_id": format!("{track_id:?}"),
                })),
                DemuxEvent::TrackAbandoned {
                    reason, provenance, ..
                } => events.push(json!({
                    "ev": "abandoned", "phase": phase,
                    "reason": reason.name(), "pid": hx_opt(provenance.pid),
                })),
                DemuxEvent::Sample {
                    track_id, sample, ..
                } => {
                    let a = agg.entry(format!("{track_id:?}")).or_default();
                    a.samples += 1;
                    a.bytes += sample.data.len() as u64;
                    a.hasher.extend_from_slice(&sample.data);
                    match sample.timing.and_then(|t| t.dts()) {
                        Some(t) => {
                            a.first_dts.get_or_insert(t);
                            a.last_dts = Some(t);
                        }
                        None => a.no_dts += 1,
                    }
                }
                DemuxEvent::TracksResolved { .. } => {
                    bump(&mut counters, format!("tracks_resolved:{phase}"));
                    let seen: u64 = agg.values().map(|a| a.samples).sum();
                    counters
                        .entry("samples_before_first_resolved".into())
                        .or_insert(seen);
                }
                DemuxEvent::ClockReference { .. } => bump(&mut counters, "clock_reference"),
                DemuxEvent::Discontinuity { kind, .. } => {
                    bump(&mut counters, format!("discontinuity:{}", kind.name()));
                }
                DemuxEvent::InputDegraded { kind, .. } => {
                    bump(&mut counters, format!("degraded:{}", kind.name()));
                }
                other => bump(
                    &mut counters,
                    format!("other:{}", variant_name(&format!("{other:?}"))),
                ),
            }
        }
    };
    for p in &packets {
        d.feed(p).expect("valid timing");
        drain(&mut d, "pre_finish");
    }
    d.finish().expect("valid timing");
    drain(&mut d, "at_finish");
    let tracks: Map<String, Value> = agg
        .into_iter()
        .map(|(k, a)| {
            (
                k,
                json!({
                    "samples": a.samples, "bytes": a.bytes, "no_dts": a.no_dts,
                    "first_dts": a.first_dts, "last_dts": a.last_dts,
                    "sha256": sha(&a.hasher),
                }),
            )
        })
        .collect();
    Some(json!({
        "packets": packets.len(),
        "events": events,
        "counters": counters,
        "tracks": tracks,
    }))
}

/// `media-plane`'s `TsIngestSession` (the shared TS ingest multimux's
/// ts_udp/ts_http/srt inputs drive):
/// 7-packet feeds (UDP datagram size), every `SessionEvent` drained. Records
/// the programs/tracks announced, whether samples came before the first
/// `NewProgram`, and the per-track published sample count/bytes/first+last
/// dts/SHA-256 (compare with `transmux.stream`'s per-track numbers: any
/// shortfall is a sample the session dropped).
pub fn multimux_ts_ingest(fx: &Fixture, _: &Cfg) -> Option<Value> {
    #[cfg(feature = "baseline")]
    use broadcast_common::{Stage, Timestamp};
    #[cfg(feature = "head")]
    use broadcast_core::stage::{Instant as Timestamp, Stage};
    use media_plane::ingress::SessionEvent;
    if !fx.is_ts_ext() {
        return None;
    }
    let packets = ts_packets(&fx.data)?;
    let mut s = new_ts_session();
    let mut agg: BTreeMap<String, TrackAgg> = BTreeMap::new();
    let mut programs: Vec<Value> = Vec::new();
    // Announce order with the `ProgramId` of each programme (run 3: after #1332
    // the ids are deterministic; diff.py ignores `head_only_*` keys).
    let mut program_order: Vec<Value> = Vec::new();
    let mut counters: BTreeMap<String, u64> = BTreeMap::new();
    let mut drain = |s: &mut media_plane::ts_session::TsIngestSession| {
        while let Some(ev) = s.poll() {
            match ev {
                // `ProgramTracker` assigns `ProgramId`s by iterating a
                // `HashMap`, so the id (and the announce order) is random per
                // process for an MPTS: record the track set only, sorted, and
                // sort the programs below, so the probe is deterministic.
                SessionEvent::NewProgram { program, tracks } => {
                    let mut ids: Vec<u64> = tracks
                        .iter()
                        .filter_map(|t| format!("{:?}", t.track_id).parse().ok())
                        .collect();
                    ids.sort_unstable();
                    program_order.push(json!({"program": format!("{program:?}"), "tracks": ids}));
                    programs.push(json!(ids));
                }
                SessionEvent::Sample {
                    track_id, sample, ..
                } => {
                    if programs.is_empty() {
                        bump(&mut counters, "sample_before_new_program");
                    }
                    let a = agg.entry(format!("{track_id:?}")).or_default();
                    a.samples += 1;
                    a.bytes += sample.data.len() as u64;
                    a.hasher.extend_from_slice(&sample.data);
                    if let Some(t) = sample.timing.and_then(|t| t.dts()) {
                        a.first_dts.get_or_insert(t);
                        a.last_dts = Some(t);
                    }
                }
                other => bump(
                    &mut counters,
                    format!("other:{}", variant_name(&format!("{other:?}"))),
                ),
            }
        }
    };
    for chunk in packets.chunks(7) {
        let mut buf = Vec::with_capacity(chunk.len() * 188);
        for p in chunk {
            buf.extend_from_slice(p);
        }
        s.feed(&buf, Timestamp::ZERO).ok();
        drain(&mut s);
    }
    s.finish().ok();
    drain(&mut s);
    programs.sort_by_key(|p| p.to_string());
    let tracks: Map<String, Value> = agg
        .into_iter()
        .map(|(k, a)| {
            (
                k,
                json!({
                    "samples": a.samples, "bytes": a.bytes,
                    "first_dts": a.first_dts, "last_dts": a.last_dts,
                    "sha256": sha(&a.hasher),
                }),
            )
        })
        .collect();
    Some(
        json!({"programs": programs, "counters": counters, "tracks": tracks,
                "head_only_program_order": program_order}),
    )
}

pub fn transmux_batch(fx: &Fixture, _: &Cfg) -> Option<Value> {
    if !fx.is_ts_ext() {
        return None;
    }
    let packets = ts_packets(&fx.data)?;
    let flat: Vec<u8> = packets.iter().flat_map(|p| p.iter().copied()).collect();

    let mut demux = new_ts_demux().with_strict_pmt_order();
    if let Err(e) = demux.feed(&flat).and_then(|()| demux.finish()) {
        return Some(json!({ "err": format!("{e}") }));
    }
    let mut tracks: Vec<(transmux::TrackSpec, TrackAgg)> = Vec::new();
    let mut index: std::collections::BTreeMap<broadcast_core::ids::TrackId, usize> =
        std::collections::BTreeMap::new();
    let mut pcr = 0usize;
    while let Some(event) = demux.poll_event() {
        match event {
            transmux::DemuxEvent::TrackAdded(spec) => {
                index.insert(spec.track_id, tracks.len());
                tracks.push((spec, TrackAgg::default()));
            }
            transmux::DemuxEvent::TrackUpdated(spec) => {
                if let Some(&i) = index.get(&spec.track_id) {
                    tracks[i].0 = spec;
                }
            }
            transmux::DemuxEvent::Sample {
                track_id, sample, ..
            } => {
                if let Some(&i) = index.get(&track_id) {
                    let agg = &mut tracks[i].1;
                    agg.samples += 1;
                    agg.bytes += sample.data.len() as u64;
                    agg.hasher.extend_from_slice(&sample.data);
                }
            }
            transmux::DemuxEvent::ClockReference { pcr: Some(_), .. } => {
                pcr += 1;
            }
            _ => {}
        }
    }
    let tracks: Vec<Value> = tracks
        .iter()
        .map(|(spec, agg)| {
            json!({
                "track_id": format!("{:?}", spec.track_id),
                "pid": hx_opt(spec.source_pid),
                "program": format!("{:?}", spec.program_number),
                "codec": codec_identity(&spec.config),
                "samples": agg.samples, "bytes": agg.bytes, "sha256": sha(&agg.hasher),
            })
        })
        .collect();
    Some(json!({ "tracks": tracks, "pcr": pcr, "skipped": 0 }))
}

#[cfg(feature = "head")]
use transmux::cli::{CliResult, Emit, Opts, OutputFormat};

#[cfg(feature = "head")]
enum Output {
    Bytes(Vec<u8>),
    Manifest {
        text: String,
        segments: Vec<(String, Vec<u8>)>,
    },
}

#[cfg(feature = "head")]
#[derive(Default)]
struct CollectEmit {
    main: Vec<u8>,
    side: Vec<(String, Vec<u8>)>,
    text: Option<String>,
}

#[cfg(feature = "head")]
impl Emit for CollectEmit {
    fn append(&mut self, bytes: &[u8]) -> CliResult<()> {
        self.main.extend_from_slice(bytes);
        Ok(())
    }
    fn patch(&mut self, offset: u64, bytes: &[u8]) -> CliResult<()> {
        let start = offset as usize;
        let end = start + bytes.len();
        if self.main.len() < end {
            self.main.resize(end, 0);
        }
        self.main[start..end].copy_from_slice(bytes);
        Ok(())
    }
    fn side(&mut self, name: &str, bytes: &[u8]) -> CliResult<()> {
        self.side.push((name.to_string(), bytes.to_vec()));
        Ok(())
    }
    fn rename_side(&mut self, from: &str, to: &str) -> CliResult<()> {
        if let Some(entry) = self.side.iter_mut().find(|(name, _)| name == from) {
            entry.0 = to.to_string();
        }
        Ok(())
    }
    fn text(&mut self, text: &str) -> CliResult<()> {
        self.text = Some(text.to_string());
        Ok(())
    }
    fn seekable(&self) -> bool {
        true
    }
}

#[cfg(feature = "head")]
fn collect_run(data: &[u8], opts: &Opts) -> CliResult<Output> {
    let container = transmux::cli::detect_container(data)?;
    let mut cursor = std::io::Cursor::new(data);
    let mut emit = CollectEmit::default();
    transmux::cli::run_seekable(
        &mut cursor,
        container,
        Some(data.len() as u64),
        opts,
        &mut emit,
    )?;
    Ok(match emit.text {
        Some(text) => Output::Manifest {
            text,
            segments: emit.side,
        },
        None => Output::Bytes(emit.main),
    })
}

#[cfg(feature = "baseline")]
pub fn transmux_run(_: &Fixture, _: &Cfg) -> Option<Value> {
    None
}

#[cfg(feature = "head")]
pub fn transmux_run(fx: &Fixture, _: &Cfg) -> Option<Value> {
    if !matches!(
        fx.ext.as_str(),
        "ts" | "m2ts" | "mpg" | "mp4" | "m4s" | "mkv" | "webm" | "flv" | "ps" | "mxf"
    ) {
        return None;
    }
    // A capture whose size makes six full repackagings pointless is still
    // covered by the streaming probe above.
    let container = match transmux::cli::detect_container(&fx.data) {
        Ok(c) => c.name().to_string(),
        Err(e) => {
            return Some(json!({ "container": format!("err:{e}") }));
        }
    };
    let mut out = Map::new();
    out.insert("container".into(), json!(container));
    for fmt in [
        OutputFormat::Cmaf,
        OutputFormat::Hls,
        OutputFormat::TsHls,
        OutputFormat::Dash,
        OutputFormat::Ts,
        OutputFormat::Progressive,
    ] {
        let opts = Opts {
            format: fmt,
            ..Opts::default()
        };
        let v = match collect_run(&fx.data, &opts) {
            Err(e) => json!({ "err": format!("{e}") }),
            Ok(Output::Bytes(b)) => json!({ "bytes": b.len(), "sha256": sha(&b) }),
            Ok(Output::Manifest { text, segments }) => {
                let segs: Map<String, Value> = segments
                    .iter()
                    .map(|(n, b)| (n.clone(), json!({ "len": b.len(), "sha256": sha(b) })))
                    .collect();
                json!({ "manifest_sha256": sha(text.as_bytes()), "manifest_len": text.len(),
                        "segments": segs })
            }
        };
        out.insert(fmt.name().into(), v);
    }
    Some(Value::Object(out))
}

// ---------------------------------------------------------------------------
// dvb-si
// ---------------------------------------------------------------------------

use broadcast_core::Serialize;
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::descriptors::{AnyDescriptor, DescriptorLoop, parse_loop};
use dvb_si::tables::AnyTableSection;

/// This program's Transport Stream bounds: no PES ceiling, 4 MiB of probe
/// backlog per PID, no total, 4 MiB for PIDs no PMT has claimed (the values
/// the baseline's demuxer used).
#[cfg(feature = "head")]
const TS_LIMITS: transmux::TsDemuxLimits =
    transmux::TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_pes_unit_bytes(core::num::NonZeroUsize::MAX)
        .with_max_probe_backlog_bytes(4 << 20)
        .with_max_probe_backlog_total_bytes(usize::MAX)
        .with_max_unattributed_bytes(4 << 20)
        .with_max_degraded_events(1 << 20)
        .with_max_programs(512)
        .with_max_es_pids(2048)
        .with_max_pes_total_bytes(64 << 20)
        .with_damaged_units(transmux::UnitLossPolicy::Drop);

#[cfg(feature = "head")]
fn new_ts_demux() -> transmux::StreamingTsDemux {
    transmux::StreamingTsDemux::new(TS_LIMITS)
}
#[cfg(feature = "baseline")]
fn new_ts_demux() -> transmux::StreamingTsDemux {
    transmux::StreamingTsDemux::new()
}

#[cfg(feature = "head")]
fn new_ts_session() -> media_plane::ts_session::TsIngestSession {
    media_plane::ts_session::TsIngestSession::new(
        media_plane::ts_session::TsSessionLimits::for_profile(broadcast_core::Profile::Headend)
            .with_demux(TS_LIMITS)
            .with_held(
                media_plane::ts_session::HeldLimits::for_profile(broadcast_core::Profile::Headend)
                    .with_samples(std::num::NonZeroUsize::new(65_536).expect("non-zero"))
                    .with_bytes(64 << 20),
            )
            .with_silent_pid_settle(std::time::Duration::from_secs(1))
            .with_read_bytes(std::num::NonZeroUsize::new(65_536).expect("non-zero")),
    )
}
#[cfg(feature = "baseline")]
fn new_ts_session() -> media_plane::ts_session::TsIngestSession {
    media_plane::ts_session::TsIngestSession::new()
}

fn reserialize_section(t: &AnyTableSection<'_>) -> Option<Result<Vec<u8>, String>> {
    macro_rules! ser {
        ($t:expr) => {{
            let mut b = vec![0u8; $t.serialized_len()];
            Some(
                $t.serialize_into(&mut b)
                    .map(|_| b)
                    .map_err(|e| format!("{e:?}")),
            )
        }};
    }
    match t {
        AnyTableSection::PatSection(t) => ser!(t),
        AnyTableSection::CatSection(t) => ser!(t),
        AnyTableSection::PmtSection(t) => ser!(t),
        AnyTableSection::TsdtSection(t) => ser!(t),
        AnyTableSection::DsmccSection(t) => ser!(t),
        AnyTableSection::NitSection(t) => ser!(t),
        AnyTableSection::SdtSection(t) => ser!(t),
        AnyTableSection::BatSection(t) => ser!(t),
        AnyTableSection::UntSection(t) => ser!(t),
        AnyTableSection::IntSection(t) => ser!(t),
        AnyTableSection::SatSection(t) => ser!(t),
        AnyTableSection::EitSection(t) => ser!(t),
        AnyTableSection::TdtSection(t) => ser!(t),
        AnyTableSection::RstSection(t) => ser!(t),
        AnyTableSection::StSection(t) => ser!(t),
        AnyTableSection::TotSection(t) => ser!(t),
        AnyTableSection::AitSection(t) => ser!(t),
        AnyTableSection::ContainerSection(t) => ser!(t),
        AnyTableSection::RctSection(t) => ser!(t),
        AnyTableSection::CitSection(t) => ser!(t),
        AnyTableSection::MpeFecSection(t) => ser!(t),
        AnyTableSection::RntSection(t) => ser!(t),
        AnyTableSection::MpeIfecSection(t) => ser!(t),
        AnyTableSection::ProtectionMessage(t) => ser!(t),
        AnyTableSection::DownloadableFontInfo(t) => ser!(t),
        AnyTableSection::DitSection(t) => ser!(t),
        AnyTableSection::SitSection(t) => ser!(t),
        AnyTableSection::MpeDatagram(t) => ser!(t),
        _ => None,
    }
}

#[derive(Default)]
struct SecStat {
    sections: u64,
    parse_ok: u64,
    parse_err: u64,
    typed: u64,
    identical: u64,
    mismatch: u64,
    ser_err: u64,
    bad_crc: u64,
}

impl SecStat {
    fn to_json(&self) -> Value {
        json!({
            "sections": self.sections, "parse_ok": self.parse_ok, "parse_err": self.parse_err,
            "typed": self.typed, "identical": self.identical, "mismatch": self.mismatch,
            "ser_err": self.ser_err, "bad_crc": self.bad_crc,
        })
    }
}

#[derive(Default)]
struct DescStat {
    typed: u64,
    unknown: u64,
    err: u64,
    identical: u64,
    mismatch: u64,
    ser_err: u64,
}

fn desc_loops<'a>(t: &'a AnyTableSection<'a>) -> Vec<&'a DescriptorLoop<'a>> {
    let mut loops: Vec<&DescriptorLoop<'_>> = Vec::new();
    match t {
        AnyTableSection::PmtSection(p) => {
            loops.push(&p.program_info);
            loops.extend(p.streams.iter().map(|x| &x.es_info));
        }
        AnyTableSection::SdtSection(p) => loops.extend(p.services.iter().map(|x| &x.descriptors)),
        AnyTableSection::NitSection(p) => {
            loops.push(&p.network_descriptors);
            loops.extend(p.transport_streams.iter().map(|x| &x.descriptors));
        }
        AnyTableSection::BatSection(p) => {
            loops.push(&p.bouquet_descriptors);
            loops.extend(p.transport_streams.iter().map(|x| &x.descriptors));
        }
        AnyTableSection::EitSection(p) => loops.extend(p.events.iter().map(|x| &x.descriptors)),
        AnyTableSection::CatSection(p) => loops.push(&p.descriptors),
        AnyTableSection::TsdtSection(p) => loops.push(&p.descriptors),
        AnyTableSection::TotSection(p) => loops.push(&p.descriptors),
        _ => {}
    }
    loops
}

fn survey_descs(descs: &mut BTreeMap<String, DescStat>, t: &AnyTableSection<'_>) {
    for l in desc_loops(t) {
        for (tag, body) in l.raw_tags() {
            let mut raw = vec![tag, body.len() as u8];
            raw.extend_from_slice(body);
            let first = parse_loop(&raw).next();
            match first {
                Some(Ok(AnyDescriptor::Unknown { .. })) => {
                    descs
                        .entry(format!("0x{tag:02X} UNKNOWN"))
                        .or_default()
                        .unknown += 1;
                }
                Some(Ok(d)) => {
                    let key = if tag == 0x7F {
                        format!(
                            "0x{tag:02X}/ext 0x{:02X} {}",
                            body.first().copied().unwrap_or(0),
                            d.name()
                        )
                    } else {
                        format!("0x{tag:02X} {}", d.name())
                    };
                    let st = descs.entry(key).or_default();
                    st.typed += 1;
                    // `AnyDescriptor::reserialize` does not exist in the
                    // published baseline: identity counts are HEAD-only and
                    // reported under `head_only_*` (ignored by diff.py).
                    #[cfg(feature = "head")]
                    match d.reserialize() {
                        None => {}
                        Some(Err(_)) => st.ser_err += 1,
                        Some(Ok(v)) if v == raw => st.identical += 1,
                        Some(Ok(_)) => st.mismatch += 1,
                    }
                    #[cfg(feature = "baseline")]
                    let _ = &raw;
                }
                Some(Err(_)) | None => {
                    descs
                        .entry(format!("0x{tag:02X} PARSE_ERR"))
                        .or_default()
                        .err += 1;
                }
            }
        }
    }
}

pub fn dvb_si_sections(fx: &Fixture, _: &Cfg) -> Option<Value> {
    if !fx.is_ts_ext() {
        return None;
    }
    let packets = ts_packets(&fx.data)?;
    // Pass 1: PIDs that carry sections outside the well-known SI set.
    let mut extra: BTreeSet<u16> = BTreeSet::new();
    {
        let mut d = SiDemux::new(
            SiDemuxConfig::for_profile(broadcast_core::Profile::Headend)
                .with_gate_capacity(core::num::NonZeroUsize::MAX),
        );
        for pkt in &packets {
            for ev in d.feed(pkt) {
                if let Ok(AnyTableSection::PmtSection(pmt)) = ev.table_section() {
                    for st in &pmt.streams {
                        if [0x05u8, 0x0A, 0x0B, 0x0C, 0x0D].contains(&st.stream_type.to_u8()) {
                            extra.insert(st.elementary_pid.raw());
                        }
                    }
                }
            }
        }
    }
    let mut out = Map::new();
    for (label, repeats) in [("gated", false), ("all", true)] {
        let mut b = SiDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_gate_capacity(core::num::NonZeroUsize::MAX)
            .with_emit_repeats(repeats);
        for pid in &extra {
            b = b.with_pid(mpeg_ts::pid::Pid::from_wire_masked(*pid));
        }
        let mut demux = SiDemux::new(b);
        let mut secs: BTreeMap<String, SecStat> = BTreeMap::new();
        let mut descs: BTreeMap<String, DescStat> = BTreeMap::new();
        for pkt in &packets {
            for ev in demux.feed(pkt) {
                let orig: &[u8] = ev.bytes().as_ref();
                let key = format!("{}:{:02X}", hx(ev.pid()), ev.table_id());
                let st = secs.entry(key).or_default();
                st.sections += 1;
                if !ev.crc_ok() {
                    st.bad_crc += 1;
                }
                match ev.table_section() {
                    Err(_) => st.parse_err += 1,
                    Ok(t) => {
                        st.parse_ok += 1;
                        match reserialize_section(&t) {
                            None => {}
                            Some(r) => {
                                st.typed += 1;
                                match r {
                                    Err(_) => st.ser_err += 1,
                                    Ok(v) if v == orig => st.identical += 1,
                                    Ok(_) => st.mismatch += 1,
                                }
                            }
                        }
                        if repeats {
                            survey_descs(&mut descs, &t);
                        }
                    }
                }
            }
        }
        let secs: Map<String, Value> = secs.into_iter().map(|(k, v)| (k, v.to_json())).collect();
        out.insert(format!("sections_{label}"), Value::Object(secs));
        if repeats {
            let d: Map<String, Value> = descs
                .into_iter()
                .map(|(k, v)| {
                    (
                        k,
                        json!({ "typed": v.typed, "unknown": v.unknown, "err": v.err,
                                "head_only_identical": v.identical,
                                "head_only_mismatch": v.mismatch,
                                "head_only_ser_err": v.ser_err }),
                    )
                })
                .collect();
            out.insert("descriptors".into(), Value::Object(d));
        }
    }
    Some(Value::Object(out))
}

/// Standalone section `.bin` fixtures (a PMT, an AIT, ...): parse through the
/// dispatcher and re-serialize.
pub fn dvb_si_section_bin(fx: &Fixture, _: &Cfg) -> Option<Value> {
    if fx.ext != "bin" || fx.data.len() < 8 || fx.data.len() > 4096 {
        return None;
    }
    let sec_len = (usize::from(fx.data[1] & 0x0F) << 8) | usize::from(fx.data[2]);
    if sec_len + 3 != fx.data.len() {
        return None;
    }
    Some(match AnyTableSection::parse(&fx.data) {
        Err(e) => json!({ "parse_err": variant_name(&format!("{e:?}")) }),
        Ok(t) => {
            let ser = match reserialize_section(&t) {
                None => "n/a".to_string(),
                Some(Err(e)) => format!("ser_err:{}", variant_name(&e)),
                Some(Ok(v)) if v == fx.data => "identical".into(),
                Some(Ok(_)) => "mismatch".into(),
            };
            let mut descs: BTreeMap<String, DescStat> = BTreeMap::new();
            survey_descs(&mut descs, &t);
            let d: Map<String, Value> = descs
                .into_iter()
                .map(|(k, v)| {
                    (
                        k,
                        json!({ "typed": v.typed, "unknown": v.unknown, "err": v.err,
                                "head_only_identical": v.identical,
                                "head_only_mismatch": v.mismatch,
                                "head_only_ser_err": v.ser_err }),
                    )
                })
                .collect();
            json!({ "table": t.name(), "reserialize": ser, "descriptors": d })
        }
    })
}

// ---------------------------------------------------------------------------
// dvb-t2mi
// ---------------------------------------------------------------------------

#[cfg(feature = "head")]
fn mkpid(v: u16) -> mpeg_ts::pid::Pid {
    mpeg_ts::pid::Pid::try_new(v).expect("pid fits the 13-bit field")
}
#[cfg(feature = "baseline")]
fn mkpid(v: u16) -> u16 {
    v
}

pub fn dvb_t2mi(fx: &Fixture, _: &Cfg) -> Option<Value> {
    if !fx.is_ts_ext() {
        return None;
    }
    let packets = ts_packets(&fx.data)?;
    // PIDs seen, by packet count; try every PID with enough packets.
    let mut counts: BTreeMap<u16, u64> = BTreeMap::new();
    for p in &packets {
        *counts
            .entry((u16::from(p[1] & 0x1F) << 8) | u16::from(p[2]))
            .or_insert(0) += 1;
    }
    let mut out = Map::new();
    for (&pid, &n) in &counts {
        if n < 4 || pid == 0x1FFF || pid == 0 {
            continue;
        }
        let mut pump = dvb_t2mi::pump::T2miPump::new(mkpid(pid));
        let mut types: BTreeMap<String, u64> = BTreeMap::new();
        let (mut payload_ok, mut payload_err, mut header_err) = (0u64, 0u64, 0u64);
        let mut ind_addr = 0u64;
        for p in &packets {
            if ((u16::from(p[1] & 0x1F) << 8) | u16::from(p[2])) != pid {
                continue;
            }
            for ev in pump.feed_ts(p) {
                bump(&mut types, format!("{:02X}", ev.packet_type()));
                if ev.header().is_err() {
                    header_err += 1;
                }
                match ev.payload() {
                    Ok(pl) => {
                        payload_ok += 1;
                        if variant_name(&format!("{pl:?}")) == "IndividualAddressing" {
                            ind_addr += 1;
                        }
                    }
                    Err(_) => payload_err += 1,
                }
            }
        }
        let s = pump.stats();
        if s.t2mi_packets == 0 && s.crc_failures == 0 {
            continue;
        }
        // Inner TS recovery on the same PID.
        let mut rec = dvb_t2mi::inner_ts::InnerTsRecovery::new(mkpid(pid));
        let mut inner = Vec::new();
        for p in &packets {
            if ((u16::from(p[1] & 0x1F) << 8) | u16::from(p[2])) != pid {
                continue;
            }
            for ip in rec.feed(p) {
                inner.extend_from_slice(ip);
            }
        }
        #[cfg(feature = "head")]
        let plps: Vec<u8> = rec.plps_seen().collect();
        #[cfg(feature = "baseline")]
        let plps: Vec<u8> = Vec::new();
        let rs = rec.stats();
        out.insert(
            format!("pid_{pid:04X}"),
            json!({
                "ts_packets": s.ts_packets, "t2mi_packets": s.t2mi_packets,
                "crc_failures": s.crc_failures, "malformed": s.malformed_packets,
                "types": types, "payload_ok": payload_ok, "payload_err": payload_err,
                "header_err": header_err, "individual_addressing": ind_addr,
                "inner_bytes": inner.len(), "inner_sha256": sha(&inner),
                "head_only_plps": plps, "inner_t2mi_packets": rs.t2mi_packets,
                "inner_crc_failures": rs.crc_failures, "inner_malformed": rs.malformed_packets,
            }),
        );
    }
    Some(Value::Object(out))
}

// ---------------------------------------------------------------------------
// mpeg-ts
// ---------------------------------------------------------------------------

pub fn mpeg_ts(fx: &Fixture, _: &Cfg) -> Option<Value> {
    if !fx.is_ts_ext() {
        return None;
    }
    let packets = ts_packets(&fx.data)?;
    let (mut err, mut tei, mut pusi, mut af_err, mut pcrs) = (0u64, 0u64, 0u64, 0u64, 0u64);
    let (mut first_pcr, mut last_pcr) = (None, None);
    let mut pids: BTreeMap<String, u64> = BTreeMap::new();
    let mut cc_gaps = 0u64;
    let mut last_cc: BTreeMap<String, mpeg_ts::ts::ContinuityCounter> = BTreeMap::new();
    for raw in &packets {
        let pkt = match mpeg_ts::ts::TsPacket::parse(raw) {
            Ok(p) => p,
            Err(_) => {
                err += 1;
                continue;
            }
        };
        let key = hx(pkt.header.pid);
        bump(&mut pids, key.clone());
        tei += u64::from(pkt.header.tei);
        pusi += u64::from(pkt.header.pusi);
        if pkt.header.has_payload() {
            if let Some(&prev) = last_cc.get(&key)
                && pkt.header.continuity_counter.forward_distance_from(prev) != 1
            {
                cc_gaps += 1;
            }
            last_cc.insert(key, pkt.header.continuity_counter);
        }
        if let Some(af) = pkt.adaptation_field() {
            match af {
                Err(_) => af_err += 1,
                Ok(af) => {
                    if let Some(p) = af.pcr {
                        pcrs += 1;
                        // Only a value on the 27 MHz clock can be compared.
                        if let Ok(clock) = p.to_clock27() {
                            first_pcr.get_or_insert(clock.ticks());
                            last_pcr = Some(clock.ticks());
                        }
                    }
                }
            }
        }
    }
    let flat: Vec<u8> = packets.iter().flat_map(|p| p.iter().copied()).collect();
    let mut resync_counts = Vec::new();
    for chunk in [flat.len().max(1), 7, 1000] {
        let mut r = mpeg_ts::resync::TsResync::new(
            mpeg_ts::resync::ResyncConfig::standard()
                .with_confirmations(
                    core::num::NonZeroUsize::MIN
                        .saturating_add(mpeg_ts::resync::LOCK_CONFIRMATIONS - 1),
                )
                .with_strides(&mpeg_ts::resync::PacketStride::ALL)
                .with_unlocked(mpeg_ts::resync::Unlocked::KeepWindow),
        );
        let mut n = 0usize;
        for c in flat.chunks(chunk) {
            n += r.feed(c).len();
        }
        resync_counts.push(n);
    }
    Some(json!({
        "packets": packets.len(), "parse_err": err, "tei": tei, "pusi": pusi,
        "af_err": af_err, "pcr_count": pcrs, "first_pcr": first_pcr, "last_pcr": last_pcr,
        "cc_gaps": cc_gaps, "pids": pids, "resync_counts": resync_counts,
    }))
}

// ---------------------------------------------------------------------------
// scte35
// ---------------------------------------------------------------------------

fn scte35_one(bytes: &[u8], stats: &mut BTreeMap<String, u64>) {
    use broadcast_core::Parse;
    match scte35_splice::SpliceInfoSection::parse(bytes) {
        Err(e) => bump(stats, format!("err:{}", variant_name(&format!("{e:?}")))),
        Ok(s) => {
            bump(stats, "ok");
            let mut b = vec![0u8; s.serialized_len()];
            match s.serialize_into(&mut b) {
                Ok(_) if b == bytes => bump(stats, "identical"),
                Ok(_) => bump(stats, "mismatch"),
                Err(_) => bump(stats, "ser_err"),
            }
        }
    }
}

pub fn scte35(fx: &Fixture, _: &Cfg) -> Option<Value> {
    let mut stats: BTreeMap<String, u64> = BTreeMap::new();
    if fx.is_ts_ext() {
        let packets = ts_packets(&fx.data)?;
        let mut pids: BTreeSet<u16> = BTreeSet::new();
        {
            let mut d = SiDemux::new(
                SiDemuxConfig::for_profile(broadcast_core::Profile::Headend)
                    .with_gate_capacity(core::num::NonZeroUsize::MAX),
            );
            for pkt in &packets {
                for ev in d.feed(pkt) {
                    if let Ok(AnyTableSection::PmtSection(pmt)) = ev.table_section() {
                        for st in &pmt.streams {
                            if st.stream_type.to_u8() == 0x86 {
                                pids.insert(st.elementary_pid.raw());
                            }
                        }
                    }
                }
            }
        }
        if pids.is_empty() {
            return None;
        }
        let mut b = SiDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_gate_capacity(core::num::NonZeroUsize::MAX)
            .with_emit_repeats(true);
        for p in &pids {
            b = b.with_pid(mpeg_ts::pid::Pid::try_new(*p).expect("pid fits the 13-bit field"));
        }
        let mut d = SiDemux::new(b);
        for pkt in &packets {
            for ev in d.feed(pkt) {
                if ev.table_id() == 0xFC {
                    scte35_one(ev.bytes().as_ref(), &mut stats);
                }
            }
        }
    } else if fx.ext == "bin" && fx.data.first() == Some(&0xFC) {
        scte35_one(&fx.data, &mut stats);
    } else {
        return None;
    }
    Some(json!(stats))
}

// ---------------------------------------------------------------------------
// st291
// ---------------------------------------------------------------------------

pub fn st291(fx: &Fixture, _: &Cfg) -> Option<Value> {
    if fx.ext != "bin" || !fx.rel.contains("rtp/anc") {
        return None;
    }
    if fx.rel.ends_with("anc-rtp.bin") {
        return Some(match st291::AncRtpPayload::parse_rtp_packet(&fx.data) {
            Ok((_, p)) => json!({ "rtp": "ok", "payload": variant_name(&format!("{p:?}")) }),
            Err(e) => json!({ "rtp": format!("err:{}", variant_name(&format!("{e:?}"))) }),
        });
    }
    Some(match st291::AncDataPacket::parse(&fx.data) {
        Err(e) => json!({ "anc": format!("err:{}", variant_name(&format!("{e:?}"))) }),
        Ok(p) => {
            let mut b = vec![0u8; p.serialized_len()];
            let ser = match p.serialize_into(&mut b) {
                Ok(n) if b[..n] == fx.data[..] => "identical",
                Ok(_) => "mismatch",
                Err(_) => "ser_err",
            };
            json!({ "anc": "ok", "reserialize": ser })
        }
    })
}

// ---------------------------------------------------------------------------
// media-doctor
// ---------------------------------------------------------------------------

fn findings_json(report: &media_doctor::Report) -> Value {
    let mut by_rule: BTreeMap<String, u64> = BTreeMap::new();
    let mut lines: Vec<String> = Vec::new();
    for f in report.findings() {
        bump(&mut by_rule, format!("{}:{}", f.severity.name(), f.rule_id));
        lines.push(format!(
            "{}|{}|{}|{}|{}",
            f.severity.name(),
            f.rule_id,
            f.location.packet,
            f.location.stream,
            f.message
        ));
    }
    json!({ "total": report.len(), "by_rule": by_rule, "findings_sha256": sha(lines.join("\n").as_bytes()),
            "first": lines.iter().take(5).collect::<Vec<_>>() })
}

#[cfg(feature = "baseline")]
fn run_diagnostics(
    ts: &[u8],
    diags: &[&dyn media_doctor::Diagnostic],
    report: &mut media_doctor::Report,
) {
    media_doctor::run_all(ts, diags, report);
}

#[cfg(feature = "head")]
fn run_diagnostics(
    ts: &[u8],
    diags: &[&dyn media_doctor::Diagnostic],
    report: &mut media_doctor::Report,
) {
    let mut declared = media_doctor::PmtStreamCollector::new();
    for packet in ts.chunks_exact(mpeg_ts::ts::TS_PACKET_SIZE) {
        declared.feed(packet);
    }
    let mut runner = media_doctor::DiagnosticRunner::new(diags, &declared.finish(), report.cap());
    for packet in ts.chunks_exact(mpeg_ts::ts::TS_PACKET_SIZE) {
        runner.feed(packet);
    }
    runner.finish(report);
}

#[cfg(feature = "baseline")]
fn check_codecs(bytes: &[u8], report: &mut media_doctor::Report) {
    media_doctor::check_container_codec(bytes, report, ISOBMFF_LIMITS);
}

#[cfg(feature = "head")]
fn check_codecs(bytes: &[u8], report: &mut media_doctor::Report) {
    if !media_doctor::looks_like_isobmff(bytes) {
        return;
    }
    let total_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let config = transmux::mp4_demux::Mp4DemuxConfig::new(ISOBMFF_LIMITS)
        .with_total_len(Some(total_len))
        .with_mode(isobmff::Mode::Strict);
    let mut demux = transmux::mp4_demux::Mp4Demux::seekable(config);
    let vp9_limits = broadcast_bitstream::vp9::Vp9Limits::for_profile(broadcast_core::Profile::Headend);
    let mut checker = media_doctor::ContainerCodecChecker::new(&vp9_limits);
    let _ = transmux::mp4_demux::drive_slice(&mut demux, bytes, |_, event| {
        checker.event(&event, report);
        Ok::<(), transmux::Error>(())
    });
    if let Some(moov) = isobmff::box_types::find_box(bytes, &isobmff::init_segment::MOOV) {
        checker.sample_entries(moov, &ISOBMFF_LIMITS, report);
    }
}

pub fn media_doctor(fx: &Fixture, _: &Cfg) -> Option<Value> {
    use media_doctor::*;
    if fx.is_ts_ext() {
        let packets = ts_packets(&fx.data)?;
        let flat: Vec<u8> = packets.iter().flat_map(|p| p.iter().copied()).collect();
        let mut report = sweep_report();
        #[cfg(feature = "head")]
        let fps = FpsCadenceCheck::new(TS_LIMITS);
        #[cfg(feature = "baseline")]
        let fps = FpsCadenceCheck;
        #[cfg(feature = "head")]
        let scte35 = Scte35Check::new(
            scte35_splice::TrackerLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_open_events(core::num::NonZeroUsize::new(1024).expect("non-zero")),
        );
        #[cfg(feature = "baseline")]
        let scte35 = Scte35Check;
        let diags: [&dyn Diagnostic; 10] = [
            &SyncByteCheck,
            &PcrCheck,
            &PtsCheck,
            &CcAnomalyCheck,
            &scte35,
            &PatPmtVersionCheck,
            &ParamSetsCheck,
            &InterlaceCheck,
            &fps,
            &CodecSignallingCheck,
        ];
        run_diagnostics(&flat, &diags, &mut report);
        return Some(findings_json(&report));
    }
    if matches!(fx.ext.as_str(), "mp4" | "m4s") {
        let mut report = sweep_report();
        check_codecs(&fx.data, &mut report);
        return Some(findings_json(&report));
    }
    if fx.ext == "m3u8" {
        let text = std::str::from_utf8(&fx.data).ok()?;
        let mut report = sweep_report();
        #[cfg(feature = "head")]
        check_hls_playlist(text, &mut report, &hls_limits());
        #[cfg(feature = "baseline")]
        check_hls_playlist(text, &mut report);
        return Some(findings_json(&report));
    }
    if fx.ext == "mpd" {
        let text = std::str::from_utf8(&fx.data).ok()?;
        let mut report = sweep_report();
        #[cfg(feature = "head")]
        check_dash_mpd(text, &mut report, &mpd_limits());
        #[cfg(feature = "baseline")]
        check_dash_mpd(text, &mut report);
        return Some(findings_json(&report));
    }
    None
}

// ---------------------------------------------------------------------------
// HLS / DASH syntax
// ---------------------------------------------------------------------------

#[cfg(feature = "baseline")]
fn parse_master(text: &str) -> Result<broadcast_hls::MasterPlaylist, impl std::fmt::Debug> {
    broadcast_hls::MasterPlaylist::parse(text)
}

#[cfg(feature = "head")]
fn parse_master(text: &str) -> Result<broadcast_hls::MasterPlaylist, impl std::fmt::Debug> {
    broadcast_hls::MasterPlaylist::parse(text, &hls_limits())
}

#[cfg(feature = "baseline")]
fn parse_media(text: &str) -> Result<broadcast_hls::MediaPlaylist, impl std::fmt::Debug> {
    broadcast_hls::MediaPlaylist::parse(text)
}

#[cfg(feature = "head")]
fn parse_media(text: &str) -> Result<broadcast_hls::MediaPlaylist, impl std::fmt::Debug> {
    broadcast_hls::MediaPlaylist::parse(text, &hls_limits())
}

#[cfg(feature = "baseline")]
fn parse_mpd(bytes: &[u8]) -> Result<broadcast_dash::Mpd, impl std::fmt::Debug> {
    broadcast_dash::Mpd::parse(bytes)
}

#[cfg(feature = "head")]
fn parse_mpd(bytes: &[u8]) -> Result<broadcast_dash::Mpd, impl std::fmt::Debug> {
    use broadcast_core::ParseWith;
    broadcast_dash::Mpd::parse_with(bytes, &mpd_limits())
}

#[cfg(feature = "head")]
fn hls_limits() -> broadcast_hls::limits::Limits {
    broadcast_hls::limits::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_playlist_bytes(4 << 20)
        .with_max_segments(1_000_000)
        .with_max_segment_bytes(64 << 20)
}

#[cfg(feature = "head")]
fn mpd_limits() -> broadcast_dash::limits::Limits {
    broadcast_dash::limits::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_bytes(4 << 20)
        .with_max_depth(32)
        .with_max_elements(100_000)
        .with_max_attribute_bytes(8 * 1024)
        .with_max_attributes(256)
        .with_max_periods(1_000)
        .with_max_adaptation_sets(1_000)
        .with_max_representations(1_000)
        .with_max_timeline_entries(100_000)
        .with_max_base_urls(64)
        .with_max_segment_urls(100_000)
}

pub fn hls(fx: &Fixture, _: &Cfg) -> Option<Value> {
    if fx.ext != "m3u8" {
        return None;
    }
    let text = std::str::from_utf8(&fx.data).ok()?;
    let is_master = text.contains("#EXT-X-STREAM-INF");
    Some(if is_master {
        match parse_master(text) {
            Err(e) => json!({ "kind": "master", "err": variant_name(&format!("{e:?}")) }),
            Ok(p) => match p.to_m3u8() {
                Err(e) => json!({ "kind": "master", "ser_err": variant_name(&format!("{e:?}")) }),
                Ok(s) => {
                    json!({ "kind": "master", "identical": s == text, "rendered_sha256": sha(s.as_bytes()) })
                }
            },
        }
    } else {
        match parse_media(text) {
            Err(e) => json!({ "kind": "media", "err": variant_name(&format!("{e:?}")) }),
            Ok(p) => match p.to_m3u8() {
                Err(e) => json!({ "kind": "media", "ser_err": variant_name(&format!("{e:?}")) }),
                Ok(s) => {
                    json!({ "kind": "media", "identical": s == text, "rendered_sha256": sha(s.as_bytes()) })
                }
            },
        }
    })
}

pub fn dash(fx: &Fixture, _: &Cfg) -> Option<Value> {
    if fx.ext != "mpd" {
        return None;
    }
    let text = std::str::from_utf8(&fx.data).ok()?;
    Some(match parse_mpd(text.as_bytes()) {
        Err(e) => json!({ "err": variant_name(&format!("{e:?}")) }),
        Ok(m) => json!({ "ok": true, "periods": m.periods.len() }),
    })
}

// ---------------------------------------------------------------------------
// CLI binaries (subprocess), only when --bin-dir is given
// ---------------------------------------------------------------------------

/// A child's captured stdout/stderr is diagnostics, never a media capture.
const CHILD_OUTPUT_LIMIT: u64 = 4 * 1024 * 1024;

/// Run `bin` with `cwd` as its working directory. Inputs/outputs are passed as
/// bare relative names so the process id (different for the two sweeps) never
/// leaks into the captured output.
fn run_bin(
    bin: &std::path::Path,
    cwd: &std::path::Path,
    args: &[String],
    timeout: std::time::Duration,
) -> Value {
    use std::process::{Command, Stdio};
    let so = cwd.join("stdout.txt");
    let se = cwd.join("stderr.txt");
    let (Ok(fo), Ok(fe)) = (std::fs::File::create(&so), std::fs::File::create(&se)) else {
        return json!({ "harness_error": "tmp files" });
    };
    let child = Command::new(bin)
        .current_dir(cwd)
        .args(args)
        .stdout(Stdio::from(fo))
        .stderr(Stdio::from(fe))
        .spawn();
    let Ok(mut child) = child else {
        return json!({ "harness_error": "spawn" });
    };
    let start = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
            Err(_) => break None,
        }
    };
    let stdout = read_capped(&so, CHILD_OUTPUT_LIMIT).unwrap_or_default();
    let stderr = read_capped(&se, CHILD_OUTPUT_LIMIT).unwrap_or_default();
    match status {
        None => json!({ "timeout": true }),
        Some(s) => json!({
            "exit": s.code(), "stdout_len": stdout.len(), "stdout_sha256": sha(&stdout),
            "stderr_first": String::from_utf8_lossy(&stderr).lines().next().unwrap_or("").to_string(),
        }),
    }
}

/// A scratch directory under the caller's `RUST_BROADCAST_SCRATCH` (else
/// `TMPDIR`, else the working directory), removed when dropped. The sweep
/// builds against old checkouts, so it cannot take the workspace helper.
struct Scratch(std::path::PathBuf);

impl std::ops::Deref for Scratch {
    type Target = std::path::Path;

    fn deref(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch_dir(tag: &str) -> Scratch {
    let root = std::env::var_os("RUST_BROADCAST_SCRATCH")
        .or_else(|| std::env::var_os("TMPDIR"))
        .map_or_else(|| std::path::PathBuf::from("."), std::path::PathBuf::from);
    let dir = root.join(format!("sweep-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    Scratch(dir)
}

fn exe(dir: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
    let p = dir.join(name);
    p.is_file().then_some(p)
}

pub fn cli_dvb_tools(fx: &Fixture, cfg: &Cfg) -> Option<Value> {
    if !fx.is_ts_ext() || fx.data.len() > 30_000_000 {
        return None;
    }
    let bin = exe(cfg.bin_dir.as_deref()?, "dvb-tools")?;
    let cwd = scratch_dir("dvb-tools");
    std::fs::write(cwd.join("input.ts"), &fx.data).ok()?;
    let path = "input.ts".to_string();
    let mut out = Map::new();
    for (name, args) in [
        ("dump_json", vec!["dump", &path, "--json"]),
        ("services", vec!["services", &path]),
        ("epg", vec!["epg", &path]),
        ("pids", vec!["pids", &path]),
        ("t2mi", vec!["t2mi", &path]),
    ] {
        let args: Vec<String> = args.into_iter().map(String::from).collect();
        out.insert(
            name.into(),
            run_bin(&bin, &cwd, &args, std::time::Duration::from_secs(120)),
        );
    }
    Some(Value::Object(out))
}

pub fn cli_ts_fix(fx: &Fixture, cfg: &Cfg) -> Option<Value> {
    if !fx.is_ts_ext() || fx.data.len() > 30_000_000 {
        return None;
    }
    let bin = exe(cfg.bin_dir.as_deref()?, "ts-fix")?;
    let cwd = scratch_dir("ts-fix");
    let output = cwd.join("output.ts");
    std::fs::write(cwd.join("input.ts"), &fx.data).ok()?;
    let mut out = Map::new();
    let variants: [(&str, &[&str]); 5] = [
        ("repair_continuity", &["--repair-continuity"]),
        ("regen_psi", &["--regen-psi"]),
        ("drop_nulls", &["--drop-nulls"]),
        (
            "combo",
            &["--repair-continuity", "--regen-psi", "--drop-nulls"],
        ),
        ("restamp_interpolate", &["--restamp-pcr-interpolate"]),
    ];
    for (name, flags) in variants {
        let _ = std::fs::remove_file(&output);
        let mut args: Vec<String> = vec![
            "--input".into(),
            "input.ts".into(),
            "--output".into(),
            "output.ts".into(),
        ];
        args.extend(flags.iter().map(|s| (*s).to_string()));
        let mut v = run_bin(&bin, &cwd, &args, std::time::Duration::from_secs(120));
        if let Ok((len, digest)) = file_len_sha(&output)
            && let Value::Object(m) = &mut v
        {
            m.insert("output_len".into(), json!(len));
            m.insert("output_packets".into(), json!(len / 188));
            m.insert("output_sha256".into(), json!(digest));
        }
        out.insert(name.into(), v);
    }
    Some(Value::Object(out))
}

#[cfg(feature = "head")]
/// Bytes in one mebibyte.
const MIB: u64 = 1 << 20;

/// The hostile-input caps the sweep reads MP4 and HEIF under. The library
/// supplies none; these are the values it used to default to, and a field
/// that was unlimited stays unlimited.
const ISOBMFF_LIMITS: isobmff::Limits =
    isobmff::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(16)
        .with_max_moov_bytes(256 * MIB)
        .with_max_samples_per_track(50_000_000)
        .with_max_sample_bytes(64 << 20)
        .with_max_fragment_bytes(64 * MIB)
        .with_max_metadata_item_bytes(16 * MIB)
        .with_max_items(u32::MAX)
        .with_max_properties(u32::MAX)
        .with_max_references(u32::MAX)
        .with_max_fragment_samples(u64::MAX)
        .with_max_item_ranges(u64::MAX)
        .with_max_zero_width_trun_samples(1 << 20)
        .with_max_remembered_indexes(16)
        .with_max_carried_box_bytes(0)
        .with_max_resync_scan_bytes(u64::MAX)
        .with_max_mdat_ranges_per_fragment(1 << 16)
        .with_max_top_level_boxes(1 << 20);

const SWEEP_FINDING_CAP: usize = 100_000;

#[cfg(feature = "head")]
fn sweep_report() -> media_doctor::Report {
    media_doctor::Report::with_cap(SWEEP_FINDING_CAP)
}

#[cfg(not(feature = "head"))]
fn sweep_report() -> media_doctor::Report {
    media_doctor::Report::default()
}
