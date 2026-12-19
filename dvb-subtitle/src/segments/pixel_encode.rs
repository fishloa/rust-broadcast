//! Pixel-data encoder — ETSI EN 300 743 §7.2.5, Tables 17, 20-26.
//!
//! The inverse of [`PixelRunIter`](crate::PixelRunIter): from a [`PixelDepth`]
//! and the runs of one line it builds the code string Tables 22/24/26 define,
//! including the `end_of_string_signal` and, for 2- and 4-bit strings, the
//! `2_stuff_bits` / `4_stuff_bits` (`00`) that bring it to a byte boundary
//! (Table 20); [`encode_field`] builds an object's whole field data block as
//! pixel-data sub-blocks (Table 20), one code-string sub-block per line
//! followed by the `0xF0` end-of-object-line code.
//!
//! Every run is emitted in its shortest legal form:
//!
//! - 2-bit (Table 22/23): code 1..3 single pixel (2 bits); code 0 single
//!   pixel `00 01`; two pixels `00 00 01`, three..ten `00 1 LLL C C`
//!   (`L` = length - 3), twelve..twenty-seven `00 00 10 LLLL C C` (`L` =
//!   length - 12), twenty-nine..two hundred eighty-four
//!   `00 00 11 LLLLLLLL C C` (`L` = length - 29). Runs of 11 and 28 are coded
//!   as a run of 10 or 27 plus a single pixel, as the Table 22 note allows.
//! - 4-bit (Table 24/25): code 1..15 single pixel (4 bits); code 0 single
//!   pixel `0000 11 00`, two pixels `0000 11 01`, three..nine
//!   `0000 0 LLL` (`L` = length - 2), four..seven `0000 10 LL CCCC` (`LL` =
//!   length - 4), nine..twenty-four `0000 1110 LLLL CCCC` (`L` = length - 9),
//!   twenty-five..two hundred eighty `0000 1111 LLLLLLLL CCCC` (`L` =
//!   length - 25). A run of 8 in a code other than 0 is coded as 7 plus 1.
//! - 8-bit (Table 26): code 1..255 single pixel (8 bits); code 0 one..one
//!   hundred twenty-seven `00 0 LLLLLLL`; three..one hundred twenty-seven
//!   `00 1 LLLLLLL C`, the coloured run of three..one hundred twenty-seven.
//!   A coloured run never uses a length below 3 (the reserved form of
//!   Table 26).
//!
//! A run longer than one form can carry is split into consecutive legal
//! forms of the same colour.

use alloc::vec::Vec;

use crate::error::{Error, Result};
use crate::segments::map_table::MapTable;
use crate::segments::object_data::{DataType, INTERLACE_LEN_LEN, PixelDepth, PixelRun};

/// The `end_of_object_line_code` (Table 21: `0xF0`).
pub const END_OF_LINE_CODE: u8 = 0xF0;
/// One byte is 8 bits (Table 20 stuffing to a byte boundary).
const BYTE_BITS: usize = u8::BITS as usize;
/// Bit width of a 2-bit pixel code (Table 22).
const CODE_2_BIT: usize = 2;
/// Bit width of a 4-bit pixel code (Table 24).
const CODE_4_BIT: usize = 4;
/// Bit width of an 8-bit pixel code (Table 26).
const CODE_8_BIT: usize = 8;
/// Width of a switch bit (Tables 22, 24, 26).
const SWITCH_BIT: usize = 1;
/// `switch_3` width (Tables 23, 25): the two remaining bits of a 4-bit byte.
const SWITCH_3_BITS: usize = CODE_4_BIT / CODE_2_BIT;
/// Width of `run_length_3-10` in the 2-bit short form (Table 22).
const RUN_2BIT_SHORT_BITS: usize = CODE_4_BIT - SWITCH_BIT;
/// Width of `run_length_12-27` in the 2-bit medium form (Table 23): two
/// 2-bit codes.
const RUN_2BIT_MEDIUM_BITS: usize = CODE_4_BIT;
/// Width of `run_length_29-284` in the 2-bit long form (Table 23).
const RUN_2BIT_LONG_BITS: usize = BYTE_BITS;
/// Width of `run_length_3-9` in the 4-bit zero run (Table 24).
const RUN_4BIT_GAP_BITS: usize = CODE_4_BIT - SWITCH_BIT;
/// Width of `run_length_25-280` in the 4-bit long form (Table 25).
const RUN_4BIT_LONG_BITS: usize = BYTE_BITS;
/// Width of `run_length_1-127` and `run_length_3-127` (Table 26): the 7 bits
/// left of the 8-bit zero code.
const RUN_8BIT_BITS: usize = BYTE_BITS - SWITCH_BIT;

/// `switch_3` value 00: end of 2-bit string (Table 23) or one pixel in
/// colour 0 (Table 25).
const SWITCH_3_END_OR_SINGLE: u32 = 0b00;
/// `switch_3` value 01: two pixels in colour 0 (Tables 23, 25).
const SWITCH_3_PAIR: u32 = 0b01;
/// `switch_3` value 10: medium run follows (Tables 23, 25).
const SWITCH_3_MEDIUM: u32 = 0b10;
/// `switch_3` value 11: long run follows (Tables 23, 25).
const SWITCH_3_LONG: u32 = 0b11;

