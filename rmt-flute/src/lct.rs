//! LCT — Layered Coding Transport header (RFC 5651 §5).
//!
//! Every packet of an LCT session carries a variable-size LCT header. The fixed
//! first 32 bits carry the version, the `C`/`PSI`/`S`/`O`/`H`/`A`/`B` flags,
//! `HDR_LEN`, and the Codepoint. After that come three variable-length fields
//! whose byte-sizes are driven **entirely** by the flags — this is the LCT
//! correctness point (RFC 5651 §5.1):
//!
//! - **CCI** (Congestion Control Information) = `32*(C+1)` bits → `4*(C+1)`
//!   bytes (4, 8, 12 or 16).
//! - **TSI** (Transport Session Identifier) = `32*S + 16*H` bits.
//! - **TOI** (Transport Object Identifier) = `32*O + 16*H` bits.
//!
//! The single `H` half-word flag feeds **both** the TSI and the TOI length
//! formulas independently (so the aggregate TSI+TOI length is always a whole
//! number of 32-bit words). After the variable fields, header extensions occupy
//! the space up to `HDR_LEN` words ([`crate::ext`]).

use alloc::vec::Vec;
use broadcast_core::ParsePrefix;
use broadcast_core::error::UnsupportedVersion;
use broadcast_core::len::{need_in, need_out};

use crate::error::{Error, Result};
use crate::ext::{self, HeaderExtension, WORD};
use crate::id::{Toi, Tsi};

/// LCT version number for RFC 5651.
pub const LCT_VERSION: u8 = 1;
/// Size in bytes of the fixed first word (V/C/PSI/S/O/H/Res/A/B + HDR_LEN + CP).
pub const FIXED_HEADER_LEN: usize = 4;

// First-word flag bits for the 16-bit packed field (RFC 5651 §5.1).
/// Bit mask for the `A` (Close Session) flag in the first header word.
const FLAG_A: u16 = 0x0002;
/// Bit mask for the `B` (Close Object) flag in the first header word.
const FLAG_B: u16 = 0x0001;
/// Position of the two `Res` bits (2..3) in the first header word.
const RES_SHIFT: u16 = 2;
/// Mask of the two `Res` bits once shifted down.
const RES_MASK: u16 = 0x03;

/// Byte length the `H` flag's half-word contributes to both TSI and TOI
/// (RFC 5651 §5.1).
const H_HALFWORD_LEN: usize = 2;
/// Bounds of the CCI word count (`C + 1`, RFC 5651 §5.1).
const CCI_WORDS_MIN: usize = 1;
const CCI_WORDS_MAX: usize = 4;
/// Bit widths of the first-word fields (RFC 5651 §5.1).
const VERSION_BITS: u32 = 4;
const PSI_BITS: u32 = 2;
const RES_BITS: u32 = 2;
const HDR_LEN_BITS: u32 = 8;
/// Bit shifts of the first-word fields, most significant first.
const VERSION_SHIFT: u32 = 12;
const C_FLAG_SHIFT: u32 = 10;
const PSI_SHIFT: u32 = 8;
const S_FLAG_SHIFT: u32 = 7;
const O_FLAG_SHIFT: u32 = 5;
const H_FLAG_SHIFT: u32 = 4;
/// Masks of the first-word fields.
const VERSION_MASK: u16 = 0x0F;
const C_FLAG_MASK: u16 = 0x03;
const PSI_MASK: u16 = 0x03;
const S_FLAG_MASK: u16 = 0x01;
const O_FLAG_MASK: u16 = 0x03;
const H_FLAG_MASK: u16 = 0x01;
/// Byte offsets of `HDR_LEN` and the Codepoint (RFC 5651 §5.1).
const HDR_LEN_OFFSET: usize = core::mem::size_of::<u16>();
const CODEPOINT_OFFSET: usize = HDR_LEN_OFFSET + 1;

