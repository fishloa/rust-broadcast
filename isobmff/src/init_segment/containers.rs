use super::sample_entries::{
    parse_stbl_children_notes, serialize_stbl_children, stbl_children_len,
};
use super::*;

// SampleTableBox — stbl (container)
// ---------------------------------------------------------------------------

/// Four-CC of the Sample Table Box (`stbl`, ISO/IEC 14496-12:2026 §8.5.1).
pub const STBL: [u8; 4] = *b"stbl";

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
/// Sample Table Box (`stbl`, ISO/IEC 14496-12:2026 §8.5.1): the typed and opaque children that describe one track's samples and their timing.
pub struct SampleTableBox {
    /// The children of this `stbl` in wire order: sample description, sample tables and any unmodelled boxes.
    pub children: Vec<StblChild>,
}

impl SampleTableBox {
    /// `SampleTableBox::parse`, reporting the bytes a structural table carried
    /// past its declared fields.
    pub(crate) fn parse_notes(
        bytes: &[u8],
        notes: Option<&mut crate::box_support::Notes<'_>>,
    ) -> Result<Self> {
        Ok(Self {
            children: parse_stbl_children_notes(parse_box(bytes)?.0.body, notes)?,
        })
    }
}

impl<'a> Parse<'a> for SampleTableBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_notes(bytes, None)
    }
}

impl Serialize for SampleTableBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        crate::box_types::box_len(BOX_HEADER_MIN_SIZE + stbl_children_len(&self.children))
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SampleTableBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_box_header(buf, b"stbl", need)?;
        serialize_stbl_children(&self.children, buf, &mut c)?;
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// DataInformationBox — dinf (container: dref)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
/// Data Information Box (`dinf`, ISO/IEC 14496-12:2026 §8.4.4): locates the media data referenced by this track's samples.
pub struct DataInformationBox {
    /// The contained data reference box, absent when the file carries only opaque entries.
    pub dref: Option<DataReferenceBox>,
    /// Unmodelled child boxes in wire order, preserved for a byte-exact rewrite.
    pub opaque: Vec<OpaqueBox>,
    /// The wire order of this container's children (audit r05-W12).
    pub order: ChildOrder,
}

impl DataInformationBox {
    /// Build a `dinf` from its typed parts, children in the conventional
    /// `dref`-then-opaque order.
    pub fn new(dref: Option<DataReferenceBox>, opaque: Vec<OpaqueBox>) -> Self {
        Self {
            dref,
            opaque,
            order: ChildOrder::default(),
        }
    }

    /// The QuickTime base media information header (`gmhd`), when this
    /// container reaches one.
    #[must_use]
    pub fn gmhd(&self) -> Option<crate::quicktime::gmhd::GmhdAtom> {
        self.opaque
            .iter()
            .find(|b| b.box_type == crate::quicktime::gmhd::GMHD)
            .and_then(|b| crate::quicktime::gmhd::GmhdAtom::parse_body(&b.data).ok())
    }

    /// The container's typed children, in declaration order — the input
    /// [`ChildOrder::resolve`] maps a wire order onto.
    fn typed_children(&self) -> Vec<&dyn SerializeBox<Error = crate::Error>> {
        let mut out: Vec<&dyn SerializeBox<Error = crate::Error>> = Vec::with_capacity(1);
        if let Some(ref d) = self.dref {
            out.push(d);
        }
        out
    }

    /// This container's typed children in declaration order, as four-CCs.
    fn typed_four_ccs(&self) -> Vec<&'static [u8; BOX_TYPE_SIZE]> {
        let mut out = Vec::with_capacity(1);
        if self.dref.is_some() {
            out.push(b"dref" as &'static [u8; BOX_TYPE_SIZE]);
        }
        out
    }

    /// The children to serialize, in wire order.
    fn child_order(&self) -> Vec<Option<usize>> {
        self.order.resolve(&self.typed_four_ccs())
    }
}

impl DataInformationBox {
    /// `DataInformationBox::parse`, reporting the bytes `dref` carried past
    /// its declared entry table.
    pub(crate) fn parse_notes(
        bytes: &[u8],
        mut notes: Option<&mut crate::box_support::Notes<'_>>,
    ) -> Result<Self> {
        let mut dref = None;
        let mut opaque = Vec::new();
        let mut order = ChildOrder::default();
        let parsed = parse_box(bytes)?.0;
        let degrade = notes.as_deref().is_some_and(|notes| notes.degrades());
        let (children, tail) = crate::box_support::container_children(parsed.body, degrade)?;
        if let (Some(tail), Some(notes)) = (tail, notes.as_deref_mut()) {
            notes.trailing(tail, tail.len());
        }
        for child in children {
            if child.header.box_type.is(b"dref") {
                order.push(child.four_cc());
                let parsed = DataReferenceBox::parse(child.bytes)?;
                if let Some(notes) = notes.as_deref_mut() {
                    notes.trailing(child.bytes, parsed.trailing().len());
                }
                dref = Some(parsed);
            } else {
                order.push_opaque(child.four_cc());
                opaque.push(crate::box_support::opaque_child(&child));
            }
        }
        Ok(Self {
            dref,
            opaque,
            order,
        })
    }
}

