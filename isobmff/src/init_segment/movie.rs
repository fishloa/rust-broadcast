use super::containers::metadata_of_opaque;
use super::*;

// MovieBox — moov (container: mvhd, trak*, …) — THE TOP-LEVEL TYPE
// ---------------------------------------------------------------------------

/// Fixed typed children of a `moov` before its `trak`s (§8.2.1).
pub(super) const MOOV_FIXED_TYPED_CHILDREN: usize = 2;

/// `trex` fixed body length after the box header (§8.8.3).
pub(super) const TREX_BODY_LEN: usize = 24;
/// `trex` box length (§8.8.3).
pub(super) const TREX_LEN: usize = BOX_HEADER_MIN_SIZE + TREX_BODY_LEN;
/// Offset of `trex` `flags` within its body (§8.8.3).
pub(super) const TREX_FLAGS_OFFSET: usize = FULLBOX_VERSION_LEN;
/// Offset of `trex` `track_ID` within its body (§8.8.3).
pub(super) const TREX_TRACK_ID_OFFSET: usize = 4;
/// Offset of `trex` `default_sample_description_index` within its body (§8.8.3).
pub(super) const TREX_SAMPLE_DESCRIPTION_INDEX_OFFSET: usize = 8;
/// Offset of `trex` `default_sample_duration` within its body (§8.8.3).
pub(super) const TREX_SAMPLE_DURATION_OFFSET: usize = 12;
/// Offset of `trex` `default_sample_size` within its body (§8.8.3).
pub(super) const TREX_SAMPLE_SIZE_OFFSET: usize = 16;
/// Offset of `trex` `default_sample_flags` within its body (§8.8.3).
pub(super) const TREX_SAMPLE_FLAGS_OFFSET: usize = 20;

/// Four-CC of the Track Extends Box (§8.8.3).
pub const TREX: [u8; 4] = *b"trex";

/// Track Extends Box (`trex`) — ISO/IEC 14496-12:2026 §8.8.3.
///
/// Declares per-track defaults for the samples carried in movie fragments. A
/// fragmented-init `moov` carries one `trex` per track inside [`MovieExtendsBox`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct TrackExtendsBox {
    /// FullBox version (0).
    pub version: u8,
    /// FullBox flags (0).
    pub flags: u32,
    /// The track these defaults apply to.
    pub track_id: TrackId,
    /// Default `stsd` entry index (1-based).
    pub default_sample_description_index: u32,
    /// Default sample duration (movie timescale units).
    pub default_sample_duration: u32,
    /// Default sample size in bytes.
    pub default_sample_size: u32,
    /// Default per-sample flags (§8.8.3 sample flags layout).
    pub default_sample_flags: u32,
}

impl<'a> Parse<'a> for TrackExtendsBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = crate::box_types::box_body(bytes, TREX_BODY_LEN, "trex")?;
        let version = body[0];
        let flags = Reader::at(body, TREX_FLAGS_OFFSET).u24("flags")?;
        Ok(Self {
            version,
            flags,
            track_id: TrackId::new(Reader::at(body, TREX_TRACK_ID_OFFSET).u32("trex_track_id")?),
            default_sample_description_index: Reader::at(
                body,
                TREX_SAMPLE_DESCRIPTION_INDEX_OFFSET,
            )
            .u32("default_sample_description_index")?,
            default_sample_duration: Reader::at(body, TREX_SAMPLE_DURATION_OFFSET)
                .u32("default_sample_duration")?,
            default_sample_size: Reader::at(body, TREX_SAMPLE_SIZE_OFFSET)
                .u32("default_sample_size")?,
            default_sample_flags: Reader::at(body, TREX_SAMPLE_FLAGS_OFFSET)
                .u32("default_sample_flags")?,
        })
    }
}

