//! RBSP emulation-prevention byte (EPB) handling.
//!
//! One implementation of the H.264 §7.4.1 / H.265 §7.4.2
//! `emulation_prevention_three_byte` rule, shared by every caller in the
//! workspace:
//!
//! - **decode** (`unescape`): drop every `03` that follows a `00 00` pair,
//!   including a trailing `00 00 03` at the end of the NAL.
//! - **encode** (`escape`): insert `03` before any byte `<= 0x03` that follows
//!   a `00 00` pair, and append `03` after a trailing `00 00`.

use alloc::vec::Vec;

/// `emulation_prevention_three_byte` (H.264 §7.4.1).
pub const EMULATION_PREVENTION_BYTE: u8 = 0x03;
/// Zero bytes that must precede an emulation prevention byte.
pub const EMULATION_BYTE_RUN_LEN: usize = 2;

/// Unescape an EBSP NAL into RBSP: remove every `00 00 03` → `00 00`.
pub fn unescape(escaped: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(escaped.len());
    unescape_into(&mut out, escaped);
    out
}

/// [`unescape`] into `out`, which is cleared first and keeps its capacity.
pub fn unescape_into(out: &mut Vec<u8>, escaped: &[u8]) {
    out.clear();
    let n = escaped.len();
    out.reserve(n);
    let mut i = 0;
    while i < n {
        if i + EMULATION_BYTE_RUN_LEN < n
            && escaped[i] == 0
            && escaped[i + 1] == 0
            && escaped[i + EMULATION_BYTE_RUN_LEN] == EMULATION_PREVENTION_BYTE
        {
            out.push(0);
            out.push(0);
            i += EMULATION_BYTE_RUN_LEN + 1;
        } else {
            out.push(escaped[i]);
            i += 1;
        }
    }
}

/// How many bytes of `escaped` it takes to produce its first `rbsp_len`
/// unescaped bytes: every byte of the run, the emulation-prevention bytes
/// inside it included, and none that follows the last of those bytes. `None`
/// when `escaped` unescapes to fewer than `rbsp_len` bytes.
#[must_use]
pub fn escaped_len_of_rbsp_prefix(escaped: &[u8], rbsp_len: usize) -> Option<usize> {
    let n = escaped.len();
    let mut produced = 0usize;
    let mut i = 0usize;
    while produced < rbsp_len {
        if i >= n {
            return None;
        }
        let triple = i + EMULATION_BYTE_RUN_LEN < n
            && escaped[i] == 0
            && escaped[i + 1] == 0
            && escaped[i + EMULATION_BYTE_RUN_LEN] == EMULATION_PREVENTION_BYTE;
        if triple {
            produced += 1;
            i += 1;
            if produced < rbsp_len {
                produced += 1;
                i += 1;
                if produced < rbsp_len {
                    i += 1;
                }
            }
        } else {
            produced += 1;
            i += 1;
        }
    }
    Some(i)
}

/// Escape RBSP into EBSP: insert `03` before `00..=03` after `00 00`, and after
/// a trailing `00 00`.
pub fn escape(unescaped: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(unescaped.len());
    let mut zero_run = 0usize;
    for &b in unescaped {
        if zero_run >= EMULATION_BYTE_RUN_LEN && b <= EMULATION_PREVENTION_BYTE {
            out.push(EMULATION_PREVENTION_BYTE);
            zero_run = 0;
        }
        out.push(b);
        if b == 0 {
            zero_run += 1;
        } else {
            zero_run = 0;
        }
    }
    if zero_run >= EMULATION_BYTE_RUN_LEN {
        out.push(EMULATION_PREVENTION_BYTE);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::unescape;

    #[test]
    fn unescape_only_drops_a_three_byte_after_two_zero_bytes() {
        assert_eq!(
            unescape(&[0x00, 0x05, 0x03]).as_slice(),
            &[0x00, 0x05, 0x03]
        );
        assert_eq!(
            unescape(&[0x00, 0x00, 0x03, 0x01]).as_slice(),
            &[0x00, 0x00, 0x01]
        );
        assert_eq!(unescape(&[0x00, 0x00, 0x03]).as_slice(), &[0x00, 0x00]);
        assert_eq!(
            unescape(&[0x01, 0x00, 0x03]).as_slice(),
            &[0x01, 0x00, 0x03]
        );
    }
}