/// Total bits of the 2-bit short form: code 2 + switch 1 + length 3 + code 2.
const RUN_2BIT_SHORT_FORM_BITS: usize = CODE_2_BIT + SWITCH_BIT + RUN_2BIT_SHORT_BITS + CODE_2_BIT;
/// Total bits of the 2-bit medium form: code 2 + two switch bits + `switch_3`
/// 2 + length 4 + code 2.
const RUN_2BIT_MEDIUM_FORM_BITS: usize =
    CODE_2_BIT + SWITCH_BIT + SWITCH_BIT + SWITCH_3_BITS + RUN_2BIT_MEDIUM_BITS + CODE_2_BIT;
/// Total bits of the 2-bit long form: as medium but length 8.
const RUN_2BIT_LONG_FORM_BITS: usize =
    CODE_2_BIT + SWITCH_BIT + SWITCH_BIT + SWITCH_3_BITS + RUN_2BIT_LONG_BITS + CODE_2_BIT;
/// Total bits of the 2-bit zero-pair form: code 2 + two switch bits +
/// `switch_3` 2.
const RUN_2BIT_PAIR_FORM_BITS: usize = CODE_2_BIT + SWITCH_BIT + SWITCH_BIT + SWITCH_3_BITS;
/// Total bits of the 2-bit single-zero form: code 2 + two switch bits.
const RUN_2BIT_LONE_FORM_BITS: usize = CODE_2_BIT + SWITCH_BIT + SWITCH_BIT;

/// Total bits of the 4-bit single-zero and zero-pair forms: code 4 + switch
/// 1 + switch 1 + `switch_3` 2.
const RUN_4BIT_PAIR_FORM_BITS: usize = CODE_4_BIT + SWITCH_BIT + SWITCH_BIT + SWITCH_3_BITS;
/// Total bits of the 4-bit zero-run form: code 4 + switch 1 + length 3.
const RUN_4BIT_GAP_FORM_BITS: usize = CODE_4_BIT + SWITCH_BIT + RUN_4BIT_GAP_BITS;
/// Total bits of the 4-bit narrow form: code 4 + switch 1 + switch 1 + length
/// 2 + code 4.
const RUN_4BIT_NARROW_FORM_BITS: usize =
    CODE_4_BIT + SWITCH_BIT + SWITCH_BIT + CODE_2_BIT + CODE_4_BIT;
/// Total bits of the 4-bit medium form: code 4 + two switch bits + `switch_3`
/// 2 + length 4 + code 4.
const RUN_4BIT_MEDIUM_FORM_BITS: usize =
    CODE_4_BIT + SWITCH_BIT + SWITCH_BIT + SWITCH_3_BITS + CODE_4_BIT + CODE_4_BIT;
/// Total bits of the 4-bit long form: as medium but length 8.
const RUN_4BIT_LONG_FORM_BITS: usize =
    CODE_4_BIT + SWITCH_BIT + SWITCH_BIT + SWITCH_3_BITS + RUN_4BIT_LONG_BITS + CODE_4_BIT;

/// Total bits of an 8-bit zero run: code 8 + switch 1 + length 7.
const RUN_8BIT_FLAT_FORM_BITS: usize = CODE_8_BIT + SWITCH_BIT + RUN_8BIT_BITS;
/// Total bits of an 8-bit coloured run: code 8 + switch 1 + length 7 + code 8.
const RUN_8BIT_COLOURED_FORM_BITS: usize = CODE_8_BIT + SWITCH_BIT + RUN_8BIT_BITS + CODE_8_BIT;

