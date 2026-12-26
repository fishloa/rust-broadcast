//! `media-doctor` CLI binary.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::net::{SocketAddr, UdpSocket};
use std::path::Path;
use std::process;
use std::thread;
use std::time::{Duration, Instant};

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use clap::Parser;
use media_doctor::cli::{CheckArgs, CheckDashArgs, CheckHlsArgs, FailArgs, WatchArgs};
use media_doctor::metrics_server::{self, MetricsPublisher, MetricsServerConfig};
use media_doctor::{
    CcAnomalyCheck, CodecSignallingCheck, Diagnostic, DiagnosticRunner, FpsCadenceCheck,
    InterlaceCheck, ParamSetsCheck, PatPmtVersionCheck, PcrCheck, PmtStreamCollector, PtsCheck,
    Report, Scte35Check, SyncByteCheck, TrackFactsCheck, WatchState, check_dash_mpd,
    check_hls_playlist, check_mp4_file, looks_like_isobmff,
};
use tokio_util::sync::CancellationToken;

/// The CLI's PES unit ceiling for a Transport Stream: 64 MiB.
const CLI_TS_MAX_PES_UNIT_BYTES: core::num::NonZeroUsize =
    match core::num::NonZeroUsize::new(64 << 20) {
        Some(bytes) => bytes,
        None => core::num::NonZeroUsize::MIN,
    };

/// The CLI's Transport Stream bounds: a 64 MiB PES unit, 4 MiB of probe
/// backlog per PID, 64 MiB across PIDs, 4 MiB for PIDs no PMT has claimed. An
/// analysis tool wants every unit, so a damaged one is delivered flagged
/// rather than dropped.
const CLI_TS_DEMUX_LIMITS: transmux::TsDemuxLimits =
    transmux::TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_pes_unit_bytes(CLI_TS_MAX_PES_UNIT_BYTES)
        .with_max_probe_backlog_bytes(4 << 20)
        .with_max_probe_backlog_total_bytes(64 << 20)
        .with_max_unattributed_bytes(4 << 20)
        .with_max_degraded_events(1 << 20)
        .with_max_programs(512)
        .with_max_es_pids(2048)
        .with_max_pes_total_bytes(64 << 20)
        .with_damaged_units(transmux::UnitLossPolicy::Drop)
        .with_damaged_units(transmux::UnitLossPolicy::DeliverFlagged);

/// Open splice events each SCTE-35 PID tracker holds.
const SCTE35_LIMITS: scte35_splice::TrackerLimits =
    scte35_splice::TrackerLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_open_events(match core::num::NonZeroUsize::new(1024) {
            Some(n) => n,
            None => core::num::NonZeroUsize::MIN,
        });

/// Bytes of one HLS playlist this binary reads.
const PLAYLIST_BYTES: u64 = 4 << 20;
/// Bytes of one MPD this binary reads.
const MPD_BYTES: u64 = 4 << 20;
/// A whole HLS playlist.
const PLAYLIST_LIMIT: Limit = Limit::new("HLS playlist", PLAYLIST_BYTES);
/// A whole MPD.
const MPD_LIMIT: Limit = Limit::new("MPD", MPD_BYTES);

/// The parse bounds `check-hls` validates under. A playlist is read whole up
/// to [`PLAYLIST_BYTES`] and no count in it can exceed its length, so none of
/// these can report a readable playlist as unparseable. `check-hls` never
/// fetches a segment body, so its `max_segment_bytes` field is only a required
/// value, not a cap this command applies.
const HLS_PARSE_LIMITS: broadcast_hls::limits::Limits =
    broadcast_hls::limits::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_playlist_bytes(PLAYLIST_BYTES as usize)
        .with_max_segments(PLAYLIST_BYTES as usize)
        .with_max_segment_bytes(PLAYLIST_BYTES as usize);

