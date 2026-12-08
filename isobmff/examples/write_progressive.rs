//! Build a plan, write a progressive MP4 from it, then read it back.
//!
//! ```bash
//! cargo run -p isobmff --example write_progressive -- out.mp4
//! ```

use std::error::Error;
use std::fs;

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;
use isobmff::box_support::OpaqueBox;
use isobmff::init_segment::SampleEntryVariant;
use isobmff::limits::Limits;
use isobmff::plan::{PlanBuilder, PlanSample};
use isobmff::writer::{
    FileType, Interleave, Layout, MovieHeader, SampleEntry, Sink, TrackSetup, Write, Writer,
};
use isobmff::{Reader, ReaderConfig, SampleOrder, Step};

const SAMPLE_SIZES: [u32; 2] = [5, 6];

fn limits() -> Limits {
    Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(16)
        .with_max_moov_bytes(1 << 20)
        .with_max_samples_per_track(64)
        .with_max_sample_bytes(1 << 16)
        .with_max_fragment_bytes(1 << 20)
        .with_max_metadata_item_bytes(1 << 16)
        .with_max_items(64)
        .with_max_properties(64)
        .with_max_references(64)
        .with_max_fragment_samples(64)
        .with_max_item_ranges(64)
        .with_max_zero_width_trun_samples(64)
        .with_max_remembered_indexes(16)
        .with_max_carried_box_bytes(1 << 16)
        .with_max_resync_scan_bytes(1 << 16)
        .with_max_mdat_ranges_per_fragment(64)
        .with_max_top_level_boxes(64)
}

fn apply(file: &mut Vec<u8>, writes: &[Write<'_>]) -> Result<(), Box<dyn Error>> {
    for write in writes {
        let start = usize::try_from(write.offset)?;
        let end = start
            .checked_add(write.bytes.len())
            .ok_or("file offset overflow")?;
        if file.len() < end {
            file.resize(end, 0);
        }
        file[start..end].copy_from_slice(&write.bytes);
    }
    Ok(())
}

fn read_back(bytes: &[u8]) -> Result<(usize, u64), Box<dyn Error>> {
    let config = ReaderConfig::new(limits())
        .with_total_len(Some(bytes.len() as u64))
        .with_order(SampleOrder::File);
    let mut reader = Reader::new(config);
    let (mut count, mut seen) = (0usize, 0u64);
    loop {
        match reader.step()? {
            Step::Need(range) => {
                let start = usize::try_from(range.offset())?;
                let end = usize::try_from(range.end().ok_or("unbounded byte demand")?)?;
                reader.supply(range.offset(), &bytes[start..end])?;
            }
            Step::Sample(sample) => {
                count += 1;
                seen += u64::from(sample.size);
            }
            Step::Done => break,
            _ => {}
        }
    }
    Ok((count, seen))
}

fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: write_progressive <FILE>")?;
    let track_id = TrackId::new(1);
    let timescale = Timescale::try_new(1000)?;
    let setup = TrackSetup::new(
        track_id,
        *b"meta",
        b"data".to_vec(),
        timescale,
        SampleEntry::Typed(SampleEntryVariant::Unknown(OpaqueBox::new(
            *b"zzzz",
            vec![0; 8],
        ))),
    );
    let mut builder = PlanBuilder::new(vec![setup], limits());
    for &size in &SAMPLE_SIZES {
        builder.push(track_id, PlanSample::new(1000, size))?;
    }
    let plan = builder.finish()?;
    let layout = Layout::new(
        true,
        Interleave::ByDuration { millis: 1000 },
        Sink::Seekable,
    );
    let file_type = FileType {
        major_brand: *b"iso5",
        minor_version: 0,
        compatible_brands: vec![*b"iso5", *b"iso6", *b"mp41"],
        emit_ftyp: true,
    };
    let mut writer = Writer::progressive(
        plan,
        layout,
        file_type,
        MovieHeader::new(timescale),
        limits(),
    )?;
    let mut file = Vec::new();
    let header = writer.header();
    apply(&mut file, &header)?;
    for (index, payload) in [b"first".as_slice(), b"second".as_slice()]
        .into_iter()
        .enumerate()
    {
        let index = u32::try_from(index)?;
        let writes = writer.push(track_id, index, payload)?;
        apply(&mut file, &writes)?;
    }
    let tail = writer.finish()?;
    apply(&mut file, &tail)?;
    fs::write(&path, &file)?;
    let (count, seen) = read_back(&file)?;
    println!(
        "{}: {} bytes, 1 track, {} samples, {} sample bytes",
        path,
        file.len(),
        count,
        seen
    );
    Ok(())
}
