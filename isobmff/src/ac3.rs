//! AC-3 and Enhanced AC-3 decoder configuration boxes in ISOBMFF —
//! ETSI TS 102 366 Annex F.
//!
//! | Box | FourCC | Spec | Description |
//! |-----|--------|------|-------------|
//! | [`Ac3SpecificBox`] | `dac3` | §F.4 | AC-3 decoder config |
//! | [`Ec3SpecificBox`] | `dec3` | §F.6 | E-AC-3 decoder config |
//!
//! The syncframe BSI parsers, frame splitters and the `dac3`/`dec3`
//! constructors live in `broadcast_bitstream::ac3_syncframe`.

use crate::error::{Error, Result};
use alloc::vec::Vec;
use broadcast_core::bits::{BitReader, BitWriter};
use broadcast_core::error::InvalidValue;
use broadcast_core::len::{need_in, need_out};
use broadcast_core::reserved::ReservedZero;
use broadcast_core::{Parse, Serialize};

/// Width of the `fscod` field.
const FSCOD_BITS: usize = 2;
/// Width of the `bsid` field.
const BSID_BITS: usize = 5;
/// Width of the `bsmod` field.
const BSMOD_BITS: usize = 3;
/// Width of the `acmod` field.
const ACMOD_BITS: usize = 3;

/// Serialized length of the `dac3` box body.
const DAC3_BODY_LEN: usize = 3;
/// Width of `bit_rate_code`.
const BIT_RATE_CODE_BITS: usize = 5;
/// Width of the `dac3` reserved field.
const DAC3_RESERVED_BITS: usize = 5;
const DAC3_RESERVED_WIDTH: u32 = DAC3_RESERVED_BITS as u32;
/// Width of `num_ind_sub`.
const NUM_IND_SUB_BITS: usize = 3;
/// Width of `data_rate`.
const DATA_RATE_BITS: usize = 13;
/// Serialized length of an `Ec3Substream` without `chan_loc`.
const EC3_SUBSTREAM_LEN: usize = 3;
/// Serialized length of an `Ec3Substream` carrying `chan_loc`.
const EC3_SUBSTREAM_LEN_CHAN_LOC: usize = 4;
/// Byte length of the fixed `dec3` header.
const DEC3_HEADER_LEN: usize = 2;
/// Width of an `Ec3Substream` reserved field.
const EC3_SUBSTREAM_RESERVED_BITS: usize = 3;
const EC3_SUBSTREAM_RESERVED_WIDTH: u32 = EC3_SUBSTREAM_RESERVED_BITS as u32;
/// Width of `num_dep_sub`.
const NUM_DEP_SUB_BITS: usize = 4;
/// Width of `chan_loc`.
const CHAN_LOC_BITS: usize = 9;
/// Number of full-bandwidth channels a coded `acmod` value describes
/// (ETSI TS 102 366 Table 4.5).
pub fn acmod_channels(acmod: u8) -> u8 {
    match acmod {
        0 => 2, // 1+1 (dual mono) → 2 channels
        1 => 1, // 1/0 (mono)
        2 => 2, // 2/0
        3 => 3, // 3/0
        4 => 3, // 2/1
        5 => 4, // 3/1
        6 => 4, // 2/2
        // 3/2 (5.1)
        _ => 5,
    }
}

/// Read `n` bits MSB-first from `data` at `*bit_pos`, advancing it.
fn read_bits(data: &[u8], bit_pos: &mut usize, n: usize, what: &'static str) -> Result<u64> {
    let n_u32 = u32::try_from(n)
        .map_err(|_| Error::InvalidValue(InvalidValue::new(what, n as u64, "bit count > 64")))?;
    let mut reader = BitReader::starting_at(data, *bit_pos).map_err(|e| e.into_error::<Error>())?;
    let value = reader
        .read_bits(n_u32, "value")
        .map_err(|e| e.into_error::<Error>())?;
    *bit_pos += n;
    Ok(value)
}

/// Write the low `n` bits of `value` through the shared writer, refusing a value
/// that does not fit the field.
fn put_bits(w: &mut BitWriter<'_>, n: usize, value: u64, what: &'static str) -> Result<()> {
    let width = u32::try_from(n).map_err(|_| Error::InvalidInput(what))?;
    w.write_field::<Error>(value, width, what)
}

// ---------------------------------------------------------------------------
// AC3SpecificBox (dac3) — §F.4
// ---------------------------------------------------------------------------