/// Maximum length of the 2-bit short run (`run_length_3-10`, §7.2.5.2.1 Table 22).
const RUN_2BIT_SHORT_MAX: u32 = 10;
/// Length of the shortest 2-bit coloured short run.
const RUN_2BIT_SHORT_MIN: u32 = 3;
/// Length of the shortest 2-bit medium run (`run_length_12-27`, Table 23).
const RUN_2BIT_MEDIUM_MIN: u32 = 12;
/// Maximum length of the 2-bit medium run (§7.2.5.2.1 Table 23).
const RUN_2BIT_MEDIUM_MAX: u32 = 27;
/// Length of the shortest 2-bit long run (`run_length_29-284`, Table 23).
const RUN_2BIT_LONG_MIN: u32 = 29;
/// Maximum length of the 2-bit long run (§7.2.5.2.1 Table 23).
const RUN_2BIT_LONG_MAX: u32 = 284;
/// Length of the 2-bit two-pixel zero run (`switch_3` = 01, Table 23).
const RUN_2BIT_PAIR_LENGTH: u32 = CODE_2_BIT as u32;
/// Length of the 4-bit two-pixel zero run (`switch_3` = 01, Table 25).
const RUN_4BIT_PAIR_LENGTH: u32 = CODE_2_BIT as u32;
/// Shortest 4-bit zero run (`run_length_3-9`, Table 24): one more than the
/// zero pair.
const RUN_4BIT_GAP_MIN: u32 = RUN_4BIT_PAIR_LENGTH + 1;
/// Maximum length of the 4-bit zero run (Table 24): the 3-bit field holds
/// `length - 2` up to 7.
const RUN_4BIT_GAP_MAX: u32 = RUN_4BIT_PAIR_LENGTH + RUN_4BIT_NARROW_MAX;
/// Bias of the 4-bit narrow run: `run_length_4-7` holds `length - 4`.
const RUN_4BIT_NARROW_BIAS: u32 = CODE_4_BIT as u32;
/// Length of the shortest 4-bit narrow coloured run (`run_length_4-7`,
/// Table 24).
const RUN_4BIT_NARROW_MIN: u32 = RUN_4BIT_NARROW_BIAS;
/// Maximum length of the 4-bit narrow coloured run (§7.2.5.2.2 Table 24).
const RUN_4BIT_NARROW_MAX: u32 = RUN_4BIT_NARROW_BIAS + 3;
/// Length of the shortest 4-bit medium coloured run (`run_length_9-24`,
/// Table 25).
const RUN_4BIT_MEDIUM_MIN: u32 = 9;
/// Maximum length of the 4-bit medium coloured run (§7.2.5.2.2 Table 25).
const RUN_4BIT_MEDIUM_MAX: u32 = 24;
/// Length of the shortest 4-bit long coloured run (`run_length_25-280`,
/// Table 26).
const RUN_4BIT_LONG_MIN: u32 = 25;
/// Maximum length of the 4-bit long coloured run (§7.2.5.2.2 Table 25).
const RUN_4BIT_LONG_MAX: u32 = 280;
/// Maximum length of an 8-bit zero run (Table 26: `run_length_1-127`): the
/// 7-bit field all ones.
const RUN_8BIT_FLAT_MAX: u32 = (1u32 << RUN_8BIT_BITS) - 1;
/// Maximum length of an 8-bit coloured run (Table 26: `run_length_3-127`).
const RUN_8BIT_COLOURED_MAX: u32 = RUN_8BIT_FLAT_MAX;
/// Fewest pixels of the legal 8-bit coloured run (Table 26: "shall not have
/// a value of less than three").
const RUN_8BIT_COLOURED_MIN: u32 = RUN_4BIT_GAP_MIN;

/// Bit writer for code strings: appends `n` bits of `value`, most significant
/// first. Unfilled low bits of the last byte stay zero, which is the
/// 2/4-bit stuffing (`2_stuff_bits` / `4_stuff_bits`, Tables 20, 22, 24).
struct BitOut {
    bytes: Vec<u8>,
    bit_len: usize,
}

impl BitOut {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            bit_len: 0,
        }
    }

    fn push(&mut self, value: u32, n: usize) {
        for i in (0..n).rev() {
            let bit = ((value >> i) & 1) as u8;
            if self.bit_len.is_multiple_of(BYTE_BITS) {
                self.bytes.push(0);
            }
            if bit != 0 {
                let byte = self.bit_len / BYTE_BITS;
                self.bytes[byte] |= 1 << (BYTE_BITS - 1 - self.bit_len % BYTE_BITS);
            }
            self.bit_len += 1;
        }
    }

    fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

/// Emit one 2-bit form for `length` pixels of `code` (Tables 22/23), or
/// `false` when no form fits exactly.
fn emit_2bit_form(out: &mut BitOut, code: u8, length: u32) -> bool {
    if length == 0 {
        return true;
    }
    if code != 0 && length == 1 {
        out.push(u32::from(code), CODE_2_BIT);
        return true;
    }
    if code == 0 && length == 1 {
        out.push(0, CODE_2_BIT);
        out.push(0, SWITCH_BIT);
        out.push(1, SWITCH_BIT);
        return true;
    }
    if code == 0 && length == RUN_2BIT_PAIR_LENGTH {
        out.push(0, CODE_2_BIT);
        out.push(0, SWITCH_BIT);
        out.push(0, SWITCH_BIT);
        out.push(SWITCH_3_PAIR, SWITCH_3_BITS);
        return true;
    }
    if (RUN_2BIT_SHORT_MIN..=RUN_2BIT_SHORT_MAX).contains(&length) {
        out.push(0, CODE_2_BIT);
        out.push(1, SWITCH_BIT);
        out.push(length - RUN_2BIT_SHORT_MIN, RUN_2BIT_SHORT_BITS);
        out.push(u32::from(code), CODE_2_BIT);
        return true;
    }
    if (RUN_2BIT_MEDIUM_MIN..=RUN_2BIT_MEDIUM_MAX).contains(&length) {
        out.push(0, CODE_2_BIT);
        out.push(0, SWITCH_BIT);
        out.push(0, SWITCH_BIT);
        out.push(SWITCH_3_MEDIUM, SWITCH_3_BITS);
        out.push(length - RUN_2BIT_MEDIUM_MIN, RUN_2BIT_MEDIUM_BITS);
        out.push(u32::from(code), CODE_2_BIT);
        return true;
    }
    if (RUN_2BIT_LONG_MIN..=RUN_2BIT_LONG_MAX).contains(&length) {
        out.push(0, CODE_2_BIT);
        out.push(0, SWITCH_BIT);
        out.push(0, SWITCH_BIT);
        out.push(SWITCH_3_LONG, SWITCH_3_BITS);
        out.push(length - RUN_2BIT_LONG_MIN, RUN_2BIT_LONG_BITS);
        out.push(u32::from(code), CODE_2_BIT);
        return true;
    }
    false
}

