//! VC-1 in ISO BMFF: the `vc-1` sample entry and its `dvc1` box.
//!
//! Source: `private/specs-verified/vc1/isobmff/smpte-rp2025-vc1-in-isobmff.md`
//! (SMPTE RP 2025-2007: section 6 VC1SampleEntry, section 7 VC1SpecificBox,
//! sections 8.1 to 8.4 VC1DecSpecStruc, VC1SequenceHeader_B,
//! VC1SequenceHeader_C and VC1AdvDecSpecStruc). The entry's layout is the
//! `VisualSampleEntry` of ISO/IEC 14496-12:2026 §12.1.3.
//!
//! Every reserved bit is carried as read. A profile other than Simple (0),
//! Main (4) or Advanced (12) has no defined structure; its bytes are kept
//! verbatim. `seqhdr_ephdr` holds VC-1 EBDUs and is carried as read.
//!
//! These boxes are written in the 32-bit size header form: a box read with a
//! 64-bit `largesize` header is written back 8 bytes shorter. Inside a sample
//! entry the reader's byte comparison keeps such a box opaque, so a rewrite
//! still reproduces it; only a direct `Parse`/`Serialize` caller sees the
//! shorter form.

use alloc::vec::Vec;

use broadcast_core::bits::{BitReader, BitWriter};
use broadcast_core::len::need_out;
use broadcast_core::wire::take;
use broadcast_core::{Parse, Serialize};

use crate::box_support::{OpaqueBox, put};
use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, box_len, parse_box, write_box_header};
use crate::codec_entry::{
    VisualCodecEntry, codec_entry_parse, entry_child_impls, read_field, write_field,
};
use crate::error::{Error, Result};

/// `vc-1`, the VC-1 sample entry.
pub const VC_1: [u8; BOX_TYPE_SIZE] = *b"vc-1";
/// `dvc1`, the VC-1 specific box.
pub const DVC1: [u8; BOX_TYPE_SIZE] = *b"dvc1";

/// `profile` for VC-1 Simple profile.
pub const PROFILE_SIMPLE: u8 = 0;
/// `profile` for VC-1 Main profile.
pub const PROFILE_MAIN: u8 = 4;
/// `profile` for VC-1 Advanced profile.
pub const PROFILE_ADVANCED: u8 = 12;

/// VC1DecSpecStruc's first byte: `profile(4) level(3) reserved(1)`.
const DEC_SPEC_WIDTHS: [u32; 3] = [4, 3, 1];
/// VC1SequenceHeader_C, 8.3, in field order.
const STRUCT_C_WIDTHS: [u32; 19] = [4, 3, 5, 1, 1, 1, 1, 1, 1, 2, 1, 1, 1, 1, 1, 3, 2, 1, 1];
/// VC1SequenceHeader_B, 8.2: `level(3) cbr(1) res1(4) hrd_buffer(24)`, then
/// `hrd_rate` and `framerate` as whole words.
const STRUCT_B_WIDTHS: [u32; 4] = [3, 1, 4, 24];
/// VC1AdvDecSpecStruc, 8.4, up to `framerate`.
const STRUCT_AP_WIDTHS: [u32; 9] = [3, 1, 6, 1, 1, 1, 1, 1, 1];
const STRUCT_C_LEN: usize = 4;
const STRUCT_B_PACKED_LEN: usize = 4;
const STRUCT_AP_PACKED_LEN: usize = 2;
/// VC1SequenceHeader_B: the packed word, `hrd_rate` and `framerate`.
const STRUCT_B_LEN: usize = STRUCT_B_PACKED_LEN + 2 * U32_LEN;
const U32_LEN: usize = core::mem::size_of::<u32>();

