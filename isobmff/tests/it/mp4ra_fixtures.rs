//! The registered codes that were newly typed from a held specification, on
//! real files, with the independent tool's dump line beside each assertion.
//!
//! `MP4Box -diso` output quoted in each test is the oracle: the values the crate
//! asserts are the ones GPAC reports, and every parse is re-serialized
//! byte-for-byte.

use broadcast_core::{Parse, Serialize};
use isobmff::alac::{AlacChild, AlacCookieCarriage, AlacSampleEntry};
use isobmff::box_types::{BOX_TYPE_SIZE, BoxIter};
use isobmff::init_segment::{HandlerBox, MediaInformationBox, MediaInformationHeader};
use isobmff::init_segment::{SampleEntryVariant, sample_entry_variant};
use isobmff::registered::{Brand, HandlerType, SampleGroupType, TrackReferenceType};
use test_fixtures as fixtures;

const SAMPLE_ENTRY_FIXED: usize = 8;
const VISUAL_FIXED: usize = 78;
const AUDIO_FIXED: usize = 28;
const HINT_FIXED: usize = 16;

fn visual(code: &[u8]) -> bool {
    matches!(
        code,
        b"avc1"
            | b"avc2"
            | b"avc3"
            | b"avc4"
            | b"hvc1"
            | b"hev1"
            | b"dvh1"
            | b"dvhe"
            | b"vvc1"
            | b"vvi1"
            | b"mp4v"
            | b"av01"
            | b"vp09"
            | b"encv"
    )
}

fn audio(code: &[u8]) -> bool {
    matches!(
        code,
        b"mp4a"
            | b"enca"
            | b"ac-3"
            | b"ec-3"
            | b"ac-4"
            | b"Opus"
            | b"fLaC"
            | b"mha1"
            | b"mha2"
            | b"mhm1"
            | b"mhm2"
            | b"dtsc"
            | b"dtsh"
            | b"dtsl"
            | b"dtse"
            | b"lpcm"
            | b"in24"
            | b"in32"
            | b"sowt"
            | b"twos"
            | b"raw "
            | b"fl32"
            | b"fl64"
            | b"ima4"
            | b"ulaw"
            | b"alaw"
            | b"NONE"
    )
}

fn hint(code: &[u8]) -> bool {
    matches!(
        code,
        b"rtp "
            | b"srtp"
            | b"rrtp"
            | b"rsrp"
            | b"rtcp"
            | b"stcp"
            | b"prtp"
            | b"rm2t"
            | b"sm2t"
            | b"pm2t"
            | b"fdp "
    )
}

fn find_entries(data: &[u8], code: &[u8; BOX_TYPE_SIZE], out: &mut Vec<Vec<u8>>) {
    for item in BoxIter::clamped(data) {
        let Ok(item) = item else { break };
        let entry = item.four_cc();
        if entry == *code {
            out.push(item.bytes.to_vec());
        }
        let fixed = if visual(&entry) {
            VISUAL_FIXED
        } else if audio(&entry) {
            AUDIO_FIXED
        } else if hint(&entry) {
            HINT_FIXED
        } else {
            SAMPLE_ENTRY_FIXED
        };
        if let Some(rest) = item.body.get(fixed..) {
            find(rest, code, out);
        }
    }
}

pub fn find(data: &[u8], code: &[u8; BOX_TYPE_SIZE], out: &mut Vec<Vec<u8>>) {
    for item in BoxIter::new(data) {
        let Ok(item) = item else { break };
        let fourcc = item.four_cc();
        if fourcc == *code {
            out.push(item.bytes.to_vec());
        }
        match &fourcc {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" | b"dinf" | b"edts" | b"mvex"
            | b"moof" | b"traf" | b"mfra" | b"udta" | b"iprp" | b"ipco" | b"grpl" | b"strk"
            | b"sinf" | b"schi" | b"hnti" | b"hinf" | b"wave" | b"gmhd" | b"tapt" | b"tref"
            | b"trgr" | b"ipro" | b"mdri" => find(item.body, code, out),
            b"meta" => find(item.body.get(4..).unwrap_or_default(), code, out),
            b"stsd" => find_entries(item.body.get(8..).unwrap_or_default(), code, out),
            _ => {}
        }
    }
}

pub fn one(path: &str, code: &[u8; BOX_TYPE_SIZE]) -> Vec<u8> {
    let data = fixtures::read(path);
    let mut found = Vec::new();
    find(&data, code, &mut found);
    found.remove(0)
}

#[test]
fn sthd_and_the_subt_route_from_a_real_subtitle_file() {
    // MP4Box -diso fixtures/mp4/stpp.mp4:
    //   <FileTypeBox ... MajorBrand="isom" MinorVersion="512">
    //   <HandlerBox ... hdlrType="subt" Name="SubtitleHandler" ...>
    //   <MPEGMediaHeaderBox Size="12" Type="sthd" Version="0" Flags="0" ...>
    let ftyp = one("mp4/stpp.mp4", b"ftyp");
    let file_type = isobmff::segments::FileTypeBox::parse_box(&ftyp).expect("ftyp");
    assert_eq!(file_type.major_brand_type(), Brand::Isom);
    assert_eq!(file_type.minor_version, 512);

    let hdlr = one("mp4/stpp.mp4", b"hdlr");
    let handler = HandlerBox::parse(&hdlr).expect("hdlr");
    assert_eq!(handler.handler(), HandlerType::Subt);

    let sthd = one("mp4/stpp.mp4", b"sthd");
    let parsed = isobmff::init_segment::SubtitleMediaHeaderBox::parse(&sthd).expect("sthd");
    assert_eq!(parsed.version(), 0);
    assert_eq!(parsed.flags(), 0);
    assert_eq!(parsed.serialized_len(), sthd.len());
    assert_eq!(parsed.try_to_bytes().expect("sthd bytes"), sthd);

    let minf = one("mp4/stpp.mp4", b"minf");
    let media = MediaInformationBox::parse(&minf).expect("minf");
    assert!(matches!(
        media.media_header(),
        Some(MediaInformationHeader::Subtitle(_))
    ));
}

