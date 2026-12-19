//! Decode one subtitle service of a TS capture through `SubtitleDecoder` and
//! print every `Show`/`Clear` event (PTS, timeout, display, and for DVB each
//! bitmap's rectangle and pixel count, for teletext each row's styled spans).
//!
//! ```text
//! cargo run -p broadcast-subtitle --example dump_events -- \
//!     --input fixtures/ts/m6-single.ts --pid 0x008C
//! ```
//!
//! The service is selected from the capture's PMT: a DVB subtitling
//! descriptor entry (EN 300 468 §6.2.41) when the PID has one, else the
//! teletext descriptor entry of the requested `--page`. The TS is read in
//! bounded 188-byte packets and the PES reassembled through `mpeg-pes`
//! `PesAssembler` with each packet's continuity counter.

use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::PathBuf;
use std::process::ExitCode;

use broadcast_subtitle::{Item, SubtitleDecoder, SubtitleEvent, SubtitleLimits, SubtitleSource};
use clap::Parser;
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::descriptors::AnyDescriptor;
use dvb_si::descriptors::teletext::TeletextEntry;
use dvb_si::tables::AnyTableSection;
use mpeg_pes::{PesAssembler, PesPacket};
use mpeg_ts::unit::Continuity;
use mpeg_ts::{TS_PACKET_SIZE, TsPacket};

/// Bound on one reassembled PES unit: the 16-bit `PES_packet_length` plus
/// its 6-byte header.
const PES_UNIT_CAP: usize = 6 + u16::MAX as usize;
/// Region pixel bound for the example decoder (the §5.2.1 320 kbyte buffer).
const MAX_REGION_BYTES: usize = 320 * 1024;
/// Regions and CLUT families one epoch may hold.
const MAX_REGIONS: usize = 64;
const MAX_CLUTS: usize = 64;

#[derive(Parser)]
#[command(
    name = "dump_events",
    version,
    about = "Decode one subtitle service of a TS capture and print its Show/Clear events",
    long_about = None
)]
struct Cli {
    /// Input transport stream (188-byte TS packets).
    #[arg(long)]
    input: PathBuf,
    /// The subtitle elementary PID (hex 0x… or decimal).
    #[arg(long, value_parser = parse_pid)]
    pid: u16,
    /// Teletext page (hex, e.g. 0x89) when the PID carries a teletext descriptor.
    #[arg(long, value_parser = parse_page)]
    page: Option<u8>,
    /// Teletext magazine 1..=8 (default: the descriptor's magazine).
    #[arg(long)]
    magazine: Option<u8>,
}

fn parse_pid(s: &str) -> Result<u16, String> {
    let (digits, radix) = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(hex) => (hex, 16),
        None => (s, 10),
    };
    u16::from_str_radix(digits, radix)
        .ok()
        .filter(|p| *p <= 0x1FFF)
        .ok_or_else(|| format!("`{s}` is not a 13-bit PID"))
}

fn parse_page(s: &str) -> Result<u8, String> {
    let (digits, radix) = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(hex) => (hex, 16),
        None => (s, 16),
    };
    u8::from_str_radix(digits, radix)
        .ok()
        .ok_or_else(|| format!("`{s}` is not an 8-bit BCD page number"))
}

/// Read the input in 188-byte packets, handing each whole packet to `f`.
fn for_each_packet<R: Read>(
    mut r: R,
    mut f: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let mut packet = [0u8; TS_PACKET_SIZE];
    loop {
        match r.read_exact(&mut packet) {
            Ok(()) => f(&packet)?,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        }
    }
}

