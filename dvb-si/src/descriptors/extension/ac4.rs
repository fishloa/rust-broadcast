//! AC-4 Descriptor — ETSI EN 300 468 V1.20.1 Annex D §D.7 (tag_extension 0x15).
use super::*;
use broadcast_bitstream::Error as BitstreamError;
use broadcast_bitstream::ac4_dsi::Ac4DsiV1;
use broadcast_core::len::{need_in, need_out};
use broadcast_core::reserved::ReservedZero;

/// Fields of the JSON form of [`Ac4`].
#[cfg(feature = "serde")]
const AC4_JSON_FIELDS: usize = 9;

/// `ac4_dsi_version` of an `ac4_dsi_v1()` (TS 103 190-2 §E.6.1).
const AC4_DSI_VERSION_1: u8 = 1;

impl<'a> ExtensionBodyDef<'a> for Ac4<'a> {
    const TAG_EXTENSION: u8 = 0x15;
    const NAME: &'static str = "AC4";
}

/// The `toc` run of an [`Ac4`] descriptor read as an `ac4_dsi_v1()`.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum Ac4Dsi<'a> {
    /// `ac4_toc_flag` is clear: the descriptor carries no run.
    Absent,
    /// The run parsed as an `ac4_dsi_v1()`.
    Typed(Ac4DsiV1),
    /// The run is present but not typed here: damaged, or a valid record of
    /// another `ac4_dsi_version` (TS 103 190-1 Annex E version 0 is not
    /// typed). `error` says which.
    Unparsed {
        /// The `ac4_dsi_byte` run as carried.
        #[cfg_attr(feature = "serde", serde(skip))]
        bytes: &'a [u8],
        /// Why it is not typed.
        #[cfg_attr(feature = "serde", serde(serialize_with = "ser_display"))]
        error: BitstreamError,
    },
}

#[cfg(feature = "serde")]
fn ser_display<S: serde::Serializer>(
    e: &BitstreamError,
    s: S,
) -> core::result::Result<S::Ok, S::Error> {
    s.collect_str(e)
}

/// AC-4 channel mode — ETSI EN 300 468 Table D.12.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Ac4ChannelMode {
    /// Mono content.
    Mono,
    /// Stereo content.
    Stereo,
    /// Multichannel content.
    Multichannel,
    /// Reserved for future use.
    Reserved(u8),
}

impl Ac4ChannelMode {
    /// Construct from a raw `u8`; every value maps to a variant (total, lossless).
    #[must_use]
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Ac4ChannelMode::Mono,
            1 => Ac4ChannelMode::Stereo,
            2 => Ac4ChannelMode::Multichannel,
            other => Ac4ChannelMode::Reserved(other),
        }
    }

    /// Inverse of `from_u8`; `Self::Reserved` emits its stored value.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Ac4ChannelMode::Mono => 0,
            Ac4ChannelMode::Stereo => 1,
            Ac4ChannelMode::Multichannel => 2,
            Ac4ChannelMode::Reserved(v) => v,
        }
    }

    /// Human-readable spec name per Table D.12.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Ac4ChannelMode::Mono => "Mono content",
            Ac4ChannelMode::Stereo => "Stereo content",
            Ac4ChannelMode::Multichannel => "Multichannel content",
            Ac4ChannelMode::Reserved(_) => "reserved for future use",
        }
    }
}
broadcast_core::impl_spec_display!(Ac4ChannelMode, Reserved);

/// Spec default of both `reserved_zero_future_use` fields of the AC-4
/// descriptor: EN 300 468 V1.15.1 (`reserved_future_use` + NOTE "all bits 0")
/// and V1.16.1+ (`reserved_zero_future_use`) — 0 in every edition
/// (`private/specs-verified/dvb/dvb-si/reserved-bits-edition-audit.md` §6).
pub const AC4_RESERVED_FUTURE_USE_DEFAULT: ReservedZero<AC4_CONFIG_RESERVED_BITS> =
    ReservedZero::<AC4_CONFIG_RESERVED_BITS>::FILL;