/// The parse bounds `check-dash` validates under: every count in an MPD read
/// up to [`MPD_BYTES`] is bounded by its length.
const DASH_PARSE_LIMITS: broadcast_dash::limits::Limits =
    broadcast_dash::limits::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_bytes(MPD_BYTES as usize)
        .with_max_depth(MPD_BYTES as usize)
        .with_max_elements(MPD_BYTES as usize)
        .with_max_attribute_bytes(MPD_BYTES as usize)
        .with_max_attributes(MPD_BYTES as usize)
        .with_max_periods(MPD_BYTES as usize)
        .with_max_adaptation_sets(MPD_BYTES as usize)
        .with_max_representations(MPD_BYTES as usize)
        .with_max_timeline_entries(MPD_BYTES as usize)
        .with_max_base_urls(MPD_BYTES as usize)
        .with_max_segment_urls(MPD_BYTES as usize);

/// The `Cli` of the library with the exit-status flag beside each check.
#[derive(clap::Parser)]
#[command(
    name = "media-doctor",
    version,
    about = "DVB/MPEG-TS diagnostics harness"
)]
enum Command {
    /// Run diagnostic checks against a Transport Stream.
    Check {
        #[command(flatten)]
        args: CheckArgs,
        #[command(flatten)]
        fail: FailArgs,
    },
    /// Validate an HLS playlist (.m3u8).
    CheckHls {
        #[command(flatten)]
        args: CheckHlsArgs,
        #[command(flatten)]
        fail: FailArgs,
    },
    /// Validate a DASH MPD (.mpd).
    CheckDash {
        #[command(flatten)]
        args: CheckDashArgs,
        #[command(flatten)]
        fail: FailArgs,
    },
    /// Continuously ingest a live UDP MPEG-TS feed, serving Prometheus metrics.
    Watch(WatchArgs),
}

fn main() {
    broadcast_common::cli_pipe::quiet_on_closed_pipe();
    match Command::parse() {
        Command::Check { args, fail } => {
            let registry = match media_doctor::payload::registry(&args.plugin) {
                Ok(registry) => registry,
                Err(message) => {
                    clap::Error::raw(clap::error::ErrorKind::InvalidValue, message).exit()
                }
            };
            finish(run_check(&args, &registry, fail));
        }
        Command::CheckHls { args, fail } => finish(run_check_hls(&args, fail)),
        Command::CheckDash { args, fail } => finish(run_check_dash(&args, fail)),
        Command::Watch(args) => {
            if let Err(e) = run_watch(&args) {
                eprintln!("error: {e}");
                process::exit(1);
            }
        }
    }
}

/// Exit status of a `check` run: 1 when it failed or its report holds an
/// error (a warning too under `--warnings-as-errors`).
fn finish(outcome: Result<bool, Box<dyn std::error::Error>>) {
    match outcome {
        Ok(false) => {}
        Ok(true) => process::exit(1),
        Err(e) => {
            eprintln!("error: {e}");
            process::exit(1);
        }
    }
}

/// The 188-byte MPEG-2 TS packet length (ISO/IEC 13818-1 §2.4.3.2), from the
/// workspace's owner of the constant rather than a local literal.
const TS_PACKET_SIZE: usize = mpeg_ts::ts::TS_PACKET_SIZE;
/// Size of one read from the input stream.
const STREAM_CHUNK_LEN: usize = 65_536;

/// How a bounded leading prefix routes the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Routed {
    /// Stream the TS diagnostics over the file.
    Ts,
    /// Stream the container checks over the file.
    Mp4,
    /// Not an MP4: the container checks have nothing to say.
    Other,
}

/// Largest prefix read to route an input: 4 MiB.
const PROBE_PREFIX_MAX: usize = 4 << 20;

/// Longest prefix `container_probe::probe` examines, so a prefix this long
/// reproduces a whole-file probe without reading the whole file.
const PROBE_READ_LEN: usize = container_probe::DEFAULT_BUDGET;

/// The longest wrapped TS record `container-probe` recognises: 188-byte
/// packet + 16-byte RS parity + 4-byte M2TS `TP_extra_header`
/// (ETSI EN 300 421 §5.2.2 / BDAV).
const MAX_WRAPPED_STRIDE: usize = 208;

