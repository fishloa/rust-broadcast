//! The NAL-unit video sample-entry boxes beyond the base AVC/HEVC/VVC
//! configurations — ISO/IEC 14496-15:2010, :2017 and :2022.
//!
//! - `seib`, `vsib`, `3sib`: one scalability information SEI NAL unit for an
//!   SVC, MVC or MVD stream (2010 A.6.3.1.2 / 2017 7.6.3.2.2).
//! - `qlif`: the SVC metadata entry's priority layers, and `svmC`: its
//!   statement configuration with the overall statement (2010 Annex D.3.2).
//! - `hvtC`: an HEVC tile track's tier and level (2017 10.5.2.2).
//! - `lhvC`: the layered-HEVC decoder configuration record (2017 9.4.3).
//! - `trif`: the tile region sample group entry (2017 10.3.2).
//! - `vvnC`: the NAL length size of a VVC subpicture or non-VCL track
//!   (14496-15:2022).
//!
//! Sources: `private/specs-verified/mpeg/isobmff/iso-iec-14496-15-2010.md`
//! (A.6.3.1.2, D.3.2), `private/specs-verified/mpeg/isobmff/iso-iec-14496-15-2017-tiles-lhevc.md`
//! (7.6.3.2.2, 9.4.3, 10.5.2.2), each cross-checked against the MPEG
//! FileFormatConformance machine-readable syntax in
//! `third_party/mpeg-ff-conformance/data/standard_features/14496-15/boxes.json`
//! (`MPEGGroup/FileFormatConformance`, Clear BSD), which is also the only held
//! source for `vvnC` (ISO/IEC 14496-15:2022). The `svmC` overall statement is
//! the 2010 text's; the conformance syntax stops before it.
//!
//! ISO/IEC 14496-15:2022 (sixth edition, 2022-10) and :2024 (seventh edition) are published; their text is not held, only
//! the publisher's previews (`private/specs/publisher-previews/iso_iec_14496-15_2022_ed6_preview.pdf`,
//! `..._2024_ed7_preview.pdf`: cover and table of contents). What the 2022 boxes in this crate rest on is the
//! conformance syntax and real files, not the standard's text.
//!
//! Every reserved field is carried as read and any bytes after the syntax are
//! kept verbatim, so a rewritten box is byte-identical.

use alloc::vec::Vec;
use broadcast_core::bits::{BitReader, BitWriter};
use broadcast_core::len::need_out;
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_support::OpaqueBox;
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len, parse_box,
};
use crate::error::{Error, Result};
use crate::hevc_config::{nal_arrays_len, parse_nal_arrays, write_nal_arrays};
use crate::nalu_substream::{body_of, emit};
use crate::nalu_types::HevcNalArray;

/// `seib`.
pub const SEIB: [u8; BOX_TYPE_SIZE] = *b"seib";
/// `vsib`.
pub const VSIB: [u8; BOX_TYPE_SIZE] = *b"vsib";
/// `3sib`.
pub const MVD_SIB: [u8; BOX_TYPE_SIZE] = *b"3sib";
/// `qlif`.
pub const QLIF: [u8; BOX_TYPE_SIZE] = *b"qlif";
/// `svmC`.
pub const SVMC: [u8; BOX_TYPE_SIZE] = *b"svmC";
/// `hvtC`.
pub const HVTC: [u8; BOX_TYPE_SIZE] = *b"hvtC";
/// `lhvC`.
pub const LHVC: [u8; BOX_TYPE_SIZE] = *b"lhvC";
/// `vvnC`.
pub const VVNC: [u8; BOX_TYPE_SIZE] = *b"vvnC";

const U8_LEN: usize = 1;
/// FullBox `flags` is a 24-bit field.
const FLAGS_BITS: u32 = u8::BITS * 3;
const U16_LEN: usize = core::mem::size_of::<u16>();
const U32_LEN: usize = core::mem::size_of::<u32>();
/// `profile_level_idc` is a 24-bit field.
const PROFILE_LEVEL_BITS: u32 = 24;
const PROFILE_LEVEL_LEN: usize = 3;
/// One `qlif` layer: `pr_layer`, `profile_level_idc`, two rates.
const QLIF_LAYER_LEN: usize = U8_LEN + PROFILE_LEVEL_LEN + U32_LEN + U32_LEN;
/// `svmC`'s four leading bytes after the FullBox header.
const SVMC_HEAD_LEN: usize = 4;
/// A statement type at or above this carries a 32-bit length; below it (and
/// above 0) an 8-bit length (2010 D.3.2).
const LONG_STATEMENT_TYPE: u8 = 192;
/// `hvtC`'s record: version, reserved(7)+tier(1), level, reserved(8).
const HVTC_RECORD_LEN: usize = 4;
const HVTC_RESERVED_BITS: u32 = 7;
/// `lhvC` field widths ahead of `numOfArrays` (2017 9.4.3).
const LHVC_RESERVED_4_BITS: u32 = 4;
const LHVC_MIN_SPATIAL_BITS: u32 = 12;
const LHVC_RESERVED_6_BITS: u32 = 6;
const LHVC_PARALLELISM_BITS: u32 = 2;
const LHVC_RESERVED_2_BITS: u32 = 2;
const LHVC_TEMPORAL_LAYERS_BITS: u32 = 3;
const LHVC_LENGTH_SIZE_BITS: u32 = 2;
/// `configurationVersion` plus the three packed field bytes and
/// `numOfArrays`.
const LHVC_HEAD_LEN: usize = U8_LEN + U16_LEN + U8_LEN + U8_LEN + U8_LEN;
/// `vvnC`: reserved(6) + `LengthSizeMinusOne`(2).
const VVNC_RESERVED_BITS: u32 = 6;
const VVNC_LENGTH_SIZE_BITS: u32 = 2;

fn bit_err(what: &'static str) -> impl Fn(broadcast_core::bits::BitError) -> Error {
    move |_| Error::InvalidInput(what)
}

fn narrow8(value: u64) -> u8 {
    value.to_be_bytes()[core::mem::size_of::<u64>() - 1]
}

fn split_full(body: &[u8], what: &'static str) -> Result<(u8, u32)> {
    broadcast_core::len::need_in(body, FULLBOX_EXTRA_SIZE, what)?;
    Ok((body[0], Reader::at(body, 1).u24("u24 field")?))
}

fn write_full(out: &mut [u8], version: u8, flags: u32) -> Result<usize> {
    need_out(out, FULLBOX_EXTRA_SIZE, "write_full")?;
    broadcast_core::len::fit_bits(u64::from(flags), FLAGS_BITS, "FullBox flags")?;
    out[0] = version;
    out[1..FULLBOX_EXTRA_SIZE].copy_from_slice(&flags.to_be_bytes()[1..]);
    Ok(FULLBOX_EXTRA_SIZE)
}

fn put(out: &mut [u8], at: usize, bytes: &[u8]) -> Result<usize> {
    need_out(out, at + bytes.len(), "put")?;
    out[at..at + bytes.len()].copy_from_slice(bytes);
    Ok(at + bytes.len())
}

