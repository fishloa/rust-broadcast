//! The QuickTime and Apple boxes of #4258 on real files: the TN2162 raw-video
//! entries and their extensions, `stps`, `chan`, `wave`'s terminator, the
//! `gmhd` text atom, `tcmi`, `chpl`, `vexu`, and (private Apple-authored file)
//! `alis` and `tapt`.
//!
//! The public files are own work (`fixtures/mp4/PROVENANCE.md`, section
//! `quicktime/`); the `MP4Box -diso` line quoted beside each case is the
//! independent oracle. Every file's `moov` re-serializes byte for byte.

use broadcast_core::{Parse, Serialize};
use isobmff::box_types::BOX_TYPE_SIZE;
use isobmff::init_segment::{DataEntry, MovieBox, SampleEntryVariant, StblChild, TrackBox};
use isobmff::quicktime::{
    ChannelBitmap, ChannelFlags, ChannelLabel, ChannelLayoutTag, HeroEye, UncompressedYCbCrFinding,
    UncompressedYCbCrFormat, VideoExtension,
};
use isobmff::reader::{Mode, Reader, ReaderConfig, Source, Step};
use isobmff::visual_ext::ColourType;

/// Offset of `mNumberChannelDescriptions` after a `chan` four-CC: version and
/// flags, the layout tag and the bitmap.
const CHAN_COUNT_OFFSET: usize = 12;
use broadcast_core::ParseWith;
use test_fixtures as fixtures;

/// The `moov` box bytes of a whole file.
fn moov_bytes(data: &[u8]) -> &[u8] {
    for item in isobmff::box_types::BoxIter::new(data) {
        let item = item.expect("top-level box");
        if &item.four_cc() == b"moov" {
            return item.bytes;
        }
    }
    panic!("no moov");
}

/// Parse the `moov` and check it writes back byte for byte.
fn movie(path: &str) -> MovieBox {
    let data = fixtures::read(path);
    let moov = moov_bytes(&data);
    let movie = MovieBox::parse_with(moov, &test_harness::isobmff_limits()).expect("moov parses");
    assert_eq!(
        movie.try_to_bytes().expect("moov serializes"),
        moov,
        "{path}: moov round trip"
    );
    movie
}

fn entries(track: &TrackBox) -> Vec<SampleEntryVariant> {
    let stbl = track
        .mdia
        .as_ref()
        .and_then(|m| m.minf.as_ref())
        .and_then(|m| m.stbl.as_ref())
        .expect("stbl");
    stbl.children
        .iter()
        .find_map(|child| match child {
            StblChild::Stsd(stsd) => Some(stsd.entries.clone()),
            _ => None,
        })
        .expect("stsd")
}

fn first_entry(path: &str) -> SampleEntryVariant {
    let movie = movie(path);
    entries(&movie.tracks[0]).remove(0)
}

fn damage(path: &str) -> Vec<broadcast_core::damage::Damage> {
    damage_of(&fixtures::read(path))
}

fn damage_of(data: &[u8]) -> Vec<broadcast_core::damage::Damage> {
    let config = ReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(data.len() as u64))
        .with_source(Source::Seekable)
        .with_mode(Mode::Permissive);
    let mut reader = Reader::new(config);
    let mut out = Vec::new();
    loop {
        match reader.step().expect("reader step") {
            Step::Need(range) => {
                let (offset, len) = (range.offset(), range.len());
                let start = usize::try_from(offset).expect("offset");
                let end = usize::try_from(offset + len).expect("end").min(data.len());
                reader.supply(offset, &data[start..end]).expect("supply");
            }
            Step::Damage(d) => out.push(d),
            Step::Done => break,
            _ => {}
        }
    }
    out
}

