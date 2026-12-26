//! `ts-remux`: remultiplex transport-stream files into one constant-bitrate multiplex.
//!
//! Each `--input ID=PATH` is a file holding an SPTS or an MPTS. The output is one MPTS written to
//! `--output` at exactly `--bitrate`, with null packets filling the unused slots. This tool is the
//! application: the bounds below are its own documented numbers, the library has none.
//!
//! ```bash
//! ts-remux --output mux.ts --bitrate 38000000 --transport-stream-id 1 \
//!          --input 0=a.ts --input 1=b.ts --select 1:0x0401
//! ```

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use broadcast_core::stage::{Instant, Stage};
use clap::Parser;
use mpeg_ts::pid::Pid;
use mpeg_ts::reader::PacketReader;
use mpeg_ts::resync::{LOCK_CONFIRMATIONS, PacketStride, ResyncConfig, Unlocked};
use mpeg_ts::ts::TS_PACKET_SIZE;
use ts_remux::{
    Bitrate, Event, Fed, InputConfig, InputId, Out, Overflow, Pacing, PidAllocator, Remux,
    RemuxConfig, RemuxLimits, Selection,
};

/// Packets one input may have queued. Covers 100 ms of a 300 Mb/s input.
const DEFAULT_QUEUE_PACKETS: usize = 16_384;
/// Packets held while an input's PAT and PMTs arrive.
const DEFAULT_PRE_RESOLVE_PACKETS: usize = 16_384;
/// How late a packet may leave before the input is reported overloaded.
const MAX_DISPLACEMENT_MS: u64 = 200;
/// Packets in one output burst.
const OUTPUT_BURST_PACKETS: usize = 512;
/// Programmes the output may carry.
const MAX_PROGRAMMES: usize = 64;
/// Section gate keys per input.
const SECTION_GATE_KEYS: usize = 4096;
/// Output packets of forwarded EIT, TDT and TOT sections that may wait for a slot.
const SI_QUEUE_PACKETS: usize = 8192;
/// TS 101 154 clause 4.1.5: the longest PCR interval.
const PCR_MAX_INTERVAL_MS: u64 = 100;
/// Reports held between two polls.
const PENDING_REPORTS: usize = 4096;
/// Distinct "reported once" keys one input remembers.
const MAX_REPORT_KEYS: usize = 256;
/// Packets read from one input per feed.
const FEED_PACKETS: usize = 64;
/// Bytes one read asks a file for.
const READ_CHUNK_BYTES: usize = 1 << 20;
/// First output PID the allocator may hand out.
const DEFAULT_PID_FIRST: u16 = 0x0100;
/// Last output PID the allocator may hand out.
const DEFAULT_PID_LAST: u16 = 0x1EFF;
/// Radix of a `0x` number.
const HEX_RADIX: u32 = 16;
/// Radix of a plain number.
const DECIMAL_RADIX: u32 = 10;

#[derive(Clone, Debug)]
struct InputFile {
    id: InputId,
    path: PathBuf,
}

#[derive(Clone, Debug)]
struct PerInput<T> {
    id: InputId,
    value: T,
}

#[derive(Clone, Copy, Debug)]
struct PidPair {
    from: u16,
    to: u16,
}

fn number(text: &str) -> Result<u32, String> {
    let (digits, radix) = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => (hex, HEX_RADIX),
        None => (text, DECIMAL_RADIX),
    };
    u32::from_str_radix(digits, radix).map_err(|e| format!("`{text}`: {e}"))
}

fn short(text: &str) -> Result<u16, String> {
    u16::try_from(number(text)?).map_err(|_| format!("`{text}` does not fit 16 bits"))
}

fn split<'a>(text: &'a str, sep: char, what: &str) -> Result<(&'a str, &'a str), String> {
    text.split_once(sep)
        .ok_or_else(|| format!("expected {what}, got `{text}`"))
}

impl FromStr for InputFile {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let (id, path) = split(text, '=', "ID=PATH")?;
        Ok(Self {
            id: InputId::new(short(id)?),
            path: PathBuf::from(path),
        })
    }
}

impl FromStr for PerInput<Vec<u16>> {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let (id, list) = split(text, ':', "ID:PROGRAMME[,PROGRAMME...]")?;
        let programmes = list.split(',').map(short).collect::<Result<_, _>>()?;
        Ok(Self {
            id: InputId::new(short(id)?),
            value: programmes,
        })
    }
}

