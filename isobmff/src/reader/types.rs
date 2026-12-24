use super::*;

/// One identified media data box (`imda`, §8.1.4) the walk has passed.
///
/// A `DataEntryImdaBox` (`imdt`) or `DataEntrySeqNumImdaBox` (`snim`) data
/// reference addresses this box by [`identifier`](Self::identifier); the
/// media-data offsets are relative to the first byte of
/// [`payload`](Self::payload) (§6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct IdentifiedMediaData {
    pub(super) identifier: u32,
    pub(super) payload: ByteRange,
}

impl IdentifiedMediaData {
    /// `imda_identifier`.
    #[must_use]
    pub const fn identifier(&self) -> u32 {
        self.identifier
    }

    /// The payload's byte range: where media-data offset 0 points.
    #[must_use]
    pub const fn payload(&self) -> ByteRange {
        self.payload
    }
}

/// What a sample entry's `data_reference_index` points at (§8.7.2.3, §6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DataReferenceBase {
    /// The data is in this file, addressed by absolute offsets (`url ` with
    /// the self-contained flag, or no data reference).
    SameFile,
    /// The data is in the `imda` with this identifier (`imdt`).
    Identified(u32),
    /// The data is in the `imda` whose identifier is the fragment's sequence
    /// number (`snim`).
    SequenceNumber,
    /// The data is in another file: a `url ` or `urn ` entry without the
    /// self-contained flag.
    External,
}

/// The `data_reference_index` at offset 14 of a sample entry's bytes
/// (SampleEntry `reserved[6]` then the 16-bit index, §8.5.2.2).
pub(super) fn entry_data_reference_index(body: &[u8]) -> u16 {
    const DATA_REFERENCE_INDEX_OFFSET: usize = core::mem::size_of::<u32>() * 2 + 6;
    body.get(DATA_REFERENCE_INDEX_OFFSET..DATA_REFERENCE_INDEX_OFFSET + core::mem::size_of::<u16>())
        .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
        .unwrap_or(1)
}

/// The offsets a track's stsd entries are addressed relative to.
pub(super) fn track_data_references(
    trak: &crate::init_segment::TrackBox,
    entries: &[SampleEntryInfo],
) -> Vec<DataReferenceBase> {
    let dref = trak
        .mdia
        .as_ref()
        .and_then(|mdia| mdia.minf.as_ref())
        .and_then(|minf| minf.dinf.as_ref())
        .and_then(|dinf| dinf.dref.as_ref());
    entries
        .iter()
        .map(|entry| {
            let index = usize::from(entry_data_reference_index(&entry.body));
            let Some(dref) = dref else {
                return DataReferenceBase::SameFile;
            };
            match index.checked_sub(1).and_then(|i| dref.entries.get(i)) {
                Some(crate::init_segment::DataEntry::Imda(box_)) => {
                    DataReferenceBase::Identified(box_.imda_ref_identifier)
                }
                Some(crate::init_segment::DataEntry::SeqNumImda(_)) => {
                    DataReferenceBase::SequenceNumber
                }
                Some(crate::init_segment::DataEntry::Url(url))
                    if url.flags & crate::init_segment::DATA_ENTRY_SELF_CONTAINED == 0 =>
                {
                    DataReferenceBase::External
                }
                Some(crate::init_segment::DataEntry::Urn(urn))
                    if urn.flags & crate::init_segment::DATA_ENTRY_SELF_CONTAINED == 0 =>
                {
                    DataReferenceBase::External
                }
                Some(crate::init_segment::DataEntry::Other(other))
                    if other_entry_flags(other).is_some_and(|flags| {
                        flags & crate::init_segment::DATA_ENTRY_SELF_CONTAINED == 0
                    }) =>
                {
                    DataReferenceBase::External
                }
                _ => DataReferenceBase::SameFile,
            }
        })
        .collect()
}

/// The FullBox flags of a data entry of a type this crate does not model;
/// `None` when its body is too short to hold them: such an entry states no
/// other file, so its data is read as this file's, bounded by the file, and
/// the entry is reported.
pub(super) fn other_entry_flags(entry: &crate::box_support::OpaqueBox) -> Option<u32> {
    broadcast_core::wire::Reader::at(&entry.data, 0)
        .u32("data entry flags")
        .ok()
        .map(|word| word & crate::box_types::FULLBOX_FLAGS_MASK)
}

/// Whether any of a track's sample entries names a data entry of a type this
/// crate does not model.
pub(super) fn uses_unknown_data_entry(
    trak: &crate::init_segment::TrackBox,
    entries: &[SampleEntryInfo],
) -> bool {
    let Some(dref) = trak
        .mdia
        .as_ref()
        .and_then(|mdia| mdia.minf.as_ref())
        .and_then(|minf| minf.dinf.as_ref())
        .and_then(|dinf| dinf.dref.as_ref())
    else {
        return false;
    };
    entries.iter().any(|entry| {
        usize::from(entry_data_reference_index(&entry.body))
            .checked_sub(1)
            .and_then(|index| dref.entries.get(index))
            .is_some_and(|data| matches!(data, crate::init_segment::DataEntry::Other(_)))
    })
}

/// Which file holds the data of a sample with this description index.
pub(super) fn data_reference_location(
    bases: &[DataReferenceBase],
    description_index: u32,
) -> SampleLocation {
    let external = description_index
        .checked_sub(1)
        .and_then(|index| usize::try_from(index).ok())
        .and_then(|index| bases.get(index))
        == Some(&DataReferenceBase::External);
    if external {
        SampleLocation::External
    } else {
        SampleLocation::ThisFile
    }
}