macro_rules! box_impls {
    ($ty:ty) => {
        impl<'a> Parse<'a> for $ty {
            type Error = Error;
            fn parse(bytes: &'a [u8]) -> Result<Self> {
                let fourcc = parse_box(bytes)?.0.four_cc();
                Self::parse_typed(fourcc, body_of(bytes, &fourcc, "box type")?)
            }
        }

        impl Serialize for $ty {
            type Error = Error;
            fn serialized_len(&self) -> usize {
                box_len(BOX_HEADER_MIN_SIZE + self.body_len())
            }
            fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
                emit(buf, &self.box_type(), self.body_len(), |out| {
                    self.serialize_body(out)
                })
            }
        }
    };
}

// ---------------------------------------------------------------------------
// seib / vsib / 3sib
// ---------------------------------------------------------------------------

/// Which scalability information SEI box a [`ScalabilityInformationSeiBox`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ScalabilitySeiKind {
    /// `seib`: an SVC scalability information SEI message (ISO/IEC 14496-10 Annex G).
    Svc,
    /// `vsib`: an MVC view scalability information SEI message (Annex H).
    Mvc,
    /// `3sib`: an MVD scalability information SEI message.
    Mvd,
}

impl ScalabilitySeiKind {
    /// The box type.
    #[must_use]
    pub const fn fourcc(self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Svc => SEIB,
            Self::Mvc => VSIB,
            Self::Mvd => MVD_SIB,
        }
    }

    /// The kind a box type names.
    #[must_use]
    pub const fn from_fourcc(fourcc: [u8; BOX_TYPE_SIZE]) -> Option<Self> {
        match &fourcc {
            b"seib" => Some(Self::Svc),
            b"vsib" => Some(Self::Mvc),
            b"3sib" => Some(Self::Mvd),
            _ => None,
        }
    }

    /// The box type as text, per the #204 label convention.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Svc => "seib",
            Self::Mvc => "vsib",
            Self::Mvd => "3sib",
        }
    }
}

broadcast_core::impl_spec_display!(ScalabilitySeiKind);

/// `seib`/`vsib`/`3sib`: the whole box body is one SEI NAL unit carrying only
/// the scalability information SEI message.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ScalabilityInformationSeiBox {
    kind: ScalabilitySeiKind,
    sei_nal_unit: Vec<u8>,
}

impl ScalabilityInformationSeiBox {
    /// Build one from its kind and SEI NAL unit.
    #[must_use]
    pub fn new(kind: ScalabilitySeiKind, sei_nal_unit: Vec<u8>) -> Self {
        Self { kind, sei_nal_unit }
    }

    /// Which of the three boxes this is.
    #[must_use]
    pub const fn kind(&self) -> ScalabilitySeiKind {
        self.kind
    }

    /// The SEI NAL unit (`scalinfosei`/`mvcscalinfosei`/`mvdscalinfosei`).
    #[must_use]
    pub fn sei_nal_unit(&self) -> &[u8] {
        &self.sei_nal_unit
    }

    const fn box_type(&self) -> [u8; BOX_TYPE_SIZE] {
        self.kind.fourcc()
    }

    fn body_len(&self) -> usize {
        self.sei_nal_unit.len()
    }

    fn parse_typed(fourcc: [u8; BOX_TYPE_SIZE], body: &[u8]) -> Result<Self> {
        let kind = ScalabilitySeiKind::from_fourcc(fourcc)
            .ok_or(Error::InvalidInput("not a scalability information SEI box"))?;
        Ok(Self::new(kind, body.to_vec()))
    }

    fn serialize_body(&self, out: &mut [u8]) -> Result<usize> {
        put(out, 0, &self.sei_nal_unit)
    }
}

box_impls!(ScalabilityInformationSeiBox);

// ---------------------------------------------------------------------------
// qlif
// ---------------------------------------------------------------------------

/// One priority layer of a [`SvcPriorityLayerInfoBox`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PriorityLayer {
    pr_layer: u8,
    profile_level_idc: u32,
    max_bitrate: u32,
    avg_bitrate: u32,
}

impl PriorityLayer {
    /// Build one layer; `profile_level_idc` is a 24-bit field.
    ///
    /// # Errors
    /// `profile_level_idc` is wider than 24 bits.
    pub fn new(
        pr_layer: u8,
        profile_level_idc: u32,
        max_bitrate: u32,
        avg_bitrate: u32,
    ) -> Result<Self> {
        broadcast_core::len::fit_bits(
            u64::from(profile_level_idc),
            PROFILE_LEVEL_BITS,
            "qlif profile_level_idc",
        )?;
        Ok(Self {
            pr_layer,
            profile_level_idc,
            max_bitrate,
            avg_bitrate,
        })
    }

    /// `pr_layer`.
    #[must_use]
    pub const fn pr_layer(&self) -> u8 {
        self.pr_layer
    }

    /// `profile_level_idc` (24 bits).
    #[must_use]
    pub const fn profile_level_idc(&self) -> u32 {
        self.profile_level_idc
    }

    /// `max_bitrate`.
    #[must_use]
    pub const fn max_bitrate(&self) -> u32 {
        self.max_bitrate
    }

    /// `avg_bitrate`.
    #[must_use]
    pub const fn avg_bitrate(&self) -> u32 {
        self.avg_bitrate
    }
}

/// `qlif`: the priority layers an SVC metadata track maps NAL units to
/// (2010 D.3.2, `SVCPriorityLayerInfoBox`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SvcPriorityLayerInfoBox {
    layers: Vec<PriorityLayer>,
    trailing: Vec<u8>,
}

impl SvcPriorityLayerInfoBox {
    /// Build one from its layers.
    #[must_use]
    pub fn new(layers: Vec<PriorityLayer>) -> Self {
        Self {
            layers,
            trailing: Vec::new(),
        }
    }

    /// The layers, in wire order.
    #[must_use]
    pub fn layers(&self) -> &[PriorityLayer] {
        &self.layers
    }

    /// Bytes after the layer loop, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    const fn box_type(&self) -> [u8; BOX_TYPE_SIZE] {
        QLIF
    }

    fn body_len(&self) -> usize {
        U8_LEN + self.layers.len() * QLIF_LAYER_LEN + self.trailing.len()
    }

    fn parse_typed(_: [u8; BOX_TYPE_SIZE], body: &[u8]) -> Result<Self> {
        let mut at = Reader::new(body);
        let count = usize::from(at.u8("qlif pr_layer_num")?);
        let mut layers = Vec::with_capacity(crate::box_support::bounded_entry_count(
            at.remaining(),
            QLIF_LAYER_LEN,
            count,
        ));
        for _ in 0..count {
            let pr_layer = at.u8("qlif pr_layer")?;
            let profile_level_idc = at.u24("qlif profile_level_idc")?;
            let max_bitrate = at.u32("qlif max_bitrate")?;
            let avg_bitrate = at.u32("qlif avg_bitrate")?;
            layers.push(PriorityLayer {
                pr_layer,
                profile_level_idc,
                max_bitrate,
                avg_bitrate,
            });
        }
        Ok(Self {
            layers,
            trailing: at.rest().to_vec(),
        })
    }

    fn serialize_body(&self, out: &mut [u8]) -> Result<usize> {
        let count = broadcast_core::len::fit_u8(self.layers.len(), "qlif pr_layer_num")?;
        let mut at = put(out, 0, &[count])?;
        for layer in &self.layers {
            at = put(out, at, &[layer.pr_layer])?;
            broadcast_core::len::fit_bits(
                u64::from(layer.profile_level_idc),
                PROFILE_LEVEL_BITS,
                "qlif profile_level_idc",
            )?;
            at = put(out, at, &layer.profile_level_idc.to_be_bytes()[U8_LEN..])?;
            at = put(out, at, &layer.max_bitrate.to_be_bytes())?;
            at = put(out, at, &layer.avg_bitrate.to_be_bytes())?;
        }
        put(out, at, &self.trailing)
    }
}

