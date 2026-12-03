#![no_main]

use broadcast_core::{Parse, Serialize};
use libfuzzer_sys::fuzz_target;

// The #4258 lane g4 codec bindings and metadata boxes (Spherical Video V2,
// the VP binding's SmDm/CoLL and vp08, FFV1/glbl, IAMF, DTS-UHD, VC-1,
// TrueHD, PCM and the ISO/IEC 23001-18 event track), reached from one
// selector byte. Anything that parses must write back byte for byte.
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

fuzz_target!(|data: &[u8]| {
    let Some((&selector, body)) = data.split_first() else {
        return;
    };
    use isobmff::{dts_uhd, event_track, ffv1, iamf, pcm, spherical, truehd, vc1, vp_codec};
    match selector % 14 {
        0 => {
            trip::<spherical::SphericalVideoBox>(&boxed(b"sv3d", body));
            trip::<spherical::Stereoscopic3dBox>(&boxed(b"st3d", body));
        }
        1 => {
            trip::<spherical::ProjectionBox>(&boxed(b"proj", body));
            trip::<spherical::MeshProjectionBox>(&boxed(b"mshp", body));
            trip::<spherical::SphericalVideoHeaderBox>(&boxed(b"svhd", body));
        }
        2 => {
            trip::<vp_codec::VpMasteringDisplayMetadataBox>(&boxed(b"SmDm", body));
            trip::<vp_codec::VpContentLightLevelBox>(&boxed(b"CoLL", body));
            trip::<vp_codec::Vp8SampleEntry>(&boxed(b"vp08", body));
        }
        3 => {
            trip::<ffv1::Ffv1ConfigurationBox>(&boxed(b"glbl", body));
            trip::<ffv1::Ffv1SampleEntry>(&boxed(b"FFV1", body));
        }
        4 => {
            trip::<iamf::IaConfigurationBox>(&boxed(b"iacb", body));
            trip::<iamf::IaSampleEntry>(&boxed(b"iamf", body));
        }
        5 => {
            trip::<dts_uhd::DtsUhdSpecificBox>(&boxed(b"udts", body));
            trip::<dts_uhd::DtsUhdSampleEntry>(&boxed(b"dtsx", body));
        }
        6 => {
            trip::<vc1::Vc1SpecificBox>(&boxed(b"dvc1", body));
            trip::<vc1::Vc1SampleEntry>(&boxed(b"vc-1", body));
        }
        7 => {
            trip::<truehd::MlpSpecificBox>(&boxed(b"dmlp", body));
            trip::<truehd::MlpSampleEntry>(&boxed(b"mlpa", body));
        }
        8 => {
            trip::<pcm::PcmConfigBox>(&boxed(b"pcmC", body));
            trip::<pcm::PcmSampleEntry>(&boxed(b"ipcm", body));
        }
        9 => {
            trip::<event_track::SchemeIdListBox>(&boxed(b"silb", body));
            trip::<event_track::EventMessageSampleEntry>(&boxed(b"evte", body));
        }
        10 => {
            trip::<event_track::EventMessageInstanceBox>(&boxed(b"emib", body));
            trip::<event_track::EventMessageEmptyBox>(&boxed(b"emeb", body));
        }
        11 => trip::<event_track::EventMessageSample>(body),
        12 => {
            if let Ok(hvcc) = isobmff::HEVCConfigurationBox::parse_body(body) {
                let mut out = vec![0u8; hvcc.serialized_len()];
                let n = hvcc
                    .serialize_into(&mut out)
                    .expect("a parsed hvcC serializes");
                assert_eq!(&out[..n], &boxed(b"hvcC", body)[..]);
            }
        }
        _ => {
            if body.len() == 3 {
                trip::<isobmff::Ac3SpecificBox>(body);
            }
            trip::<isobmff::Ec3SpecificBox>(body);
        }
    }
});