/// The byte offset a sample referenced through `base` starts at, or `None`
/// when the identified media data box it names has not been walked yet.
pub(super) fn data_reference_bias(
    bases: &[DataReferenceBase],
    imda: &[IdentifiedMediaData],
    description_index: u32,
) -> Option<u64> {
    let index = usize::try_from(description_index.checked_sub(1)?).ok()?;
    match bases
        .get(index)
        .copied()
        .unwrap_or(DataReferenceBase::SameFile)
    {
        DataReferenceBase::SameFile
        | DataReferenceBase::SequenceNumber
        | DataReferenceBase::External => Some(0),
        DataReferenceBase::Identified(identifier) => imda
            .iter()
            .find(|m| m.identifier == identifier)
            .map(|m| m.payload.offset()),
    }
}

/// The order [`Reader::step`] yields [`Step::Sample`] steps in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum SampleOrder {
    /// Merge tracks by decode time, ties broken by `moov` track order.
    #[default]
    DecodeTime,
    /// Ascending file offset, smallest next offset among the track heads.
    File,
}

/// Whether the caller's byte source can seek backwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Source {
    /// Every requested range can be served, including a backward seek.
    #[default]
    Seekable,
    /// Ranges must not move backwards.
    ForwardOnly,
}

/// How strictly the reader treats known real-world faults.
///
/// Best effort is the default: a fault that still leaves media addressable is
/// carried and reported as a [`Damage`](broadcast_core::damage::Damage), never
/// a silent skip and never a failed file. [`Mode::Strict`] is the explicit
/// opt-in for a validator: any violation is an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Mode {
    /// Any violation is an error. A caller that validates asks for this.
    Strict,
    /// Content still addressable past a fault is carried and the fault is
    /// reported as a [`Damage`](broadcast_core::damage::Damage).
    #[default]
    Permissive,
}

/// Configuration for [`Reader::new`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ReaderConfig {
    pub(super) limits: Limits,
    pub(super) total_len: Option<u64>,
    pub(super) order: SampleOrder,
    pub(super) source: Source,
    pub(super) mode: Mode,
    pub(super) damage_policy: broadcast_core::damage::DamagePolicy,
    pub(super) registry: Option<crate::registry::BoxRegistry>,
}

impl ReaderConfig {
    /// A configuration under the caller's hostile-input caps, with every
    /// other setting at its neutral value.
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            total_len: None,
            order: SampleOrder::default(),
            source: Source::default(),
            mode: Mode::default(),
            damage_policy: broadcast_core::damage::DamagePolicy::default(),
            registry: None,
        }
    }

    /// Set the total input length, which lets a box of size 0 run to the end.
    #[must_use]
    pub fn with_total_len(mut self, total_len: Option<u64>) -> Self {
        self.total_len = total_len;
        self
    }

    /// Set the sample delivery order.
    #[must_use]
    pub fn with_order(mut self, order: SampleOrder) -> Self {
        self.order = order;
        self
    }

    /// Set whether the source can seek backwards.
    #[must_use]
    pub fn with_source(mut self, source: Source) -> Self {
        self.source = source;
        self
    }

    /// Set the fault policy.
    #[must_use]
    pub fn with_mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self
    }

    /// Set what each report of skipped content means to the caller:
    /// [`Disposition::Report`](broadcast_core::damage::Disposition::Report)
    /// (the default) publishes it and continues,
    /// [`Disposition::Fail`](broadcast_core::damage::Disposition::Fail) stops
    /// the read with that [`Damage`](broadcast_core::damage::Damage) in the
    /// error.
    #[must_use]
    pub fn with_damage_policy(mut self, policy: broadcast_core::damage::DamagePolicy) -> Self {
        self.damage_policy = policy;
        self
    }

    /// Replace the hostile-input caps.
    #[must_use]
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// The hostile-input caps.
    #[must_use]
    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// The total input length, when the caller knows it.
    #[must_use]
    pub fn total_len(&self) -> Option<u64> {
        self.total_len
    }

    /// The sample delivery order.
    #[must_use]
    pub fn order(&self) -> SampleOrder {
        self.order
    }

    /// Whether the source can seek backwards.
    #[must_use]
    pub fn source(&self) -> Source {
        self.source
    }

    /// The fault policy.
    #[must_use]
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// What each report of skipped content means to the caller.
    #[must_use]
    pub fn damage_policy(&self) -> &broadcast_core::damage::DamagePolicy {
        &self.damage_policy
    }

    /// Attach a [`BoxRegistry`](crate::registry::BoxRegistry) of private box
    /// types, so a registered `stsd` entry comes back typed in
    /// [`SampleEntryInfo::registered`].
    #[must_use]
    pub fn with_registry(mut self, registry: crate::registry::BoxRegistry) -> Self {
        self.registry = Some(registry);
        self
    }

    /// The attached private box registry, when one was set.
    #[must_use]
    pub fn registry(&self) -> Option<&crate::registry::BoxRegistry> {
        self.registry.as_ref()
    }
}

