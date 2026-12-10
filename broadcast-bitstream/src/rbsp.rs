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
    out.reserve(escaped.len());
    let mut copied = 0;
    let mut scan = 0;
    while let Some(relative) = memchr::memchr(EMULATION_PREVENTION_BYTE, &escaped[scan..]) {
        let at = scan + relative;
        scan = at + 1;
        if at < EMULATION_BYTE_RUN_LEN
            || at - EMULATION_BYTE_RUN_LEN < copied
            || escaped[at - 1] != 0
            || escaped[at - EMULATION_BYTE_RUN_LEN] != 0
        {
            continue;
        }
        let pair = at - EMULATION_BYTE_RUN_LEN;
        out.extend_from_slice(&escaped[copied..pair]);
        out.extend_from_slice(&[0, 0]);
        copied = at + 1;
    }
    out.extend_from_slice(&escaped[copied..]);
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
    let n = unescaped.len();
    let mut out = Vec::with_capacity(n);
    let mut copied = 0;
    let mut zero_run = 0usize;
    while let Some(relative) = memchr::memchr(0, &unescaped[copied..]) {
        let zero = copied + relative;
        out.extend_from_slice(&unescaped[copied..zero]);
        let mut end = zero;
        while end < n && unescaped[end] == 0 {
            end += 1;
        }
        let run = end - zero;
        for index in 0..run {
            if index >= EMULATION_BYTE_RUN_LEN && index % EMULATION_BYTE_RUN_LEN == 0 {
                out.push(EMULATION_PREVENTION_BYTE);
            }
            out.push(0);
        }
        zero_run = if run >= EMULATION_BYTE_RUN_LEN && run % EMULATION_BYTE_RUN_LEN == 0 {
            EMULATION_BYTE_RUN_LEN
        } else {
            EMULATION_BYTE_RUN_LEN - 1
        };
        if end == n {
            copied = end;
            break;
        }
        let next = unescaped[end];
        if zero_run >= EMULATION_BYTE_RUN_LEN && next <= EMULATION_PREVENTION_BYTE {
            out.push(EMULATION_PREVENTION_BYTE);
        }
        out.push(next);
        zero_run = 0;
        copied = end + 1;
    }
    out.extend_from_slice(&unescaped[copied..]);
    if zero_run >= EMULATION_BYTE_RUN_LEN {
        out.push(EMULATION_PREVENTION_BYTE);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{EMULATION_BYTE_RUN_LEN, EMULATION_PREVENTION_BYTE, escape, unescape};

    /// The byte-push scans these implementations replaced.
    fn unescape_oracle(escaped: &[u8]) -> alloc::vec::Vec<u8> {
        let mut out = alloc::vec::Vec::with_capacity(escaped.len());
        let mut i = 0;
        while i < escaped.len() {
            if i + EMULATION_BYTE_RUN_LEN < escaped.len()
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
        out
    }

    fn escape_oracle(unescaped: &[u8]) -> alloc::vec::Vec<u8> {
        let mut out = alloc::vec::Vec::with_capacity(unescaped.len());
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

    #[test]
    fn epb_scans_match_byte_push_oracles() {
        let cases: [&[u8]; 8] = [
            &[],
            &[0x00, 0x00, 0x03],
            &[0x00, 0x00, 0x03, 0x00, 0x00, 0x03],
            &[0x00, 0x00, 0x00, 0x03],
            &[0x00, 0x00, 0x00, 0x00, 0x01],
            &[0x01, 0x00, 0x00, 0x03, 0x03],
            &[0x00, 0x00, 0x03, 0x02, 0x00, 0x00, 0x03, 0x00],
            &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03],
        ];
        for data in cases {
            assert_eq!(unescape(data), unescape_oracle(data));
            assert_eq!(escape(data), escape_oracle(data));
        }
        let fixture = test_fixtures::read("ts/h264-aac.ts");
        let mut state = 0x2545F4914F6CDD1Du64;
        for iteration in 0..512usize {
            let mut data = if iteration == 0 {
                fixture.clone()
            } else {
                alloc::vec::Vec::new()
            };
            if iteration > 0 {
                let len = iteration * 13 % 4096;
                for _ in 0..len {
                    state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                    let byte = (state >> 33) as u8;
                    if byte < 0x10 {
                        data.push(0);
                    } else {
                        data.push(byte);
                    }
                }
            }
            assert_eq!(
                unescape(&data),
                unescape_oracle(&data),
                "unescape case {iteration}"
            );
            assert_eq!(
                escape(&data),
                escape_oracle(&data),
                "escape case {iteration}"
            );
            assert_eq!(
                unescape(&escape(&data)),
                data,
                "round trip case {iteration}"
            );
        }
    }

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