box_impls!(SvcPriorityLayerInfoBox);

// ---------------------------------------------------------------------------
// svmC
// ---------------------------------------------------------------------------

/// One statement (2010 D.3.2 `statement(0, 0)`): a type byte, a length whose
/// width the type selects, and the body.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MetadataStatement {
    statement_type: u8,
    body: Vec<u8>,
}

impl MetadataStatement {
    /// Build one; a type of 0 is the empty statement and carries no body.
    ///
    /// # Errors
    /// A type of 0 with a body, or a type below 192 with a body over 255 bytes.
    pub fn new(statement_type: u8, body: Vec<u8>) -> Result<Self> {
        let statement = Self {
            statement_type,
            body,
        };
        statement.length_field()?;
        Ok(statement)
    }

    /// `statement_type`.
    #[must_use]
    pub const fn statement_type(&self) -> u8 {
        self.statement_type
    }

    /// `statement_body`.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    fn length_width(&self) -> usize {
        if self.statement_type >= LONG_STATEMENT_TYPE {
            U32_LEN
        } else if self.statement_type > 0 {
            U8_LEN
        } else {
            0
        }
    }

    fn length_field(&self) -> Result<Vec<u8>> {
        match self.length_width() {
            U32_LEN => Ok(
                broadcast_core::len::fit_u32(self.body.len(), "statement_length")?
                    .to_be_bytes()
                    .to_vec(),
            ),
            U8_LEN => Ok(alloc::vec![broadcast_core::len::fit_u8(
                self.body.len(),
                "statement_length"
            )?]),
            _ if self.body.is_empty() => Ok(Vec::new()),
            _ => Err(Error::InvalidInput("the empty statement carries no body")),
        }
    }

    fn wire_len(&self) -> usize {
        U8_LEN + self.length_width() + self.body.len()
    }

    fn parse_at(at: &mut Reader<'_>) -> Result<Self> {
        let statement_type = at.u8("statement_type")?;
        let len = if statement_type >= LONG_STATEMENT_TYPE {
            at.u32("statement_length")? as usize
        } else if statement_type > 0 {
            usize::from(at.u8("statement_length")?)
        } else {
            0
        };
        let body = at.bytes(len, "statement_body")?.to_vec();
        Ok(Self {
            statement_type,
            body,
        })
    }

    fn write_at(&self, out: &mut [u8], at: usize) -> Result<usize> {
        let at = put(out, at, &[self.statement_type])?;
        let at = put(out, at, &self.length_field()?)?;
        put(out, at, &self.body)
    }
}

/// One `statement_type` → namespace mapping of a [`SvcMetadataSampleConfigBox`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct StatementNamespace {
    statement_type: u8,
    namespace: Vec<u8>,
}

impl StatementNamespace {
    /// Build one; `namespace` is the string without its terminating NUL.
    ///
    /// # Errors
    /// `namespace` contains a NUL byte.
    pub fn new(statement_type: u8, namespace: Vec<u8>) -> Result<Self> {
        if namespace.contains(&0) {
            return Err(Error::InvalidInput("statement_namespace holds a NUL"));
        }
        Ok(Self {
            statement_type,
            namespace,
        })
    }

    /// `statement_type`.
    #[must_use]
    pub const fn statement_type(&self) -> u8 {
        self.statement_type
    }

    /// `statement_namespace`, without its terminating NUL.
    #[must_use]
    pub fn namespace(&self) -> &[u8] {
        &self.namespace
    }
}

/// `svmC`: an SVC metadata track's statement configuration (2010 D.3.2,
/// `SVCMetadataSampleConfigBox`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SvcMetadataSampleConfigBox {
    version: u8,
    flags: u32,
    sample_statement_type: u8,
    default_statement_type: u8,
    default_statement_length: u8,
    namespaces: Vec<StatementNamespace>,
    overall_statement: MetadataStatement,
    trailing: Vec<u8>,
}

impl SvcMetadataSampleConfigBox {
    /// Build one with the empty overall statement.
    #[must_use]
    pub fn new(
        sample_statement_type: u8,
        default_statement_type: u8,
        default_statement_length: u8,
        namespaces: Vec<StatementNamespace>,
    ) -> Self {
        Self {
            sample_statement_type,
            default_statement_type,
            default_statement_length,
            namespaces,
            ..Self::default()
        }
    }

    /// Replace the overall statement.
    #[must_use]
    pub fn with_overall_statement(mut self, statement: MetadataStatement) -> Self {
        self.overall_statement = statement;
        self
    }

    /// FullBox version, as read.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// FullBox flags, as read.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `sample_statement_type`.
    #[must_use]
    pub const fn sample_statement_type(&self) -> u8 {
        self.sample_statement_type
    }

    /// `default_statement_type`.
    #[must_use]
    pub const fn default_statement_type(&self) -> u8 {
        self.default_statement_type
    }

    /// `default_statement_length`.
    #[must_use]
    pub const fn default_statement_length(&self) -> u8 {
        self.default_statement_length
    }

    /// The `statement_type` → namespace mappings.
    #[must_use]
    pub fn namespaces(&self) -> &[StatementNamespace] {
        &self.namespaces
    }

    /// `overall_statement` (type 0 is the empty statement).
    #[must_use]
    pub const fn overall_statement(&self) -> &MetadataStatement {
        &self.overall_statement
    }