/// One sample description (`stsd` entry, ISO/IEC 14496-12:2026 §8.5.2).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SampleEntryInfo {
    /// The entry's four-CC.
    pub fourcc: [u8; BOX_TYPE_SIZE],
    /// The full sample-entry box bytes, header included, copied from `moov`.
    pub body: Vec<u8>,
    /// The typed parse, or `None` when the entry is an unknown four-CC.
    pub typed: Option<SampleEntryVariant>,
    /// Why a known four-CC's typed parse failed, when it did. `typed` is
    /// `None` in that case and this carries the parser's own message, so a
    /// demuxer can name the real cause (issue #952).
    pub error: Option<alloc::string::String>,
    /// The [`ReaderConfig`]'s private-box-registry parse of this entry, when a
    /// registration matched its four-CC; call
    /// [`RegisteredEntry::downcast_ref`](crate::registry::RegisteredEntry::downcast_ref)
    /// for the concrete type.
    pub registered: Option<crate::registry::RegisteredEntry>,
}

/// A timed-metadata sample entry, as the configured entry variant.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum TimedMetadataEntry<'a> {
    /// `metx` — [`XmlMetaDataSampleEntry`](crate::meta_track::XmlMetaDataSampleEntry).
    Xml(&'a crate::meta_track::XmlMetaDataSampleEntry),
    /// `mett` or `stxt` — [`TextMetaDataSampleEntry`](crate::meta_track::TextMetaDataSampleEntry).
    Text(&'a crate::meta_track::TextMetaDataSampleEntry),
    /// `urim` — [`UriMetaDataSampleEntry`](crate::meta_track::UriMetaDataSampleEntry).
    Uri(&'a crate::meta_track::UriMetaDataSampleEntry),
    /// `mebx` — [`BoxedMetaDataSampleEntry`](crate::meta_track::BoxedMetaDataSampleEntry).
    Boxed(&'a crate::meta_track::BoxedMetaDataSampleEntry),
    /// `camm` — [`CameraMotionMetadataSampleEntry`](crate::camm::CameraMotionMetadataSampleEntry).
    Camm(&'a crate::camm::CameraMotionMetadataSampleEntry),
}

impl TimedMetadataEntry<'_> {
    /// The entry's four-CC.
    #[must_use]
    pub fn fourcc(&self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Xml(_) => crate::meta_track::METX,
            Self::Text(entry) => entry.codec_type(),
            Self::Uri(_) => crate::meta_track::URIM,
            Self::Boxed(_) => crate::meta_track::MEBX,
            Self::Camm(_) => crate::camm::CAMM,
        }
    }

    /// The metadata form's URI (`uri `), for a `urim` entry.
    #[must_use]
    pub fn uri(&self) -> Option<&crate::meta_track::UriBox> {
        match self {
            Self::Uri(entry) => Some(entry.uri()),
            _ => None,
        }
    }

    /// The URI initialization data (`uriI`), for a `urim` entry that carries
    /// it.
    #[must_use]
    pub fn uri_init(&self) -> Option<&crate::meta_track::UriInitBox> {
        match self {
            Self::Uri(entry) => entry.uri_init(),
            _ => None,
        }
    }

    /// The key table (`keys`), for a `mebx` entry.
    #[must_use]
    pub fn key_table(&self) -> Option<&crate::meta_track::MetadataKeyTableBox> {
        match self {
            Self::Boxed(entry) => Some(entry.key_table()),
            _ => None,
        }
    }

    /// The XML namespaces (`utf8list`), for a `metx` entry.
    #[must_use]
    pub fn namespace(&self) -> Option<&[u8]> {
        match self {
            Self::Xml(entry) => Some(entry.namespace()),
            _ => None,
        }
    }

    /// The MIME format, for a `mett`/`stxt` entry.
    #[must_use]
    pub fn mime_format(&self) -> Option<&[u8]> {
        match self {
            Self::Text(entry) => Some(entry.mime_format()),
            _ => None,
        }
    }
}

impl SampleEntryInfo {
    /// The timed-metadata entry this sample description is, when it is one
    /// (§12.3.3, §12.5.3, §12.8.4.1).
    #[must_use]
    pub fn timed_metadata(&self) -> Option<TimedMetadataEntry<'_>> {
        match self.typed.as_ref()? {
            crate::init_segment::SampleEntryVariant::Metx(entry) => {
                Some(TimedMetadataEntry::Xml(entry))
            }
            crate::init_segment::SampleEntryVariant::Text(entry) => {
                Some(TimedMetadataEntry::Text(entry))
            }
            crate::init_segment::SampleEntryVariant::Urim(entry) => {
                Some(TimedMetadataEntry::Uri(entry))
            }
            crate::init_segment::SampleEntryVariant::Mebx(entry) => {
                Some(TimedMetadataEntry::Boxed(entry))
            }
            crate::init_segment::SampleEntryVariant::Camm(entry) => {
                Some(TimedMetadataEntry::Camm(entry))
            }
            _ => None,
        }
    }

    /// The hint sample entry this description is, when it is one (§9.1.2,
    /// §9.2.3, §9.3.3, §9.4.1–9.4.4).
    #[must_use]
    pub fn hint(&self) -> Option<&crate::hint::HintSampleEntry> {
        match self.typed.as_ref()? {
            crate::init_segment::SampleEntryVariant::Hint(entry) => Some(entry),
            _ => None,
        }
    }

    /// The bit-rate declaration (`btrt`, §8.5.2) this sample description
    /// carries, when present.
    #[must_use]
    pub fn bit_rate(&self) -> Option<crate::sample_entries::BitRateBox> {
        self.entry_body(b"btrt")
            .and_then(|body| crate::sample_entries::BitRateBox::parse_body(body).ok())
    }

    /// The restriction scheme (`rinf`, §13.5.3) this sample description
    /// carries, when it carries one — either because the entry's four-CC is a
    /// restricted code (`resv`, `resa`, …) or because an advisory `rinf` sits
    /// inside an untransformed entry.
    #[must_use]
    pub fn restricted_scheme(&self) -> Option<crate::scheme::RestrictedSchemeInfoBox> {
        self.entry_child(b"rinf")
            .and_then(|bytes| crate::scheme::RestrictedSchemeInfoBox::parse(bytes).ok())
    }

    /// The scrambling scheme (`scrb`, §13.4.8) this sample description
    /// carries, when it carries one.
    #[must_use]
    pub fn scramble_scheme(&self) -> Option<crate::scheme::ScrambleSchemeInfoBox> {
        self.entry_child(b"scrb")
            .and_then(|bytes| crate::scheme::ScrambleSchemeInfoBox::parse(bytes).ok())
    }

    /// The complete-track information (`cinf`, §13.6.3) an incomplete track's
    /// sample description carries, when it carries one.
    #[must_use]
    pub fn complete_track_info(&self) -> Option<crate::scheme::CompleteTrackInfoBox> {
        self.entry_child(b"cinf")
            .and_then(|bytes| crate::scheme::CompleteTrackInfoBox::parse(bytes).ok())
    }

    /// The ambient viewing environment (`amve`, §12.1.9) this visual sample
    /// description carries, when it carries one.
    #[must_use]
    pub fn ambient_viewing_environment(
        &self,
    ) -> Option<crate::visual_ext::AmbientViewingEnvironmentBox> {
        self.entry_body(b"amve")
            .and_then(|body| crate::visual_ext::AmbientViewingEnvironmentBox::parse(body).ok())
    }

    /// The content colour volume (`cclv`, §12.1.8) this visual sample
    /// description carries, when it carries one.
    #[must_use]
    pub fn content_colour_volume(&self) -> Option<crate::visual_ext::ContentColourVolumeBox> {
        self.entry_body(b"cclv")
            .and_then(|body| crate::visual_ext::ContentColourVolumeBox::parse(body).ok())
    }

    /// The HDR Vivid configuration (`cuvv`, T/UWA 005.2-1 Table 7) this
    /// sample description carries, when it carries one.
    #[must_use]
    pub fn cuvv_configuration(&self) -> Option<crate::hdr_vivid::CuvvConfigurationBox> {
        self.entry_child(&crate::hdr_vivid::CUVV)
            .and_then(|bytes| crate::hdr_vivid::CuvvConfigurationBox::parse(bytes).ok())
    }

    /// The stereoscopic layout (`st3d`, Spherical Video V2) this visual
    /// sample description carries, when it carries one.
    #[must_use]
    pub fn stereoscopic_3d(&self) -> Option<crate::spherical::Stereoscopic3dBox> {
        self.entry_child(&crate::spherical::ST3D)
            .and_then(|bytes| crate::spherical::Stereoscopic3dBox::parse(bytes).ok())
    }

    /// The spherical video metadata (`sv3d`, Spherical Video V2) this visual
    /// sample description carries, when it carries one.
    #[must_use]
    pub fn spherical_video(&self) -> Option<crate::spherical::SphericalVideoBox> {
        self.entry_child(&crate::spherical::SV3D)
            .and_then(|bytes| crate::spherical::SphericalVideoBox::parse(bytes).ok())
    }

    /// The VP binding's mastering display metadata (`SmDm`) this visual
    /// sample description carries, when it carries one.
    #[must_use]
    pub fn vp_mastering_display(&self) -> Option<crate::vp_codec::VpMasteringDisplayMetadataBox> {
        self.entry_child(&crate::vp_codec::SMDM)
            .and_then(|bytes| crate::vp_codec::VpMasteringDisplayMetadataBox::parse(bytes).ok())
    }

    /// The VP binding's content light level (`CoLL`) this visual sample
    /// description carries, when it carries one.
    #[must_use]
    pub fn vp_content_light_level(&self) -> Option<crate::vp_codec::VpContentLightLevelBox> {
        self.entry_child(&crate::vp_codec::COLL)
            .and_then(|bytes| crate::vp_codec::VpContentLightLevelBox::parse(bytes).ok())
    }

    /// One child box of the entry's payload, by four-CC.
    fn entry_body(&self, fourcc: &[u8; BOX_TYPE_SIZE]) -> Option<&[u8]> {
        self.entry_child(fourcc)
            .and_then(|bytes| parse_box(bytes).ok())
            .map(|(item, _)| item.body)
    }

    /// One child box of the entry, by four-CC, from the entry's own bytes.
    ///
    /// The children start after the entry's fixed part (§8.5.2.2, §12.1.3,
    /// §12.2.3), which the typed entry reports; an entry no typed form parsed
    /// falls back to its four-CC's class.
    fn entry_child(&self, fourcc: &[u8; BOX_TYPE_SIZE]) -> Option<&[u8]> {
        let body = parse_box(&self.body).ok()?.0.body;
        let fixed = self.entry_fixed_len();
        let region = body.get(fixed..)?;
        crate::box_types::BoxIter::new(region)
            .filter_map(|child| child.ok())
            .find(|child| child.four_cc() == *fourcc)
            .map(|child| child.bytes)
    }

    /// The SampleEntry fixed-part length this entry uses, in bytes.
    fn entry_fixed_len(&self) -> usize {
        self.typed.as_ref().map_or_else(
            || crate::init_segment::SampleEntryVariant::untyped_fixed_len(&self.fourcc),
            crate::init_segment::SampleEntryVariant::fixed_len,
        )
    }

    /// The channel layout (`chnl`, §12.2.4) this audio entry carries, when
    /// present.
    #[must_use]
    pub fn channel_layout(&self) -> Option<crate::audio_boxes::ChannelLayoutBox> {
        self.typed.as_ref()?.channel_layout()
    }

    /// The downmix instructions (`dmix`, §12.2.5) this audio entry carries,
    /// parsed against the entry's base channel count.
    #[must_use]
    pub fn downmix_instructions(
        &self,
        base_channel_count: u8,
    ) -> Option<crate::audio_boxes::DownMixInstructionsBox> {
        self.typed
            .as_ref()?
            .downmix_instructions(base_channel_count)
    }
}

/// Every fact the reader surfaces about one track, including tracks the media
/// IR has no mapping for.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct TrackInfo {
    /// The `tkhd.track_ID` (§8.3.2).
    pub track_id: TrackId,
    /// The `hdlr.handler_type` (§8.4.3).
    pub handler: [u8; BOX_TYPE_SIZE],
    /// The `mdhd.timescale` (§8.4.2).
    pub timescale: Timescale,
    /// The `mdhd.duration`, in the track timescale (§8.4.2).
    pub duration: u64,
    /// The full track header fields (§8.3.2).
    pub header: crate::init_segment::TrackHeaderBox,
    /// The `tref` references (§8.3.3), preserving wire order.
    pub references: Vec<TrackReferenceTypeBox>,
    /// The `elst` entries, unapplied (§8.6.6).
    pub edits: Vec<EditListEntry>,
    /// The `stsd` entries in wire order; `description_index` on a sample is
    /// one-based into this list.
    pub entries: Vec<SampleEntryInfo>,
    /// The QuickTime track aperture dimensions (`tapt`), when present.
    pub tapt: Option<crate::quicktime::TrackApertureModeDimensionsBox>,
    /// The QuickTime track loading settings (`load`), when present.
    pub preload: Option<crate::quicktime::PreloadBox>,
    /// The extended language tag (`elng`, §8.4.6), when present.
    pub extended_language: Option<crate::track_desc::ExtendedLanguageBox>,
    /// The track groups (`trgr`, §8.3.4), when present.
    pub track_groups: Option<crate::track_desc::TrackGroupBox>,
    /// The track's kind labels (`kind`, §8.10.4), in wire order.
    pub kinds: Vec<crate::track_desc::KindBox>,
    /// The track's labels (`labl`, §8.10.5), in wire order.
    pub labels: Vec<crate::audio_boxes::LabelBox>,
    /// The track's audio loudness declaration (`ludt`, §12.2.7), when present.
    pub loudness: Option<crate::audio_boxes::LoudnessBox>,
    /// The track selection (`tsel`, §8.10.3), when present.
    pub track_selection: Option<crate::track_desc::TrackSelectionBox>,
    /// The media information header (`vmhd`/`smhd`/`nmhd`/`hmhd`/`vvhd`,
    /// §8.4.5), when the crate models it.
    pub media_header: Option<crate::init_segment::MediaInformationHeader>,
    /// The track's sub-tracks (`strk`, §8.13.3), in wire order.
    pub subtracks: Vec<crate::track_desc::SubTrackBox>,
    /// The samples a decoder must decode before its output is correct, from a
    /// `prol` or a negative `roll` sample-group distance (§10.1). This is a
    /// decoder pre-roll requirement, not a gapless trim.
    pub pre_roll: Option<u32>,
    /// The movie's or the track's iTunes gapless facts ([`crate::metadata::Itunsmpb`]),
    /// when the file states them. A track-level item wins over a movie-level
    /// one; a movie-level item applies only when the file has one audio track.
    pub itunsmpb: Option<crate::metadata::Itunsmpb>,
    /// The hint information (`hnti`, §9.1.4), when the track's `udta` carries
    /// one.
    pub hint_information: Option<crate::hint::HintInformationBox>,
    /// The hint statistics (`hinf`, §9.1.5), when the track's `udta` carries
    /// one.
    pub hint_statistics: Option<crate::hint::HintStatisticsBox>,
    /// The `seig` sample group entries of a protected track's `stbl` (ISO/IEC
    /// 23001-7): the keys it rotates through, in `sgpd` order, as the
    /// [`Reader`] resolves them beside the track's `tenc` (empty from
    /// [`TrackInfo::from_trak`], which reads no protection). Each sample names
    /// the one that applies to it in [`SampleRef::encryption_group`]; a
    /// fragment may add its own.
    pub encryption_groups: Vec<SampleEncryptionGroupEntry>,
}

