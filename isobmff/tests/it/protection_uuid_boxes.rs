//! The PIFF, Smooth Streaming, Adobe F4V and ISMACryp boxes (#4258) on real
//! files: Bento4 `mp4encrypt --method PIFF-CTR`/`PIFF-CBC`, GPAC
//! `MP4Box -crypt` (PIFF, ADOBE and ISMA DRM files), ffmpeg `-f ismv` and
//! ffmpeg `-f hds`. Each value asserted is the one GPAC's `MP4Box -diso`
//! reports, quoted beside it, and every box writes back byte for byte.

use broadcast_core::{Parse, Serialize};
use isobmff::adobe::{AdobeKmsBox, BootstrapInfoBox, BootstrapProfile};
use isobmff::cenc::{ProtectionSchemeInfoBox, sinf_of_sample_entry};
use isobmff::init_segment::MovieBox;
use isobmff::movie_fragment::TrackFragmentBox;
use isobmff::piff::{
    PIFF, PIFF_SAMPLE_ENCRYPTION_UUID, PLAYREADY_SYSTEM_ID, PiffAlgorithm, PiffSampleEncryptionBox,
    PiffTrackEncryptionBox, is_uuid_box,
};
use isobmff::reader::{Reader, ReaderConfig, Source, Step};
use isobmff::smooth::{TfrfBox, TfxdBox};
use test_fixtures as fixtures;

use crate::mp4ra_fixtures::{find, one};
use broadcast_core::ParseWith;

fn bytes_of<T: Serialize<Error = isobmff::error::Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

fn all(path: &str, code: &[u8; 4]) -> Vec<Vec<u8>> {
    let mut found = Vec::new();
    find(&fixtures::read(path), code, &mut found);
    found
}

fn scheme_info(path: &str, entry: &[u8; 4]) -> (ProtectionSchemeInfoBox, Vec<u8>) {
    let entry = one(path, entry);
    let sinf = sinf_of_sample_entry(&entry).expect("sinf").to_vec();
    (
        ProtectionSchemeInfoBox::parse(&sinf).expect("sinf parses"),
        sinf,
    )
}

fn trafs(path: &str) -> Vec<TrackFragmentBox> {
    all(path, b"traf")
        .iter()
        .map(|traf| {
            TrackFragmentBox::parse_body_budgeted(&traf[8..], &mut {
                test_harness::isobmff_limits().max_zero_width_trun_samples
            })
            .expect("traf")
        })
        .collect()
}

