//! Splitting a long PAT/CAT loop into the minimal sequence of in-cap sections.
//!
//! ITU-T H.222.0 §2.4.4.4 (PAT) and §2.4.4.7 (CAT) both carry their body in a
//! section loop that may span sections; only the PMT is one section per
//! programme (§2.4.4.9). [`split_psi_loop`] keeps each section's
//! `section_length` within the §2.4.4.6 cap and numbers the sequence with
//! `section_number` / `last_section_number` (§2.4.4.6).

use alloc::vec::Vec;
use broadcast_core::error::LimitExceeded;

use super::PSI_SECTION_LENGTH_MAX;

/// Header extension (5 bytes) plus CRC (4 bytes) of a PAT section.
pub const PAT_SECTION_FIXED_BYTES: usize = 9;
/// Encoded size of one PAT `program_number` / PID pair.
pub const PAT_ENTRY_BYTES: usize = 4;
/// Header extension (5 bytes) plus CRC (4 bytes) of a CAT section.
pub const CAT_SECTION_FIXED_BYTES: usize = 9;

/// Split `items` into consecutive in-cap sections and build each one.
///
/// `item_bytes` reports an item's encoded size; `fixed_bytes` is the section
/// bytes outside the item loop. The builder receives one item slice and the
/// section's `section_number` / `last_section_number`. An empty table yields
/// one empty section. A single item larger than one section, or more than
/// 256 sections, is a typed `LimitExceeded`.
pub fn split_psi_loop<T, S, E, F, L>(
    items: &[T],
    fixed_bytes: usize,
    item_bytes: L,
    mut build: F,
) -> Result<Vec<S>, E>
where
    L: Fn(&T) -> usize,
    F: FnMut(&[T], u8, u8) -> Result<S, E>,
    E: From<LimitExceeded>,
{
    let capacity = PSI_SECTION_LENGTH_MAX
        .checked_sub(fixed_bytes)
        .ok_or_else(|| {
            LimitExceeded::new(
                "PSI section fixed bytes",
                PSI_SECTION_LENGTH_MAX as u64,
                fixed_bytes as u64,
            )
        })?;

    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut start = 0;
    let mut used = 0;
    for (index, item) in items.iter().enumerate() {
        let size = item_bytes(item);
        if size > capacity {
            return Err(
                LimitExceeded::new("PSI section item", capacity as u64, size as u64).into(),
            );
        }
        if used + size > capacity {
            ranges.push((start, index));
            start = index;
            used = 0;
        }
        used += size;
    }
    ranges.push((start, items.len()));

    let max_sections = u8::MAX as usize + 1;
    if ranges.len() > max_sections {
        return Err(LimitExceeded::new(
            "PSI section count",
            max_sections as u64,
            ranges.len() as u64,
        )
        .into());
    }
    let last = (ranges.len() - 1) as u8;
    ranges
        .iter()
        .enumerate()
        .map(|(number, (start, end))| build(&items[*start..*end], number as u8, last))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptors::DescriptorLoop;
    use crate::tables::cat::CatSection;
    use crate::tables::pat::{PatEntry, PatSection};
    use alloc::vec;
    use broadcast_core::{Parse, Serialize};
    use mpeg_ts::pid::Pid;

    #[test]
    fn pat_is_split_at_entry_boundaries_and_reassembles() {
        let entries: Vec<PatEntry> = (1..=600u16)
            .map(|n| PatEntry::new(n, Pid::from_const(0x1000)))
            .collect();
        let sections = split_psi_loop(
            &entries,
            PAT_SECTION_FIXED_BYTES,
            |_| PAT_ENTRY_BYTES,
            |slice, number, last| {
                PatSection::new(1, 0, true, number, last, slice.to_vec()).try_to_bytes()
            },
        )
        .expect("split");
        assert_eq!(sections.len(), 3);
        let mut reassembled = Vec::new();
        for (number, bytes) in sections.iter().enumerate() {
            assert!(bytes.len() - 3 <= PSI_SECTION_LENGTH_MAX);
            let pat = PatSection::parse(bytes).expect("parse section");
            assert_eq!(pat.section_number, number as u8);
            assert_eq!(pat.last_section_number, 2);
            assert_eq!(pat.version_number, 0);
            reassembled.extend(pat.entries);
        }
        assert_eq!(reassembled, entries);
    }

    #[test]
    fn cat_is_split_at_descriptor_boundaries_and_reassembles() {
        let descriptors: Vec<Vec<u8>> = (0..600)
            .map(|n| {
                let body_len = if n % 2 == 0 { 1 } else { 2 };
                let mut d = vec![0x80, body_len];
                d.resize(2 + body_len as usize, 0xAA);
                d
            })
            .collect();
        let views: Vec<&[u8]> = descriptors.iter().map(Vec::as_slice).collect();
        let sections = split_psi_loop(
            &views,
            CAT_SECTION_FIXED_BYTES,
            |descriptor| descriptor.len(),
            |slice, number, last| {
                let mut loop_bytes = Vec::new();
                for descriptor in slice {
                    loop_bytes.extend_from_slice(descriptor);
                }
                CatSection::new(0, true, number, last, DescriptorLoop::new(&loop_bytes))
                    .try_to_bytes()
            },
        )
        .expect("split");
        assert_eq!(sections.len(), 3);
        let mut reassembled = Vec::new();
        for (number, bytes) in sections.iter().enumerate() {
            assert!(bytes.len() - 3 <= PSI_SECTION_LENGTH_MAX);
            let cat = CatSection::parse(bytes).expect("parse section");
            assert_eq!(cat.section_number, number as u8);
            assert_eq!(cat.last_section_number, 2);
            reassembled.extend_from_slice(cat.descriptors.raw());
        }
        let expected: Vec<u8> = descriptors.iter().flatten().copied().collect();
        assert_eq!(reassembled, expected);
    }
}