impl Serialize for TrackExtendsBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        TREX_LEN
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, TREX_LEN, "TrackExtendsBox")?;
        let u32_len = core::mem::size_of::<u32>();
        let mut c = 0usize;
        buf[c..c + u32_len].copy_from_slice(&(TREX_LEN as u32).to_be_bytes());
        c += u32_len;
        buf[c..c + BOX_TYPE_SIZE].copy_from_slice(b"trex");
        c += BOX_TYPE_SIZE;
        buf[c] = self.version;
        c += FULLBOX_VERSION_LEN;
        let fb = self.flags.to_be_bytes();
        buf[c..c + FULLBOX_FLAGS_WIDTH].copy_from_slice(&fb[FULLBOX_VERSION_LEN..]);
        c += FULLBOX_FLAGS_WIDTH;
        buf[c..c + u32_len].copy_from_slice(&self.track_id.value().to_be_bytes());
        c += u32_len;
        buf[c..c + u32_len].copy_from_slice(&self.default_sample_description_index.to_be_bytes());
        c += u32_len;
        buf[c..c + u32_len].copy_from_slice(&self.default_sample_duration.to_be_bytes());
        c += u32_len;
        buf[c..c + u32_len].copy_from_slice(&self.default_sample_size.to_be_bytes());
        c += u32_len;
        buf[c..c + u32_len].copy_from_slice(&self.default_sample_flags.to_be_bytes());
        c += u32_len;
        Ok(c)
    }
}

/// Movie Extends Box (`mvex`) — ISO/IEC 14496-12:2026 §8.8.1.
///
/// Signals that the movie is fragmented and carries the per-track [`TrackExtendsBox`]
/// defaults. Any other children are preserved verbatim in `opaque`, at the
/// position they occupied on the wire — see [`MovieExtendsBox::order`].
///
/// Movie Extends Header Box (`mehd`) — ISO/IEC 14496-12:2026 §8.8.2.
///
/// The presentation's whole duration, fragments included, in the movie
/// timescale. Version 1 widens `fragment_duration` to 64 bits.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MovieExtendsHeaderBox {
    version: u8,
    flags: u32,
    fragment_duration: u64,
}

impl MovieExtendsHeaderBox {
    /// A version-0 header.
    #[must_use]
    pub const fn new(fragment_duration: u32) -> Self {
        Self {
            version: 0,
            flags: 0,
            fragment_duration: fragment_duration as u64,
        }
    }

    /// A version-1 header with a 64-bit duration.
    #[must_use]
    pub const fn wide(fragment_duration: u64) -> Self {
        Self {
            version: 1,
            flags: 0,
            fragment_duration,
        }
    }

    /// The FullBox version (0 or 1).
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `fragment_duration`, in the movie timescale.
    #[must_use]
    pub const fn fragment_duration(&self) -> u64 {
        self.fragment_duration
    }

    /// The width of `fragment_duration` this version uses.
    const fn duration_len(version: u8) -> usize {
        if version == 1 {
            core::mem::size_of::<u64>()
        } else {
            core::mem::size_of::<u32>()
        }
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, FULLBOX_EXTRA_SIZE, "mehd")?;
        let version = body[0];
        if version > 1 {
            return Err(Error::UnsupportedVersion(
                broadcast_core::error::UnsupportedVersion::new("mehd", u32::from(version)),
            ));
        }
        let len = Self::duration_len(version);
        need_in(body, FULLBOX_EXTRA_SIZE + len, "mehd")?;
        let fragment_duration = if version == 1 {
            broadcast_core::wire::Reader::at(body, FULLBOX_EXTRA_SIZE)
                .u64("mehd fragment_duration")?
        } else {
            u64::from(
                broadcast_core::wire::Reader::at(body, FULLBOX_EXTRA_SIZE)
                    .u32("mehd fragment_duration")?,
            )
        };
        Ok(Self {
            version,
            flags: Reader::at(body, 1).u24("flags")? & FULLBOX_FLAGS_MASK,
            fragment_duration,
        })
    }
}