#[test]
fn wide_on_a_real_quicktime_file() {
    // MP4Box -diso fixtures/audio/srat/qt-alac-v1.mov:
    //   <FileTypeBox ... MajorBrand="qt  " ...>
    //   <WideBox Size="8" Type="wide" Specification="apple" Container="*" >
    //   <HandlerBox ... hdlrType="soun" ...>
    let ftyp = one("audio/srat/qt-alac-v1.mov", b"ftyp");
    let file_type = isobmff::segments::FileTypeBox::parse_box(&ftyp).expect("ftyp");
    assert_eq!(file_type.major_brand_type(), Brand::Qt);

    let hdlr = one("audio/srat/qt-alac-v1.mov", b"hdlr");
    let handler = HandlerBox::parse(&hdlr).expect("hdlr");
    assert_eq!(handler.handler(), HandlerType::Soun);

    let wide = one("audio/srat/qt-alac-v1.mov", b"wide");
    assert_eq!(wide.len(), 8);
    let parsed = isobmff::segments::WideAtom::parse(&wide).expect("wide");
    assert!(parsed.trailing().is_empty());
    assert_eq!(parsed.try_to_bytes().expect("wide bytes"), wide);
}

#[test]
fn roll_group_and_hint_reference_from_real_files() {
    // MP4Box -diso fixtures/dash/multiperiod-restart/p1_dash_track2_1.m4s:
    //   <SampleGroupBox ... Type="sbgp" ... grouping_type="roll">
    //   <SampleGroupBoxEntry sample_count="87" group_description_index="1"/>
    let sbgp = one("dash/multiperiod-restart/p1_dash_track2_1.m4s", b"sbgp");
    let group = isobmff::sample_groups::SampleToGroupBox::parse(&sbgp).expect("sbgp");
    assert_eq!(group.group_type(), SampleGroupType::Roll);
    assert_eq!(group.entries.len(), 1);
    assert_eq!(group.entries[0].sample_count, 87);
    assert_eq!(group.entries[0].group_description_index, 1);
    assert_eq!(group.try_to_bytes().expect("sbgp bytes"), sbgp);

    // MP4Box -diso fixtures/mp4/boxes/hint-hmhd.mp4:
    //   <TrackReferenceTypeBox Size="12" Type="hint" ...>
    //   <TrackReferenceEntry TrackID="1"/> ... and TrackID="2"
    let tref = one("mp4/boxes/hint-hmhd.mp4", b"tref");
    let parsed = isobmff::track_reference::TrackReferenceBox::parse_body(&tref[8..]).expect("tref");
    assert_eq!(parsed.references.len(), 1);
    assert_eq!(parsed.references[0].reference(), TrackReferenceType::Hint);
    assert_eq!(
        parsed.references[0].track_ids,
        vec![broadcast_core::ids::TrackId::new(1)]
    );
}

#[test]
fn c608_on_the_private_cea608_track() {
    // MP4Box -diso private/fixtures/candidates/shaka/cea608-track-init.mp4:
    //   <ClosedCaption Size="16" Type="c608" Specification="apple" Container="stsd" >
    let Some(path) = fixtures::private("candidates/shaka/cea608-track-init.mp4") else {
        eprintln!("SKIP c608: private checkout absent");
        return;
    };
    let data = std::fs::read(&path).expect("private c608 fixture");
    let mut found = Vec::new();
    find(&data, b"c608", &mut found);
    assert!(!found.is_empty(), "the fixture carries a c608 entry");
    for bytes in found {
        let entry = isobmff::subtitle_entries::ClosedCaptionSampleEntry::parse_box(&bytes)
            .expect("c608 entry");
        assert_eq!(entry.serialized_len(), bytes.len());
        assert_eq!(entry.try_to_bytes().expect("c608 bytes"), bytes);
    }
}

/// The `alac` sample entries of a file's `stsd` boxes, box header included.
fn alac_entries(data: &[u8]) -> Vec<Vec<u8>> {
    let mut found = Vec::new();
    alac_entries_in(data, &mut found);
    found
}

fn alac_entries_in(data: &[u8], out: &mut Vec<Vec<u8>>) {
    for item in BoxIter::new(data) {
        let Ok(item) = item else { break };
        match &item.four_cc() {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => alac_entries_in(item.body, out),
            b"stsd" => {
                for entry in BoxIter::new(&item.body[8..]) {
                    let Ok(entry) = entry else { break };
                    if entry.four_cc() == *b"alac" {
                        out.push(entry.bytes.to_vec());
                    }
                }
            }
            _ => {}
        }
    }
}

/// One real `alac` entry: where it lives, and the cookie fields the
/// independent dump reports for it.
struct AlacCase {
    path: &'static str,
    carriage: AlacCookieCarriage,
    channelcount: u16,
    samplesize: u16,
    frame_length: u32,
    bit_depth: u8,
    num_channels: u8,
    max_run: u16,
    max_frame_bytes: u32,
    avg_bit_rate: u32,
    sample_rate: u32,
}

