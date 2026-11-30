//! The random-access-point classification of real captures: the committed
//! transport streams' own access units, rebuilt into the canonical
//! 4-byte-length-prefixed form the classifier reads.

use broadcast_bitstream::annexb::iter_annexb_nals;
use broadcast_bitstream::nal::{NalCodec, RapKind, is_leading_picture, rap_kind_of_access_unit};
mod support;

use support::pes_payloads;

/// A capture whose video PID carries `codec` NAL units, its access units in
/// Annex B form (one per access-unit delimiter or, without delimiters, the
/// first `wanted` coded slices).
fn video_es(rel: &str, codec: NalCodec) -> Vec<u8> {
    let file = test_fixtures::read(rel);
    pes_payloads(&file)
        .into_values()
        .find(|es| {
            iter_annexb_nals(es)
                .any(|nal| broadcast_bitstream::nal_unit_type(codec, nal).is_some_and(|t| t <= 9))
        })
        .unwrap_or_else(|| panic!("{rel}: a {codec:?} video PES payload"))
}

fn idr() -> Vec<u8> {
    vec![0x65, 0x88, 0x84, 0x80]
}

fn non_idr_slice(header: u8) -> Vec<u8> {
    vec![header, 0x98, 0x80]
}

/// The Annex B form of `nals`: a 4-byte start code before each.
fn annexb(nals: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for nal in nals {
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
    }
    out
}

/// Rebuild `au` (Annex B) as a canonical 4-byte length-prefixed buffer.
fn canonical(au: &[u8]) -> Vec<u8> {
    let nals: Vec<&[u8]> = iter_annexb_nals(au).collect();
    length_prefixed(&nals)
}

fn length_prefixed(nals: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for nal in nals {
        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        out.extend_from_slice(nal);
    }
    out
}

#[test]
fn an_avc_idr_access_unit_opens_on_an_idr() {
    let sps = [0x67u8, 0x42, 0x00, 0x1E];
    let idr = idr();
    let aus = [
        (annexb(&[&sps[..], &idr[..]]), Some(RapKind::Idr)),
        (annexb(&[&idr[..]]), Some(RapKind::Idr)),
    ];
    for (au, want) in aus {
        assert_eq!(
            rap_kind_of_access_unit(NalCodec::Avc, &canonical(&au)),
            want
        );
    }
}

#[test]
fn an_avc_sps_and_i_slice_without_idr_is_the_sps_intra_fallback() {
    let sps = [0x67u8, 0x42, 0x00, 0x1E];
    // 0x61 = nal_ref_idc 3, type 1 (non-IDR); first_mb 1, slice_type 2 (I).
    let i_slice = [0x61u8, 0x88, 0x80];
    let au = annexb(&[&sps[..], &i_slice[..]]);
    assert_eq!(
        rap_kind_of_access_unit(NalCodec::Avc, &canonical(&au)),
        Some(RapKind::SpsIntra)
    );
    // Without the SPS the same slice opens no random-access point.
    let au = annexb(&[&i_slice[..]]);
    assert_eq!(
        rap_kind_of_access_unit(NalCodec::Avc, &canonical(&au)),
        None
    );
}

#[test]
fn a_recovery_point_sei_is_read_with_its_fields() {
    // payloadType 6, payloadSize 3: ue(3) = 00100, exact 1, broken 0, 2 bits.
    let sei = [0x06u8, 0x06, 0x03, 0b0010_0100, 0b0000_0000, 0x80];
    let aus = length_prefixed(&[&sei[..], &non_idr_slice(0x41)[..]]);
    let Some(RapKind::RecoveryPoint(point)) = rap_kind_of_access_unit(NalCodec::Avc, &aus) else {
        panic!("a recovery point");
    };
    assert_eq!(point.recovery_frame_cnt(), 3);
    assert!(point.exact_match());
    assert!(!point.broken_link());
}

#[test]
fn hevc_irap_types_map_to_their_kinds() {
    let cases = [
        (19u8, Some(RapKind::Idr)),
        (20, Some(RapKind::Idr)),
        (21, Some(RapKind::Cra)),
        (16, Some(RapKind::Bla)),
        (17, Some(RapKind::Bla)),
        (18, Some(RapKind::Bla)),
        (22, None),
        (23, None),
        (1, None),
    ];
    for (nal_type, want) in cases {
        let nal = [nal_type << 1, 0x01, 0x00, 0x80];
        let au = length_prefixed(&[&nal[..]]);
        assert_eq!(
            rap_kind_of_access_unit(NalCodec::Hevc, &au),
            want,
            "type {nal_type}"
        );
    }
}

