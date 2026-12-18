//! Print the pixel-code runs of one object data segment from a TS capture
//! (`ObjectDataSegment` interlaced coding, ETSI EN 300 743 §7.2.5.2).
//!
//! ```text
//! cargo run -p dvb-subtitle --example object_runs -- \
//!     --input fixtures/ts/tnt-5w-12732v-isi6-10s.ts --pid 0x0096
//! ```
//!
//! Without `--object` the first object found on the PID is printed. Each
//! code-string sub-block of the top and the bottom field is decoded with
//! `PixelDataSubBlock::runs` (Tables 22/24/26) and printed as
//! `pixel_code x run_length` runs; map-table sub-blocks are named with their
//! entries. The TS is read in bounded 188-byte packets and the PES
//! reassembled through `mpeg-pes` `PesAssembler` with continuity.

use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::PathBuf;
use std::process::ExitCode;

use broadcast_core::Parse;
use clap::Parser;
use dvb_subtitle::{AnySegment, DATA_IDENTIFIER, MapTable, ObjectDataPayload, PesDataField};
use mpeg_pes::{PesAssembler, PesPacket, StreamId};
use mpeg_ts::unit::Continuity;
use mpeg_ts::{TS_PACKET_SIZE, TsPacket};

/// Bound on one reassembled PES unit: the DVB subtitle limit of 64 kbytes
/// plus the 6-byte PES header.
const PES_UNIT_CAP: usize = 6 + u16::MAX as usize;

#[derive(Parser)]
#[command(
    name = "object_runs",
    version,
    about = "Print the pixel runs of one DVB subtitle object from a TS capture",
    long_about = None
)]
struct Cli {
    /// Input transport stream (188-byte TS packets, 188-byte aligned).
    #[arg(long)]
    input: PathBuf,
    /// The subtitle elementary PID (hex 0x… or decimal).
    #[arg(long, value_parser = parse_pid)]
    pid: u16,
    /// Object identifier to print; default: the first object on the PID.
    #[arg(long)]
    object: Option<u16>,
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

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("object_runs: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: &Cli) -> Result<(), Box<dyn std::error::Error>> {
    let mut assembler = PesAssembler::new(PES_UNIT_CAP);
    let mut printed = false;
    let file = File::open(&cli.input)?;
    let mut reader = BufReader::new(file);
    let mut packet = [0u8; TS_PACKET_SIZE];
    let mut pending: Vec<Vec<u8>> = Vec::new();
    loop {
        match reader.read_exact(&mut packet) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e.into()),
        }
        let Ok(ts) = TsPacket::parse(&packet) else {
            continue;
        };
        if ts.header.pid.value() != cli.pid {
            continue;
        }
        let Some(payload) = ts.payload else {
            continue;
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
            pending.push(unit);
        }
        if print_pending(&mut pending, cli, &mut printed) {
            return Ok(());
        }
    }
    if let Some(unit) = assembler.flush() {
        pending.push(unit);
    }
    let _ = print_pending(&mut pending, cli, &mut printed);
    if !printed {
        println!("no interlaced-pixels object found on PID {:#06x}", cli.pid);
    }
    Ok(())
}

/// Print any objects in `pending`; returns `true` once the requested (or the
/// first) object has been printed.
fn print_pending(pending: &mut Vec<Vec<u8>>, cli: &Cli, printed: &mut bool) -> bool {
    for unit in pending.drain(..) {
        let Ok((packet, _)) = PesPacket::parse_unit(&unit) else {
            continue;
        };
        if packet.stream_id != StreamId::PRIVATE_STREAM_1
            || packet.payload.first() != Some(&DATA_IDENTIFIER)
        {
            continue;
        }
        let Ok(field) = PesDataField::parse(packet.payload) else {
            continue;
        };
        for segment in &field.segments {
            let AnySegment::ObjectData(ods) = segment else {
                continue;
            };
            if cli.object.is_some_and(|id| ods.object_id != id) {
                continue;
            }
            println!(
                "object {} (page {:#06x}): coding {} non_modifying_colour {}",
                ods.object_id,
                ods.page_id,
                ods.object_coding_method.name(),
                ods.non_modifying_colour_flag
            );
            match &ods.payload {
                ObjectDataPayload::InterlacedPixels(interlaced) => {
                    print_field("top", interlaced.top_sub_blocks.as_slice(), "");
                    if interlaced.bottom_repeats_top() {
                        print_field(
                            "bottom (top repeated)",
                            interlaced.top_sub_blocks.as_slice(),
                            "",
                        );
                    } else {
                        print_field("bottom", interlaced.bottom_sub_blocks.as_slice(), "");
                    }
                }
                _ => println!("  (payload is not interlaced pixel data)"),
            }
            *printed = true;
            return true;
        }
    }
    false
}

fn print_field(label: &str, blocks: &[dvb_subtitle::PixelDataSubBlock<'_>], suffix: &str) {
    println!("  {label} field: {} sub-block(s){suffix}", blocks.len());
    for (i, block) in blocks.iter().enumerate() {
        if let Some(table) = MapTable::from_sub_block(block) {
            print!("    [{i}] map table {}", table.name());
            match &table {
                MapTable::TwoToFour(t) => println!(" entries {:?}", t.entries()),
                MapTable::TwoToEight(t) => println!(" entries {:?}", t.entries()),
                MapTable::FourToEight(t) => println!(" entries {:?}", t.entries()),
                _ => println!(),
            }
            continue;
        }
        if let Some(runs) = block.runs() {
            print!("    [{i}] {} runs:", block.data_type().name());
            let mut count = 0usize;
            for run in runs {
                if count < MAX_RUNS_PER_LINE {
                    print!(" {}x{}", run.pixel_code, run.run_length);
                }
                count += 1;
            }
            if count > MAX_RUNS_PER_LINE {
                print!(" ... ({count} runs)");
            }
            println!();
        } else {
            println!("    [{i}] {}", block.data_type().name());
        }
    }
}

/// Runs printed per line before the rest are summarised as a count.
const MAX_RUNS_PER_LINE: usize = 64;
