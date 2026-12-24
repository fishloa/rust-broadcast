#![no_main]

#[path = "../support/isobmff_limits.rs"]
mod isobmff_limits;

use broadcast_core::{Parse, ParseWith, Serialize};
use libfuzzer_sys::fuzz_target;

// The registered-code families typed from the DVB File Format, OMA DRM DCF,
// DECE CFF, JP2 and ISO/IEC 23001-17 texts, reached from one selector byte.
// A count or length read from the body must never drive an allocation or an
// out-of-bounds read, and anything that parses must write back byte for byte.
fn boxed(fourcc: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&((8 + body.len()) as u32).to_be_bytes());
    out.extend_from_slice(fourcc);
    out.extend_from_slice(body);
    out
}

fn trip<T>(bytes: &[u8])
where
    T: for<'a> Parse<'a, Error = isobmff::Error> + Serialize<Error = isobmff::Error>,
{
    if let Ok(value) = T::parse(bytes) {
        let mut out = vec![0u8; value.serialized_len()];
        let n = value
            .serialize_into(&mut out)
            .expect("a parsed box serializes");
        assert_eq!(&out[..n], bytes, "a parsed box writes back to its bytes");
    }
}

fn trip_with<T>(bytes: &[u8])
where
    T: for<'a> ParseWith<'a, Limits = isobmff::Limits, Error = isobmff::Error>
        + Serialize<Error = isobmff::Error>,
{
    if let Ok(value) = T::parse_with(bytes, &isobmff_limits::base()) {
        let mut out = vec![0u8; value.serialized_len()];
        let n = value
            .serialize_into(&mut out)
            .expect("a parsed box serializes");
        assert_eq!(&out[..n], bytes, "a parsed box writes back to its bytes");
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((&selector, body)) = data.split_first() else {
        return;
    };
    use isobmff::{dece, dvb_file as dvb, jp2, oma_drm as oma, uncv};
    match selector % 20 {
        0 => {
            trip::<dvb::DvbSampleToGroupBox>(&boxed(b"dstg", body));
            trip::<dvb::DvbSampleGroupDescriptionBox>(&boxed(b"dsgd", body));
        }
        1 => {
            trip::<dvb::SrmContainerBox>(&boxed(b"srmc", body));
            trip::<dvb::DvbIndexSampleEntry>(&boxed(b"ixse", body));
            trip::<dvb::DvbIndexSampleEntry>(&boxed(b"mlix", body));
        }
        2 => {
            trip::<oma::CommonHeadersBox>(&boxed(b"ohdr", body));
            trip::<oma::KmsBox>(&boxed(b"odkm", body));
        }
        3 => {
            trip_with::<oma::ContainerBox>(&boxed(b"odrm", body));
            trip::<oma::MutableDrmInformationBox>(&boxed(b"mdri", body));
            trip_with::<oma::DiscreteHeadersBox>(&boxed(b"odhe", body));
        }
        4 => {
            trip::<dece::ContentInformationBox>(&boxed(b"coin", body));
            trip::<dece::AssetInformationBox>(&boxed(b"ainf", body));
        }
        5 => {
            trip::<dece::AvcNalBox>(&boxed(b"avcn", body));
            trip::<dece::TrickPlayBox>(&boxed(b"trik", body));
            trip::<dece::BaseLocationBox>(&boxed(b"bloc", body));
        }
        6 => trip::<jp2::Jp2File>(body),
        7 => {
            trip::<jp2::Jp2HeaderBox>(&boxed(b"jp2h", body));
            trip::<jp2::PaletteBox>(&boxed(b"pclr", body));
            trip::<jp2::UuidInfoBox>(&boxed(b"uinf", body));
        }
        8 => {
            trip::<uncv::ComponentDefinitionBox>(&boxed(b"cmpd", body));
            trip::<uncv::UncompressedFrameConfigBox>(&boxed(b"uncC", body));
        }
        9 => {
            trip::<uncv::ComponentPaletteBox>(&boxed(b"cpal", body));
            trip::<uncv::ComponentPatternBox>(&boxed(b"cpat", body));
            trip::<uncv::SensorBadPixelsMapBox>(&boxed(b"sbpm", body));
        }
        10 => trip::<uncv::UncompressedVideoSampleEntry>(&boxed(b"uncv", body)),
        11 => {
            use isobmff::nalu_scalable as ns;
            trip::<ns::ScalableConfigurationBox>(&boxed(b"svcC", body));
            trip::<ns::ScalableConfigurationBox>(&boxed(b"mvcC", body));
            trip::<ns::PriorityAssignmentBox>(&boxed(b"svcP", body));
            trip::<ns::PriorityAssignmentBox>(&boxed(b"mvcP", body));
            trip::<ns::ViewIdentifierBox>(&boxed(b"vwid", body));
            trip::<ns::IntrinsicCameraParametersBox>(&boxed(b"icam", body));
            trip::<ns::ExtrinsicCameraParametersBox>(&boxed(b"ecam", body));
        }
        12 => {
            use isobmff::nalu_scalable as ns;
            trip::<ns::SeiInformationBox>(&boxed(b"seii", body));
            trip::<ns::IroiInfoBox>(&boxed(b"iroi", body));
            trip::<ns::SampleDependencyBox>(&boxed(b"sdep", body));
            trip::<ns::ViewPriorityBox>(&boxed(b"vipr", body));
            trip::<ns::MultiviewGroupRelationBox>(&boxed(b"swtc", body));
            trip::<ns::MvdDepthResolutionBox>(&boxed(b"3dpr", body));
        }
        13 => {
            use isobmff::nalu_scalable as ns;
            trip::<ns::SvcSubTrackLayerBox>(&boxed(b"sstl", body));
            trip::<ns::MvcSubTrackViewBox>(&boxed(b"mstv", body));
            trip::<ns::MvcSubTrackMultiviewGroupBox>(&boxed(b"stmg", body));
            trip::<ns::SubTrackTierBox>(&boxed(b"stti", body));
            trip::<ns::TileSubTrackGroupBox>(&boxed(b"tstb", body));
        }
        14 => {
            use isobmff::operating_points as op;
            trip::<op::OperatingPointsInformationProperty>(&boxed(b"oinf", body));
            trip::<op::OperatingPointsRecord>(body);
        }
        16 => {
            use isobmff::threegpp::{MediaClassificationBox, MediaRatingBox};
            if let Ok(rtng) = MediaRatingBox::parse_body(body) {
                let mut out = vec![0u8; rtng.serialized_len()];
                let n = rtng
                    .serialize_into(&mut out)
                    .expect("a parsed rtng serializes");
                assert_eq!(&out[..n], &boxed(b"rtng", body)[..]);
            }
            if let Ok(clsf) = MediaClassificationBox::parse_body(body) {
                let mut out = vec![0u8; clsf.serialized_len()];
                let n = clsf
                    .serialize_into(&mut out)
                    .expect("a parsed clsf serializes");
                assert_eq!(&out[..n], &boxed(b"clsf", body)[..]);
            }
        }
        17 => {
            use isobmff::jxl as jx;
            trip::<jx::SignatureBox>(&boxed(b"JXL ", body));
            trip::<jx::LevelBox>(&boxed(b"jxll", body));
            trip::<jx::CodestreamBox>(&boxed(b"jxlc", body));
            trip::<jx::PartBox>(&boxed(b"jxlp", body));
            trip::<jx::FrameIndexBox>(&boxed(b"jxli", body));
            trip::<jx::ReconstructionBox>(&boxed(b"jbrd", body));
            trip::<jx::BrotliBox>(&boxed(b"brob", body));
            trip::<jx::GainMapBox>(&boxed(b"jhgm", body));
            trip::<jx::ExifBox>(&boxed(b"Exif", body));
            trip::<jx::JxlFile>(body);
            if let Ok(file) = jx::JxlFile::parse(body) {
                let _ = file.assemble_codestream();
            }
        }
        18 => {
            use isobmff::camm;
            trip::<camm::CammSample>(body);
            trip::<camm::CameraMotionMetadataSampleEntry>(&boxed(b"camm", body));
        }
        19 => {
            use isobmff::j2k;
            trip::<j2k::J2kLayersBox>(&boxed(b"j2kL", body));
            trip::<j2k::J2kHeaderBox>(&boxed(b"j2kH", body));
            trip::<j2k::J2kPrefixBox>(&boxed(b"j2kP", body));
            trip::<j2k::J2kSampleEntry>(&boxed(b"j2ki", body));
        }
        _ => {
            let _ = isobmff::image::ItemProperty::parse_box(body);
            let _ = isobmff::image::ItemProperty::parse_box(body);
        }
    }
});