impl TrackInfo {
    /// Whether this is an image sequence track: handler type `pict`
    /// (ISO/IEC 23008-12:2025 7.1, 7.2.2).
    #[must_use]
    pub const fn is_image_sequence(&self) -> bool {
        matches!(&self.handler, b"pict")
    }

    /// The first sample entry's Coding Constraints box (`ccst`, 7.2.3), when
    /// the entry carries one.
    #[must_use]
    pub fn coding_constraints(&self) -> Option<crate::image_sequence::CodingConstraintsBox> {
        self.entries
            .iter()
            .find_map(|entry| find_entry_child(&entry.body, &crate::image_sequence::CCST))
            .and_then(|bytes| crate::image_sequence::CodingConstraintsBox::parse(&bytes).ok())
    }

    /// The first sample entry's Auxiliary Type Info box (`auxi`, 7.5.3).
    #[must_use]
    pub fn auxiliary_type_info(&self) -> Option<crate::image_sequence::AuxiliaryTypeInfoBox> {
        self.entries
            .iter()
            .find_map(|entry| find_entry_child(&entry.body, &crate::image_sequence::AUXI))
            .and_then(|bytes| crate::image_sequence::AuxiliaryTypeInfoBox::parse(&bytes).ok())
    }

    /// The reader's track view for an already-parsed `trak`.
    ///
    /// It carries no movie metadata, so [`itunsmpb`](Self::itunsmpb) is always
    /// `None`; use [`Reader`] or [`MovieBox`] for
    /// the file's item list.
    ///
    /// A caller that holds the whole `moov` (the whole-input demuxers) needs
    /// the same per-track facts [`Reader`] surfaces in [`Step::Tracks`]. This
    /// is that view, built from the typed box tree: each `stsd` entry is
    /// serialised back to its own box bytes so [`SampleEntryInfo::body`] is
    /// the bytes the reader would have copied. `handler` is zero when the
    /// `trak` carries no `hdlr`, which the whole-input demuxers never read.
    pub fn from_trak(trak: &TrackBox, limits: &Limits) -> Result<Self> {
        use broadcast_core::{Parse, Serialize};
        let mdia = trak
            .mdia
            .as_ref()
            .ok_or(Error::UnexpectedBox { expected: "mdia" })?;
        let mdhd = mdia
            .mdhd
            .as_ref()
            .ok_or(Error::UnexpectedBox { expected: "mdhd" })?;
        let minf = mdia
            .minf
            .as_ref()
            .ok_or(Error::UnexpectedBox { expected: "minf" })?;
        let stbl = minf
            .stbl
            .as_ref()
            .ok_or(Error::UnexpectedBox { expected: "stbl" })?;
        let stsd = stbl
            .children
            .iter()
            .find_map(|child| match child {
                StblChild::Stsd(stsd) => Some(Ok(stsd.clone())),
                StblChild::Opaque(bytes)
                    if bytes.len() >= BOX_HEADER_MIN_SIZE
                        && &bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] == b"stsd" =>
                {
                    Some(crate::init_segment::SampleDescriptionBox::parse(
                        bytes.as_slice(),
                    ))
                }
                _ => None,
            })
            .ok_or(Error::UnexpectedBox { expected: "stsd" })??;
        let mut entries = Vec::with_capacity(stsd.entries.len());
        for entry in &stsd.entries {
            let mut body = alloc::vec![0u8; entry.serialized_len()];
            let len = entry.serialize_into(&mut body)?;
            body.truncate(len);
            let mut fourcc = [0u8; BOX_TYPE_SIZE];
            if body.len() >= BOX_HEADER_MIN_SIZE {
                fourcc.copy_from_slice(&body[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE]);
            }
            entries.push(SampleEntryInfo {
                fourcc,
                body,
                typed: match entry {
                    SampleEntryVariant::Unknown(_) => None,
                    known => Some(known.clone()),
                },
                error: None,
                registered: None,
            });
        }
        let references = match trak.track_references()? {
            Some(reference) => reference.references,
            None => Vec::new(),
        };
        let edits = match trak.edts.as_ref().and_then(|edts| edts.elst.as_ref()) {
            Some(elst) => elst.entries.clone(),
            None => Vec::new(),
        };
        let tapt = trak
            .opaque
            .iter()
            .find(|b| b.box_type == crate::quicktime::aperture::TAPT)
            .and_then(|b| {
                crate::quicktime::TrackApertureModeDimensionsBox::parse_body(&b.data).ok()
            });
        let preload = trak
            .opaque
            .iter()
            .find(|b| b.box_type == crate::quicktime::preload::LOAD)
            .and_then(|b| crate::quicktime::PreloadBox::parse_body(&b.data).ok());
        let desc = track_description(trak, limits);
        Ok(Self {
            track_id: trak.tkhd.track_id,
            handler: mdia
                .hdlr
                .as_ref()
                .map_or([0u8; BOX_TYPE_SIZE], |hdlr| hdlr.handler_type),
            timescale: mdhd.timescale.ok_or_else(zero_timescale)?,
            duration: mdhd.duration,
            header: trak.tkhd.clone(),
            references,
            edits,
            entries,
            tapt,
            preload,
            extended_language: desc.extended_language,
            track_groups: desc.track_groups,
            kinds: desc.kinds,
            labels: desc.labels,
            loudness: desc.loudness,
            track_selection: desc.track_selection,
            media_header: desc.media_header,
            subtracks: desc.subtracks,
            pre_roll: track_pre_roll(trak),
            itunsmpb: None,
            hint_information: desc.hint_information,
            hint_statistics: desc.hint_statistics,
            encryption_groups: Vec::new(),
        })
    }
}

