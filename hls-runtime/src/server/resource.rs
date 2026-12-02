//! The dynamic resource filenames an [`super::HlsOrigin`] names and serves:
//! `init-…`, `seg-…`, `iframe-seg-…` and `part-…`.
//!
//! One grammar, parsed and built here. [`HlsOrigin::resolve`] recognises a
//! request through [`InitFile::parse`]/[`SegmentFile::parse`]/
//! [`PartFile::parse`], the playlist builders name a resource through the same
//! three types, and an adapter that needs to know what a request names (which
//! track it belongs to, whether it is a whole segment still being produced)
//! asks this module rather than spelling the grammar again.
//!
//! [`HlsOrigin::resolve`]: super::HlsOrigin

use broadcast_core::ids::TrackId;
use broadcast_hls::PartIndex;
use media_plane::ids::Generation;
use transmux::Container;

/// The prefix of a whole segment resource.
pub const SEGMENT_PREFIX: &str = "seg-";

/// Wire prefix for an I-frame (trick-play) segment resource (issue #1422).
///
/// An I-frame playlist references its segment bytes under this prefix rather
/// than the media playlist's `seg-` prefix, so the bytes behind an I-frame
/// URI are *always* the stored segment bytes: an adapter's DASH `emsg`
/// splice (and its in-progress chunked fallback) keys off `seg-` only and
/// never touches `iframe-seg-` URIs, which keeps the advertised
/// `#EXT-X-BYTERANGE` length (measured on the stored bytes by
/// `compute_iframe_len`) from drifting away from the served bytes.
pub const IFRAME_SEGMENT_PREFIX: &str = "iframe-seg-";

/// The prefix of a part resource.
pub const PART_PREFIX: &str = "part-";

/// The prefix of an init segment resource.
pub const INIT_PREFIX: &str = "init-";

/// The extension of an init segment (`init-{track}-{instance}-{generation}.mp4`).
pub const INIT_EXTENSION: &str = "mp4";

/// The containers an origin names resources for, tried in turn by
/// [`ResourceFile::parse_any_container`].
const SERVED_CONTAINERS: [Container; 3] = [Container::Fmp4, Container::MpegTs, Container::WebVtt];

/// What a [`ResourceFile`] is, as a metric label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResourceKind {
    /// An init segment.
    Init,
    /// A whole segment (an I-frame one included).
    Segment,
    /// A part.
    Part,
}

impl ResourceKind {
    /// The metric-label token for this kind.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Init => "init",
            Self::Segment => "segment",
            Self::Part => "part",
        }
    }
}

broadcast_core::impl_spec_display!(ResourceKind);

/// The file an origin serves: which resource a wire name names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResourceFile {
    /// `init-{track}.mp4` or `init-{track}-{instance}-{generation}.mp4`.
    Init(InitFile),
    /// `seg-{track}-{seq}.{ext}` or `seg-{track}-{instance}-{seq}.{ext}`.
    Segment(SegmentFile),
    /// An I-frame whole segment: [`SegmentFile::number`] is the segment's
    /// stored bytes, never its `emsg`-spliced form.
    IFrameSegment(SegmentFile),
    /// `part-{track}-{seq}.{idx}.{ext}` or
    /// `part-{track}-{instance}-{seq}.{idx}.{ext}`.
    Part(PartFile),
}

impl ResourceFile {
    /// The resource `name` names under `container`, or `None` when it is not
    /// one of this origin's resources.
    #[must_use]
    pub fn parse(name: &str, container: Container) -> Option<Self> {
        if let Some(init) = InitFile::parse(name, container) {
            return Some(Self::Init(init));
        }
        if let Some(segment) = SegmentFile::parse(name, container, SEGMENT_PREFIX) {
            return Some(Self::Segment(segment));
        }
        if let Some(segment) = SegmentFile::parse(name, container, IFRAME_SEGMENT_PREFIX) {
            return Some(Self::IFrameSegment(segment));
        }
        PartFile::parse(name, container).map(Self::Part)
    }

    /// The resource `name` names under any container an origin serves, for an
    /// adapter that classifies a request before it knows the route's
    /// container.
    #[must_use]
    pub fn parse_any_container(name: &str) -> Option<Self> {
        SERVED_CONTAINERS
            .into_iter()
            .find_map(|container| Self::parse(name, container))
    }

