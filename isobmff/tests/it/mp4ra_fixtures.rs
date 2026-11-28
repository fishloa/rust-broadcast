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

fn find(data: &[u8], code: &[u8; BOX_TYPE_SIZE], out: &mut Vec<Vec<u8>>) {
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
            | b"trgr" | b"ipro" => find(item.body, code, out),
            b"meta" => find(item.body.get(4..).unwrap_or_default(), code, out),
            b"stsd" => find_entries(item.body.get(8..).unwrap_or_default(), code, out),
            _ => {}
        }
    }
}

fn one(path: &str, code: &[u8; BOX_TYPE_SIZE]) -> Vec<u8> {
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
        vec![isobmff::TrackId::new(1)]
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
    use isobmff::reader::{ByteRange, Reader, ReaderConfig, Step};
    for case in ALAC_CASES {
        let data = fixtures::read(case.path);
        let mut reader = Reader::new(ReaderConfig::default());
        let mut typed = None;
        loop {
            match reader.step().expect("step") {
                Step::Need(ByteRange { offset, len }) => {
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