const ALAC_CASES: &[AlacCase] = &[
    // MP4Box -diso fixtures/mp4/alac/afconvert-alac.m4a:
    //   <AudioSampleDescriptionBox ... Type="alac" ... ChannelCount="2" BitsPerSample="16" Samplerate="44100">
    //   <ALACConfigurationBox Size="36" Type="alac" ... version="0" frameLength="4096"
    //    compatibleVersion="0" bitDepth="16" pb="40" mb="10" kb="14" numChannels="2"
    //    maxRun="255" maxFrameBytes="576" avgBitRate="49612" sampleRate="44100">
    AlacCase {
        path: "mp4/alac/afconvert-alac.m4a",
        carriage: AlacCookieCarriage::Entry,
        channelcount: 2,
        samplesize: 16,
        frame_length: 4096,
        bit_depth: 16,
        num_channels: 2,
        max_run: 255,
        max_frame_bytes: 576,
        avg_bit_rate: 49_612,
        sample_rate: 44_100,
    },
    // MP4Box -diso fixtures/mp4/alac/ffmpeg-alac.m4a:
    //   <ALACConfigurationBox Size="36" Type="alac" ... version="0" frameLength="4096"
    //    compatibleVersion="0" bitDepth="16" pb="40" mb="10" kb="14" numChannels="2"
    //    maxRun="0" maxFrameBytes="16388" avgBitRate="1536000" sampleRate="48000">
    AlacCase {
        path: "mp4/alac/ffmpeg-alac.m4a",
        carriage: AlacCookieCarriage::Entry,
        channelcount: 2,
        samplesize: 16,
        frame_length: 4096,
        bit_depth: 16,
        num_channels: 2,
        max_run: 0,
        max_frame_bytes: 16_388,
        avg_bit_rate: 1_536_000,
        sample_rate: 48_000,
    },
    // ffprobe -show_streams -show_data fixtures/mp4/alac/quicktime-wave-alac.mov:
    //   codec_name=alac sample_rate=44100 channels=1 bits_per_raw_sample=16
    //   extradata: 0000 0024 616c 6163 0000 0000 0000 1000 0010 280a 0e01 0000
    //              0000 2004 000a c440 0000 ac44
    //   (the `alac` box ffmpeg lifts out of `wave`: frameLength 0x1000, bitDepth
    //   0x10, pb 0x28, mb 0x0a, kb 0x0e, numChannels 1, maxRun 0, maxFrameBytes
    //   0x2004, avgBitRate 0x0ac440, sampleRate 0xac44)
    AlacCase {
        path: "mp4/alac/quicktime-wave-alac.mov",
        carriage: AlacCookieCarriage::Wave,
        channelcount: 1,
        samplesize: 16,
        frame_length: 4096,
        bit_depth: 16,
        num_channels: 1,
        max_run: 0,
        max_frame_bytes: 8196,
        avg_bit_rate: 705_600,
        sample_rate: 44_100,
    },
    // ffprobe -show_streams -show_data fixtures/audio/srat/qt-alac-v1.mov:
    //   codec_name=alac sample_rate=44100 channels=1 bits_per_raw_sample=16
    //   extradata: 0000 0024 616c 6163 0000 0000 0000 1000 0010 280a 0e01 0000
    //              0000 2004 000a c440 0000 ac44
    AlacCase {
        path: "audio/srat/qt-alac-v1.mov",
        carriage: AlacCookieCarriage::Wave,
        channelcount: 1,
        samplesize: 16,
        frame_length: 4096,
        bit_depth: 16,
        num_channels: 1,
        max_run: 0,
        max_frame_bytes: 8196,
        avg_bit_rate: 705_600,
        sample_rate: 44_100,
    },
];

#[test]
fn apple_lossless_entries_decode_and_round_trip_from_every_real_file() {
    let mut checked = 0usize;
    for case in ALAC_CASES {
        let data = fixtures::read(case.path);
        let entries = alac_entries(&data);
        assert_eq!(entries.len(), 1, "{}", case.path);
        let bytes = &entries[0];
        let entry =
            AlacSampleEntry::parse(bytes).unwrap_or_else(|e| panic!("{}: {e:?}", case.path));
        assert_eq!(entry.serialized_len(), bytes.len(), "{}", case.path);
        assert_eq!(
            &entry.try_to_bytes().expect("alac bytes"),
            bytes,
            "{}",
            case.path
        );
        assert_eq!(entry.carriage(), Some(case.carriage), "{}", case.path);
        assert_eq!(entry.channelcount(), case.channelcount, "{}", case.path);
        assert_eq!(entry.samplesize(), case.samplesize, "{}", case.path);
        assert!(entry.trailing().is_empty(), "{}", case.path);
        let config = entry
            .config()
            .unwrap_or_else(|| panic!("{}: cookie", case.path));
        assert_eq!(config.frame_length(), case.frame_length, "{}", case.path);
        assert_eq!(config.compatible_version(), 0, "{}", case.path);
        assert_eq!(config.bit_depth(), case.bit_depth, "{}", case.path);
        assert_eq!(config.pb(), 40, "{}", case.path);
        assert_eq!(config.mb(), 10, "{}", case.path);
        assert_eq!(config.kb(), 14, "{}", case.path);
        assert_eq!(config.num_channels(), case.num_channels, "{}", case.path);
        assert_eq!(config.max_run(), case.max_run, "{}", case.path);
        assert_eq!(
            config.max_frame_bytes(),
            case.max_frame_bytes,
            "{}",
            case.path
        );
        assert_eq!(config.avg_bit_rate(), case.avg_bit_rate, "{}", case.path);
        assert_eq!(config.sample_rate(), case.sample_rate, "{}", case.path);
        assert_eq!(config.channel_layout(), None, "{}", case.path);
        let specific = entry.specific_box().expect("cookie box");
        assert_eq!(specific.version(), 0, "{}", case.path);
        assert!(specific.trailing().is_empty(), "{}", case.path);
        let variant = sample_entry_variant(bytes).expect("router");
        assert!(
            matches!(&variant, SampleEntryVariant::Alac(routed) if **routed == entry),
            "{}",
            case.path
        );
        checked += 1;
    }
    assert!(checked >= 2, "only {checked} ALAC fixtures read");
}