    /// What this resource is.
    #[must_use]
    pub fn kind(&self) -> ResourceKind {
        match self {
            Self::Init(_) => ResourceKind::Init,
            Self::Segment(_) | Self::IFrameSegment(_) => ResourceKind::Segment,
            Self::Part(_) => ResourceKind::Part,
        }
    }

    /// Whether the name carries the origin's instance token, so it maps to
    /// one origin's bytes for ever: the class that may be cached as
    /// immutable. A bare `init-{track}.mp4` (the current init) and a
    /// token-less segment or part do not.
    #[must_use]
    pub fn instance_named(&self) -> bool {
        match self {
            Self::Init(InitFile::Versioned { .. }) => true,
            Self::Init(InitFile::Current { .. }) => false,
            Self::Segment(file) | Self::IFrameSegment(file) => file.instance.is_some(),
            Self::Part(file) => file.instance.is_some(),
        }
    }

    /// The served track id leading the name, for an adapter picking which
    /// program a request belongs to.
    #[must_use]
    pub fn track_id(&self) -> TrackId {
        match self {
            Self::Init(file) => file.track_id(),
            Self::Segment(file) | Self::IFrameSegment(file) => file.track,
            Self::Part(file) => file.track,
        }
    }
}

/// A parsed `init-…` filename.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum InitFile {
    /// `init-{track}.mp4`: the current init, whatever its generation.
    Current {
        /// The served track id.
        track: TrackId,
    },
    /// `init-{track}-{instance}-{generation}.mp4`: one generation of the init.
    Versioned {
        /// The served track id.
        track: TrackId,
        /// The instance token of the origin that named it.
        instance: u64,
        /// The init generation.
        generation: Generation,
    },
}

fn canonical<T: core::str::FromStr>(text: &str) -> Option<T> {
    broadcast_net::canonical::decimal(text)
}

impl InitFile {
    /// The wire name of `track`'s current init.
    #[must_use]
    pub fn current_name(track: TrackId) -> String {
        format!("{INIT_PREFIX}{track}.{INIT_EXTENSION}")
    }

    /// The wire name of `track`'s init generation `generation` on the origin
    /// whose instance token is `instance`.
    #[must_use]
    pub fn versioned_name(track: TrackId, instance: u64, generation: Generation) -> String {
        format!("{INIT_PREFIX}{track}-{instance}-{generation}.{INIT_EXTENSION}")
    }

    /// Parse an `init-…` filename. Only [`Container::Fmp4`] serves an init
    /// segment: another container's segments are self-initialising, so its
    /// `init-*.mp4` is not a resource.
    #[must_use]
    pub fn parse(name: &str, container: Container) -> Option<Self> {
        if container != Container::Fmp4 {
            return None;
        }
        let rest = name
            .strip_prefix(INIT_PREFIX)?
            .strip_suffix(INIT_EXTENSION)?
            .strip_suffix('.')?;
        let mut fields = rest.split('-');
        let track = TrackId::new(canonical(fields.next()?)?);
        match (fields.next(), fields.next(), fields.next()) {
            (None, ..) => Some(Self::Current { track }),
            (Some(instance), Some(generation), None) => Some(Self::Versioned {
                track,
                instance: canonical(instance)?,
                generation: Generation::new(canonical(generation)?),
            }),
            _ => None,
        }
    }

    /// The served track id.
    #[must_use]
    pub fn track_id(&self) -> TrackId {
        match self {
            Self::Current { track } | Self::Versioned { track, .. } => *track,
        }
    }
}

/// A parsed `seg-…` (or `iframe-seg-…`) whole-segment filename.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SegmentFile {
    /// The served track id.
    pub track: TrackId,
    /// The origin instance token in the name; `None` for the token-less
    /// legacy form.
    pub instance: Option<u64>,
    /// The segment, numbered as the media playlist numbers it.
    pub number: u64,
}

impl SegmentFile {
    /// The wire name of `track`'s segment `seq` under `prefix` for an origin
    /// whose instance token is `instance` and whose media sequence number for
    /// `seq` is `number`.
    #[must_use]
    pub fn name(prefix: &str, track: TrackId, instance: u64, number: u64, ext: &str) -> String {
        format!("{prefix}{track}-{instance}-{number}.{ext}")
    }

