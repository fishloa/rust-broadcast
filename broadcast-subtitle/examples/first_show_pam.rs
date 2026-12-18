//! Decode one subtitle service of a TS capture through `SubtitleDecoder` and
//! write the first `Show` (the first page with a DVB bitmap) as a PAM
//! `RGB_ALPHA` file: the premultiplied RGBA8 at the DDS display size, each
//! region composited at its absolute position.
//!
//! ```text
//! cargo run -p broadcast-subtitle --example first_show_pam -- \
//!     --input fixtures/ts/tnt-5w-12732v-isi6-10s.ts --pid 0x0096 --output page.pam
//! ```
//!
//! A teletext service has no bitmap to write: the example prints the first
//! `Show`'s rows and exits without writing a file.

use std::fs::File;
use std::io::{self, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use broadcast_subtitle::{Item, SubtitleDecoder, SubtitleEvent, SubtitleLimits, SubtitleSource};
use clap::Parser;
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::descriptors::AnyDescriptor;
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
/// PAM header magic/fields of an RGB_ALPHA file and the channels per pixel.
const PAM_HEADER_MAGIC: &[u8] = b"P7\n";
const PAM_TUPLTYPE: &str = "TUPLTYPE RGB_ALPHA";
const RGBA_CHANNELS: usize = 4;

#[derive(Parser)]
#[command(
    name = "first_show_pam",
    version,
    about = "Decode the first DVB subtitle Show of a TS capture and write it as a PAM RGBA file",
    long_about = None
)]
struct Cli {
    /// Input transport stream (188-byte TS packets).
    #[arg(long)]
    input: PathBuf,
    /// The subtitle elementary PID (hex 0x… or decimal).
    #[arg(long, value_parser = parse_pid)]
    pid: u16,
    /// Output PAM file: the first Show composited on its display.
    #[arg(long)]
    output: PathBuf,
    /// Show index to write (0-based, in PTS order); default: the first Show
    /// with a DVB bitmap.
    #[arg(long)]
    show: Option<usize>,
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

/// The DVB source of `pid` from the capture's PMT subtitling descriptor
/// (EN 300 468 §6.2.41).
fn source_of(input: &PathBuf, pid: u16) -> io::Result<Option<SubtitleSource>> {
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
                    if let Ok(AnyDescriptor::Subtitling(sub)) = desc {
                        for entry in &sub.entries {
                            if let Ok(s) = SubtitleSource::from_subtitling_descriptor_entry(entry) {
                                source = Some(s);
                            }
                        }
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
            eprintln!("first_show_pam: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: &Cli) -> Result<(), Box<dyn std::error::Error>> {
    let Some(source) = source_of(&cli.input, cli.pid)? else {
        return Err(format!(
            "the PMT lists no subtitling descriptor for PID {:#06x}",
            cli.pid
        )
        .into());
    };
    let limits = SubtitleLimits::for_profile(broadcast_core::Profile::Device)
        .with_max_region_bytes(MAX_REGION_BYTES)
        .with_max_regions(MAX_REGIONS)
        .with_max_cluts(MAX_CLUTS)
        .with_max_pending_events(256);
    let mut decoder = SubtitleDecoder::new(source, &limits);
    let mut assembler = PesAssembler::new(PES_UNIT_CAP);
    let mut shows: Vec<SubtitleEvent> = Vec::new();
    let file = File::open(&cli.input)?;
    for_each_packet(BufReader::new(file), |packet| {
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
                    if matches!(event, SubtitleEvent::Show { .. }) {
                        shows.push(event);
                    }
                }
            }
        }
        Ok(())
    })?;
    eprintln!(
        "first_show_pam: {} Show(s), {} damage",
        shows.len(),
        decoder.take_damage().len()
    );
    let index = cli.show.unwrap_or(0);
    let Some(event) = shows.get(index) else {
        return Err(format!("Show index {index} out of range ({} Shows)", shows.len()).into());
    };
    let SubtitleEvent::Show {
        pts,
        timeout,
        display,
        items,
    } = event
    else {
        unreachable!("only Shows are collected");
    };
    let mut bitmaps = items.iter().filter(|i| matches!(i, Item::Bitmap { .. }));
    if bitmaps.next().is_none() {
        println!(
            "Show {index} at pts {pts} has no DVB bitmap (teletext rows: {})",
            items.len()
        );
        return Ok(());
    }
    let mut out = File::create(&cli.output)?;
    write_pam(&mut out, display.width, display.height, items)?;
    println!(
        "wrote Show {index} at pts {pts} (timeout {timeout:?}, {}x{}, {} item(s)) to {}",
        display.width,
        display.height,
        items.len(),
        cli.output.display()
    );
    Ok(())
}

/// Write the Show as a PAM `RGB_ALPHA` file: the display size, every bitmap
/// region composited (source-over) at its absolute position onto a
/// transparent display. Pixels are the premultiplied RGBA8 the event carries.
fn write_pam(
    out: &mut File,
    display_width: u16,
    display_height: u16,
    items: &[Item],
) -> io::Result<()> {
    let width = usize::from(display_width);
    let height = usize::from(display_height);
    let mut pixels = vec![0u8; width * height * RGBA_CHANNELS];
    for item in items {
        let Item::Bitmap {
            x,
            y,
            width: rw,
            height: rh,
            rgba,
        } = item
        else {
            continue;
        };
        let rw = usize::from(*rw);
        let rh = usize::from(*rh);
        for row in 0..rh {
            let dst_row = usize::from(*y) + row;
            if dst_row >= height {
                break;
            }
            for col in 0..rw {
                let dst_col = usize::from(*x) + col;
                if dst_col >= width {
                    break;
                }
                let src = (row * rw + col) * RGBA_CHANNELS;
                let dst = (dst_row * width + dst_col) * RGBA_CHANNELS;
                for channel in 0..RGBA_CHANNELS {
                    let over = usize::from(rgba[src + channel]);
                    let under = usize::from(pixels[dst + channel]);
                    pixels[dst + channel] = over.saturating_add(under).min(255) as u8;
                }
            }
        }
    }
    let header =
        format!("WIDTH {width}\nHEIGHT {height}\nDEPTH 4\nMAXVAL 255\n{PAM_TUPLTYPE}\nENDHDR\n");
    out.write_all(PAM_HEADER_MAGIC)?;
    out.write_all(header.as_bytes())?;
    out.write_all(&pixels)?;
    Ok(())
}