/// Width of the first-byte `reserved_zero_future_use` (6 bits).
pub const AC4_FLAGS_RESERVED_BITS: u32 = 6;
/// Width of the config-byte `reserved_zero_future_use` (5 bits).
pub const AC4_CONFIG_RESERVED_BITS: u32 = 5;
/// Mask of `ac4_config_flag` in the first byte.
const AC4_CONFIG_FLAG_MASK: u8 = 0x80;
/// Shift of `ac4_config_flag`.
const AC4_CONFIG_FLAG_SHIFT: u32 = 7;
/// Mask of `ac4_toc_flag` in the first byte.
const AC4_TOC_FLAG_MASK: u8 = 0x40;
/// Shift of `ac4_toc_flag`.
const AC4_TOC_FLAG_SHIFT: u32 = 6;
/// Mask of `ac4_dialog_enhancement_enabled` in the config byte.
const AC4_DIALOG_ENHANCEMENT_MASK: u8 = 0x80;
/// Shift of `ac4_dialog_enhancement_enabled`.
const AC4_DIALOG_ENHANCEMENT_SHIFT: u32 = 7;
/// Mask of `ac4_channel_mode` in the config byte.
const AC4_CHANNEL_MODE_MASK: u8 = 0x03;
/// Shift of `ac4_channel_mode`.
const AC4_CHANNEL_MODE_SHIFT: u32 = 5;

/// AC-4 body (annex D).
///
/// Build one from a typed `ac4_dsi_v1()` and read it back, without the
/// deprecated `toc` field:
///
/// ```
/// use dvb_si::descriptors::extension::{Ac4, Ac4ChannelMode, Ac4Dsi};
/// use broadcast_bitstream::ac4_dsi::Ac4DsiV1;
///
/// let record = [
///     0x20, 0x9a, 0x01, 0x60, 0x00, 0x00, 0x00, 0x1f, 0xff, 0xff, 0xff, 0xe0, 0x01, 0x0e,
///     0xf9, 0x00, 0x00, 0x09, 0x00, 0x00, 0x11, 0xca, 0x02, 0x00, 0x00, 0x11, 0xc0, 0x80,
/// ];
/// let dsi_bytes = Ac4DsiV1::parse(&record).unwrap().to_bytes().unwrap();
/// let ac4 = Ac4::new(true, true, Some(false), Some(Ac4ChannelMode::Stereo), Some(&dsi_bytes), &[]);
/// assert!(matches!(ac4.dsi(), Ac4Dsi::Typed(_)));
/// ```
/// `toc` + `additional_info` are raw bytes; [`Ac4::dsi`]
/// types `toc`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
#[non_exhaustive]
pub struct Ac4<'a> {
    /// ac4_config_flag(1).
    pub ac4_config_flag: bool,
    /// ac4_toc_flag(1).
    pub ac4_toc_flag: bool,
    /// `reserved_zero_future_use` (6 bits, right-aligned) of the first byte.
    /// Preserved on parse; [`Ac4::new`] uses
    /// [`AC4_RESERVED_FUTURE_USE_DEFAULT`].
    pub reserved_zero_future_use_6: ReservedZero<AC4_FLAGS_RESERVED_BITS>,
    /// `reserved_zero_future_use` (5 bits, right-aligned) of the config byte;
    /// `Some` iff `ac4_config_flag`. Preserved on parse; defaults to
    /// [`AC4_RESERVED_FUTURE_USE_DEFAULT`] when `None` but the flag is set.
    pub reserved_zero_future_use_5: Option<ReservedZero<AC4_CONFIG_RESERVED_BITS>>,
    /// ac4_dialog_enhancement_enabled(1), present iff `ac4_config_flag`.
    pub ac4_dialog_enhancement_enabled: Option<bool>,
    /// ac4_channel_mode(2) — Table D.12, present iff `ac4_config_flag`.
    pub ac4_channel_mode: Option<Ac4ChannelMode>,
    /// The `ac4_toc_len`-delimited bytes (`ac4_dsi_byte` run), present iff
    /// `ac4_toc_flag`.
    ///
    /// EN 300 468 D.7 names the run `ac4_toc` but defines it as the `ac4_dsi`
    /// record (TS 101 154 §6.6 / TS 103 190-2 Annex E), not an `ac4_toc()` of
    /// a frame. Kept as bytes so the descriptor round-trips exactly whatever
    /// they hold; [`Ac4::dsi`] reads them as typed presentations, channel
    /// modes, languages and dialogue enhancement.
    ///
    /// These bytes are the wire form of that typed value, not extra
    /// information. **Deprecated:** read them through [`Ac4::dsi`]
    /// ([`Ac4Dsi::Unparsed`] carries the bytes of a run that does not parse);
    /// this field is removed in the next breaking version (#5270).
    #[deprecated(
        since = "17.5.0",
        note = "read the table through `Ac4::dsi`; the field is removed in the next breaking version (#5270)"
    )]
    pub toc: Option<&'a [u8]>,
    /// Trailing additional_info_byte run.
    pub additional_info: &'a [u8],
}