impl<'a> Parse<'a> for DataInformationBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_notes(bytes, None)
    }
}

impl Serialize for DataInformationBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE;
        for b in self.typed_children() {
            n += b.box_len();
        }
        for o in &self.opaque {
            n += o.serialized_len();
        }
        crate::box_types::box_len(n)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_container(
            b"dinf",
            self.serialized_len(),
            &self.child_order(),
            &self.typed_children(),
            &self.opaque,
            buf,
        )
    }
}

// ---------------------------------------------------------------------------
// MediaInformationBox — minf (container: vmhd/smhd, dinf, stbl)
// ---------------------------------------------------------------------------

/// Four-CC of the Media Information Box (`minf`, ISO/IEC 14496-12:2026 §8.4.4).
pub const MINF: [u8; 4] = *b"minf";

/// Typed child slots in a `minf` (§8.4.4).
pub(super) const MINF_TYPED_CHILDREN_MAX: usize = 9;

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
/// Media Information Box (`minf`, ISO/IEC 14496-12:2026 §8.4.4): holds the media-specific header, data information and sample table for one track.
pub struct MediaInformationBox {
    /// The video media header of this media information box, if present.
    pub vmhd: Option<VideoMediaHeaderBox>,
    /// The sound media header of this media information box, if present.
    pub smhd: Option<SoundMediaHeaderBox>,
    /// The null media header (`nmhd`, §8.4.5.2), when present.
    pub nmhd: Option<NullMediaHeaderBox>,
    /// The hint media header (`hmhd`, §12.4.3.1), when present.
    pub hmhd: Option<HintMediaHeaderBox>,
    /// The volumetric visual media header (`vvhd`, §12.9.2), when present.
    pub vvhd: Option<VolumetricVisualMediaHeaderBox>,
    /// The subtitle media header (`sthd`, §12.6.2), when present.
    pub sthd: Option<SubtitleMediaHeaderBox>,
    /// The QuickTime base media information header (`gmhd`), when present.
    pub gmhd: Option<crate::quicktime::gmhd::GmhdAtom>,
    /// The data information box locating this media's data, if present.
    pub dinf: Option<DataInformationBox>,
    /// The sample table box describing this media's samples and timing, if present.
    pub stbl: Option<SampleTableBox>,
    /// Unmodelled child boxes in wire order, preserved for a byte-exact rewrite.
    pub opaque: Vec<OpaqueBox>,
    /// The wire order of this container's children (audit r05-W12).
    pub order: ChildOrder,
}

impl MediaInformationBox {
    /// Build a `minf` from its typed parts, children in the conventional
    /// sequence (media header, `dinf`, `stbl`, then opaque).
    pub fn new(
        vmhd: Option<VideoMediaHeaderBox>,
        smhd: Option<SoundMediaHeaderBox>,
        dinf: Option<DataInformationBox>,
        stbl: Option<SampleTableBox>,
        opaque: Vec<OpaqueBox>,
    ) -> Self {
        Self {
            vmhd,
            smhd,
            nmhd: None,
            hmhd: None,
            vvhd: None,
            sthd: None,
            gmhd: None,
            dinf,
            stbl,
            opaque,
            order: ChildOrder::default(),
        }
    }
}

impl MediaInformationBox {
    /// Install an opaque media header (`sthd` / `nmhd`, which this crate does
    /// not model) as the **first** `minf` child, ahead of `dinf`/`stbl` —
    /// ISO/IEC 14496-12:2026 §7.3.4 requires the media header first, and the
    /// default "typed first, opaque last" order would put it after `stbl`.
    pub fn set_leading_opaque_header(&mut self, header: OpaqueBox) {
        let mut order = ChildOrder::default();
        order.push_opaque(header.box_type);
        if self.vmhd.is_some() {
            order.push(*b"vmhd");
        }
        if self.smhd.is_some() {
            order.push(*b"smhd");
        }
        if self.nmhd.is_some() {
            order.push(*b"nmhd");
        }
        if self.hmhd.is_some() {
            order.push(*b"hmhd");
        }
        if self.vvhd.is_some() {
            order.push(*b"vvhd");
        }
        if self.sthd.is_some() {
            order.push(*b"sthd");
        }
        if self.gmhd.is_some() {
            order.push(*b"gmhd");
        }
        if self.dinf.is_some() {
            order.push(*b"dinf");
        }
        if self.stbl.is_some() {
            order.push(*b"stbl");
        }
        self.opaque.insert(0, header);
        self.order = order;
    }

    /// The QuickTime base media information header (`gmhd`), when this `minf`
    /// carries one.
    #[must_use]
    pub fn gmhd(&self) -> Option<crate::quicktime::gmhd::GmhdAtom> {
        self.gmhd.clone()
    }