#[test]
fn vvc_irap_types_map_to_their_kinds() {
    let cases = [
        (7u8, Some(RapKind::Idr)),
        (8, Some(RapKind::Idr)),
        (9, Some(RapKind::Cra)),
    ];
    for (nal_type, want) in cases {
        let nal = [0x00, nal_type << 3, 0x00, 0x80];
        let au = length_prefixed(&[&nal[..]]);
        assert_eq!(
            rap_kind_of_access_unit(NalCodec::Vvc, &au),
            want,
            "type {nal_type}"
        );
    }
}

/// Real H.264 open-GOP capture: its pictures classify as recovery points or
/// the SPS+I fallback — never as an IDR it does not carry.
#[test]
fn a_real_open_gop_capture_classifies_its_pictures() {
    let es = video_es("ts/gulli-opengop.ts", NalCodec::Avc);
    let nals: Vec<&[u8]> = iter_annexb_nals(&es).collect();
    assert!(
        !nals
            .iter()
            .any(|nal| broadcast_bitstream::nal_unit_type(NalCodec::Avc, nal) == Some(5)),
        "the capture has no IDR"
    );
    let mut recovery_points = 0usize;
    let mut fallbacks = 0usize;
    for pair in nals.windows(2) {
        let au = annexb(pair);
        match rap_kind_of_access_unit(NalCodec::Avc, &canonical(&au)) {
            Some(RapKind::RecoveryPoint(point)) => {
                assert!(
                    !point.broken_link() || point.exact_match(),
                    "consistent flags"
                );
                recovery_points += 1;
            }
            Some(RapKind::SpsIntra) => fallbacks += 1,
            Some(other) => panic!("an open-GOP capture opens {other:?}"),
            None => {}
        }
    }
    assert!(nals.len() > 50, "the capture has NAL units");
    assert!(
        recovery_points + fallbacks > 0,
        "the capture's pictures open random-access points"
    );
}

/// Real H.265 capture: every IRAP access unit opens at a BLA, CRA or IDR, and
/// the RASL pictures that follow are reported as leading.
/// Real H.265 capture: the one IRAP picture it carries (its first coded
/// picture) opens at an IDR, and every slice image after it opens nothing.
#[test]
fn a_real_hevc_capture_classifies_its_irap_picture() {
    let es = video_es("ts/hevc/main.ts", NalCodec::Hevc);
    let kinds: Vec<Option<RapKind>> = split_on_delimiters(&es, NalCodec::Hevc)
        .iter()
        .map(|au| rap_kind_of_access_unit(NalCodec::Hevc, &canonical(au)))
        .collect();
    assert_eq!(kinds.first().copied().flatten(), Some(RapKind::Idr));
    assert!(
        kinds[1..].iter().all(Option::is_none),
        "only the capture's first picture is a random-access point: {kinds:?}"
    );
    // No access unit here is a leading (RASL-only) picture.
    for au in split_on_delimiters(&es, NalCodec::Hevc) {
        assert!(!is_leading_picture(
            NalCodec::Hevc,
            &canonical(&au),
            None,
            None
        ));
    }
    let leading = length_prefixed(&[[0x12u8, 0x01, 0x00, 0x80].as_slice()]);
    assert!(is_leading_picture(NalCodec::Hevc, &leading, None, None));
}

mod kinds {
    /// The access-unit delimiter (H.264 type 9 and H.265 type 35 share the
    /// code byte).
    pub(super) const AUD: u8 = 35;
}

/// Cut an Annex B stream into access units on its access-unit delimiters
/// (H.264 type 9 / H.265 type 35, after the codec's NAL header), a delimiter
/// opening a new one.
fn split_on_delimiters(es: &[u8], codec: NalCodec) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = Vec::new();
    let mut start = 0usize;
    let mut from = 0usize;
    while let Some(at) = broadcast_bitstream::annexb::find_start_code_prefix(es, from) {
        let is_aud = broadcast_bitstream::nal_unit_type(codec, &es[at..]) == Some(kinds::AUD);
        if is_aud && at > start {
            out.push(es[start..at].to_vec());
            start = at;
        }
        from = at + 4;
    }
    if start < es.len() {
        out.push(es[start..].to_vec());
    }
    out
}