/// One fragment (`moof`) the reader is about to hand out samples for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FragmentInfo {
    /// The `mfhd.sequence_number` (§8.8.2).
    pub sequence_number: u32,
    /// The `moof` box's own byte range, header included.
    pub moof: ByteRange,
    /// The tracks this fragment carries samples for, in `traf` order.
    pub tracks: Vec<TrackId>,
    /// How this fragment states itself: its `tfhd`/`trun` field choices, run
    /// splits, child order and the boxes between it and the previous
    /// fragment. The writer reproduces it byte for byte.
    pub layout: alloc::sync::Arc<crate::frag_layout::FragmentLayout>,
    /// The subsegment index (`ssix`, §8.14.4) seen before this fragment,
    /// beside the `sidx`.
    pub subsegment_index: Option<crate::index_boxes::SubsegmentIndexBox>,
    /// The movie's level assignment (`leva`, §8.8.13), when `mvex` carries
    /// one.
    pub level_assignment: Option<crate::index_boxes::LevelAssignmentBox>,
}

/// A typed top-level box that signals something about the fragment it
/// precedes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FragmentPrelude {
    /// An ATSC event information box (`evti`, A/337 Table 4.2); one or more
    /// may precede a `moof`.
    EventInformation(crate::atsc_event::EventInformationBox),
    /// An A/B watermark pace box (`wmpi`, ETSI TS 104 002 5.5.3.4), one per
    /// segment.
    WatermarkPaceInfo(crate::watermark::WMPaceInfoBox),
}