    /// Bytes after the overall statement, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    const fn box_type(&self) -> [u8; BOX_TYPE_SIZE] {
        SVMC
    }

    fn body_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE
            + SVMC_HEAD_LEN
            + self
                .namespaces
                .iter()
                .map(|n| U8_LEN + n.namespace.len() + U8_LEN)
                .sum::<usize>()
            + self.overall_statement.wire_len()
            + self.trailing.len()
    }

    fn parse_typed(_: [u8; BOX_TYPE_SIZE], body: &[u8]) -> Result<Self> {
        let (version, flags) = split_full(body, "svmC")?;
        let mut at = Reader::at(body, FULLBOX_EXTRA_SIZE);
        let sample_statement_type = at.u8("svmC sample_statement_type")?;
        let default_statement_type = at.u8("svmC default_statement_type")?;
        let default_statement_length = at.u8("svmC default_statement_length")?;
        let count = usize::from(at.u8("svmC entry_count")?);
        let mut namespaces = Vec::with_capacity(crate::box_support::bounded_entry_count(
            at.remaining(),
            U8_LEN + U8_LEN,
            count,
        ));
        for _ in 0..count {
            let statement_type = at.u8("svmC statement_type")?;
            let rest = at.clone().rest();
            let end = rest
                .iter()
                .position(|&b| b == 0)
                .ok_or(Error::InvalidInput("svmC statement_namespace has no NUL"))?;
            namespaces.push(StatementNamespace {
                statement_type,
                namespace: rest[..end].to_vec(),
            });
            at.skip(end + U8_LEN, "svmC statement_namespace")?;
        }
        let overall_statement = MetadataStatement::parse_at(&mut at)?;
        Ok(Self {
            version,
            flags,
            sample_statement_type,
            default_statement_type,
            default_statement_length,
            namespaces,
            overall_statement,
            trailing: at.rest().to_vec(),
        })
    }

    fn serialize_body(&self, out: &mut [u8]) -> Result<usize> {
        let mut at = write_full(out, self.version, self.flags)?;
        let count = broadcast_core::len::fit_u8(self.namespaces.len(), "svmC entry_count")?;
        at = put(
            out,
            at,
            &[
                self.sample_statement_type,
                self.default_statement_type,
                self.default_statement_length,
                count,
            ],
        )?;
        for namespace in &self.namespaces {
            at = put(out, at, &[namespace.statement_type])?;
            at = put(out, at, &namespace.namespace)?;
            at = put(out, at, &[0])?;
        }
        at = self.overall_statement.write_at(out, at)?;
        put(out, at, &self.trailing)
    }
}

box_impls!(SvcMetadataSampleConfigBox);

// ---------------------------------------------------------------------------
// hvtC
// ---------------------------------------------------------------------------

/// `hvtC`: an HEVC tile track's `HEVCTileTierLevelConfigurationRecord`
/// (2017 10.5.2.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct HevcTileConfigurationBox {
    configuration_version: u8,
    reserved_7: u8,
    mcts_tier_flag: bool,
    mcts_level_idc: u8,
    reserved_8: u8,
    trailing: Vec<u8>,
}

impl HevcTileConfigurationBox {
    /// Build a version-1 record with zero reserved bits.
    #[must_use]
    pub fn new(mcts_tier_flag: bool, mcts_level_idc: u8) -> Self {
        Self {
            configuration_version: 1,
            reserved_7: 0,
            mcts_tier_flag,
            mcts_level_idc,
            reserved_8: 0,
            trailing: Vec::new(),
        }
    }

    /// `configurationVersion`.
    #[must_use]
    pub const fn configuration_version(&self) -> u8 {
        self.configuration_version
    }

    /// `mcts_tier_flag`.
    #[must_use]
    pub const fn mcts_tier_flag(&self) -> bool {
        self.mcts_tier_flag
    }

    /// `mcts_level_idc`.
    #[must_use]
    pub const fn mcts_level_idc(&self) -> u8 {
        self.mcts_level_idc
    }

    /// The 7 reserved bits ahead of the tier flag and the reserved byte after
    /// the level, as read.
    #[must_use]
    pub const fn reserved(&self) -> (u8, u8) {
        (self.reserved_7, self.reserved_8)
    }

    /// Bytes after the record, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    const fn box_type(&self) -> [u8; BOX_TYPE_SIZE] {
        HVTC
    }

    fn body_len(&self) -> usize {
        HVTC_RECORD_LEN + self.trailing.len()
    }

    fn parse_typed(_: [u8; BOX_TYPE_SIZE], body: &[u8]) -> Result<Self> {
        broadcast_core::len::need_in(body, HVTC_RECORD_LEN, "hvtC")?;
        let mut bits = BitReader::new(&body[..HVTC_RECORD_LEN]);
        let mut read = |n: u32| bits.read_bits(n, "read").map_err(bit_err("hvtC"));
        let configuration_version = narrow8(read(u8::BITS)?);
        let reserved_7 = narrow8(read(HVTC_RESERVED_BITS)?);
        let mcts_tier_flag = read(1)? != 0;
        let mcts_level_idc = narrow8(read(u8::BITS)?);
        let reserved_8 = narrow8(read(u8::BITS)?);
        Ok(Self {
            configuration_version,
            reserved_7,
            mcts_tier_flag,
            mcts_level_idc,
            reserved_8,
            trailing: body[HVTC_RECORD_LEN..].to_vec(),
        })
    }

    fn serialize_body(&self, out: &mut [u8]) -> Result<usize> {
        need_out(out, self.body_len(), "HevcTileConfigurationBox")?;
        let mut bits = BitWriter::new(&mut out[..HVTC_RECORD_LEN]);
        for (value, n) in [
            (self.configuration_version, u8::BITS),
            (self.reserved_7, HVTC_RESERVED_BITS),
            (u8::from(self.mcts_tier_flag), 1),
            (self.mcts_level_idc, u8::BITS),
            (self.reserved_8, u8::BITS),
        ] {
            bits.write_bits(u64::from(value), n, "hvtC field wider than its syntax")
                .map_err(bit_err("hvtC field wider than its syntax"))?;
        }
        put(out, HVTC_RECORD_LEN, &self.trailing)
    }
}

box_impls!(HevcTileConfigurationBox);

// ---------------------------------------------------------------------------
// lhvC
// ---------------------------------------------------------------------------

/// `lhvC`: the `LHEVCDecoderConfigurationRecord` (2017 9.4.3) — the HEVC
/// record without the profile, chroma and bit-depth fields, followed by the
/// same NAL unit arrays.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct LhevcConfigurationBox {
    configuration_version: u8,
    reserved_4: u8,
    min_spatial_segmentation_idc: u16,
    reserved_6: u8,
    parallelism_type: u8,
    reserved_2: u8,
    num_temporal_layers: u8,
    temporal_id_nested: bool,
    length_size_minus_one: u8,
    arrays: Vec<HevcNalArray>,
    trailing: Vec<u8>,
}

/// All-ones reserved fields, as the syntax writes them.
const LHVC_RESERVED_4_ONES: u8 = (1 << LHVC_RESERVED_4_BITS) - 1;
const LHVC_RESERVED_6_ONES: u8 = (1 << LHVC_RESERVED_6_BITS) - 1;
const LHVC_RESERVED_2_ONES: u8 = (1 << LHVC_RESERVED_2_BITS) - 1;

impl LhevcConfigurationBox {
    /// Build a version-1 record with all-ones reserved bits.
    #[must_use]
    pub fn new(length_size_minus_one: u8, arrays: Vec<HevcNalArray>) -> Self {
        Self {
            configuration_version: 1,
            reserved_4: LHVC_RESERVED_4_ONES,
            min_spatial_segmentation_idc: 0,
            reserved_6: LHVC_RESERVED_6_ONES,
            parallelism_type: 0,
            reserved_2: LHVC_RESERVED_2_ONES,
            num_temporal_layers: 0,
            temporal_id_nested: false,
            length_size_minus_one,
            arrays,
            trailing: Vec::new(),
        }
    }

    /// `configurationVersion`.
    #[must_use]
    pub const fn configuration_version(&self) -> u8 {
        self.configuration_version
    }

