//! Output events — [`Output`] out of [`crate::client::HlsClient::next_output`].

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use broadcast_core::ids::TrackId;
use broadcast_hls::MediaType;
use broadcast_net::abr::{AverageBandwidth, Bandwidth, Resolution, Variant};
use url::Url;

use transmux::DisplayInfo;
use transmux::Sample;
use transmux::TrackSpec;

/// Information about one variant stream in a master playlist.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct VariantInfo {
    /// The absolute URL the manifest declares for it: an HLS master's media playlist, a DASH
    /// Representation's Initialization Segment. `None` for a protocol whose variant has no URI
    /// of its own (Smooth, whose fragments live under the manifest's URL).
    pub uri: Option<Url>,
    /// What it declares ([`Variant`]): peak and average bandwidth, resolution, codecs.
    pub variant: Variant,
    /// `AUDIO` group id, if any.
    pub audio_group: Option<String>,
    /// `SUBTITLES` group id, if any.
    pub subtitles_group: Option<String>,
}

impl VariantInfo {
    /// Build a variant description from its URI (when the protocol declares one) and bandwidth.
    #[must_use]
    pub fn new(uri: Option<Url>, bandwidth: Bandwidth) -> Self {
        Self {
            uri,
            variant: Variant::new(bandwidth),
            audio_group: None,
            subtitles_group: None,
        }
    }

    /// Attach `AVE-RAGE-BANDWIDTH`.
    #[must_use]
    pub fn with_average_bandwidth(mut self, average_bandwidth: AverageBandwidth) -> Self {
        self.variant = self.variant.with_average_bandwidth(average_bandwidth);
        self
    }

    /// Attach `RESOLUTION`.
    #[must_use]
    pub fn with_resolution(mut self, resolution: Resolution) -> Self {
        self.variant = self.variant.with_resolution(resolution);
        self
    }

    /// Attach `CODECS`.
    #[must_use]
    pub fn with_codecs(mut self, codecs: String) -> Self {
        self.variant = self.variant.with_codecs(codecs);
        self
    }

    /// Attach the `AUDIO` group id.
    #[must_use]
    pub fn with_audio_group(mut self, audio_group: String) -> Self {
        self.audio_group = Some(audio_group);
        self
    }

    /// Attach the `SUBTITLES` group id.
    #[must_use]
    pub fn with_subtitles_group(mut self, subtitles_group: String) -> Self {
        self.subtitles_group = Some(subtitles_group);
        self
    }

    /// Attach `RESOLUTION` when the manifest declares one.
    #[must_use]
    pub fn with_resolution_opt(mut self, resolution: Option<Resolution>) -> Self {
        self.variant.resolution = resolution;
        self
    }

    /// Attach `CODECS` when the manifest declares one.
    #[must_use]
    pub fn with_codecs_opt(mut self, codecs: Option<String>) -> Self {
        self.variant.codecs = codecs;
        self
    }

    /// Attach the `AUDIO` group id when the manifest declares one.
    #[must_use]
    pub fn with_audio_group_opt(mut self, audio_group: Option<String>) -> Self {
        self.audio_group = audio_group;
        self
    }
}

/// Information about one `#EXT-X-MEDIA` rendition in a master playlist.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct RenditionInfo {
    /// Rendition type.
    pub media_type: MediaType,
    /// `GROUP-ID`.
    pub group_id: String,
    /// `NAME`.
    pub name: String,
    /// `LANGUAGE`, if present.
    pub language: Option<String>,
    /// `DEFAULT` flag.
    pub default: bool,
    /// `AUTOSELECT` flag.
    pub autoselect: bool,
    /// Resolved absolute URI, or `None` when the rendition is carried inside
    /// the variant's own segments (e.g. closed captions).
    pub url: Option<String>,
}

impl RenditionInfo {
    /// Build a rendition description from its required type, group id, and
    /// name.
    #[must_use]
    pub fn new(media_type: MediaType, group_id: String, name: String) -> Self {
        Self {
            media_type,
            group_id,
            name,
            language: None,
            default: false,
            autoselect: false,
            url: None,
        }
    }

    /// Attach `LANGUAGE`.
    #[must_use]
    pub fn with_language(mut self, language: String) -> Self {
        self.language = Some(language);
        self
    }

    /// Set the `DEFAULT` flag.
    #[must_use]
    pub fn with_default(mut self, default: bool) -> Self {
        self.default = default;
        self
    }

    /// Set the `AUTOSELECT` flag.
    #[must_use]
    pub fn with_autoselect(mut self, autoselect: bool) -> Self {
        self.autoselect = autoselect;
        self
    }

    /// Attach the resolved absolute URI.
    #[must_use]
    pub fn with_url(mut self, url: String) -> Self {
        self.url = Some(url);
        self
    }
}

/// The result of selecting a variant from a master playlist.
#[derive(Debug, Clone, PartialEq)]
pub struct MasterSelection {
    /// Variants in playlist order.
    pub variants: Vec<VariantInfo>,
    /// Index of the chosen variant in [`Self::variants`].
    pub chosen: usize,
    /// The chosen variant's declaration ([`Variant`]).
    pub variant: Variant,
    /// Renditions exposed by the master playlist. Renditions with a `url` are
    /// not fetched by this client; create a second `HlsClient::new(hls_runtime::client::HlsClientConfig::new(rendition.url, ..))`
    /// to play one.
    pub renditions: Vec<RenditionInfo>,
}