impl FragmentPrelude {
    /// The box type this entry was read from.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::EventInformation(_) => "evti",
            Self::WatermarkPaceInfo(_) => "wmpi",
        }
    }
}

broadcast_core::impl_spec_display!(FragmentPrelude);

/// A fault the best-effort default tolerated, published once as
/// [`Step::Damage`] through [`Warning::to_damage`].
///
/// Each variant names the box or sample table row that carried the fault and
/// the absolute file offset it starts at. A warning never invents a field
/// value: the reader keeps what the file states and drops only what it cannot
/// address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Warning {
    /// A box inside `moov` declared a size past its parent; it was clamped to
    /// the parent's end.
    ClampedBox {
        /// The four-CC of the clamped box.
        box_type: [u8; BOX_TYPE_SIZE],
        /// Absolute offset of the box.
        offset: u64,
    },
    /// A known sample-entry four-CC did not parse; the entry was kept raw, with
    /// no typed form.
    UnparseableSampleEntry {
        /// The original four-CC.
        fourcc: [u8; BOX_TYPE_SIZE],
        /// Absolute offset of the entry.
        offset: u64,
    },
    /// An `mp4a` sound entry's `wave` atom carried no `esds`.
    WaveWithoutEsds {
        /// Absolute offset of the `wave` atom.
        offset: u64,
    },
    /// An Apple TN2162 uncompressed Y'CbCr sample entry lacked an extension
    /// TN2162 makes mandatory; the entry was read as it is.
    UncompressedYCbCrExtensionMissing {
        /// The entry's four-CC (`2vuy`, `v210`, ...).
        fourcc: [u8; BOX_TYPE_SIZE],
        /// What is missing.
        finding: crate::quicktime::UncompressedYCbCrFinding,
        /// Absolute offset of the entry.
        offset: u64,
    },
    /// A QuickTime `chan` atom stated more channel descriptions than it holds;
    /// the atom is kept as it is and the descriptions it holds are read.
    ChannelLayoutTruncated {
        /// `mNumberChannelDescriptions` as stated.
        declared: u32,
        /// The descriptions the atom holds.
        held: u32,
        /// Absolute offset of the sample entry.
        offset: u64,
    },
    /// A `moof` carried a `traf` for a track the `moov` never declared; its
    /// samples were left out. One warning per undeclared track per `moof`, at
    /// the fragment.
    UndeclaredTrack {
        /// The `tfhd` track identifier that no `trak` declares.
        track_id: TrackId,
        /// Absolute offset of the `moof`.
        offset: u64,
    },
    /// A `traf`'s `tfdt` stated a decode time before the end of the track's
    /// previous fragment. The fragment's samples keep the stated times: the
    /// track's decode time goes back here (a period restart, a splice or a
    /// wrong `tfdt`).
    DecodeTimeRegressed {
        /// The track.
        track_id: TrackId,
        /// The `base_media_decode_time` the `tfdt` stated.
        stated: u64,
        /// The decode time the previous fragment ended at.
        expected: u64,
        /// Absolute offset of the `moof`.
        offset: u64,
    },
    /// A `moof` carried more than one `traf` for a track. The track's samples
    /// of every such `traf` are resolved once, from the first one's header.
    /// One warning per track at the fragment.
    RepeatedTrackFragment {
        /// The `tfhd` track identifier carried more than once.
        track_id: TrackId,
        /// Absolute offset of the `moof`.
        offset: u64,
    },
    /// A `senc` with multi-key entries whose size matches neither key index
    /// width (8 or 16 bits before each IV): the first width that reads was
    /// used, and the samples read with it are marked so a decryption refuses them.
    KeyIndexWidthUnsettled {
        /// Absolute offset of the `moof`.
        offset: u64,
    },
    /// The movie header timescale was zero; it was treated as 1 so the walk can
    /// continue. Durations in the movie timescale are unknown.
    ZeroMovieTimescale {
        /// Absolute offset of the `mvhd` box.
        offset: u64,
    },
    /// The final `mdat` was truncated; samples fully inside the input were
    /// emitted.
    TruncatedMdat {
        /// Absolute offset of the first range or box past the input end.
        offset: u64,
    },
    /// A final fragment (`moof` or its `mdat`) was truncated.
    TruncatedFragment {
        /// Absolute offset of the truncated fragment box.
        offset: u64,
    },
    /// A `moof` addresses sample data in an `mdat` the forward-only source has
    /// already streamed past; the fragment is dropped.
    FragmentDataBehindPosition {
        /// Absolute offset of the `moof`.
        offset: u64,
    },
    /// A `moof` in the middle of the file was malformed; the walk continued
    /// with the next fragment.
    MalformedFragment {
        /// Absolute offset of the malformed `moof`.
        offset: u64,
    },
    /// A box the reader typed carried bytes past its last declared field.
    /// They are kept verbatim and written back with the box; nothing about the
    /// table is lost.
    TrailingBytes {
        /// The four-CC of the box.
        box_type: [u8; BOX_TYPE_SIZE],
        /// Absolute offset of the box.
        offset: u64,
        /// How many bytes past its last field the box carried.
        carried: u64,
    },
    /// A top-level box declared a size the input cannot hold; the walk
    /// skipped forward to the next box header it could validate.
    Resynchronised {
        /// Absolute offset of the box whose size was impossible.
        offset: u64,
    },
    /// A header the walk needs was missing or unreadable and a default was
    /// synthesized so the rest of the file could still be read.
    SynthesizedBox {
        /// The four-CC of the box that was synthesized.
        box_type: [u8; BOX_TYPE_SIZE],
        /// Absolute offset at which it was expected.
        offset: u64,
    },
    /// A top-level box the caller asked to carry for a rewrite would take the
    /// carried bytes past [`Limits::max_carried_box_bytes`]; it was not
    /// kept, so a rewrite from the plan leaves it out.
    CarryBudgetExceeded {
        /// The four-CC of the box.
        box_type: [u8; BOX_TYPE_SIZE],
        /// Absolute offset of the box.
        offset: u64,
        /// The box's size in the file.
        size: u64,
    },
    /// A box that is not needed to locate samples was in a form the crate
    /// cannot reproduce. It is kept opaque in its own position, byte-exact,
    /// and reading continues.
    UnrepresentableBox {
        /// The four-CC of the box.
        box_type: [u8; BOX_TYPE_SIZE],
        /// Absolute offset of the box.
        offset: u64,
        /// The class of fault the typed parse reported.
        reason: crate::error::OpaqueReason,
    },
}