    /// `min_spatial_segmentation_idc` (12 bits).
    #[must_use]
    pub const fn min_spatial_segmentation_idc(&self) -> u16 {
        self.min_spatial_segmentation_idc
    }

    /// `parallelismType` (2 bits).
    #[must_use]
    pub const fn parallelism_type(&self) -> u8 {
        self.parallelism_type
    }

    /// `numTemporalLayers` (3 bits).
    #[must_use]
    pub const fn num_temporal_layers(&self) -> u8 {
        self.num_temporal_layers
    }

    /// `temporalIdNested`.
    #[must_use]
    pub const fn temporal_id_nested(&self) -> bool {
        self.temporal_id_nested
    }

    /// `lengthSizeMinusOne` (2 bits), as read.
    #[must_use]
    pub const fn length_size_minus_one(&self) -> u8 {
        self.length_size_minus_one
    }

    /// The three reserved fields (4, 6 and 2 bits), as read.
    #[must_use]
    pub const fn reserved(&self) -> (u8, u8, u8) {
        (self.reserved_4, self.reserved_6, self.reserved_2)
    }

    /// The NAL unit arrays.
    #[must_use]
    pub fn arrays(&self) -> &[HevcNalArray] {
        &self.arrays
    }

    /// Bytes after the arrays, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    const fn box_type(&self) -> [u8; BOX_TYPE_SIZE] {
        LHVC
    }

    fn body_len(&self) -> usize {
        LHVC_HEAD_LEN + nal_arrays_len(&self.arrays) + self.trailing.len()
    }

    fn parse_typed(_: [u8; BOX_TYPE_SIZE], body: &[u8]) -> Result<Self> {
        broadcast_core::len::need_in(body, LHVC_HEAD_LEN, "lhvC")?;
        let mut bits = BitReader::new(&body[..LHVC_HEAD_LEN]);
        let mut read = |n: u32| bits.read_bits(n, "read").map_err(bit_err("lhvC"));
        let configuration_version = narrow8(read(u8::BITS)?);
        let reserved_4 = narrow8(read(LHVC_RESERVED_4_BITS)?);
        let min_spatial = read(LHVC_MIN_SPATIAL_BITS)?;
        let reserved_6 = narrow8(read(LHVC_RESERVED_6_BITS)?);
        let parallelism_type = narrow8(read(LHVC_PARALLELISM_BITS)?);
        let reserved_2 = narrow8(read(LHVC_RESERVED_2_BITS)?);
        let num_temporal_layers = narrow8(read(LHVC_TEMPORAL_LAYERS_BITS)?);
        let temporal_id_nested = read(1)? != 0;
        let length_size_minus_one = narrow8(read(LHVC_LENGTH_SIZE_BITS)?);
        let num_arrays = usize::from(narrow8(read(u8::BITS)?));
        let mut at = Reader::at(body, LHVC_HEAD_LEN);
        let arrays = parse_nal_arrays(&mut at, num_arrays)?;
        Ok(Self {
            configuration_version,
            reserved_4,
            min_spatial_segmentation_idc: u16::try_from(min_spatial)
                .map_err(|_| Error::InvalidInput("lhvC min_spatial_segmentation_idc"))?,
            reserved_6,
            parallelism_type,
            reserved_2,
            num_temporal_layers,
            temporal_id_nested,
            length_size_minus_one,
            arrays,
            trailing: at.rest().to_vec(),
        })
    }

    fn serialize_body(&self, out: &mut [u8]) -> Result<usize> {
        need_out(out, self.body_len(), "LhevcConfigurationBox")?;
        let count = broadcast_core::len::fit_u8(self.arrays.len(), "lhvC numOfArrays")?;
        let mut bits = BitWriter::new(&mut out[..LHVC_HEAD_LEN]);
        for (value, n) in [
            (u64::from(self.configuration_version), u8::BITS),
            (u64::from(self.reserved_4), LHVC_RESERVED_4_BITS),
            (
                u64::from(self.min_spatial_segmentation_idc),
                LHVC_MIN_SPATIAL_BITS,
            ),
            (u64::from(self.reserved_6), LHVC_RESERVED_6_BITS),
            (u64::from(self.parallelism_type), LHVC_PARALLELISM_BITS),
            (u64::from(self.reserved_2), LHVC_RESERVED_2_BITS),
            (
                u64::from(self.num_temporal_layers),
                LHVC_TEMPORAL_LAYERS_BITS,
            ),
            (u64::from(self.temporal_id_nested), 1),
            (u64::from(self.length_size_minus_one), LHVC_LENGTH_SIZE_BITS),
            (u64::from(count), u8::BITS),
        ] {
            bits.write_bits(value, n, "value")
                .map_err(bit_err("lhvC field wider than its syntax"))?;
        }
        let mut at = LHVC_HEAD_LEN;
        write_nal_arrays(out, &mut at, &self.arrays)?;
        put(out, at, &self.trailing)
    }
}

box_impls!(LhevcConfigurationBox);

// ---------------------------------------------------------------------------
// vvnC
// ---------------------------------------------------------------------------

/// `vvnC`: the NAL unit length size of a `vvs1` or `vvcN` track
/// (ISO/IEC 14496-15:2022, `VvcNALUConfigBox`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct VvcNaluConfigBox {
    version: u8,
    flags: u32,
    reserved: u8,
    length_size_minus_one: u8,
    trailing: Vec<u8>,
}

impl VvcNaluConfigBox {
    /// Build one at version 0.
    ///
    /// # Errors
    /// `length_size_minus_one` is wider than 2 bits.
    pub fn new(flags: u32, length_size_minus_one: u8) -> Result<Self> {
        broadcast_core::len::fit_bits(
            u64::from(length_size_minus_one),
            VVNC_LENGTH_SIZE_BITS,
            "vvnC LengthSizeMinusOne",
        )?;
        Ok(Self {
            version: 0,
            flags,
            reserved: 0,
            length_size_minus_one,
            trailing: Vec::new(),
        })
    }

    /// FullBox version, as read.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// FullBox flags (`no_display` is bit 0), as read.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `LengthSizeMinusOne`.
    #[must_use]
    pub const fn length_size_minus_one(&self) -> u8 {
        self.length_size_minus_one
    }

    /// The 6 reserved bits, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// Bytes after the syntax, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    const fn box_type(&self) -> [u8; BOX_TYPE_SIZE] {
        VVNC
    }

    fn body_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE + U8_LEN + self.trailing.len()
    }

    fn parse_typed(_: [u8; BOX_TYPE_SIZE], body: &[u8]) -> Result<Self> {
        let (version, flags) = split_full(body, "vvnC")?;
        broadcast_core::len::need_in(body, FULLBOX_EXTRA_SIZE + U8_LEN, "vvnC")?;
        let mut bits = BitReader::new(&body[FULLBOX_EXTRA_SIZE..FULLBOX_EXTRA_SIZE + U8_LEN]);
        let mut read = |n: u32| bits.read_bits(n, "read").map_err(bit_err("vvnC"));
        let reserved = narrow8(read(VVNC_RESERVED_BITS)?);
        let length_size_minus_one = narrow8(read(VVNC_LENGTH_SIZE_BITS)?);
        Ok(Self {
            version,
            flags,
            reserved,
            length_size_minus_one,
            trailing: body[FULLBOX_EXTRA_SIZE + U8_LEN..].to_vec(),
        })
    }

    fn serialize_body(&self, out: &mut [u8]) -> Result<usize> {
        need_out(out, self.body_len(), "VvcNaluConfigBox")?;
        let at = write_full(out, self.version, self.flags)?;
        let mut bits = BitWriter::new(&mut out[at..at + U8_LEN]);
        bits.write_bits(u64::from(self.reserved), VVNC_RESERVED_BITS, "reserved")
            .map_err(bit_err("vvnC reserved wider than 6 bits"))?;
        bits.write_bits(
            u64::from(self.length_size_minus_one),
            VVNC_LENGTH_SIZE_BITS,
            "length_size_minus_one",
        )
        .map_err(bit_err("vvnC LengthSizeMinusOne wider than 2 bits"))?;
        put(out, at + U8_LEN, &self.trailing)
    }
}

