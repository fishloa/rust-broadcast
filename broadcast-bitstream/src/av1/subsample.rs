//! Byte ranges of AV1 tile data inside a temporal unit.
//!
//! Spec: AOMedia AV1 Codec ISO Media File Format Binding 1.3.0 §4.1
//! (`private/specs/aom_av1_isobmff_binding.html`): every OBU header, `obu_size`,
//! temporal delimiter, sequence header, frame header, redundant frame header,
//! tile-size field, metadata and padding OBU stays clear; only the
//! `decode_tile()` structures of tile-group and frame OBUs may be protected.

use super::*;

/// The byte ranges of each `decode_tile()` inside one temporal unit's
/// low-overhead OBUs (§5.2), absolute within `sample`, ascending and
/// non-overlapping.
///
/// `tracker` carries the sequence header from the sample entry's `configOBUs`
/// across samples; push it once per sample in OBU order. Any frame left open
/// by the previous sample is discarded at entry, and again on error, without
/// losing the sequence header or the reference slots. A tile group is read
/// under the frame header the tracker opened, and an `OBU_FRAME`'s tile group
/// is read from its own payload. A shown-existing frame has no tile data and
/// contributes no range.
///
/// Any OBU the walkers cannot read, or any frame or tile group whose layout
/// cannot be derived, is an error: the caller reports it rather than writing
/// a map that would protect a header or miss tile bytes.
pub fn tile_data_ranges(
    sample: &[u8],
    tracker: &mut FrameTracker,
    limits: &Av1Limits,
) -> Result<Vec<core::ops::Range<usize>>> {
    tracker.reset_open_frame();
    let mut findings = Findings::new();
    let obus = walk_low_overhead(sample, limits, &mut findings);
    let mut ranges = Vec::new();
    for obu in &obus {
        let header = tracker.push(obu, limits, &mut findings);
        let found = match obu.header.obu_type {
            ObuType::Frame => frame_ranges(obu, header, limits),
            ObuType::TileGroup => tile_group_ranges(obu, tracker.current(), limits),
            _ => Ok(Vec::new()),
        };
        match found {
            Ok(mut tiles) => ranges.append(&mut tiles),
            Err(error) => {
                tracker.reset_open_frame();
                return Err(error);
            }
        }
    }
    if !findings.is_empty() {
        tracker.reset_open_frame();
        return Err(Error::InvalidInput("AV1 sample could not be walked"));
    }
    let mut previous_end = None;
    for range in &ranges {
        if previous_end.is_some_and(|end: usize| end > range.start) {
            tracker.reset_open_frame();
            return Err(Error::InvalidInput("AV1 tile data ranges overlap"));
        }
        previous_end = Some(range.end);
    }
    Ok(ranges)
}

fn frame_ranges(
    obu: &Obu<'_>,
    header: Option<&FrameHeader>,
    limits: &Av1Limits,
) -> Result<Vec<core::ops::Range<usize>>> {
    let header = header.ok_or(Error::InvalidInput("AV1 frame header could not be read"))?;
    if header.show_existing_frame {
        return Ok(Vec::new());
    }
    let layout = TileGroupLayout::parse_frame(obu.payload, header, limits)?;
    Ok(tile_ranges(&layout, obu.payload_offset))
}

fn tile_group_ranges(
    obu: &Obu<'_>,
    header: Option<&FrameHeader>,
    limits: &Av1Limits,
) -> Result<Vec<core::ops::Range<usize>>> {
    let header = header.ok_or(Error::InvalidInput("AV1 tile group has no frame header"))?;
    if header.show_existing_frame {
        return Err(Error::InvalidInput(
            "AV1 tile group inside a shown-existing frame",
        ));
    }
    let tile_info = header
        .tile_info()
        .ok_or(Error::InvalidInput("AV1 frame tile_info could not be read"))?;
    let layout = TileGroupLayout::parse(obu.payload, &tile_info, limits)?;
    Ok(tile_ranges(&layout, obu.payload_offset))
}

fn tile_ranges(layout: &TileGroupLayout, payload_offset: usize) -> Vec<core::ops::Range<usize>> {
    layout
        .tiles()
        .iter()
        .map(|tile| {
            let start = payload_offset.saturating_add(tile.offset());
            start..start.saturating_add(tile.len())
        })
        .collect()
}