fn read_fields<const N: usize>(
    bytes: &[u8],
    widths: &[u32; N],
    what: &'static str,
) -> Result<[u8; N]> {
    let mut reader = BitReader::new(bytes);
    let mut out = [0u8; N];
    for (slot, &width) in out.iter_mut().zip(widths) {
        *slot = u8::try_from(read_field(&mut reader, width, what)?)
            .map_err(|_| Error::InvalidInput(what))?;
    }
    Ok(out)
}

fn write_fields<const N: usize>(
    buf: &mut [u8],
    values: &[u32; N],
    widths: &[u32; N],
    what: &'static str,
) -> Result<()> {
    let mut writer = BitWriter::new(buf);
    for (&value, &width) in values.iter().zip(widths) {
        write_field(&mut writer, value, width, what)?;
    }
    Ok(())
}

macro_rules! field_accessors {
    ($field:ident; $index:expr;) => {};
    ($field:ident; $index:expr; $name:ident $(, $rest:ident)*) => {
        #[doc = concat!("`", stringify!($name), "`.")]
        #[must_use]
        pub const fn $name(&self) -> u8 {
            self.$field[$index]
        }
        field_accessors!($field; $index + 1; $($rest),*);
    };
}

/// VC1SequenceHeader_C (8.3), Annex J's `STRUCT_SEQUENCE_HEADER_C`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Vc1SequenceHeaderC {
    fields: [u8; STRUCT_C_WIDTHS.len()],
}

impl Vc1SequenceHeaderC {
    /// A header from its nineteen fields in syntax order.
    #[must_use]
    pub const fn new(fields: [u8; STRUCT_C_WIDTHS.len()]) -> Self {
        Self { fields }
    }

    field_accessors!(fields; 0;
        profile, frmrtq_postproc, bitrtq_postproc, loopfilter,
        reserved1, multires, reserved2, fastuvmc, extended_mv,
        dquant, vstransform, reserved3, overlap, syncmarker,
        rangered, maxbframes, quantizer, finterpflag, reserved4
    );
}

/// VC1SequenceHeader_B (8.2), Annex J's `STRUCT_SEQUENCE_HEADER_B`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Vc1SequenceHeaderB {
    level: u8,
    cbr: u8,
    res1: u8,
    hrd_buffer: u32,
    hrd_rate: u32,
    framerate: u32,
}

impl Vc1SequenceHeaderB {
    /// A header with zero `res1`.
    #[must_use]
    pub const fn new(level: u8, cbr: bool, hrd_buffer: u32, hrd_rate: u32, framerate: u32) -> Self {
        Self {
            level,
            cbr: cbr as u8,
            res1: 0,
            hrd_buffer,
            hrd_rate,
            framerate,
        }
    }

    /// `level`.
    #[must_use]
    pub const fn level(&self) -> u8 {
        self.level
    }

    /// `cbr`.
    #[must_use]
    pub const fn cbr(&self) -> bool {
        self.cbr != 0
    }

    /// `res1`.
    #[must_use]
    pub const fn res1(&self) -> u8 {
        self.res1
    }

    /// `hrd_buffer`, in milliseconds (24 bits).
    #[must_use]
    pub const fn hrd_buffer(&self) -> u32 {
        self.hrd_buffer
    }

    /// `hrd_rate`, in bits per second.
    #[must_use]
    pub const fn hrd_rate(&self) -> u32 {
        self.hrd_rate
    }

    /// `framerate`; `0xFFFFFFFF` when unknown.
    #[must_use]
    pub const fn framerate(&self) -> u32 {
        self.framerate
    }
}

/// VC1AdvDecSpecStruc (8.4).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Vc1AdvDecSpecStruc {
    flags: [u8; STRUCT_AP_WIDTHS.len()],
    framerate: u32,
    seqhdr_ephdr: Vec<u8>,
}

impl Vc1AdvDecSpecStruc {
    /// A structure from its nine leading fields in syntax order, `framerate`
    /// and the sequence and entry-point header EBDUs.
    #[must_use]
    pub fn new(flags: [u8; STRUCT_AP_WIDTHS.len()], framerate: u32, seqhdr_ephdr: Vec<u8>) -> Self {
        Self {
            flags,
            framerate,
            seqhdr_ephdr,
        }
    }