    /// The media information header this `minf` carries (§8.4.5), when the
    /// crate models its four-CC.
    #[must_use]
    pub fn media_header(&self) -> Option<MediaInformationHeader> {
        if let Some(b) = &self.vmhd {
            return Some(MediaInformationHeader::Video(b.clone()));
        }
        if let Some(b) = &self.smhd {
            return Some(MediaInformationHeader::Sound(b.clone()));
        }
        if let Some(b) = &self.nmhd {
            return Some(MediaInformationHeader::Null(b.clone()));
        }
        if let Some(b) = &self.hmhd {
            return Some(MediaInformationHeader::Hint(b.clone()));
        }
        if let Some(b) = &self.vvhd {
            return Some(MediaInformationHeader::Volumetric(b.clone()));
        }
        self.sthd
            .as_ref()
            .map(|b| MediaInformationHeader::Subtitle(b.clone()))
    }

    /// The container's typed children, in declaration order — the input
    /// [`ChildOrder::resolve`] maps a wire order onto.
    fn typed_children(&self) -> Vec<&dyn SerializeBox<Error = crate::Error>> {
        let mut out: Vec<&dyn SerializeBox<Error = crate::Error>> =
            Vec::with_capacity(MINF_TYPED_CHILDREN_MAX);
        if let Some(ref b) = self.vmhd {
            out.push(b);
        }
        if let Some(ref b) = self.smhd {
            out.push(b);
        }
        if let Some(ref b) = self.nmhd {
            out.push(b);
        }
        if let Some(ref b) = self.hmhd {
            out.push(b);
        }
        if let Some(ref b) = self.vvhd {
            out.push(b);
        }
        if let Some(ref b) = self.sthd {
            out.push(b);
        }
        if let Some(ref b) = self.gmhd {
            out.push(b);
        }
        if let Some(ref b) = self.dinf {
            out.push(b);
        }
        if let Some(ref b) = self.stbl {
            out.push(b);
        }
        out
    }

