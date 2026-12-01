#![no_main]

use broadcast_core::{Parse, Serialize};
use libfuzzer_sys::fuzz_target;

// The PIFF, Smooth Streaming, Adobe F4V and ISMACryp boxes (#4258), reached
// from one selector byte. A count or length read from the body must never
// drive an allocation or an out-of-bounds read, and anything that parses must
// write back byte for byte.
fn boxed(fourcc: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&((8 + body.len()) as u32).to_be_bytes());
    out.extend_from_slice(fourcc);
    out.extend_from_slice(body);
    out
}

fn uuid(usertype: &[u8; 16], body: &[u8]) -> Vec<u8> {
    let mut inner = usertype.to_vec();
    inner.extend_from_slice(body);
    boxed(b"uuid", &inner)
}

fn same<T: Serialize<Error = isobmff::Error>>(value: &T, bytes: &[u8]) {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value
        .serialize_into(&mut out)
        .expect("a parsed box serializes");
    assert_eq!(&out[..n], bytes, "a parsed box writes back to its bytes");
}

fn trip<T>(bytes: &[u8])
where
    T: for<'a> Parse<'a, Error = isobmff::Error> + Serialize<Error = isobmff::Error>,
{
    if let Ok(value) = T::parse(bytes) {
        same(&value, bytes);
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((&selector, body)) = data.split_first() else {
        return;
    };
    use isobmff::{adobe, isma, piff, smooth};
    match selector % 8 {
        0 => {
            trip::<piff::PiffProtectionSystemHeaderBox>(&uuid(&piff::PIFF_PSSH_UUID, body));
            trip::<piff::PiffTrackEncryptionBox>(&uuid(&piff::PIFF_TRACK_ENCRYPTION_UUID, body));
        }
        1 => {
            let Some((&iv, rest)) = body.split_first() else {
                return;
            };
            let bytes = uuid(&piff::PIFF_SAMPLE_ENCRYPTION_UUID, rest);
            if let Ok(value) = piff::PiffSampleEncryptionBox::parse_with_iv_size(&bytes, iv) {
                same(&value, &bytes);
            }
        }
        2 => {
            trip::<smooth::TfxdBox>(&uuid(&smooth::TFXD_UUID, body));
            trip::<smooth::TfrfBox>(&uuid(&smooth::TFRF_UUID, body));
        }
        3 => {
            trip::<adobe::AdobeKmsBox>(&boxed(b"adkm", body));
            trip::<adobe::AdobeDrmHeaderBox>(&boxed(b"ahdr", body));
            trip::<adobe::StdEncryptionParamsBox>(&boxed(b"aprm", body));
            trip::<adobe::KeyInfoBox>(&boxed(b"akey", body));
        }
        4 => {
            trip::<adobe::EncryptionInfoBox>(&boxed(b"aeib", body));
            trip::<adobe::FlashAccessParamsBox>(&boxed(b"flxs", body));
            trip::<adobe::AuFormatBox>(&boxed(b"adaf", body));
        }
        5 => {
            trip::<adobe::BootstrapInfoBox>(&boxed(b"abst", body));
            trip::<adobe::SegmentRunTableBox>(&boxed(b"asrt", body));
            trip::<adobe::FragmentRunTableBox>(&boxed(b"afrt", body));
        }
        6 => trip::<adobe::FragmentRandomAccessBox>(&boxed(b"afra", body)),
        _ => {
            trip::<isma::KmsBox>(&boxed(b"iKMS", body));
            trip::<isma::SampleFormatBox>(&boxed(b"iSFM", body));
            trip::<isma::SaltBox>(&boxed(b"iSLT", body));
        }
    }
});