/// A decoded LCT header (RFC 5651 §5.1).
///
/// The flag-driven field widths are reconstructed from the typed fields on
/// serialize: `C` from `cci.len()`, `S`/`O`/`H` from `tsi`/`toi`, and `HDR_LEN`
/// from the total. None of the wire length/flag bytes are stored raw.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct LctHeader<'a> {
    /// LCT version (`V`). RFC 5651 = [`LCT_VERSION`] (1).
    pub version: u8,
    /// Protocol-Specific Indication (`PSI`, 2 bits). Meaning is per instantiation.
    pub psi: u8,
    /// The two reserved `Res` bits (RFC 5651 §5.1), kept so a header with
    /// them set re-serializes byte-exact. Senders write 0.
    pub reserved: u8,
    /// Close Session flag (`A`).
    pub close_session: bool,
    /// Close Object flag (`B`).
    pub close_object: bool,
    /// Codepoint (`CP`, 8 bits) — opaque codec identifier.
    pub codepoint: u8,
    /// Congestion Control Information. Length is `4*(C+1)` bytes; `C` is derived
    /// as `cci.len()/4 − 1`, so it must be 4, 8, 12 or 16 bytes.
    pub cci: &'a [u8],
    /// Transport Session Identifier (`4*S + 2*H` bytes on the wire).
    pub tsi: Tsi,
    /// Transport Object Identifier (`4*O + 2*H` bytes on the wire).
    pub toi: Toi,
    /// Header-extension chain occupying the header space up to `HDR_LEN`.
    pub extensions: Vec<HeaderExtension<'a>>,
}

/// Decode `C`/`S`/`O`/`H` flags from the requested CCI/TSI/TOI byte lengths.
///
/// Returns `(c, s, o, h)`. The `H` half-word contributes 2 bytes to **both**
/// TSI and TOI, so the two lengths must agree on whether `H` is set.
fn flags_from_lengths(cci: usize, tsi: usize, toi: usize) -> Result<(u8, u8, u8, u8)> {
    // CCI: 4*(C+1) bytes → C in 0..=3.
    if cci == 0 || !cci.is_multiple_of(WORD) {
        return Err(Error::InvalidField(
            broadcast_core::error::InvalidField::new(
                "CCI",
                "CCI length must be a non-zero multiple of 4 bytes",
            ),
        ));
    }
    let words = cci / WORD;
    if !(CCI_WORDS_MIN..=CCI_WORDS_MAX).contains(&words) {
        return Err(Error::InvalidField(
            broadcast_core::error::InvalidField::new(
                "CCI",
                "CCI length must be 4, 8, 12 or 16 bytes (C in 0..=3)",
            ),
        ));
    }
    let c = (words - 1) as u8;

    // TSI = 4*S + 2*H bytes; TOI = 4*O + 2*H bytes. The half-word parity (odd
    // multiple of 2 bytes) determines H; it MUST match across TSI and TOI.
    let h_tsi = !tsi.is_multiple_of(WORD);
    let h_toi = !toi.is_multiple_of(WORD);
    if h_tsi != h_toi {
        return Err(Error::InvalidField(
            broadcast_core::error::InvalidField::new(
                "H",
                "TSI and TOI must agree on the shared half-word (H) bit",
            ),
        ));
    }
    if !tsi.is_multiple_of(H_HALFWORD_LEN) || !toi.is_multiple_of(H_HALFWORD_LEN) {
        return Err(Error::InvalidField(
            broadcast_core::error::InvalidField::new(
                "TSI/TOI",
                "TSI and TOI lengths must be a whole number of 16-bit half-words",
            ),
        ));
    }
    let h = u8::from(h_tsi);
    let s_bytes = tsi - (H_HALFWORD_LEN * h as usize);
    let o_bytes = toi - (H_HALFWORD_LEN * h as usize);
    let s = (s_bytes / WORD) as u8;
    let o = (o_bytes / WORD) as u8;
    if s > 1 {
        return Err(Error::InvalidField(
            broadcast_core::error::InvalidField::new(
                "S",
                "TSI 32-bit-word count (S) must be 0 or 1",
            ),
        ));
    }
    // `O` is a TWO-bit field (RFC 5651 §5.1), at bits 5..6 of the flags word
    // and masked `& 0x03` on serialize — exactly like `C` and `PSI`. The bound
    // was `> 7`, which is the only one of the three that contradicted both its
    // own field width and this struct's doc ("TOI ... 0, 2, 4, ..., 14", i.e.
    // 4*O + 2*H with O <= 3).
    //
    // The consequence was silent, not loud: a TOI of 16/20/24/28/30 bytes gave
    // o = 4..=7, passed the old check, and then serialized as `o & 0x03` — so
    // the wire declared a SHORTER TOI than the bytes actually written, and a
    // reparse read the surplus as a header-extension chain. That breaks the
    // workspace's byte-exact round-trip invariant, and it is reachable by a
    // well-behaved sender: wide TOIs are legitimate in FLUTE.
    if o > O_FLAG_MASK as u8 {
        return Err(Error::InvalidField(
            broadcast_core::error::InvalidField::new(
                "O",
                "TOI 32-bit-word count (O) must be 0..=3 (2-bit field)",
            ),
        ));
    }
    Ok((c, s, o, h))
}