#[test]
fn a_synthetic_version_2_alac_entry_round_trips() {
    // `qt-alac-v2-synthetic.mov` relabels the version 1 entry of
    // `qt-alac-v1.mov` as version 2 without the version 2 fields, so its
    // children are not where a version 2 description puts them; the entry
    // must still come back byte for byte.
    let data = fixtures::read("audio/srat/qt-alac-v2-synthetic.mov");
    let entries = alac_entries(&data);
    assert_eq!(entries.len(), 1);
    let entry = AlacSampleEntry::parse(&entries[0]).expect("entry");
    assert_eq!(entry.entry_version(), 2);
    assert_eq!(entry.try_to_bytes().expect("alac bytes"), entries[0]);
}

#[test]
fn the_quicktime_wave_keeps_frma_cookie_and_terminator_in_order() {
    // MP4Box -diso fixtures/audio/srat/qt-alac-v1.mov, the entry's raw data:
    //   ...00000040 77617665 0000000C 66726D61 616C6163 00000024 616C6163 ...
    //   00000008 00000000 00000018 6368616E 00000000 00640001 ...
    let data = fixtures::read("audio/srat/qt-alac-v1.mov");
    let entry = AlacSampleEntry::parse(&alac_entries(&data)[0]).expect("entry");
    assert!(entry.quicktime().is_some());
    let [AlacChild::Wave(wave), AlacChild::Other(chan)] = entry.children() else {
        panic!("children: {:?}", entry.children());
    };
    assert_eq!(&chan.box_type, b"chan");
    assert_eq!(chan.data.len(), 16);
    let [
        AlacChild::Other(frma),
        AlacChild::Specific(_),
        AlacChild::Other(terminator),
    ] = wave.children()
    else {
        panic!("wave children: {:?}", wave.children());
    };
    assert_eq!(&frma.box_type, b"frma");
    assert_eq!(frma.data, b"alac");
    assert_eq!(terminator.box_type, [0u8; 4]);
    assert!(terminator.data.is_empty());
    assert!(wave.trailing().is_empty());
}

#[test]
fn the_reader_types_alac_entries() {
    use isobmff::reader::{Reader, ReaderConfig, Step};
    for case in ALAC_CASES {
        let data = fixtures::read(case.path);
        let mut reader = Reader::new(ReaderConfig::new(test_harness::isobmff_limits()));
        let mut typed = None;
        loop {
            match reader.step().expect("step") {
                Step::Need(range) => {
                    let (offset, len) = (range.offset(), range.len());
                    let start = usize::try_from(offset).expect("offset");
                    let end = usize::try_from(offset + len).expect("end").min(data.len());
                    reader.supply(offset, &data[start..end]).expect("supply");
                }
                Step::Tracks(tracks) => {
                    let entry = tracks
                        .iter()
                        .flat_map(|track| &track.entries)
                        .find(|entry| &entry.fourcc == b"alac")
                        .expect("alac entry");
                    assert_eq!(entry.error, None, "{}", case.path);
                    typed = entry.typed.clone();
                }
                Step::Done => break,
                _ => {}
            }
        }
        let Some(SampleEntryVariant::Alac(entry)) = typed else {
            panic!("{}: not typed as alac: {typed:?}", case.path);
        };
        assert_eq!(
            entry.config().map(|config| config.sample_rate()),
            Some(case.sample_rate),
            "{}",
            case.path
        );
    }
}

/// One `stsd` entry of a file, box header included.
fn entry_of(path: &str, code: &[u8; BOX_TYPE_SIZE]) -> Vec<u8> {
    let data = fixtures::read(path);
    let mut found = Vec::new();
    find(&data, code, &mut found);
    assert_eq!(found.len(), 1, "{path}: one {code:?} entry");
    found.remove(0)
}

#[test]
fn mpeg4_visual_entry_and_esds_from_an_ffmpeg_file() {
    // MP4Box -diso fixtures/mp4/mpeg4/mpeg4-visual.mp4:
    //   <MPEGVisualSampleDescriptionBox Size="218" Type="mp4v" ... DataReferenceIndex="1"
    //     Width="128" Height="96" XDPI="72" YDPI="72" BitDepth="24">
    //   <MPEG4ESDescriptorBox Size="96" Type="esds" Version="0" Flags="0" ...>
    //   <ES_Descriptor ES_ID="es1" binaryID="1">
    //   <DecoderConfigDescriptor objectTypeIndication="32" streamType="4"
    //     maxBitrate="200000" avgBitrate="70740">
    //   <PixelAspectRatioBox Size="16" Type="pasp" ... hSpacing="1" vSpacing="1">
    //   <BitRateBox Size="20" Type="btrt" ... avgBitRate="70740" maxBitRate="200000">
    let path = "mp4/mpeg4/mpeg4-visual.mp4";
    let bytes = entry_of(path, b"mp4v");
    let entry = isobmff::sample_entries::Mp4vSampleEntry::bare_parse(&bytes).expect("mp4v entry");
    assert_eq!(entry.visual.data_reference_index, 1);
    assert_eq!(entry.visual.width, 128);
    assert_eq!(entry.visual.height, 96);
    assert_eq!(entry.visual.horizontal_resolution, 72 << 16);
    assert_eq!(entry.visual.vertical_resolution, 72 << 16);
    assert_eq!(entry.visual.depth, 24);
    let codecs: Vec<[u8; BOX_TYPE_SIZE]> = entry
        .config_boxes
        .iter()
        .map(|child| child.box_type)
        .collect();
    assert_eq!(
        codecs,
        vec![*b"esds", *b"pasp", *b"btrt"],
        "{path}: the children in wire order"
    );

    let esds = entry
        .config_boxes
        .first()
        .and_then(|child| {
            let mut whole = vec![0u8; 8 + child.data.len()];
            whole[..4].copy_from_slice(
                &u32::try_from(8 + child.data.len())
                    .expect("esds size")
                    .to_be_bytes(),
            );
            whole[4..8].copy_from_slice(b"esds");
            whole[8..].copy_from_slice(&child.data);
            isobmff::mp4esds::EsdsBox::parse_box(&whole).ok()
        })
        .expect("esds");
    assert_eq!(esds.es_descriptor.es_id, 1);
    let config = esds.es_descriptor.decoder_config.as_ref().expect("config");
    assert_eq!(config.object_type_indication.get(), 0x20, "MPEG-4 Visual");
    assert_eq!(config.stream_type.get(), 4, "VisualStream");
    assert_eq!(config.max_bitrate, 200_000);
    assert_eq!(config.avg_bitrate, 70_740);

    assert_eq!(entry.try_to_bytes().expect("mp4v bytes"), bytes);
}