/// The TS lattice `prefix` decides: the packet `stride` (188 plain TS, 192
/// M2TS, 204 RS-framed, 208 M2TS-over-RS) and the byte offset of the first
/// sync byte.
///
/// `container-probe` reports the lattice it matched, and `phase` is the offset
/// of the first **sync byte** (its lattice search walks `phase + n*stride` and
/// tests for `0x47` at each position), so it already sits past any 4-byte M2TS
/// `TP_extra_header`. The 188 bytes starting there are the packet itself,
/// whatever the wrapper around it is.
///
/// Anything that is not *decidedly* a TS returns `None`: the TS diagnostics
/// read the input as a raw packet lattice and produce meaningless noise on a
/// non-TS, so an undecided input must not take that path.
fn ts_lattice(prefix: &[u8]) -> Option<(usize, usize)> {
    let (stride, phase) = match container_probe::probe(prefix) {
        container_probe::Probe::Identified {
            format: container_probe::Format::MpegTs,
            detail: container_probe::Detail::Ts { stride, phase, .. },
            ..
        } => (usize::from(stride), usize::from(phase)),
        // A tie that includes TS is still worth the TS diagnostics — they are
        // the ones that would otherwise have been skipped. `Detail` only ever
        // carries the lattice for a TS candidate.
        container_probe::Probe::Ambiguous { candidates, .. } => {
            candidates.iter().find_map(|c| match c.detail {
                container_probe::Detail::Ts { stride, phase, .. } => {
                    Some((usize::from(stride), usize::from(phase)))
                }
                _ => None,
            })?
        }
        // `Probe` is `#[non_exhaustive]`: any future outcome that is not a
        // decided TS goes to the container path.
        _ => return None,
    };
    (TS_PACKET_SIZE..=MAX_WRAPPED_STRIDE)
        .contains(&stride)
        .then_some((stride, phase))
}

/// Read the leading prefix used to decide the TS lattice.
fn read_probe_prefix(file: &mut File, len: u64) -> io::Result<Vec<u8>> {
    let want = usize::try_from(len)
        .unwrap_or(PROBE_READ_LEN)
        .min(PROBE_READ_LEN);
    file.seek(SeekFrom::Start(0))?;
    let mut prefix = vec![0u8; want];
    let read = read_full(file, &mut prefix)?;
    prefix.truncate(read);
    Ok(prefix)
}

/// Feed every 188-byte packet of the capture at `path` to `on_packet`.
///
/// Records are `stride` bytes apart starting at `phase`; only the leading 188
/// bytes of each are the packet (the rest is the wrapper the framing adds).
/// Reads through a [`std::io::BufReader`] of [`STREAM_CHUNK_LEN`], so a
/// multi-gigabyte capture never needs that much memory.
fn for_each_packet(
    path: &Path,
    stride: usize,
    phase: usize,
    mut on_packet: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let mut reader = io::BufReader::with_capacity(STREAM_CHUNK_LEN, File::open(path)?);
    reader.seek(SeekFrom::Start(phase as u64))?;
    let mut record = vec![0u8; stride];
    loop {
        let mut filled = 0usize;
        while filled < record.len() {
            let read = reader.read(&mut record[filled..])?;
            if read == 0 {
                break;
            }
            filled += read;
        }
        if filled < TS_PACKET_SIZE {
            return Ok(());
        }
        on_packet(&record[..TS_PACKET_SIZE])?;
        if filled < record.len() {
            return Ok(());
        }
    }
}