impl<'a> Parse<'a> for MovieExtendsHeaderBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if item.four_cc() != *b"mehd" {
            return Err(Error::UnexpectedBox { expected: "mehd" });
        }
        Self::parse_body(item.body)
    }
}

impl Serialize for MovieExtendsHeaderBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + Self::duration_len(self.version)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "MovieExtendsHeaderBox")?;
        let mut cursor =
            write_full_box_header(buf, b"mehd", need, self.version, self.flags, false)?;
        let len = Self::duration_len(self.version);
        if self.version == 1 {
            buf[cursor..cursor + len].copy_from_slice(&self.fragment_duration.to_be_bytes());
        } else {
            let value = broadcast_core::len::fit_u32(
                usize::try_from(self.fragment_duration)
                    .map_err(|_| Error::InvalidInput("mehd duration exceeds u32"))?,
                "mehd fragment_duration",
            )?;
            buf[cursor..cursor + len].copy_from_slice(&value.to_be_bytes());
        }
        cursor += len;
        Ok(cursor)
    }
}

/// Four-CC of the Movie Extends Box (§8.8.1).
pub const MVEX: [u8; 4] = *b"mvex";

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
/// Movie Extends Box (`mvex`, ISO/IEC 14496-12:2026 §8.8.1): declares the defaults used by the movie's fragments.
pub struct MovieExtendsBox {
    /// One `trex` per track.
    pub trex: Vec<TrackExtendsBox>,
    /// The level assignment (§8.8.13), when present.
    pub leva: Option<crate::index_boxes::LevelAssignmentBox>,
    /// The track extension properties (§8.8.15), in wire order.
    pub trep: Vec<crate::index_boxes::TrackExtensionPropertiesBox>,
    /// The movie extends header (`mehd`, §8.8.2), when present.
    pub mehd: Option<MovieExtendsHeaderBox>,
    /// Other `mvex` children preserved verbatim (e.g. `mehd`).
    pub opaque: Vec<OpaqueBox>,
    /// The wire order of this container's children (audit r05-W12).
    pub order: ChildOrder,
}

impl MovieExtendsBox {
    /// Build an `mvex` from its typed parts, children in the conventional
    /// `trex`…-then-opaque order.
    pub fn new(trex: Vec<TrackExtendsBox>, opaque: Vec<OpaqueBox>) -> Self {
        Self {
            trex,
            leva: None,
            trep: Vec::new(),
            mehd: None,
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
        let mut out: Vec<&dyn SerializeBox<Error = crate::Error>> = self
            .trex
            .iter()
            .map(|t| t as &dyn SerializeBox<Error = crate::Error>)
            .collect();
        if let Some(ref leva) = self.leva {
            out.push(leva);
        }
        for trep in &self.trep {
            out.push(trep);
        }
        if let Some(ref mehd) = self.mehd {
            out.push(mehd);
        }
        out
    }

    /// This container's typed children in declaration order, as four-CCs.
    fn typed_four_ccs(&self) -> Vec<&'static [u8; BOX_TYPE_SIZE]> {
        let mut out = alloc::vec![b"trex" as &'static [u8; BOX_TYPE_SIZE]; self.trex.len()];
        if self.leva.is_some() {
            out.push(b"leva");
        }
        out.extend(core::iter::repeat_n(
            b"trep" as &'static [u8; BOX_TYPE_SIZE],
            self.trep.len(),
        ));
        if self.mehd.is_some() {
            out.push(b"mehd");
        }
        out
    }

    fn child_order(&self) -> Vec<Option<usize>> {
        self.order.resolve(&self.typed_four_ccs())
    }
}

impl<'a> Parse<'a> for MovieExtendsBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut trex = Vec::new();
        let mut leva = None;
        let mut trep = Vec::new();
        let mut mehd = None;
        let mut opaque = Vec::new();
        let mut order = ChildOrder::default();
        let parsed = parse_box(bytes)?.0;
        let (children, _) = crate::box_support::container_children(parsed.body, false)?;
        for child in children {
            match &child.four_cc() {
                b"trex" => {
                    order.push(child.four_cc());
                    trex.push(TrackExtendsBox::parse(child.bytes)?);
                }
                b"leva" => {
                    order.push(child.four_cc());
                    leva = Some(crate::index_boxes::LevelAssignmentBox::parse(child.bytes)?);
                }
                b"trep" => {
                    order.push(child.four_cc());
                    trep.push(crate::index_boxes::TrackExtensionPropertiesBox::parse(
                        child.bytes,
                    )?);
                }
                b"mehd" => {
                    order.push(child.four_cc());
                    mehd = Some(MovieExtendsHeaderBox::parse(child.bytes)?);
                }
                // Any unmodelled child stays opaque, in place.
                _ => {
                    order.push_opaque(child.four_cc());
                    opaque.push(OpaqueBox {
                        box_type: child.four_cc(),
                        data: child.payload().to_vec(),
                        to_end: child.to_end(),
                        largesize: child.has_largesize(),
                    });
                }
            }
        }
        Ok(Self {
            trex,
            leva,
            trep,
            mehd,
            opaque,
            order,
        })
    }
}