/// AC3SpecificBox (`dac3`) — ETSI TS 102 366 §F.4.
///
/// Wire format (3 bytes after box header):
/// `fscod(2) | bsid(5) | bsmod(3) | acmod(3) | lfeon(1) | bit_rate_code(5) | reserved(5)`
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Ac3SpecificBox {
    /// The AC-3 sample-rate code (ETSI TS 102 366 Table F.1): 0 is 48 kHz, 1 is 44.1 kHz, 2 is 32 kHz.
    pub fscod: u8,
    /// The AC-3 bitstream identification code; 8 identifies AC-3, 16 identifies E-AC-3.
    pub bsid: u8,
    /// The bitstream mode describing the programme content and channel usage.
    pub bsmod: u8,
    /// The audio coding mode describing the channel configuration.
    pub acmod: u8,
    /// Whether the low-frequency effects channel is present.
    pub lfeon: bool,
    /// The index into the AC-3 bit-rate table (ETSI TS 102 366 Table F.2).
    pub bit_rate_code: u8,
    /// The 5 reserved bits at the end of the body, carried as read.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved: ReservedZero<DAC3_RESERVED_WIDTH>,
    /// Bytes after the 3-byte body, kept so a rewrite is byte-identical.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub trailing: Vec<u8>,
}

impl Ac3SpecificBox {
    /// Returns `"ac-3"` per RFC 6381 §3.3.
    pub fn rfc6381(&self) -> &'static str {
        "ac-3"
    }

    /// Number of full-bandwidth channels.
    pub fn channel_count(&self) -> u8 {
        acmod_channels(self.acmod)
    }

    /// Channel count including the LFE channel: [`Self::channel_count`] plus
    /// one when `lfeon` is set (a 3/2 + LFE "5.1" stream is 6).
    pub fn channels_with_lfe(&self) -> u8 {
        self.channel_count() + u8::from(self.lfeon)
    }

    /// Nominal bit rate in kbit/s from `bit_rate_code` — ETSI TS 102 366
    /// Table F.4.1. `None` for a code beyond the table (reserved).
    pub fn nominal_bitrate_kbps(&self) -> Option<u32> {
        AC3_BIT_RATE_KBPS
            .get(self.bit_rate_code as usize)
            .copied()
            .map(u32::from)
    }
}

/// `bit_rate_code` → nominal bit rate in kbit/s — ETSI TS 102 366 Table F.4.1
/// (`private/specs-verified/mpeg/transmux/codec/ac3-eac3-mp4.md`).
const AC3_BIT_RATE_KBPS: [u16; 19] = [
    32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 448, 512, 576, 640,
];

impl<'a> Parse<'a> for Ac3SpecificBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        // Box body is 3 bytes
        need_in(bytes, DAC3_BODY_LEN, "dac3 body")?;
        let mut bit_pos = 0usize;
        let fscod = read_bits(bytes, &mut bit_pos, FSCOD_BITS, "fscod")? as u8;
        let bsid = read_bits(bytes, &mut bit_pos, BSID_BITS, "bsid")? as u8;
        let bsmod = read_bits(bytes, &mut bit_pos, BSMOD_BITS, "bsmod")? as u8;
        let acmod = read_bits(bytes, &mut bit_pos, ACMOD_BITS, "acmod")? as u8;
        let lfeon = read_bits(bytes, &mut bit_pos, 1, "lfeon")? != 0;
        let bit_rate_code =
            read_bits(bytes, &mut bit_pos, BIT_RATE_CODE_BITS, "bit_rate_code")? as u8;
        let reserved = read_bits(bytes, &mut bit_pos, DAC3_RESERVED_BITS, "reserved")?;
        Ok(Self {
            fscod,
            bsid,
            bsmod,
            acmod,
            lfeon,
            bit_rate_code,
            reserved: ReservedZero::from_bits(reserved),
            trailing: bytes[DAC3_BODY_LEN..].to_vec(),
        })
    }
}