/// Run the TS diagnostics and the payload plug-ins over `path`, one packet at
/// a time.
///
/// Two bounded passes: the first collects the PMT-declared stream set the
/// codec diagnostics are judged against, the second feeds every packet to the
/// diagnostics and the payload decoders together.
fn run_ts_stream(
    path: &Path,
    stride: usize,
    phase: usize,
    registry: &transmux::payload::PayloadRegistry,
    report: &mut Report,
    json: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut collector = PmtStreamCollector::new();
    for_each_packet(path, stride, phase, |packet| {
        collector.feed(packet);
        Ok(())
    })?;
    let pmt = collector.finish();

    let diagnostics: &[&dyn Diagnostic] = &[
        &SyncByteCheck,
        &PatPmtVersionCheck,
        &CcAnomalyCheck,
        &PcrCheck,
        &PtsCheck,
        &Scte35Check::new(SCTE35_LIMITS),
        &CodecSignallingCheck,
        &FpsCadenceCheck::new(CLI_TS_DEMUX_LIMITS),
        &ParamSetsCheck,
        &InterlaceCheck,
        &TrackFactsCheck::new(CLI_TS_DEMUX_LIMITS),
    ];
    let mut runner = DiagnosticRunner::new(diagnostics, &pmt, report.cap());
    let mut emit = |sample: media_doctor::payload::DecodedSample<'_>| emit_decoded(sample, json);
    let mut decoder = (!registry.is_empty()).then(|| {
        media_doctor::payload::TsPayloadDecoder::new(CLI_TS_DEMUX_LIMITS, registry, &mut emit)
    });
    for_each_packet(path, stride, phase, |packet| {
        runner.feed(packet);
        if let Some(decoder) = decoder.as_mut() {
            decoder.feed(packet);
        }
        Ok(())
    })?;
    runner.finish(report);
    if let Some(decoder) = decoder.as_mut() {
        decoder.finish();
    }
    Ok(())
}

/// The container path: an ISOBMFF input is checked by streaming its byte
/// ranges through the demux stage; any other input has nothing for these
/// checks to say.
fn run_container_input(
    file: &mut File,
    len: u64,
    prefix: &[u8],
    registry: &transmux::payload::PayloadRegistry,
    report: &mut Report,
    json: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    if !looks_like_isobmff(prefix) {
        return Ok(());
    }
    check_mp4_input(file, len, report)?;
    if !registry.is_empty() {
        media_doctor::payload::decode_mp4(
            file,
            len,
            registry,
            &mut |sample| emit_decoded(sample, json),
            isobmff::Limits::for_profile(broadcast_core::Profile::Headend),
        )?;
    }
    Ok(())
}

fn run_check(
    args: &CheckArgs,
    registry: &transmux::payload::PayloadRegistry,
    fail: FailArgs,
) -> Result<bool, Box<dyn std::error::Error>> {
    let mut file = File::open(&args.input)?;
    let len = file.metadata()?.len();
    let routed = match probe_file(&mut file, len)? {
        Some(probe) => route_probe(&probe),
        None => Routed::Other,
    };
    let prefix = read_probe_prefix(&mut file, len)?;
    let mut report = Report::with_cap(args.max_findings);

    match routed {
        Routed::Ts => match ts_lattice(&prefix) {
            Some((stride, phase)) if len >= phase as u64 + TS_PACKET_SIZE as u64 => {
                run_ts_stream(
                    Path::new(&args.input),
                    stride,
                    phase,
                    registry,
                    &mut report,
                    args.json,
                )?;
            }
            _ => run_container_input(&mut file, len, &prefix, registry, &mut report, args.json)?,
        },
        // An MP4 is checked by streaming its byte ranges through the demux
        // stage; the file is never read whole.
        Routed::Mp4 => {
            check_mp4_input(&mut file, len, &mut report)?;
            if !registry.is_empty() {
                media_doctor::payload::decode_mp4(
                    &mut file,
                    len,
                    registry,
                    &mut |sample| emit_decoded(sample, args.json),
                    isobmff::Limits::for_profile(broadcast_core::Profile::Headend),
                )?;
            }
        }
        Routed::Other => {
            run_container_input(&mut file, len, &prefix, registry, &mut report, args.json)?;
        }
    }

    emit_check_report(&report, args.json)?;
    Ok(report.fails(fail.warnings_as_errors))
}

/// Print one decoded data-track sample: the header line, then its values.
///
/// With `--json` the report on stdout must stay a single JSON document, so the
/// decoded values go to stderr instead.
fn emit_decoded(sample: media_doctor::payload::DecodedSample<'_>, json: bool) {
    if json {
        eprintln!(
            "track {} sample {} [{}]",
            sample.track, sample.sample, sample.plugin
        );
        for value in sample.values {
            eprintln!("  {}: {}", value.key, scalar_text(&value.value));
        }
    } else {
        println!(
            "track {} sample {} [{}]",
            sample.track, sample.sample, sample.plugin
        );
        for value in sample.values {
            println!("  {}: {}", value.key, scalar_text(&value.value));
        }
    }
}