    field_accessors!(flags; 0;
        level, cbr, reserved1, no_interlace, no_multiple_seq,
        no_multiple_entry, no_slice_code, no_bframe, reserved2
    );

    /// `framerate`; `0xFFFFFFFF` when unknown.
    #[must_use]
    pub const fn framerate(&self) -> u32 {
        self.framerate
    }

    /// `seqhdr_ephdr`: the Sequence header EBDU, Entry-point header EBDU and
    /// any user data EBDUs.
    #[must_use]
    pub fn seqhdr_ephdr(&self) -> &[u8] {
        &self.seqhdr_ephdr
    }
}

/// The profile-dependent part of VC1DecSpecStruc.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Vc1DecoderConfig {
    /// Simple or Main profile: `struct_C`, `struct_B` and any bytes after them.
    SimpleMain {
        /// `struct_C`.
        struct_c: Vc1SequenceHeaderC,
        /// `struct_B`.
        struct_b: Vc1SequenceHeaderB,
        /// Bytes after `struct_B`, kept as read.
        trailing: Vec<u8>,
    },
    /// Advanced profile: `struct_AP`.
    Advanced(Vc1AdvDecSpecStruc),
    /// A reserved profile: the bytes after the first byte, kept as read.
    Reserved(Vec<u8>),
}

impl Vc1DecoderConfig {
    /// The structure's kind.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::SimpleMain { .. } => "VC1SequenceHeader_C + VC1SequenceHeader_B",
            Self::Advanced(_) => "VC1AdvDecSpecStruc",
            Self::Reserved(_) => "reserved",
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::SimpleMain { trailing, .. } => STRUCT_C_LEN + STRUCT_B_LEN + trailing.len(),
            Self::Advanced(ap) => STRUCT_AP_PACKED_LEN + U32_LEN + ap.seqhdr_ephdr.len(),
            Self::Reserved(bytes) => bytes.len(),
        }
    }
}

broadcast_core::impl_spec_display!(Vc1DecoderConfig);

/// `dvc1`, the VC1SpecificBox holding VC1DecSpecStruc.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Vc1SpecificBox {
    profile: u8,
    level: u8,
    reserved: u8,
    config: Vc1DecoderConfig,
}

impl Vc1SpecificBox {
    /// A box for `profile` and `level` with zero reserved bit.
    #[must_use]
    pub const fn new(profile: u8, level: u8, config: Vc1DecoderConfig) -> Self {
        Self {
            profile,
            level,
            reserved: 0,
            config,
        }
    }

    /// `profile`: 0 Simple, 4 Main, 12 Advanced.
    #[must_use]
    pub const fn profile(&self) -> u8 {
        self.profile
    }

    /// `level`.
    #[must_use]
    pub const fn level(&self) -> u8 {
        self.level
    }

    /// The reserved bit after `level`.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// The profile-dependent structure.
    #[must_use]
    pub const fn config(&self) -> &Vc1DecoderConfig {
        &self.config
    }
}

