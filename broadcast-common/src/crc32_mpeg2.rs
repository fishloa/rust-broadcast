//! CRC-32 MPEG-2 — Annex C of ETSI EN 300 468, Annex A of ETSI TS 102 773.
//!
//! Polynomial `0x04C1_1DB7`, initial shift-register value `0xFFFF_FFFF`,
//! MSB-first bit order, no reflection, no final XOR. Used by every PSI/SI
//! section trailer and every T2-MI packet trailer.

use broadcast_core::error::{CrcMismatch, OutputBufferTooSmall};

/// Length of the CRC-32 trailer of a PSI/SI section, a T2-MI packet, an SNDU
/// and every other structure this CRC protects.
pub const TRAILER_LEN: usize = 4;

/// CRC-32 MPEG-2 generator polynomial.
pub const POLY: u32 = 0x04C1_1DB7;

/// Width of the lookup table.
const TABLE_ENTRIES: usize = 256;
/// Bytes consumed per slicing-by-8 step.
const SLICE_BYTES: usize = 8;
/// Bytes of the register that can be folded directly into the first four table rows.
const SLICE_FIRST_ROWS: usize = SLICE_BYTES / 2;
/// Bit shifts of one table/compute step (MSB-first, no reflection).
const CRC_HI_SHIFT: u32 = 24;
const CRC_STEP_BITS: u32 = 8;
/// Mask testing the shift register's most-significant bit.
const CRC_MSB_MASK: u32 = 0x8000_0000;
/// Canonical initial shift-register value, with which [`update`] starts.
pub const INIT: u32 = CRC_INIT;
/// Canonical initial shift-register value.
const CRC_INIT: u32 = 0xFFFF_FFFF;

/// Precomputed 256-entry forward table, built at compile time — zero
/// runtime initialisation cost.
pub(crate) const TABLE: [u32; TABLE_ENTRIES] = {
    let mut t = [0u32; TABLE_ENTRIES];
    let mut i = 0u32;
    while i < TABLE_ENTRIES as u32 {
        let mut c = i << CRC_HI_SHIFT;
        let mut j = 0;
        while j < u8::BITS {
            c = if c & CRC_MSB_MASK != 0 {
                (c << 1) ^ POLY
            } else {
                c << 1
            };
            j += 1;
        }
        t[i as usize] = c;
        i += 1;
    }
    t
};

/// One byte-wise shift-register step: the byte-wise algorithm this module had
/// before slicing-by-8, kept here for table construction and the test oracle.
const fn step(crc: u32, byte: u8) -> u32 {
    (crc << CRC_STEP_BITS) ^ TABLE[((crc >> CRC_HI_SHIFT) as u8 ^ byte) as usize]
}

/// Eight forward tables, generated at compile time. Row `n` is `n + 1`
/// byte-wise steps applied to a byte at the top of the register and zero
/// bytes after it, so a group of eight bytes can be folded in one XOR.
const SLICE_TABLES: [[u32; TABLE_ENTRIES]; SLICE_BYTES] = {
    let mut tables = [[0u32; TABLE_ENTRIES]; SLICE_BYTES];
    let mut row = 0;
    while row < SLICE_BYTES {
        let mut byte = 0;
        while byte < TABLE_ENTRIES {
            tables[row][byte] = if row == 0 {
                step(0, byte as u8)
            } else {
                step(tables[row - 1][byte], 0)
            };
            byte += 1;
        }
        row += 1;
    }
    tables
};