    /// The wire name of the token-less legacy form `{prefix}{track}-{number}.{ext}`,
    /// for templates that cannot carry the instance token.
    #[must_use]
    pub fn legacy_name(prefix: &str, track: TrackId, number: u64, ext: &str) -> String {
        format!("{prefix}{track}-{number}.{ext}")
    }

    /// Parse `{prefix}{track}-{seq}.{ext}` or
    /// `{prefix}{track}-{instance}-{seq}.{ext}` for a `container` whose
    /// segments are named with `ext`.
    #[must_use]
    pub fn parse(name: &str, container: Container, prefix: &str) -> Option<Self> {
        let rest = name
            .strip_prefix(prefix)?
            .strip_suffix(container.segment_extension())?
            .strip_suffix('.')?;
        let (track, instance, number) = parse_track_numbers(rest)?;
        Some(Self {
            track,
            instance,
            number,
        })
    }
}

/// A parsed `part-…` filename.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PartFile {
    /// The served track id.
    pub track: TrackId,
    /// The origin instance token in the name; `None` for the token-less
    /// legacy form.
    pub instance: Option<u64>,
    /// The parent segment, numbered as the media playlist numbers it.
    pub number: u64,
    /// The part's 0-based index within its parent segment.
    pub index: PartIndex,
}

impl PartFile {
    /// The wire name of part `index` of `track`'s segment `number` for an
    /// origin whose instance token is `instance`.
    #[must_use]
    pub fn name(track: TrackId, instance: u64, number: u64, index: PartIndex, ext: &str) -> String {
        format!("{PART_PREFIX}{track}-{instance}-{number}.{index}.{ext}")
    }

    /// Parse a part filename in `container`'s extension.
    #[must_use]
    pub fn parse(name: &str, container: Container) -> Option<Self> {
        let rest = name
            .strip_prefix(PART_PREFIX)?
            .strip_suffix(container.segment_extension())?
            .strip_suffix('.')?;
        let (names, index) = rest.rsplit_once('.')?;
        let (track, instance, number) = parse_track_numbers(names)?;
        Some(Self {
            track,
            instance,
            number,
            index: PartIndex::new(canonical(index)?),
        })
    }
}

