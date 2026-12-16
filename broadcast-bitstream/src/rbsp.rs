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
    unescape_parts(escaped, |part| out.extend_from_slice(part));
}

/// Unescape into a fixed-size prefix buffer, returning its filled length or
/// `None` when the unescaped bytes do not fit. `out` may be longer than the
/// result; only the returned prefix holds RBSP bytes.
#[must_use]
pub(crate) fn unescape_into_slice(out: &mut [u8], escaped: &[u8]) -> Option<usize> {
    let mut written = 0;
    let produced = unescape_parts(escaped, |part| {
        if written + part.len() <= out.len() {
            out[written..written + part.len()].copy_from_slice(part);
            written += part.len();
        }
    });
    (produced <= out.len()).then_some(written)
}

fn unescape_parts(escaped: &[u8], mut emit: impl FnMut(&[u8])) -> usize {
    let mut copied = 0;
    let mut produced = 0;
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
        emit(&escaped[copied..pair]);
        produced += pair - copied;
        emit(&[0, 0]);
        produced += EMULATION_BYTE_RUN_LEN;
        copied = at + 1;
    }
    emit(&escaped[copied..]);
    produced + escaped.len() - copied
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
    use super::{escape, unescape};

    #[test]
    fn epb_vectors_follow_h264_7_4_1() {
        let cases: [(&[u8], &[u8]); 10] = [
            (&[], &[]),
            (&[0x00, 0x00], &[0x00, 0x00, 0x03]),
            (
                &[0x00, 0x00, 0x00, 0x00],
                &[0x00, 0x00, 0x03, 0x00, 0x00, 0x03],
            ),
            (&[0x00, 0x00, 0x01], &[0x00, 0x00, 0x03, 0x01]),
            (&[0x00, 0x00, 0x03], &[0x00, 0x00, 0x03, 0x03]),
            (&[0x01, 0x00, 0x00], &[0x01, 0x00, 0x00, 0x03]),
            (
                &[0x00, 0x00, 0x02, 0x00, 0x00, 0x00],
                &[0x00, 0x00, 0x03, 0x02, 0x00, 0x00, 0x03, 0x00],
            ),
            (&[0x00, 0x05, 0x03], &[0x00, 0x05, 0x03]),
            (&[0x00; 5], &[0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00]),
            (
                &[0x00; 6],
                &[0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03],
            ),
        ];
        for (rbsp, escaped) in cases {
            assert_eq!(unescape(escaped).as_slice(), rbsp, "{escaped:02X?}");
            assert_eq!(escape(rbsp).as_slice(), escaped, "{rbsp:02X?}");
        }
    }

    #[test]
    fn escaping_zero_dense_input_never_leaves_a_forbidden_sequence() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for len in 0..512usize {
            let rbsp: alloc::vec::Vec<u8> = (0..len)
                .map(|_| {
                    if next() % 4 == 0 {
                        0
                    } else {
                        (next() & 3) as u8
                    }
                })
                .collect();
            let escaped = escape(&rbsp);
            assert!(
                !escaped
                    .windows(3)
                    .any(|w| w[0] == 0 && w[1] == 0 && w[2] <= 0x02),
                "len {len}: escaped output has a start-code-like sequence"
            );
            assert!(!escaped.ends_with(&[0, 0]), "len {len}: trailing zero pair");
            assert_eq!(unescape(&escaped), rbsp, "len {len}: round trip");
        }
    }

    #[test]
    fn epb_escape_and_unescape_invert_each_other_on_real_nal_units() {
        let bytes = test_fixtures::read("ts/h264-aac.ts");
        let packet_len = 188usize;
        let mut visited = 0;
        for packet in bytes.chunks_exact(packet_len) {
            if packet[0] != 0x47 || packet[1] & 0x40 != 0 {
                continue;
            }
            let payload = &packet[4..];
            for nal in crate::annexb::iter_annexb_nals(payload) {
                let rbsp = unescape(nal);
                assert_eq!(unescape(&escape(&rbsp)), rbsp, "NAL round trip");
                visited += 1;
            }
        }
        assert!(visited > 0, "the fixture carries Annex B NAL units");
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