/// Emit one 4-bit form for `length` pixels of `code` (Tables 24/25), or
/// `false` when no form fits exactly.
fn emit_4bit_form(out: &mut BitOut, code: u8, length: u32) -> bool {
    if length == 0 {
        return true;
    }
    if code != 0 && length == 1 {
        out.push(u32::from(code), CODE_4_BIT);
        return true;
    }
    if code == 0 && length == 1 {
        out.push(0, CODE_4_BIT);
        out.push(1, SWITCH_BIT);
        out.push(1, SWITCH_BIT);
        out.push(SWITCH_3_END_OR_SINGLE, SWITCH_3_BITS);
        return true;
    }
    if code == 0 && length == RUN_4BIT_PAIR_LENGTH {
        out.push(0, CODE_4_BIT);
        out.push(1, SWITCH_BIT);
        out.push(1, SWITCH_BIT);
        out.push(SWITCH_3_PAIR, SWITCH_3_BITS);
        return true;
    }
    if code == 0 && (RUN_4BIT_GAP_MIN..=RUN_4BIT_GAP_MAX).contains(&length) {
        out.push(0, CODE_4_BIT);
        out.push(0, SWITCH_BIT);
        out.push(length - RUN_4BIT_PAIR_LENGTH, RUN_4BIT_GAP_BITS);
        return true;
    }
    if (RUN_4BIT_NARROW_MIN..=RUN_4BIT_NARROW_MAX).contains(&length) {
        out.push(0, CODE_4_BIT);
        out.push(1, SWITCH_BIT);
        out.push(0, SWITCH_BIT);
        out.push(length - RUN_4BIT_NARROW_MIN, RUN_4BIT_GAP_BITS - SWITCH_BIT);
        out.push(u32::from(code), CODE_4_BIT);
        return true;
    }
    if (RUN_4BIT_MEDIUM_MIN..=RUN_4BIT_MEDIUM_MAX).contains(&length) {
        out.push(0, CODE_4_BIT);
        out.push(1, SWITCH_BIT);
        out.push(1, SWITCH_BIT);
        out.push(SWITCH_3_MEDIUM, SWITCH_3_BITS);
        out.push(length - RUN_4BIT_MEDIUM_MIN, RUN_4BIT_GAP_BITS + SWITCH_BIT);
        out.push(u32::from(code), CODE_4_BIT);
        return true;
    }
    if (RUN_4BIT_LONG_MIN..=RUN_4BIT_LONG_MAX).contains(&length) {
        out.push(0, CODE_4_BIT);
        out.push(1, SWITCH_BIT);
        out.push(1, SWITCH_BIT);
        out.push(SWITCH_3_LONG, SWITCH_3_BITS);
        out.push(length - RUN_4BIT_LONG_MIN, RUN_4BIT_LONG_BITS);
        out.push(u32::from(code), CODE_4_BIT);
        return true;
    }
    false
}

/// Emit one 8-bit form for `length` pixels of `code` (Table 26), or `false`
/// when no form fits exactly.
fn emit_8bit_form(out: &mut BitOut, code: u8, length: u32) -> bool {
    if length == 0 {
        return true;
    }
    if code != 0 {
        if length == 1 {
            out.push(u32::from(code), CODE_8_BIT);
            return true;
        }
        if (RUN_8BIT_COLOURED_MIN..=RUN_8BIT_COLOURED_MAX).contains(&length) {
            out.push(0, CODE_8_BIT);
            out.push(1, SWITCH_BIT);
            out.push(length, RUN_8BIT_BITS);
            out.push(u32::from(code), CODE_8_BIT);
            return true;
        }
        return false;
    }
    if (1..=RUN_8BIT_FLAT_MAX).contains(&length) {
        out.push(0, CODE_8_BIT);
        out.push(0, SWITCH_BIT);
        out.push(length, RUN_8BIT_BITS);
        return true;
    }
    false
}

