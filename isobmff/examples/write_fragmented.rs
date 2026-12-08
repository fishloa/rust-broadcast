//! Build an init segment and two media fragments, then read them back.
//!
//! ```bash
//! cargo run -p isobmff --example write_fragmented -- out.mp4
//! ```

use std::error::Error;
use std::fs;

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;
use isobmff::box_support::OpaqueBox;
use isobmff::init_segment::SampleEntryVariant;
use isobmff::limits::Limits;
use isobmff::writer::{SampleEntry, SampleMeta, TrackSetup, Writer};
use isobmff::{Reader, ReaderConfig, SampleOrder, Step};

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

fn read_back(bytes: &[u8]) -> Result<(usize, u64), Box<dyn Error>> {
    let config = ReaderConfig::new(limits())
        .with_total_len(Some(bytes.len() as u64))
        .with_order(SampleOrder::File);
    let mut reader = Reader::new(config);
    let (mut count, mut bytes_seen) = (0usize, 0u64);
    loop {
        match reader.step()? {
            Step::Need(range) => {
                let start = usize::try_from(range.offset())?;
                let end = usize::try_from(range.end().ok_or("unbounded byte demand")?)?;
                reader.supply(range.offset(), &bytes[start..end])?;
            }
            Step::Sample(sample) => {
                count += 1;
                bytes_seen += u64::from(sample.size);
            }
            Step::Done => break,
            _ => {}
        }
    }
    Ok((count, bytes_seen))
}

fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: write_fragmented <FILE>")?;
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
    let mut writer = Writer::fragmented(vec![setup], timescale, limits())?;
    let mut file = writer.init()?;
    for (base_decode_time, payload) in [(0u64, b"first".as_slice()), (1000, b"second".as_slice())] {
        writer.set_base_decode_time(track_id, base_decode_time)?;
        writer.push(
            track_id,
            SampleMeta {
                duration: 1000,
                sync: true,
                ..SampleMeta::default()
            },
            payload,
        )?;
        let fragment = writer
            .flush()?
            .ok_or("a pushed sample must produce a fragment")?;
        file.extend_from_slice(&fragment.bytes);
    }
    file.extend_from_slice(&writer.trailer()?);
    fs::write(&path, &file)?;
    let (count, seen) = read_back(&file)?;
    println!(
        "{}: {} bytes, {} track, {} samples, {} sample bytes",
        path,
        file.len(),
        1,
        count,
        seen
    );
    Ok(())
}