impl<'a> Parse<'a> for Vc1SpecificBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "dvc1";
        let item = parse_box(bytes)?.0;
        if item.four_cc() != DVC1 {
            return Err(Error::UnexpectedBox { expected: what });
        }
        let body = item.body;
        let mut c = 0usize;
        let [profile, level, reserved] =
            read_fields(take(body, &mut c, 1, what)?, &DEC_SPEC_WIDTHS, what)?;
        let config = match profile {
            PROFILE_SIMPLE | PROFILE_MAIN => {
                let struct_c = Vc1SequenceHeaderC::new(read_fields(
                    take(body, &mut c, STRUCT_C_LEN, what)?,
                    &STRUCT_C_WIDTHS,
                    what,
                )?);
                let mut reader = BitReader::new(take(body, &mut c, STRUCT_B_PACKED_LEN, what)?);
                let mut b = [0u32; STRUCT_B_WIDTHS.len()];
                for (slot, &width) in b.iter_mut().zip(&STRUCT_B_WIDTHS) {
                    *slot = read_field(&mut reader, width, what)?;
                }
                let [level_b, cbr, res1, hrd_buffer] = b;
                let mut word =
                    || -> Result<u32> { Ok(broadcast_core::wire::read_u32(body, &mut c, what)?) };
                let struct_b = Vc1SequenceHeaderB {
                    level: narrow(level_b)?,
                    cbr: narrow(cbr)?,
                    res1: narrow(res1)?,
                    hrd_buffer,
                    hrd_rate: word()?,
                    framerate: word()?,
                };
                Vc1DecoderConfig::SimpleMain {
                    struct_c,
                    struct_b,
                    trailing: body[c..].to_vec(),
                }
            }
            PROFILE_ADVANCED => {
                let flags = read_fields(
                    take(body, &mut c, STRUCT_AP_PACKED_LEN, what)?,
                    &STRUCT_AP_WIDTHS,
                    what,
                )?;
                let framerate = broadcast_core::wire::read_u32(body, &mut c, what)?;
                Vc1DecoderConfig::Advanced(Vc1AdvDecSpecStruc {
                    flags,
                    framerate,
                    seqhdr_ephdr: body[c..].to_vec(),
                })
            }
            _ => Vc1DecoderConfig::Reserved(body[c..].to_vec()),
        };
        Ok(Self {
            profile,
            level,
            reserved,
            config,
        })
    }
}

fn narrow(value: u32) -> Result<u8> {
    u8::try_from(value).map_err(|_| Error::InvalidInput("dvc1 field"))
}

impl Serialize for Vc1SpecificBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + 1 + self.config.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let what = "dvc1";
        let profile_fits = match &self.config {
            Vc1DecoderConfig::SimpleMain { .. } => {
                matches!(self.profile, PROFILE_SIMPLE | PROFILE_MAIN)
            }
            Vc1DecoderConfig::Advanced(_) => self.profile == PROFILE_ADVANCED,
            Vc1DecoderConfig::Reserved(_) => !matches!(
                self.profile,
                PROFILE_SIMPLE | PROFILE_MAIN | PROFILE_ADVANCED
            ),
        };
        if !profile_fits {
            return Err(Error::InvalidInput(
                "dvc1 profile disagrees with its structure",
            ));
        }
        let need = self.serialized_len();
        need_out(buf, need)?;
        let mut c = write_box_header(buf, &DVC1, need)?;
        let mut first = [0u8; 1];
        write_fields(
            &mut first,
            &[
                u32::from(self.profile),
                u32::from(self.level),
                u32::from(self.reserved),
            ],
            &DEC_SPEC_WIDTHS,
            what,
        )?;
        put(buf, &mut c, &first);
        match &self.config {
            Vc1DecoderConfig::SimpleMain {
                struct_c,
                struct_b,
                trailing,
            } => {
                let mut packed = [0u8; STRUCT_C_LEN];
                write_fields(
                    &mut packed,
                    &struct_c.fields.map(u32::from),
                    &STRUCT_C_WIDTHS,
                    what,
                )?;
                put(buf, &mut c, &packed);
                let mut packed = [0u8; STRUCT_B_PACKED_LEN];
                write_fields(
                    &mut packed,
                    &[
                        u32::from(struct_b.level),
                        u32::from(struct_b.cbr),
                        u32::from(struct_b.res1),
                        struct_b.hrd_buffer,
                    ],
                    &STRUCT_B_WIDTHS,
                    what,
                )?;
                put(buf, &mut c, &packed);
                put(buf, &mut c, &struct_b.hrd_rate.to_be_bytes());
                put(buf, &mut c, &struct_b.framerate.to_be_bytes());
                put(buf, &mut c, trailing);
            }
            Vc1DecoderConfig::Advanced(ap) => {
                let mut packed = [0u8; STRUCT_AP_PACKED_LEN];
                write_fields(
                    &mut packed,
                    &ap.flags.map(u32::from),
                    &STRUCT_AP_WIDTHS,
                    what,
                )?;
                put(buf, &mut c, &packed);
                put(buf, &mut c, &ap.framerate.to_be_bytes());
                put(buf, &mut c, &ap.seqhdr_ephdr);
            }
            Vc1DecoderConfig::Reserved(bytes) => put(buf, &mut c, bytes),
        }
        Ok(c)
    }
}