box_impls!(VvcNaluConfigBox);

// ---------------------------------------------------------------------------
// trif sample group entry
// ---------------------------------------------------------------------------

/// `trif` field widths after `groupID` (2017 10.3.2).
const TRIF_NO_REGION_RESERVED_BITS: u32 = 7;
const TRIF_INDEPENDENT_BITS: u32 = 2;
const TRIF_REGION_RESERVED_BITS: u32 = 2;

/// The tile-region fields of a [`TileRegionGroupEntry`] whose
/// `tile_region_flag` is 1.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TileRegion {
    independent_idc: u8,
    filtering_disabled: bool,
    offset: Option<(u16, u16)>,
    dependency_group_ids: Option<Vec<u16>>,
}

impl TileRegion {
    /// Build a region; `offset` is `None` for a full-picture region
    /// (`full_picture` 1), and `dependency_group_ids` `None` when the entry
    /// carries no dependency list.
    ///
    /// # Errors
    /// `independent_idc` is wider than 2 bits.
    pub fn new(
        independent_idc: u8,
        filtering_disabled: bool,
        offset: Option<(u16, u16)>,
        dependency_group_ids: Option<Vec<u16>>,
    ) -> Result<Self> {
        broadcast_core::len::fit_bits(
            u64::from(independent_idc),
            TRIF_INDEPENDENT_BITS,
            "trif independent_idc",
        )?;
        Ok(Self {
            independent_idc,
            filtering_disabled,
            offset,
            dependency_group_ids,
        })
    }

    /// `independent_idc` (2 bits).
    #[must_use]
    pub const fn independent_idc(&self) -> u8 {
        self.independent_idc
    }

    /// `full_picture`: the region covers the whole picture.
    #[must_use]
    pub const fn full_picture(&self) -> bool {
        self.offset.is_none()
    }

    /// `filtering_disabled`.
    #[must_use]
    pub const fn filtering_disabled(&self) -> bool {
        self.filtering_disabled
    }

    /// `horizontal_offset` and `vertical_offset`, present unless the region
    /// is the full picture.
    #[must_use]
    pub const fn offset(&self) -> Option<(u16, u16)> {
        self.offset
    }

    /// `dependencyTileGroupID`s, present when `has_dependency_list` is 1.
    #[must_use]
    pub fn dependency_group_ids(&self) -> Option<&[u16]> {
        self.dependency_group_ids.as_deref()
    }
}

/// `TileRegionGroupEntry` (`trif` sample group, 2017 10.3.2): one tile region
/// of an HEVC tile track.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TileRegionGroupEntry {
    group_id: u16,
    region: Option<TileRegion>,
    reserved: u8,
    region_width: u16,
    region_height: u16,
}

impl TileRegionGroupEntry {
    /// Build an entry with zero reserved bits; `region` is `None` when
    /// `tile_region_flag` is 0.
    #[must_use]
    pub fn new(
        group_id: u16,
        region: Option<TileRegion>,
        region_width: u16,
        region_height: u16,
    ) -> Self {
        Self {
            group_id,
            region,
            reserved: 0,
            region_width,
            region_height,
        }
    }

    /// `groupID`.
    #[must_use]
    pub const fn group_id(&self) -> u16 {
        self.group_id
    }

    /// The tile-region fields, when `tile_region_flag` is 1.
    #[must_use]
    pub const fn region(&self) -> Option<&TileRegion> {
        self.region.as_ref()
    }

    /// The reserved bits after the flags (7 without a region, 2 with one),
    /// as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// `region_width`.
    #[must_use]
    pub const fn region_width(&self) -> u16 {
        self.region_width
    }

    /// `region_height`.
    #[must_use]
    pub const fn region_height(&self) -> u16 {
        self.region_height
    }

    /// Encoded size of the entry body.
    #[must_use]
    pub fn body_len(&self) -> usize {
        let region = self.region.as_ref().map_or(0, |r| {
            r.offset.map_or(0, |_| U16_LEN + U16_LEN)
                + r.dependency_group_ids
                    .as_ref()
                    .map_or(0, |ids| U16_LEN + ids.len() * U16_LEN)
        });
        U16_LEN + U8_LEN + region + U16_LEN + U16_LEN
    }

    /// Parse an entry body that the syntax consumes exactly.
    ///
    /// # Errors
    /// The body is short, or bytes follow the syntax.
    pub fn parse(body: &[u8]) -> Result<Self> {
        let mut rd = Reader::at(body, 0);
        let group_id = rd.u16("trif groupID")?;
        let flags = rd.u8("trif flags")?;
        let mut bits = BitReader::new(core::slice::from_ref(&flags));
        let mut read = |n: u32| {
            bits.read_bits(n, "read")
                .map(narrow8)
                .map_err(bit_err("trif"))
        };
        let (region, reserved, has_list) = if read(1)? == 0 {
            (None, read(TRIF_NO_REGION_RESERVED_BITS)?, false)
        } else {
            let independent_idc = read(TRIF_INDEPENDENT_BITS)?;
            let full_picture = read(1)? != 0;
            let filtering_disabled = read(1)? != 0;
            let has_list = read(1)? != 0;
            let reserved = read(TRIF_REGION_RESERVED_BITS)?;
            let offset = if full_picture {
                None
            } else {
                Some((
                    rd.u16("trif horizontal_offset")?,
                    rd.u16("trif vertical_offset")?,
                ))
            };
            let region = TileRegion {
                independent_idc,
                filtering_disabled,
                offset,
                dependency_group_ids: None,
            };
            (Some(region), reserved, has_list)
        };
        let region_width = rd.u16("trif region_width")?;
        let region_height = rd.u16("trif region_height")?;
        let mut region = region;
        if has_list && let Some(r) = region.as_mut() {
            let count = usize::from(rd.u16("trif dependency_tile_count")?);
            let mut ids = Vec::with_capacity(crate::box_support::bounded_entry_count(
                body.len().saturating_sub(rd.position()),
                U16_LEN,
                count,
            ));
            for _ in 0..count {
                ids.push(rd.u16("trif dependencyTileGroupID")?);
            }
            r.dependency_group_ids = Some(ids);
        }
        if rd.position() != body.len() {
            return Err(Error::InvalidInput("trif entry has bytes after its syntax"));
        }
        Ok(Self {
            group_id,
            region,
            reserved,
            region_width,
            region_height,
        })
    }