/// One unit of decoded output, drained in order via
/// [`crate::client::HlsClient::next_output`].
///
/// The ordering contract: exactly one [`Output::Init`] is emitted before any
/// [`Output::Samples`] for a given track, and `Samples` are emitted in decode
/// order with no gap and no repeat — a fetched Part's samples are emitted
/// exactly once, whether it arrived as a standalone Part fetch or was
/// coalesced into its parent's closed-segment view (see the crate docs'
/// "Dedup" section).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Output {
    /// The Media Initialization Section bytes (`ftyp`+`moov`, RFC 8216bis
    /// §4.4.4.5's `EXT-X-MAP` resource) — hand to the decoder once before any
    /// `Samples`. Re-emitted only when the playlist's `EXT-X-MAP` changes
    /// (e.g. across an `EXT-X-DISCONTINUITY`).
    Init(Vec<u8>),
    /// Newly available coded samples (access units) for one track, in decode
    /// order, demuxed from a fetched Part or Segment resource by the
    /// streaming `transmux::mp4_demux::Mp4Demux` this client keeps per init.
    Samples {
        /// Track ID, matching the `moov`'s `trak.tkhd.track_ID` (ISO/IEC
        /// 14496-12:2026 §8.3.2) carried by the preceding [`Output::Init`].
        track_id: TrackId,
        /// The samples, in decode order.
        samples: Vec<Sample>,
    },
    /// `EXT-X-DISCONTINUITY` (RFC 8216 §4.3.2.3): the encoding, timestamps,
    /// tracks, or codec parameters may have changed between the previously
    /// emitted samples and the ones that follow this marker. Forwarded
    /// verbatim so the sink can flush/reset its decoder pipeline.
    Discontinuity,
    /// The playlist reached `#EXT-X-ENDLIST` (RFC 8216 §4.3.3.4) with no
    /// further open segment or preload hint outstanding — playback is
    /// complete, no more output will ever be produced.
    EndOfStream,
    /// The full current track set for the stream. Emitted before `Init` on the
    /// classic TS-segment path and after the first `Init` on the fMP4 path.
    Tracks(Vec<TrackSpec>),
    /// A track's display state changed (SPS geometry etc.).
    DisplayChanged {
        /// Track ID.
        track_id: TrackId,
        /// PTS of the affected access unit, if known.
        pts: Option<i64>,
        /// The full new display state, shared with the following sample.
        display: Arc<DisplayInfo>,
    },
    /// A PMT-listed elementary stream of a TS segment was left out of the track set, the
    /// synthesized init and the samples because it cannot be carried in fragmented MP4
    /// ([`transmux::CodecConfig::is_muxable_in_bmff`] is false: opaque data such as SCTE-35,
    /// ID3 or private PES, or a subtitle without a sample entry). Emitted each time the demuxer
    /// (re)announces such a track, so a consumer that reports it must deduplicate by
    /// `track_id`. A TS-segment stream with no muxable track at all produces only these.
    TrackDropped {
        /// The dropped track's id.
        track_id: TrackId,
        /// The PMT `stream_type` (ISO/IEC 13818-1 Table 2-34) when the track is opaque data.
        stream_type: Option<u8>,
    },
    /// A track of an fMP4 Media Initialization Section was left out of the
    /// track set and the samples because the demuxer could not model it: an
    /// encrypted sample entry (`encv`, `enca`, ... — this client decrypts only
    /// AES-128 segments, never CENC/CBCS sample encryption) or an unrecognised
    /// codec. Emitted once per track and init, so a consumer that reports it
    /// deduplicates by `track_id` across inits. A stream whose every track is
    /// skipped produces only these, followed by an empty [`Output::Tracks`].
    TrackSkipped {
        /// The skipped `trak`'s `tkhd.track_ID`, `None` when the demuxer could
        /// not name it.
        track_id: Option<TrackId>,
        /// The track's sample-entry four-character code (`encv`, `enca`, ...).
        fourcc: String,
        /// The demuxer's reason.
        reason: String,
    },
    /// The demuxer skipped one or more `moof` fragments of a Part/Segment
    /// resource — unparsable, or addressing sample data outside the resource
    /// (an absolute `tfhd` base-data-offset, which only holds when the
    /// segment sits at that offset of the whole file; CMAF uses
    /// default-base-is-moof). The samples of the other fragments are still
    /// emitted; those of the skipped ones are lost.
    FragmentDamaged {
        /// The resource that held the skipped fragments.
        id: crate::client::ResourceId,
        /// How many fragments (or per-track fragment runs) were skipped.
        skipped: usize,
    },
    /// Content the reader skipped, altered, resynchronised past or truncated —
    /// the one [`broadcast_core::damage::Damage`] report, delivered in order
    /// with the outputs around it. What it means is the caller's
    /// [`HlsClientConfig::damage_policy`](crate::client::HlsClientConfig::damage_policy);
    /// with `Fail` the client stops feeding and returns `Error::Damage`.
    Damage(broadcast_core::damage::Damage),
    /// A master (multivariant) playlist was parsed and a variant selected.
    /// The caller may inspect [`MasterSelection`] and, for renditions with a
    /// `url`, create a second client via `HlsClient::new(hls_runtime::client::HlsClientConfig::new(rendition.url, ..))`.
    Master(MasterSelection),
}

impl MasterSelection {
    /// The variant that plays ([`Self::chosen`]), or `None` when the master declared none.
    #[must_use]
    pub fn chosen_variant(&self) -> Option<&VariantInfo> {
        self.variants.get(self.chosen)
    }

    /// The audio renditions of the `AUDIO` group the chosen variant names, in playlist order: the
    /// candidates an audio choice picks from.
    #[must_use]
    pub fn audio_candidates(&self) -> Vec<&RenditionInfo> {
        let Some(group) = self
            .chosen_variant()
            .and_then(|v| v.audio_group.as_deref())
        else {
            return Vec::new();
        };
        self.renditions
            .iter()
            .filter(|r| r.media_type == MediaType::Audio && r.group_id == group)
            .collect()
    }
}