impl Serialize for MovieExtendsBox {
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
            b"mvex",
            self.serialized_len(),
            &self.child_order(),
            &self.typed_children(),
            &self.opaque,
            buf,
        )
    }
}

/// Four-CC of the Movie Box (`moov`, ISO/IEC 14496-12:2026 §8.2.1).
pub const MOOV: [u8; 4] = *b"moov";

/// Movie Box (`moov`) — §8.2.1.  The top-level init-segment container.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct MovieBox {
    /// The movie header declaring the movie timescale, duration and next track ID. (ISO/IEC 14496-12:2026 §8.2.1.)
    pub mvhd: MovieHeaderBox,
    /// The track boxes of this movie, in wire order. (ISO/IEC 14496-12:2026 §8.2.1.)
    pub tracks: Vec<TrackBox>,
    /// Movie-extends box (`mvex`) present in fragmented-init movies.
    pub mvex: Option<MovieExtendsBox>,
    /// Unmodelled child boxes in wire order, preserved for a byte-exact rewrite. (ISO/IEC 14496-12:2026 §8.2.1.)
    pub opaque: Vec<OpaqueBox>,
    /// The wire order of this container's children (audit r05-W12).
    pub order: ChildOrder,
}

impl MovieBox {
    /// The movie's typed `udta`/`meta` metadata, when either is present.
    ///
    /// Both boxes stay in [`MovieBox::opaque`], so the typed tree and every
    /// golden built from it are unchanged; this parses them on demand.
    pub fn metadata(&self, limits: &Limits) -> Result<Option<crate::metadata::Metadata>> {
        metadata_of_opaque(&self.opaque, limits)
    }