/// `MP4Box -diso` on each raw file: `Width="48" Height="16" Version="2"`,
/// `<FieldInfoBox ... count="1" order="0">`, `<ColourInformationBox ...
/// colour_type="nclc" colour_primaries="1" transfer_characteristics="1"
/// matrix_coefficients="1">`, `<PixelAspectRatioBox ... hSpacing="1"
/// vSpacing="1">`, `<CleanApertureBox ... cleanApertureWidthN="48"
/// cleanApertureHeightN="16" ...>`; `BitDepth="24"` (v408: 32).
#[test]
fn every_tn2162_raw_video_entry_reads_with_its_extensions() {
    for (file, format) in [
        (
            "mp4/quicktime/raw-2vuy.mov",
            UncompressedYCbCrFormat::TwoVuy,
        ),
        ("mp4/quicktime/raw-yuv2.mov", UncompressedYCbCrFormat::Yuv2),
        ("mp4/quicktime/raw-v308.mov", UncompressedYCbCrFormat::V308),
        ("mp4/quicktime/raw-v408.mov", UncompressedYCbCrFormat::V408),
        ("mp4/quicktime/raw-v410.mov", UncompressedYCbCrFormat::V410),
        ("mp4/quicktime/raw-v210.mov", UncompressedYCbCrFormat::V210),
    ] {
        let SampleEntryVariant::QuickTimeVideo(entry) = first_entry(file) else {
            panic!("{file}: not a QuickTime video entry");
        };
        assert_eq!(entry.uncompressed_ycbcr_format(), Some(format), "{file}");
        assert_eq!(entry.visual().width, 48, "{file}");
        assert_eq!(entry.visual().height, 16, "{file}");
        assert_eq!(entry.visual().depth, format.depth(), "{file}");
        let colr = entry.colr().expect("colr");
        assert_eq!(ColourType::from_fourcc(colr.colour_type), ColourType::Nclc);
        let nclc = colr.nclc.expect("nclc");
        assert_eq!(
            (
                nclc.primaries_index(),
                nclc.transfer_function_index(),
                nclc.matrix_index()
            ),
            (1, 1, 1),
            "{file}"
        );
        let fiel = entry.fiel().expect("fiel");
        assert_eq!(fiel.field_count(), 1, "{file}");
        let pasp = entry.pasp().expect("pasp");
        assert_eq!((pasp.h_spacing, pasp.v_spacing), (1, 1), "{file}");
        let clap = entry.clap().expect("clap");
        assert_eq!(
            (clap.clean_aperture_width_n, clap.clean_aperture_height_n),
            (48, 16),
            "{file}"
        );
        assert!(entry.extensions().all(|e| e.is_ok()), "{file}");
        assert!(entry.uncompressed_ycbcr_findings().is_empty(), "{file}");
        assert!(
            !damage(file)
                .iter()
                .any(|d| d.what() == "uncompressed-ycbcr-extension-missing"),
            "{file}"
        );
    }
}

/// `MP4Box -diso`: `<GamaInfoBox Size="12" Type="gama" ... gama="144179">`,
/// `<FieldInfoBox ... count="2" order="9">`, and no `colr`.
#[test]
fn a_yuv2_without_colr_is_a_finding_not_a_refusal() {
    let file = "mp4/quicktime/raw-yuv2-gama-tff.mov";
    let SampleEntryVariant::QuickTimeVideo(entry) = first_entry(file) else {
        panic!("not a QuickTime video entry");
    };
    assert_eq!(entry.gama().expect("gama").gamma(), 144_179);
    let fiel = entry.fiel().expect("fiel");
    assert_eq!((fiel.field_count(), fiel.field_order()), (2, 9));
    assert!(entry.colr().is_none());
    assert_eq!(
        entry.uncompressed_ycbcr_findings(),
        vec![UncompressedYCbCrFinding::MissingColr]
    );
    let reports = damage(file);
    let missing: Vec<_> = reports
        .iter()
        .filter(|d| d.what() == "uncompressed-ycbcr-extension-missing")
        .collect();
    assert_eq!(missing.len(), 1, "{reports:?}");
    assert_eq!(missing[0].fourcc(), Some(*b"yuv2"));
}

/// `v216` and `sgbt`: no installed tool writes them, so this entry is built
/// from TN2162 (constructed bytes) and must read back the same.
#[test]
fn a_constructed_v216_entry_needs_its_sgbt() {
    use isobmff::quicktime::{QuickTimeVideoEntry, SignificantBitsBox};
    let bare = QuickTimeVideoEntry::new(*b"v216").with_dimensions(48, 16);
    assert!(
        bare.uncompressed_ycbcr_findings()
            .contains(&UncompressedYCbCrFinding::MissingSgbt)
    );
    let with_sgbt = bare.with_child(
        VideoExtension::Sgbt(SignificantBitsBox::new(10))
            .to_child()
            .expect("sgbt child"),
    );
    let bytes = with_sgbt.try_to_bytes().expect("serializes");
    let back = QuickTimeVideoEntry::parse_box(&bytes).expect("parses");
    assert_eq!(back.sgbt().expect("sgbt").significant_bits(), 10);
    assert!(
        !back
            .uncompressed_ycbcr_findings()
            .contains(&UncompressedYCbCrFinding::MissingSgbt)
    );
    assert_eq!(back.try_to_bytes().expect("serializes"), bytes);
}