impl Warning {
    /// The warning's stable label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::ClampedBox { .. } => "clamped-box",
            Self::UnparseableSampleEntry { .. } => "unparseable-sample-entry",
            Self::WaveWithoutEsds { .. } => "wave-without-esds",
            Self::UncompressedYCbCrExtensionMissing { .. } => {
                "uncompressed-ycbcr-extension-missing"
            }
            Self::ChannelLayoutTruncated { .. } => "channel-layout-truncated",
            Self::ZeroMovieTimescale { .. } => "zero-movie-timescale",
            Self::TruncatedMdat { .. } => "truncated-mdat",
            Self::TruncatedFragment { .. } => "truncated-fragment",
            Self::FragmentDataBehindPosition { .. } => "fragment-data-behind-position",
            Self::MalformedFragment { .. } => "malformed-fragment",
            Self::TrailingBytes { .. } => "trailing-bytes",
            Self::Resynchronised { .. } => "resynchronised",
            Self::SynthesizedBox { .. } => "synthesized-box",
            Self::CarryBudgetExceeded { .. } => "carry-budget-exceeded",
            Self::UnrepresentableBox { .. } => "unrepresentable-box",
            Self::UndeclaredTrack { .. } => "undeclared-track",
            Self::DecodeTimeRegressed { .. } => "decode-time-regressed",
            Self::RepeatedTrackFragment { .. } => "repeated-track-fragment",
            Self::KeyIndexWidthUnsettled { .. } => "key-index-width-unsettled",
        }
    }
}