    /// Write the entry body.
    ///
    /// # Errors
    /// The buffer is short, or a field or count is wider than its syntax.
    pub fn serialize_into(&self, out: &mut [u8]) -> Result<usize> {
        need_out(out, self.body_len(), "TileRegionGroupEntry")?;
        let mut at = put(out, 0, &self.group_id.to_be_bytes())?;
        let mut flags = [0u8; U8_LEN];
        let mut bits = BitWriter::new(&mut flags);
        let fields: Vec<(u8, u32)> = match &self.region {
            None => alloc::vec![(0, 1), (self.reserved, TRIF_NO_REGION_RESERVED_BITS)],
            Some(r) => alloc::vec![
                (1, 1),
                (r.independent_idc, TRIF_INDEPENDENT_BITS),
                (u8::from(r.offset.is_none()), 1),
                (u8::from(r.filtering_disabled), 1),
                (u8::from(r.dependency_group_ids.is_some()), 1),
                (self.reserved, TRIF_REGION_RESERVED_BITS),
            ],
        };
        for (value, n) in fields {
            bits.write_bits(u64::from(value), n, "trif field wider than its syntax")
                .map_err(bit_err("trif field wider than its syntax"))?;
        }
        at = put(out, at, &flags)?;
        if let Some((h, v)) = self.region.as_ref().and_then(|r| r.offset) {
            at = put(out, at, &h.to_be_bytes())?;
            at = put(out, at, &v.to_be_bytes())?;
        }
        at = put(out, at, &self.region_width.to_be_bytes())?;
        at = put(out, at, &self.region_height.to_be_bytes())?;
        if let Some(ids) = self
            .region
            .as_ref()
            .and_then(|r| r.dependency_group_ids.as_ref())
        {
            let count = broadcast_core::len::fit_u16(ids.len(), "trif dependency_tile_count")?;
            at = put(out, at, &count.to_be_bytes())?;
            for id in ids {
                at = put(out, at, &id.to_be_bytes())?;
            }
        }
        Ok(at)
    }
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

/// One typed NAL-unit sample-entry box this module defines.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum NaluEntryBox {
    /// `seib`, `vsib` or `3sib`.
    ScalabilitySei(ScalabilityInformationSeiBox),
    /// `qlif`.
    PriorityLayers(SvcPriorityLayerInfoBox),
    /// `svmC`.
    SvcMetadataConfig(SvcMetadataSampleConfigBox),
    /// `hvtC`.
    HevcTileConfig(HevcTileConfigurationBox),
    /// `lhvC`.
    LhevcConfig(LhevcConfigurationBox),
    /// `vvnC`.
    VvcNaluConfig(VvcNaluConfigBox),
    /// `svcC`, `mvcC`, `svcP`, `mvcP`, `vwid`, `icam`, `ecam`, `seii` or `3dpr`.
    Scalable(crate::nalu_scalable::ScalableEntryBox),
}

impl NaluEntryBox {
    /// Parse a whole box whose type this module defines; `None` for any other
    /// type.
    ///
    /// # Errors
    /// The box is one of these types but its body does not follow the syntax.
    pub fn parse_box(bytes: &[u8]) -> Result<Option<Self>> {
        let fourcc = parse_box(bytes)?.0.four_cc();
        Self::parse_body(fourcc, body_of(bytes, &fourcc, "box type")?)
    }

    /// Type one child box a sample entry carried opaquely; `None` when its
    /// type is not one of these.
    ///
    /// # Errors
    /// As [`NaluEntryBox::parse_box`].
    pub fn from_child(child: &OpaqueBox) -> Result<Option<Self>> {
        Self::parse_body(child.box_type, &child.data)
    }

    fn parse_body(fourcc: [u8; BOX_TYPE_SIZE], body: &[u8]) -> Result<Option<Self>> {
        Ok(Some(match &fourcc {
            b"seib" | b"vsib" | b"3sib" => {
                Self::ScalabilitySei(ScalabilityInformationSeiBox::parse_typed(fourcc, body)?)
            }
            b"qlif" => Self::PriorityLayers(SvcPriorityLayerInfoBox::parse_typed(fourcc, body)?),
            b"svmC" => {
                Self::SvcMetadataConfig(SvcMetadataSampleConfigBox::parse_typed(fourcc, body)?)
            }
            b"hvtC" => Self::HevcTileConfig(HevcTileConfigurationBox::parse_typed(fourcc, body)?),
            b"lhvC" => Self::LhevcConfig(LhevcConfigurationBox::parse_typed(fourcc, body)?),
            b"vvnC" => Self::VvcNaluConfig(VvcNaluConfigBox::parse_typed(fourcc, body)?),
            _ => {
                return Ok(
                    crate::nalu_scalable::ScalableEntryBox::parse_body(fourcc, body)?
                        .map(Self::Scalable),
                );
            }
        }))
    }
}

impl NaluEntryBox {
    /// The box type as text, per the #204 label convention.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::ScalabilitySei(b) => b.kind().name(),
            Self::PriorityLayers(_) => "qlif",
            Self::SvcMetadataConfig(_) => "svmC",
            Self::HevcTileConfig(_) => "hvtC",
            Self::LhevcConfig(_) => "lhvC",
            Self::VvcNaluConfig(_) => "vvnC",
            Self::Scalable(b) => b.name(),
        }
    }
}

broadcast_core::impl_spec_display!(NaluEntryBox);