/// Render one decoded value as text.
fn scalar_text(value: &transmux::payload::PayloadScalar) -> String {
    use transmux::payload::PayloadScalar;
    match value {
        PayloadScalar::Text(text) => text.clone(),
        PayloadScalar::Integer(v) => v.to_string(),
        PayloadScalar::Unsigned(v) => v.to_string(),
        PayloadScalar::Float(v) => v.to_string(),
        PayloadScalar::Bytes(bytes) => broadcast_common::hex::hex_encode(bytes),
        PayloadScalar::Timestamp(micros) => format!("{micros} us"),
        PayloadScalar::Boolean(flag) => flag.to_string(),
        _ => String::from("<unrecognised value>"),
    }
}

/// The routing decision a probe verdict names.
fn route_probe(probe: &container_probe::Probe) -> Routed {
    use container_probe::{Format, Probe};
    match probe {
        Probe::Identified {
            format: Format::MpegTs,
            ..
        } => Routed::Ts,
        Probe::Identified {
            format: Format::Isobmff,
            ..
        } => Routed::Mp4,
        // A tie that includes TS keeps the TS diagnostics, as the whole-file
        // classifier does; any other tie reads whole.
        Probe::Ambiguous { candidates, .. }
            if candidates.iter().any(|c| c.format == Format::MpegTs) =>
        {
            Routed::Ts
        }
        _ => Routed::Other,
    }
}

/// Probe the file's leading prefix, growing it while the probe asks for more
/// and the file has more to give.
fn probe_file(file: &mut File, len: u64) -> io::Result<Option<container_probe::Probe>> {
    let limit = usize::try_from(len)
        .unwrap_or(PROBE_PREFIX_MAX)
        .min(PROBE_PREFIX_MAX);
    if limit == 0 {
        return Ok(None);
    }
    let mut want = limit.clamp(1, container_probe::DEFAULT_BUDGET);
    loop {
        file.seek(SeekFrom::Start(0))?;
        let mut prefix = vec![0u8; want];
        let read = read_full(file, &mut prefix)?;
        prefix.truncate(read);
        let probe = container_probe::probe_with_budget(&prefix, prefix.len());
        match &probe {
            container_probe::Probe::Insufficient { need_at_least, .. } if prefix.len() < limit => {
                let next = (*need_at_least).min(limit);
                if next <= prefix.len() {
                    return Ok(Some(probe));
                }
                want = next;
            }
            _ => return Ok(Some(probe)),
        }
    }
}