#[test]
fn the_fragmented_mpeg4_file_carries_the_same_entry() {
    // MP4Box -diso fixtures/mp4/mpeg4/frag-mp4v-fragmented.mp4:
    //   <MPEGVisualSampleDescriptionBox Size="218" Type="mp4v" ... Width="64" Height="64">
    //   <SegmentIndexBox Size="52" Type="sidx" Version="1" ... reference_ID="1" ...>
    //   <Reference type="0" size="2726" duration="4096" startsWithSAP="1" ...>
    let path = "mp4/mpeg4/frag-mp4v-fragmented.mp4";
    let bytes = entry_of(path, b"mp4v");
    let entry = isobmff::sample_entries::Mp4vSampleEntry::bare_parse(&bytes).expect("mp4v entry");
    assert_eq!(entry.visual.width, 64);
    assert_eq!(entry.visual.height, 64);
    assert_eq!(entry.try_to_bytes().expect("mp4v bytes"), bytes);

    let data = fixtures::read(path);
    let sidx = isobmff::box_types::find_box(&data, b"sidx").expect("sidx");
    let parsed = isobmff::timing::SegmentIndexBox::parse(sidx).expect("sidx");
    let reference = parsed.references.first().expect("one reference");
    assert_eq!(reference.referenced_size, 2726);
    assert_eq!(reference.subsegment_duration, 4096);
    assert_eq!(reference.starts_with_sap, 1);
}

#[test]
fn the_ffmpeg_alac_file_keeps_its_cookie() {
    // MP4Box -diso fixtures/mp4/mpeg4/alac.m4a:
    //   <AudioSampleDescriptionBox ... Type="alac" ... ChannelCount="1"
    //     BitsPerSample="16" Samplerate="44100">
    //   <ALACConfigurationBox Size="36" Type="alac" ... frameLength="4096" bitDepth="16"
    //     pb="40" mb="10" kb="14" numChannels="1" maxRun="0" maxFrameBytes="8196"
    //     avgBitRate="705600" sampleRate="44100">
    let path = "mp4/mpeg4/alac.m4a";
    let bytes = entry_of(path, b"alac");
    let entry = AlacSampleEntry::parse(&bytes).expect("alac entry");
    assert_eq!(entry.channelcount(), 1);
    assert_eq!(entry.samplesize(), 16);
    let config = entry.config().expect("cookie");
    assert_eq!(config.frame_length(), 4096);
    assert_eq!(config.bit_depth(), 16);
    assert_eq!(config.num_channels(), 1);
    assert_eq!(config.max_frame_bytes(), 8196);
    assert_eq!(config.avg_bit_rate(), 705_600);
    assert_eq!(config.sample_rate(), 44_100);
    assert_eq!(entry.try_to_bytes().expect("alac bytes"), bytes);
}

#[test]
fn mpeg4_system_stream_handlers_from_a_real_file() {
    // MP4Box -diso fixtures/mp4/mpeg4/mpeg4-visual.mp4:
    //   <HandlerBox ... hdlrType="vide" Name="VideoHandler" ...>
    //   <HandlerBox ... hdlrType="mdir" ...> (the udta metadata track)
    let hdlr = one("mp4/mpeg4/mpeg4-visual.mp4", b"hdlr");
    let handler = HandlerBox::parse(&hdlr).expect("hdlr");
    assert_eq!(handler.handler(), HandlerType::Vide);

    // The MP4 file format's own stream handler types are typed values too
    // (ISO/IEC 14496-14:2003 §5.1.1 names the OD and scene-description streams
    // the same way 'soun'/'vide' are named).
    for (code, want) in [
        (b"odsm", HandlerType::Odsm),
        (b"sdsm", HandlerType::Sdsm),
        (b"crsm", HandlerType::Crsm),
        (b"ipsm", HandlerType::Ipsm),
        (b"m7sm", HandlerType::M7sm),
        (b"ocsm", HandlerType::Ocsm),
        (b"mjsm", HandlerType::Mjsm),
    ] {
        assert_eq!(HandlerType::from_fourcc(*code), want);
        assert_eq!(&want.fourcc(), code);
    }
    for (code, want) in [(b"mp41", Brand::Mp41), (b"mp42", Brand::Mp42)] {
        assert_eq!(Brand::from_fourcc(*code), want);
        assert_eq!(&want.fourcc(), code);
    }
}

#[test]
fn the_m4ds_extension_descriptor_box_round_trips() {
    // ISO/IEC 14496-15:2017 §5.4.2.1.2: an `avc1` entry may carry an `m4ds`
    // holding descriptors for an MPEG-4 systems context.
    let descriptor = isobmff::mp4esds::Descriptor::DecoderConfig(
        isobmff::mp4esds::DecoderConfigDescriptor::new(0x20, 4, false, 0, 0, 0, None),
    );
    let value = isobmff::mp4esds::Mpeg4ExtensionDescriptorsBox::new(vec![descriptor]);
    let mut bytes = vec![0u8; value.serialized_len()];
    let written = value.serialize_into(&mut bytes).expect("m4ds bytes");
    bytes.truncate(written);
    assert_eq!(&bytes[4..8], b"m4ds");
    let parsed = isobmff::mp4esds::Mpeg4ExtensionDescriptorsBox::parse_box(&bytes).expect("m4ds");
    assert_eq!(parsed.descriptors().len(), 1);
    assert_eq!(parsed, value);
    assert_eq!(parsed.try_to_bytes().expect("m4ds bytes"), bytes);
}