/// One child of a `vc-1` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Vc1Child {
    /// `dvc1`.
    Specific(Vc1SpecificBox),
    /// Any other child, kept as read.
    Other(OpaqueBox),
}

entry_child_impls!(Vc1Child {
    Specific(Vc1SpecificBox) = DVC1, "dvc1";
});
broadcast_core::impl_spec_display!(Vc1Child);

/// The `vc-1` sample entry.
pub type Vc1SampleEntry = VisualCodecEntry<Vc1Child>;

codec_entry_parse!(VisualCodecEntry, Vc1Child, [VC_1], "vc-1");

impl VisualCodecEntry<Vc1Child> {
    /// The `dvc1` child.
    #[must_use]
    pub fn specific(&self) -> Option<&Vc1SpecificBox> {
        self.children().iter().find_map(|c| match c {
            Vc1Child::Specific(b) => Some(b),
            Vc1Child::Other(_) => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_main_profile_box_keeps_its_reserved_bits() {
        let struct_c =
            Vc1SequenceHeaderC::new([4, 7, 31, 1, 0, 0, 1, 1, 1, 2, 1, 0, 1, 1, 0, 2, 1, 0, 1]);
        let dvc1 = Vc1SpecificBox::new(
            PROFILE_MAIN,
            2,
            Vc1DecoderConfig::SimpleMain {
                struct_c,
                struct_b: Vc1SequenceHeaderB::new(2, true, 1000, 2_000_000, 25),
                trailing: Vec::new(),
            },
        );
        let bytes = dvc1.try_to_bytes().unwrap();
        assert_eq!(bytes.len(), 8 + 17);
        assert_eq!(bytes[8], 0x44);
        let parsed = Vc1SpecificBox::parse(&bytes).unwrap();
        assert_eq!(parsed, dvc1);
        let Vc1DecoderConfig::SimpleMain {
            struct_c, struct_b, ..
        } = parsed.config()
        else {
            panic!("simple/main");
        };
        assert_eq!(struct_c.reserved2(), 1);
        assert_eq!(struct_c.maxbframes(), 2);
        assert_eq!(struct_b.hrd_buffer(), 1000);
    }

    #[test]
    fn an_advanced_profile_box_keeps_its_headers() {
        let dvc1 = Vc1SpecificBox::new(
            PROFILE_ADVANCED,
            3,
            Vc1DecoderConfig::Advanced(Vc1AdvDecSpecStruc::new(
                [3, 0, 0, 1, 1, 0, 1, 1, 0],
                u32::MAX,
                alloc::vec![0, 0, 1, 0x0F, 0xAA],
            )),
        );
        let bytes = dvc1.try_to_bytes().unwrap();
        let parsed = Vc1SpecificBox::parse(&bytes).unwrap();
        assert_eq!(parsed, dvc1);
        let Vc1DecoderConfig::Advanced(ap) = parsed.config() else {
            panic!("advanced");
        };
        assert_eq!(ap.no_multiple_seq(), 1);
        assert_eq!(ap.seqhdr_ephdr(), &[0, 0, 1, 0x0F, 0xAA]);
    }
}