impl<'a> LctHeader<'a> {
    /// CCI length in bytes = `4*(C+1)`.
    fn cci_len(c: u8) -> usize {
        WORD * (c as usize + 1)
    }
    /// TSI length in bytes = `4*S + 2*H`.
    fn tsi_len(s: u8, h: u8) -> usize {
        WORD * s as usize + H_HALFWORD_LEN * h as usize
    }
    /// TOI length in bytes = `4*O + 2*H`.
    fn toi_len(o: u8, h: u8) -> usize {
        WORD * o as usize + H_HALFWORD_LEN * h as usize
    }

    /// The `C` flag value (CCI words − 1), derived from the CCI length.
    pub fn c_flag(&self) -> u8 {
        (self.cci.len() / WORD).saturating_sub(1) as u8
    }
    /// The `H` half-word flag, derived from TSI/TOI parity.
    ///
    /// RFC 5651 §5.1: TSI and TOI **both** carry the half-word when `H` is set,
    /// so both must agree (the `flags_from_lengths` validator enforces this on
    /// serialize). A validly constructed header always has matching parity; we
    /// use `&&` to reflect the RFC constraint rather than the `||` that would
    /// mask a corrupted struct.
    pub fn h_flag(&self) -> u8 {
        u8::from(!self.tsi.len().is_multiple_of(WORD) && !self.toi.len().is_multiple_of(WORD))
    }
    /// The `S` flag (full 32-bit words in TSI).
    pub fn s_flag(&self) -> u8 {
        (self.tsi.len() / WORD) as u8
    }
    /// The `O` flag (full 32-bit words in TOI).
    pub fn o_flag(&self) -> u8 {
        (self.toi.len() / WORD) as u8
    }

    /// Total bytes of the fixed + CCI + TSI + TOI portion (no extensions).
    fn base_len(&self) -> usize {
        FIXED_HEADER_LEN + self.cci.len() + self.tsi.len() + self.toi.len()
    }

    /// Total serialized length in bytes (fixed + CCI/TSI/TOI + extensions).
    pub fn serialized_len(&self) -> usize {
        self.base_len() + ext::chain_len(&self.extensions)
    }

    /// `HDR_LEN` as it appears on the wire — total header length in 32-bit words.
    pub fn hdr_len(&self) -> usize {
        self.serialized_len() / WORD
    }

    /// Serialize the LCT header into `out`, recomputing the flag bits and
    /// `HDR_LEN` from the typed fields. Returns bytes written.
    pub fn serialize_into(&self, out: &mut [u8]) -> Result<usize> {
        let total = self.serialized_len();
        need_out(out, total, "LctHeader")?;
        broadcast_core::len::fit_bits(self.version as u64, VERSION_BITS, "version")?;
        if self.version != LCT_VERSION {
            return Err(Error::UnsupportedVersion(UnsupportedVersion::new(
                "LCT",
                u32::from(self.version),
            )));
        }
        broadcast_core::len::fit_bits(self.psi as u64, PSI_BITS, "PSI")?;
        broadcast_core::len::fit_bits(self.reserved as u64, RES_BITS, "Res")?;
        // Validate the flag-derived widths (also yields C/S/O/H).
        let (c, s, o, h) = flags_from_lengths(self.cci.len(), self.tsi.len(), self.toi.len())?;

        let words = total / WORD;
        if !total.is_multiple_of(WORD) {
            return Err(Error::InvalidField(
                broadcast_core::error::InvalidField::new(
                    "HDR_LEN",
                    "total LCT header length is not a multiple of 4 bytes",
                ),
            ));
        }
        broadcast_core::len::fit_bits(words as u64, HDR_LEN_BITS, "HDR_LEN")?;

        // Pack the first 16-bit word MSB-first:
        // V(4) C(2) PSI(2) S(1) O(2) H(1) Res(2) A(1) B(1).
        let mut w: u16 = 0;
        w |= (self.version as u16 & VERSION_MASK) << VERSION_SHIFT;
        w |= (c as u16 & C_FLAG_MASK) << C_FLAG_SHIFT;
        w |= (self.psi as u16 & PSI_MASK) << PSI_SHIFT;
        w |= (s as u16 & S_FLAG_MASK) << S_FLAG_SHIFT;
        w |= (o as u16 & O_FLAG_MASK) << O_FLAG_SHIFT;
        w |= (h as u16 & H_FLAG_MASK) << H_FLAG_SHIFT;
        w |= (self.reserved as u16 & RES_MASK) << RES_SHIFT;
        if self.close_session {
            w |= FLAG_A;
        }
        if self.close_object {
            w |= FLAG_B;
        }
        out[..HDR_LEN_OFFSET].copy_from_slice(&w.to_be_bytes());
        out[HDR_LEN_OFFSET] = words as u8;
        out[CODEPOINT_OFFSET] = self.codepoint;

        let mut off = FIXED_HEADER_LEN;
        out[off..off + self.cci.len()].copy_from_slice(self.cci);
        off += self.cci.len();
        off += self.tsi.serialize_into(&mut out[off..])?;
        off += self.toi.serialize_into(&mut out[off..])?;

        off += ext::serialize_chain(&self.extensions, &mut out[off..])?;
        Ok(off)
    }
}

