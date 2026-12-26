//! Element syntax of `ac4_toc()` (ETSI TS 103 190-2 V1.3.1 §6.2.1) and the
//! `ac4_toc` sub-elements it calls from ETSI TS 103 190-1 V1.4.1 §4.2.3.
//!
//! `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-ac4-toc.md` §6.2.1.1
//! to §6.2.1.14; `private/specs-md/etsi_ts_103_190_1_v01.04.01_ac4_part1.md`
//! §4.2.2, §4.2.3 and §4.2.14.15.

use super::Context;
use super::bit::{Cursor, Extended, InlineBytes, Sink, ensure, inconsistent};
use crate::error::Result;

/// `bitstream_version`: 2 bits, extended by `variable_bits(2)` (§6.2.1.1).
const BITSTREAM_VERSION: Extended = Extended::new(2, 2);
/// `sequence_counter` (§6.2.1.1).
const SEQUENCE_COUNTER_BITS: u32 = 10;
/// `wait_frames` and the `br_code` that follows when it is > 0.
const WAIT_FRAMES_BITS: u32 = 3;
const BR_CODE_BITS: u32 = 2;
/// `fs_index`, `frame_rate_index`.
const FS_INDEX_BITS: u32 = 1;
const FRAME_RATE_INDEX_BITS: u32 = 4;
/// `payload_base_minus1`: 5 bits, extended by `variable_bits(3)`.
const PAYLOAD_BASE_MINUS1: Extended = Extended::new(5, 3);
/// `n_presentations = variable_bits(2) + 2` (§6.2.1.1).
const N_PRESENTATIONS_EXTENSION: u32 = 2;
const N_PRESENTATIONS_BASE: u64 = 2;
/// `short_program_id` and `program_uuid` (§6.2.1.1).
const SHORT_PROGRAM_ID_BITS: u32 = 16;
const PROGRAM_UUID_BYTES: usize = 16;
/// Every `substream_index`: 2 bits, extended by `variable_bits(2)`.
const SUBSTREAM_INDEX: Extended = Extended::new(2, 2);
/// `emdf_info()` `emdf_version` and `key_id` (TS 103 190-1 §4.2.3.5).
const EMDF_VERSION: Extended = Extended::new(2, 2);
const KEY_ID: Extended = Extended::new(3, 3);
/// `emdf_reserved()` (TS 103 190-1 §4.2.14.15, Table 80): a 2-bit length code
/// names no bytes at 0, and `1 << (2 * (code - 1))` bytes above it.
const EMDF_LENGTH_BITS: u32 = 2;
const EMDF_RESERVED_LENGTHS: [u8; 4] = [0, 1, 4, 16];
/// The longest of [`EMDF_RESERVED_LENGTHS`].
const EMDF_RESERVED_LONGEST: usize = 16;

/// Read a `substream_index`.
pub(super) fn read_substream_index(c: &mut Cursor<'_>, what: &'static str) -> Result<u32> {
    c.extended(SUBSTREAM_INDEX, what)
}

/// Write a `substream_index`.
pub(super) fn write_substream_index(w: &mut Sink, index: u32, what: &'static str) -> Result<()> {
    w.extended(index, SUBSTREAM_INDEX, what)
}

fn narrow(value: u32, what: &'static str) -> Result<u8> {
    u8::try_from(value)
        .map_err(|_| inconsistent(what, u64::from(value), "the extended value exceeds 255"))
}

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

