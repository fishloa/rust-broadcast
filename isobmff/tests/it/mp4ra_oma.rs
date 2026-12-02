//! OMA DRM Content Format 2.0.1 boxes on real files: a GPAC and a Bento4
//! PDCF (`odkm` in a protected track's `schi`) and a Bento4 DCF, plus a DCF
//! written to the clause 6 syntax that carries every optional box. Each value
//! asserted is the one Bento4's `mp4dump` (or GPAC's `MP4Box -diso`) reports,
//! quoted beside it, and every box is re-serialized byte for byte.

use broadcast_core::{Parse, Serialize};
use isobmff::metadata::UdtaChild;
use isobmff::oma_drm::{
    ContainerBox, EncryptionMethod, KmsBox, KmsChild, MutableDrmChild, MutableDrmInformationBox,
    PaddingScheme, TextualHeaders, UriUserDataKind,
};
use isobmff::registered::{Brand, RestrictedSchemeType};

use crate::mp4ra_fixtures::one;
use broadcast_core::ParseWith;

fn bytes_of<T: Serialize<Error = isobmff::error::Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

fn headers(value: &TextualHeaders) -> Vec<(String, String)> {
    match value {
        TextualHeaders::Headers(list) => list
            .iter()
            .map(|h| {
                (
                    String::from_utf8_lossy(h.header_name()).into_owned(),
                    String::from_utf8_lossy(h.value()).into_owned(),
                )
            })
            .collect(),
        other => panic!("unstructured textual headers {other:?}"),
    }
}

fn kms_of(path: &str) -> (Vec<u8>, KmsBox) {
    let schm = one(path, b"schm");
    let scheme = isobmff::cenc::SchemeTypeBox::parse_body(&schm[12..], 0, 0).expect("schm");
    assert_eq!(
        RestrictedSchemeType::from_fourcc(scheme.scheme_type),
        RestrictedSchemeType::Odkm
    );
    // MP4Box -diso: scheme_type="odkm" scheme_version="512"
    assert_eq!(scheme.scheme_version, 512);
    let schi = one(path, b"schi");
    let info = isobmff::cenc::SchemeInformationBox::parse(&schi).expect("schi");
    let from_schi = info.oma_kms().expect("schi carries odkm");
    let raw = one(path, b"odkm");
    let parsed = KmsBox::parse(&raw).expect("odkm");
    assert_eq!(parsed, from_schi);
    assert_eq!(bytes_of(&parsed), raw);
    (raw, parsed)
}

#[test]
fn gpac_pdcf_key_management_box() {
    // MP4Box -diso fixtures/mp4/oma/gpac-pdcf-ctr.mp4:
    //   <OMADRMKMSBox Size="107" Type="odkm" Version="0" Flags="0" ...>
    //   <OMADRMCommonHeaderBox Size="80" Type="ohdr" ... EncryptionMethod="2"
    //    PaddingScheme="0" PlaintextLength="0"
    //    RightsIssuerURL="http://ri.example.com/ri"
    //    ContentID="cid:test-content@example.com">
    //   <UnknownBox Size="15" Type="odaf" ... data="0x00000000000010">
    let (raw, kms) = kms_of("mp4/oma/gpac-pdcf-ctr.mp4");
    assert_eq!(raw.len(), 107);
    assert!(matches!(kms.children()[0], KmsChild::Headers(_)));
    let headers_box = kms.headers().expect("ohdr");
    assert_eq!(headers_box.encryption_method(), EncryptionMethod::Aes128Ctr);
    assert_eq!(headers_box.padding_scheme(), PaddingScheme::None);
    assert_eq!(headers_box.plaintext_length(), 0);
    assert_eq!(headers_box.content_id(), b"cid:test-content@example.com");
    assert_eq!(headers_box.rights_issuer_url(), b"http://ri.example.com/ri");
    assert!(headers(headers_box.textual_headers()).is_empty());
    let au = kms.au_format().expect("odaf");
    assert!(!au.selective_encryption());
    assert_eq!(au.key_indicator_length(), 0);
    assert_eq!(au.iv_length(), 16);
}

#[test]
fn bento4_pdcf_writes_the_access_unit_format_first() {
    // mp4dump fixtures/mp4/oma/bento4-pdcf-ctr.mp4:
    //   [odkm] size=12+113
    //     [odaf] size=12+3
    //       selective_encryption = 1
    //       key_indicator_length = 0
    //       IV_length = 16
    //     [ohdr] size=12+86
    //       encryption_method = 2
    //       padding_scheme = 0
    //       plaintext_length = 0
    //       content_id = cid:bento4-pdcf@example.com
    //       rights_issuer_url = http://ri.example.com/roap
    //       textual_headers = Silent:on-demand
    let (_, kms) = kms_of("mp4/oma/bento4-pdcf-ctr.mp4");
    assert!(matches!(kms.children()[0], KmsChild::AuFormat(_)));
    let au = kms.au_format().expect("odaf");
    assert!(au.selective_encryption());
    assert_eq!(au.key_indicator_length(), 0);
    assert_eq!(au.iv_length(), 16);
    let h = kms.headers().expect("ohdr");
    assert_eq!(h.encryption_method(), EncryptionMethod::Aes128Ctr);
    assert_eq!(h.padding_scheme(), PaddingScheme::None);
    assert_eq!(h.content_id(), b"cid:bento4-pdcf@example.com");
    assert_eq!(h.rights_issuer_url(), b"http://ri.example.com/roap");
    assert_eq!(
        headers(h.textual_headers()),
        vec![("Silent".to_string(), "on-demand".to_string())]
    );
}

