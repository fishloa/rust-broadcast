//! Element syntax of `ac4_toc()` (ETSI TS 103 190-2 V1.3.1 §6.2.1) and the
//! `ac4_toc` sub-elements it calls from ETSI TS 103 190-1 V1.4.1 §4.2.3.
//!
//! `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-ac4-toc.md` §6.2.1.1
//! to §6.2.1.14; `private/specs-md/etsi_ts_103_190_1_v01.04.01_ac4_part1.md`
//! §4.2.2, §4.2.3 and §4.2.14.15.

use super::bit::Cursor;
use crate::error::Result;

/// Bits of `bitstream_version` before the `variable_bits(2)` extension
/// (§6.2.1.1).
const BITSTREAM_VERSION_BITS: u32 = 2;
/// Values naming the extended form: `bitstream_version == 3` adds
/// `variable_bits(2)`.
const BITSTREAM_VERSION_EXTENDED: u8 = 3;
/// `sequence_counter` (§6.2.1.1).
const SEQUENCE_COUNTER_BITS: u32 = 10;
/// `wait_frames` and the `reserved` `br_code` that follows when it is > 0.
const WAIT_FRAMES_BITS: u32 = 3;
const BR_CODE_BITS: u32 = 2;
/// `fs_index`, `frame_rate_index`, `b_iframe_global`, `b_single_presentation`.
const FS_INDEX_BITS: u32 = 1;
const FRAME_RATE_INDEX_BITS: u32 = 4;
/// `payload_base_minus1`; the value `0x20` adds `variable_bits(3)`.
const PAYLOAD_BASE_BITS: u32 = 5;
const PAYLOAD_BASE_EXTENDED: u64 = 0x20;
const PAYLOAD_BASE_EXT_BITS: u32 = 3;
/// `short_program_id` and `program_uuid` (§6.2.1.1 v1 branch).
const SHORT_PROGRAM_ID_BITS: u32 = 16;
const PROGRAM_UUID_BYTES: usize = 16;
/// Width of one `variable_bits(2)` extension group.
const VAR_EXTENSION_WIDTH: u32 = 2;
/// `emdf_payloads_substream_info` substream_index width (§4.2.3.10).
const SUBSTREAM_INDEX_BITS: u32 = 2;
/// `emdf_info` `emdf_version` (2 bits) and `key_id` (3 bits) — §4.2.3.5.
const EMDF_VERSION_BITS: u32 = 2;
const KEY_ID_BITS: u32 = 3;
/// `emdf_info` extends `emdf_version == 3` and `key_id == 7`.
const EMDF_VERSION_EXTENDED: u8 = 3;
const KEY_ID_EXTENDED: u8 = 7;
const KEY_ID_EXT_BITS: u32 = 3;
/// `emdf_reserved`: two 2-bit length fields, each `n > 0` contributing
/// `1 << (2 * (n - 1))` whole reserved bytes (§4.2.14.15, Table 80).
const EMDF_LENGTH_BITS: u32 = 2;
const EMDF_LENGTH_SHIFT: u32 = 2;
/// `n_presentations = variable_bits(2) + 2` (§6.2.1.1).
const N_PRESENTATIONS_BASE: u64 = 2;
/// `substream_index` value `3` adds `variable_bits(2)` (§4.2.3.10).
const SUBSTREAM_INDEX_EXTENDED: u8 = 3;

/// `sequence_counter`, `wait_frames`, `br_code`, `fs_index`, `frame_rate_index`,
/// `b_iframe_global`, `b_single_presentation`, `n_presentations`,
/// `b_payload_base` and `payload_base` — the fixed part of `ac4_toc()`
/// (§6.2.1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4TocHeader {
    pub(super) bitstream_version: u8,
    pub(super) sequence_counter: u16,
    pub(super) wait_frames: Option<u8>,
    pub(super) br_code: Option<u8>,
    pub(super) fs_index: u8,
    pub(super) frame_rate_index: u8,
    pub(super) b_iframe_global: bool,
    pub(super) b_single_presentation: bool,
    pub(super) n_presentations: u16,
    pub(super) payload_base: u64,
}