impl Ac4TocHeader {
    /// Parse the fixed part of `ac4_toc()` (§6.2.1.1 up to and including
    /// `payload_base`).
    pub(super) fn parse(c: &mut Cursor<'_>) -> Result<Self> {
        let bitstream_version = narrow(
            c.extended(BITSTREAM_VERSION, "bitstream_version")?,
            "bitstream_version",
        )?;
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
            let n = c.variable_bits(N_PRESENTATIONS_EXTENSION, "n_presentations")?
                + N_PRESENTATIONS_BASE;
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
        let payload_base = if c.flag("b_payload_base")? {
            u64::from(c.extended(PAYLOAD_BASE_MINUS1, "payload_base")?) + 1
        } else {
            0
        };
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

    pub(super) fn context(&self) -> Context {
        Context {
            bitstream_version: self.bitstream_version,
            fs_index: self.fs_index,
            frame_rate_index: self.frame_rate_index,
        }
    }

    /// Write what [`Self::parse`] reads, for a TOC of `n_presentations`.
    pub(super) fn write(&self, w: &mut Sink, n_presentations: usize) -> Result<()> {
        ensure(
            usize::from(self.n_presentations) == n_presentations,
            "n_presentations",
            "the count is not the number of presentations",
        )?;
        w.extended(
            u32::from(self.bitstream_version),
            BITSTREAM_VERSION,
            "bitstream_version",
        )?;
        w.bits(
            u64::from(self.sequence_counter),
            SEQUENCE_COUNTER_BITS,
            "sequence_counter",
        )?;
        w.flag(self.wait_frames.is_some(), "b_wait_frames")?;
        if let Some(wait_frames) = self.wait_frames {
            w.bits(u64::from(wait_frames), WAIT_FRAMES_BITS, "wait_frames")?;
        }
        ensure(
            self.br_code.is_some() == self.wait_frames.is_some_and(|n| n > 0),
            "br_code",
            "br_code is present exactly when wait_frames is above 0",
        )?;
        if let Some(br_code) = self.br_code {
            w.bits(u64::from(br_code), BR_CODE_BITS, "br_code")?;
        }
        w.bits(u64::from(self.fs_index), FS_INDEX_BITS, "fs_index")?;
        w.bits(
            u64::from(self.frame_rate_index),
            FRAME_RATE_INDEX_BITS,
            "frame_rate_index",
        )?;
        w.flag(self.b_iframe_global, "b_iframe_global")?;
        w.flag(self.b_single_presentation, "b_single_presentation")?;
        if self.b_single_presentation {
            ensure(
                n_presentations == 1,
                "n_presentations",
                "b_single_presentation needs one presentation",
            )?;
        } else {
            w.flag(n_presentations > 0, "b_more_presentations")?;
            if n_presentations > 0 {
                let more = (n_presentations as u64)
                    .checked_sub(N_PRESENTATIONS_BASE)
                    .ok_or_else(|| {
                        inconsistent(
                            "n_presentations",
                            1,
                            "one presentation needs b_single_presentation",
                        )
                    })?;
                w.variable_bits(more, N_PRESENTATIONS_EXTENSION, "n_presentations")?;
            }
        }
        w.flag(self.payload_base > 0, "b_payload_base")?;
        if let Some(minus1) = self.payload_base.checked_sub(1) {
            let minus1 = u32::try_from(minus1)
                .map_err(|_| inconsistent("payload_base", minus1, "payload_base is too large"))?;
            w.extended(minus1, PAYLOAD_BASE_MINUS1, "payload_base")?;
        }
        Ok(())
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

    /// Write what [`Self::parse`] reads.
    pub(super) fn write(program_id: Option<&Self>, w: &mut Sink) -> Result<()> {
        w.flag(program_id.is_some(), "b_program_id")?;
        let Some(id) = program_id else { return Ok(()) };
        w.bits(
            u64::from(id.short_program_id),
            SHORT_PROGRAM_ID_BITS,
            "short_program_id",
        )?;
        w.flag(id.program_uuid.is_some(), "b_program_uuid_present")?;
        match &id.program_uuid {
            Some(uuid) => w.bytes(uuid, "program_uuid"),
            None => Ok(()),
        }
    }
}

toc_getters!(Ac4ProgramId {
    short_program_id -> u16, "`short_program_id` (§6.2.1.1).";
    program_uuid -> Option<[u8; PROGRAM_UUID_BYTES]>, "`program_uuid` (§6.2.1.1), present when `b_program_uuid_present` is set.";
});

/// `emdf_info()` (ETSI TS 103 190-1 §4.2.3.5, Table 8): the EMDF version and
/// key id, the substream that carries the EMDF payloads, and the reserved data
/// of `emdf_reserved()` (§4.2.14.15, Table 80).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4EmdfInfo {
    pub(super) emdf_version: u8,
    pub(super) key_id: u16,
    pub(super) payloads_substream_index: Option<u32>,
    pub(super) reserved_primary: InlineBytes<EMDF_RESERVED_LONGEST>,
    pub(super) reserved_secondary: InlineBytes<EMDF_RESERVED_LONGEST>,
}

impl Ac4EmdfInfo {
    /// Parse `emdf_info()`. `what` names the enclosing element for errors.
    pub(super) fn parse(c: &mut Cursor<'_>, what: &'static str) -> Result<Self> {
        let emdf_version = narrow(c.extended(EMDF_VERSION, "emdf_version")?, "emdf_version")?;
        let key_id = u16::from(narrow(c.extended(KEY_ID, "key_id")?, "key_id")?);
        let payloads_substream_index = if c.flag("b_emdf_payloads_substream_info")? {
            Some(read_substream_index(c, "emdf substream_index")?)
        } else {
            None
        };
        let primary = c.u8(EMDF_LENGTH_BITS, "n_skip_bytes_length_primary")?;
        let secondary = c.u8(EMDF_LENGTH_BITS, "n_skip_bytes_length_secondary")?;
        Ok(Self {
            emdf_version,
            key_id,
            payloads_substream_index,
            reserved_primary: read_emdf_reserved(c, primary, what)?,
            reserved_secondary: read_emdf_reserved(c, secondary, what)?,
        })
    }