/// `{track}-{number}` or `{track}-{instance}-{number}` -> its three numbers.
fn parse_track_numbers(names: &str) -> Option<(TrackId, Option<u64>, u64)> {
    let mut fields = names.split('-');
    let track = TrackId::new(canonical(fields.next()?)?);
    let first = fields.next()?;
    match fields.next() {
        None => Some((track, None, canonical(first)?)),
        Some(number) => {
            if fields.next().is_some() {
                return None;
            }
            Some((track, Some(canonical(first)?), canonical(number)?))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_has_one_spelling_in_every_resource_name() {
        for name in [
            "seg-1-+7.m4s",
            "seg-1-07.m4s",
            "seg-01-7.m4s",
            "seg-1-007-7.m4s",
            "seg-1-2-+3.m4s",
        ] {
            assert_eq!(
                SegmentFile::parse(name, Container::Fmp4, SEGMENT_PREFIX),
                None,
                "{name}"
            );
        }
        for name in [
            "part-1-2-3.+0.m4s",
            "part-1-2-3.00.m4s",
            "part-1-2-03.0.m4s",
        ] {
            assert_eq!(PartFile::parse(name, Container::Fmp4), None, "{name}");
        }
        for name in [
            "init-+1.mp4",
            "init-01.mp4",
            "init-1-+2-3.mp4",
            "init-1-2-03.mp4",
        ] {
            assert_eq!(InitFile::parse(name, Container::Fmp4), None, "{name}");
        }
    }

    #[test]
    fn a_segment_name_parses_in_both_forms_and_refuses_every_other_family() {
        let segment = |name: &str| SegmentFile::parse(name, Container::Fmp4, SEGMENT_PREFIX);
        assert_eq!(
            segment("seg-1-7.m4s"),
            Some(SegmentFile {
                track: TrackId::new(1),
                instance: None,
                number: 7,
            })
        );
        assert_eq!(
            segment("seg-1-1792634126579-3.m4s"),
            Some(SegmentFile {
                track: TrackId::new(1),
                instance: Some(1_792_634_126_579),
                number: 3,
            })
        );
        for other in [
            "iframe-seg-1-1792634126579-3.m4s",
            "seg-1-7.ts",
            "seg-1-2-3-4.m4s",
            "seg-1-x-3.m4s",
            "seg-1-2-y.m4s",
            "seg-x-2.m4s",
            "part-1-2.0.m4s",
            "init-1-2-1.mp4",
        ] {
            assert_eq!(segment(other), None, "{other}");
        }
    }

    #[test]
    fn a_built_segment_name_parses_back_to_the_values_it_was_built_from() {
        let name = SegmentFile::name(IFRAME_SEGMENT_PREFIX, TrackId::new(3), 7, 5, "m4s");
        assert_eq!(name, "iframe-seg-3-7-5.m4s");
        assert_eq!(
            SegmentFile::parse(&name, Container::Fmp4, IFRAME_SEGMENT_PREFIX),
            Some(SegmentFile {
                track: TrackId::new(3),
                instance: Some(7),
                number: 5,
            })
        );
    }

    #[test]
    fn a_part_name_parses_and_keeps_its_index_apart_from_its_segment() {
        assert_eq!(
            PartFile::parse("part-3-7-5.2.m4s", Container::Fmp4),
            Some(PartFile {
                track: TrackId::new(3),
                instance: Some(7),
                number: 5,
                index: PartIndex::new(2),
            })
        );
        assert_eq!(
            PartFile::parse("part-1-5.2.m4s", Container::Fmp4),
            Some(PartFile {
                track: TrackId::new(1),
                instance: None,
                number: 5,
                index: PartIndex::new(2),
            })
        );
        for other in ["part-1-5.m4s", "part-1-5.x.m4s", "seg-1-5.2.m4s"] {
            assert_eq!(PartFile::parse(other, Container::Fmp4), None, "{other}");
        }
        assert_eq!(
            PartFile::name(TrackId::new(3), 7, 5, PartIndex::new(2), "m4s"),
            "part-3-7-5.2.m4s"
        );
    }

    #[test]
    fn an_init_name_parses_only_for_fmp4_and_only_in_its_two_forms() {
        assert_eq!(
            InitFile::parse("init-1.mp4", Container::Fmp4),
            Some(InitFile::Current {
                track: TrackId::new(1)
            })
        );
        assert_eq!(
            InitFile::parse("init-1-7-4.mp4", Container::Fmp4),
            Some(InitFile::Versioned {
                track: TrackId::new(1),
                instance: 7,
                generation: Generation::new(4),
            })
        );
        for other in [
            "init-1-7.mp4",
            "init-1-7-4-1.mp4",
            "init-x.mp4",
            "init-1.m4s",
        ] {
            assert_eq!(InitFile::parse(other, Container::Fmp4), None, "{other}");
        }
        assert_eq!(InitFile::parse("init-1.mp4", Container::MpegTs), None);
        assert_eq!(
            InitFile::parse(&InitFile::current_name(TrackId::new(2)), Container::Fmp4),
            Some(InitFile::Current {
                track: TrackId::new(2)
            })
        );
        assert_eq!(
            InitFile::versioned_name(TrackId::new(2), 7, Generation::new(4)),
            "init-2-7-4.mp4"
        );
    }

    #[test]
    fn a_resource_file_names_the_family_and_the_track() {
        for (name, track) in [
            ("init-2.mp4", 2),
            ("seg-2-9-12.m4s", 2),
            ("iframe-seg-2-9-12.m4s", 2),
            ("part-2-9-12.0.m4s", 2),
        ] {
            let file = ResourceFile::parse(name, Container::Fmp4).expect(name);
            assert_eq!(file.track_id(), TrackId::new(track), "{name}");
        }
        assert!(matches!(
            ResourceFile::parse("iframe-seg-1-9-12.m4s", Container::Fmp4),
            Some(ResourceFile::IFrameSegment(_))
        ));
        assert_eq!(ResourceFile::parse("master.m3u8", Container::Fmp4), None);
    }
}