#[test]
fn the_mp4_file_format_object_descriptor_names_its_track() {
    // MP4Box -diso fixtures/mp4/mpeg4/two-track.mp4 (written by MP4Box from the
    // MPEG-4 Visual fixture and an AAC file):
    //   <FileTypeBox Size="24" Type="ftyp" ... MajorBrand="mp42" MinorVersion="0">
    //   <ObjectDescriptorBox Size="21" Type="iods" Version="0" Flags="0" ...>
    //   <MP4InitialObjectDescriptor objectDescriptorID="od1" binaryID="1">
    let ftyp = one("mp4/mpeg4/two-track.mp4", b"ftyp");
    let file_type = isobmff::segments::FileTypeBox::parse_box(&ftyp).expect("ftyp");
    assert_eq!(file_type.major_brand_type(), Brand::Mp42);
    assert!(
        file_type
            .compatible_brands
            .iter()
            .any(|b| Brand::from_fourcc(*b) == Brand::Mp42)
    );

    let iods = one("mp4/mpeg4/two-track.mp4", b"iods");
    let parsed = isobmff::mp4esds::ObjectDescriptorBox::parse(&iods).expect("iods");
    let isobmff::mp4esds::Descriptor::InitialObject(object) = parsed.descriptor() else {
        panic!("an initial object descriptor");
    };
    assert_eq!(
        object.tag(),
        isobmff::mp4esds::DescriptorTag::Mp4InitialObjectDescriptor
    );
    assert_eq!(
        object.object_descriptor_id(),
        1,
        "objectDescriptorID=\"od1\""
    );
    assert!(!object.inline_profile_level());
    let profile = object.profile_level().expect("profile indications");
    assert_eq!(profile.od(), 0xff);
    assert_eq!(parsed.try_to_bytes().expect("iods bytes"), iods);
}

/// The `mi`-prefixed names are MIAF's, which HEIF's clause 10 does not define.
#[test]
fn miaf_application_brands_are_not_heif_image_brands() {
    use isobmff::image_brands::ImageBrand;
    use isobmff::registered::Brand;
    for code in [
        "miaf", "MiPr", "MiAn", "MiBu", "MiAC", "MiCm", "MiHA", "MiHB", "MiHE", "MiAB",
    ] {
        let mut fourcc = [b' '; BOX_TYPE_SIZE];
        for (slot, byte) in fourcc.iter_mut().zip(code.bytes()) {
            *slot = byte;
        }
        let miaf_brand = Brand::from_fourcc(fourcc);
        assert_eq!(miaf_brand.name(), code, "Brand names {code}");
        assert_eq!(miaf_brand.fourcc(), fourcc, "Brand round-trips {code}");
        assert!(
            matches!(ImageBrand::from_fourcc(fourcc), ImageBrand::Other(_)),
            "ImageBrand leaves {code} to Brand"
        );
    }
    for code in ["MiHD", "MiHR", "MiHH", "MiHX"] {
        let mut fourcc = [b' '; BOX_TYPE_SIZE];
        for (slot, byte) in fourcc.iter_mut().zip(code.bytes()) {
            *slot = byte;
        }
        assert!(
            matches!(Brand::from_fourcc(fourcc), Brand::Other(_)),
            "{code} is in the MIAF draft only and stays Other"
        );
    }
}

/// The brands the existing image fixtures carry, read as MIAF brands.
#[test]
fn miaf_brand_on_a_real_heif_and_avif_file() {
    use isobmff::registered::Brand;
    // MP4Box -diso fixtures/heif/plain.heic:
    //   <FileTypeBox Size="28" Type="ftyp" Specification="p12" Container="file otyp"
    //    MajorBrand="heic" MinorVersion="0"> (then mif1, heic, miaf as AlternateBrand)
    let heic = one("heif/plain.heic", b"ftyp");
    let file_type = isobmff::segments::FileTypeBox::parse_box(&heic).expect("heic ftyp");
    assert_eq!(&file_type.major_brand, b"heic");
    assert_eq!(
        file_type.compatible_brands,
        vec![*b"mif1", *b"heic", *b"miaf"]
    );
    assert_eq!(
        file_type.compatible_brand_types()[2],
        Brand::Miaf,
        "the third compatible brand"
    );
    assert_eq!(file_type.try_to_bytes().expect("heic ftyp bytes"), heic);

    // MP4Box -diso fixtures/avif/plain.avif:
    //   <FileTypeBox Size="32" Type="ftyp" Specification="p12" Container="file otyp"
    //    MajorBrand="avif" MinorVersion="0"> (then avif, mif1, miaf, MA1A as AlternateBrand)
    let avif = one("avif/plain.avif", b"ftyp");
    let file_type = isobmff::segments::FileTypeBox::parse_box(&avif).expect("avif ftyp");
    assert_eq!(
        file_type.compatible_brands,
        vec![*b"avif", *b"mif1", *b"miaf", *b"MA1A"]
    );
    let brands = file_type.compatible_brand_types();
    assert_eq!(brands[2], Brand::Miaf, "the third compatible brand");
    assert_eq!(brands[3], Brand::MA1A, "the fourth compatible brand");
    assert_eq!(file_type.try_to_bytes().expect("avif ftyp bytes"), avif);
}