    /// This container's typed children in declaration order, as four-CCs.
    fn typed_four_ccs(&self) -> Vec<&'static [u8; BOX_TYPE_SIZE]> {
        let mut out = Vec::with_capacity(MINF_TYPED_CHILDREN_MAX);
        if self.vmhd.is_some() {
            out.push(b"vmhd" as &'static [u8; BOX_TYPE_SIZE]);
        }
        if self.smhd.is_some() {
            out.push(b"smhd" as &'static [u8; BOX_TYPE_SIZE]);
        }
        if self.nmhd.is_some() {
            out.push(b"nmhd" as &'static [u8; BOX_TYPE_SIZE]);
        }
        if self.hmhd.is_some() {
            out.push(b"hmhd" as &'static [u8; BOX_TYPE_SIZE]);
        }
        if self.vvhd.is_some() {
            out.push(b"vvhd" as &'static [u8; BOX_TYPE_SIZE]);
        }
        if self.sthd.is_some() {
            out.push(b"sthd" as &'static [u8; BOX_TYPE_SIZE]);
        }
        if self.gmhd.is_some() {
            out.push(b"gmhd" as &'static [u8; BOX_TYPE_SIZE]);
        }
        if self.dinf.is_some() {
            out.push(b"dinf" as &'static [u8; BOX_TYPE_SIZE]);
        }
        if self.stbl.is_some() {
            out.push(b"stbl" as &'static [u8; BOX_TYPE_SIZE]);
        }
        out
    }

    fn child_order(&self) -> Vec<Option<usize>> {
        self.order.resolve(&self.typed_four_ccs())
    }
}

impl MediaInformationBox {
    /// `MediaInformationBox::parse`, keeping a media header or `gmhd` the
    /// crate cannot represent opaque in its own position and reporting it, and
    /// recursing into `dinf`/`stbl`.
    pub(crate) fn parse_notes(
        bytes: &[u8],
        mut notes: Option<&mut crate::box_support::Notes<'_>>,
    ) -> Result<Self> {
        let mut vmhd = None;
        let mut smhd = None;
        let mut nmhd = None;
        let mut sthd = None;
        let mut hmhd = None;
        let mut vvhd = None;
        let mut gmhd = None;
        let mut dinf = None;
        let mut stbl = None;
        let mut opaque = Vec::new();
        let mut order = ChildOrder::default();
        let parsed = parse_box(bytes)?.0;
        let degrade = notes.as_deref().is_some_and(|notes| notes.degrades());
        let (children, tail) = crate::box_support::container_children(parsed.body, degrade)?;
        if let (Some(tail), Some(notes)) = (tail, notes.as_deref_mut()) {
            notes.trailing(tail, tail.len());
        }
        for child in children {
            match &child.four_cc() {
                b"vmhd" => {
                    vmhd = crate::box_support::keep_or_note(
                        child.bytes,
                        notes.as_deref_mut(),
                        |bytes| VideoMediaHeaderBox::parse(bytes),
                    )?
                    .filter(|header| {
                        crate::box_types::compact_form(child.bytes)
                            .is_ok_and(|compact| crate::box_support::same_bytes(header, &compact))
                    });
                    if vmhd.is_some() {
                        order.push(child.four_cc());
                    } else {
                        order.push_opaque(child.four_cc());
                        opaque.push(crate::box_support::opaque_child(&child));
                    }
                }
                b"smhd" => {
                    smhd = crate::box_support::keep_or_note(
                        child.bytes,
                        notes.as_deref_mut(),
                        |bytes| SoundMediaHeaderBox::parse(bytes),
                    )?
                    .filter(|header| {
                        crate::box_types::compact_form(child.bytes)
                            .is_ok_and(|compact| crate::box_support::same_bytes(header, &compact))
                    });
                    if smhd.is_some() {
                        order.push(child.four_cc());
                    } else {
                        order.push_opaque(child.four_cc());
                        opaque.push(crate::box_support::opaque_child(&child));
                    }
                }
                b"nmhd" => {
                    nmhd = crate::box_support::keep_or_note(
                        child.bytes,
                        notes.as_deref_mut(),
                        |bytes| NullMediaHeaderBox::parse(bytes),
                    )?
                    .filter(|header| {
                        crate::box_types::compact_form(child.bytes)
                            .is_ok_and(|compact| crate::box_support::same_bytes(header, &compact))
                    });
                    if nmhd.is_some() {
                        order.push(child.four_cc());
                    } else {
                        order.push_opaque(child.four_cc());
                        opaque.push(crate::box_support::opaque_child(&child));
                    }
                }
                b"hmhd" => {
                    hmhd = crate::box_support::keep_or_note(
                        child.bytes,
                        notes.as_deref_mut(),
                        |bytes| HintMediaHeaderBox::parse(bytes),
                    )?
                    .filter(|header| {
                        crate::box_types::compact_form(child.bytes)
                            .is_ok_and(|compact| crate::box_support::same_bytes(header, &compact))
                    });
                    if hmhd.is_some() {
                        order.push(child.four_cc());
                    } else {
                        order.push_opaque(child.four_cc());
                        opaque.push(crate::box_support::opaque_child(&child));
                    }
                }
                b"vvhd" => {
                    vvhd = crate::box_support::keep_or_note(
                        child.bytes,
                        notes.as_deref_mut(),
                        |bytes| VolumetricVisualMediaHeaderBox::parse(bytes),
                    )?
                    .filter(|header| {
                        crate::box_types::compact_form(child.bytes)
                            .is_ok_and(|compact| crate::box_support::same_bytes(header, &compact))
                    });
                    if vvhd.is_some() {
                        order.push(child.four_cc());
                    } else {
                        order.push_opaque(child.four_cc());
                        opaque.push(crate::box_support::opaque_child(&child));
                    }
                }
                b"sthd" => {
                    sthd = crate::box_support::keep_or_note(
                        child.bytes,
                        notes.as_deref_mut(),
                        |bytes| SubtitleMediaHeaderBox::parse(bytes),
                    )?
                    .filter(|header| {
                        crate::box_types::compact_form(child.bytes)
                            .is_ok_and(|compact| crate::box_support::same_bytes(header, &compact))
                    });
                    if sthd.is_some() {
                        order.push(child.four_cc());
                    } else {
                        order.push_opaque(child.four_cc());
                        opaque.push(crate::box_support::opaque_child(&child));
                    }
                }
                b"gmhd" => {
                    let typed = crate::box_support::keep_or_note(
                        child.bytes,
                        notes.as_deref_mut(),
                        crate::quicktime::gmhd::GmhdAtom::parse_box,
                    )?
                    .filter(|atom| crate::box_support::same_bytes(atom, child.bytes));
                    if typed.is_some() {
                        order.push(child.four_cc());
                    } else {
                        order.push_opaque(child.four_cc());
                        opaque.push(crate::box_support::opaque_child(&child));
                    }
                    gmhd = typed;
                }
                b"dinf" => {
                    order.push(child.four_cc());
                    dinf = Some(DataInformationBox::parse_notes(
                        child.bytes,
                        notes.as_deref_mut(),
                    )?);
                }
                b"stbl" => {
                    order.push(child.four_cc());
                    stbl = Some(SampleTableBox::parse_notes(
                        child.bytes,
                        notes.as_deref_mut(),
                    )?);
                }
                // A subtitle track's `sthd` and a data track's `nmhd` are not
                // modelled (no fields to carry — §12.6.2/§8.4.5.2 are both
                // headerless FullBoxes), but they are preserved *in place*:
                // §7.3.4 puts a media header first in `minf`, and the old
                // "typed first, opaque last" serializer moved them after
                // `stbl`, where strict readers reject them (audit r05-W12).
                _ => {
                    order.push_opaque(child.four_cc());
                    opaque.push(crate::box_support::opaque_child(&child));
                }
            }
        }
        Ok(Self {
            vmhd,
            smhd,
            nmhd,
            hmhd,
            vvhd,
            sthd,
            gmhd,
            dinf,
            stbl,
            opaque,
            order,
        })
    }
}

impl<'a> Parse<'a> for MediaInformationBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_notes(bytes, None)
    }
}

impl Serialize for MediaInformationBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE;
        for b in self.typed_children() {
            n += b.box_len();
        }
        for o in &self.opaque {
            n += o.serialized_len();
        }
        crate::box_types::box_len(n)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_container(
            b"minf",
            self.serialized_len(),
            &self.child_order(),
            &self.typed_children(),
            &self.opaque,
            buf,
        )
    }
}

// ---------------------------------------------------------------------------
// MediaBox — mdia (container: mdhd, hdlr, minf)
// ---------------------------------------------------------------------------

/// Four-CC of the Media Box (`mdia`, ISO/IEC 14496-12:2026 §8.4.1).
pub const MDIA: [u8; 4] = *b"mdia";

/// Typed child slots in an `mdia` (§8.4.1).
pub(super) const MDIA_TYPED_CHILDREN_MAX: usize = 4;

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
/// Media Box (`mdia`, ISO/IEC 14496-12:2026 §8.4.1): holds the media header, handler and media information for one track.
pub struct MediaBox {
    /// The media header declaring this media's timescale and duration.
    pub mdhd: Option<MediaHeaderBox>,
    /// The handler box naming this media's handler type and name.
    pub hdlr: Option<HandlerBox>,
    /// The media information box holding the media header and sample table.
    pub minf: Option<MediaInformationBox>,
    /// The extended language tag (§8.4.6), when present.
    pub elng: Option<crate::track_desc::ExtendedLanguageBox>,
    /// Unmodelled child boxes in wire order, preserved for a byte-exact rewrite.
    pub opaque: Vec<OpaqueBox>,
    /// The wire order of this container's children (audit r05-W12).
    pub order: ChildOrder,
}

impl MediaBox {
    /// Build an `mdia` from its typed parts, children in the conventional
    /// `mdhd`, `hdlr`, `minf` sequence.
    pub fn new(
        mdhd: Option<MediaHeaderBox>,
        hdlr: Option<HandlerBox>,
        minf: Option<MediaInformationBox>,
        opaque: Vec<OpaqueBox>,
    ) -> Self {
        Self {
            mdhd,
            hdlr,
            minf,
            elng: None,
            opaque,
            order: ChildOrder::default(),
        }
    }
}

impl MediaBox {
    /// The QuickTime base media information header (`gmhd`), when this
    /// container reaches one.
    #[must_use]
    pub fn gmhd(&self) -> Option<crate::quicktime::gmhd::GmhdAtom> {
        self.minf.as_ref().and_then(|minf| minf.gmhd())
    }

    /// The container's typed children, in declaration order — the input
    /// [`ChildOrder::resolve`] maps a wire order onto.
    fn typed_children(&self) -> Vec<&dyn SerializeBox<Error = crate::Error>> {
        let mut out: Vec<&dyn SerializeBox<Error = crate::Error>> =
            Vec::with_capacity(MDIA_TYPED_CHILDREN_MAX);
        if let Some(ref b) = self.mdhd {
            out.push(b);
        }
        if let Some(ref b) = self.hdlr {
            out.push(b);
        }
        if let Some(ref b) = self.minf {
            out.push(b);
        }
        if let Some(ref b) = self.elng {
            out.push(b);
        }
        out
    }

    /// This container's typed children in declaration order, as four-CCs.
    fn typed_four_ccs(&self) -> Vec<&'static [u8; BOX_TYPE_SIZE]> {
        let mut out = Vec::with_capacity(MDIA_TYPED_CHILDREN_MAX);
        if self.mdhd.is_some() {
            out.push(b"mdhd" as &'static [u8; BOX_TYPE_SIZE]);
        }
        if self.hdlr.is_some() {
            out.push(b"hdlr" as &'static [u8; BOX_TYPE_SIZE]);
        }
        if self.minf.is_some() {
            out.push(b"minf" as &'static [u8; BOX_TYPE_SIZE]);
        }
        if self.elng.is_some() {
            out.push(b"elng" as &'static [u8; BOX_TYPE_SIZE]);
        }
        out
    }

    fn child_order(&self) -> Vec<Option<usize>> {
        self.order.resolve(&self.typed_four_ccs())
    }
}

impl MediaBox {
    /// `MediaBox::parse`, keeping an `elng` the crate cannot represent opaque
    /// in its own position and reporting it, and recursing into `minf`.
    pub(crate) fn parse_notes(
        bytes: &[u8],
        mut notes: Option<&mut crate::box_support::Notes<'_>>,
    ) -> Result<Self> {
        let mut mdhd = None;
        let mut hdlr = None;
        let mut minf = None;
        let mut elng = None;
        let mut opaque = Vec::new();
        let mut order = ChildOrder::default();
        let parsed = parse_box(bytes)?.0;
        let degrade = notes.as_deref().is_some_and(|notes| notes.degrades());
        let (children, tail) = crate::box_support::container_children(parsed.body, degrade)?;
        if let (Some(tail), Some(notes)) = (tail, notes.as_deref_mut()) {
            notes.trailing(tail, tail.len());
        }
        for child in children {
            match &child.four_cc() {
                b"mdhd" => {
                    order.push(child.four_cc());
                    mdhd = Some(MediaHeaderBox::parse(child.bytes)?);
                }
                b"hdlr" => {
                    order.push(child.four_cc());
                    hdlr = Some(HandlerBox::parse(child.bytes)?);
                }
                b"minf" => {
                    order.push(child.four_cc());
                    minf = Some(MediaInformationBox::parse_notes(
                        child.bytes,
                        notes.as_deref_mut(),
                    )?);
                }
                b"elng" => match crate::box_support::keep_or_note(
                    child.bytes,
                    notes.as_deref_mut(),
                    |bytes| crate::track_desc::ExtendedLanguageBox::parse(bytes),
                )? {
                    Some(parsed) => {
                        order.push(child.four_cc());
                        elng = Some(parsed);
                    }
                    None => {
                        order.push_opaque(child.four_cc());
                        opaque.push(crate::box_support::opaque_child(&child));
                    }
                },
                _ => {
                    order.push_opaque(child.four_cc());
                    opaque.push(crate::box_support::opaque_child(&child));
                }
            }
        }
        Ok(Self {
            mdhd,
            hdlr,
            minf,
            elng,
            opaque,
            order,
        })
    }
}

impl<'a> Parse<'a> for MediaBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_notes(bytes, None)
    }
}

impl Serialize for MediaBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE;
        for b in self.typed_children() {
            n += b.box_len();
        }
        for o in &self.opaque {
            n += o.serialized_len();
        }
        crate::box_types::box_len(n)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_container(
            b"mdia",
            self.serialized_len(),
            &self.child_order(),
            &self.typed_children(),
            &self.opaque,
            buf,
        )
    }
}

// ---------------------------------------------------------------------------
// EditBox — edts (container: elst)
// ---------------------------------------------------------------------------

/// Four-CC of the Edit Box (`edts`, ISO/IEC 14496-12:2026 §8.6.5).
pub const EDTS: [u8; 4] = *b"edts";

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
/// Edit Box (`edts`, ISO/IEC 14496-12:2026 §8.6.5): holds the edit list mapping presentation time to media time.
pub struct EditBox {
    /// The edit list mapping the presentation timeline to the media timeline.
    pub elst: Option<crate::timing::EditListBox>,
    /// Unmodelled child boxes in wire order, preserved for a byte-exact rewrite.
    pub opaque: Vec<OpaqueBox>,
    /// The wire order of this container's children (audit r05-W12).
    pub order: ChildOrder,
}

impl EditBox {
    /// Build an `edts` from its typed parts, children in the conventional
    /// `elst`-then-opaque order.
    pub fn new(elst: Option<crate::timing::EditListBox>, opaque: Vec<OpaqueBox>) -> Self {
        Self {
            elst,
            opaque,
            order: ChildOrder::default(),
        }
    }

    /// The QuickTime base media information header (`gmhd`), when this
    /// container reaches one.
    #[must_use]
    pub fn gmhd(&self) -> Option<crate::quicktime::gmhd::GmhdAtom> {
        self.opaque
            .iter()
            .find(|b| b.box_type == crate::quicktime::gmhd::GMHD)
            .and_then(|b| crate::quicktime::gmhd::GmhdAtom::parse_body(&b.data).ok())
    }

    /// The container's typed children, in declaration order — the input
    /// [`ChildOrder::resolve`] maps a wire order onto.
    fn typed_children(&self) -> Vec<&dyn SerializeBox<Error = crate::Error>> {
        let mut out: Vec<&dyn SerializeBox<Error = crate::Error>> = Vec::with_capacity(1);
        if let Some(ref b) = self.elst {
            out.push(b);
        }
        out
    }

    /// This container's typed children in declaration order, as four-CCs.
    fn typed_four_ccs(&self) -> Vec<&'static [u8; BOX_TYPE_SIZE]> {
        let mut out = Vec::with_capacity(1);
        if self.elst.is_some() {
            out.push(b"elst" as &'static [u8; BOX_TYPE_SIZE]);
        }
        out
    }

    fn child_order(&self) -> Vec<Option<usize>> {
        self.order.resolve(&self.typed_four_ccs())
    }
}

impl<'a> Parse<'a> for EditBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut elst = None;
        let mut opaque = Vec::new();
        let mut order = ChildOrder::default();
        let parsed = parse_box(bytes)?.0;
        let (children, _) = crate::box_support::container_children(parsed.body, false)?;
        for child in children {
            if child.header.box_type.is(b"elst") {
                order.push(child.four_cc());
                elst = Some(crate::timing::EditListBox::parse(child.bytes)?);
            } else {
                order.push_opaque(child.four_cc());
                opaque.push(OpaqueBox {
                    box_type: child.four_cc(),
                    data: child.payload().to_vec(),
                    to_end: child.to_end(),
                    largesize: child.has_largesize(),
                });
            }
        }
        Ok(Self {
            elst,
            opaque,
            order,
        })
    }
}

impl Serialize for EditBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE;
        for b in self.typed_children() {
            n += b.box_len();
        }
        for o in &self.opaque {
            n += o.serialized_len();
        }
        crate::box_types::box_len(n)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_container(
            &EDTS,
            self.serialized_len(),
            &self.child_order(),
            &self.typed_children(),
            &self.opaque,
            buf,
        )
    }
}