/// The total bit cost of one form for `length` pixels of `code`, or `None`
/// when no form fits `length` (Tables 22-26).
fn form_bits(depth: PixelDepth, code: u8, length: u32) -> Option<usize> {
    if length == 0 {
        return Some(0);
    }
    match depth {
        PixelDepth::Two => {
            if length == 1 {
                return Some(if code == 0 {
                    RUN_2BIT_LONE_FORM_BITS
                } else {
                    CODE_2_BIT
                });
            }
            if code == 0 && length == RUN_2BIT_PAIR_LENGTH {
                return Some(RUN_2BIT_PAIR_FORM_BITS);
            }
            if (RUN_2BIT_SHORT_MIN..=RUN_2BIT_SHORT_MAX).contains(&length) {
                return Some(RUN_2BIT_SHORT_FORM_BITS);
            }
            if (RUN_2BIT_MEDIUM_MIN..=RUN_2BIT_MEDIUM_MAX).contains(&length) {
                return Some(RUN_2BIT_MEDIUM_FORM_BITS);
            }
            if (RUN_2BIT_LONG_MIN..=RUN_2BIT_LONG_MAX).contains(&length) {
                return Some(RUN_2BIT_LONG_FORM_BITS);
            }
            None
        }
        PixelDepth::Four => {
            if length == 1 {
                return Some(if code == 0 {
                    RUN_4BIT_PAIR_FORM_BITS
                } else {
                    CODE_4_BIT
                });
            }
            if code == 0 && length == RUN_4BIT_PAIR_LENGTH {
                return Some(RUN_4BIT_PAIR_FORM_BITS);
            }
            if code == 0 && (RUN_4BIT_GAP_MIN..=RUN_4BIT_GAP_MAX).contains(&length) {
                return Some(RUN_4BIT_GAP_FORM_BITS);
            }
            if (RUN_4BIT_NARROW_MIN..=RUN_4BIT_NARROW_MAX).contains(&length) {
                return Some(RUN_4BIT_NARROW_FORM_BITS);
            }
            if (RUN_4BIT_MEDIUM_MIN..=RUN_4BIT_MEDIUM_MAX).contains(&length) {
                return Some(RUN_4BIT_MEDIUM_FORM_BITS);
            }
            if (RUN_4BIT_LONG_MIN..=RUN_4BIT_LONG_MAX).contains(&length) {
                return Some(RUN_4BIT_LONG_FORM_BITS);
            }
            None
        }
        PixelDepth::Eight => {
            if code == 0 {
                if (1..=RUN_8BIT_FLAT_MAX).contains(&length) {
                    return Some(RUN_8BIT_FLAT_FORM_BITS);
                }
                return None;
            }
            if length == 1 {
                return Some(CODE_8_BIT);
            }
            if (RUN_8BIT_COLOURED_MIN..=RUN_8BIT_COLOURED_MAX).contains(&length) {
                return Some(RUN_8BIT_COLOURED_FORM_BITS);
            }
            None
        }
    }
}

/// Emit one form for `length` pixels of `code` (Tables 22/24/26).
fn emit_form(out: &mut BitOut, depth: PixelDepth, code: u8, length: u32) -> bool {
    match depth {
        PixelDepth::Two => emit_2bit_form(out, code, length),
        PixelDepth::Four => emit_4bit_form(out, code, length),
        PixelDepth::Eight => emit_8bit_form(out, code, length),
    }
}

/// Encode one run (`code`, `length`) as the sequence of forms of minimum
/// total bits: the split of `length` into form lengths whose summed bit cost
/// is least.
fn emit_run(out: &mut BitOut, depth: PixelDepth, code: u8, length: u32) {
    let n = length as usize;
    let mut costs = alloc::vec![None; n + 1];
    let mut picks = alloc::vec![0u32; n + 1];
    costs[0] = Some(0usize);
    for total in 1..=n {
        let mut best: Option<usize> = None;
        let mut best_take = 0;
        for take in 1..=total as u32 {
            let Some(bits) = form_bits(depth, code, take) else {
                continue;
            };
            let Some(prev) = costs[total - take as usize] else {
                continue;
            };
            if best.is_none_or(|b| prev + bits < b) {
                best = Some(prev + bits);
                best_take = take;
            }
        }
        costs[total] = best;
        picks[total] = best_take;
    }
    let mut parts = Vec::new();
    let mut total = n;
    while total > 0 {
        let take = picks[total];
        parts.push(take);
        total -= take as usize;
    }
    for take in parts.into_iter().rev() {
        let emitted = emit_form(out, depth, code, take);
        debug_assert!(emitted && take > 0);
    }
}

/// Encode one line's runs as a pixel-code string (Tables 22/24/26) for
/// `depth`, ending with the `end_of_string_signal` and padded with zero stuff
/// bits to a byte boundary (Tables 20, 23, 25). The bytes are the payload
/// after a code-string sub-block's `data_type` byte.
///
/// A run's `pixel_code` must fit the depth (0..=3 for 2-bit, 0..=15 for
/// 4-bit, any byte for 8-bit); a run of length 0 is skipped, and a run longer
/// than one form carries is split into consecutive forms of the same code.
///
/// # Errors
/// [`Error::InvalidValue`] when a run's `pixel_code` does not fit `depth`.
pub fn encode_code_string(depth: PixelDepth, runs: &[PixelRun]) -> Result<Vec<u8>> {
    let max_code = match depth {
        PixelDepth::Two => 0b11,
        PixelDepth::Four => 0b1111,
        PixelDepth::Eight => u8::MAX,
    };
    for run in runs {
        if run.pixel_code > max_code {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "pixel_code",
                    u64::from(run.pixel_code),
                    "pixel code is wider than its pixel depth",
                ),
            ));
        }
    }
    let mut out = BitOut::new();
    for run in runs {
        emit_run(&mut out, depth, run.pixel_code, run.run_length);
    }
    match depth {
        PixelDepth::Two => {
            out.push(0, CODE_2_BIT);
            out.push(0, SWITCH_BIT);
            out.push(0, SWITCH_BIT);
            out.push(SWITCH_3_END_OR_SINGLE, SWITCH_3_BITS);
        }
        PixelDepth::Four => {
            out.push(0, CODE_4_BIT);
            out.push(0, SWITCH_BIT);
            out.push(0, RUN_4BIT_GAP_BITS);
        }
        PixelDepth::Eight => {
            out.push(0, CODE_8_BIT);
            out.push(0, SWITCH_BIT);
            out.push(0, RUN_8BIT_BITS);
        }
    }
    Ok(out.finish())
}