    /// Write what [`Self::parse`] reads.
    pub(super) fn write(&self, w: &mut Sink) -> Result<()> {
        w.extended(u32::from(self.emdf_version), EMDF_VERSION, "emdf_version")?;
        w.extended(u32::from(self.key_id), KEY_ID, "key_id")?;
        w.flag(
            self.payloads_substream_index.is_some(),
            "b_emdf_payloads_substream_info",
        )?;
        if let Some(index) = self.payloads_substream_index {
            write_substream_index(w, index, "emdf substream_index")?;
        }
        let runs = [self.reserved_primary(), self.reserved_secondary()];
        for run in runs {
            let code = EMDF_RESERVED_LENGTHS
                .iter()
                .position(|len| usize::from(*len) == run.len())
                .ok_or_else(|| {
                    inconsistent(
                        "emdf_reserved",
                        run.len() as u64,
                        "a reserved run is 0, 1, 4 or 16 bytes",
                    )
                })?;
            w.bits(code as u64, EMDF_LENGTH_BITS, "n_skip_bytes_length")?;
        }
        for run in runs {
            w.bytes(run, "emdf_reserved")?;
        }
        Ok(())
    }

    /// The bytes of `emdf_reserved()` that `n_skip_bytes_length_primary`
    /// counts: 0, 1, 4 or 16 of them.
    #[must_use]
    pub fn reserved_primary(&self) -> &[u8] {
        self.reserved_primary.as_slice()
    }

    /// The bytes of `emdf_reserved()` that `n_skip_bytes_length_secondary`
    /// counts: 0, 1, 4 or 16 of them, after the primary ones.
    #[must_use]
    pub fn reserved_secondary(&self) -> &[u8] {
        self.reserved_secondary.as_slice()
    }
}

fn read_emdf_reserved(
    c: &mut Cursor<'_>,
    code: u8,
    what: &'static str,
) -> Result<InlineBytes<EMDF_RESERVED_LONGEST>> {
    let len = EMDF_RESERVED_LENGTHS
        .get(usize::from(code))
        .copied()
        .unwrap_or(0);
    InlineBytes::read(c, len, what)
}

toc_getters!(Ac4EmdfInfo {
    emdf_version -> u8, "`emdf_version` (§4.2.3.5).";
    key_id -> u16, "`key_id` (§4.2.3.5).";
    payloads_substream_index -> Option<u32>, "`substream_index` of `emdf_payloads_substream_info()` (§4.2.3.10), present when `b_emdf_payloads_substream_info` is set.";
});

/// Bits of `content_classifier` (Table 10 / 6.3.2.10.8.1).
const CONTENT_CLASSIFIER_BITS: u32 = 3;
/// `n_language_tag_bytes` width (Table 10) and its largest value.
const LANGUAGE_TAG_BYTES_BITS: u32 = 6;
const LANGUAGE_TAG_LONGEST: usize = 63;
/// `language_tag_chunk` width of the serialised form (`b_start_tag` is 1 bit).
const LANGUAGE_TAG_CHUNK_BITS: u32 = 16;

/// `content_type()` (ETSI TS 103 190-1 §4.2.3.7, Table 10): `content_classifier`
/// and the optional language tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4ContentType {
    pub(super) content_classifier: u8,
    pub(super) language_tag: Option<Ac4LanguageTag>,
}