impl<'a> Ac4<'a> {
    /// The `toc` run read on demand as an `ac4_dsi_v1()` (TS 103 190-2
    /// Annex E): absent, typed, or present but not readable (with its bytes).
    /// A run of length 0 is `Absent` (EN 300 468 D.7: the `ac4_dsi` is present
    /// only when `ac4_toc_len` > 0). A run that is not typed never fails the
    /// descriptor.
    #[must_use]
    pub fn dsi(&self) -> Ac4Dsi<'a> {
        let Some(bytes) = self.raw_toc().filter(|b| !b.is_empty()) else {
            return Ac4Dsi::Absent;
        };
        match Ac4DsiV1::parse(bytes) {
            Ok(dsi) if dsi.ac4_dsi_version() == AC4_DSI_VERSION_1 => Ac4Dsi::Typed(dsi),
            Ok(_) => Ac4Dsi::Unparsed {
                bytes,
                error: BitstreamError::Unsupported(
                    "ac4_dsi_version other than 1 in the AC-4 descriptor",
                ),
            },
            Err(error) => Ac4Dsi::Unparsed { bytes, error },
        }
    }

    #[expect(deprecated)]
    fn raw_toc(&self) -> Option<&'a [u8]> {
        self.toc
    }

    /// Build a body with the spec-default (zero) reserved bits.
    #[must_use]
    #[expect(deprecated)]
    pub const fn new(
        ac4_config_flag: bool,
        ac4_toc_flag: bool,
        ac4_dialog_enhancement_enabled: Option<bool>,
        ac4_channel_mode: Option<Ac4ChannelMode>,
        toc: Option<&'a [u8]>,
        additional_info: &'a [u8],
    ) -> Self {
        Self {
            ac4_config_flag,
            ac4_toc_flag,
            reserved_zero_future_use_6: ReservedZero::<AC4_FLAGS_RESERVED_BITS>::FILL,
            reserved_zero_future_use_5: if ac4_config_flag {
                Some(AC4_RESERVED_FUTURE_USE_DEFAULT)
            } else {
                None
            },
            ac4_dialog_enhancement_enabled,
            ac4_channel_mode,
            toc,
            additional_info,
        }
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for Ac4<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> core::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = serializer.serialize_struct("Ac4", AC4_JSON_FIELDS)?;
        st.serialize_field("ac4_config_flag", &self.ac4_config_flag)?;
        st.serialize_field("ac4_toc_flag", &self.ac4_toc_flag)?;
        st.serialize_field(
            "reserved_zero_future_use_6",
            &self.reserved_zero_future_use_6,
        )?;
        st.serialize_field(
            "reserved_zero_future_use_5",
            &self.reserved_zero_future_use_5,
        )?;
        st.serialize_field(
            "ac4_dialog_enhancement_enabled",
            &self.ac4_dialog_enhancement_enabled,
        )?;
        st.serialize_field("ac4_channel_mode", &self.ac4_channel_mode)?;
        st.serialize_field("toc", &self.raw_toc())?;
        st.serialize_field("ac4_dsi", &self.dsi())?;
        st.serialize_field("additional_info", &self.additional_info)?;
        st.end()
    }
}