/// The `data_type` byte of a code string of `depth` (Table 21).
#[must_use]
pub const fn code_string_data_type(depth: PixelDepth) -> DataType {
    match depth {
        PixelDepth::Two => DataType::CodeString2Bit,
        PixelDepth::Four => DataType::CodeString4Bit,
        PixelDepth::Eight => DataType::CodeString8Bit,
    }
}

/// One field data block as bytes: any `map_tables` sub-blocks (`data_type`
/// byte + payload, Tables 20/21) first, then for each line a code-string
/// sub-block (`data_type` byte + [`encode_code_string`]) followed by the
/// `0xF0` end of object line code (Table 21).
///
/// The field carries no top/bottom length prefix and no `8_stuff_bits`
/// (Tables 17, 19): those belong to the object data segment around it (see
/// [`interlaced_payload`], which also computes the Table 19 stuffing).
///
/// # Errors
/// [`Error::InvalidValue`] when a run's `pixel_code` does not fit `depth`.
pub fn encode_field(
    depth: PixelDepth,
    lines: &[&[PixelRun]],
    map_tables: &[MapTable],
) -> Result<Vec<u8>> {
    let mut field = Vec::new();
    for table in map_tables {
        field.push(table.data_type().to_u8());
        field.extend_from_slice(&table.to_bytes());
    }
    let data_type = code_string_data_type(depth).to_u8();
    for line in lines {
        let codes = encode_code_string(depth, line)?;
        field.push(data_type);
        field.extend_from_slice(&codes);
        field.push(END_OF_LINE_CODE);
    }
    Ok(field)
}

/// The Table 19 `stuffing_length` for a pixel object whose two field data
/// block lengths sum to `field_bytes`: 1 when the sum is even (one
/// `8_stuff_bits` byte follows, coded `0x00`), 0 when odd, so `segment_length`
/// is always even.
#[must_use]
pub const fn recommended_stuffing_len(field_bytes: usize) -> usize {
    if field_bytes.is_multiple_of(2) { 1 } else { 0 }
}