/// The subtitle source of `pid` from the capture's PMT: a subtitling
/// descriptor entry's DVB page ids, else a teletext descriptor entry
/// (teletext_type 0x02/0x05).
fn source_of(
    input: &PathBuf,
    pid: u16,
    page: Option<u8>,
    magazine: Option<u8>,
) -> io::Result<Option<SubtitleSource>> {
    let mut demux = SiDemux::new(SiDemuxConfig::for_profile(broadcast_core::Profile::Server));
    let file = File::open(input)?;
    let mut source = None;
    for_each_packet(BufReader::new(file), |packet| {
        for event in demux.feed(packet) {
            let Ok(AnyTableSection::PmtSection(pmt)) = event.table_section() else {
                continue;
            };
            for stream in &pmt.streams {
                if stream.elementary_pid.value() != pid {
                    continue;
                }
                for desc in stream.es_info.iter() {
                    match desc {
                        Ok(AnyDescriptor::Subtitling(sub)) => {
                            for entry in &sub.entries {
                                if let Ok(s) =
                                    SubtitleSource::from_subtitling_descriptor_entry(entry)
                                {
                                    source = Some(s);
                                }
                            }
                        }
                        Ok(AnyDescriptor::Teletext(tel)) => {
                            for entry in &tel.entries {
                                let wanted = TeletextEntry {
                                    page_number: page.unwrap_or(entry.page_number),
                                    magazine_number: magazine.unwrap_or(entry.magazine_number),
                                    ..*entry
                                };
                                if let Ok(s) =
                                    SubtitleSource::from_teletext_descriptor_entry(&wanted)
                                {
                                    source = Some(s);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    })?;
    Ok(source)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("dump_events: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: &Cli) -> Result<(), Box<dyn std::error::Error>> {
    let Some(source) = source_of(&cli.input, cli.pid, cli.page, cli.magazine)? else {
        return Err(format!(
            "the PMT lists no subtitle descriptor for PID {:#06x}",
            cli.pid
        )
        .into());
    };
    eprintln!("dump_events: source {source:?}");
    let limits = SubtitleLimits::for_profile(broadcast_core::Profile::Device)
        .with_max_region_bytes(MAX_REGION_BYTES)
        .with_max_regions(MAX_REGIONS)
        .with_max_cluts(MAX_CLUTS);
    let mut decoder = SubtitleDecoder::new(source, &limits);
    let mut assembler = PesAssembler::new(PES_UNIT_CAP);
    let file = File::open(&cli.input)?;
    let mut events = 0usize;
    let mut packets = 0usize;
    for_each_packet(BufReader::new(file), |packet| {
        packets += 1;
        let Ok(ts) = TsPacket::parse(packet) else {
            return Ok(());
        };
        if ts.header.pid.value() != cli.pid {
            return Ok(());
        }
        let Some(payload) = ts.payload else {
            return Ok(());
        };
        let discontinuity = ts
            .adaptation_field()
            .and_then(Result::ok)
            .is_some_and(|af| af.discontinuity_indicator);
        assembler.feed(
            ts.header.pusi,
            payload,
            Some(Continuity::new(ts.header.continuity_counter, discontinuity)),
        );
        while let Some(unit) = assembler.pop() {
            if let Ok((pes, _)) = PesPacket::parse_unit(&unit) {
                let pts = pes.header.and_then(|h| h.pts).map_or(0, |p| p.ticks());
                if decoder.push_pes(pts, pes.payload).is_err() {
                    return Ok(());
                }
                while let Some(event) = decoder.poll() {
                    print_event(events, &event);
                    events += 1;
                }
            }
        }
        Ok(())
    })?;
    if let Some(unit) = assembler.flush()
        && let Ok((pes, _)) = PesPacket::parse_unit(&unit)
    {
        let pts = pes.header.and_then(|h| h.pts).map_or(0, |p| p.ticks());
        let _ = decoder.push_pes(pts, pes.payload);
    }
    decoder.finish()?;
    while let Some(event) = decoder.poll() {
        print_event(events, &event);
        events += 1;
    }
    let damage = decoder.take_damage();
    eprintln!(
        "dump_events: {packets} packets, {events} events, {} damage",
        damage.len()
    );
    for d in &damage {
        eprintln!("  damage: {}", d.what());
    }
    Ok(())
}

fn print_event(index: usize, event: &SubtitleEvent) {
    match event {
        SubtitleEvent::Show {
            pts,
            timeout,
            display,
            items,
        } => {
            println!(
                "event {index}: Show pts {pts} timeout {timeout:?} display {}x{}",
                display.width, display.height
            );
            for item in items {
                match item {
                    Item::Bitmap {
                        x,
                        y,
                        width,
                        height,
                        rgba,
                    } => println!(
                        "  bitmap ({x},{y}) {width}x{height} {} bytes premultiplied RGBA8",
                        rgba.len()
                    ),
                    Item::TextRow {
                        row,
                        double_height,
                        spans,
                    } => {
                        let text: String = spans
                            .iter()
                            .flat_map(|s| s.cells().iter())
                            .map(|cell| match cell {
                                dvb_vbi::teletext::StyledCell::Char(c) => *c,
                                _ => ' ',
                            })
                            .collect();
                        println!(
                            "  row {row} double_height {double_height} spans {} text {:?}",
                            spans.len(),
                            text.trim_end()
                        );
                        for span in spans {
                            println!(
                                "    span col {} width {} {} on {}",
                                span.start_col(),
                                span.width(),
                                span.style().foreground.name(),
                                span.style().background.name()
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        SubtitleEvent::Clear { pts } => println!("event {index}: Clear pts {pts}"),
        _ => {}
    }
}
