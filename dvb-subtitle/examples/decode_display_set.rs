//! Decode one subtitle service's display sets from a TS capture and write one
//! decoded page as a PAM file (`RGB_ALPHA`, straight RGBA8).
//!
//! ```text
//! cargo run -p dvb-subtitle --example decode_display_set -- \
//!     --input fixtures/ts/m6-single.ts --pid 0x008C --output page.pam
//! ```
//!
//! The composition and ancillary page ids come from the capture's PMT
//! subtitling descriptor (`dvb-si`), not from flags. The TS is read in
//! bounded 188-byte packets and the PES reassembled through `mpeg-pes`
//! `PesAssembler` with each packet's continuity counter.

use std::fs::File;
use std::io::{self, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use broadcast_core::Parse;
use clap::Parser;
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::descriptors::AnyDescriptor;
use dvb_si::tables::AnyTableSection;
use dvb_subtitle::DATA_IDENTIFIER;
use dvb_subtitle::decoder::state::{Decoder, DecoderLimits, Page};
use dvb_subtitle::decoder::{DisplaySetCollector, ServicePages};
use mpeg_pes::{PesAssembler, PesPacket, StreamId};
use mpeg_ts::unit::Continuity;
use mpeg_ts::{TS_PACKET_SIZE, TsPacket};

/// Bound on one reassembled PES unit: the DVB subtitle limit of 64 kbytes
/// plus the 6-byte PES header.
const PES_UNIT_CAP: usize = 6 + u16::MAX as usize;
/// Pixel-buffer bound for the decoder's regions: the §5.2.1 pixel buffer
/// size of a decoder that handles a display definition segment, 320 kbytes.
const MAX_REGION_BYTES: usize = 320 * 1024;
/// Regions and CLUT families one epoch may hold.
const MAX_REGIONS: usize = 64;
const MAX_CLUTS: usize = 64;
/// PAM header line terminator and the PAM magic/fields of an RGB_ALPHA file.
const PAM_HEADER_MAGIC: &[u8] = b"P7\n";
const PAM_TUPLTYPE: &str = "TUPLTYPE RGB_ALPHA";
/// Opaque-fact values for the page report.
const PIXELS_PER_TAG: usize = 4;

#[derive(Parser)]
#[command(
    name = "decode_display_set",
    version,
    about = "Decode one DVB subtitle page from a TS capture and write it as a PAM RGB_ALPHA file",
    long_about = None
)]
struct Cli {
    /// Input transport stream (188-byte TS packets).
    #[arg(long)]
    input: PathBuf,
    /// The subtitle elementary PID (hex 0x… or decimal).
    #[arg(long, value_parser = parse_pid)]
    pid: u16,
    /// Output PAM file: one decoded page as RGB_ALPHA RGBA8.
    #[arg(long)]
    output: PathBuf,
    /// Page index to write (0-based, in PTS order); default: the first page
    /// that has at least one region.
    #[arg(long)]
    page: Option<usize>,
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

/// The composition and ancillary page ids of `pid` from the capture's PMT
/// subtitling descriptor (tag 0x59, ETSI EN 300 468 §6.2.41).
fn service_pages(input: &PathBuf, pid: u16) -> io::Result<Option<ServicePages>> {
    let mut demux = SiDemux::new(SiDemuxConfig::for_profile(broadcast_core::Profile::Server));
    let file = File::open(input)?;
    let mut pages = None;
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
                    if let Ok(AnyDescriptor::Subtitling(sub)) = desc
                        && let Some(entry) = sub.entries.first()
                    {
                        pages = Some(ServicePages {
                            composition_page_id: entry.composition_page_id,
                            ancillary_page_id: entry.ancillary_page_id,
                        });
                    }
                }
            }
        }
        Ok(())
    })?;
    Ok(pages)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("decode_display_set: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: &Cli) -> Result<(), Box<dyn std::error::Error>> {
    let Some(pages) = service_pages(&cli.input, cli.pid)? else {
        return Err(format!(
            "the PMT lists no subtitling descriptor for PID {:#06x}",
            cli.pid
        )
        .into());
    };
    let (decoded, damage) = decode(&cli.input, cli.pid, pages)?;
    eprintln!(
        "decode_display_set: {} page(s), {} damage, pages {}/{}",
        decoded.len(),
        damage.len(),
        pages.composition_page_id,
        pages.ancillary_page_id
    );
    let Some(index) = cli
        .page
        .or_else(|| decoded.iter().position(|p| !p.regions.is_empty()))
    else {
        println!("no page with regions decoded; no PAM written");
        return Ok(());
    };
    let Some(page) = decoded.get(index) else {
        return Err(format!("page index {index} out of range ({} pages)", decoded.len()).into());
    };
    let mut out = File::create(&cli.output)?;
    write_pam(&mut out, page)?;
    println!(
        "wrote page {index} at pts {} ({}x{}, {} region(s)) to {}",
        page.pts,
        page.display.width,
        page.display.height,
        page.regions.len(),
        cli.output.display()
    );
    Ok(())
}