    /// Build a `moov` from its typed parts, children in the conventional
    /// `mvhd`, `trak`…, `mvex` sequence.
    pub fn new(
        mvhd: MovieHeaderBox,
        tracks: Vec<TrackBox>,
        mvex: Option<MovieExtendsBox>,
        opaque: Vec<OpaqueBox>,
    ) -> Self {
        Self {
            mvhd,
            tracks,
            mvex,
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

    /// The PIFF Protection System Specific Header boxes (PIFF 1.1 5.3.1)
    /// among this movie's children, in wire order.
    #[must_use]
    pub fn piff_protection_headers(&self) -> Vec<crate::piff::PiffProtectionSystemHeaderBox> {
        self.opaque
            .iter()
            .filter(|b| b.box_type == crate::box_types::UUID)
            .filter_map(crate::box_support::typed_child)
            .collect()
    }

    /// The container's typed children, in declaration order — the input
    /// [`ChildOrder::resolve`] maps a wire order onto.
    fn typed_children(&self) -> Vec<&dyn SerializeBox<Error = crate::Error>> {
        let mut out: Vec<&dyn SerializeBox<Error = crate::Error>> =
            Vec::with_capacity(MOOV_FIXED_TYPED_CHILDREN + self.tracks.len());
        out.push(&self.mvhd);
        for t in &self.tracks {
            out.push(t);
        }
        if let Some(ref m) = self.mvex {
            out.push(m);
        }
        out
    }

    /// This container's typed children in declaration order, as four-CCs.
    fn typed_four_ccs(&self) -> Vec<&'static [u8; BOX_TYPE_SIZE]> {
        let mut out: Vec<&'static [u8; BOX_TYPE_SIZE]> = alloc::vec![b"mvhd"; 1];
        out.resize(1 + self.tracks.len(), b"trak");
        if self.mvex.is_some() {
            out.push(b"mvex");
        }
        out
    }

    /// The children to serialize, in wire order — the `pssh` a movie may carry
    /// keeps its own position instead of moving after the `trak`s (audit
    /// r05-W12).
    pub fn child_order(&self) -> Vec<Option<usize>> {
        self.order.resolve(&self.typed_four_ccs())
    }
}

impl MovieBox {
    /// `MovieBox::parse`, reporting through `notes` what a non-structural
    /// child could not represent and what a structural child carried past its
    /// declared fields. With a degrading sink such a child is kept opaque in
    /// its own position; without one the parse is the strict one.
    pub(crate) fn parse_notes(
        bytes: &[u8],
        mut notes: Option<&mut crate::box_support::Notes<'_>>,
        limits: &Limits,
    ) -> Result<Self> {
        let mut mvhd = None;
        let mut tracks = Vec::new();
        let mut mvex = None;
        let mut opaque = Vec::new();
        let mut order = ChildOrder::default();
        let mut saw_child = false;
        let mut budget = crate::box_support::BoxBudget::new(
            limits.max_structure_boxes,
            limits.max_depth,
            "boxes in one movie",
        );
        let children = crate::box_support::open_container_budgeted(
            bytes,
            notes.as_deref_mut(),
            Some(&mut budget),
        )?;
        for child in children {
            saw_child = true;
            match &child.four_cc() {
                b"mvhd" => match MovieHeaderBox::parse(child.bytes) {
                    Ok(header) => {
                        order.push(child.four_cc());
                        mvhd = Some(header);
                    }
                    // The movie header states the timescale every track's
                    // duration is compared in. A default keeps the traks
                    // readable; the walk's notes report what was replaced.
                    Err(err)
                        if notes.as_deref().is_some_and(|notes| notes.degrades())
                            && !matches!(err, Error::LimitExceeded(_)) =>
                    {
                        if let Some(notes) = &mut notes {
                            notes.missing(child.bytes, *b"mvhd");
                        }
                        order.push(child.four_cc());
                        mvhd = Some(MovieHeaderBox::default_header());
                    }
                    Err(err) => return Err(err),
                },
                b"trak" => {
                    let parsed =
                        match TrackBox::parse_notes(child.bytes, notes.as_deref_mut(), limits) {
                            Ok(track) => Some(track),
                            // A track whose own structure cannot be read costs that
                            // track, not the file: it is carried opaque in its own
                            // position and the walk's notes report it. A caller's cap
                            // is never a fault to read past.
                            Err(err)
                                if notes.as_deref().is_some_and(|notes| notes.degrades())
                                    && !matches!(err, Error::LimitExceeded(_)) =>
                            {
                                if let Some(notes) = notes.as_deref_mut() {
                                    notes.unrepresentable(child.bytes, &err);
                                }
                                None
                            }
                            Err(err) => return Err(err),
                        };
                    if let Some(track) = order.keep_or_opaque(&mut opaque, &child, parsed) {
                        tracks.push(track);
                    }
                }
                b"mvex" => {
                    let parsed = match MovieExtendsBox::parse(child.bytes) {
                        Ok(extends) => Some(extends),
                        // Without `mvex` the fragment defaults are unknown; the
                        // fragments that need one report it themselves.
                        Err(err)
                            if notes.as_deref().is_some_and(|notes| notes.degrades())
                                && !matches!(err, Error::LimitExceeded(_)) =>
                        {
                            if let Some(notes) = notes.as_deref_mut() {
                                notes.unrepresentable(child.bytes, &err);
                            }
                            None
                        }
                        Err(err) => return Err(err),
                    };
                    mvex = order.keep_or_opaque(&mut opaque, &child, parsed);
                }
                // `pssh`/`udta`/`meta`/`iods` stay opaque, in place: the
                // conventional layout writes `pssh` ahead of the `trak`s, and the
                // old serializer always emitted it last.
                _ => {
                    if let Some(notes) = notes.as_deref_mut() {
                        crate::box_support::note_metadata_child(&child, limits, notes);
                    }
                    order.push_opaque(child.four_cc());
                    opaque.push(crate::box_support::opaque_child(&child));
                }
            }
        }
        let mvhd = match mvhd {
            Some(mvhd) => mvhd,
            // A moov with children but no readable header is a damaged
            // header; an empty moov states nothing to replace.
            None if saw_child && notes.as_deref().is_some_and(|notes| notes.degrades()) => {
                if let Some(notes) = &mut notes {
                    notes.missing(bytes, *b"mvhd");
                }
                MovieHeaderBox::default_header()
            }
            // Best effort reads past a damaged header, but a moov with no
            // child it could frame states nothing to play.
            None if notes.as_deref().is_some_and(|notes| notes.degrades()) => {
                return Err(Error::InvalidInput(
                    "the moov states no track, so no sample can be played",
                ));
            }
            None => {
                return Err(Error::BufferTooShort(BufferTooShort::new(
                    0,
                    0,
                    "moov missing mvhd",
                )));
            }
        };
        Ok(Self {
            mvhd,
            tracks,
            mvex,
            opaque,
            order,
        })
    }
}

impl<'a> ParseWith<'a> for MovieBox {
    type Limits = Limits;
    type Error = Error;
    fn parse_with(bytes: &'a [u8], limits: &Limits) -> Result<Self> {
        Self::parse_notes(bytes, None, limits)
    }
}

impl Serialize for MovieBox {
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
            b"moov",
            self.serialized_len(),
            &self.child_order(),
            &self.typed_children(),
            &self.opaque,
            buf,
        )
    }
}