impl FromStr for PerInput<PidPair> {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let (id, pair) = split(text, ':', "ID:FROM=TO")?;
        let (from, to) = split(pair, '=', "FROM=TO")?;
        Ok(Self {
            id: InputId::new(short(id)?),
            value: PidPair {
                from: short(from)?,
                to: short(to)?,
            },
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct OverflowFor(Overflow);

impl FromStr for PerInput<OverflowFor> {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let (id, policy) = split(text, '=', "ID=POLICY")?;
        let policy = match policy {
            "backpressure" => Overflow::Backpressure,
            "drop-newest" => Overflow::DropNewest,
            "disconnect" => Overflow::DisconnectInput,
            other => {
                return Err(format!(
                    "unknown policy `{other}`: backpressure, drop-newest or disconnect"
                ));
            }
        };
        Ok(Self {
            id: InputId::new(short(id)?),
            value: OverflowFor(policy),
        })
    }
}

#[derive(Parser)]
#[command(
    name = "ts-remux",
    version,
    about = "Remultiplex transport-stream files into one constant-bitrate MPTS",
    long_about = "Reads one or more SPTS or MPTS files and writes one MPTS at exactly --bitrate: \
                  programme selection, PID remap, regenerated PAT/PMT/CAT/SDT, EIT actual forwarded, \
                  PCR recomputed from the output slot, null packets padding the rest. The first slice \
                  does no input clock recovery, statistical multiplexing, seamless switching or T-STD \
                  verification."
)]
struct Cli {
    /// Output TS file.
    #[arg(long, short = 'o', value_name = "PATH")]
    output: PathBuf,

    /// Output bit rate in bits per second; there is no automatic rate.
    #[arg(long, value_name = "BPS", value_parser = parse_bitrate)]
    bitrate: Bitrate,

    /// transport_stream_id of the output (decimal or 0x hex).
    #[arg(long, value_name = "ID", value_parser = short)]
    transport_stream_id: u16,

    /// original_network_id of the output; the first input's when absent.
    #[arg(long, value_name = "ID", value_parser = short)]
    original_network_id: Option<u16>,

    /// An input file: `ID=PATH`. Repeat for each input; ids are chosen by you.
    #[arg(long = "input", short = 'i', value_name = "ID=PATH", required = true)]
    inputs: Vec<InputFile>,

    /// Take only these programmes of an input: `ID:PROGRAMME[,PROGRAMME...]`. An input without
    /// `--select` contributes every programme.
    #[arg(long = "select", value_name = "ID:PROGRAMME,...")]
    selects: Vec<PerInput<Vec<u16>>>,

    /// Pin an input PID to an output PID: `ID:FROM=TO`.
    #[arg(long = "pid-map", value_name = "ID:FROM=TO")]
    pid_maps: Vec<PerInput<PidPair>>,

    /// Pin an input programme number to an output one: `ID:FROM=TO`.
    #[arg(long = "programme-map", value_name = "ID:FROM=TO")]
    programme_maps: Vec<PerInput<PidPair>>,

    /// What an input does when it offers more than the output carries: `ID=POLICY` with POLICY one
    /// of backpressure, drop-newest, disconnect. Inputs not listed use backpressure, which loses
    /// nothing because the tool simply reads the file more slowly.
    #[arg(long = "overflow", value_name = "ID=POLICY")]
    overflows: Vec<PerInput<OverflowFor>>,

    /// The input whose TDT and TOT are forwarded.
    #[arg(long, value_name = "ID", value_parser = short)]
    time_source: Option<u16>,

    /// Packets one input may have queued; must cover the packets between two of its PCRs.
    #[arg(long, value_name = "N", default_value_t = DEFAULT_QUEUE_PACKETS)]
    queue_packets: usize,

    /// Print every report and event to stderr.
    #[arg(long)]
    trace: bool,
}

fn parse_bitrate(text: &str) -> Result<Bitrate, String> {
    let bps = u64::from(number(text)?);
    Bitrate::bps(bps).ok_or_else(|| format!("`{text}` bit/s is outside 1..={}", Bitrate::MAX_BPS))
}

fn positive(n: usize, what: &str) -> Result<NonZeroUsize, String> {
    NonZeroUsize::new(n).ok_or_else(|| format!("{what} must be above zero"))
}

fn limits(queue: usize) -> Result<RemuxLimits, String> {
    Ok(RemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_queued_packets_per_input(positive(queue, "--queue-packets")?)
        .with_max_displacement(Duration::from_millis(MAX_DISPLACEMENT_MS))
        .with_startup_wait(Duration::ZERO)
        .with_pre_resolve_packets(DEFAULT_PRE_RESOLVE_PACKETS.min(queue))
        .with_max_burst_packets(positive(OUTPUT_BURST_PACKETS, "burst")?)
        .with_max_programmes(positive(MAX_PROGRAMMES, "programmes")?)
        .with_si_gate_capacity(positive(SECTION_GATE_KEYS, "section gate")?)
        .with_max_si_queue_packets(positive(SI_QUEUE_PACKETS, "SI queue")?)
        .with_pcr_max_interval(Duration::from_millis(PCR_MAX_INTERVAL_MS))
        .with_max_pending_reports(positive(PENDING_REPORTS, "reports")?)
        .with_max_report_keys(MAX_REPORT_KEYS))
}