/// `MP4Box -diso`: `<PartialSyncSampleBox Size="28" Type="stps" ...
/// EntryCount="3">` with sample numbers 5, 8, 11; `<ChannelLayoutInfoBox
/// Size="24" Type="chan" ... layout="6553601" bitmap="0">`; the `text` track's
/// `gmhd` holds `<GenericMediaHeaderInformationBox ... graphicsMode="64"
/// opcolorRed="32768" ...>` and a 44-byte `text`
/// (`data="0x00010000...40000000"`); the `tmcd` track's `tcmi` has
/// `textSize="12" ... font="Lucida Grande"`.
#[test]
fn stps_chan_and_the_gmhd_atoms_read_from_an_ffmpeg_movie() {
    let movie = movie("mp4/quicktime/qt-mpeg2-stps-text-tmcd.mov");
    let video = &movie.tracks[0];
    let stbl = video
        .mdia
        .as_ref()
        .and_then(|m| m.minf.as_ref())
        .and_then(|m| m.stbl.as_ref())
        .expect("stbl");
    let stps = stbl
        .children
        .iter()
        .find_map(|child| match child {
            StblChild::Stps(b) => Some(b),
            _ => None,
        })
        .expect("stps typed");
    assert_eq!(stps.entries(), &[5, 8, 11]);

    let sound = entries(&movie.tracks[1]).remove(0);
    let chan = sound.quicktime_channel_layout().expect("chan");
    assert_eq!(chan.channel_layout_tag().value(), 6_553_601);
    assert_eq!(chan.channel_layout_tag(), ChannelLayoutTag::Mono);
    assert_eq!((chan.layout_family(), chan.tag_channel_count()), (100, 1));
    assert_eq!(chan.channel_bitmap().bits(), 0);
    assert_eq!(chan.declared_description_count(), 0);

    let mut saw_text = false;
    let mut saw_tcmi = false;
    for track in &movie.tracks[2..] {
        let gmhd = track
            .mdia
            .as_ref()
            .and_then(|m| m.minf.as_ref())
            .and_then(|m| m.gmhd.as_ref())
            .expect("gmhd");
        let gmin = gmhd.gmin.as_ref().expect("gmin");
        assert_eq!(gmin.graphics_mode, 64);
        assert_eq!(gmin.opcolor, [32768, 32768, 32768]);
        if let Some(text) = gmhd.text_media_information() {
            let text = text.expect("text matrix");
            assert_eq!(
                text.matrix(),
                &[0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000]
            );
            saw_text = true;
        }
        if let Some(tcmi) = &gmhd.timecode {
            assert_eq!(tcmi.text_size, 12);
            assert_eq!(tcmi.font_name, b"Lucida Grande".to_vec());
            saw_tcmi = true;
        }
    }
    assert!(saw_text && saw_tcmi);
}

/// `MP4Box -diso`: `<OriginalFormatBox Size="12" Type="frma" ...
/// data_format="mp4a">` inside `<DecompressionParamBox Size="94"
/// Type="wave">`, then `<ChannelLayoutInfoBox Size="24" Type="chan" ...
/// layout="65536" bitmap="63">`.
#[test]
fn an_aac_wave_has_its_terminator_and_chan() {
    let entry = first_entry("mp4/quicktime/qt-aac51-wave-chan.mov");
    let SampleEntryVariant::Mp4a(mp4a) = &entry else {
        panic!("not mp4a: {entry:?}");
    };
    let wave = mp4a.wave().expect("wave");
    assert_eq!(wave.format, *b"mp4a");
    assert!(wave.esds.is_some());
    assert!(wave.has_terminator());
    let chan = entry.quicktime_channel_layout().expect("chan");
    assert_eq!(chan.channel_layout_tag().value(), 65_536);
    assert_eq!(
        chan.channel_layout_tag(),
        ChannelLayoutTag::UseChannelBitmap
    );
    assert_eq!(chan.channel_bitmap().bits(), 63);
    assert!(
        chan.channel_bitmap()
            .contains(ChannelBitmap::LEFT.union(ChannelBitmap::RIGHT))
    );
    assert_eq!(chan.declared_description_count(), 0);
}

