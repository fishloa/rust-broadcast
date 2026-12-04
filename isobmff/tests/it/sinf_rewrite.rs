//! A parsed `sinf` writes its typed children from their fields (#4787): every
//! protected entry in the CENC interop files round-trips byte for byte, and an
//! edit to `schm` or the `tenc` default KID reaches the output.

use broadcast_core::{Parse, Serialize};
use isobmff::box_types::{BoxIter, parse_box};
use isobmff::cenc::{ProtectionSchemeInfoBox, sinf_of_sample_entry};

const FILES: &[&str] = &[
    "mp4/cenc-interop/b4-cenc-avc.mp4",
    "mp4/cenc-interop/b4-cbcs-hevc.mp4",
    "mp4/cenc-interop/b4-cenc-aac.mp4",
    "mp4/cenc-interop/gp-cbcs-ac3.mp4",
    "mp4/cenc-interop/gp-cenc-mkey-avc.mp4",
    "mp4/cenc-interop/ff-cenc-hevc.mp4",
    "mp4/oma/gpac-pdcf-ctr.mp4",
];

fn bytes_of(value: &ProtectionSchemeInfoBox) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

/// The `sinf` of the file's first protected sample entry.
fn sinf_of(file: &[u8]) -> Vec<u8> {
    fn walk(data: &[u8]) -> Option<Vec<u8>> {
        for item in BoxIter::new(data) {
            let item = item.ok()?;
            match &item.four_cc() {
                b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => {
                    if let Some(found) = walk(item.body) {
                        return Some(found);
                    }
                }
                b"stsd" => {
                    let entries = item.body.get(8..)?;
                    for entry in BoxIter::new(entries) {
                        let entry = entry.ok()?;
                        if let Some(sinf) = sinf_of_sample_entry(entry.bytes) {
                            return Some(sinf.to_vec());
                        }
                    }
                }
                _ => {}
            }
        }
        None
    }
    walk(file).expect("a protected sample entry")
}

#[test]
fn every_interop_sinf_round_trips() {
    for path in FILES {
        let wire = sinf_of(&test_fixtures::read(path));
        let parsed = ProtectionSchemeInfoBox::parse(&wire).expect("sinf parses");
        assert_eq!(bytes_of(&parsed), wire, "{path}");
    }
}

#[test]
fn an_edited_scheme_and_kid_reach_the_output() {
    let wire = sinf_of(&test_fixtures::read("mp4/cenc-interop/b4-cenc-avc.mp4"));
    let mut parsed = ProtectionSchemeInfoBox::parse(&wire).expect("sinf parses");
    let scheme = parsed.scheme_type.as_mut().expect("schm");
    assert_eq!(&scheme.scheme_type, b"cenc");
    scheme.scheme_type = *b"cbcs";
    let tenc = parsed
        .scheme_info
        .as_mut()
        .and_then(|schi| schi.tenc.as_mut())
        .expect("tenc");
    tenc.default_kid = [0xAB; 16];

    let out = bytes_of(&parsed);
    assert_eq!(out.len(), wire.len());
    let back = ProtectionSchemeInfoBox::parse(&out).expect("reparse");
    assert_eq!(&back.scheme_type.expect("schm").scheme_type, b"cbcs");
    assert_eq!(
        back.scheme_info
            .and_then(|schi| schi.tenc)
            .expect("tenc")
            .default_kid,
        [0xAB; 16]
    );
    assert_eq!(parse_box(&out).expect("box").0.four_cc(), *b"sinf");
}

#[test]
fn a_dropped_original_format_leaves_the_output() {
    let wire = sinf_of(&test_fixtures::read("mp4/cenc-interop/b4-cenc-aac.mp4"));
    let mut parsed = ProtectionSchemeInfoBox::parse(&wire).expect("sinf parses");
    let frma_len = parsed
        .original_format
        .take()
        .expect("frma")
        .serialized_len();
    let out = bytes_of(&parsed);
    assert_eq!(out.len(), wire.len() - frma_len);
    assert!(
        ProtectionSchemeInfoBox::parse(&out)
            .expect("reparse")
            .original_format
            .is_none()
    );
}