// ---------------------------------------------------------------------------
// TrackBox — trak (container: tkhd, edts?, mdia, …)
// ---------------------------------------------------------------------------

/// Four-CC of the Track Box (`trak`, ISO/IEC 14496-12:2026 §8.3.1).
pub const TRAK: [u8; 4] = *b"trak";

/// Typed child slots in a `trak` (§8.3.1).
pub(super) const TRAK_TYPED_CHILDREN_MAX: usize = 4;

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
/// Track Box (`trak`, ISO/IEC 14496-12:2026 §8.3.1): one track's header, edits and media.
pub struct TrackBox {
    /// The track header declaring this track's identifier, duration and geometry.
    pub tkhd: TrackHeaderBox,
    /// The edit box holding this track's edit list.
    pub edts: Option<EditBox>,
    /// The media box holding this track's media header, handler and media information.
    pub mdia: Option<MediaBox>,
    /// The track groups (§8.3.4), when present.
    pub trgr: Option<crate::track_desc::TrackGroupBox>,
    /// Unmodelled child boxes in wire order, preserved for a byte-exact rewrite.
    pub opaque: Vec<OpaqueBox>,
    /// The wire order of this container's children (audit r05-W12).
    pub order: ChildOrder,
}

impl TrackBox {
    /// The track's `tref` (ISO/IEC 14496-12:2026 §8.3.3), parsed from the
    /// opaque child that round-trips in place; `None` when the track has none.
    pub fn track_references(&self) -> Result<Option<crate::track_reference::TrackReferenceBox>> {
        self.opaque
            .iter()
            .find(|b| b.box_type == *b"tref")
            .map(|b| crate::track_reference::TrackReferenceBox::parse_body(&b.data))
            .transpose()
    }