macro_rules! toc_getters {
    ($ty:ident { $($field:ident -> $ret:ty, $doc:literal;)* }) => {
        impl $ty {
            $(
                #[doc = $doc]
                #[must_use]
                pub fn $field(&self) -> $ret {
                    self.$field
                }
            )*
        }
    };
}

impl Ac4TocHeader {
    /// Parse the fixed part of `ac4_toc()` (§6.2.1.1 up to and including
    /// `payload_base`).
    pub(super) fn parse(c: &mut Cursor<'_>) -> Result<Self> {
        let mut bitstream_version = c.u8(BITSTREAM_VERSION_BITS, "bitstream_version")?;
        if bitstream_version == BITSTREAM_VERSION_EXTENDED {
            let extra = c.variable_bits(VAR_EXTENSION_WIDTH, "bitstream_version")?;
            bitstream_version =
                u8::try_from(u64::from(bitstream_version) + extra).map_err(|_| {
                    crate::error::Error::InvalidValue(broadcast_core::error::InvalidValue::new(
                        "bitstream_version",
                        u64::from(bitstream_version) + extra,
                        "extended bitstream_version exceeds 255",
                    ))
                })?;
        }
        let sequence_counter = c.u16(SEQUENCE_COUNTER_BITS, "sequence_counter")?;
        let (wait_frames, br_code) = if c.flag("b_wait_frames")? {
            let wf = c.u8(WAIT_FRAMES_BITS, "wait_frames")?;
            let br = if wf > 0 {
                Some(c.u8(BR_CODE_BITS, "br_code")?)
            } else {
                None
            };
            (Some(wf), br)
        } else {
            (None, None)
        };
        let fs_index = c.u8(FS_INDEX_BITS, "fs_index")?;
        let frame_rate_index = c.u8(FRAME_RATE_INDEX_BITS, "frame_rate_index")?;
        let b_iframe_global = c.flag("b_iframe_global")?;
        let b_single_presentation = c.flag("b_single_presentation")?;
        let n_presentations = if b_single_presentation {
            1
        } else if c.flag("b_more_presentations")? {
            let n = c.variable_bits(VAR_EXTENSION_WIDTH, "n_presentations")? + N_PRESENTATIONS_BASE;
            u16::try_from(n).map_err(|_| {
                crate::error::Error::InvalidValue(broadcast_core::error::InvalidValue::new(
                    "n_presentations",
                    n,
                    "presentation count exceeds 65535",
                ))
            })?
        } else {
            0
        };
        let mut payload_base = 0u64;
        if c.flag("b_payload_base")? {
            payload_base = c.bits(PAYLOAD_BASE_BITS, "payload_base_minus1")? + 1;
            if payload_base == PAYLOAD_BASE_EXTENDED {
                payload_base += c.variable_bits(PAYLOAD_BASE_EXT_BITS, "payload_base")?;
            }
        }
        Ok(Self {
            bitstream_version,
            sequence_counter,
            wait_frames,
            br_code,
            fs_index,
            frame_rate_index,
            b_iframe_global,
            b_single_presentation,
            n_presentations,
            payload_base,
        })
    }
}

