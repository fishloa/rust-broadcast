//! H.266/VVC syntax: the sequence parameter set, picture parameter set,
//! picture header and slice header as models that keep every field, with
//! byte-exact serialization.
//!
//! Syntax citations (private tree):
//! - `private/specs-verified/mpeg/transmux/codec/vvc-h266.md`: the SPS subset
//!   the transmux IR reads (`seq_parameter_set_rbsp()`, §7.3.2.4;
//!   `profile_tier_level()`, §7.3.3.1; `vvcC`, ISO/IEC 14496-15:2022 §11).
//! - ITU-T H.266 (01/2026) held at `private/specs/itu_t_h266_vvc.pdf`:
//!   §7.3.1.2 NAL unit header, §7.3.2.3 `video_parameter_set_rbsp()`,
//!   §7.3.2.4 `seq_parameter_set_rbsp()`, §7.3.2.5
//!   `pic_parameter_set_rbsp()`, §7.3.2.7/§7.3.2.8
//!   `picture_header_structure()`, §7.3.7 `slice_header()`, §7.3.8
//!   `pred_weight_table()`, §7.3.9 `ref_pic_lists()`, §7.3.10
//!   `ref_pic_list_struct()`, §7.3.4 `dpb_parameters()`, §7.3.5 timing and
//!   HRD parameters, §7.3.3.1 `profile_tier_level()`, §7.3.3.2
//!   `general_constraints_info()`, §6.5.1 tile and slice derivation
//!   (equations 14-21), §7.4.3.2.1 `NumExtraPhBits`/`NumExtraShBits`
//!   (equations 41-42).
//! - `vui_payload(payloadSize)` (§7.3.2.21) is H.274 text, which is not held:
//!   the payload is kept as the bytes the syntax declares.

pub mod pps;
pub mod ps;
pub mod slice;
#[cfg(test)]
mod tests;
pub use pps::VvcPps;
pub use ps::VvcProfileTierLevel;
pub use ps::VvcSequenceParameterSet;
pub use ps::VvcSpsHeader;
pub use ps::VvcVideoParameterSet;
pub use slice::{VvcPictureHeader, VvcSliceHeader, VvcSliceHeaderLen, vvc_slice_header_len};

use crate::error::{Error, Result};
use crate::id_table::IdTable;
use crate::nal::{HEVC_NAL_HEADER_LEN, NalCodec, nal_unit_type};
use alloc::vec::Vec;

// Field widths of the syntax elements, as their descriptors state.
const PPS_PIC_PARAMETER_SET_ID_BITS: usize = 6;
const PPS_SEQ_PARAMETER_SET_ID_BITS: usize = 4;

/// The SPS, PPS and picture headers a VVC stream has shown, by id, for
/// locating slice headers: feed it every NAL unit of the stream with
/// [`observe_nal`](Self::observe_nal) and ask
/// [`slice_header_len`](Self::slice_header_len) for VCL NAL units.
#[derive(Debug, Default)]
pub struct VvcParamSets {
    sps: IdTable<VvcSequenceParameterSet>,
    pps: IdTable<VvcPps>,
    ph: Option<VvcPictureHeader>,
    scratch: Vec<u8>,
}

impl VvcParamSets {
    /// An empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one NAL unit (2-byte header included, the unescaped form of an
    /// Annex B or length-prefixed stream).
    ///
    /// An SPS or PPS replaces the entry of its id; one that fails to decode
    /// removes the entry its id names (when the id is readable) because the
    /// slices that follow refer to content that cannot be read. A picture
    /// header replaces the current picture header; a VCL NAL unit keeps it (a
    /// picture with several slices shares its picture header). Any other NAL
    /// type is ignored.
    pub fn observe_nal(&mut self, nal: &[u8]) {
        let Some(nal_type) = nal_unit_type(NalCodec::Vvc, nal) else {
            return;
        };
        match nal_type {
            15 => {
                if let Ok(sps) = VvcSequenceParameterSet::parse(nal) {
                    let id = sps.sps_seq_parameter_set_id;
                    self.sps.insert(id, sps);
                }
            }
            16 => {
                let sps_id = peek_vvc_pps_sps_id(nal);
                let sps = sps_id.and_then(|id| self.sps.get(&id)).cloned();
                let pps_id = peek_vvc_pps_id(nal);
                match sps {
                    Some(sps) => match VvcPps::parse(nal, &sps) {
                        Ok(pps) => {
                            self.pps.insert(pps.pps_pic_parameter_set_id, pps);
                        }
                        Err(_) => {
                            if let Some(id) = pps_id {
                                self.pps.remove(&id);
                            }
                        }
                    },
                    None => {
                        if let Some(id) = pps_id {
                            self.pps.remove(&id);
                        }
                    }
                }
            }
            19 => {
                let pps_id = peek_vvc_ph_pps_id(nal);
                let found = pps_id.and_then(|id| {
                    let pps = self.pps.get(&id)?;
                    let sps = self.sps.get(&pps.pps_seq_parameter_set_id)?;
                    VvcPictureHeader::parse(nal, sps, pps).ok()
                });
                self.ph = found;
            }
            _ => {}
        }
    }