impl Serialize for Ac3SpecificBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        DAC3_BODY_LEN + self.trailing.len()
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "Ac3SpecificBox")?;
        let mut w = BitWriter::new(buf);
        put_bits(&mut w, FSCOD_BITS, self.fscod as u64, "dac3 fscod")?;
        put_bits(&mut w, BSID_BITS, self.bsid as u64, "dac3 bsid")?;
        put_bits(&mut w, BSMOD_BITS, self.bsmod as u64, "dac3 bsmod")?;
        put_bits(&mut w, ACMOD_BITS, self.acmod as u64, "dac3 acmod")?;
        put_bits(&mut w, 1, self.lfeon as u64, "dac3 lfeon")?;
        put_bits(
            &mut w,
            BIT_RATE_CODE_BITS,
            self.bit_rate_code as u64,
            "dac3 bit_rate_code",
        )?;
        put_bits(
            &mut w,
            DAC3_RESERVED_BITS,
            self.reserved.get(),
            "dac3 reserved",
        )?;
        buf[DAC3_BODY_LEN..need].copy_from_slice(&self.trailing);
        Ok(need)
    }
}

// ---------------------------------------------------------------------------
// EC3SpecificBox (dec3) — §F.6
// ---------------------------------------------------------------------------

/// Per-substream config fields within [`Ec3SpecificBox`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Ec3Substream {
    /// The AC-3 sample-rate code (ETSI TS 102 366 Table F.1): 0 is 48 kHz, 1 is 44.1 kHz, 2 is 32 kHz.
    pub fscod: u8,
    /// The AC-3 bitstream identification code; 8 identifies AC-3, 16 identifies E-AC-3.
    pub bsid: u8,
    /// The associated-content flag of an E-AC-3 substream.
    pub asvc: bool,
    /// The bitstream mode describing the programme content and channel usage.
    pub bsmod: u8,
    /// The audio coding mode describing the channel configuration.
    pub acmod: u8,
    /// Whether the low-frequency effects channel is present.
    pub lfeon: bool,
    /// The number of dependent substreams in this E-AC-3 substream.
    pub num_dep_sub: u8,
    /// Present exactly when `num_dep_sub > 0`; the serializer refuses any other
    /// pairing.
    pub chan_loc: Option<u16>,
    /// The reserved bits of the substream, carried as read.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved: Ec3SubstreamReserved,
}

/// The reserved runs of one [`Ec3Substream`] (ETSI TS 102 366 §F.6.1), carried
/// as read so a box whose writer set them is written back unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Ec3SubstreamReserved {
    /// The bit after `bsid`.
    pub after_bsid: ReservedZero<1>,
    /// The three bits after `lfeon`.
    pub after_lfeon: ReservedZero<EC3_SUBSTREAM_RESERVED_WIDTH>,
    /// The bit that stands where `chan_loc` would, when `num_dep_sub` is 0.
    pub in_place_of_chan_loc: ReservedZero<1>,
}

/// EC3SpecificBox (`dec3`) — ETSI TS 102 366 §F.6.
///
/// Wire format (variable length after box header):
/// `data_rate(13) | num_ind_sub(3)`, then per-substream fields.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Ec3SpecificBox {
    /// The E-AC-3 data rate index in 8 kbit/s units, with 0 meaning 384 kbit/s.
    pub data_rate: u16,
    /// Number of independent substreams. Actual count is `num_ind_sub + 1`.
    pub num_ind_sub: u8,
    /// One entry per independent substream; the serializer rejects any other
    /// length, since §F.6.1 derives the count from `num_ind_sub`.
    pub substreams: Vec<Ec3Substream>,
    /// Bytes after the last substream, §F.6.2.14's
    /// "reserved" tail: "Additional reserved bytes may follow at the end of the
    /// EC3SpecificBox … Decoders … should ignore any reserved bytes that are
    /// present". Captured verbatim so the round trip stays byte-exact — this is
    /// where a Dolby Atmos `flag_ec3_extension_type_a`/`complexity_index_type_a`
    /// trailer lives, and dropping it silently lost the Atmos signalling.
    pub reserved_tail: Vec<u8>,
}