/// Drive `DisplaySetCollector` and `Decoder` over the subtitle PES of `pid`.
fn decode(
    input: &PathBuf,
    pid: u16,
    pages: ServicePages,
) -> Result<(Vec<Page>, Vec<broadcast_core::damage::Damage>), Box<dyn std::error::Error>> {
    let mut assembler = PesAssembler::new(PES_UNIT_CAP);
    let mut collector = DisplaySetCollector::new(pages);
    let mut decoder = Decoder::new(
        pages,
        &DecoderLimits::for_profile(broadcast_core::Profile::Embedded)
            .with_max_region_bytes(MAX_REGION_BYTES)
            .with_max_regions(MAX_REGIONS)
            .with_max_cluts(MAX_CLUTS),
    );
    let mut decoded = Vec::new();
    let mut damage = Vec::new();
    let file = File::open(input)?;
    let mut outcome: Result<(), Box<dyn std::error::Error>> = Ok(());
    let feed_result = for_each_packet(BufReader::new(file), |packet| {
        let Ok(ts) = TsPacket::parse(packet) else {
            return Ok(());
        };
        if ts.header.pid.value() != pid {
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
            apply_unit(&unit, &mut collector, &mut decoder, &mut decoded);
        }
        Ok(())
    });
    if let Err(e) = feed_result {
        outcome = Err(e.into());
    }
    if let Some(unit) = assembler.flush() {
        apply_unit(&unit, &mut collector, &mut decoder, &mut decoded);
    }
    if let Some(set) = collector.finish()
        && let Some(page) = decoder.apply(&set)
    {
        decoded.push(page);
    }
    decoder.take_damage(&mut damage);
    outcome?;
    Ok((decoded, damage))
}

fn apply_unit(
    unit: &[u8],
    collector: &mut DisplaySetCollector,
    decoder: &mut Decoder,
    decoded: &mut Vec<Page>,
) {
    let Ok((packet, _)) = PesPacket::parse_unit(unit) else {
        return;
    };
    if packet.stream_id != StreamId::PRIVATE_STREAM_1
        || packet.payload.first() != Some(&DATA_IDENTIFIER)
    {
        return;
    }
    let Ok(field) = dvb_subtitle::PesDataField::parse(packet.payload) else {
        return;
    };
    let pts = packet
        .header
        .and_then(|h| h.pts)
        .map_or(0, |pts| pts.ticks());
    if let Some(set) = collector.push(pts, &field)
        && let Some(page) = decoder.apply(&set)
    {
        decoded.push(page);
    }
}

/// Write one page as a PAM `RGB_ALPHA` file: the DDS display size (the
/// regions composed at their absolute positions) or, for a PCS with no
/// regions, an empty display. Pixels are straight RGBA8.
fn write_pam(out: &mut File, page: &Page) -> io::Result<()> {
    let width = usize::from(page.display.width);
    let height = usize::from(page.display.height);
    let mut pixels = vec![0u8; width * height * PIXELS_PER_TAG];
    for region in &page.regions {
        let rw = usize::from(region.width);
        let rh = usize::from(region.height);
        for y in 0..rh {
            let row = (usize::from(region.y) + y) * width + usize::from(region.x);
            let src = y * rw * PIXELS_PER_TAG;
            pixels[row * PIXELS_PER_TAG..row * PIXELS_PER_TAG + rw * PIXELS_PER_TAG]
                .copy_from_slice(&region.rgba[src..src + rw * PIXELS_PER_TAG]);
        }
    }
    let header =
        format!("WIDTH {width}\nHEIGHT {height}\nDEPTH 4\nMAXVAL 255\n{PAM_TUPLTYPE}\nENDHDR\n");
    out.write_all(PAM_HEADER_MAGIC)?;
    out.write_all(header.as_bytes())?;
    out.write_all(&pixels)?;
    Ok(())
}