// ---------------------------------------------------------------------------
// CENC init-segment protection (`encv`/`enca` + `sinf`) — ISO/IEC
// 14496-12:2026 §13.4 (sinf/frma/schm/schi), Common Encryption (de facto) (tenc) —
// issue #564 Task 3 (muxer emission).
// ---------------------------------------------------------------------------

/// `schm.scheme_version` written for every CENC-protected sample entry:
/// version 1.0, packed as a 16.16 major.minor pair per ISO/IEC
/// 14496-12:2026 §13.4.6.
pub(super) const CENC_SCHEME_VERSION: u32 = 0x0001_0000;

/// Which media kind a [`SampleEntryVariant`] carries, to choose the
/// CENC-protected wrapper four-CC (`encv` for video, `enca` for audio —
/// ISO/IEC 14496-12:2026 §13.4.1). Subtitle (`stpp`/`wvtt`) and unrecognised
/// entries have no protected-wrapper form defined in this crate.
pub(super) enum SampleEntryMediaKind {
    Video,
    Audio,
    Unsupported,
}

pub(super) fn sample_entry_media_kind(entry: &SampleEntryVariant) -> SampleEntryMediaKind {
    match entry {
        SampleEntryVariant::Avc1(_)
        | SampleEntryVariant::Hevc1(_)
        | SampleEntryVariant::Vvc(_)
        | SampleEntryVariant::Mp4v(_)
        | SampleEntryVariant::Av01(_)
        | SampleEntryVariant::Vp09(_)
        | SampleEntryVariant::QuickTimeVideo(_)
        | SampleEntryVariant::ThreeGppH263(_)
        | SampleEntryVariant::RestrictedVideo(_)
        | SampleEntryVariant::Mjpeg(_)
        | SampleEntryVariant::J2ki(_)
        | SampleEntryVariant::Uncv(_)
        | SampleEntryVariant::Vp08(_)
        | SampleEntryVariant::Ffv1(_)
        | SampleEntryVariant::Vc1(_)
        | SampleEntryVariant::AvsVideo(_)
        | SampleEntryVariant::NaluVideo(_) => SampleEntryMediaKind::Video,
        SampleEntryVariant::Mp4a(_)
        | SampleEntryVariant::Ac3(_)
        | SampleEntryVariant::Ec3(_)
        | SampleEntryVariant::Opus(_)
        | SampleEntryVariant::Flac(_)
        | SampleEntryVariant::Alac(_)
        | SampleEntryVariant::Iamf(_)
        | SampleEntryVariant::DtsUhd(_)
        | SampleEntryVariant::Mlp(_)
        | SampleEntryVariant::Pcm(_)
        | SampleEntryVariant::G719(_)
        | SampleEntryVariant::Av3a(_)
        | SampleEntryVariant::Mha(_)
        | SampleEntryVariant::Dts(_)
        | SampleEntryVariant::Ac4(_)
        | SampleEntryVariant::Mp4s(_)
        | SampleEntryVariant::Mp4AudioEnhancement(_)
        | SampleEntryVariant::ThreeGppAudio(_)
        | SampleEntryVariant::ThreeGpp2Speech(_)
        | SampleEntryVariant::RestrictedAudio(_)
        | SampleEntryVariant::IncompleteAudio(_) => SampleEntryMediaKind::Audio,
        SampleEntryVariant::AvcParameterSet(_)
        | SampleEntryVariant::Stpp(_)
        | SampleEntryVariant::Wvtt(_)
        | SampleEntryVariant::Tmcd(_)
        | SampleEntryVariant::Metx(_)
        | SampleEntryVariant::Text(_)
        | SampleEntryVariant::Urim(_)
        | SampleEntryVariant::Camm(_)
        | SampleEntryVariant::Cari(_)
        | SampleEntryVariant::Mebx(_)
        | SampleEntryVariant::Rgan(_)
        | SampleEntryVariant::QuickTimeSound(_)
        | SampleEntryVariant::ClosedCaption(_)
        | SampleEntryVariant::Hint(_)
        | SampleEntryVariant::DvbIndex(_)
        | SampleEntryVariant::Dims(_)
        | SampleEntryVariant::TimedText(_)
        | SampleEntryVariant::EventMessage(_)
        | SampleEntryVariant::ThreeGppCvo(_)
        | SampleEntryVariant::ThreeGppMetadata(_)
        | SampleEntryVariant::Sbtt(_)
        | SampleEntryVariant::Transform(_)
        | SampleEntryVariant::Unknown(_) => SampleEntryMediaKind::Unsupported,
    }
}