impl Ec3SpecificBox {
    /// Returns `"ec-3"` per RFC 6381 §3.3.
    pub fn rfc6381(&self) -> &'static str {
        "ec-3"
    }

    /// Channel count from independent substream 0.
    pub fn channel_count(&self) -> u8 {
        self.substreams
            .first()
            .map(|s| acmod_channels(s.acmod))
            .unwrap_or(0)
    }

    /// Channel count of programme 0 including every LFE: independent
    /// substream 0's `acmod` channels + `lfeon`, plus the extra locations its
    /// dependent substreams declare in `chan_loc` (ETSI TS 102 366 Table
    /// F.6.1: pairs count two, `Cs`/`Ts`/`Cvh` one, `LFE2` one). `0` when
    /// there are no substreams.
    pub fn channels_with_lfe(&self) -> u8 {
        let Some(s) = self.substreams.first() else {
            return 0;
        };
        let extra: u8 = s.chan_loc.map_or(0, |loc| {
            EAC3_CHAN_LOC_CHANNELS
                .iter()
                .enumerate()
                .filter(|(bit, _)| loc & (1 << bit) != 0)
                .map(|(_, n)| *n)
                .sum()
        });
        acmod_channels(s.acmod) + u8::from(s.lfeon) + extra
    }

    /// Data rate of the entire bitstream in kbit/s (`data_rate`, §F.6.2.2:
    /// the sum over all substreams; the maximum for variable-rate streams).
    pub fn nominal_bitrate_kbps(&self) -> u32 {
        u32::from(self.data_rate)
    }
}

/// Channels contributed by each `chan_loc` bit — ETSI TS 102 366 Table F.6.1
/// (`private/specs-verified/mpeg/transmux/codec/eac3-bsi-chanmap.md`), indexed by bit number (bit 0 = `Lc/Rc`
/// pair … bit 8 = `LFE2`).
const EAC3_CHAN_LOC_CHANNELS: [u8; 9] = [
    2, // 0: Lc/Rc pair
    2, // 1: Lrs/Rrs pair
    1, // 2: Cs
    1, // 3: Ts
    2, // 4: Lsd/Rsd pair
    2, // 5: Lw/Rw pair
    2, // 6: Lvh/Rvh pair
    1, // 7: Cvh
    1, // 8: LFE2
];

fn ec3_substream_serialized_len(sub: &Ec3Substream) -> usize {
    // ETSI TS 102 366 §F.6.1: fscod(2)+bsid(5)+reserved(1)+asvc(1)+bsmod(3)+
    // acmod(3)+lfeon(1)+reserved(3)+num_dep_sub(4) = 23 bits, then
    // + chan_loc(9) when num_dep_sub>0 (32 bits = 4 bytes) else
    // + reserved(1) (24 bits = 3 bytes). A dependent substream (7.1 content
    // signalled via chan_loc) is 4 bytes, not always 3 (issue #1055).
    if sub.num_dep_sub > 0 {
        EC3_SUBSTREAM_LEN_CHAN_LOC
    } else {
        EC3_SUBSTREAM_LEN
    }
}

impl<'a> Parse<'a> for Ec3SpecificBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, DEC3_HEADER_LEN, "dec3 body")?;
        let mut bit_pos = 0usize;
        let data_rate = read_bits(bytes, &mut bit_pos, DATA_RATE_BITS, "data_rate")? as u16;
        let num_ind_sub = read_bits(bytes, &mut bit_pos, NUM_IND_SUB_BITS, "num_ind_sub")? as u8;
        let num_sub = num_ind_sub as usize + 1;

        let need_bytes = DEC3_HEADER_LEN
            + num_sub
                * ec3_substream_serialized_len(&Ec3Substream {
                    fscod: 0,
                    bsid: 0,
                    asvc: false,
                    bsmod: 0,
                    acmod: 0,
                    lfeon: false,
                    num_dep_sub: 0,
                    chan_loc: None,
                    reserved: Ec3SubstreamReserved::default(),
                });
        need_in(bytes, need_bytes, "dec3 substreams")?;

        let mut substreams = Vec::with_capacity(num_sub);
        for _ in 0..num_sub {
            let fscod = read_bits(bytes, &mut bit_pos, FSCOD_BITS, "fscod")? as u8;
            let bsid = read_bits(bytes, &mut bit_pos, BSID_BITS, "bsid")? as u8;
            let res_after_bsid = read_bits(bytes, &mut bit_pos, 1, "reserved")?;
            let asvc = read_bits(bytes, &mut bit_pos, 1, "asvc")? != 0;
            let bsmod = read_bits(bytes, &mut bit_pos, BSMOD_BITS, "bsmod")? as u8;
            let acmod = read_bits(bytes, &mut bit_pos, ACMOD_BITS, "acmod")? as u8;
            let lfeon = read_bits(bytes, &mut bit_pos, 1, "lfeon")? != 0;
            let res_after_lfeon =
                read_bits(bytes, &mut bit_pos, EC3_SUBSTREAM_RESERVED_BITS, "reserved")?;
            let num_dep_sub =
                read_bits(bytes, &mut bit_pos, NUM_DEP_SUB_BITS, "num_dep_sub")? as u8;
            let (chan_loc, res_in_place) = if num_dep_sub > 0 {
                (
                    Some(read_bits(bytes, &mut bit_pos, CHAN_LOC_BITS, "chan_loc")? as u16),
                    0,
                )
            } else {
                (None, read_bits(bytes, &mut bit_pos, 1, "reserved")?)
            };
            substreams.push(Ec3Substream {
                fscod,
                bsid,
                asvc,
                bsmod,
                acmod,
                lfeon,
                num_dep_sub,
                chan_loc,
                reserved: Ec3SubstreamReserved {
                    after_bsid: ReservedZero::from_bits(res_after_bsid),
                    after_lfeon: ReservedZero::from_bits(res_after_lfeon),
                    in_place_of_chan_loc: ReservedZero::from_bits(res_in_place),
                },
            });
        }

        // §F.6.2.14: whatever follows the last substream is reserved; keep it
        // byte-for-byte so a parsed box re-serializes identically.
        let tail_start = (bit_pos.div_ceil(u8::BITS as usize)).min(bytes.len());
        let reserved_tail = bytes[tail_start..].to_vec();

        Ok(Self {
            data_rate,
            num_ind_sub,
            substreams,
            reserved_tail,
        })
    }
}

