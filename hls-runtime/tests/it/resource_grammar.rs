//! The resource-name grammar as a table: every name an origin builds parses
//! back to its kind and its instance-token class, under any served container.

use broadcast_core::ids::TrackId;
use broadcast_hls::PartIndex;
use hls_runtime::server::{
    IFRAME_SEGMENT_PREFIX, InitFile, PartFile, ResourceFile, ResourceKind, SEGMENT_PREFIX,
    SegmentFile,
};
use media_plane::ids::Generation;

const TRACK: u32 = 1;
const INSTANCE: u64 = 42;
const NUMBER: u64 = 7;

fn track() -> TrackId {
    TrackId::new(TRACK)
}

#[test]
fn every_name_the_origin_builds_classifies_by_kind_and_instance_token() {
    let generation = Generation::new(3);
    let rows: [(String, ResourceKind, bool); 8] = [
        (
            InitFile::versioned_name(track(), INSTANCE, generation),
            ResourceKind::Init,
            true,
        ),
        (InitFile::current_name(track()), ResourceKind::Init, false),
        (
            SegmentFile::name(SEGMENT_PREFIX, track(), INSTANCE, NUMBER, "m4s"),
            ResourceKind::Segment,
            true,
        ),
        (
            SegmentFile::legacy_name(SEGMENT_PREFIX, track(), NUMBER, "m4s"),
            ResourceKind::Segment,
            false,
        ),
        (
            SegmentFile::name(IFRAME_SEGMENT_PREFIX, track(), INSTANCE, NUMBER, "ts"),
            ResourceKind::Segment,
            true,
        ),
        (
            SegmentFile::legacy_name(SEGMENT_PREFIX, track(), NUMBER, "vtt"),
            ResourceKind::Segment,
            false,
        ),
        (
            PartFile::name(track(), INSTANCE, NUMBER, PartIndex::new(2), "m4s"),
            ResourceKind::Part,
            true,
        ),
        (
            PartFile::name(track(), INSTANCE, NUMBER, PartIndex::new(0), "vtt"),
            ResourceKind::Part,
            true,
        ),
    ];
    for (name, kind, instance_named) in rows {
        let file = ResourceFile::parse_any_container(&name)
            .unwrap_or_else(|| panic!("{name} is an origin resource"));
        assert_eq!(file.kind(), kind, "{name}");
        assert_eq!(file.instance_named(), instance_named, "{name}");
        assert_eq!(file.track_id(), track(), "{name}");
    }
}

#[test]
fn a_name_that_is_not_an_origin_resource_classifies_as_none() {
    for name in [
        "seg-bogus.m4s",
        "seg-1-2-3-4.m4s",
        "media.m3u8",
        "seg-1-2.mkv",
        "init-1-2.mp4",
    ] {
        assert_eq!(ResourceFile::parse_any_container(name), None, "{name}");
    }
}