    /// The track's sample-group mappings, from both `sbgp` and `csgp`, in
    /// wire order.
    ///
    /// Both box types feed the one [`crate::sample_groups::SampleGroupMapping`]
    /// lookup, so a caller never reads two shapes for the same fact.
    /// `max_samples` caps a compact mapping's expansion; pass
    /// [`crate::limits::DEFAULT_MAX_SAMPLES_PER_TRACK`](crate::limits)
    /// as `usize` for the crate's hostile-input default.
    pub fn sample_group_mappings(
        &self,
        max_samples: usize,
    ) -> Result<Vec<crate::sample_groups::SampleGroupMapping>> {
        let Some(stbl) = self
            .mdia
            .as_ref()
            .and_then(|mdia| mdia.minf.as_ref())
            .and_then(|minf| minf.stbl.as_ref())
        else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for child in &stbl.children {
            match child {
                StblChild::Csgp(csgp) => out.push(csgp.mapping_with_limit(max_samples)?),
                StblChild::Opaque(bytes)
                    if bytes.get(BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE)
                        == Some(b"sbgp".as_slice()) =>
                {
                    out.push(crate::sample_groups::SampleToGroupBox::parse(bytes)?.mapping());
                }
                _ => {}
            }
        }
        Ok(out)
    }

    /// The track's typed `udta`/`meta` metadata, when either is present.
    ///
    /// The boxes themselves stay in [`TrackBox::opaque`] so every existing
    /// init-segment golden re-serialises byte for byte; this reads them on
    /// demand under the caller's [`Limits`].
    pub fn metadata(&self, limits: &Limits) -> Result<Option<crate::metadata::Metadata>> {
        metadata_of_opaque(&self.opaque, limits)
    }