/// Build the object data payload of an interlaced-pixels object (coding
/// method 0x00, Table 17) from its top- and bottom-field data blocks (each as
/// built by [`encode_field`]): `top_field_data_block_length`,
/// `bottom_field_data_block_length`, the top sub-block bytes, the bottom
/// sub-block bytes and the Table 19 `8_stuff_bits` (one `0x00` byte when the
/// two lengths sum to an even number, none when odd).
///
/// # Errors
/// [`Error::FieldOverflow`] when either field length exceeds its 16-bit
/// `top_field_data_block_length` / `bottom_field_data_block_length` (Table
/// 17).
pub fn interlaced_payload(top: &[u8], bottom: &[u8]) -> Result<Vec<u8>> {
    let top_len = broadcast_core::len::fit_u16(top.len(), "top_field_data_block_length")?;
    let bottom_len = broadcast_core::len::fit_u16(bottom.len(), "bottom_field_data_block_length")?;
    let field_bytes = top.len() + bottom.len();
    let stuffing = recommended_stuffing_len(field_bytes);
    let mut payload = Vec::with_capacity(INTERLACE_LEN_LEN + field_bytes + stuffing);
    payload.extend_from_slice(&top_len.to_be_bytes());
    payload.extend_from_slice(&bottom_len.to_be_bytes());
    payload.extend_from_slice(top);
    payload.extend_from_slice(bottom);
    if stuffing != 0 {
        payload.push(0);
    }
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::segments::object_data::{ObjectDataPayload, ObjectDataSegment, PixelDataSubBlock};
    use alloc::vec;
    use broadcast_core::{Parse, Serialize};

    fn decoded(depth: PixelDepth, bytes: &[u8]) -> Vec<PixelRun> {
        let block = PixelDataSubBlock::new(code_string_data_type(depth), bytes)
            .expect("encoded string is a valid sub-block");
        block.runs().expect("code string").collect()
    }

    #[test]
    fn every_single_run_round_trips() {
        let depths = [PixelDepth::Two, PixelDepth::Four, PixelDepth::Eight];
        let max_codes = [4u32, 16, 256];
        let max_lens = [284u32, 280, 127];
        for (depth, (max_code, max_len)) in
            depths.into_iter().zip(max_codes.into_iter().zip(max_lens))
        {
            for code in 0..max_code {
                let code = code as u8;
                for len in 1..=max_len {
                    let runs = [PixelRun {
                        pixel_code: code,
                        run_length: len,
                    }];
                    let bytes = encode_code_string(depth, &runs).expect("encodable");
                    let back = merge_runs(decoded(depth, &bytes));
                    assert_eq!(
                        back,
                        merge_runs(runs.to_vec()),
                        "{depth:?} code {code} len {len} bytes {bytes:02X?}"
                    );
                }
            }
        }
    }

    #[test]
    fn exact_single_run_lengths() {
        let run = |pixel_code: u8, run_length: u32| {
            [PixelRun {
                pixel_code,
                run_length,
            }]
        };
        let len = |depth, code, l| encode_code_string(depth, &run(code, l)).unwrap().len();
        // 2-bit: single pixel 1 = 2 + 6 end = 1 byte.
        assert_eq!(len(PixelDepth::Two, 1, 1), 1);
        // zero single 4 + 6 = 10 bits -> 2 bytes; pair 8 + 6 = 14 -> 2.
        assert_eq!(len(PixelDepth::Two, 0, 1), 2);
        assert_eq!(len(PixelDepth::Two, 0, 2), 2);
        // short 8 + 6 = 14 -> 2 bytes.
        assert_eq!(len(PixelDepth::Two, 1, 3), 2);
        assert_eq!(len(PixelDepth::Two, 1, 10), 2);
        // 11 = short(10) + single: 8 + 2 + 6 = 16 -> 2.
        assert_eq!(len(PixelDepth::Two, 1, 11), 2);
        // medium 12: 12 + 6 = 18 -> 3; 28 = medium(27) + single: 12 + 2 + 6 = 20 -> 3.
        assert_eq!(len(PixelDepth::Two, 1, 12), 3);
        assert_eq!(len(PixelDepth::Two, 1, 28), 3);
        // long 29: 16 + 6 = 22 -> 3; 284: 3; 285 needs a second form.
        assert_eq!(len(PixelDepth::Two, 1, 29), 3);
        assert_eq!(len(PixelDepth::Two, 1, 284), 3);
        assert_eq!(len(PixelDepth::Two, 1, 285), 3);

        // 4-bit single pixel 1: 4 + 8 = 12 -> 2 bytes.
        assert_eq!(len(PixelDepth::Four, 1, 1), 2);
        assert_eq!(len(PixelDepth::Four, 0, 1), 2);
        assert_eq!(len(PixelDepth::Four, 0, 2), 2);
        assert_eq!(len(PixelDepth::Four, 0, 3), 2);
        assert_eq!(len(PixelDepth::Four, 0, 9), 2);
        assert_eq!(len(PixelDepth::Four, 1, 4), 3);
        assert_eq!(len(PixelDepth::Four, 1, 7), 3);
        assert_eq!(len(PixelDepth::Four, 1, 9), 3);
        assert_eq!(len(PixelDepth::Four, 1, 24), 3);
        assert_eq!(len(PixelDepth::Four, 1, 25), 4);
        assert_eq!(len(PixelDepth::Four, 1, 280), 4);
        assert_eq!(len(PixelDepth::Four, 1, 5), 3);
        assert_eq!(len(PixelDepth::Four, 1, 8), 3);

        // 8-bit single pixel 1: 8 + 16 = 24 -> 3 bytes.
        assert_eq!(len(PixelDepth::Eight, 1, 1), 3);
        assert_eq!(len(PixelDepth::Eight, 0, 1), 4);
        assert_eq!(len(PixelDepth::Eight, 1, 3), 5);
        assert_eq!(len(PixelDepth::Eight, 1, 127), 5);
        assert_eq!(len(PixelDepth::Eight, 1, 2), 4);
        assert_eq!(len(PixelDepth::Eight, 255, 1), 3);
    }

    fn merge_runs(runs: Vec<PixelRun>) -> Vec<PixelRun> {
        let mut out: Vec<PixelRun> = Vec::new();
        for r in runs {
            if let Some(last) = out.last_mut()
                && last.pixel_code == r.pixel_code
            {
                last.run_length += r.run_length;
                continue;
            }
            out.push(r);
        }
        out
    }

    #[test]
    fn multi_run_lines_round_trip() {
        let run = |pixel_code, run_length| PixelRun {
            pixel_code,
            run_length,
        };
        let lines = [
            (
                PixelDepth::Two,
                vec![run(0, 1), run(1, 1), run(2, 2), run(3, 10), run(0, 28)],
            ),
            (PixelDepth::Two, vec![run(0, 284), run(3, 11)]),
            (
                PixelDepth::Four,
                vec![run(0, 1), run(1, 2), run(2, 8), run(15, 25), run(0, 100)],
            ),
            (PixelDepth::Four, vec![run(3, 280), run(0, 2)]),
            (
                PixelDepth::Eight,
                vec![
                    run(1, 2),
                    run(0, 127),
                    run(254, 3),
                    run(255, 1),
                    run(0, 300),
                ],
            ),
        ];
        for (depth, runs) in lines {
            let bytes = encode_code_string(depth, &runs).unwrap();
            let back = merge_runs(decoded(depth, &bytes));
            let expected = merge_runs(runs);
            assert_eq!(back, expected, "{depth:?}");
        }
    }

    #[test]
    fn out_of_depth_code_is_refused() {
        let run = [PixelRun {
            pixel_code: 4,
            run_length: 1,
        }];
        assert!(encode_code_string(PixelDepth::Two, &run).is_err());
        let run = [PixelRun {
            pixel_code: 16,
            run_length: 1,
        }];
        assert!(encode_code_string(PixelDepth::Four, &run).is_err());
    }

    #[test]
    fn field_builder_places_map_tables_and_end_of_line_codes() {
        let line = [PixelRun {
            pixel_code: 1,
            run_length: 1,
        }];
        let table = MapTable::from(crate::segments::map_table::MapTable2To4::default_table());
        let field = encode_field(PixelDepth::Four, &[&line, &line], &[table]).unwrap();
        let code = encode_code_string(PixelDepth::Four, &line).unwrap();
        assert_eq!(field.len(), 3 + 2 * (1 + code.len() + 1));
        assert_eq!(field[0], 0x20);
        assert_eq!(field[3], 0x11);
        assert_eq!(field[4 + code.len()], 0xF0);
        let payload = interlaced_payload(&field, &[]).unwrap();
        let total = crate::segments::object_data::FIXED_LEN + payload.len();
        let mut seg = Vec::with_capacity(crate::segments::object_data::HEADER_LEN + total);
        seg.extend_from_slice(&[0x0F, 0x13, 0x00, 0x01]);
        seg.extend_from_slice(&(total as u16).to_be_bytes());
        seg.extend_from_slice(&[0x00, 0x01, 0x00]);
        seg.extend_from_slice(&payload);
        let parsed = ObjectDataSegment::parse(&seg).expect("built segment parses");
        let ObjectDataPayload::InterlacedPixels(ip) = &parsed.payload else {
            panic!("expected interlaced pixels");
        };
        assert_eq!(ip.top_sub_blocks.len(), 5);
        assert_eq!(ip.top_sub_blocks[0].data_type(), DataType::MapTable2To4);
        assert_eq!(ip.top_sub_blocks[1].data_type(), DataType::CodeString4Bit);
        assert_eq!(ip.top_sub_blocks[2].data_type(), DataType::EndOfLine);
        assert_eq!(ip.top_sub_blocks[3].data_type(), DataType::CodeString4Bit);
        assert_eq!(ip.top_sub_blocks[4].data_type(), DataType::EndOfLine);
        assert!(ip.bottom_sub_blocks.is_empty());
        assert_eq!(parsed.try_to_bytes().unwrap(), seg);
    }

    #[test]
    fn stuffing_follows_table_19() {
        assert_eq!(recommended_stuffing_len(0), 1);
        assert_eq!(recommended_stuffing_len(1), 0);
        assert_eq!(recommended_stuffing_len(2), 1);
        let even = interlaced_payload(&[0xF0], &[0xF0]).unwrap();
        assert_eq!(even.len(), INTERLACE_LEN_LEN + 2 + 1);
        assert_eq!(even[INTERLACE_LEN_LEN + 2], 0x00);
        let odd = interlaced_payload(&[0xF0], &[]).unwrap();
        assert_eq!(odd.len(), INTERLACE_LEN_LEN + 1);
    }

    /// §7.2.5.2.2 Table 24: the narrow (`run_length_4-7`, switch_1=1,
    /// switch_2=0), medium (`run_length_9-24`, switch_3=10) and long
    /// (`run_length_25-280`, switch_3=11) forms each carry a full
    /// `4-bit_pixel-code` field, so code 0 is legal there: a code-0 run of 24
    /// pixels is one medium form and one of 280 pixels is one long form.
    #[test]
    fn four_bit_code_zero_is_legal_in_every_form_with_a_pixel_code_field() {
        // code 0, 24 pixels -> 0000 1 1 10 1111 0000, then end 0000 00 000:
        // bits 0000 1110 1111 0000 0000 0000 -> 0000 1110 1111 0000 0000 0000
        // = 0x0E, 0xF0, 0x00.
        let one = |pixel_code: u8, run_length: u32| PixelRun {
            pixel_code,
            run_length,
        };
        let medium = encode_code_string(PixelDepth::Four, &[one(0, 24)]).unwrap();
        assert_eq!(medium, [0x0E, 0xF0, 0x00]);
        assert_eq!(decoded(PixelDepth::Four, &medium), [one(0, 24)]);

        // code 0, 280 pixels -> 0000 1 1 11 11111111 0000, then end 0000 00 000:
        // 0000 1111 1111 1111 0000 0000 0000 -> 0000 1111 1111 1111 0000 0000 0000...
        let long = encode_code_string(PixelDepth::Four, &[one(0, 280)]).unwrap();
        assert_eq!(long, [0x0F, 0xFF, 0x00, 0x00]);
        assert_eq!(decoded(PixelDepth::Four, &long), [one(0, 280)]);
    }
}