/// Read until `buffer` is full or the file ends.
fn read_full(file: &mut File, buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0usize;
    while filled < buffer.len() {
        let read = file.read(&mut buffer[filled..])?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    Ok(filled)
}

/// Run the container codec checks over an MP4 by driving the seekable demux
/// stage with bounded reads.
fn check_mp4_input(file: &mut File, len: u64, report: &mut Report) -> io::Result<()> {
    check_mp4_file(
        file,
        len,
        report,
        isobmff::Limits::for_profile(broadcast_core::Profile::Headend),
        &broadcast_bitstream::vp9::Vp9Limits::for_profile(broadcast_core::Profile::Headend),
    )
}

fn emit_check_report(report: &Report, json: bool) -> Result<(), Box<dyn std::error::Error>> {
    if json {
        #[cfg(feature = "serde")]
        {
            let json = serde_json::to_string_pretty(report)?;
            println!("{json}");
        }
        #[cfg(not(feature = "serde"))]
        {
            // Should not happen: cli feature implies serde, but be safe.
            eprintln!("JSON output requires the `serde` feature.");
            process::exit(1);
        }
    } else {
        println!("{report}");
    }
    Ok(())
}

fn run_check_hls(args: &CheckHlsArgs, fail: FailArgs) -> Result<bool, Box<dyn std::error::Error>> {
    let text = read_file_bounded_string(Path::new(&args.input), PLAYLIST_LIMIT)?;
    let mut report = Report::with_cap(args.max_findings);
    check_hls_playlist(&text, &mut report, &HLS_PARSE_LIMITS);
    emit_report(&report, args.json)?;
    Ok(report.fails(fail.warnings_as_errors))
}

fn run_check_dash(
    args: &CheckDashArgs,
    fail: FailArgs,
) -> Result<bool, Box<dyn std::error::Error>> {
    let text = read_file_bounded_string(Path::new(&args.input), MPD_LIMIT)?;
    let mut report = Report::with_cap(args.max_findings);
    check_dash_mpd(&text, &mut report, &DASH_PARSE_LIMITS);
    emit_report(&report, args.json)?;
    Ok(report.fails(fail.warnings_as_errors))
}

fn emit_report(report: &Report, json: bool) -> Result<(), Box<dyn std::error::Error>> {
    if json {
        #[cfg(feature = "serde")]
        {
            let json = serde_json::to_string_pretty(report)?;
            println!("{json}");
        }
        #[cfg(not(feature = "serde"))]
        {
            eprintln!("JSON output requires the `serde` feature.");
            process::exit(1);
        }
    } else {
        println!("{report}");
    }
    Ok(())
}

/// `media-doctor watch` — the socket glue around [`media_doctor::WatchState`]
/// (issue #665). Ingest and accounting live in the library; HTTP framing is
/// hyper's (`metrics_server`), the Prometheus text is the exporter's
/// (`watch_metrics`), the UDP bind is socket2's (`udp`). This function owns
/// only the wiring: a blocking ingest loop on the main thread and a
/// current-thread tokio runtime on a `metrics` thread serving the latest body.
fn run_watch(args: &WatchArgs) -> Result<(), Box<dyn std::error::Error>> {
    let udp_addr: SocketAddr = args
        .udp
        .parse()
        .map_err(|e| format!("invalid --udp address {:?}: {e}", args.udp))?;
    let metrics_addr: SocketAddr = args.metrics_addr.parse().map_err(|e| {
        format!(
            "invalid --metrics-addr address {:?}: {e}",
            args.metrics_addr
        )
    })?;
    let udp_config = args
        .udp_config()
        .map_err(|e| format!("invalid --udp-interface: {e}"))?;

    let socket = media_doctor::udp::bind_udp(udp_addr, &udp_config)?;
    if let (Some(want), Ok(got)) = (
        udp_config.recv_buffer_bytes,
        media_doctor::udp::recv_buffer_size(&socket),
    ) && got < want.get() as usize
    {
        eprintln!(
            "media-doctor watch: warning: SO_RCVBUF requested {want} bytes, kernel granted {got}"
        );
    }
    socket.set_read_timeout(Some(PUBLISH_INTERVAL))?;
    let listener = std::net::TcpListener::bind(metrics_addr)?;
    listener.set_nonblocking(true)?;
    eprintln!(
        "media-doctor watch: ingesting UDP {}, metrics on http://{}/metrics",
        socket.local_addr()?,
        listener.local_addr()?
    );

    let profile = broadcast_core::Profile::Headend;
    let reload_interval = Duration::from_millis(
        args.hls_reload_interval
            .map_or(DEFAULT_HLS_RELOAD_INTERVAL_MS, |d| {
                u64::try_from(d.as_millis()).unwrap_or(DEFAULT_HLS_RELOAD_INTERVAL_MS)
            }),
    );
    let mut state = WatchState::new(
        media_doctor::WatchLimits::for_profile(profile).with_hls_reload_interval(reload_interval),
    );
    let (mut publisher, receiver) = metrics_server::channel(&state, PUBLISH_INTERVAL);
    let shutdown = CancellationToken::new();
    let preset = MetricsServerConfig::for_profile(profile);
    let config = preset
        .with_max_conns(args.metrics_max_conns.unwrap_or(preset.max_conns))
        .with_io_timeout(args.metrics_io_timeout.unwrap_or(preset.io_timeout));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let server_token = shutdown.clone();
    let server = thread::Builder::new()
        .name("metrics".into())
        .spawn(move || {
            runtime.block_on(async move {
                match tokio::net::TcpListener::from_std(listener) {
                    Ok(listener) => {
                        metrics_server::serve(
                            listener,
                            receiver,
                            config,
                            server_token.cancelled_owned(),
                        )
                        .await;
                    }
                    Err(e) => eprintln!("media-doctor watch: metrics listener unavailable: {e}"),
                }
            });
        })?;

    let result = ingest_loop(
        &socket,
        &mut state,
        &mut publisher,
        args.hls_reload.as_deref(),
    );
    shutdown.cancel();
    let _ = server.join();
    result
}

/// The CLI's default HLS playlist re-read interval, in milliseconds. The
/// library enforces whatever interval the caller sets; the number lives in
/// the application, not in the library.
const DEFAULT_HLS_RELOAD_INTERVAL_MS: u64 = 10_000;

/// How often the exposition is re-rendered, and the socket read timeout that
/// guarantees a flush after the feed goes quiet.
const PUBLISH_INTERVAL: Duration = Duration::from_millis(250);

/// Print one HLS reload finding on stderr in the watch diagnostic style.
///
/// `Finding`'s own `Display` renders the stream locator in a `pid=0x....`
/// field, which is misleading for a playlist segment: an HLS MSN is not a
/// TS PID. Watch diagnostics name the MSN explicitly when the finding has
/// one, while keeping the rule id, severity, message and packet location.
fn print_watch_finding(finding: &media_doctor::Finding) {
    let location = &finding.location;
    let stream = match location.stream {
        media_doctor::StreamLocator::HlsMediaSequence(msn) => format!("msn={msn}"),
        other => format!("pid={other}"),
    };
    eprintln!(
        "media-doctor watch: HLS reload finding: [{}] [{}] packet={} {} {}",
        finding.severity.name(),
        finding.rule_id,
        location.packet,
        stream,
        finding.message
    );
}

/// Re-read the local playlist on the watch clock's reload tick. A reload is
/// counted only when the file was actually read and parsed; a failed attempt
/// still advances the tick so one bad file cannot spin the ingest loop.
fn maybe_reload_hls(state: &mut WatchState, hls_reload: Option<&str>, clock: Duration) -> bool {
    if !state.hls_reload_due(clock) {
        return false;
    }
    let Some(path) = hls_reload else {
        return false;
    };
    match read_file_bounded_string(Path::new(path), PLAYLIST_LIMIT) {
        Ok(text) => match broadcast_hls::MediaPlaylist::parse(&text, &HLS_PARSE_LIMITS) {
            Ok(playlist) => {
                for finding in state.observe_hls_reload_at(&playlist, clock) {
                    print_watch_finding(&finding);
                }
                true
            }
            Err(error) => {
                state.note_hls_reload_attempt(clock);
                eprintln!("media-doctor watch: HLS reload parse failed: {error}");
                false
            }
        },
        Err(error) => {
            state.note_hls_reload_attempt(clock);
            eprintln!("media-doctor watch: HLS reload read failed: {error}");
            false
        }
    }
}

fn ingest_loop(
    socket: &UdpSocket,
    state: &mut WatchState,
    publisher: &mut MetricsPublisher,
    hls_reload: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    let start = Instant::now();
    let mut buf = [0u8; STREAM_CHUNK_LEN];
    let mut dirty = false;
    loop {
        match socket.recv_from(&mut buf) {
            Ok((n, _src)) => {
                let clock = start.elapsed();
                state.feed_datagram(&buf[..n], clock);
                dirty = maybe_reload_hls(state, hls_reload, clock) || dirty;
                dirty = !publisher.maybe_publish(state, clock) || dirty;
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                // A quiet feed is still an ingest clock tick: the playlist
                // must be re-read (and its findings published) even when no
                // datagram ever arrives to drive the datagram arm.
                let clock = start.elapsed();
                dirty = maybe_reload_hls(state, hls_reload, clock) || dirty;
                if dirty {
                    publisher.publish_now(state, clock);
                    dirty = false;
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
}