impl Serialize for Ec3SpecificBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        // 2 bytes header (data_rate+num_ind_sub) + 3 or 4 bytes per substream
        // (4 when it has dependent substreams — see `ec3_substream_serialized_len`),
        // then the reserved tail.
        DEC3_HEADER_LEN
            + self
                .substreams
                .iter()
                .map(ec3_substream_serialized_len)
                .sum::<usize>()
            + self.reserved_tail.len()
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        // §F.6.1 derives the independent-substream count from `num_ind_sub`, so
        // a box carrying any other number of substreams would serialize to bytes
        // that parse back differently (or not at all). Fail instead of emitting
        // a misframed box.
        let expected = self.num_ind_sub as usize + 1;
        if self.substreams.len() != expected {
            return Err(Error::InvalidValue(InvalidValue::new(
                "dec3 num_ind_sub",
                self.num_ind_sub as u64,
                "substreams.len() must equal num_ind_sub + 1",
            )));
        }
        for sub in &self.substreams {
            if sub.chan_loc.is_some() != (sub.num_dep_sub > 0) {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "dec3 chan_loc",
                    u64::from(sub.num_dep_sub),
                    "chan_loc is present exactly when num_dep_sub is above 0",
                )));
            }
        }
        let need = self.serialized_len();
        need_out(buf, need, "Ec3SpecificBox")?;
        let mut w = BitWriter::new(buf);
        put_bits(
            &mut w,
            DATA_RATE_BITS,
            self.data_rate as u64,
            "dec3 data_rate",
        )?;
        put_bits(
            &mut w,
            NUM_IND_SUB_BITS,
            self.num_ind_sub as u64,
            "dec3 num_ind_sub",
        )?;
        for sub in &self.substreams {
            put_bits(&mut w, FSCOD_BITS, sub.fscod as u64, "dec3 fscod")?;
            put_bits(&mut w, BSID_BITS, sub.bsid as u64, "dec3 bsid")?;
            put_bits(&mut w, 1, sub.reserved.after_bsid.get(), "dec3 reserved")?;
            put_bits(&mut w, 1, sub.asvc as u64, "dec3 asvc")?;
            put_bits(&mut w, BSMOD_BITS, sub.bsmod as u64, "dec3 bsmod")?;
            put_bits(&mut w, ACMOD_BITS, sub.acmod as u64, "dec3 acmod")?;
            put_bits(&mut w, 1, sub.lfeon as u64, "dec3 lfeon")?;
            put_bits(
                &mut w,
                EC3_SUBSTREAM_RESERVED_BITS,
                sub.reserved.after_lfeon.get(),
                "dec3 reserved",
            )?;
            put_bits(
                &mut w,
                NUM_DEP_SUB_BITS,
                sub.num_dep_sub as u64,
                "dec3 num_dep_sub",
            )?;
            match sub.chan_loc {
                Some(loc) => put_bits(&mut w, CHAN_LOC_BITS, u64::from(loc), "dec3 chan_loc")?,
                None => put_bits(
                    &mut w,
                    1,
                    sub.reserved.in_place_of_chan_loc.get(),
                    "dec3 reserved",
                )?,
            }
        }
        // §F.6.2.14 reserved tail, verbatim.
        let tail_start = w.bits_written().div_ceil(u8::BITS as usize);
        buf[tail_start..tail_start + self.reserved_tail.len()].copy_from_slice(&self.reserved_tail);
        Ok(need)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FSCOD_OVERFLOW: u8 = 1 << FSCOD_BITS;
    const BSMOD_OVERFLOW: u8 = 1 << BSMOD_BITS;

    fn dac3(fscod: u8) -> Ac3SpecificBox {
        Ac3SpecificBox {
            fscod,
            bsid: 8,
            bsmod: 0,
            acmod: 7,
            lfeon: true,
            bit_rate_code: 10,
            reserved: ReservedZero::default(),
            trailing: Vec::new(),
        }
    }

    #[test]
    fn dac3_field_wider_than_its_bits_is_refused() {
        let mut out = [0u8; DAC3_BODY_LEN];
        assert!(dac3(1).serialize_into(&mut out).is_ok());
        let err = dac3(FSCOD_OVERFLOW).serialize_into(&mut out).unwrap_err();
        assert!(matches!(err, Error::FieldOverflow(_)), "{err:?}");
    }

    fn round_trip<T>(bytes: &[u8]) -> T
    where
        T: for<'a> Parse<'a, Error = Error> + Serialize<Error = Error>,
    {
        let parsed = T::parse(bytes).expect("parse");
        let mut out = alloc::vec![0u8; parsed.serialized_len()];
        let n = parsed.serialize_into(&mut out).expect("serialize");
        assert_eq!(&out[..n], bytes);
        parsed
    }

    #[test]
    fn dac3_keeps_non_zero_reserved_bits() {
        let parsed = round_trip::<Ac3SpecificBox>(&[0x50, 0x3D, 0x5F]);
        assert_eq!(parsed.reserved.get(), 0x1F);
    }

    #[test]
    fn dec3_keeps_non_zero_reserved_bits() {
        let parsed = round_trip::<Ec3SpecificBox>(&[0x0A, 0x00, 0x45, 0x05, 0xE1]);
        let reserved = parsed.substreams[0].reserved;
        assert_eq!(reserved.after_bsid.get(), 1);
        assert_eq!(reserved.after_lfeon.get(), 0b111);
        assert_eq!(reserved.in_place_of_chan_loc.get(), 1);
        let dependent = round_trip::<Ec3SpecificBox>(&[0x0A, 0x00, 0x45, 0x05, 0xA3, 0xFF]);
        assert_eq!(dependent.substreams[0].reserved.after_lfeon.get(), 0b101);
        assert_eq!(dependent.substreams[0].chan_loc, Some(0x1FF));
    }

    #[test]
    fn dec3_refuses_chan_loc_that_disagrees_with_num_dep_sub() {
        let base = Ec3SpecificBox::parse(&[0x0A, 0x00, 0x42, 0x1E, 0x00]).expect("parse");
        let mut out = [0u8; 16];
        assert!(base.serialize_into(&mut out).is_ok());
        let mut stray = base.clone();
        stray.substreams[0].chan_loc = Some(1);
        assert!(stray.serialize_into(&mut out).is_err());
        let mut missing = base;
        missing.substreams[0].num_dep_sub = 1;
        assert!(missing.serialize_into(&mut out).is_err());
    }

    #[test]
    fn dec3_field_wider_than_its_bits_is_refused() {
        let sub = Ec3Substream {
            fscod: 0,
            bsid: 16,
            asvc: false,
            bsmod: 0,
            acmod: 7,
            lfeon: true,
            num_dep_sub: 0,
            chan_loc: None,
            reserved: Ec3SubstreamReserved::default(),
        };
        let mut bad = sub;
        bad.bsmod = BSMOD_OVERFLOW;
        let make = |s: Ec3Substream| Ec3SpecificBox {
            data_rate: 640,
            num_ind_sub: 0,
            substreams: alloc::vec![s],
            reserved_tail: Vec::new(),
        };
        let mut out = [0u8; 16];
        assert!(make(sub).serialize_into(&mut out).is_ok());
        let err = make(bad).serialize_into(&mut out).unwrap_err();
        assert!(matches!(err, Error::FieldOverflow(_)), "{err:?}");
    }
}