/// `MP4Box -diso`: `<ChannelLayoutInfoBox Size="104" Type="chan" ... layout="0"
/// bitmap="0">` holding four `<AudioChannelDescription label="1" ...>`, labels
/// 1, 10, 6 and 16, each `flags="00000000" coordinates="0.000000 0.000000
/// 0.000000"`.
#[test]
fn an_ffmpeg_chan_with_descriptions_reads_every_label() {
    let entry = first_entry("mp4/quicktime/qt-pcm-chan-descriptions.mov");
    let chan = entry.quicktime_channel_layout().expect("chan");
    assert_eq!(
        chan.channel_layout_tag(),
        ChannelLayoutTag::UseChannelDescriptions
    );
    assert_eq!(chan.channel_bitmap().bits(), 0);
    assert_eq!(chan.declared_description_count(), 4);
    assert!(!chan.descriptions_truncated());
    let labels: Vec<ChannelLabel> = chan.descriptions().iter().map(|d| d.label()).collect();
    assert_eq!(
        labels,
        [
            ChannelLabel::Left,
            ChannelLabel::LeftSurroundDirect,
            ChannelLabel::RightSurround,
            ChannelLabel::TopBackLeft
        ]
    );
    for description in chan.descriptions() {
        assert_eq!(description.flags(), ChannelFlags::ALL_OFF);
        assert_eq!(description.coordinates(), [0.0; 3]);
    }
}

/// The descriptions fixture with its count raised to nine: the atom holds four.
#[test]
fn a_chan_count_past_its_descriptions_is_reported_and_kept() {
    let mut data = fixtures::read("mp4/quicktime/qt-pcm-chan-descriptions.mov");
    let chan = data
        .windows(BOX_TYPE_SIZE)
        .position(|window| window == b"chan")
        .expect("chan");
    let count_at = chan + BOX_TYPE_SIZE + CHAN_COUNT_OFFSET;
    assert_eq!(data[count_at..count_at + 4], 4u32.to_be_bytes());
    data[count_at..count_at + 4].copy_from_slice(&9u32.to_be_bytes());
    let reports: Vec<_> = damage_of(&data)
        .into_iter()
        .filter(|report| report.what() == "channel-layout-truncated")
        .collect();
    assert_eq!(reports.len(), 1, "{reports:?}");
    let moov = MovieBox::parse_with(moov_bytes(&data), &test_harness::isobmff_limits())
        .expect("moov parses");
    let entry = entries(&moov.tracks[0]).remove(0);
    let atom = entry.quicktime_channel_layout().expect("chan");
    assert_eq!(atom.declared_description_count(), 9);
    assert_eq!(atom.descriptions().len(), 4);
    assert!(atom.descriptions_truncated());
}

/// `MP4Box -diso`: `<VexuBox Size="29" Type="vexu">` holding `<EyesBox
/// Size="21">` and `<StriBox ... eye_views_reversed="0"
/// has_additional_views="0" has_right_eye_view="1" has_left_eye_view="1">`.
#[test]
fn an_ffmpeg_stereo_hevc_entry_carries_vexu() {
    let entry = first_entry("mp4/quicktime/hevc-vexu-stereo.mov");
    assert!(matches!(entry, SampleEntryVariant::Hevc1(_)));
    let vexu = entry
        .video_extended_usage()
        .expect("vexu present")
        .expect("vexu parses");
    let eyes = vexu.stereo_view().expect("eyes");
    let stri = eyes.information().expect("stri");
    assert!(stri.has_left_eye_view() && stri.has_right_eye_view());
    assert!(!stri.has_additional_views() && !stri.eye_views_reversed());
    assert!(eyes.hero().is_none());
    assert!(vexu.required().is_none());
    assert_eq!(HeroEye::from_u8(1), HeroEye::Left);
    let child = entry
        .visual_extension_boxes()
        .expect("children")
        .iter()
        .find(|c| c.box_type == *b"vexu")
        .expect("vexu child");
    assert_eq!(vexu.try_to_bytes().expect("vexu serializes"), child.data);
}

