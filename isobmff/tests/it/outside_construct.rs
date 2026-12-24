//! Values of every writable type named by the constructor review, built through the public API.

use broadcast_core::{Parse, ParseWith, Serialize};
use isobmff::avs3_audio::{Avs3AudioGaConfig, Avs3AudioGhConfig, Avs3AudioLlConfig};
use isobmff::gpmf::{Gpmf, GpmfEntry, GpmfKey, GpmfLimits, GpmfScalar, GpmfType};
use isobmff::metadata::{Chapter, Chpl, KeyEntry, Keys, Udta, UdtaText, UdtaTextTranslation};
use isobmff::nalu_scalable::{IroiInfoBox, IroiRegion};
use isobmff::sample_entries::{SampleEntryChild, VisualSampleEntryFields};
use isobmff::uncv::SensorBadPixelsMapBox;
use isobmff::vc1::{
    PROFILE_ADVANCED, PROFILE_MAIN, Vc1AdvDecSpecStruc, Vc1DecoderConfig, Vc1SequenceHeaderB,
    Vc1SequenceHeaderC, Vc1SpecificBox,
};
use isobmff::{
    Avs3AudioContent, Avs3ConfigurationBox, AvsVideoConfig, AvsVideoEntryKind, AvsVideoSampleEntry,
    Ca3Config, Ca3SpecificBox, LibraryDependencyIdc, TemporalLayerEntry,
};

fn bytes_of(value: &impl Serialize<Error = isobmff::Error>) -> Vec<u8> {
    let mut buf = vec![0u8; value.serialized_len()];
    let written = value.serialize_into(&mut buf).expect("serialize");
    assert_eq!(written, buf.len());
    buf
}

fn round_trip<T>(value: &T)
where
    T: Serialize<Error = isobmff::Error>
        + for<'a> Parse<'a, Error = isobmff::Error>
        + PartialEq
        + core::fmt::Debug,
{
    let bytes = bytes_of(value);
    let back = T::parse(&bytes).expect("parse");
    assert_eq!(&back, value);
    assert_eq!(bytes_of(&back), bytes);
}

#[test]
fn v3cc_is_built_from_outside_and_read_back() {
    use isobmff::v3c_config::{
        V3cConfigurationBox, V3cDecoderConfigurationRecord, V3cSetupUnitArray,
    };
    let record = V3cDecoderConfigurationRecord::new(
        1,
        vec![vec![1, 2], vec![3]],
        vec![
            V3cSetupUnitArray::new(true, 2, vec![vec![4], vec![5, 6]]).expect("array"),
            V3cSetupUnitArray::new(false, 3, vec![vec![7], vec![8]]).expect("array"),
        ],
    )
    .expect("record");
    round_trip(&record);
    round_trip(&V3cConfigurationBox::new(record));
}

#[test]
fn every_reviewed_writable_type_is_built_and_read_back() {
    let chapters = vec![Chapter::new(0, "Intro").expect("short title")];
    let chpl = Chpl::new(chapters.clone());
    round_trip(&chpl);
    assert_eq!(
        Chpl::parse(&bytes_of(&chpl)).expect("parse").chapters,
        chapters
    );

    let mut keys = Keys::new();
    keys.entries.push(KeyEntry::new(*b"mdta", "com.apple.name"));
    round_trip(&keys);

    let text = UdtaText::new(
        [0xA9, b'n', b'a', b'm'],
        vec![UdtaTextTranslation::new(0x15C7, b"Title".to_vec())],
        Vec::new(),
    );
    let mut udta = Udta::new();
    udta.push_text(text.clone());
    let udta_bytes = bytes_of(&udta);
    let parsed = Udta::parse_with(&udta_bytes, &test_harness::isobmff_limits()).expect("udta");
    assert_eq!(parsed, udta);
    assert_eq!(bytes_of(&parsed), udta_bytes);

    let ga = Avs3AudioGaConfig::new(
        3,
        1,
        Avs3AudioContent::Channel {
            channel_number_index: 5,
            reserved: 0,
        },
        256,
        1,
    )
    .expect("ga");
    let gh = Avs3AudioGhConfig::new(3, 2, 7, 4, 1024, 1, vec![1, 2, 3]).expect("gh");
    let ll = Avs3AudioLlConfig::new(0xF, Some(44_100), false, 1, 2, 1, Vec::new()).expect("ll");
    for config in [
        Ca3Config::GeneralBitrate(ga),
        Ca3Config::GeneralHigh(gh.clone()),
        Ca3Config::Lossless(ll.clone()),
    ] {
        round_trip(&Ca3SpecificBox::new(config));
    }
    assert_eq!(
        Ca3SpecificBox::parse(&bytes_of(&Ca3SpecificBox::new(Ca3Config::GeneralBitrate(
            ga
        ))))
        .expect("parse")
        .config,
        Ca3Config::GeneralBitrate(ga)
    );

    let temporal = TemporalLayerEntry::new(3);
    round_trip(&temporal);

    let sbpm = SensorBadPixelsMapBox::new(vec![1], true, vec![2], vec![3], vec![(4, 5)]);
    round_trip(&sbpm);

    let iroi = IroiInfoBox::regions(vec![IroiRegion::new(1, 2, 3)]);
    round_trip(&iroi);
    round_trip(&IroiInfoBox::grid(4, 3));

    let vc1 = Vc1SpecificBox::new(
        PROFILE_ADVANCED,
        3,
        Vc1DecoderConfig::Advanced(Vc1AdvDecSpecStruc::new(
            [3, 0, 0, 0, 0, 0, 0, 0, 0],
            0xFFFF_FFFF,
            Vec::new(),
        )),
    );
    round_trip(&vc1);
    assert_eq!(
        Vc1SpecificBox::parse(&bytes_of(&vc1))
            .expect("parse")
            .config(),
        vc1.config()
    );
    let simple = Vc1SpecificBox::new(
        PROFILE_MAIN,
        2,
        Vc1DecoderConfig::SimpleMain {
            struct_c: Vc1SequenceHeaderC::new([0; 19]),
            struct_b: Vc1SequenceHeaderB::new(2, true, 10, 11, 12),
            trailing: Vec::new(),
        },
    );
    round_trip(&simple);
    let reserved = Vc1SpecificBox::new(1, 0, Vc1DecoderConfig::Reserved(vec![7, 8]));
    round_trip(&reserved);
}