impl<'a> ParsePrefix<'a> for LctHeader<'a> {
    type Error = Error;

    /// Parse an LCT header from the start of `data`. Reads `HDR_LEN` to find the
    /// end of the header (incl. extensions); trailing bytes (FEC Payload ID /
    /// payload) are left for the caller. Returns the header and bytes consumed.
    fn parse_prefix(data: &'a [u8]) -> Result<(Self, usize)> {
        need_in(data, FIXED_HEADER_LEN, "LCT fixed header")?;
        // First 16 bits: V(4) C(2) PSI(2) S(1) O(2) H(1) Res(2) A(1) B(1).
        let mut first = [0_u8; core::mem::size_of::<u16>()];
        first.copy_from_slice(&data[..HDR_LEN_OFFSET]);
        let w = u16::from_be_bytes(first);
        let version = (w >> VERSION_SHIFT) as u8 & VERSION_MASK as u8;
        if version != LCT_VERSION {
            return Err(Error::UnsupportedVersion(UnsupportedVersion::new(
                "LCT",
                u32::from(version),
            )));
        }
        let c = (w >> C_FLAG_SHIFT) as u8 & C_FLAG_MASK as u8;
        let psi = (w >> PSI_SHIFT) as u8 & PSI_MASK as u8;
        let s = (w >> S_FLAG_SHIFT) as u8 & S_FLAG_MASK as u8;
        let o = (w >> O_FLAG_SHIFT) as u8 & O_FLAG_MASK as u8;
        let h = (w >> H_FLAG_SHIFT) as u8 & H_FLAG_MASK as u8;
        let reserved = ((w >> RES_SHIFT) & RES_MASK) as u8;
        let close_session = (w & FLAG_A) != 0;
        let close_object = (w & FLAG_B) != 0;
        let hdr_len = data[HDR_LEN_OFFSET];
        let codepoint = data[CODEPOINT_OFFSET];

        let total = hdr_len as usize * WORD;
        if total < FIXED_HEADER_LEN {
            return Err(Error::InconsistentLength {
                length: hdr_len,
                reason: "HDR_LEN smaller than the fixed header word",
            });
        }
        need_in(data, total, "LCT header (per HDR_LEN)")?;

        let cci_len = Self::cci_len(c);
        let tsi_len = Self::tsi_len(s, h);
        let toi_len = Self::toi_len(o, h);
        let base = FIXED_HEADER_LEN + cci_len + tsi_len + toi_len;
        if base > total {
            return Err(Error::InconsistentLength {
                length: hdr_len,
                reason: "HDR_LEN too small for the flag-derived CCI/TSI/TOI fields",
            });
        }

        let mut off = FIXED_HEADER_LEN;
        let cci = &data[off..off + cci_len];
        off += cci_len;
        let tsi = Tsi::parse(&data[off..off + tsi_len], tsi_len)?;
        off += tsi_len;
        let toi = Toi::parse(&data[off..off + toi_len], toi_len)?;
        off += toi_len;

        let extensions = ext::parse_chain(&data[off..total])?;

        Ok((
            LctHeader {
                reserved,
                version,
                psi,
                close_session,
                close_object,
                codepoint,
                cci,
                tsi,
                toi,
                extensions,
            },
            total,
        ))
    }
}