/// `MP4Box -diso`: `<ChapterListBox Size="52" Type="chpl" Version="1">` with
/// `<Chapter name="One" startTime="00:00:00.000">` and `<Chapter
/// name="Second chapter" startTime="00:00:00.700">`.
#[test]
fn an_mp4box_chpl_reads_two_chapters() {
    let data = fixtures::read("mp4/quicktime/mp4box-chpl.mp4");
    let moov = moov_bytes(&data);
    let movie = MovieBox::parse_with(moov, &test_harness::isobmff_limits()).expect("moov parses");
    assert_eq!(movie.try_to_bytes().expect("serializes"), moov);
    let udta = isobmff::box_types::BoxIter::new(&moov[8..])
        .filter_map(Result::ok)
        .find(|b| &b.four_cc() == b"udta")
        .expect("udta");
    let chpl = isobmff::box_types::BoxIter::new(udta.body)
        .filter_map(Result::ok)
        .find(|b| &b.four_cc() == b"chpl")
        .expect("chpl");
    let list = isobmff::metadata::Chpl::parse(chpl.bytes).expect("chpl parses");
    assert_eq!(list.version, 1);
    assert_eq!(list.chapters.len(), 2);
    assert_eq!(list.chapters[0].start_100ns, 0);
    assert_eq!(list.chapters[0].title, "One");
    assert_eq!(list.chapters[1].start_100ns, 7_000_000);
    assert_eq!(list.chapters[1].title, "Second chapter");
    assert_eq!(list.try_to_bytes().expect("serializes"), chpl.bytes);
}

/// Private Apple-authored movie (not redistributable): `MP4Box -diso` reports
/// four `<AliasDataEntryBox Size="12" Type="alis" Version="0" Flags="1">` and
/// `<TrackCleanApertureDimensionsBox ... width="1308" height="980">`,
/// `<TrackProductionApertureDimensionsBox ... width="1440" height="1080">`,
/// `<TrackEncodedPixelsDimensionsBox ... width="1440" height="1080">`.
#[test]
fn an_apple_movie_has_self_reference_alis_and_tapt() {
    let Some(path) = fixtures::require("mp4/quicktime/iphone-x-live-photo.mov", "quicktime") else {
        return;
    };
    let data = std::fs::read(&path).expect("fixture bytes");
    let moov = moov_bytes(&data);
    let movie = MovieBox::parse_with(moov, &test_harness::isobmff_limits()).expect("moov parses");
    assert_eq!(movie.try_to_bytes().expect("serializes"), moov);
    let mut aliases = 0;
    for track in &movie.tracks {
        let Some(dref) = track
            .mdia
            .as_ref()
            .and_then(|m| m.minf.as_ref())
            .and_then(|m| m.dinf.as_ref())
            .and_then(|d| d.dref.as_ref())
        else {
            continue;
        };
        for entry in &dref.entries {
            if let DataEntry::Alias(alis) = entry {
                assert_eq!((alis.version(), alis.flags()), (0, 1));
                aliases += 1;
            }
        }
    }
    assert!(aliases >= 1, "no typed alis");
    let tapt = movie
        .tracks
        .iter()
        .find_map(|t| {
            t.opaque
                .iter()
                .find(|b| b.box_type == *b"tapt")
                .map(|b| isobmff::quicktime::TrackApertureModeDimensionsBox::parse_body(&b.data))
        })
        .expect("tapt")
        .expect("tapt parses");
    assert_eq!((tapt.clef.width >> 16, tapt.clef.height >> 16), (1308, 980));
    assert_eq!(
        (tapt.prof.width >> 16, tapt.prof.height >> 16),
        (1440, 1080)
    );
    assert_eq!(
        (tapt.enof.width >> 16, tapt.enof.height >> 16),
        (1440, 1080)
    );
}