    /// Build a `trak` from its typed parts, children in the conventional
    /// `tkhd`, `edts`, `mdia` sequence.
    pub fn new(
        tkhd: TrackHeaderBox,
        edts: Option<EditBox>,
        mdia: Option<MediaBox>,
        opaque: Vec<OpaqueBox>,
    ) -> Self {
        Self {
            tkhd,
            edts,
            mdia,
            trgr: None,
            opaque,
            order: ChildOrder::default(),
        }
    }

    /// The QuickTime base media information header (`gmhd`), when this
    /// container reaches one.
    #[must_use]
    pub fn gmhd(&self) -> Option<crate::quicktime::gmhd::GmhdAtom> {
        self.mdia.as_ref().and_then(|mdia| mdia.gmhd())
    }

    /// The container's typed children, in declaration order — the input
    /// [`ChildOrder::resolve`] maps a wire order onto.
    fn typed_children(&self) -> Vec<&dyn SerializeBox<Error = crate::Error>> {
        let mut out: Vec<&dyn SerializeBox<Error = crate::Error>> =
            Vec::with_capacity(TRAK_TYPED_CHILDREN_MAX);
        out.push(&self.tkhd);
        if let Some(ref b) = self.edts {
            out.push(b);
        }
        if let Some(ref b) = self.mdia {
            out.push(b);
        }
        if let Some(ref b) = self.trgr {
            out.push(b);
        }
        out
    }