#[test]
fn a_video_entry_and_a_gpmf_entry_are_built_and_read_back() {
    let entry = AvsVideoSampleEntry::new(
        AvsVideoEntryKind::Avs3,
        VisualSampleEntryFields::default(),
        AvsVideoConfig::Avs3(Avs3ConfigurationBox::new(
            vec![0, 0, 1, 0xB0],
            LibraryDependencyIdc::MainWithoutLibrary,
        )),
        vec![SampleEntryChild::Config],
    );
    let bytes = bytes_of(&entry);
    let back = AvsVideoSampleEntry::parse_entry(&bytes).expect("parse entry");
    assert_eq!(back, entry);
    assert_eq!(bytes_of(&back), bytes);

    let gpmf_entry = GpmfEntry::samples(
        GpmfKey::Dvid,
        GpmfType::Unsigned32,
        1,
        vec![GpmfScalar::Unsigned32(0x1001)],
    )
    .expect("dvid");
    let gpmf = Gpmf::new(vec![gpmf_entry.clone()]);
    let bytes = bytes_of(&gpmf);
    let limits = GpmfLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(8)
        .with_max_entries(64)
        .with_max_values(64);
    let (back, damage) = Gpmf::parse_report(&bytes, &limits);
    assert!(damage.is_empty());
    assert_eq!(back.entries, vec![gpmf_entry]);
    assert_eq!(bytes_of(&back), bytes);
}

#[test]
fn spec_only_values_are_built_through_their_public_constructors() {
    use isobmff::atsc_event::{EventDeliveryEnvelope, EventInformationBox};
    use isobmff::avs3_audio::Av3aSampleEntry;
    use isobmff::g719::{G719SampleEntry, G719SpecificBox};
    use isobmff::hdr_vivid::CuvvConfigurationBox;
    use isobmff::hint::{ReceivedCryptoContextIdBox, ReceivedCryptoDestination};
    use isobmff::metadata::id3::{Id3Language, Id3v2Box, Id3v2Data, Id3v2DataOwned, OwnedId3v2Box};
    use isobmff::oma_drm::{ContentIdBox, OmaUriBox, UriBoxKind};
    use isobmff::onvif_export::{
        CorrectStartTimeBox, CorrectStartTimeEntry, SurveillanceExportBox, SurveillanceExportEntry,
    };
    use isobmff::watermark::WMPaceInfoBox;

    let language = Id3Language::new([5, 14, 7]).expect("eng");
    let event = EventInformationBox::new(b"urn:x".to_vec(), b"value".to_vec(), 90000, 7)
        .expect("evti")
        .with_presentation_time_delta(8)
        .with_duration(9)
        .with_event_data(vec![1, 2]);
    round_trip(&event);
    round_trip(&EventDeliveryEnvelope::new(b"asset".to_vec(), 3, event).expect("wrapper"));

    round_trip(&G719SpecificBox::new(0x4142_4344, 1));
    let g719 = G719SampleEntry::new(1, 2, 48000)
        .with_reserved_6([0x11; 6])
        .with_reserved_8([0x22; 8])
        .with_samplesize(16)
        .with_reserved_4([0x33; 4])
        .with_samplerate_fraction(1);
    round_trip(&g719);

    let av3a = Av3aSampleEntry::new(1, 2, 48_000)
        .with_entry_version(1)
        .with_samplesize(16)
        .with_compression_id_and_packet_size([0; 4]);
    round_trip(&av3a);

    round_trip(&CuvvConfigurationBox::new(0x0009, 0x0004, 0x0008, [0; 4]));

    let ccid = ReceivedCryptoContextIdBox::new(5000, ReceivedCryptoDestination::V4(0x0102_0304));
    round_trip(&ccid);

    let id3 = Id3v2Box::new(language, Id3v2Data::new(b"payload")).expect("id32");
    let id3_bytes = bytes_of(&id3);
    let id3_back = Id3v2Box::parse(&id3_bytes).expect("parse id32");
    assert_eq!(id3_back, id3);
    assert_eq!(bytes_of(&id3_back), id3_bytes);

    let owned_id3 =
        OwnedId3v2Box::new(language, Id3v2DataOwned::new(b"payload".to_vec())).expect("id32");
    let owned_bytes = bytes_of(&owned_id3);
    let owned_back = OwnedId3v2Box::parse(&owned_bytes).expect("parse id32");
    assert_eq!(owned_back, owned_id3);
    assert_eq!(bytes_of(&owned_back), owned_bytes);

    let content_id = ContentIdBox::new(b"cid".to_vec()).expect("ccid");
    round_trip(&content_id);
    let uri = OmaUriBox::new(UriBoxKind::Cover, b"urn:cover".to_vec()).expect("cvru");
    round_trip(&uri);

    let suep_entry = SurveillanceExportEntry::new(
        1,
        b"name".to_vec(),
        b"url".to_vec(),
        b"mac".to_vec(),
        b"line".to_vec(),
    )
    .expect("suep entry");
    let suep = SurveillanceExportBox::new(b"unit".to_vec(), vec![suep_entry])
        .expect("suep")
        .with_export_unit_url(b"url".to_vec())
        .expect("url")
        .with_export_unit_mac(b"mac".to_vec())
        .expect("mac")
        .with_export_unit_time(0)
        .with_export_operator(b"operator".to_vec())
        .expect("operator");
    round_trip(&suep);

    let cstb = CorrectStartTimeBox::new(vec![CorrectStartTimeEntry::new(1, 2)]).expect("cstb");
    round_trip(&cstb);

    let wmpi = WMPaceInfoBox::new(1, 0)
        .with_emulation_1(true)
        .with_position(33)
        .expect("position")
        .with_emulation_2(false)
        .with_firstpart(true)
        .with_lastpart(false)
        .with_reserved(0)
        .expect("reserved");
    round_trip(&wmpi);
}

/// Every type with a `Serialize` impl must be built here or have a reviewed reason.
#[test]
fn every_serialized_type_is_outside_constructible() {
    use std::collections::BTreeSet;
    use std::path::Path;

    let built: BTreeSet<&str> = BUILT_HERE.iter().map(|(name, _)| *name).collect();
    let allowed: BTreeSet<&str> = ALLOW.iter().map(|(name, _)| *name).collect();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut missed = Vec::new();
    for file in workspace_guards::rs_files(&root) {
        let source = workspace_guards::scan::non_test_source(
            &std::fs::read_to_string(&file).expect("read source"),
        );
        for (line_number, line) in source.lines().enumerate() {
            if let Some(position) = line.find("Serialize") {
                let tail = &line[position + "Serialize".len()..];
                let tail = tail.trim_start();
                if let Some(tail) = tail.strip_prefix("for ") {
                    let name = tail
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect::<String>();
                    if !name.is_empty()
                        && !built.contains(name.as_str())
                        && !allowed.contains(name.as_str())
                    {
                        missed.push(format!("{}:{}: {}", file.display(), line_number + 1, name));
                    }
                }
            }
        }
    }
    assert!(
        missed.is_empty(),
        "serialized types with no outside construction:\n{}",
        missed.join("\n")
    );
}