broadcast_core::impl_spec_display!(Warning);

impl Warning {
    /// The absolute file offset the fault starts at.
    #[must_use]
    pub const fn position(&self) -> u64 {
        match self {
            Self::ClampedBox { offset, .. }
            | Self::UnparseableSampleEntry { offset, .. }
            | Self::WaveWithoutEsds { offset }
            | Self::UncompressedYCbCrExtensionMissing { offset, .. }
            | Self::ChannelLayoutTruncated { offset, .. }
            | Self::ZeroMovieTimescale { offset }
            | Self::TruncatedMdat { offset }
            | Self::TruncatedFragment { offset }
            | Self::MalformedFragment { offset }
            | Self::FragmentDataBehindPosition { offset }
            | Self::TrailingBytes { offset, .. }
            | Self::Resynchronised { offset }
            | Self::SynthesizedBox { offset, .. }
            | Self::CarryBudgetExceeded { offset, .. }
            | Self::UnrepresentableBox { offset, .. }
            | Self::UndeclaredTrack { offset, .. }
            | Self::DecodeTimeRegressed { offset, .. }
            | Self::RepeatedTrackFragment { offset, .. }
            | Self::KeyIndexWidthUnsettled { offset } => *offset,
        }
    }
}

/// One step of the reader state machine.
#[derive(Debug)]
#[non_exhaustive]
pub enum Step<'a> {
    /// Supply exactly this range with [`Reader::supply`].
    Need(ByteRange),
    /// Every track of the movie, in `moov` order. Emitted once.
    Tracks(&'a [TrackInfo]),
    /// The movie's and each track's typed metadata. Emitted once, after
    /// [`Step::Tracks`], only when the file carries `udta` or `meta`.
    Metadata(&'a MovieMetadata),
    /// A fragment's samples follow.
    Fragment(FragmentInfo),
    /// One sample descriptor, in the configured order.
    Sample(SampleRef),
    /// Content the reader skipped, or a fault it tolerated: the workspace's
    /// one report, never a silent skip.
    Damage(broadcast_core::damage::Damage),
    /// No more steps.
    Done,
}