impl<'a> Parse<'a> for Ac4<'a> {
    type Error = crate::error::Error;
    fn parse(sel: &'a [u8]) -> Result<Self> {
        if sel.is_empty() {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(1, sel.len(), "AC-4 body"),
            ));
        }
        let flags = sel[0];
        let ac4_config_flag = (flags & AC4_CONFIG_FLAG_MASK) != 0;
        let ac4_toc_flag = (flags & AC4_TOC_FLAG_MASK) != 0;
        let mut pos = 1;
        let (ac4_dialog_enhancement_enabled, ac4_channel_mode, reserved_zero_future_use_5) =
            if ac4_config_flag {
                need_in(sel, pos + 1, "AC-4 body")?;
                let c = sel[pos];
                pos += 1;
                (
                    Some((c & AC4_DIALOG_ENHANCEMENT_MASK) != 0),
                    Some(Ac4ChannelMode::from_u8(
                        (c >> AC4_CHANNEL_MODE_SHIFT) & AC4_CHANNEL_MODE_MASK,
                    )),
                    Some(ReservedZero::from_bits(u64::from(c))),
                )
            } else {
                (None, None, None)
            };
        let toc = if ac4_toc_flag {
            need_in(sel, pos + 1, "AC-4 body")?;
            let toc_len = sel[pos] as usize;
            pos += 1;
            need_in(sel, pos + toc_len, "AC-4 body")?;
            let t = &sel[pos..pos + toc_len];
            pos += toc_len;
            Some(t)
        } else {
            None
        };
        let mut body = Ac4::new(
            ac4_config_flag,
            ac4_toc_flag,
            ac4_dialog_enhancement_enabled,
            ac4_channel_mode,
            toc,
            &sel[pos..],
        );
        body.reserved_zero_future_use_6 = ReservedZero::from_bits(u64::from(flags));
        body.reserved_zero_future_use_5 = reserved_zero_future_use_5;
        Ok(body)
    }
}