/// Continue a CRC-32 MPEG-2 register over `bytes` — the streaming form of
/// [`compute`]. Start with [`INIT`], call this once per contiguous piece, then pass the result to
/// [`finish`]. No byte is copied and the state is the same shift register
/// the byte-wise algorithm carries.
#[inline]
pub fn update(mut state: u32, bytes: &[u8]) -> u32 {
    let mut groups = bytes.chunks_exact(SLICE_BYTES);
    for group in &mut groups {
        let mut word = state;
        for (index, &byte) in group.iter().enumerate().take(SLICE_FIRST_ROWS) {
            word ^= u32::from(byte) << ((SLICE_FIRST_ROWS - 1 - index) as u32 * CRC_STEP_BITS);
        }
        let word_bytes = word.to_be_bytes();
        let mut mixed = 0u32;
        for (index, &idx) in word_bytes.iter().enumerate().take(SLICE_FIRST_ROWS) {
            mixed ^= SLICE_TABLES[SLICE_BYTES - 1 - index][idx as usize];
        }
        for (index, &byte) in group.iter().enumerate().skip(SLICE_FIRST_ROWS) {
            mixed ^= SLICE_TABLES[SLICE_BYTES - 1 - index][byte as usize];
        }
        state = mixed;
    }
    for &byte in groups.remainder() {
        state = step(state, byte);
    }
    state
}

/// Finish a streaming CRC-32 MPEG-2 register. The wire CRC *is* the register:
/// there is no final XOR, so this is the identity.
#[must_use]
pub const fn finish(state: u32) -> u32 {
    state
}

/// Compute CRC-32 MPEG-2 over `bytes`. Initial shift-register value is the
/// canonical `0xFFFF_FFFF`.
#[inline]
pub fn compute(bytes: &[u8]) -> u32 {
    update(CRC_INIT, bytes)
}

/// Write the CRC-32 trailer of a structure: the CRC of `buf[..crc_pos]` goes,
/// big-endian, into `buf[crc_pos..crc_pos + TRAILER_LEN]`.
///
/// # Errors
///
/// [`OutputBufferTooSmall`] when `buf` ends before the trailer does.
pub fn seal(buf: &mut [u8], crc_pos: usize) -> Result<(), OutputBufferTooSmall> {
    let need = crc_pos.saturating_add(TRAILER_LEN);
    let have = buf.len();
    let (covered, rest) = buf
        .split_at_mut_checked(crc_pos)
        .ok_or(OutputBufferTooSmall::new(need, have, "seal"))?;
    let trailer = rest
        .get_mut(..TRAILER_LEN)
        .ok_or(OutputBufferTooSmall::new(need, have, "seal"))?;
    trailer.copy_from_slice(&compute(covered).to_be_bytes());
    Ok(())
}

/// Check `expected`, the CRC a structure carries, against the CRC of the
/// `covered` bytes it protects.
///
/// # Errors
///
/// [`CrcMismatch`], naming `what` the CRC protects.
pub fn verify(covered: &[u8], expected: u32, what: &'static str) -> Result<(), CrcMismatch> {
    let computed = compute(covered);
    if computed == expected {
        Ok(())
    } else {
        Err(CrcMismatch::new(what, computed, expected))
    }
}