    /// [`vvc_slice_header_len`] against the cached parameter sets and the
    /// current picture header; a slice whose PPS or SPS has not been observed
    /// is [`Error::InvalidInput`].
    pub fn slice_header_len(
        &mut self,
        nal: &[u8],
        max_header_bytes: usize,
    ) -> Result<VvcSliceHeaderLen> {
        let pps_id = match peek_vvc_slice_inline_pps_id(nal) {
            PeekedSlice::Inline(id) => Some(id),
            PeekedSlice::NotInline => self.ph.as_ref().map(|ph| ph.ph_pic_parameter_set_id),
            PeekedSlice::Unreadable => None,
        }
        .ok_or(Error::InvalidInput(
            "VVC slice header has no picture header or readable PPS id",
        ))?;
        let pps = self
            .pps
            .get(&pps_id)
            .cloned()
            .ok_or(Error::InvalidInput("VVC slice refers to an unseen PPS"))?;
        let sps = self
            .sps
            .get(&pps.pps_seq_parameter_set_id)
            .cloned()
            .ok_or(Error::InvalidInput("VVC slice refers to an unseen SPS"))?;
        let mut scratch = core::mem::take(&mut self.scratch);
        let ph = if peek_vvc_slice_has_inline_ph(nal) {
            None
        } else {
            self.ph.clone()
        };
        let result =
            vvc_slice_header_len(nal, &sps, &pps, ph.as_ref(), max_header_bytes, &mut scratch);
        self.scratch = scratch;
        result
    }
}

fn peek_vvc_pps_fields(nal: &[u8]) -> Option<(u64, u64)> {
    let end = nal.len().min(HEVC_NAL_HEADER_LEN + PEEK_BYTES);
    let mut r = crate::bitreader::BitReader::with_unescape_prefix(
        nal.get(HEVC_NAL_HEADER_LEN..end)?,
        "VVC PPS",
    )
    .ok()?;
    let pps_id = r
        .read_bits(PPS_PIC_PARAMETER_SET_ID_BITS, "pps_pic_parameter_set_id")
        .ok()?;
    let sps_id = r
        .read_bits(PPS_SEQ_PARAMETER_SET_ID_BITS, "pps_seq_parameter_set_id")
        .ok()?;
    Some((pps_id, sps_id))
}

fn peek_vvc_pps_id(nal: &[u8]) -> Option<u8> {
    peek_vvc_pps_fields(nal).map(|(pps_id, _)| pps_id as u8)
}

fn peek_vvc_pps_sps_id(nal: &[u8]) -> Option<u8> {
    peek_vvc_pps_fields(nal).map(|(_, sps_id)| sps_id as u8)
}

fn peek_vvc_ph_pps_id(nal: &[u8]) -> Option<u8> {
    let end = nal.len().min(HEVC_NAL_HEADER_LEN + PEEK_BYTES);
    let mut r = crate::bitreader::BitReader::with_unescape_prefix(
        nal.get(HEVC_NAL_HEADER_LEN..end)?,
        "VVC PH",
    )
    .ok()?;
    let gdr_or_irap = r.read_flag("ph_gdr_or_irap_pic_flag").ok()?;
    let _non_ref = r.read_flag("ph_non_ref_pic_flag").ok()?;
    if gdr_or_irap {
        r.read_flag("ph_gdr_pic_flag").ok()?;
    }
    let _inter = r.read_flag("ph_inter_slice_allowed_flag").ok()?;
    let id = r.read_ue("ph_pic_parameter_set_id").ok()?;
    u8::try_from(id).ok()
}

/// What the first bit of a VVC slice header says.
enum PeekedSlice {
    Inline(u8),
    NotInline,
    Unreadable,
}

fn peek_vvc_slice_has_inline_ph(nal: &[u8]) -> bool {
    let end = nal.len().min(HEVC_NAL_HEADER_LEN + PEEK_BYTES);
    let Ok(mut r) = crate::bitreader::BitReader::with_unescape_prefix(
        nal.get(HEVC_NAL_HEADER_LEN..end).unwrap_or(&[]),
        "VVC slice header",
    ) else {
        return false;
    };
    r.read_flag("sh_picture_header_in_slice_header_flag")
        .unwrap_or(false)
}

fn peek_vvc_slice_inline_pps_id(nal: &[u8]) -> PeekedSlice {
    let end = nal.len().min(HEVC_NAL_HEADER_LEN + PEEK_BYTES);
    let Some(body) = nal.get(HEVC_NAL_HEADER_LEN..end) else {
        return PeekedSlice::Unreadable;
    };
    let Ok(mut r) = crate::bitreader::BitReader::with_unescape_prefix(body, "VVC slice header")
    else {
        return PeekedSlice::Unreadable;
    };
    let Ok(inline) = r.read_flag("sh_picture_header_in_slice_header_flag") else {
        return PeekedSlice::Unreadable;
    };
    if !inline {
        return PeekedSlice::NotInline;
    }
    let gdr_or_irap = match r.read_flag("ph_gdr_or_irap_pic_flag") {
        Ok(v) => v,
        Err(_) => return PeekedSlice::Unreadable,
    };
    if r.read_flag("ph_non_ref_pic_flag").is_err() {
        return PeekedSlice::Unreadable;
    }
    if gdr_or_irap && r.read_flag("ph_gdr_pic_flag").is_err() {
        return PeekedSlice::Unreadable;
    }
    let inter = match r.read_flag("ph_inter_slice_allowed_flag") {
        Ok(v) => v,
        Err(_) => return PeekedSlice::Unreadable,
    };
    if inter && r.read_flag("ph_intra_slice_allowed_flag").is_err() {
        return PeekedSlice::Unreadable;
    }
    match r
        .read_ue("ph_pic_parameter_set_id")
        .ok()
        .and_then(|id| u8::try_from(id).ok())
    {
        Some(id) => PeekedSlice::Inline(id),
        None => PeekedSlice::Unreadable,
    }
}

/// Bytes of the beginning of a VVC PPS a peek reads.
const PEEK_BYTES: usize = 16;
const _: () = assert!(HEVC_NAL_HEADER_LEN <= PEEK_BYTES);