    /// This container's typed children in declaration order, as four-CCs.
    fn typed_four_ccs(&self) -> Vec<&'static [u8; BOX_TYPE_SIZE]> {
        let mut out = Vec::with_capacity(TRAK_TYPED_CHILDREN_MAX);
        out.push(b"tkhd" as &'static [u8; BOX_TYPE_SIZE]);
        if self.edts.is_some() {
            out.push(b"edts");
        }
        if self.mdia.is_some() {
            out.push(b"mdia");
        }
        if self.trgr.is_some() {
            out.push(b"trgr");
        }
        out
    }

    fn child_order(&self) -> Vec<Option<usize>> {
        self.order.resolve(&self.typed_four_ccs())
    }
}

impl TrackBox {
    /// `TrackBox::parse`, keeping a non-structural child (`edts`, `trgr`) the
    /// crate cannot represent opaque in its own position and reporting it, and
    /// recursing into `mdia`.
    pub(crate) fn parse_notes(
        bytes: &[u8],
        mut notes: Option<&mut crate::box_support::Notes<'_>>,
        limits: &Limits,
    ) -> Result<Self> {
        let mut tkhd = None;
        let mut edts = None;
        let mut mdia = None;
        let mut trgr = None;
        let mut opaque = Vec::new();
        let mut order = ChildOrder::default();
        let parsed = parse_box(bytes)?.0;
        let degrade = notes.as_deref().is_some_and(|notes| notes.degrades());
        let (children, tail) = crate::box_support::container_children(parsed.body, degrade)?;
        if let (Some(tail), Some(notes)) = (tail, notes.as_deref_mut()) {
            notes.trailing(tail, tail.len());
        }
        for child in children {
            match &child.four_cc() {
                b"tkhd" => {
                    order.push(child.four_cc());
                    tkhd = Some(TrackHeaderBox::parse(child.bytes)?);
                }
                b"edts" => match crate::box_support::keep_or_note(
                    child.bytes,
                    notes.as_deref_mut(),
                    |bytes| EditBox::parse(bytes),
                )? {
                    Some(parsed) => {
                        order.push(child.four_cc());
                        edts = Some(parsed);
                    }
                    None => {
                        order.push_opaque(child.four_cc());
                        opaque.push(crate::box_support::opaque_child(&child));
                    }
                },
                b"mdia" => {
                    order.push(child.four_cc());
                    mdia = Some(MediaBox::parse_notes(child.bytes, notes.as_deref_mut())?);
                }
                b"trgr" => match crate::box_support::keep_or_note(
                    child.bytes,
                    notes.as_deref_mut(),
                    |bytes| crate::track_desc::TrackGroupBox::parse(bytes),
                )? {
                    Some(parsed) => {
                        order.push(child.four_cc());
                        trgr = Some(parsed);
                    }
                    None => {
                        order.push_opaque(child.four_cc());
                        opaque.push(crate::box_support::opaque_child(&child));
                    }
                },
                // `tref`/`udta`/`meta` stay opaque, in place.
                _ => {
                    if let Some(notes) = notes.as_deref_mut() {
                        crate::box_support::note_metadata_child(&child, limits, notes);
                    }
                    order.push_opaque(child.four_cc());
                    opaque.push(crate::box_support::opaque_child(&child));
                }
            }
        }
        Ok(Self {
            tkhd: tkhd.ok_or(Error::BufferTooShort(BufferTooShort::new(
                0,
                0,
                "trak missing tkhd",
            )))?,
            edts,
            mdia,
            trgr,
            opaque,
            order,
        })
    }
}

impl<'a> ParseWith<'a> for TrackBox {
    type Limits = Limits;
    type Error = Error;
    fn parse_with(bytes: &'a [u8], limits: &Limits) -> Result<Self> {
        Self::parse_notes(bytes, None, limits)
    }
}

impl Serialize for TrackBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE;
        for b in self.typed_children() {
            n += b.box_len();
        }
        for o in &self.opaque {
            n += o.serialized_len();
        }
        crate::box_types::box_len(n)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_container(
            b"trak",
            self.serialized_len(),
            &self.child_order(),
            &self.typed_children(),
            &self.opaque,
            buf,
        )
    }
}

/// Parse the `udta`/`meta` children of an opaque child list into the logical
/// [`Metadata`](crate::metadata::Metadata) view.
pub(super) fn metadata_of_opaque(
    opaque: &[OpaqueBox],
    limits: &Limits,
) -> Result<Option<crate::metadata::Metadata>> {
    let mut metadata = crate::metadata::Metadata::default();
    let mut any = false;
    for child in opaque {
        match &child.box_type {
            b"udta" => {
                let udta = crate::metadata::Udta::parse_body(&child.data, limits)?;
                metadata
                    .items
                    .extend(crate::metadata::Metadata::from_udta(&udta).items);
                any = true;
            }
            b"meta" => {
                let meta = crate::metadata::Meta::parse_body(&child.data, limits)?;
                metadata
                    .items
                    .extend(crate::metadata::Metadata::from_meta(&meta).items);
                any = true;
            }
            _ => {}
        }
    }
    Ok(any.then_some(metadata))
}

// ---------------------------------------------------------------------------