/// The language tag of a [`Ac4ContentType`] (Table 10): whole, or one 16-bit
/// chunk of a tag that is spread over several frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4LanguageTag {
    pub(super) form: LanguageTagForm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub(super) enum LanguageTagForm {
    Whole(InlineBytes<LANGUAGE_TAG_LONGEST>),
    Chunk { b_start_tag: bool, chunk: u16 },
}

impl Ac4LanguageTag {
    /// `language_tag_bytes`, up to 63 of them, when the tag is whole.
    #[must_use]
    pub fn bytes(&self) -> Option<&[u8]> {
        match &self.form {
            LanguageTagForm::Whole(bytes) => Some(bytes.as_slice()),
            LanguageTagForm::Chunk { .. } => None,
        }
    }

    /// `b_start_tag`, when the tag is sent in chunks: this chunk is the first.
    #[must_use]
    pub fn b_start_tag(&self) -> Option<bool> {
        match self.form {
            LanguageTagForm::Whole(_) => None,
            LanguageTagForm::Chunk { b_start_tag, .. } => Some(b_start_tag),
        }
    }

    /// `language_tag_chunk`, when the tag is sent in chunks.
    #[must_use]
    pub fn chunk(&self) -> Option<u16> {
        match self.form {
            LanguageTagForm::Whole(_) => None,
            LanguageTagForm::Chunk { chunk, .. } => Some(chunk),
        }
    }
}

impl Ac4ContentType {
    /// Parse `b_content_type` and the `content_type()` it announces.
    pub(super) fn parse_optional(c: &mut Cursor<'_>) -> Result<Option<Self>> {
        if !c.flag("b_content_type")? {
            return Ok(None);
        }
        let content_classifier = c.u8(CONTENT_CLASSIFIER_BITS, "content_classifier")?;
        let language_tag = if !c.flag("b_language_indicator")? {
            None
        } else if c.flag("b_serialized_language_tag")? {
            Some(LanguageTagForm::Chunk {
                b_start_tag: c.flag("b_start_tag")?,
                chunk: c.u16(LANGUAGE_TAG_CHUNK_BITS, "language_tag_chunk")?,
            })
        } else {
            let n = c.u8(LANGUAGE_TAG_BYTES_BITS, "n_language_tag_bytes")?;
            Some(LanguageTagForm::Whole(InlineBytes::read(
                c,
                n,
                "language_tag_bytes",
            )?))
        };
        Ok(Some(Self {
            content_classifier,
            language_tag: language_tag.map(|form| Ac4LanguageTag { form }),
        }))
    }

    /// Write what [`Self::parse_optional`] reads.
    pub(super) fn write_optional(content_type: Option<&Self>, w: &mut Sink) -> Result<()> {
        w.flag(content_type.is_some(), "b_content_type")?;
        let Some(ct) = content_type else {
            return Ok(());
        };
        w.bits(
            u64::from(ct.content_classifier),
            CONTENT_CLASSIFIER_BITS,
            "content_classifier",
        )?;
        w.flag(ct.language_tag.is_some(), "b_language_indicator")?;
        match ct.language_tag.map(|tag| tag.form) {
            None => Ok(()),
            Some(LanguageTagForm::Chunk { b_start_tag, chunk }) => {
                w.flag(true, "b_serialized_language_tag")?;
                w.flag(b_start_tag, "b_start_tag")?;
                w.bits(
                    u64::from(chunk),
                    LANGUAGE_TAG_CHUNK_BITS,
                    "language_tag_chunk",
                )
            }
            Some(LanguageTagForm::Whole(bytes)) => {
                let bytes = bytes.as_slice();
                w.flag(false, "b_serialized_language_tag")?;
                w.bits(
                    bytes.len() as u64,
                    LANGUAGE_TAG_BYTES_BITS,
                    "n_language_tag_bytes",
                )?;
                w.bytes(bytes, "language_tag_bytes")
            }
        }
    }
}

toc_getters!(Ac4ContentType {
    content_classifier -> u8, "`content_classifier` (Table 10; Table 54 of TS 103 190-2 maps it to a substream type when `presentation_config == 5`).";
    language_tag -> Option<Ac4LanguageTag>, "The language tag, present when `b_language_indicator` is set.";
});