#[test]
fn bento4_piff_ctr_track_and_sample_encryption() {
    let path = "mp4/piff/bento4-piff-ctr.mp4";
    // <PIFFTrackEncryptionBox Size="48" ... AlgorithmID="1" IV_size="8"
    //  KID="0xA0A1A2A3A4A5A6A7A8A9AAABACADAEAF">
    let (sinf, _) = scheme_info(path, b"encv");
    let schi = sinf.scheme_info.expect("schi");
    let tenc = schi.piff_track_encryption().expect("PIFF TENC");
    assert_eq!(tenc.defaults().algorithm(), PiffAlgorithm::AesCtr);
    assert_eq!(tenc.defaults().iv_size(), 8);
    assert_eq!(
        tenc.defaults().kid(),
        *b"\xA0\xA1\xA2\xA3\xA4\xA5\xA6\xA7\xA8\xA9\xAA\xAB\xAC\xAD\xAE\xAF"
    );
    assert_eq!(sinf.scheme_type.expect("schm").scheme_type, PIFF);

    let trafs = trafs(path);
    // <PIFFSampleEncryptionBox Size="192" ... Version="0" Flags="2" sampleCount="10">
    // <SampleEncryptionEntry sampleNumber="1" IV_size="8" IV="0x0001020304050607" SubsampleCount="1">
    // <SubSampleEncryptionEntry NumClearBytes="793" NumEncryptedBytes="624"/>
    let video = trafs[0].piff_sample_encryption(8).expect("video PSEC");
    assert_eq!(video.flags(), 2);
    assert_eq!(video.entries().len(), 10);
    let first = &video.entries()[0];
    assert_eq!(first.initialization_vector(), [0, 1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(first.subsamples().len(), 1);
    assert_eq!(first.subsamples()[0].bytes_of_clear_data(), 793);
    assert_eq!(first.subsamples()[0].bytes_of_encrypted_data(), 624);
    // <PIFFSampleEncryptionBox Size="376" ... Flags="0" sampleCount="43">
    // <SampleEncryptionEntry sampleNumber="1" IV_size="8" IV="0x1011121314151617">
    let audio = trafs[1].piff_sample_encryption(8).expect("audio PSEC");
    assert_eq!(audio.flags(), 0);
    assert_eq!(audio.entries().len(), 43);
    assert_eq!(
        audio.entries()[0].initialization_vector(),
        [0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17]
    );
    assert!(audio.entries()[0].subsamples().is_empty());
}

#[test]
fn bento4_piff_cbc_uses_sixteen_byte_ivs() {
    let path = "mp4/piff/bento4-piff-cbc.mp4";
    // <PIFFTrackEncryptionBox ... AlgorithmID="2" IV_size="16" KID="0xB0B1...BEBF">
    let (sinf, _) = scheme_info(path, b"enca");
    let tenc = sinf
        .scheme_info
        .expect("schi")
        .piff_track_encryption()
        .expect("TENC");
    assert_eq!(tenc.defaults().algorithm(), PiffAlgorithm::AesCbc);
    assert_eq!(tenc.defaults().iv_size(), 16);
    assert_eq!(tenc.defaults().kid()[0], 0xB0);
    // <PIFFSampleEncryptionBox Size="278" ... Flags="2" sampleCount="10">
    // <SampleEncryptionEntry sampleNumber="1" IV_size="16"
    //  IV="0x00010203040506070809000000000000" SubsampleCount="2">
    // <SubSampleEncryptionEntry NumClearBytes="15" NumEncryptedBytes="672"/>
    // <SubSampleEncryptionEntry NumClearBytes="10" NumEncryptedBytes="720"/>
    let video = trafs(path)[0].piff_sample_encryption(16).expect("PSEC");
    let first = &video.entries()[0];
    assert_eq!(
        first.initialization_vector(),
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 0, 0, 0, 0, 0, 0]
    );
    let subs: Vec<_> = first
        .subsamples()
        .iter()
        .map(|s| (s.bytes_of_clear_data(), s.bytes_of_encrypted_data()))
        .collect();
    assert_eq!(subs, [(15, 672), (10, 720)]);
    // The wrong IV size cannot account for the box, so it is not typed.
    assert!(trafs(path)[0].piff_sample_encryption(8).is_none());
}

#[test]
fn gpac_piff_protection_header_in_the_movie() {
    let path = "mp4/piff/gpac-piff.mp4";
    // <PIFFProtectionSystemHeaderBox Size="52" ... Version="0" Flags="0"
    //  SystemID="0x9A04F07998404286AB92E65BE0885F95" PrivateData="0x01020304">
    let moov = one(path, b"moov");
    let movie = MovieBox::parse_with(&moov, &test_harness::isobmff_limits()).expect("moov");
    let headers = movie.piff_protection_headers();
    assert_eq!(headers.len(), 1);
    assert_eq!(headers[0].system_id(), PLAYREADY_SYSTEM_ID);
    assert_eq!(headers[0].data(), [1, 2, 3, 4]);
    assert_eq!(headers[0].version(), 0);
    // GPAC keeps the sample encryption box in `trak`:
    // <PIFFSampleEncryptionBox Size="192" ... Container="trak traf" Version="1"
    //  Flags="2" sampleCount="10">
    // <SampleEncryptionEntry sampleNumber="1" IV_size="8" IV="0x0001020304050607" SubsampleCount="1">
    // <SubSampleEncryptionEntry NumClearBytes="705" NumEncryptedBytes="672"/>
    let psec = all(path, b"uuid")
        .into_iter()
        .find(|b| is_uuid_box(b, &PIFF_SAMPLE_ENCRYPTION_UUID))
        .expect("PSEC");
    let read = PiffSampleEncryptionBox::parse_with_iv_size(&psec, 8).expect("PSEC");
    assert_eq!(read.version(), 1);
    assert_eq!(read.entries().len(), 10);
    assert_eq!(read.entries()[0].subsamples()[0].bytes_of_clear_data(), 705);
    assert_eq!(
        read.entries()[0].subsamples()[0].bytes_of_encrypted_data(),
        672
    );
    assert_eq!(bytes_of(&read), psec);
}

#[test]
fn every_piff_uuid_box_writes_back_byte_for_byte() {
    let mut seen = 0;
    for path in [
        "mp4/piff/bento4-piff-ctr.mp4",
        "mp4/piff/bento4-piff-cbc.mp4",
        "mp4/piff/gpac-piff.mp4",
        "mp4/piff-sample-encrypted.mp4",
    ] {
        for uuid in all(path, b"uuid") {
            if let Ok(tenc) = PiffTrackEncryptionBox::parse(&uuid) {
                assert_eq!(bytes_of(&tenc), uuid, "{path}");
                seen += 1;
            } else if let Ok(pssh) = isobmff::piff::PiffProtectionSystemHeaderBox::parse(&uuid) {
                assert_eq!(bytes_of(&pssh), uuid, "{path}");
                seen += 1;
            } else if is_uuid_box(&uuid, &PIFF_SAMPLE_ENCRYPTION_UUID) {
                let read = [8u8, 16]
                    .into_iter()
                    .find_map(|iv| PiffSampleEncryptionBox::parse_with_iv_size(&uuid, iv).ok())
                    .expect("PSEC");
                assert_eq!(bytes_of(&read), uuid, "{path}");
                seen += 1;
            }
        }
    }
    assert!(seen >= 20, "{seen}");
}

#[test]
fn ffmpeg_ismv_tfxd_and_tfrf() {
    let path = "mp4/smooth/ffmpeg-ismv-lookahead.mp4";
    let trafs = trafs(path);
    // <MSSTimeExtensionBox Size="44" ... AbsoluteTime="0" FragmentDuration="10000000">
    // <FullBoxInfo Version="1" Flags="0"/>
    let tfxd = trafs[0].tfxd().expect("tfxd");
    assert_eq!(tfxd.version(), 1);
    assert_eq!(tfxd.fragment_absolute_time(), 0);
    assert_eq!(tfxd.fragment_duration(), 10_000_000);
    // <MSSTimeReferenceBox Size="61" ... FragmentsCount="2">
    // <Fragment AbsoluteTime="10000000" FragmentDuration="10000000">
    // <Fragment AbsoluteTime="20000000" FragmentDuration="10000000">
    let tfrf = trafs[0].tfrf().expect("tfrf");
    let times: Vec<_> = tfrf
        .fragments()
        .iter()
        .map(|f| (f.absolute_time(), f.duration()))
        .collect();
    assert_eq!(times, [(10_000_000, 10_000_000), (20_000_000, 10_000_000)]);
    // <MSSTimeExtensionBox ... AbsoluteTime="18446744073709319416" FragmentDuration="8359184">
    let audio = trafs[1].tfxd().expect("audio tfxd");
    assert_eq!(audio.fragment_absolute_time(), 18_446_744_073_709_319_416);
    assert_eq!(audio.fragment_duration(), 8_359_184);
    let mut boxes = 0;
    for uuid in all(path, b"uuid") {
        let back = match (TfxdBox::parse(&uuid), TfrfBox::parse(&uuid)) {
            (Ok(t), _) => bytes_of(&t),
            (_, Ok(t)) => bytes_of(&t),
            _ => panic!("an ismv uuid box that is neither tfxd nor tfrf"),
        };
        assert_eq!(back, uuid);
        boxes += 1;
    }
    assert!(boxes > 4);
}

#[test]
fn gpac_adobe_drm_scheme_information() {
    let path = "mp4/adobe/gpac-adobe-drm.mp4";
    let (sinf, _) = scheme_info(path, b"encv");
    // <SchemeTypeBox ... scheme_type="adkm" scheme_version="1" >
    assert_eq!(
        sinf.scheme_type.as_ref().expect("schm").scheme_type,
        isobmff::adobe::ADKM
    );
    let kms = sinf.scheme_info.expect("schi").adobe_kms().expect("adkm");
    // <AdobeDRMKeyManagementSystemBox Size="121" Type="adkm" Version="1" Flags="0">
    assert_eq!(kms.version(), 1);
    // <AdobeDRMHeaderBox Size="94" Type="ahdr" Version="2" Flags="0">
    let header = kms.header().expect("ahdr");
    assert_eq!(header.version(), 2);
    let params = header.std_encryption_params().expect("aprm");
    // <AdobeEncryptionInfoBox Size="21" ... EncryptionAlgorithm="AES-CBC" KeyLength="16">
    let info = params.encryption_info().expect("aeib");
    assert_eq!(info.encryption_algorithm().value(), b"AES-CBC");
    assert_eq!(info.key_length(), 16);
    // <AdobeFlashAccessParamsBox Size="37" Type="flxs" ...>
    let flxs = params
        .key_info()
        .expect("akey")
        .flash_access_params()
        .expect("flxs");
    assert_eq!(
        flxs.fmrms_v2_metadata().value(),
        b"ZEdWemRDMXRaWFJoWkdGMFlRPT0="
    );
    // <AdobeDRMAUFormatBox Size="15" ... SelectiveEncryption="1" IV_length="16">
    // GPAC writes the flag byte as 0x10; the F4V table's top bit is clear.
    let adaf = kms.au_format().expect("adaf");
    assert_eq!(adaf.iv_length(), 16);
    assert!(!adaf.selective_encryption());
    assert_eq!(adaf.reserved_bits(), 0x10);
    let adkm = one(path, b"adkm");
    assert_eq!(bytes_of(&AdobeKmsBox::parse(&adkm).expect("adkm")), adkm);
}

#[test]
fn ffmpeg_hds_bootstrap_and_the_reader() {
    let path = "mp4/adobe/ffmpeg-hds-bootstrap.abst";
    let abst = fixtures::read(path);
    // <AdobeBootstrapBox Size="106" Type="abst" Version="0" Flags="0"
    //  BootstrapinfoVersion="1" Profile="0" Live="0" Update="0" TimeScale="1000"
    //  CurrentMediaTime="2197" SmpteTimeCodeOffset="0" >
    let read = BootstrapInfoBox::parse(&abst).expect("abst");
    assert_eq!(read.bootstrap_info_version(), 1);
    assert_eq!(read.profile(), BootstrapProfile::NamedAccess);
    assert!(!read.live() && !read.update());
    assert_eq!(read.time_scale(), 1000);
    assert_eq!(read.current_media_time(), 2197);
    // <SegmentRunEntry FirstSegment="1" FragmentsPerSegment="1"/>
    let segments = read.segment_run_tables()[0].entries();
    assert_eq!(segments[0].first_segment(), 1);
    assert_eq!(segments[0].fragments_per_segment(), 1);
    // <AdobeFragmentRunTableBox Size="37" ... TimeScale="1000">
    // <FragmentRunEntry FirstFragment="1" FirstFragmentTimestamp="0" FirstFragmentDuration="2197"/>
    let fragments = &read.fragment_run_tables()[0];
    assert_eq!(fragments.time_scale(), 1000);
    assert_eq!(fragments.entries()[0].first_fragment(), 1);
    assert_eq!(fragments.entries()[0].fragment_duration(), 2197);
    assert_eq!(bytes_of(&read), abst);

    // Constructed: the real bootstrap placed ahead of a real movie, as an
    // HDS segment carries it; the reader types it on its walk.
    let mut file = abst.clone();
    file.extend(fixtures::read("mp4/isma/gpac-isma.mp4"));
    let mut reader = Reader::new(
        ReaderConfig::new(test_harness::isobmff_limits())
            .with_total_len(Some(file.len() as u64))
            .with_source(Source::Seekable),
    );
    loop {
        match reader.step().expect("step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let len = usize::try_from(range.len()).expect("len");
                reader
                    .supply(range.offset(), &file[start..start + len])
                    .expect("supply");
            }
            Step::Done => break,
            _ => {}
        }
    }
    assert_eq!(reader.bootstrap_info(), Some(&read));
}