const BUILT_HERE: &[(&str, &str)] = &[
    ("V3cConfigurationBox", "built in the v3cC test below"),
    (
        "V3cDecoderConfigurationRecord",
        "built in the v3cC test below",
    ),
    ("CmafAriConfigurationBox", "built in cmaf_ari.rs"),
    ("CmafAriMetaDataSampleEntry", "built in cmaf_ari.rs"),
    ("CmafAriSample", "built in cmaf_ari.rs"),
    (
        "LevelBox",
        "built through its public constructor in tests/it/jxl.rs",
    ),
    (
        "CodestreamBox",
        "built through its public constructor in tests/it/jxl.rs",
    ),
    (
        "PartBox",
        "built through its public constructor in tests/it/jxl.rs",
    ),
    (
        "ReconstructionBox",
        "built through its public constructor in tests/it/jxl.rs",
    ),
    (
        "BrotliBox",
        "built through its public constructor in tests/it/jxl.rs",
    ),
    (
        "ExifBox",
        "built through its public constructor in tests/it/jxl.rs",
    ),
    (
        "FrameIndexBox",
        "built through its public constructor in tests/it/jxl.rs",
    ),
    (
        "GainMapBox",
        "built through its public constructor in tests/it/jxl.rs",
    ),
    (
        "JxlBox",
        "built through its public constructor in tests/it/jxl.rs",
    ),
    (
        "JxlFile",
        "built through its public constructor in tests/it/jxl.rs",
    ),
    (
        "CameraMotionMetadataSampleEntry",
        "built through its public constructor in tests/it/camm.rs",
    ),
    (
        "CammSample",
        "built through its public constructor in tests/it/camm.rs",
    ),
    (
        "J2kLayersBox",
        "built through its public constructor in tests/it/j2k.rs",
    ),
    (
        "J2kHeaderChild",
        "built through its public constructor in tests/it/j2k.rs",
    ),
    (
        "J2kHeaderBox",
        "built through its public constructor in tests/it/j2k.rs",
    ),
    (
        "J2kPrefixBox",
        "built through its public constructor in tests/it/j2k.rs",
    ),
    (
        "J2kEntryChild",
        "built through its public constructor in tests/it/j2k.rs",
    ),
    (
        "J2kSampleEntry",
        "built through its public constructor in tests/it/j2k.rs",
    ),
    ("Avs3AudioGaConfig", "built in the general round trip"),
    ("Avs3AudioGhConfig", "built in the general round trip"),
    ("Avs3AudioLlConfig", "built in the general round trip"),
    ("AvsVideoSampleEntry", "built in the video entry round trip"),
    ("Av3aSampleEntry", "built in the spec-only constructor test"),
    ("Ca3SpecificBox", "built in the general round trip"),
    ("Chapter", "built in the general round trip"),
    ("Chpl", "built in the general round trip"),
    ("ContentIdBox", "built in the spec-only constructor test"),
    (
        "CorrectStartTimeBox",
        "built in the spec-only constructor test",
    ),
    (
        "CuvvConfigurationBox",
        "built in the spec-only constructor test",
    ),
    (
        "EventDeliveryEnvelope",
        "built in the spec-only constructor test",
    ),
    (
        "EventInformationBox",
        "built in the spec-only constructor test",
    ),
    ("G719SampleEntry", "built in the spec-only constructor test"),
    ("G719SpecificBox", "built in the spec-only constructor test"),
    ("Id3v2Box", "built in the spec-only constructor test"),
    ("Id3v2Data", "built in the spec-only constructor test"),
    ("Id3v2DataOwned", "built in the spec-only constructor test"),
    ("OmaUriBox", "built in the spec-only constructor test"),
    ("OwnedId3v2Box", "built in the spec-only constructor test"),
    ("Gpmf", "built in the video entry round trip"),
    ("GpmfEntry", "built in the video entry round trip"),
    ("IroiInfoBox", "built in the general round trip"),
    ("Jp2File", "built by the existing outside_construction test"),
    ("KeyEntry", "built in the general round trip"),
    ("Keys", "built in the general round trip"),
    (
        "ReceivedCryptoContextIdBox",
        "built in the spec-only constructor test",
    ),
    ("SensorBadPixelsMapBox", "built in the general round trip"),
    (
        "SurveillanceExportBox",
        "built in the spec-only constructor test",
    ),
    ("TemporalLayerEntry", "built in the general round trip"),
    ("Udta", "built in the general round trip"),
    ("UdtaText", "built in the general round trip"),
    ("Vc1SpecificBox", "built in the general round trip"),
    ("WMPaceInfoBox", "built in the spec-only constructor test"),
];