/// Check the trailing [`TRAILER_LEN`] bytes of `bytes` against the CRC of
/// everything before them; `None` when `bytes` is too short to carry a
/// trailer, `Some` of the verdict otherwise.
#[must_use]
pub fn verify_trailer(bytes: &[u8], what: &'static str) -> Option<Result<(), CrcMismatch>> {
    let (covered, trailer) = bytes.split_last_chunk::<TRAILER_LEN>()?;
    Some(verify(covered, u32::from_be_bytes(*trailer), what))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn check_value_matches_the_published_crc32_mpeg2_parameters() {
        assert_eq!(compute(b"123456789"), 0x0376_E6E7);
        let mut state = INIT;
        for piece in [&b"1234"[..], b"5", b"6789"] {
            state = update(state, piece);
        }
        assert_eq!(finish(state), 0x0376_E6E7);
    }

    const SECTION: [u8; 8] = [0x00, 0xB0, 0x0D, 0x00, 0x01, 0xC1, 0x00, 0x00];

    #[test]
    fn seal_then_verify_trailer_round_trips() {
        let mut buf = [SECTION.as_slice(), &[0; TRAILER_LEN]].concat();
        seal(&mut buf, SECTION.len()).expect("room for the trailer");
        assert_eq!(&buf[..SECTION.len()], SECTION);
        assert_eq!(verify_trailer(&buf, "test"), Some(Ok(())));
        let crc = u32::from_be_bytes([buf[8], buf[9], buf[10], buf[11]]);
        assert_eq!(crc, compute(&SECTION));
    }

    #[test]
    fn a_flipped_bit_is_a_mismatch_naming_the_structure() {
        let mut buf = [SECTION.as_slice(), &[0; TRAILER_LEN]].concat();
        seal(&mut buf, SECTION.len()).expect("room");
        buf[2] ^= 1;
        let Some(Err(mismatch)) = verify_trailer(&buf, "PSM") else {
            panic!("the flipped bit went unnoticed");
        };
        assert_eq!(mismatch.what, "PSM");
        assert_ne!(mismatch.computed, mismatch.expected);
    }

    #[test]
    fn seal_refuses_a_buffer_that_ends_before_the_trailer() {
        let mut buf = [0u8; 6];
        assert_eq!(
            seal(&mut buf, 4),
            Err(OutputBufferTooSmall::new(8, 6, "seal"))
        );
        assert_eq!(
            seal(&mut buf, 9),
            Err(OutputBufferTooSmall::new(13, 6, "seal"))
        );
    }

    #[test]
    fn a_buffer_shorter_than_a_trailer_has_no_verdict() {
        assert_eq!(verify_trailer(&[1, 2, 3], "x"), None);
    }

    #[test]
    fn verify_checks_the_covered_bytes_against_the_carried_crc() {
        assert_eq!(verify(&SECTION, compute(&SECTION), "x"), Ok(()));
        assert!(verify(&SECTION, 0, "x").is_err());
    }

    /// The byte-wise table algorithm kept as the oracle for slicing-by-8.
    fn byte_wise_crc(mut state: u32, bytes: &[u8]) -> u32 {
        for &byte in bytes {
            state = step(state, byte);
        }
        state
    }

    fn compare_with_oracle(bytes: &[u8]) {
        let expected = byte_wise_crc(INIT, bytes);
        assert_eq!(compute(bytes), expected, "whole-buffer CRC drifted");
        assert_eq!(update(INIT, bytes), expected, "streaming CRC drifted");
        assert_eq!(finish(update(INIT, bytes)), expected);
        let every_split = (0..=bytes.len()).collect::<Vec<_>>();
        let splits: &[usize] = if bytes.len() <= 64 {
            &every_split
        } else {
            &[0, 1, bytes.len() / 2, bytes.len() - 1, bytes.len()]
        };
        for &split in splits {
            let (head, tail) = bytes.split_at(split);
            assert_eq!(
                finish(update(update(INIT, head), tail)),
                expected,
                "split at {split} drifted"
            );
        }
    }

    #[test]
    fn slicing_by_8_matches_the_byte_wise_oracle_on_edges_and_random_bytes() {
        compare_with_oracle(&[]);
        compare_with_oracle(&[0x47]);
        compare_with_oracle(&[0; SLICE_BYTES - 1]);
        compare_with_oracle(&[0xFF; SLICE_BYTES]);
        compare_with_oracle(&[0x5A; SLICE_BYTES * 2 + 1]);
        let mut seed = 0xD1B5_4A32_D192_ED03u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for size in [1usize, 7, 8, 9, 15, 16, 17, 64, 188, 4096] {
            let bytes: Vec<u8> = (0..size).map(|_| next() as u8).collect();
            compare_with_oracle(&bytes);
        }
    }

    #[test]
    fn slicing_by_8_matches_the_byte_wise_oracle_on_a_real_capture() {
        let bytes = test_fixtures::read("ts/m6-single.ts");
        compare_with_oracle(&bytes);
        for window in bytes.chunks(188) {
            compare_with_oracle(window);
        }
    }
}
