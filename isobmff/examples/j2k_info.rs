//! Print the JPEG 2000 items of a HEIF file (ITU-T T.815): each `j2k1`
//! item's size, its `j2kH` channel definitions and the layers it declares.
//!
//! ```bash
//! cargo run -p isobmff --example j2k_info -- fixtures/j2k/j2k.heif
//! ```

mod support;

use std::path::Path;

use broadcast_common::bounded::{Limit, read_file_bounded};
use isobmff::ItemType;
use isobmff::image::ItemProperty;
use isobmff::item_reader::{ItemReader, ItemReaderConfig, ItemStep, StillImage};

const FILE_LIMIT: Limit = Limit::new("still image", 16 * 1024 * 1024);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: j2k_info <FILE>");
        std::process::exit(2);
    };
    let bytes = read_file_bounded(Path::new(&path), FILE_LIMIT)?;
    let image = load(&bytes)?;
    if let Some(brands) = image.brands() {
        println!(
            "major brand {}",
            String::from_utf8_lossy(&brands.major_brand)
        );
    }
    for item in image.items() {
        if item.item_type() != ItemType::J2k1 {
            continue;
        }
        let size = image.image_size(item.id());
        println!("item {} j2k1 size {size:?}", item.id().get());
        for associated in item.properties() {
            let ItemProperty::J2kH(header) = associated.property() else {
                continue;
            };
            for definition in header.channels().map_or(&[][..], |c| c.definitions()) {
                println!(
                    "  channel {} {} association {}",
                    definition.channel, definition.channel_type, definition.association
                );
            }
            for layer in header.layers().map_or(&[][..], |l| l.layers()) {
                println!(
                    "  layer {} discard {} decode {}",
                    layer.layer_id(),
                    layer.discard_levels(),
                    layer.decode_layers()
                );
            }
        }
    }
    Ok(())
}

fn load(bytes: &[u8]) -> Result<StillImage, Box<dyn std::error::Error>> {
    let config = ItemReaderConfig::new(support::limits()).with_total_len(Some(bytes.len() as u64));
    let mut reader = ItemReader::new(config);
    loop {
        match reader.step()? {
            ItemStep::Need(range) => {
                let start = usize::try_from(range.offset())?;
                let len = usize::try_from(range.len())?;
                reader.supply(range.offset(), &bytes[start..start + len])?;
            }
            ItemStep::Loaded(image) => return Ok(image.clone()),
            ItemStep::Done => return Err("the reader finished without a model".into()),
            _ => {}
        }
    }
}