impl Serialize for Ac4<'_> {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        1 + usize::from(self.ac4_config_flag)
            + self.raw_toc().map_or(0, |t| 1 + t.len())
            + self.additional_info.len()
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "Ac4")?;
        buf[0] = (u8::from(self.ac4_config_flag) << AC4_CONFIG_FLAG_SHIFT)
            | (u8::from(self.ac4_toc_flag) << AC4_TOC_FLAG_SHIFT)
            | self.reserved_zero_future_use_6.get() as u8;
        let mut p = 1;
        if self.ac4_config_flag {
            // config_flag reserves the config byte; fabricating defaults for
            // its two fields would silently invent them (r03-W5).
            let de = self
                .ac4_dialog_enhancement_enabled
                .ok_or(Error::ValueOutOfRange {
                    field: "ac4_dialog_enhancement_enabled",
                    reason: "required when ac4_config_flag is set",
                })?;
            let cm = self
                .ac4_channel_mode
                .ok_or(Error::ValueOutOfRange {
                    field: "ac4_channel_mode",
                    reason: "required when ac4_config_flag is set",
                })?
                .to_u8();
            let cm = broadcast_core::len::fit_mask(cm, AC4_CHANNEL_MODE_MASK, "ac4_channel_mode")?;
            let rz = self
                .reserved_zero_future_use_5
                .unwrap_or(AC4_RESERVED_FUTURE_USE_DEFAULT);
            buf[p] = (u8::from(de) << AC4_DIALOG_ENHANCEMENT_SHIFT)
                | (cm << AC4_CHANNEL_MODE_SHIFT)
                | rz.get() as u8;
            p += 1;
        }
        if let Some(t) = self.raw_toc() {
            buf[p] = broadcast_core::len::fit_u8(t.len(), "ac4_toc_len")?;
            p += 1;
            buf[p..p + t.len()].copy_from_slice(t);
            p += t.len();
        }
        buf[p..p + self.additional_info.len()].copy_from_slice(self.additional_info);
        Ok(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptors::extension::test_support::*;
    use crate::descriptors::extension::{ExtensionBody, ExtensionDescriptor};
    use alloc::vec;

    #[test]
    fn parse_ac4_full() {
        // config_flag=1, toc_flag=1; config byte de=1 cm=2; toc len 2 = [0x11,0x22]; extra 0x33
        let sel = [0xC0, 0x80 | (0x02 << 5), 0x02, 0x11, 0x22, 0x33];
        let bytes = wrap(0x15, &sel);
        let d = ExtensionDescriptor::parse(&bytes).unwrap();
        match &d.body {
            ExtensionBody::Ac4(b) => {
                assert!(b.ac4_config_flag);
                assert!(b.ac4_toc_flag);
                assert_eq!(b.ac4_dialog_enhancement_enabled, Some(true));
                assert_eq!(b.ac4_channel_mode, Some(Ac4ChannelMode::Multichannel));
                assert_eq!(b.raw_toc(), Some([0x11u8, 0x22].as_slice()));
                assert_eq!(b.additional_info, &[0x33]);
            }
            other => panic!("expected Ac4, got {other:?}"),
        }
        round_trip(&d);
    }

    #[test]
    fn parse_ac4_minimal() {
        let sel = [0x00]; // no config, no toc, no extra
        let bytes = wrap(0x15, &sel);
        let d = ExtensionDescriptor::parse(&bytes).unwrap();
        match &d.body {
            ExtensionBody::Ac4(b) => {
                assert!(!b.ac4_config_flag);
                assert!(!b.ac4_toc_flag);
                assert_eq!(b.raw_toc(), None);
                assert!(b.additional_info.is_empty());
            }
            other => panic!("expected Ac4, got {other:?}"),
        }
        round_trip(&d);
    }

    #[test]
    fn ac4_channel_mode_roundtrip() {
        for b in 0u8..=3 {
            assert_eq!(Ac4ChannelMode::from_u8(b).to_u8(), b);
        }
        assert_eq!(Ac4ChannelMode::Reserved(4).to_u8(), 4);
    }

    #[test]
    fn ac4_channel_mode_name() {
        assert_eq!(Ac4ChannelMode::Mono.name(), "Mono content");
        assert_eq!(Ac4ChannelMode::Stereo.name(), "Stereo content");
        assert_eq!(Ac4ChannelMode::Multichannel.name(), "Multichannel content");
        assert_eq!(
            Ac4ChannelMode::Reserved(3).name(),
            "reserved for future use"
        );
    }

    /// Every value of both reserved_zero_future_use regions (6-bit and 5-bit,
    /// exhaustively) re-serializes byte-identically.
    #[test]
    fn ac4_reserved_preserved() {
        for r6 in 0u8..=0x3F {
            let sel = [0x80 | r6, 0x40 | 0x1F, 0x99];
            let bytes = wrap(0x15, &sel);
            let d = ExtensionDescriptor::parse(&bytes).unwrap();
            round_trip(&d);
            let mut buf = vec![0u8; d.serialized_len()];
            d.serialize_into(&mut buf).unwrap();
            assert_eq!(buf, bytes, "r6={r6:#x}");
        }
        for r5 in 0u8..=0x1F {
            let sel = [0x80, 0xA0 | r5];
            let bytes = wrap(0x15, &sel);
            let d = ExtensionDescriptor::parse(&bytes).unwrap();
            let mut buf = vec![0u8; d.serialized_len()];
            d.serialize_into(&mut buf).unwrap();
            assert_eq!(buf, bytes, "r5={r5:#x}");
        }
        // No config byte: the 6-bit region is still preserved.
        let bytes = wrap(0x15, &[0x3F]);
        let d = ExtensionDescriptor::parse(&bytes).unwrap();
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(buf, bytes);
    }

    #[test]
    fn ac4_default_is_spec_value() {
        let d = Ac4::new(
            true,
            false,
            Some(true),
            Some(Ac4ChannelMode::Stereo),
            None,
            &[],
        );
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(buf, [0x80, 0x80 | (1 << 5)]);
    }

    #[test]
    fn serialize_rejects_config_fields_missing_when_flag_set() {
        // r03-W5: config_flag reserves the config byte; the two fields used
        // to default to false/Mono instead of erroring.
        let d = Ac4::new(true, false, None, Some(Ac4ChannelMode::Mono), None, &[]);
        let mut buf = vec![0u8; d.serialized_len()];
        assert!(matches!(
            d.serialize_into(&mut buf).unwrap_err(),
            Error::ValueOutOfRange {
                field: "ac4_dialog_enhancement_enabled",
                ..
            }
        ));
    }

    const GPAC_DAC4: &str = "209a01600000001fffffffe0010ef9000009000011ca02000011c080";

    fn descriptor_with(toc: &[u8]) -> alloc::vec::Vec<u8> {
        let mut sel = vec![0xC0, 0x80 | (0x02 << 5), toc.len() as u8];
        sel.extend_from_slice(toc);
        wrap(0x15, &sel)
    }

    #[test]
    fn real_dsi_inside_a_descriptor_is_typed_and_round_trips() {
        let mp4 = test_fixtures::read("ts/ac4/gpac-ac4.mp4");
        let dsi_bytes = test_fixtures::hex_bytes(GPAC_DAC4);
        assert!(mp4.windows(dsi_bytes.len()).any(|w| w == dsi_bytes));
        let bytes = descriptor_with(&dsi_bytes);
        let d = ExtensionDescriptor::parse(&bytes).unwrap();
        round_trip(&d);
        let ExtensionBody::Ac4(b) = &d.body else {
            panic!("expected Ac4")
        };
        assert_eq!(b.raw_toc(), Some(dsi_bytes.as_slice()));
        let Ac4Dsi::Typed(dsi) = b.dsi() else {
            panic!("typed")
        };
        assert_eq!(dsi.ac4_dsi_version(), 1);
        assert_eq!(dsi.n_presentations(), 1);
        assert_eq!(dsi.to_bytes().unwrap(), dsi_bytes);
    }

    #[test]
    fn no_toc_has_no_dsi() {
        let b = Ac4::new(false, false, None, None, None, &[]);
        assert_eq!(b.dsi(), Ac4Dsi::Absent);
    }

    #[test]
    fn truncated_dsi_fails_the_view_not_the_descriptor() {
        let dsi_bytes = test_fixtures::hex_bytes(GPAC_DAC4);
        for cut in 1..dsi_bytes.len() {
            let bytes = descriptor_with(&dsi_bytes[..cut]);
            let d = ExtensionDescriptor::parse(&bytes).unwrap();
            round_trip(&d);
            let ExtensionBody::Ac4(b) = &d.body else {
                panic!("expected Ac4")
            };
            if cut < dsi_bytes.len() - 1 {
                assert!(
                    matches!(b.dsi(), Ac4Dsi::Unparsed { bytes, .. } if bytes.len() == cut),
                    "cut {cut}"
                );
            }
        }
    }

    #[test]
    fn zero_length_run_is_absent_and_round_trips() {
        let bytes = descriptor_with(&[]);
        let d = ExtensionDescriptor::parse(&bytes).unwrap();
        round_trip(&d);
        let ExtensionBody::Ac4(b) = &d.body else {
            panic!("expected Ac4")
        };
        assert!(b.ac4_toc_flag);
        assert_eq!(b.dsi(), Ac4Dsi::Absent);
    }

    #[test]
    fn hostile_dsi_never_panics_and_keeps_its_bytes() {
        for fill in [0x00u8, 0xFF, 0xA5, 0x21] {
            for len in [0usize, 1, 2, 7, 64, 200] {
                let toc = vec![fill; len];
                let bytes = descriptor_with(&toc);
                let d = ExtensionDescriptor::parse(&bytes).unwrap();
                round_trip(&d);
                let ExtensionBody::Ac4(b) = &d.body else {
                    panic!("expected Ac4")
                };
                let _ = b.dsi();
            }
        }
    }

    #[test]
    fn another_dsi_version_is_refused_by_the_view() {
        let mut dsi_bytes = test_fixtures::hex_bytes(GPAC_DAC4);
        dsi_bytes[0] &= 0x1F;
        let bytes = descriptor_with(&dsi_bytes);
        let d = ExtensionDescriptor::parse(&bytes).unwrap();
        let ExtensionBody::Ac4(b) = &d.body else {
            panic!("expected Ac4")
        };
        assert!(matches!(b.dsi(), Ac4Dsi::Unparsed { .. }));
    }

    #[cfg(feature = "serde")]
    #[test]
    fn json_carries_the_typed_dsi_beside_the_bytes() {
        let dsi_bytes = test_fixtures::hex_bytes(GPAC_DAC4);
        let bytes = descriptor_with(&dsi_bytes);
        let d = ExtensionDescriptor::parse(&bytes).unwrap();
        let ExtensionBody::Ac4(b) = &d.body else {
            panic!("expected Ac4")
        };
        let v = serde_json::to_value(b).unwrap();
        assert!(v["toc"].is_array());
        assert_eq!(v["ac4_dsi"]["typed"]["ac4_dsi_version"], 1);
        let bad = Ac4::new(false, true, None, None, Some(&[0xFF]), &[]);
        assert!(serde_json::to_value(&bad).unwrap()["ac4_dsi"]["unparsed"]["error"].is_string());
    }
}