#[test]
fn gpac_isma_scheme_information() {
    let path = "mp4/isma/gpac-isma.mp4";
    let (sinf, _) = scheme_info(path, b"encv");
    // <SchemeTypeBox ... scheme_type="iAEC" scheme_version="1"
    //  scheme_uri="urn:gpac:isma:encryption_scheme">
    assert_eq!(
        sinf.scheme_type.as_ref().expect("schm").scheme_type,
        isobmff::isma::IAEC
    );
    let schi = sinf.scheme_info.expect("schi");
    // <KMSBox Size="36" Type="iKMS" Version="0" Flags="0" kms_URI="https://kms.example/key">
    let kms = schi.isma_kms().expect("iKMS");
    assert_eq!(kms.version(), 0);
    assert_eq!(kms.kms_uri(), b"https://kms.example/key");
    // <ISMASampleFormat Size="15" Type="iSFM" ... selective_encryption="0"
    //  key_indicator_length="0" IV_length="2">
    let format = schi.isma_sample_format().expect("iSFM");
    assert!(!format.selective_encryption());
    assert_eq!(format.key_indicator_length(), 0);
    assert_eq!(format.iv_length(), 2);
    assert!(schi.isma_salt().is_none());
    for code in [b"iKMS", b"iSFM"] {
        let raw = one(path, code);
        let back = if code == b"iKMS" {
            bytes_of(&isobmff::isma::KmsBox::parse(&raw).expect("iKMS"))
        } else {
            bytes_of(&isobmff::isma::SampleFormatBox::parse(&raw).expect("iSFM"))
        };
        assert_eq!(back, raw);
    }
}