/// Serialize a [`SampleEntryVariant`] to its own box bytes (header + body).
/// Mirrors the dispatch [`SampleDescriptionBox::serialize_into`] uses,
/// exposed standalone so [`protect_sample_entry`] can recover the original
/// entry's bytes to wrap (rather than hand-rolling a duplicate encoder).
pub(super) fn sample_entry_bytes(entry: &SampleEntryVariant) -> Result<Vec<u8>> {
    let mut buf = alloc::vec![0u8; entry.serialized_len()];
    let n = entry.serialize_into(&mut buf)?;
    buf.truncate(n);
    Ok(buf)
}

/// Wrap a clear sample entry as a CENC-protected `encv`/`enca` entry —
/// ISO/IEC 14496-12:2026 §13.4.1: rename the codec four-CC to `encv`/`enca`,
/// keep the original four-CC in a child `sinf`>`frma`, and add `sinf`>`schm`
/// (`scheme_type`/`scheme_version`) + `sinf`>`schi`>`tenc` (ISO/IEC
/// 23001-7 §12.2).
///
/// Returned as [`SampleEntryVariant::Unknown`] — this crate's generic
/// passthrough case — rather than as a new enum variant: the decrypt side
/// (`crate::cenc_decrypt`) locates `sinf` by walking the raw sample-entry
/// bytes directly, not through this enum, so a generic body box is
/// sufficient, and it keeps every existing exhaustive match over
/// [`SampleEntryVariant`] (e.g. `crate::media::codec_config_from_entry`)
/// unchanged (issue #564).
pub fn protect_sample_entry(
    original: &SampleEntryVariant,
    scheme: broadcast_core::cenc::CencScheme,
    tenc: &crate::cenc::TrackEncryptionBox,
) -> Result<SampleEntryVariant> {
    let original_bytes = sample_entry_bytes(original)?;
    need_in(&original_bytes, BOX_HEADER_MIN_SIZE, "sample entry")?;
    let mut original_format = [0u8; BOX_TYPE_SIZE];
    original_format.copy_from_slice(&original_bytes[4..8]);

    let scheme_name = scheme.name().as_bytes();
    let mut scheme_type = [0u8; BOX_TYPE_SIZE];
    scheme_type.copy_from_slice(&scheme_name[..4]);

    let sinf = crate::cenc::ProtectionSchemeInfoBox::new(
        Some(crate::cenc::OriginalFormatBox {
            data_format: original_format,
        }),
        Some(crate::cenc::SchemeTypeBox {
            version: 0,
            flags: 0,
            scheme_type,
            scheme_version: CENC_SCHEME_VERSION,
            scheme_uri: None,
            trailing: Vec::new(),
        }),
        Some(crate::cenc::SchemeInformationBox {
            tenc: Some(tenc.clone()),
            stvi: None,
            spki: None,
            extra_boxes: Vec::new(),
        }),
        Vec::new(),
    );
    let mut sinf_bytes = alloc::vec![0u8; sinf.serialized_len()];
    let n = sinf.serialize_into(&mut sinf_bytes)?;
    sinf_bytes.truncate(n);

    protect_sample_entry_with_sinf(original, &sinf_bytes)
}