impl broadcast_core::Serialize for LctHeader<'_> {
    type Error = crate::Error;

    fn serialized_len(&self) -> usize {
        LctHeader::serialized_len(self)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        LctHeader::serialize_into(self, buf)
    }
}

impl<'a> broadcast_core::Parse<'a> for LctHeader<'a> {
    type Error = crate::Error;

    fn parse(bytes: &'a [u8]) -> core::result::Result<Self, Self::Error> {
        Ok(LctHeader::parse_prefix(bytes)?.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    // Minimal header: C=0 (CCI 4 bytes), S=0, O=0, H=0 (no TSI/TOI), no ext.
    #[test]
    fn minimal_header_exact_wire_bytes() {
        let cci = [0x00u8, 0x00, 0x00, 0x01];
        let hdr = LctHeader {
            reserved: 0,
            version: LCT_VERSION,
            psi: 0,
            close_session: false,
            close_object: false,
            codepoint: 0x00,
            cci: &cci,
            tsi: Tsi::new(0, 0).unwrap(),
            toi: Toi::new(0, 0).unwrap(),
            extensions: vec![],
        };
        // HDR_LEN = (4 fixed + 4 cci) / 4 = 2.
        assert_eq!(hdr.hdr_len(), 2);
        let mut out = vec![0u8; hdr.serialized_len()];
        let n = hdr.serialize_into(&mut out).unwrap();
        assert_eq!(n, 8);
        // First word: V=1 (0x1000), all flags 0 → 0x1000. HDR_LEN=2, CP=0.
        assert_eq!(&out[0..4], &[0x10, 0x00, 0x02, 0x00]);
        assert_eq!(&out[4..8], &cci);
        let (re, used) = LctHeader::parse_prefix(&out).unwrap();
        assert_eq!(used, 8);
        assert_eq!(re, hdr);
    }

    // THE flag-dependent-size test: C=1 (CCI 8), S=1 + H=1 (TSI 6), O=1 + H=1
    // (TOI 6). All three widths differ from the minimal case.
    /// A TOI wider than the 2-bit `O` field can describe must be REJECTED,
    /// not silently truncated.
    ///
    /// `O` is 2 bits (RFC 5651 §5.1) and is masked `& 0x03` on serialize, but
    /// the bound was `o > 7`. A 16-byte TOI gives `o = 4`: it passed the check
    /// and then encoded as `O = 0`, so the wire declared a zero-length TOI
    /// while 16 TOI bytes were written. A reparse then read those bytes as a
    /// header-extension chain — a byte-exact round-trip failure produced by a
    /// perfectly well-behaved sender, since wide TOIs are legitimate in FLUTE.
    #[test]
    fn a_toi_too_wide_for_the_two_bit_o_field_is_rejected_not_truncated() {
        // The raw-byte shape accepted any length; the typed value refuses it.
        assert!(matches!(
            Toi::new(0, 16),
            Err(Error::InvalidField(broadcast_core::error::InvalidField {
                field: "TOI",
                ..
            }))
        ));

        // The flag-driven widths inside the describable range still round-trip.
        let cci = [0u8; 4];
        let hdr = LctHeader {
            reserved: 0,
            version: LCT_VERSION,
            psi: 0,
            close_session: false,
            close_object: false,
            codepoint: 0,
            cci: &cci,
            tsi: Tsi::new(0, 4).unwrap(),
            toi: Toi::new(0x0102_0304, 4).unwrap(),
            extensions: vec![],
        };
        assert_eq!(hdr.o_flag(), 1);
        let mut out = vec![0u8; hdr.serialized_len()];
        hdr.serialize_into(&mut out).unwrap();
        let (re, _) = LctHeader::parse_prefix(&out).unwrap();
        assert_eq!(re, hdr);
        assert_eq!(re.toi.len(), 4);
    }

    #[test]
    fn flag_dependent_widths_round_trip() {
        let cci = [0xAAu8, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x00, 0x11];
        // 4*1 + 2*1 = 6 bytes each.
        let tsi = Tsi::new(0x0000_0102_0304_0506, 6).unwrap();
        let toi = Toi::new(0x0000_1020_3040_5060, 6).unwrap();
        let hdr = LctHeader {
            reserved: 0,
            version: LCT_VERSION,
            psi: 0b10,
            close_session: true,
            close_object: false,
            codepoint: 0x42,
            cci: &cci,
            tsi,
            toi,
            extensions: vec![],
        };
        assert_eq!(hdr.c_flag(), 1);
        assert_eq!(hdr.s_flag(), 1);
        assert_eq!(hdr.o_flag(), 1);
        assert_eq!(hdr.h_flag(), 1);

        // base = 4 + 8 + 6 + 6 = 24 → HDR_LEN 6.
        assert_eq!(hdr.serialized_len(), 24);
        assert_eq!(hdr.hdr_len(), 6);

        let mut out = vec![0u8; hdr.serialized_len()];
        let n = hdr.serialize_into(&mut out).unwrap();
        assert_eq!(n, 24);

        // Verify the packed first word bit-for-bit.
        // V=1 (1<<12=0x1000), C=1 (1<<10=0x0400), PSI=10 (2<<8=0x0200),
        // S=1 (1<<7=0x0080), O=1 (1<<5=0x0020), H=1 (1<<4=0x0010), A=1 (0x0002).
        let expect = 0x1000 | 0x0400 | 0x0200 | 0x0080 | 0x0020 | 0x0010 | 0x0002;
        assert_eq!(u16::from_be_bytes([out[0], out[1]]), expect);
        assert_eq!(out[2], 6); // HDR_LEN
        assert_eq!(out[3], 0x42); // CP

        let (re, used) = LctHeader::parse_prefix(&out).unwrap();
        assert_eq!(used, 24);
        assert_eq!(re, hdr);
        // The reparse must recover the exact widths.
        assert_eq!(re.cci.len(), 8);
        assert_eq!(re.tsi.len(), 6);
        assert_eq!(re.toi.len(), 6);
        assert_eq!(re.tsi.value(), 0x0000_0102_0304_0506);
        assert_eq!(re.toi.value(), 0x0000_1020_3040_5060);
    }

    // H=0 vs H=1 must change BOTH TSI and TOI widths (the shared-half-word point).
    #[test]
    fn shared_h_bit_feeds_both_tsi_and_toi() {
        let cci = [0u8; 4];
        // H=1: TSI = 2 (S=0,H=1), TOI = 2 (O=0,H=1).
        let tsi = Tsi::new(0xABCD, 2).unwrap();
        let toi = Toi::new(0x1234, 2).unwrap();
        let hdr = LctHeader {
            reserved: 0,
            version: LCT_VERSION,
            psi: 0,
            close_session: false,
            close_object: false,
            codepoint: 0,
            cci: &cci,
            tsi,
            toi,
            extensions: vec![],
        };
        assert_eq!(hdr.h_flag(), 1);
        assert_eq!(hdr.s_flag(), 0);
        assert_eq!(hdr.o_flag(), 0);
        // base = 4 + 4 + 2 + 2 = 12 → 3 words.
        assert_eq!(hdr.hdr_len(), 3);
        let mut out = vec![0u8; hdr.serialized_len()];
        hdr.serialize_into(&mut out).unwrap();
        let (re, _) = LctHeader::parse_prefix(&out).unwrap();
        assert_eq!(re, hdr);
    }

    // Mutation bite: changing the codepoint changes the wire byte.
    #[test]
    fn mutating_codepoint_changes_wire() {
        let cci = [0u8; 4];
        let mk = |cp: u8| {
            let mut out = vec![0u8; 8];
            LctHeader {
                reserved: 0,
                version: LCT_VERSION,
                psi: 0,
                close_session: false,
                close_object: false,
                codepoint: cp,
                cci: &cci,
                tsi: Tsi::new(0, 0).unwrap(),
                toi: Toi::new(0, 0).unwrap(),
                extensions: vec![],
            }
            .serialize_into(&mut out)
            .unwrap();
            out
        };
        let a = mk(0x00);
        let b = mk(0x7F);
        assert_ne!(a, b);
        assert_eq!(a[3], 0x00);
        assert_eq!(b[3], 0x7F);
    }

    #[test]
    fn non_rfc5651_version_is_rejected_on_parse_and_serialize() {
        let cci = [0u8; 4];
        let mut out = vec![0u8; 8];
        out[0] = LCT_VERSION << 4;
        out[2] = 2;
        out[4..].copy_from_slice(&cci);
        assert!(LctHeader::parse_prefix(&out).is_ok());

        // Version 2: the V field is the top nibble of the first byte.
        out[0] = 2 << 4;
        assert!(matches!(
            LctHeader::parse_prefix(&out),
            Err(Error::UnsupportedVersion(UnsupportedVersion {
                found: 2,
                ..
            }))
        ));

        // Version 0.
        out[0] = 0;
        assert!(matches!(
            LctHeader::parse_prefix(&out),
            Err(Error::UnsupportedVersion(UnsupportedVersion {
                found: 0,
                ..
            }))
        ));

        let hdr = LctHeader {
            reserved: 0,
            version: 2,
            psi: 0,
            close_session: false,
            close_object: false,
            codepoint: 0,
            cci: &cci,
            tsi: Tsi::new(0, 0).unwrap(),
            toi: Toi::new(0, 0).unwrap(),
            extensions: vec![],
        };
        let mut out = vec![0u8; hdr.serialized_len()];
        assert!(matches!(
            hdr.serialize_into(&mut out),
            Err(Error::UnsupportedVersion(UnsupportedVersion {
                found: 2,
                ..
            }))
        ));
    }

    // Header WITH a 2-element extension chain round-trips and HDR_LEN grows.
    #[test]
    fn header_with_extension_chain() {
        let cci = [0u8; 4];
        let tsi = Tsi::new(5, 4).unwrap(); // S=1, H=0
        let nop = [0u8; 2]; // EXT_NOP HEL=1: HET+HEL+2 = 4
        let ext_content = [0xAAu8, 0xBB, 0xCC]; // fixed ext (HET 200)
        let exts = vec![
            HeaderExtension::new(0, &nop),
            HeaderExtension::new(200, &ext_content),
        ];
        let hdr = LctHeader {
            reserved: 0,
            version: LCT_VERSION,
            psi: 0,
            close_session: false,
            close_object: false,
            codepoint: 0,
            cci: &cci,
            tsi,
            toi: Toi::new(0, 0).unwrap(),
            extensions: exts,
        };
        // base = 4 + 4 + 4 + 0 = 12; ext = 4 + 4 = 8; total 20 → HDR_LEN 5.
        assert_eq!(hdr.serialized_len(), 20);
        assert_eq!(hdr.hdr_len(), 5);
        let mut out = vec![0u8; hdr.serialized_len()];
        hdr.serialize_into(&mut out).unwrap();
        let (re, used) = LctHeader::parse_prefix(&out).unwrap();
        assert_eq!(used, 20);
        assert_eq!(re, hdr);
        assert_eq!(re.extensions.len(), 2);
    }

    #[test]
    fn rejects_bad_cci_length() {
        let cci = [0u8; 3]; // not a multiple of 4
        let hdr = LctHeader {
            reserved: 0,
            version: LCT_VERSION,
            psi: 0,
            close_session: false,
            close_object: false,
            codepoint: 0,
            cci: &cci,
            tsi: Tsi::new(0, 0).unwrap(),
            toi: Toi::new(0, 0).unwrap(),
            extensions: vec![],
        };
        let mut out = vec![0u8; 32];
        assert!(matches!(
            hdr.serialize_into(&mut out),
            Err(Error::InvalidField(..))
        ));
    }

    #[test]
    fn rejects_mismatched_h() {
        // TSI has the half-word (odd 2-byte), TOI does not → H disagreement.
        let cci = [0u8; 4];
        // The old shape let a struct carry disagreeing TSI/TOI parities; the
        // typed fields still do, because the width is per value.
        let tsi = Tsi::new(0, 2).unwrap(); // H=1
        let toi = Toi::new(0, 4).unwrap(); // H=0
        let hdr = LctHeader {
            reserved: 0,
            version: LCT_VERSION,
            psi: 0,
            close_session: false,
            close_object: false,
            codepoint: 0,
            cci: &cci,
            tsi,
            toi,
            extensions: vec![],
        };
        let mut out = vec![0u8; 32];
        assert!(matches!(
            hdr.serialize_into(&mut out),
            Err(Error::InvalidField(broadcast_core::error::InvalidField {
                field: "H",
                ..
            }))
        ));
    }
}