impl Serialize for NaluEntryBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        match self {
            Self::ScalabilitySei(b) => b.serialized_len(),
            Self::PriorityLayers(b) => b.serialized_len(),
            Self::SvcMetadataConfig(b) => b.serialized_len(),
            Self::HevcTileConfig(b) => b.serialized_len(),
            Self::LhevcConfig(b) => b.serialized_len(),
            Self::VvcNaluConfig(b) => b.serialized_len(),
            Self::Scalable(b) => b.serialized_len(),
        }
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::ScalabilitySei(b) => b.serialize_into(buf),
            Self::PriorityLayers(b) => b.serialize_into(buf),
            Self::SvcMetadataConfig(b) => b.serialize_into(buf),
            Self::HevcTileConfig(b) => b.serialize_into(buf),
            Self::LhevcConfig(b) => b.serialize_into(buf),
            Self::VvcNaluConfig(b) => b.serialize_into(buf),
            Self::Scalable(b) => b.serialize_into(buf),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn boxed(fourcc: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(fourcc);
        out.extend_from_slice(body);
        out
    }

    fn round_trip(bytes: &[u8]) -> NaluEntryBox {
        let parsed = NaluEntryBox::parse_box(bytes).unwrap().unwrap();
        let mut out = vec![0u8; parsed.serialized_len()];
        assert_eq!(parsed.serialize_into(&mut out).unwrap(), bytes.len());
        assert_eq!(out, bytes);
        parsed
    }

    #[test]
    fn sei_boxes_keep_their_nal_unit() {
        for fourcc in [b"seib", b"vsib", b"3sib"] {
            let parsed = round_trip(&boxed(fourcc, &[0x06, 0x18, 0x01, 0x80]));
            let NaluEntryBox::ScalabilitySei(sei) = parsed else {
                panic!("not SEI");
            };
            assert_eq!(sei.kind().fourcc(), *fourcc);
            assert_eq!(sei.sei_nal_unit(), &[0x06, 0x18, 0x01, 0x80]);
        }
    }

    #[test]
    fn qlif_reads_layers_in_wire_order() {
        let body = [
            2, 7, 0x4D, 0x40, 0x1E, 0, 0, 0x10, 0, 0, 0, 0x08, 0, 9, 0x64, 0, 0x28, 0, 0, 0, 1, 0,
            0, 0, 2, 0xAA,
        ];
        let NaluEntryBox::PriorityLayers(q) = round_trip(&boxed(b"qlif", &body)) else {
            panic!("not qlif");
        };
        assert_eq!(q.layers().len(), 2);
        assert_eq!(q.layers()[0].pr_layer(), 7);
        assert_eq!(q.layers()[0].profile_level_idc(), 0x4D401E);
        assert_eq!(q.layers()[0].max_bitrate(), 0x1000);
        assert_eq!(q.layers()[0].avg_bitrate(), 0x0800);
        assert_eq!(q.layers()[1].profile_level_idc(), 0x640028);
        assert_eq!(q.trailing(), &[0xAA]);
    }

    #[test]
    fn svmc_reads_namespaces_and_long_overall_statement() {
        let mut body = vec![0, 0, 0, 1, 3, 10, 2, 1, 200];
        body.extend_from_slice(b"urn:x\0");
        body.extend_from_slice(&[195, 0, 0, 0, 2, 0xAB, 0xCD]);
        let NaluEntryBox::SvcMetadataConfig(s) = round_trip(&boxed(b"svmC", &body)) else {
            panic!("not svmC");
        };
        assert_eq!(s.flags(), 1);
        assert_eq!(s.sample_statement_type(), 3);
        assert_eq!(s.default_statement_type(), 10);
        assert_eq!(s.default_statement_length(), 2);
        assert_eq!(s.namespaces()[0].statement_type(), 200);
        assert_eq!(s.namespaces()[0].namespace(), b"urn:x");
        assert_eq!(s.overall_statement().statement_type(), 195);
        assert_eq!(s.overall_statement().body(), &[0xAB, 0xCD]);
    }

    #[test]
    fn svmc_short_and_empty_statements() {
        let short = [0, 0, 0, 0, 0, 0, 0, 0, 5, 1, 0x77];
        let NaluEntryBox::SvcMetadataConfig(s) = round_trip(&boxed(b"svmC", &short)) else {
            panic!("not svmC");
        };
        assert_eq!(s.overall_statement().body(), &[0x77]);
        let empty = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0xEE];
        let NaluEntryBox::SvcMetadataConfig(s) = round_trip(&boxed(b"svmC", &empty)) else {
            panic!("not svmC");
        };
        assert!(s.overall_statement().body().is_empty());
        assert_eq!(s.trailing(), &[0xEE]);
    }

    #[test]
    fn hvtc_keeps_reserved_bits() {
        let NaluEntryBox::HevcTileConfig(h) = round_trip(&boxed(b"hvtC", &[1, 0xFF, 93, 0x5A]))
        else {
            panic!("not hvtC");
        };
        assert!(h.mcts_tier_flag());
        assert_eq!(h.mcts_level_idc(), 93);
        assert_eq!(h.reserved(), (0x7F, 0x5A));
        let built = HevcTileConfigurationBox::new(false, 120);
        let mut out = vec![0u8; built.serialized_len()];
        built.serialize_into(&mut out).unwrap();
        assert_eq!(out, boxed(b"hvtC", &[1, 0, 120, 0]));
    }

    #[test]
    fn lhvc_reads_fields_and_arrays() {
        let body = [
            1, 0xF0, 0x2A, 0xFE, 0xDF, 1, 0xA0, 0, 1, 0, 3, 0x40, 0x01, 0x0C,
        ];
        let NaluEntryBox::LhevcConfig(l) = round_trip(&boxed(b"lhvC", &body)) else {
            panic!("not lhvC");
        };
        assert_eq!(l.min_spatial_segmentation_idc(), 0x02A);
        assert_eq!(l.parallelism_type(), 2);
        assert_eq!(l.num_temporal_layers(), 3);
        assert!(l.temporal_id_nested());
        assert_eq!(l.length_size_minus_one(), 3);
        assert_eq!(l.reserved(), (0x0F, 0x3F, 0x03));
        assert_eq!(l.arrays().len(), 1);
        assert_eq!(l.arrays()[0].nal_unit_type, 32);
        assert_eq!(l.arrays()[0].nalus[0].get(), vec![0x40, 0x01, 0x0C]);
    }

    #[test]
    fn vvnc_reads_length_size_and_flags() {
        let NaluEntryBox::VvcNaluConfig(v) = round_trip(&boxed(b"vvnC", &[0, 0, 0, 1, 0xFF]))
        else {
            panic!("not vvnC");
        };
        assert_eq!(v.flags(), 1);
        assert_eq!(v.length_size_minus_one(), 3);
        assert_eq!(v.reserved(), 0x3F);
        assert!(VvcNaluConfigBox::new(0, 4).is_err());
    }

    #[test]
    fn trif_gpac_tile_and_full_picture_entries() {
        let tile = [0, 2, 0xA8, 0, 0, 0, 0, 0, 0x80, 0, 0x80];
        let e = TileRegionGroupEntry::parse(&tile).unwrap();
        let r = e.region().unwrap();
        assert_eq!(
            (e.group_id(), r.independent_idc(), r.full_picture()),
            (2, 1, false)
        );
        assert!(r.filtering_disabled());
        assert_eq!(r.offset(), Some((0, 0)));
        assert_eq!((e.region_width(), e.region_height()), (128, 128));
        let mut out = vec![0u8; e.body_len()];
        assert_eq!(e.serialize_into(&mut out).unwrap(), tile.len());
        assert_eq!(out, tile);
        let deps = [0, 3, 0xF7, 0, 8, 0, 4, 0, 2, 0, 5, 0, 6];
        let e = TileRegionGroupEntry::parse(&deps).unwrap();
        assert_eq!(
            e.region().unwrap().dependency_group_ids(),
            Some(&[5u16, 6][..])
        );
        assert_eq!(e.reserved(), 3);
        let mut out = vec![0u8; e.body_len()];
        e.serialize_into(&mut out).unwrap();
        assert_eq!(out, deps);
        let none = [0, 9, 0x7F, 0, 1, 0, 2];
        let e = TileRegionGroupEntry::parse(&none).unwrap();
        assert!(e.region().is_none());
        assert_eq!(e.reserved(), 0x7F);
        assert!(TileRegionGroupEntry::parse(&[0, 9, 0x7F, 0, 1, 0, 2, 0]).is_err());
    }

    #[test]
    fn other_types_are_not_this_module() {
        assert!(
            NaluEntryBox::parse_box(&boxed(b"hvcC", &[0; 4]))
                .unwrap()
                .is_none()
        );
    }
}