toc_getters!(Ac4TocHeader {
    bitstream_version -> u8, "`bitstream_version` (§6.2.1.1; 2 bits plus `variable_bits(2)` at 3).";
    sequence_counter -> u16, "`sequence_counter` (§6.2.1.1).";
    wait_frames -> Option<u8>, "`wait_frames` (§6.2.1.1), present when `b_wait_frames` is set.";
    br_code -> Option<u8>, "`br_code` (§6.2.1.1), present when `wait_frames > 0`.";
    fs_index -> u8, "`fs_index` (§6.2.1.1): 0 is 44.1 kHz, 1 is 48 kHz.";
    frame_rate_index -> u8, "`frame_rate_index` (§6.2.1.1; TS 103 190-1 §4.3.3.2.6).";
    b_iframe_global -> bool, "`b_iframe_global` (§6.2.1.1).";
    b_single_presentation -> bool, "`b_single_presentation` (§6.2.1.1).";
    n_presentations -> u16, "`n_presentations` (§6.2.1.1).";
    payload_base -> u64, "`payload_base` (§6.2.1.1): the payload offset in bytes, 0 when `b_payload_base` is clear.";
});

/// The optional program identification of the `bitstream_version > 1` TOC
/// branch (§6.2.1.1: `b_program_id`, `short_program_id`,
/// `b_program_uuid_present`, `program_uuid`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4ProgramId {
    pub(super) short_program_id: u16,
    pub(super) program_uuid: Option<[u8; PROGRAM_UUID_BYTES]>,
}

impl Ac4ProgramId {
    /// Parse the optional program-id block. Returns `None` when
    /// `b_program_id` is 0.
    pub(super) fn parse(c: &mut Cursor<'_>) -> Result<Option<Self>> {
        if !c.flag("b_program_id")? {
            return Ok(None);
        }
        let short_program_id = c.u16(SHORT_PROGRAM_ID_BITS, "short_program_id")?;
        let program_uuid = if c.flag("b_program_uuid_present")? {
            let mut uuid = [0u8; PROGRAM_UUID_BYTES];
            for slot in &mut uuid {
                *slot = c.u8(u8::BITS, "program_uuid")?;
            }
            Some(uuid)
        } else {
            None
        };
        Ok(Some(Self {
            short_program_id,
            program_uuid,
        }))
    }
}

toc_getters!(Ac4ProgramId {
    short_program_id -> u16, "`short_program_id` (§6.2.1.1).";
    program_uuid -> Option<[u8; PROGRAM_UUID_BYTES]>, "`program_uuid` (§6.2.1.1), present when `b_program_uuid_present` is set.";
});

/// `emdf_info()` (ETSI TS 103 190-1 §4.2.3.5, Table 8): the EMDF version
/// and key id plus the skipped reserved data. The payload substream index
/// and reserved bytes are consumed here and not retained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4EmdfInfo {
    pub(super) emdf_version: u8,
    pub(super) key_id: u16,
}

impl Ac4EmdfInfo {
    /// Parse `emdf_info()`. `what` names the enclosing element for errors.
    pub(super) fn parse(c: &mut Cursor<'_>, what: &'static str) -> Result<Self> {
        let mut emdf_version = c.u8(EMDF_VERSION_BITS, "emdf_version")?;
        if emdf_version == EMDF_VERSION_EXTENDED {
            let extra = c.variable_bits(VAR_EXTENSION_WIDTH, "emdf_version")?;
            emdf_version = u8::try_from(u64::from(emdf_version) + extra)
                .map_err(|_| emdf_version_overflow(u64::from(emdf_version) + extra))?;
        }
        let mut key_id = c.u8(KEY_ID_BITS, "key_id")?;
        if key_id == KEY_ID_EXTENDED {
            let extra = c.variable_bits(KEY_ID_EXT_BITS, "key_id")?;
            key_id = u8::try_from(u64::from(key_id) + extra)
                .map_err(|_| key_id_overflow(u64::from(key_id) + extra))?;
        }
        if c.flag("b_emdf_payloads_substream_info")? {
            emdf_payloads_substream_info(c)?;
        }
        emdf_reserved(c, what)?;
        Ok(Self {
            emdf_version,
            key_id: u16::from(key_id),
        })
    }
}

toc_getters!(Ac4EmdfInfo {
    emdf_version -> u8, "`emdf_version` (§4.2.3.5).";
    key_id -> u16, "`key_id` (§4.2.3.5).";
});