/// Wrap a clear sample entry as a protected `encv`/`enca` entry around a
/// `sinf` box that is carried as given (ISO/IEC 14496-12:2026 §13.4.1): the
/// scheme need not be one this crate implements, because the box is not
/// interpreted, so a repackaged track states exactly the protection its source
/// stated. `sinf` is the whole box, header included.
pub fn protect_sample_entry_with_sinf(
    original: &SampleEntryVariant,
    sinf: &[u8],
) -> Result<SampleEntryVariant> {
    let wrapper_fourcc: [u8; BOX_TYPE_SIZE] = match sample_entry_media_kind(original) {
        SampleEntryMediaKind::Video => *b"encv",
        SampleEntryMediaKind::Audio => *b"enca",
        SampleEntryMediaKind::Unsupported => {
            return Err(Error::InvalidInput(
                "protect_sample_entry: CENC protection is only defined for audio/video sample entries",
            ));
        }
    };
    let original_bytes = sample_entry_bytes(original)?;
    need_in(&original_bytes, BOX_HEADER_MIN_SIZE, "sample entry")?;
    let mut body = Vec::with_capacity(original_bytes.len() - BOX_HEADER_MIN_SIZE + sinf.len());
    body.extend_from_slice(crate::box_types::parse_box(&original_bytes)?.0.body);
    body.extend_from_slice(sinf);
    Ok(SampleEntryVariant::Unknown(OpaqueBox::new(
        wrapper_fourcc,
        body,
    )))
}

// ---------------------------------------------------------------------------
