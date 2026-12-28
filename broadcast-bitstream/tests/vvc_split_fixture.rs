//! Cutting a real H.266 Annex B stream into coded pictures without access unit
//! delimiters (ITU-T H.266 §7.4.2.4.3, §7.4.2.4.4).

use broadcast_bitstream::Findings;
use broadcast_bitstream::annexb::{
    annexb_to_length_prefixed, iter_annexb_nals, iter_length_prefixed_nals,
};
use broadcast_bitstream::au::split_access_units;
use broadcast_bitstream::nal::{NalCodec, nal_unit_type};

fn samples_of_vvc_frag() -> Vec<Vec<u8>> {
    let bytes = test_fixtures::read("mp4/frag/vvc.frag.mp4");
    let media =
        test_harness::collect::media_from_mp4(&bytes, test_harness::collect::CollectMode::Seekable)
            .expect("demux mp4/frag/vvc.frag.mp4");
    media.tracks[0]
        .samples
        .iter()
        .map(|s| s.data.to_vec())
        .collect()
}

#[test]
fn vvc_stream_without_auds_splits_into_the_coded_pictures_of_the_file() {
    let samples = samples_of_vvc_frag();
    assert!(samples.len() > 1);
    let mut annexb = Vec::new();
    let mut nals = 0usize;
    for sample in &samples {
        for nal in iter_length_prefixed_nals(sample).expect("length-prefixed NALs") {
            annexb.extend_from_slice(&[0, 0, 0, 1]);
            annexb.extend_from_slice(nal);
            nals += 1;
            assert_ne!(
                nal_unit_type(NalCodec::Vvc, nal),
                Some(20),
                "the fixture carries no access unit delimiter"
            );
        }
    }
    let aus = split_access_units(NalCodec::Vvc, &annexb, &mut Findings::new());
    assert_eq!(
        aus.len(),
        samples.len(),
        "one access unit per coded picture"
    );
    assert_eq!(iter_annexb_nals(&aus.concat()).count(), nals);
    for (index, (au, sample)) in aus.iter().zip(&samples).enumerate() {
        assert_eq!(
            &annexb_to_length_prefixed(au),
            sample,
            "access unit {index} is the sample of the file"
        );
    }
}