const ALLOW: &[(&str, &str)] = &[
    (
        "ColourFormatEnhancement",
        "public constructor covers every field",
    ),
    (
        "EmsgBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "HorizontalFieldOfViewBox",
        "public constructor covers every field",
    ),
    ("Md5IntegrityBox", "public constructor covers every field"),
    (
        "ProjectionInformationBox",
        "public constructor covers every field",
    ),
    (
        "RectilinearProjectionBox",
        "public constructor covers every field",
    ),
    (
        "StereoCameraSystemBaselineBox",
        "public constructor covers every field",
    ),
    (
        "StereoComfortDisparityAdjustmentBox",
        "public constructor covers every field",
    ),
    ("ToneMapImage", "public constructor covers every field"),
    (
        "AVCConfigurationBox",
        "public constructor covers every field",
    ),
    (
        "AVCDecoderConfigurationRecord",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "AVCParameterSample",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "AVCParameterSampleEntry",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "AVCSampleEntry",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "Ac3SampleEntry",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "Ac3SpecificBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "Ac4SampleEntry",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "Ac4SpecificBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "AccessibilityTextProperty",
        "public constructor covers every field",
    ),
    (
        "AdobeDrmChild",
        "public enum variants are usable outside the crate",
    ),
    ("AlacSampleEntry", "public constructor covers every field"),
    ("AlacSpecificBox", "public constructor covers every field"),
    ("AlacWave", "public constructor covers every field"),
    (
        "AlternativeStartupSequencePropertiesBox",
        "public constructor covers every field",
    ),
    (
        "AmbientViewingEnvironmentBox",
        "public constructor covers every field",
    ),
    (
        "AmrDecoderSpecificBox",
        "public constructor covers every field",
    ),
    (
        "AmrwbPlusDecoderSpecificBox",
        "public constructor covers every field",
    ),
    (
        "ApertureDimensions",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "ApplicationDataUnitInfoBox",
        "public constructor covers every field",
    ),
    (
        "AssetInformationBox",
        "public constructor covers every field",
    ),
    ("AuFormatBox", "public constructor covers every field"),
    (
        "AudioChannelLayoutAtom",
        "public constructor covers every field",
    ),
    ("AudioCodecEntry", "public constructor covers every field"),
    ("AudioElementBox", "public constructor covers every field"),
    (
        "AudioElementChild",
        "public enum variants are usable outside the crate",
    ),
    (
        "AudioElementDescriptionBox",
        "public constructor covers every field",
    ),
    (
        "AudioElementPosInteractivityPolarBox",
        "public constructor covers every field",
    ),
    (
        "AudioElementProminenceInteractivityBox",
        "public constructor covers every field",
    ),
    (
        "AudioElementSelectionBox",
        "public constructor covers every field",
    ),
    (
        "AudioElementSelectionDescriptionBox",
        "public constructor covers every field",
    ),
    (
        "AudioRenderingIndicationBox",
        "public constructor covers every field",
    ),
    (
        "AutoExposureProperty",
        "public constructor covers every field",
    ),
    (
        "AuxiliaryTypeInfoBox",
        "public constructor covers every field",
    ),
    (
        "AuxiliaryTypeProperty",
        "public constructor covers every field",
    ),
    (
        "Av1ConfigurationBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "Av1LayeredImageIndexingProperty",
        "public constructor covers every field",
    ),
    (
        "Av1SampleEntry",
        "all fields are public; a literal works outside the crate",
    ),
    ("AvcNalBox", "public constructor covers every field"),
    (
        "Avs2ConfigurationBox",
        "public constructor covers every field",
    ),
    (
        "Avs3ConfigurationBox",
        "public constructor covers every field",
    ),
    (
        "AvsVideoSampleEntry",
        "public constructor covers every field",
    ),
    ("BaseLocationBox", "public constructor covers every field"),
    ("BinaryXmlBox", "public constructor covers every field"),
    ("BitRateBox", "public constructor covers every field"),
    (
        "BitsPerComponentBox",
        "public constructor covers every field",
    ),
    ("BootstrapInfoBox", "public constructor covers every field"),
    ("BoxHeader", "public constructor covers every field"),
    (
        "BoxedMetaDataSampleEntry",
        "public constructor covers every field",
    ),
    ("BrandProperty", "public constructor covers every field"),
    ("Ca3SpecificBox", "public constructor covers every field"),
    (
        "CameraExtrinsicMatrixProperty",
        "public constructor covers every field",
    ),
    (
        "CameraIntrinsicMatrixProperty",
        "public constructor covers every field",
    ),
    (
        "ChannelDefinitionBox",
        "public constructor covers every field",
    ),
    ("ChannelLayoutBox", "public constructor covers every field"),
    ("Chpl", "public constructor covers every field"),
    ("ChromaBox", "public constructor covers every field"),
    ("ChromaLocationBox", "public constructor covers every field"),
    (
        "ChunkLargeOffsetBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "ChunkOffsetBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "CleanApertureBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "ClosedCaptionSampleEntry",
        "public constructor covers every field",
    ),
    (
        "CodingConstraintsBox",
        "public constructor covers every field",
    ),
    ("CollectionNameBox", "public constructor covers every field"),
    (
        "ColourInformationBox",
        "all fields are public; a literal works outside the crate",
    ),
    ("CommonHeadersBox", "public constructor covers every field"),
    (
        "CompactSampleSizeBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "CompactSampleToGroupBox",
        "public constructor covers every field",
    ),
    (
        "CompatibleSchemeTypeBox",
        "public constructor covers every field",
    ),
    (
        "CompleteTrackInfoBox",
        "public constructor covers every field",
    ),
    (
        "ComponentDefinitionBox",
        "public constructor covers every field",
    ),
    (
        "ComponentMappingBox",
        "public constructor covers every field",
    ),
    (
        "ComponentPaletteBox",
        "public constructor covers every field",
    ),
    (
        "ComponentPatternBox",
        "public constructor covers every field",
    ),
    (
        "CompositionOffsetBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "CompositionToDecodeBox",
        "all fields are public; a literal works outside the crate",
    ),
    ("CompressedBox", "public constructor covers every field"),
    (
        "ConstrainedExtentsGridProperty",
        "public constructor covers every field",
    ),
    ("ContainerBox", "public constructor covers every field"),
    (
        "ContentColourVolumeBox",
        "public constructor covers every field",
    ),
    (
        "ContentInformationBox",
        "public constructor covers every field",
    ),
    (
        "ContentLightLevel",
        "all fields are public; a literal works outside the crate",
    ),
    ("ContentObjectBox", "public constructor covers every field"),
    (
        "ContiguousCodestreamBox",
        "public constructor covers every field",
    ),
    ("CopyrightBox", "public constructor covers every field"),
    (
        "CreationTimeProperty",
        "public constructor covers every field",
    ),
    (
        "CubemapProjectionBox",
        "public constructor covers every field",
    ),
    ("CvoSampleEntry", "public constructor covers every field"),
    (
        "DataEntry",
        "public enum variants are usable outside the crate",
    ),
    ("DataEntryAliasBox", "public constructor covers every field"),
    (
        "DataEntryImdaBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "DataEntrySeqNumImdaBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "DataEntryUrlBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "DataEntryUrnBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "DataInformationBox",
        "all fields are public; a literal works outside the crate",
    ),
    ("DataReferenceBox", "public constructor covers every field"),
    (
        "DecoderConfigDescriptor",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "DecoderSpecificInfo",
        "public constructor covers every field",
    ),
    (
        "DegradationPriorityBox",
        "public constructor covers every field",
    ),
    (
        "DepthOfFieldProperty",
        "public constructor covers every field",
    ),
    (
        "Descriptor",
        "public enum variants are usable outside the crate",
    ),
    ("DimsSampleEntry", "public constructor covers every field"),
    (
        "DimsScriptTypesBox",
        "public constructor covers every field",
    ),
    (
        "DiscreteHeadersBox",
        "public constructor covers every field",
    ),
    (
        "DisparityAdjustmentProperty",
        "public constructor covers every field",
    ),
    (
        "DoviDecoderConfigurationRecord",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "DownMixInstructionsBox",
        "public constructor covers every field",
    ),
    (
        "DtsSampleEntry",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "DtsSpecificBox",
        "all fields are public; a literal works outside the crate",
    ),
    ("DtsUhdSpecificBox", "public constructor covers every field"),
    (
        "DvbIndexSampleEntry",
        "public constructor covers every field",
    ),
    (
        "DvbSampleGroupDescriptionBox",
        "public constructor covers every field",
    ),
    (
        "DvbSampleToGroupBox",
        "public constructor covers every field",
    ),
    (
        "ESDescriptor",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "Ec3SampleEntry",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "Ec3SpecificBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "EditBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "EditListBox",
        "all fields are public; a literal works outside the crate",
    ),
    ("EncryptionInfoBox", "public constructor covers every field"),
    ("EntityToGroupBox", "public constructor covers every field"),
    (
        "EquirectangularProjectionBox",
        "public constructor covers every field",
    ),
    ("EsIdInc", "public constructor covers every field"),
    (
        "EsdsBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "EventMessageEmptyBox",
        "public constructor covers every field",
    ),
    (
        "EventMessageInstanceBox",
        "public constructor covers every field",
    ),
    (
        "EventMessageSample",
        "public constructor covers every field",
    ),
    (
        "ExtendedHeader",
        "public enum variants are usable outside the crate",
    ),
    (
        "ExtendedLanguageBox",
        "public constructor covers every field",
    ),
    ("ExtendedTypeBox", "public constructor covers every field"),
    ("ExtraDataBox", "public constructor covers every field"),
    (
        "ExtrinsicCameraParametersBox",
        "public constructor covers every field",
    ),
    (
        "FadeTransitionEffectProperty",
        "public constructor covers every field",
    ),
    ("FakeMoov", "type is defined outside this crate"),
    (
        "FdHintEntryChild",
        "public enum variants are usable outside the crate",
    ),
    ("FdHintSampleEntry", "public constructor covers every field"),
    (
        "FdItemInfoExtension",
        "public constructor covers every field",
    ),
    (
        "FdItemInformationBox",
        "public constructor covers every field",
    ),
    ("FdPacketBox", "public constructor covers every field"),
    ("FdSample", "public constructor covers every field"),
    ("FdSessionGroupBox", "public constructor covers every field"),
    ("FecInformationBox", "public constructor covers every field"),
    (
        "Ffv1ConfigurationBox",
        "public constructor covers every field",
    ),
    ("FieldHandlingBox", "public constructor covers every field"),
    ("FilePartitionBox", "public constructor covers every field"),
    (
        "FileTypeBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "FlacSampleEntry",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "FlacSpecificBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "FlashAccessParamsBox",
        "public constructor covers every field",
    ),
    (
        "FlashExposureProperty",
        "public constructor covers every field",
    ),
    ("FocusProperty", "public constructor covers every field"),
    (
        "FragmentRandomAccessBox",
        "public constructor covers every field",
    ),
    (
        "FragmentRunTableBox",
        "public constructor covers every field",
    ),
    (
        "FramePackingInfoBox",
        "public constructor covers every field",
    ),
    ("Framed", "public constructor covers every field"),
    (
        "FullBoxHeader",
        "all fields are public; a literal works outside the crate",
    ),
    ("GainMapMetadata", "public constructor covers every field"),
    ("GammaLevelBox", "public constructor covers every field"),
    (
        "GmhdAtom",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "GminAtom",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "GoProAtom",
        "public enum variants are usable outside the crate",
    ),
    ("Gpmf", "public constructor covers every field"),
    ("GpmfEntry", "public constructor covers every field"),
    ("GridResolutionBox", "public constructor covers every field"),
    ("GroupIdBox", "public constructor covers every field"),
    ("GroupIdToNameBox", "public constructor covers every field"),
    ("GroupsListBox", "public constructor covers every field"),
    (
        "H263DecoderSpecificBox",
        "public constructor covers every field",
    ),
    ("H263SampleEntry", "public constructor covers every field"),
    (
        "HEVCConfigurationBox",
        "public constructor covers every field",
    ),
    (
        "HEVCDecoderConfigurationRecord",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "HEVCSampleEntry",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "HandlerBox",
        "all fields are public; a literal works outside the crate",
    ),
    ("HandlerProperty", "public constructor covers every field"),
    ("Hdlr", "public constructor covers every field"),
    (
        "HeroStereoEyeDescriptionBox",
        "public constructor covers every field",
    ),
    (
        "HevcNalArray",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "HevcNalUnit",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "HintInformationBox",
        "public constructor covers every field",
    ),
    (
        "HintInformationChild",
        "public enum variants are usable outside the crate",
    ),
    (
        "HintMediaHeaderBox",
        "public constructor covers every field",
    ),
    (
        "HintSampleEntry",
        "public enum variants are usable outside the crate",
    ),
    ("HintStatisticsBox", "public constructor covers every field"),
    (
        "HintStatisticsChild",
        "public enum variants are usable outside the crate",
    ),
    (
        "IaConfigurationBox",
        "public constructor covers every field",
    ),
    (
        "IdentifiedMediaDataBox",
        "public constructor covers every field",
    ),
    ("Ilst", "public constructor covers every field"),
    ("IlstItem", "public constructor covers every field"),
    (
        "IlstItemChild",
        "public enum variants are usable outside the crate",
    ),
    ("ImageHeaderBox", "public constructor covers every field"),
    ("ImageMirror", "public constructor covers every field"),
    ("ImageRotation", "public constructor covers every field"),
    ("ImageScaling", "public constructor covers every field"),
    (
        "ImageSpatialExtentsProperty",
        "public constructor covers every field",
    ),
    (
        "IncompleteAudioSampleEntry",
        "public constructor covers every field",
    ),
    (
        "InitialObjectDescriptor",
        "public constructor covers every field",
    ),
    (
        "InitialSampleTimeBox",
        "public constructor covers every field",
    ),
    (
        "IntrinsicCameraParametersBox",
        "public constructor covers every field",
    ),
    ("IroiInfoBox", "public constructor covers every field"),
    ("ItemDataBox", "public constructor covers every field"),
    ("ItemEncryptionBox", "public constructor covers every field"),
    ("ItemInfoBox", "public constructor covers every field"),
    ("ItemInfoEntry", "public constructor covers every field"),
    ("ItemLocationBox", "public constructor covers every field"),
    ("ItemPropertiesBox", "public constructor covers every field"),
    (
        "ItemProperty",
        "public enum variants are usable outside the crate",
    ),
    (
        "ItemPropertyAssociationBox",
        "public constructor covers every field",
    ),
    (
        "ItemPropertyContainerBox",
        "public constructor covers every field",
    ),
    ("ItemProtectionBox", "public constructor covers every field"),
    ("ItemReferenceBox", "public constructor covers every field"),
    (
        "Jp2Box",
        "public enum variants are usable outside the crate",
    ),
    ("Jp2ColourBox", "public constructor covers every field"),
    ("Jp2File", "public constructor covers every field"),
    ("Jp2HeaderBox", "public constructor covers every field"),
    (
        "Jp2HeaderChild",
        "public enum variants are usable outside the crate",
    ),
    (
        "JpegConfigurationProperty",
        "public constructor covers every field",
    ),
    ("Kept", "type is defined outside this crate"),
    (
        "KeyedSampleEncryptionBox",
        "public constructor covers every field",
    ),
    ("Keys", "public constructor covers every field"),
    ("KeywordsBox", "public constructor covers every field"),
    ("KindBox", "public constructor covers every field"),
    ("KmsBox", "public constructor covers every field"),
    (
        "KmsChild",
        "public enum variants are usable outside the crate",
    ),
    (
        "LAvsConfigurationBox",
        "public constructor covers every field",
    ),
    ("LabelBox", "public constructor covers every field"),
    (
        "LayerSelectorProperty",
        "public constructor covers every field",
    ),
    (
        "LevelAssignmentBox",
        "public constructor covers every field",
    ),
    (
        "LibrarySampleGroupEntry",
        "all fields are public; a literal works outside the crate",
    ),
    ("Loci", "public constructor covers every field"),
    ("LoudnessBox", "public constructor covers every field"),
    (
        "MHADecoderConfigurationRecord",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "MaskConfigurationProperty",
        "public constructor covers every field",
    ),
    (
        "MasteringDisplayColourVolume",
        "all fields are public; a literal works outside the crate",
    ),
    ("MaxrBox", "public constructor covers every field"),
    (
        "MediaBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "MediaClassificationBox",
        "public constructor covers every field",
    ),
    (
        "MediaDataBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "MediaHeaderBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "MediaInformationBox",
        "all fields are public; a literal works outside the crate",
    ),
    ("MediaRatingBox", "public constructor covers every field"),
    ("MeshProjectionBox", "public constructor covers every field"),
    ("Meta", "public constructor covers every field"),
    (
        "MetaChild",
        "public enum variants are usable outside the crate",
    ),
    ("MetadataKeyBox", "public constructor covers every field"),
    (
        "MetadataKeyDeclarationBox",
        "public constructor covers every field",
    ),
    (
        "MetadataKeyTableBox",
        "public constructor covers every field",
    ),
    ("MetadataLocaleBox", "public constructor covers every field"),
    ("MetadataSetupBox", "public constructor covers every field"),
    (
        "MhaSampleEntry",
        "all fields are public; a literal works outside the crate",
    ),
    ("MimeBox", "public constructor covers every field"),
    ("MjpegSampleEntry", "public constructor covers every field"),
    ("MlpSpecificBox", "public constructor covers every field"),
    (
        "ModificationTimeProperty",
        "public constructor covers every field",
    ),
    (
        "MovieBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "MovieExtendsBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "MovieExtendsHeaderBox",
        "public constructor covers every field",
    ),
    (
        "MovieFragmentBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "MovieFragmentHeaderBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "MovieFragmentRandomAccessBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "MovieFragmentRandomAccessOffsetBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "MovieHeaderBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "Mp4AudioEnhancementSampleEntry",
        "public constructor covers every field",
    ),
    (
        "Mp4aSampleEntry",
        "all fields are public; a literal works outside the crate",
    ),
    ("Mp4sSampleEntry", "public constructor covers every field"),
    (
        "Mp4vSampleEntry",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "Mpeg2TsEntryChild",
        "public enum variants are usable outside the crate",
    ),
    (
        "Mpeg2TsHintSampleEntry",
        "public constructor covers every field",
    ),
    (
        "Mpeg4ExtensionDescriptorsBox",
        "public constructor covers every field",
    ),
    (
        "MultiviewGroupRelationBox",
        "public constructor covers every field",
    ),
    (
        "MultiviewInformationBox",
        "public constructor covers every field",
    ),
    (
        "MultiviewSceneInfoBox",
        "public constructor covers every field",
    ),
    (
        "MutableDrmChild",
        "public enum variants are usable outside the crate",
    ),
    (
        "MutableDrmInformationBox",
        "public constructor covers every field",
    ),
    (
        "MvdDepthResolutionBox",
        "public constructor covers every field",
    ),
    (
        "NaluEntryBox",
        "public enum variants are usable outside the crate",
    ),
    (
        "NaluVideoSampleEntry",
        "public constructor covers every field",
    ),
    (
        "NominalDiffuseWhiteProperty",
        "public constructor covers every field",
    ),
    (
        "NullMediaHeaderBox",
        "public constructor covers every field",
    ),
    ("ObjectDescriptor", "public constructor covers every field"),
    (
        "ObjectDescriptorBox",
        "public constructor covers every field",
    ),
    (
        "ObjectDescriptorMember",
        "public enum variants are usable outside the crate",
    ),
    (
        "OpaqueBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "OpaqueChild",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "OperatingPointSelectorProperty",
        "public constructor covers every field",
    ),
    (
        "OperatingPointsInformationProperty",
        "public constructor covers every field",
    ),
    (
        "OperatingPointsRecord",
        "public constructor covers every field",
    ),
    (
        "OpusSampleEntry",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "OpusSpecificBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "OrientationInformationBox",
        "public constructor covers every field",
    ),
    (
        "OriginalFileTypeBox",
        "public constructor covers every field",
    ),
    (
        "OriginalFormatBox",
        "all fields are public; a literal works outside the crate",
    ),
    ("PaddingBitsBox", "public constructor covers every field"),
    ("PaletteBox", "public constructor covers every field"),
    ("PanoramaProperty", "public constructor covers every field"),
    (
        "PartialSyncSampleBox",
        "public constructor covers every field",
    ),
    ("PartitionEntryBox", "public constructor covers every field"),
    ("PaytBox", "public constructor covers every field"),
    ("PcmConfigBox", "public constructor covers every field"),
    (
        "PiffProtectionSystemHeaderBox",
        "public constructor covers every field",
    ),
    (
        "PiffSampleEncryptionBox",
        "public constructor covers every field",
    ),
    (
        "PiffTrackEncryptionBox",
        "public constructor covers every field",
    ),
    (
        "PixelAspectRatioBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "PixelInformationProperty",
        "public constructor covers every field",
    ),
    ("PlainCodecEntry", "public constructor covers every field"),
    ("PreloadBox", "public constructor covers every field"),
    ("PrimaryItemBox", "public constructor covers every field"),
    (
        "PriorityAssignmentBox",
        "public constructor covers every field",
    ),
    (
        "ProducerReferenceTimeBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "ProfileLevelAttribute",
        "public constructor covers every field",
    ),
    (
        "ProgressiveDerivedImageItemInformationProperty",
        "public constructor covers every field",
    ),
    (
        "ProgressiveDownloadInfoBox",
        "public constructor covers every field",
    ),
    ("ProjectionBox", "public constructor covers every field"),
    (
        "ProjectionChild",
        "public enum variants are usable outside the crate",
    ),
    (
        "ProjectionHeaderBox",
        "public constructor covers every field",
    ),
    (
        "ProtectionSchemeInfoBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "ProtectionSystemSpecificHeaderBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "QuickTimeVideoEntry",
        "public constructor covers every field",
    ),
    ("ReceivedCsrcBox", "public constructor covers every field"),
    ("ReceivedSsrcBox", "public constructor covers every field"),
    (
        "RectangularViewArray",
        "public constructor covers every field",
    ),
    (
        "RedundantSampleOriginalTimingBox",
        "public constructor covers every field",
    ),
    (
        "ReferenceViewingEnvironmentProperty",
        "public constructor covers every field",
    ),
    ("RegionItem", "public constructor covers every field"),
    ("RegionSampleEntry", "public constructor covers every field"),
    (
        "RegionTrackConfigBox",
        "public constructor covers every field",
    ),
    (
        "RelativeLocationProperty",
        "public constructor covers every field",
    ),
    (
        "RequiredBoxTypesBox",
        "public constructor covers every field",
    ),
    (
        "RequiredReferenceTypesProperty",
        "public constructor covers every field",
    ),
    ("ResolutionBox", "public constructor covers every field"),
    (
        "ResolutionChild",
        "public enum variants are usable outside the crate",
    ),
    (
        "RestrictedAudioSampleEntry",
        "public constructor covers every field",
    ),
    (
        "RestrictedSchemeInfoBox",
        "public constructor covers every field",
    ),
    (
        "RestrictedVideoSampleEntry",
        "public constructor covers every field",
    ),
    ("RightsObjectBox", "public constructor covers every field"),
    (
        "RolloverCounterBox",
        "public constructor covers every field",
    ),
    (
        "RtpEntryChild",
        "public enum variants are usable outside the crate",
    ),
    ("RtpHdrExtBox", "public constructor covers every field"),
    (
        "RtpHintInformation",
        "public constructor covers every field",
    ),
    ("RtpSample", "public constructor covers every field"),
    ("RtpSampleEntry", "public constructor covers every field"),
    ("RtpoOffsetBox", "public constructor covers every field"),
    (
        "SLConfigDescriptor",
        "all fields are public; a literal works outside the crate",
    ),
    ("SaltBox", "public constructor covers every field"),
    (
        "SampleAuxInfoOffsetsBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "SampleAuxInfoSizesBox",
        "public constructor covers every field",
    ),
    (
        "SampleDependencyBox",
        "public constructor covers every field",
    ),
    (
        "SampleDependencyTypeBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "SampleDescriptionBox",
        "public constructor covers every field",
    ),
    (
        "SampleEncryptionBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "SampleEncryptionGroupEntry",
        "public constructor covers every field",
    ),
    (
        "SampleEntryVariant",
        "public enum variants are usable outside the crate",
    ),
    ("SampleFormatBox", "public constructor covers every field"),
    (
        "SampleGroupDescriptionBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "SamplePackingInformationBox",
        "public constructor covers every field",
    ),
    ("SampleSizeBox", "public constructor covers every field"),
    (
        "SampleTableBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "SampleToChunkBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "SampleToGroupBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "SamplingRateBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "ScalableConfigurationBox",
        "public constructor covers every field",
    ),
    (
        "ScalableEntryBox",
        "public enum variants are usable outside the crate",
    ),
    (
        "SceneConfigurationBox",
        "public constructor covers every field",
    ),
    ("SchemeIdListBox", "public constructor covers every field"),
    (
        "SchemeInformationBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "SchemeTypeBox",
        "all fields are public; a literal works outside the crate",
    ),
    ("ScopedBox", "type is defined outside this crate"),
    (
        "ScrambleSchemeInfoBox",
        "public constructor covers every field",
    ),
    (
        "SdpHintInformation",
        "public constructor covers every field",
    ),
    ("SegmentIndexBox", "public constructor covers every field"),
    (
        "SegmentRunTableBox",
        "public constructor covers every field",
    ),
    (
        "SegmentTypeBox",
        "all fields are public; a literal works outside the crate",
    ),
    ("SeiInformationBox", "public constructor covers every field"),
    (
        "SensorBadPixelsMapBox",
        "public constructor covers every field",
    ),
    (
        "ServiceProtectionDescriptionBox",
        "public constructor covers every field",
    ),
    (
        "ShadowSyncSampleBox",
        "public constructor covers every field",
    ),
    ("SignatureBox", "public constructor covers every field"),
    (
        "SignificantBitsBox",
        "public constructor covers every field",
    ),
    (
        "SingleStreamProperty",
        "public constructor covers every field",
    ),
    (
        "SoundEntry",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "SoundMediaHeaderBox",
        "all fields are public; a literal works outside the crate",
    ),
    ("SpeechSampleEntry", "public constructor covers every field"),
    ("SpeechSpecificBox", "public constructor covers every field"),
    (
        "SphericalChild",
        "public enum variants are usable outside the crate",
    ),
    ("SphericalVideoBox", "public constructor covers every field"),
    (
        "SphericalVideoHeaderBox",
        "public constructor covers every field",
    ),
    (
        "SplitTransitionEffectProperty",
        "public constructor covers every field",
    ),
    ("SrmBox", "public constructor covers every field"),
    ("SrmContainerBox", "public constructor covers every field"),
    ("SrtpProcessBox", "public constructor covers every field"),
    (
        "SrtpProcessChild",
        "public enum variants are usable outside the crate",
    ),
    (
        "StereoAggressorsProperty",
        "public constructor covers every field",
    ),
    ("StereoVideoBox", "public constructor covers every field"),
    ("StereoViewBox", "public constructor covers every field"),
    (
        "StereoViewInformationBox",
        "public constructor covers every field",
    ),
    ("Stereoscopic3dBox", "public constructor covers every field"),
    (
        "SubSampleInformationBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "SubSampleInformationBoxV2",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "SubSampleReferenceTableBox",
        "all fields are public; a literal works outside the crate",
    ),
    ("SubTrackBox", "public constructor covers every field"),
    (
        "SubTrackDefinitionBox",
        "public constructor covers every field",
    ),
    (
        "SubTrackInformationBox",
        "public constructor covers every field",
    ),
    (
        "SubTrackSampleGroupBox",
        "public constructor covers every field",
    ),
    (
        "SubsegmentIndexBox",
        "public constructor covers every field",
    ),
    (
        "SubtitleMediaHeaderBox",
        "public constructor covers every field",
    ),
    (
        "SuggestedTimeDisplayDurationProperty",
        "public constructor covers every field",
    ),
    (
        "SuggestedTransitionPeriodProperty",
        "public constructor covers every field",
    ),
    (
        "SyncSampleBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "TargetOutputLayerSetProperty",
        "public constructor covers every field",
    ),
    (
        "TcmiAtom",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "TemporalLayerEntry",
        "public constructor covers every field",
    ),
    ("TextConfigBox", "public constructor covers every field"),
    (
        "TextMediaInformationAtom",
        "public constructor covers every field",
    ),
    (
        "TextMetaDataSampleEntry",
        "public constructor covers every field",
    ),
    ("TextSample", "public constructor covers every field"),
    ("TextSampleEntry", "public constructor covers every field"),
    (
        "TextSubtitleSampleEntry",
        "public constructor covers every field",
    ),
    ("TfrfBox", "public constructor covers every field"),
    ("TfxdBox", "public constructor covers every field"),
    (
        "ThreeGppAudioEntry",
        "public constructor covers every field",
    ),
    (
        "ThreeGppSimpleEntry",
        "public constructor covers every field",
    ),
    ("ThumbnailBox", "public constructor covers every field"),
    (
        "TimeToSampleBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "TimecodeEntry",
        "all fields are public; a literal works outside the crate",
    ),
    ("TimescaleEntryBox", "public constructor covers every field"),
    (
        "TimestampSynchronyBox",
        "public constructor covers every field",
    ),
    (
        "TrackApertureModeDimensionsBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "TrackBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "TrackEncryptionBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "TrackExtendsBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "TrackExtensionPropertiesBox",
        "public constructor covers every field",
    ),
    (
        "TrackFragmentAdjustmentBox",
        "public constructor covers every field",
    ),
    (
        "TrackFragmentBaseMediaDecodeTimeBox",
        "public constructor covers every field",
    ),
    (
        "TrackFragmentBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "TrackFragmentHeaderBox",
        "public constructor covers every field",
    ),
    (
        "TrackFragmentMediaAdjustmentBox",
        "public constructor covers every field",
    ),
    (
        "TrackFragmentRandomAccessBox",
        "public constructor covers every field",
    ),
    (
        "TrackFragmentRunBox",
        "public constructor covers every field",
    ),
    ("TrackGroupBox", "public constructor covers every field"),
    (
        "TrackHeaderBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "TrackReferenceBox",
        "all fields are public; a literal works outside the crate",
    ),
    ("TrackSelectionBox", "public constructor covers every field"),
    ("TrackTypeBox", "public constructor covers every field"),
    (
        "TransactionTrackingBox",
        "public constructor covers every field",
    ),
    (
        "TranscodingInfoBox",
        "public constructor covers every field",
    ),
    (
        "TransformSampleEntry",
        "public constructor covers every field",
    ),
    ("TrickPlayBox", "public constructor covers every field"),
    ("TsTimingBox", "public constructor covers every field"),
    (
        "TypeCombinationBox",
        "public constructor covers every field",
    ),
    ("Udta", "public constructor covers every field"),
    (
        "UdtaChild",
        "public enum variants are usable outside the crate",
    ),
    ("UdtaText", "public constructor covers every field"),
    (
        "UncompressedFrameConfigBox",
        "public constructor covers every field",
    ),
    (
        "UncompressedVideoSampleEntry",
        "public constructor covers every field",
    ),
    (
        "UncvEntryChild",
        "public enum variants are usable outside the crate",
    ),
    (
        "UncvProperty",
        "public enum variants are usable outside the crate",
    ),
    ("UriBox", "public constructor covers every field"),
    ("UriInitBox", "public constructor covers every field"),
    (
        "UriMetaDataSampleEntry",
        "public constructor covers every field",
    ),
    ("UriUserDataBox", "public constructor covers every field"),
    (
        "UserDescriptionProperty",
        "public constructor covers every field",
    ),
    ("UserRatingBox", "public constructor covers every field"),
    ("UuidBox", "type is defined outside this crate"),
    ("UuidInfoBox", "public constructor covers every field"),
    (
        "UuidInfoChild",
        "public enum variants are usable outside the crate",
    ),
    ("UuidListBox", "public constructor covers every field"),
    (
        "VVCSampleEntry",
        "all fields are public; a literal works outside the crate",
    ),
    ("Vc1SpecificBox", "public constructor covers every field"),
    ("Vendor", "type is defined outside this crate"),
    ("VendorBox", "type is defined outside this crate"),
    (
        "VideoExtendedUsageBox",
        "public constructor covers every field",
    ),
    (
        "VideoMediaHeaderBox",
        "all fields are public; a literal works outside the crate",
    ),
    ("ViewArrayOrder", "public constructor covers every field"),
    ("ViewIdentifierBox", "public constructor covers every field"),
    ("ViewPriorityBox", "public constructor covers every field"),
    ("VisualCodecEntry", "public constructor covers every field"),
    ("VisualLrapEntry", "public constructor covers every field"),
    (
        "VolumetricVisualMediaHeaderBox",
        "public constructor covers every field",
    ),
    ("Vp8SampleEntry", "public constructor covers every field"),
    (
        "Vp9ConfigurationBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "Vp9SampleEntry",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "VpContentLightLevelBox",
        "public constructor covers every field",
    ),
    (
        "VpMasteringDisplayMetadataBox",
        "public constructor covers every field",
    ),
    ("VttCueBox", "public constructor covers every field"),
    (
        "VttEmptyCueBox",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "VvcConfigurationBox",
        "public constructor covers every field",
    ),
    (
        "VvcDecoderConfigurationRecord",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "WaveAtom",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "WhiteBalanceProperty",
        "public constructor covers every field",
    ),
    ("WideAtom", "public constructor covers every field"),
    (
        "WipeTransitionEffectProperty",
        "public constructor covers every field",
    ),
    (
        "WvttSampleBox",
        "public enum variants are usable outside the crate",
    ),
    (
        "WvttSampleEntry",
        "all fields are public; a literal works outside the crate",
    ),
    ("XmlBox", "public constructor covers every field"),
    (
        "XmlMetaDataSampleEntry",
        "public constructor covers every field",
    ),
    (
        "XmlSubtitleSampleEntry",
        "all fields are public; a literal works outside the crate",
    ),
    (
        "ZoomTransitionEffectProperty",
        "public constructor covers every field",
    ),
];