struct Source {
    reader: PacketReader<File>,
    done: bool,
}

#[derive(Default)]
struct Tally {
    packets: u64,
    damage: u64,
    events: u64,
}

fn main() {
    broadcast_common::cli_pipe::quiet_on_closed_pipe();
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let first = Pid::try_new(DEFAULT_PID_FIRST)?;
    let last = Pid::try_new(DEFAULT_PID_LAST)?;
    let mut config = RemuxConfig::new(
        cli.transport_stream_id,
        cli.bitrate,
        Pacing::Free,
        PidAllocator::new(first, last)?,
        limits(cli.queue_packets)?,
    );
    config.original_network_id = cli.original_network_id;
    let mut remux = Remux::new(config)?;

    let resync = ResyncConfig::standard()
        .with_confirmations(positive(LOCK_CONFIRMATIONS, "lock confirmations")?)
        .with_strides(&PacketStride::ALL)
        .with_unlocked(Unlocked::KeepWindow);
    let chunk = positive(READ_CHUNK_BYTES, "read chunk")?;
    let mut sources: BTreeMap<InputId, Source> = BTreeMap::new();
    for file in &cli.inputs {
        let mut input_cfg = InputConfig::new(Selection::All, Overflow::Backpressure);
        if let Some(sel) = cli.selects.iter().find(|s| s.id == file.id) {
            input_cfg.select = Selection::Programmes(sel.value.clone());
        }
        if let Some(policy) = cli.overflows.iter().find(|o| o.id == file.id) {
            input_cfg.overflow = policy.value.0;
        }
        for pair in cli.pid_maps.iter().filter(|p| p.id == file.id) {
            input_cfg
                .pid_overrides
                .push((Pid::try_new(pair.value.from)?, Pid::try_new(pair.value.to)?));
        }
        for pair in cli.programme_maps.iter().filter(|p| p.id == file.id) {
            input_cfg
                .programme_overrides
                .push((pair.value.from, pair.value.to));
        }
        remux.add_input(file.id, input_cfg)?;
        let handle = File::open(&file.path)
            .map_err(|e| format!("cannot read {}: {e}", file.path.display()))?;
        sources.insert(
            file.id,
            Source {
                reader: PacketReader::new(handle, chunk, resync),
                done: false,
            },
        );
    }
    remux.set_time_source(cli.time_source.map(InputId::new))?;

    let output = File::create(&cli.output)
        .map_err(|e| format!("cannot write {}: {e}", cli.output.display()))?;
    let mut out = BufWriter::with_capacity(READ_CHUNK_BYTES, output);
    let mut tally = Tally::default();
    let mut feed_buf: Vec<u8> = Vec::with_capacity(FEED_PACKETS * TS_PACKET_SIZE);

    loop {
        let want: Vec<InputId> = remux.starving().collect();
        if want.is_empty() {
            drain(&mut remux, &mut out, &mut tally, cli.trace)?;
            if remux.starving().next().is_none() {
                break;
            }
            continue;
        }
        for id in want {
            let Some(source) = sources.get_mut(&id) else {
                continue;
            };
            feed_buf.clear();
            while !source.done && feed_buf.len() < FEED_PACKETS * TS_PACKET_SIZE {
                match source.reader.next() {
                    Some(packet) => feed_buf.extend_from_slice(&packet?),
                    None => source.done = true,
                }
            }
            if !feed_buf.is_empty() {
                remux.feed(
                    Fed {
                        input: id,
                        bytes: &feed_buf,
                    },
                    Instant::ZERO,
                )?;
            }
            if source.done {
                remux.finish_input(id);
            }
        }
        drain(&mut remux, &mut out, &mut tally, cli.trace)?;
    }
    remux.finish()?;
    drain(&mut remux, &mut out, &mut tally, cli.trace)?;
    out.flush()
        .map_err(|e| format!("cannot write {}: {e}", cli.output.display()))?;
    eprintln!(
        "wrote {} packets ({} bytes) to {}: {} damage reports, {} events",
        tally.packets,
        tally.packets * TS_PACKET_SIZE as u64,
        cli.output.display(),
        tally.damage,
        tally.events
    );
    Ok(())
}

fn drain(
    remux: &mut Remux,
    out: &mut BufWriter<File>,
    tally: &mut Tally,
    trace: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    while let Some(item) = remux.poll() {
        match item {
            Out::Packets { bytes, .. } => {
                tally.packets += (bytes.len() / TS_PACKET_SIZE) as u64;
                out.write_all(&bytes)?;
            }
            Out::Damage(d) => {
                tally.damage += 1;
                if trace {
                    eprintln!("damage: {} ({})", d.what(), d.kind());
                }
            }
            Out::Event(e) => {
                tally.events += 1;
                if trace && !matches!(e, Event::PidMapped { .. }) {
                    eprintln!("event: {e:?}");
                }
            }
            _ => {}
        }
    }
    Ok(())
}
