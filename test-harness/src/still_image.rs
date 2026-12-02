//! The whole-file bridges over a [`StillImage`]: the library hands out byte
//! ranges and a re-emit plan, and a test holding the whole fixture in memory
//! applies them.

use broadcast_core::range::ByteRange;
use isobmff::Error;
use isobmff::item::ItemId;
use isobmff::item_reader::{ReemitOp, StillImage};

fn range_of(source: &[u8], range: ByteRange) -> Result<&[u8], Error> {
    let start = usize::try_from(range.offset())
        .map_err(|_| Error::InvalidInput("byte range offset exceeds usize"))?;
    let len = usize::try_from(range.len())
        .map_err(|_| Error::InvalidInput("byte range length exceeds usize"))?;
    source
        .get(start..start.saturating_add(len))
        .ok_or(Error::InvalidInput("byte range outside the source"))
}

/// An item's data, copied out of the whole `source`.
pub fn data_bytes(image: &StillImage, id: ItemId, source: &[u8]) -> Result<Vec<u8>, Error> {
    let item = image.item(id).ok_or(Error::InvalidInput("unknown item"))?;
    let mut out = Vec::new();
    for range in item.data_ranges() {
        out.extend_from_slice(range_of(source, *range)?);
    }
    Ok(out)
}

/// The file re-emitted by applying the image's plan to the whole `source`.
pub fn reemit_into(image: &StillImage, source: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    for op in image.reemit_plan()? {
        match op {
            ReemitOp::Bytes(bytes) => out.extend_from_slice(&bytes),
            ReemitOp::Copy(range) => out.extend_from_slice(range_of(source, range)?),
            _ => return Err(Error::InvalidInput("unknown re-emit operation")),
        }
    }
    Ok(out)
}