impl Ac4ContentType {
    /// `content_classifier` (Table 10; Table 54 of TS 103 190-2 maps it to a
    /// substream type when `presentation_config == 5`).
    #[must_use]
    pub fn content_classifier(&self) -> u8 {
        self.content_classifier
    }
}

fn emdf_version_overflow(value: u64) -> crate::error::Error {
    crate::error::Error::InvalidValue(broadcast_core::error::InvalidValue::new(
        "emdf_version",
        value,
        "extended emdf_version exceeds 255",
    ))
}

fn key_id_overflow(value: u64) -> crate::error::Error {
    crate::error::Error::InvalidValue(broadcast_core::error::InvalidValue::new(
        "key_id",
        value,
        "extended key_id exceeds 255",
    ))
}

/// `emdf_payloads_substream_info()` (§4.2.3.10, Table 13): a 2-bit
/// `substream_index` extended by `variable_bits(2)` at value 3. Consumed
/// only; the substream a TOC references by index is not modelled here.
fn emdf_payloads_substream_info(c: &mut Cursor<'_>) -> Result<()> {
    let index = c.u8(SUBSTREAM_INDEX_BITS, "emdf substream_index")?;
    if index == SUBSTREAM_INDEX_EXTENDED {
        let _ = c.variable_bits(VAR_EXTENSION_WIDTH, "emdf substream_index")?;
    }
    Ok(())
}

/// `emdf_reserved()` (§4.2.14.15, Table 80): two 2-bit length fields naming
/// `1 << (2 * (n - 1))` reserved bytes each, then that many bytes.
pub(super) fn emdf_reserved(c: &mut Cursor<'_>, what: &'static str) -> Result<()> {
    let primary = c.u8(EMDF_LENGTH_BITS, "emdf_reserved primary")?;
    let secondary = c.u8(EMDF_LENGTH_BITS, "emdf_reserved secondary")?;
    let mut n_skip_bytes = 0u64;
    if primary > 0 {
        n_skip_bytes += 1u64 << (EMDF_LENGTH_SHIFT * u32::from(primary - 1));
    }
    if secondary > 0 {
        n_skip_bytes += 1u64 << (EMDF_LENGTH_SHIFT * u32::from(secondary - 1));
    }
    c.skip_bytes(n_skip_bytes, what)
}

/// `content_type()` (ETSI TS 103 190-1 §4.2.3.7, Table 10): `content_classifier`
/// and the optional language tag. Only `content_classifier` is retained; the
/// language tag bytes are consumed (a serialised tag is 17 bits of a
/// chunk header and payload and carries no classifier).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4ContentType {
    pub(super) content_classifier: u8,
}

/// Bits of `content_classifier` (Table 10 / 6.3.2.10.8.1).
const CONTENT_CLASSIFIER_BITS: u32 = 3;
/// `n_language_tag_bytes` width (Table 10).
const LANGUAGE_TAG_BYTES_BITS: u32 = 6;
/// `language_tag_chunk` width of the serialised form (`b_start_tag` is 1 bit).
const LANGUAGE_TAG_CHUNK_BITS: u32 = 16;

impl Ac4ContentType {
    /// Parse `content_type()` (Table 10).
    pub(super) fn parse(c: &mut Cursor<'_>) -> Result<Self> {
        let content_classifier = c.u8(CONTENT_CLASSIFIER_BITS, "content_classifier")?;
        if c.flag("b_language_indicator")? {
            if c.flag("b_serialized_language_tag")? {
                let _ = c.flag("b_start_tag")?;
                let _ = c.bits(LANGUAGE_TAG_CHUNK_BITS, "language_tag_chunk")?;
            } else {
                let n = c.u8(LANGUAGE_TAG_BYTES_BITS, "n_language_tag_bytes")?;
                for _ in 0..n {
                    let _ = c.bits(u8::BITS, "language_tag_bytes")?;
                }
            }
        }
        Ok(Self { content_classifier })
    }
}