#[test]
fn bento4_dcf_container() {
    // mp4dump fixtures/mp4/oma/bento4-dcf-cbc.odf:
    //   [ftyp] major_brand = odcf, minor_version = 2, compatible_brand = odcf
    //   [odrm] size=20+2203
    //     [odhe] size=12+163
    //       content_type = image/jpeg
    //       [ohdr] size=12+140
    //         encryption_method = 1
    //         padding_scheme = 1
    //         plaintext_length = 1981
    //         content_id = cid:bento4-dcf@example.com
    //         rights_issuer_url = http://ri.example.com/roap
    //         textual_headers = Silent:on-demand;http://ri.example.com/silent
    //                           Content-Location:tiny.jpg
    //     [odda] size=20+2008
    //       encrypted_data_length = 2000
    let path = "mp4/oma/bento4-dcf-cbc.odf";
    let ftyp = one(path, b"ftyp");
    let file_type = isobmff::segments::FileTypeBox::parse_box(&ftyp).expect("ftyp");
    assert_eq!(file_type.major_brand_type(), Brand::Odcf);
    assert_eq!(file_type.minor_version, 2);
    let raw = one(path, b"odrm");
    assert_eq!(raw.len(), 20 + 2203);
    let odrm = ContainerBox::parse_with(&raw, &test_harness::isobmff_limits()).expect("odrm");
    assert!(odrm.largesize() && odrm.content().largesize());
    let odhe = odrm.headers();
    assert_eq!(odhe.content_type(), b"image/jpeg");
    assert!(odhe.user_data().is_none());
    let h = odhe.common_headers();
    assert_eq!(h.encryption_method(), EncryptionMethod::Aes128Cbc);
    assert_eq!(h.padding_scheme(), PaddingScheme::Rfc2630);
    assert_eq!(h.plaintext_length(), 1981);
    assert_eq!(h.content_id(), b"cid:bento4-dcf@example.com");
    assert_eq!(h.rights_issuer_url(), b"http://ri.example.com/roap");
    assert_eq!(
        headers(h.textual_headers()),
        vec![
            (
                "Silent".to_string(),
                "on-demand;http://ri.example.com/silent".to_string()
            ),
            ("Content-Location".to_string(), "tiny.jpg".to_string()),
        ]
    );
    assert_eq!(odrm.content().data().len(), 2000);
    assert_eq!(bytes_of(&odrm), raw);
}

#[test]
fn dcf_with_every_optional_box() {
    // mp4dump fixtures/mp4/oma/dcf-full.odf:
    //   [odhe] size=12+315, flags=1
    //     [ohdr] encryption_method = 1, padding_scheme = 1, plaintext_length = 4096
    //       [grpi] size=12+56
    //         key encryption method = 1
    //         group id = urn:example:group:1
    //         group key = [00 01 02 ... 1f]
    //     [udta] size=8+74
    //       [icnu] value = http://example.com/icon.png
    //       [infu] value = http://example.com/info
    //   [odda] size=20+4136, encrypted_data_length = 4128
    // MP4Box -diso fixtures/mp4/oma/dcf-full.odf:
    //   <OMADRMTransactionTrackingBox Size="28" ...
    //    TransactionID="data:application/octet-string,54584E2D303030312D41424344454630">
    //   <OMADRMRightsObjectBox Size="31" ...
    //    OMARightsObject="data:application/octet-string,3C726F61703A70726F746563746564524F2F3E">
    //   <FreeSpaceBox Size="24" Type="free" ... dataSize="16">
    let path = "mp4/oma/dcf-full.odf";
    let raw = one(path, b"odrm");
    let odrm = ContainerBox::parse_with(&raw, &test_harness::isobmff_limits()).expect("odrm");
    assert_eq!(bytes_of(&odrm), raw);
    let odhe = odrm.headers();
    assert_eq!(odhe.flags(), 1);
    let group = odhe.common_headers().group_id().expect("grpi");
    assert_eq!(group.gk_encryption_method(), EncryptionMethod::Aes128Cbc);
    assert_eq!(group.group_id(), b"urn:example:group:1");
    assert_eq!(group.group_key(), (0u8..32).collect::<Vec<_>>());
    let udta = odhe.user_data().expect("udta");
    let uris: Vec<_> = udta
        .children
        .iter()
        .map(|child| match child {
            UdtaChild::OmaUri(uri) => (uri.kind(), uri.uri().to_vec()),
            other => panic!("untyped udta child {other:?}"),
        })
        .collect();
    assert_eq!(
        uris,
        vec![
            (
                UriUserDataKind::IconUri,
                b"http://example.com/icon.png".to_vec()
            ),
            (
                UriUserDataKind::InfoUrl,
                b"http://example.com/info".to_vec()
            ),
        ]
    );
    assert_eq!(odrm.content().data().len(), 4128);

    let raw = one(path, b"mdri");
    assert_eq!(raw.len(), 91);
    let mdri = MutableDrmInformationBox::parse(&raw).expect("mdri");
    assert_eq!(bytes_of(&mdri), raw);
    match mdri.children() {
        [
            MutableDrmChild::TransactionTracking(tt),
            MutableDrmChild::RightsObject(ro),
            MutableDrmChild::Other(free),
        ] => {
            assert_eq!(&tt.transaction_id(), b"TXN-0001-ABCDEF0");
            assert_eq!(ro.data(), b"<roap:protectedRO/>");
            assert_eq!(&free.box_type, b"free");
            assert_eq!(free.data.len(), 16);
        }
        other => panic!("{other:?}"),
    }
}