/// An iPhone Spatial-mode movie (MV-HEVC `hvc1` + `lhvC`): `vexu{eyes{stri,
/// cams{blin}, cmfy{dadj}}, proj{prji}}` and `hfov`, all typed.
#[test]
fn an_iphone_spatial_video_entry_types_every_apple_stereo_box() {
    use isobmff::quicktime::{
        ProjectionChild, ProjectionKind, StereoCameraSystemChild, StereoComfortChild,
        StereoViewChild, VideoExtendedUsageChild,
    };
    let Some(path) = fixtures::require("mp4/quicktime/iphone-spatial-video.mov", "quicktime")
    else {
        return;
    };
    let data = std::fs::read(&path).expect("fixture bytes");
    let movie = MovieBox::parse_with(moov_bytes(&data), &test_harness::isobmff_limits())
        .expect("moov parses");
    let entry = movie
        .tracks
        .iter()
        .flat_map(entries)
        .find(|entry| entry.video_extended_usage().is_some())
        .expect("a spatial entry");
    let vexu = entry.video_extended_usage().unwrap().expect("vexu parses");
    let eyes = vexu.stereo_view().expect("eyes");
    let stri = eyes.information().expect("stri");
    assert!(stri.has_left_eye_view() && stri.has_right_eye_view());
    assert!(!stri.has_additional_views() && !stri.eye_views_reversed());
    assert_eq!(stri.reserved(), 0);
    assert_eq!(eyes.baseline().expect("blin").baseline_value(), 19_240);
    let dadj = eyes
        .comfort()
        .and_then(|cmfy| cmfy.disparity_adjustment())
        .expect("dadj");
    assert_eq!(dadj.disparity_adjustment(), 200);
    assert!(dadj.in_range());
    let proj = vexu.projection().expect("proj");
    assert_eq!(
        proj.information().expect("prji").projection_kind(),
        ProjectionKind::Rectilinear
    );
    let hfov = entry
        .horizontal_field_of_view()
        .expect("hfov")
        .expect("hfov parses");
    assert_eq!(hfov.field_of_view(), 63_400);

    assert!(
        vexu.children()
            .iter()
            .all(|c| !matches!(c, VideoExtendedUsageChild::Other(_)))
    );
    assert!(
        eyes.children()
            .iter()
            .all(|c| !matches!(c, StereoViewChild::Other(_)))
    );
    assert!(
        eyes.camera_system()
            .unwrap()
            .children()
            .iter()
            .all(|c| !matches!(c, StereoCameraSystemChild::Other(_)))
    );
    assert!(
        eyes.comfort()
            .unwrap()
            .children()
            .iter()
            .all(|c| !matches!(c, StereoComfortChild::Other(_)))
    );
    assert!(
        proj.children()
            .iter()
            .all(|c| !matches!(c, ProjectionChild::Other(_)))
    );

    let boxed = |fourcc: &[u8; 4], body: &[u8]| {
        let mut out = u32::try_from(8 + body.len())
            .unwrap()
            .to_be_bytes()
            .to_vec();
        out.extend_from_slice(fourcc);
        out.extend_from_slice(body);
        out
    };
    let contains = |needle: &[u8]| data.windows(needle.len()).any(|w| w == needle);
    let children = entry.visual_extension_boxes().expect("children");
    for fourcc in [b"vexu", b"hfov"] {
        let child = children.iter().find(|c| c.box_type == *fourcc).unwrap();
        assert!(contains(&boxed(fourcc, &child.data)));
    }
    assert_eq!(vexu.try_to_bytes().unwrap(), {
        children
            .iter()
            .find(|c| c.box_type == *b"vexu")
            .unwrap()
            .data
            .clone()
    });
    assert_eq!(
        hfov.try_to_bytes().unwrap(),
        children
            .iter()
            .find(|c| c.box_type == *b"hfov")
            .unwrap()
            .data
    );
    let parts: [(&[u8; 4], Vec<u8>); 7] = [
        (b"eyes", eyes.try_to_bytes().unwrap()),
        (b"stri", stri.try_to_bytes().unwrap()),
        (
            b"cams",
            eyes.camera_system().unwrap().try_to_bytes().unwrap(),
        ),
        (b"blin", eyes.baseline().unwrap().try_to_bytes().unwrap()),
        (b"cmfy", eyes.comfort().unwrap().try_to_bytes().unwrap()),
        (b"dadj", dadj.try_to_bytes().unwrap()),
        (b"proj", proj.try_to_bytes().unwrap()),
    ];
    for (fourcc, body) in &parts {
        assert!(
            contains(&boxed(fourcc, body)),
            "{fourcc:?} differs from the file"
        );
    }
    let prji = proj.information().unwrap().try_to_bytes().unwrap();
    assert!(contains(&boxed(b"prji", &prji)));
    let whole = entry.try_to_bytes().expect("entry serializes");
    assert!(contains(&whole), "sample entry differs from the file");
}