/// The MIAF application and profile brands an Apple-authored file declares.
#[test]
fn miaf_application_and_profile_brands_on_a_sips_file() {
    use isobmff::registered::Brand;
    // MP4Box -diso fixtures/heif/sips.heic:
    //   <FileTypeBox Size="36" Type="ftyp" ... MajorBrand="heic" MinorVersion="0">
    //   <BrandEntry AlternateBrand="mif1"/> <BrandEntry AlternateBrand="MiPr"/>
    //   <BrandEntry AlternateBrand="miaf"/> <BrandEntry AlternateBrand="MiHB"/>
    //   <BrandEntry AlternateBrand="heic"/>
    let heic = one("heif/sips.heic", b"ftyp");
    let file_type = isobmff::segments::FileTypeBox::parse_box(&heic).expect("sips.heic ftyp");
    assert_eq!(
        file_type.compatible_brands,
        vec![*b"mif1", *b"MiPr", *b"miaf", *b"MiHB", *b"heic"]
    );
    let brands = file_type.compatible_brand_types();
    assert_eq!(brands[1], Brand::MiPr, "MiPr is the progressive brand");
    assert_eq!(brands[2], Brand::Miaf, "miaf is the MIAF brand");
    assert_eq!(brands[3], Brand::MiHB, "MiHB is the HEVC basic profile");
    assert_eq!(
        file_type.try_to_bytes().expect("sips.heic ftyp bytes"),
        heic
    );

    // MP4Box -diso fixtures/avif/sips.avif:
    //   <FileTypeBox Size="32" Type="ftyp" ... MajorBrand="avif" MinorVersion="0">
    //   <BrandEntry AlternateBrand="MiPr"/> <BrandEntry AlternateBrand="avif"/>
    //   <BrandEntry AlternateBrand="miaf"/> <BrandEntry AlternateBrand="mif1"/>
    let avif = one("avif/sips.avif", b"ftyp");
    let file_type = isobmff::segments::FileTypeBox::parse_box(&avif).expect("sips.avif ftyp");
    let brands = file_type.compatible_brand_types();
    assert_eq!(brands[0], Brand::MiPr);
    assert_eq!(brands[2], Brand::Miaf);
    assert_eq!(
        file_type.try_to_bytes().expect("sips.avif ftyp bytes"),
        avif
    );
}

#[test]
fn hevc_tile_tracks_from_a_real_gpac_file() {
    // MP4Box -diso fixtures/mp4/nalu/hevc-tiles.mp4:
    //   <SampleGroupDescriptionBox Size="39" Type="sgpd" Version="2" ... grouping_type="trif" default_length="11" default_group_index="1">
    //   <TileRegionGroupEntry ID="2" tileGroup="1" independent="1" full_picture="0" filter_disabled="1" x="0" y="0" w="128" h="128" />
    //   <TileRegionGroupEntry ID="3" tileGroup="1" independent="1" full_picture="0" filter_disabled="1" x="128" y="0" w="128" h="128" />
    let data = fixtures::read("mp4/nalu/hevc-tiles.mp4");
    let mut sgpds = Vec::new();
    find(&data, b"sgpd", &mut sgpds);
    assert_eq!(sgpds.len(), 2);
    for (bytes, (id, x)) in sgpds.iter().zip([(2u16, 0u16), (3, 128)]) {
        let sgpd = isobmff::sample_groups::SampleGroupDescriptionBox::parse(bytes).expect("sgpd");
        assert_eq!(sgpd.group_type(), SampleGroupType::Trif);
        assert_eq!(sgpd.default_length, 11);
        assert_eq!(sgpd.try_to_bytes().expect("sgpd bytes"), *bytes);
        let [isobmff::sample_groups::SgpdEntry::Trif(entry)] = sgpd.entries.as_slice() else {
            panic!("trif entry not typed: {:?}", sgpd.entries);
        };
        assert_eq!(entry.group_id(), id);
        let region = entry.region().expect("tile_region_flag");
        assert_eq!(region.independent_idc(), 1);
        assert!(!region.full_picture());
        assert!(region.filtering_disabled());
        assert_eq!(region.offset(), Some((x, 0)));
        assert_eq!((entry.region_width(), entry.region_height()), (128, 128));
        assert_eq!(region.dependency_group_ids(), None);
    }

    //   <MPEGVisualSampleDescriptionBox Size="106" Type="hvt1" ... Width="128" Height="128" ...>
    let mut entries = Vec::new();
    find(&data, b"hvt1", &mut entries);
    assert_eq!(entries.len(), 2);
    for bytes in &entries {
        let SampleEntryVariant::NaluVideo(entry) = sample_entry_variant(bytes).expect("hvt1")
        else {
            panic!("hvt1 not routed to the NAL-unit entry");
        };
        assert_eq!(entry.visual().width, 128);
        assert_eq!(entry.entry_boxes().count(), 0);
        assert_eq!(entry.try_to_bytes().expect("hvt1 bytes"), *bytes);
    }

    //   <TrackReferenceTypeBox Size="16" Type="sabt" ...> and two Type="tbas"
    let mut trefs = Vec::new();
    find(&data, b"tref", &mut trefs);
    let kinds: Vec<TrackReferenceType> = trefs
        .iter()
        .flat_map(|t| {
            isobmff::track_reference::TrackReferenceBox::parse_body(&t[8..])
                .expect("tref")
                .references
                .into_iter()
                .map(|r| r.reference())
        })
        .collect();
    assert!(kinds.contains(&TrackReferenceType::Sabt));
    assert_eq!(
        kinds
            .iter()
            .filter(|k| **k == TrackReferenceType::Tbas)
            .count(),
        2
    );
}

/// Every CMAF brand typed, with the role the MP4RA brand table and CTA-5001-E
/// (Tables 1 to 3) give it.
#[test]
fn cmaf_brands_carry_their_roles() {
    use isobmff::cmaf_brands::CmafBrandKind as K;
    use isobmff::registered::Brand;
    let table: &[(&[u8; BOX_TYPE_SIZE], K)] = &[
        (b"cmfc", K::Structural),
        (b"cmf2", K::Structural),
        (b"cmfs", K::Segment),
        (b"cmfl", K::Chunk),
        (b"cmff", K::Fragment),
        (b"cmfr", K::RandomAccessChunk),
        (b"cfsd", K::VideoMediaProfile),
        (b"cfhd", K::VideoMediaProfile),
        (b"chdf", K::VideoMediaProfile),
        (b"chhd", K::VideoMediaProfile),
        (b"chh1", K::VideoMediaProfile),
        (b"cud8", K::VideoMediaProfile),
        (b"cud1", K::VideoMediaProfile),
        (b"chd1", K::VideoMediaProfile),
        (b"clg1", K::VideoMediaProfile),
        (b"cud9", K::VideoMediaProfile),
        (b"cud2", K::VideoMediaProfile),
        (b"chd2", K::VideoMediaProfile),
        (b"clg2", K::VideoMediaProfile),
        (b"cint", K::VideoMediaProfile),
        (b"csh1", K::VideoMediaProfile),
        (b"cvvc", K::VideoMediaProfile),
        (b"cvvm", K::VideoMediaProfile),
        (b"cevb", K::VideoMediaProfile),
        (b"cevm", K::VideoMediaProfile),
        (b"clv1", K::VideoMediaProfile),
        (b"caac", K::AudioMediaProfile),
        (b"caaa", K::AudioMediaProfile),
        (b"camc", K::AudioMediaProfile),
        (b"cama", K::AudioMediaProfile),
        (b"cmhs", K::AudioMediaProfile),
        (b"cmhm", K::AudioMediaProfile),
        (b"cmh1", K::AudioMediaProfile),
        (b"cmh2", K::AudioMediaProfile),
        (b"casu", K::AudioMediaProfile),
        (b"cwvt", K::SubtitleMediaProfile),
        (b"im1t", K::SubtitleMediaProfile),
        (b"im1i", K::SubtitleMediaProfile),
        (b"im2t", K::SubtitleMediaProfile),
        (b"im2i", K::SubtitleMediaProfile),
        (b"ccea", K::SupplementalData),
    ];
    assert_eq!(table.len(), 41);
    for (code, kind) in table {
        let brand = Brand::from_fourcc(**code);
        assert!(!matches!(brand, Brand::Other(_)), "{code:?} is typed");
        assert_eq!(brand.fourcc(), **code);
        assert_eq!(brand.cmaf_kind(), Some(*kind), "{brand}");
    }
    assert_eq!(
        Brand::from_fourcc(*b"cmf1").cmaf_kind(),
        None,
        "cmf1 is not typed"
    );
    assert_eq!(Brand::Ceac.cmaf_kind(), None, "an ETSI brand is not CMAF's");
}

/// The structural CMAF brands GPAC writes in its `cmaf=cmf2` and `cmaf=cmfc`
/// DASH modes (fixtures/mp4/cmaf-brands/PROVENANCE.md).
#[test]
fn cmaf_structural_brands_on_gpac_cmaf_headers() {
    use isobmff::cmaf_brands::{BrandBoxKind, CmafBrandKind, CmafBrands};
    use isobmff::registered::Brand;
    for (path, structural) in [
        ("mp4/cmaf-brands/cmf2-video-init.mp4", Brand::Cmf2),
        ("mp4/cmaf-brands/cmf2-audio-init.mp4", Brand::Cmf2),
        ("mp4/cmaf-brands/cmfc-video-init.mp4", Brand::Cmfc),
    ] {
        // MP4Box -diso <path>:
        //   <FileTypeBox Size="28" Type="ftyp" ... MajorBrand="iso6" MinorVersion="1">
        //   <BrandEntry AlternateBrand="cmf2|cmfc"/> <BrandEntry AlternateBrand="iso6"/>
        //   <BrandEntry AlternateBrand="dash"/>
        let ftyp = one(path, b"ftyp");
        let file_type = isobmff::segments::FileTypeBox::parse_box(&ftyp).expect("ftyp");
        assert_eq!(file_type.major_brand_type(), Brand::Iso6);
        assert_eq!(file_type.minor_version, 1);
        assert_eq!(
            file_type.compatible_brand_types(),
            vec![structural, Brand::Iso6, Brand::Dash],
            "{path}"
        );
        let brands = CmafBrands::from_file_type(&file_type);
        assert_eq!(brands.box_kind(), BrandBoxKind::FileType);
        assert_eq!(
            brands.cmaf_brands(),
            vec![(structural, CmafBrandKind::Structural)]
        );
        assert_eq!(file_type.try_to_bytes().expect("ftyp bytes"), ftyp);
    }
}

/// Two brands newly typed from held documents, read out of a real file's `ftyp`
/// (IAMF v2.0.0 brands and OMA DRM Content Format V2.1 clause 7.1.1).
#[test]
fn iamf_and_opf2_brands_on_real_files() {
    use isobmff::registered::Brand;
    for (path, want, label) in [
        ("mp4/codecs-4258/ffmpeg-iamf-flac.mp4", Brand::Iamf, "iamf"),
        ("mp4/oma/bento4-pdcf-ctr.mp4", Brand::Opf2, "opf2"),
    ] {
        let ftyp = one(path, b"ftyp");
        let file_type = isobmff::segments::FileTypeBox::parse_box(&ftyp).expect("ftyp");
        assert!(
            file_type.compatible_brand_types().contains(&want),
            "{path}: {want} among {:?}",
            file_type.compatible_brands
        );
        assert_eq!(want.name(), label);
        assert_eq!(
            file_type.try_to_bytes().expect("ftyp bytes"),
            ftyp,
            "{path}"
        );
    }
}
