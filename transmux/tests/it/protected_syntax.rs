//! Issue #4599 — nothing reads in-sample syntax from a protected sample.
//!
//! A protected sample can hold ciphertext where a slice header sits: content
//! protected under the 2012 edition of ISO/IEC 23001-7 encrypts slice headers,
//! and a full-sample scheme encrypts every byte. A fact parsed from those
//! bytes is garbage that looks like a fact, so before decryption each reader
//! reports unknown, or takes the container's own statement (the sync-sample
//! table), and after decryption the facts equal the clear original's.
//!
//! Inputs: the committed clear `fixtures/ts/h264/interlaced.ts` and
//! `fixtures/ts/hevc/main.ts`, encrypted by this crate's own encryptor with a
//! NAL-aware subsample map that leaves only the NAL header clear (the encryptor
//! writes that map for a slice whose parameter sets it has not seen: slice
//! headers are ciphertext) and with a full-sample map; the map it writes for a
//! slice it can read leaves the slice header clear, so its facts are readable
//! before decryption; the real ffmpeg
//! `fixtures/mp4/cenc.mp4`; and MPEG's file-format conformance files
//! (`cens`, `cbc1`: now typed schemes), read in place through `test_fixtures::conformance`.
//!
//! The unrecognised-scheme tests patch the `schm` four-CC of a real file, so
//! the box layout stays the file's own.
#![cfg(all(feature = "std", feature = "cenc"))]

use broadcast_bitstream::annexb::NAL_LENGTH_SIZE;
use broadcast_bitstream::nal::{HEVC_PPS_NUT, NalCodec, is_vcl_nal};
use broadcast_core::cenc::CencScheme;
use test_harness::collect::{
    CollectMode, Collected as Media, CollectedSelectExt, media_from_mp4, media_from_ts,
};
use transmux::cenc_decrypt::{CencDecryptStage, KeyMap};
use transmux::cenc_segment::{carry_unrecognised_protection, protect_init_segment};
use transmux::{
    CencEncryptStage, CodecConfig, EncryptConfig, Error, Sample, SubsamplePolicy,
    video_picture_facts,
};

const KID: [u8; 16] = [
    0xa7, 0xe6, 0x1c, 0x37, 0x3e, 0x21, 0x90, 0x33, 0xc2, 0x10, 0x91, 0xfa, 0x60, 0x7b, 0xf3, 0xb8,
];
const KEY: [u8; 16] = [
    0x76, 0xa6, 0xc6, 0x5c, 0x5e, 0xa7, 0x62, 0x04, 0x6b, 0xd7, 0x49, 0xa2, 0xe6, 0x32, 0xcc, 0xbb,
];
const CONFORMANCE_DIR: &str = "data/file_features/under_consideration/cenc";
const CONFORMANCE_KID: [u8; 16] = [
    0x27, 0x99, 0x26, 0x49, 0x6a, 0x7f, 0x5d, 0x25, 0xda, 0x69, 0xf2, 0xb3, 0xb2, 0x79, 0x9a, 0x7f,
];
const CONFORMANCE_KEY: [u8; 16] = [
    0x55, 0x44, 0x69, 0x4d, 0x47, 0x47, 0x33, 0x26, 0x62, 0x26, 0x65, 0x66, 0x5a, 0x39, 0x6b, 0x36,
];
const SCHM: &[u8; 4] = b"schm";
const SCHM_SCHEME_TYPE_OFFSET: usize = 8;

fn video_only(rel: &str) -> Media {
    let ts = std::fs::read(test_fixtures::path(rel)).expect("fixture");
    media_from_ts(&ts)
        .expect("demux")
        .select_tracks_by(|t| {
            matches!(
                t.spec.config,
                CodecConfig::Avc { .. } | CodecConfig::Hevc { .. }
            )
        })
        .expect("a video track")
}

fn codec_of(media: &Media) -> NalCodec {
    match media.tracks[0].spec.config {
        CodecConfig::Avc { .. } => NalCodec::Avc,
        _ => NalCodec::Hevc,
    }
}

fn without_pps(media: &Media) -> Media {
    let mut stripped = media.clone();
    match &mut stripped.tracks[0].spec.config {
        CodecConfig::Avc { config, .. } => config.config.pps.clear(),
        CodecConfig::Hevc { config, .. } => config
            .config
            .arrays
            .retain(|array| array.nal_unit_type != HEVC_PPS_NUT),
        _ => panic!("not a NAL-carried track"),
    }
    stripped
}

fn encrypt(media: &Media, scheme: CencScheme, policy: SubsamplePolicy) -> Media {
    let mut stage =
        CencEncryptStage::new(KEY, EncryptConfig::new(scheme, KID, policy)).expect("encryptor");
    crate::cenc_support::run(&mut stage, media).expect("encrypt")
}

fn without_in_band_parameter_sets(media: &Media) -> Media {
    let mut stripped = media.clone();
    let codec = codec_of(media);
    for sample in &mut stripped.tracks[0].samples {
        let mut data = Vec::with_capacity(sample.data.len());
        for nal in broadcast_bitstream::annexb::iter_length_prefixed_nals(&sample.data)
            .expect("length-prefixed")
        {
            let parameter_set = match codec {
                NalCodec::Avc => matches!(nal[0] & 0x1f, 7 | 8),
                _ => matches!((nal[0] >> 1) & 0x3f, 32..=34),
            };
            if !parameter_set {
                data.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                data.extend_from_slice(nal);
            }
        }
        sample.data = bytes::Bytes::from(data);
    }
    stripped
}

/// The clear stream a case encrypts: the header-only map is what the encryptor
/// writes for a slice whose parameter sets it never saw (the clip without its
/// in-band parameter sets, and its config without the PPS).
fn comparison_base(media: &Media, case: Case) -> Media {
    match case.map {
        MapKind::Whole => media.clone(),
        MapKind::HeaderOnly => without_in_band_parameter_sets(media),
    }
}

fn encrypt_case(media: &Media, case: Case) -> Media {
    match case.map {
        MapKind::Whole => encrypt(media, case.scheme, SubsamplePolicy::WholeSample),
        MapKind::HeaderOnly => {
            let base = without_in_band_parameter_sets(media);
            let mut protected = encrypt(&without_pps(&base), case.scheme, SubsamplePolicy::Video);
            protected.tracks[0].spec.config = media.tracks[0].spec.config.clone();
            protected
        }
    }
}

fn decrypt(media: &Media, keys: KeyMap) -> Result<Media, Error> {
    let mut stage = CencDecryptStage::new(keys, test_harness::isobmff_limits().max_need_bytes());
    crate::cenc_support::run(&mut stage, media)
}

fn keys() -> KeyMap {
    KeyMap::new().with_key(KID, KEY)
}

fn through_cmaf(media: &Media) -> Media {
    let raw = crate::cmaf::package(media).expect("CmafMuxStage output");
    let protection = media.tracks[0]
        .spec
        .protection
        .as_ref()
        .expect("protected track");
    let bytes = protect_init_segment(
        &raw,
        media.tracks[0].spec.track_id,
        protection,
        &test_harness::isobmff_limits(),
    )
    .expect("sinf");
    media_from_mp4(&bytes, CollectMode::Seekable).expect("demux repackaged")
}

fn assert_no_fact_from_ciphertext(
    facts: Option<broadcast_bitstream::interlace::PictureFacts>,
    who: &str,
) {
    if let Some(facts) = facts {
        assert!(
            facts.pic_struct().is_none()
                && facts.bottom_field_first().is_none()
                && facts.source_scan_type().is_none()
                && !facts.field_pic(),
            "{who}: {facts:?} states what only ciphertext could"
        );
    }
}

fn clear_facts(media: &Media) -> Vec<Option<broadcast_bitstream::interlace::PictureFacts>> {
    let track = &media.tracks[0];
    track
        .samples
        .iter()
        .map(|s| video_picture_facts(&track.spec.config, s))
        .collect()
}

const CASES: [&str; 2] = ["ts/h264/interlaced.ts", "ts/hevc/main.ts"];

#[derive(Debug, Clone, Copy)]
enum MapKind {
    HeaderOnly,
    Whole,
}

#[derive(Debug, Clone, Copy)]
struct Case {
    scheme: CencScheme,
    map: MapKind,
}

fn policies() -> [Case; 3] {
    [
        Case {
            scheme: CencScheme::Cenc,
            map: MapKind::HeaderOnly,
        },
        Case {
            scheme: CencScheme::Cbcs,
            map: MapKind::HeaderOnly,
        },
        Case {
            scheme: CencScheme::Cenc,
            map: MapKind::Whole,
        },
    ]
}

#[test]
fn ciphertext_slice_headers_yield_no_facts_and_the_container_flag_decides_the_keyframe() {
    for rel in CASES {
        let clear = video_only(rel);
        let codec = codec_of(&clear);
        let want = clear_facts(&clear);
        assert!(want.iter().all(Option::is_some), "{rel}: clear facts exist");
        for case in policies() {
            let protected = encrypt_case(&clear, case);
            let track = &protected.tracks[0];
            for (index, sample) in track.samples.iter().enumerate() {
                let who = format!("{rel} {case:?} sample {index}");
                assert!(sample.protection.is_some(), "{who}");
                assert_no_fact_from_ciphertext(
                    video_picture_facts(&track.spec.config, sample),
                    &who,
                );
                let original = &clear.tracks[0].samples[index];
                assert_eq!(
                    sample.opens_idr(codec, NAL_LENGTH_SIZE),
                    original.opens_idr(codec, NAL_LENGTH_SIZE),
                    "{who}: IDR from the clear NAL headers, else the container flag"
                );
                if matches!(case.map, MapKind::Whole) {
                    assert!(sample.readable_prefix().is_empty(), "{who}");
                    assert!(sample.readable_nals(NAL_LENGTH_SIZE).is_none(), "{who}");
                } else {
                    let readable = sample.readable_nals(NAL_LENGTH_SIZE).expect(&who);
                    assert!(readable.headers_known && !readable.complete, "{who}");
                    assert!(
                        readable
                            .nals
                            .iter()
                            .all(|nal| nal.len() <= 2 || !is_vcl_nal(codec, nal)),
                        "{who}: of a VCL NAL unit only the header is readable; a non-VCL one is wholly clear"
                    );
                }
            }
        }
    }
}

#[test]
fn pass_through_keeps_facts_unknown_and_decrypt_restores_the_clear_facts() {
    for rel in CASES {
        let clear = video_only(rel);
        let codec = codec_of(&clear);
        let want = clear_facts(&clear);
        for case in policies() {
            let base = comparison_base(&clear, case);
            let repackaged = through_cmaf(&encrypt_case(&clear, case));
            let track = &repackaged.tracks[0];
            assert_eq!(track.samples.len(), clear.tracks[0].samples.len());
            for (index, sample) in track.samples.iter().enumerate() {
                let who = format!("{rel} {case:?} sample {index}");
                assert_no_fact_from_ciphertext(
                    video_picture_facts(&track.spec.config, sample),
                    &who,
                );
                assert_eq!(
                    sample.flags.is_sync, clear.tracks[0].samples[index].flags.is_sync,
                    "{who}: the key-frame flag is the container's"
                );
            }
            let decrypted = decrypt(&repackaged, keys()).expect("decrypt");
            let track = &decrypted.tracks[0];
            for (index, sample) in track.samples.iter().enumerate() {
                let who = format!("{rel} {case:?} sample {index}");
                let original = &clear.tracks[0].samples[index];
                assert!(sample.protection.is_none(), "{who}");
                assert_eq!(sample.data, base.tracks[0].samples[index].data, "{who}");
                assert_eq!(
                    video_picture_facts(&track.spec.config, sample),
                    want[index],
                    "{who}"
                );
                assert_eq!(
                    sample.opens_idr(codec, NAL_LENGTH_SIZE),
                    original.opens_idr(codec, NAL_LENGTH_SIZE),
                    "{who}"
                );
            }
        }
    }
}

#[test]
fn the_map_the_encryptor_writes_leaves_the_slice_header_readable_before_decryption() {
    for rel in CASES {
        let clear = video_only(rel);
        let want = clear_facts(&clear);
        for scheme in [CencScheme::Cenc, CencScheme::Cens, CencScheme::Cbcs] {
            let protected = encrypt(&clear, scheme, SubsamplePolicy::Video);
            let track = &protected.tracks[0];
            for (index, sample) in track.samples.iter().enumerate() {
                assert!(
                    sample.protection.is_some(),
                    "{rel} {scheme:?} sample {index}"
                );
                assert_eq!(
                    video_picture_facts(&track.spec.config, sample),
                    want[index],
                    "{rel} {scheme:?} sample {index}: the slice header is clear"
                );
            }
        }
    }
}

#[test]
fn a_map_that_leaves_the_slice_header_clear_lets_it_be_read() {
    let clear = video_only("ts/h264/interlaced.ts");
    let want = clear_facts(&clear);
    let track = &clear.tracks[0];
    for (index, original) in track.samples.iter().enumerate() {
        let mut sample: Sample = original.clone();
        let len = u16::try_from(sample.data.len()).expect("small sample");
        let mut protection = transmux::ir::SampleProtection {
            iv: bytes::Bytes::new(),
            subsamples: vec![isobmff::cenc::SubSampleEntry {
                bytes_of_clear_data: len,
                bytes_of_protected_data: 0,
            }],
            key_group: None,
            keyed_entry: None,
        };
        sample.protection = Some(std::sync::Arc::new(protection.clone()));
        assert_eq!(
            video_picture_facts(&track.spec.config, &sample),
            want[index],
            "an all-clear map is readable"
        );
        protection.subsamples[0].bytes_of_clear_data = 1;
        protection.subsamples[0].bytes_of_protected_data = u32::from(len) - 1;
        sample.protection = Some(std::sync::Arc::new(protection));
        assert_eq!(
            video_picture_facts(&track.spec.config, &sample),
            None,
            "a one-byte clear run reaches no slice header"
        );
    }
}

#[test]
fn real_ffmpeg_cenc_file_decrypts_to_the_facts_of_its_clear_source() {
    let clear = video_only("ts/h264/main.ts");
    let want = clear_facts(&clear);
    let bytes = std::fs::read(test_fixtures::path("mp4/cenc.mp4")).expect("fixture");
    let protected = media_from_mp4(&bytes, CollectMode::Seekable).expect("demux");
    let track = &protected.tracks[0];
    for (index, sample) in track.samples.iter().enumerate() {
        let before = video_picture_facts(&track.spec.config, sample);
        assert!(
            before.is_none() || before == want[index],
            "sample {index}: a fact before decryption is the clear original's or absent"
        );
    }
    let decrypted = decrypt(&protected, keys()).expect("decrypt");
    for (index, sample) in decrypted.tracks[0].samples.iter().enumerate() {
        assert_eq!(
            video_picture_facts(&decrypted.tracks[0].spec.config, sample),
            want[index],
            "sample {index}"
        );
        assert_eq!(
            sample.flags.is_sync, clear.tracks[0].samples[index].flags.is_sync,
            "sample {index}"
        );
    }
}

fn conformance(name: &str) -> Option<Vec<u8>> {
    let root = test_fixtures::conformance("transmux protected_syntax")?;
    let path = root.join(CONFORMANCE_DIR).join(name);
    Some(std::fs::read(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display())))
}

#[test]
fn conformance_cenc_file_reads_no_fact_from_ciphertext() {
    let Some(bytes) = conformance("video_cenc_128iv.mp4") else {
        return;
    };
    let protected = media_from_mp4(&bytes, CollectMode::Seekable).expect("demux");
    let track = &protected.tracks[0];
    let decrypted = decrypt(
        &protected,
        KeyMap::new().with_key(CONFORMANCE_KID, CONFORMANCE_KEY),
    )
    .expect("decrypt");
    for (index, sample) in track.samples.iter().enumerate() {
        let clear_sample = &decrypted.tracks[0].samples[index];
        let after = video_picture_facts(&decrypted.tracks[0].spec.config, clear_sample);
        assert!(after.is_some(), "sample {index}");
        let before = video_picture_facts(&track.spec.config, sample);
        assert!(
            before.is_none() || before == after,
            "sample {index}: a fact before decryption is the clear one or absent"
        );
        assert_eq!(sample.flags.is_sync, clear_sample.flags.is_sync);
    }
}

fn patch_scheme(bytes: &[u8], four_cc: &[u8; 4]) -> Vec<u8> {
    let mut patched = bytes.to_vec();
    let at = patched
        .windows(SCHM.len())
        .position(|window| window == SCHM)
        .expect("a schm box");
    let start = at + SCHM.len() + SCHM_SCHEME_TYPE_OFFSET - SCHM.len();
    patched[start..start + 4].copy_from_slice(four_cc);
    patched
}

fn assert_unrecognised_passes_through(bytes: &[u8], scheme_type: [u8; 4]) {
    let media = media_from_mp4(bytes, CollectMode::Seekable).expect("demux");
    let spec = &media.tracks[0].spec;
    assert!(spec.protection.is_none());
    let carried = spec
        .unrecognised_protection
        .as_ref()
        .expect("an unrecognised protection is recorded");
    assert_eq!(carried.scheme_type, scheme_type);

    let raw = crate::cmaf::package(&media).expect("CmafMuxStage output");
    let init = carry_unrecognised_protection(
        &raw,
        spec.track_id,
        carried,
        &test_harness::isobmff_limits(),
    )
    .expect("sinf carried");
    assert!(
        init.windows(carried.sinf.len())
            .any(|window| window == carried.sinf.as_ref()),
        "the source's sinf box is written back byte for byte"
    );
    let again = media_from_mp4(&init, CollectMode::Seekable).expect("demux repackaged");
    let after = &again.tracks[0];
    assert_eq!(after.spec.unrecognised_protection.as_ref(), Some(carried));
    assert_eq!(after.samples.len(), media.tracks[0].samples.len());
    for (index, (have, want)) in after
        .samples
        .iter()
        .zip(&media.tracks[0].samples)
        .enumerate()
    {
        assert_eq!(have.data, want.data, "sample {index} bytes");
        assert_eq!(have.protection, want.protection, "sample {index} aux");
        assert_eq!(have.flags, want.flags, "sample {index} flags");
        assert_eq!(have.timing, want.timing, "sample {index} timing");
    }

    let refusal = |result: Result<Media, Error>| match result {
        Err(Error::UnrecognisedProtectionScheme {
            track,
            scheme_type: refused,
            ..
        }) => (track, refused),
        other => panic!("expected a typed refusal, got {:?}", other.map(|_| ())),
    };
    let wanted = (spec.track_id, scheme_type);
    assert_eq!(refusal(decrypt(&media, keys())), wanted);
    let mut encryptor = CencEncryptStage::new(
        KEY,
        EncryptConfig::new(CencScheme::Cenc, KID, SubsamplePolicy::Video),
    )
    .expect("encryptor");
    assert_eq!(
        refusal(crate::cenc_support::run(&mut encryptor, &media)),
        wanted
    );
}

#[test]
fn unregistered_schemes_pass_through_untouched_and_are_refused_on_decrypt_and_encrypt() {
    let Some(source) = conformance("video_cenc_128iv.mp4") else {
        return;
    };
    for four_cc in [b"sve1", b"zzzz"] {
        assert_unrecognised_passes_through(&patch_scheme(&source, four_cc), *four_cc);
    }
}

#[test]
fn real_cens_and_cbc1_conformance_files_pass_through_untouched() {
    for (name, scheme) in [
        ("video_cens_128iv.mp4", CencScheme::Cens),
        ("video_cens_64iv.mp4", CencScheme::Cens),
        ("video_cbc1.mp4", CencScheme::Cbc1),
    ] {
        let Some(bytes) = conformance(name) else {
            return;
        };
        let media = media_from_mp4(&bytes, CollectMode::Seekable).expect("demux");
        let spec = &media.tracks[0].spec;
        let protection = spec.protection.as_ref().expect("a recognised protection");
        assert_eq!(protection.scheme, scheme, "{name}");
        assert!(spec.unrecognised_protection.is_none(), "{name}");

        let raw = crate::cmaf::package(&media).expect("CmafMuxStage output");
        let init = protect_init_segment(
            &raw,
            spec.track_id,
            protection,
            &test_harness::isobmff_limits(),
        )
        .expect("protection written back");
        let again = media_from_mp4(&init, CollectMode::Seekable).expect("demux repackaged");
        let after = &again.tracks[0];
        assert_eq!(
            after
                .spec
                .protection
                .as_ref()
                .map(|p| (p.scheme, p.tenc.clone())),
            Some((protection.scheme, protection.tenc.clone())),
            "{name}"
        );
        assert_eq!(after.samples.len(), media.tracks[0].samples.len(), "{name}");
        for (index, (have, want)) in after
            .samples
            .iter()
            .zip(&media.tracks[0].samples)
            .enumerate()
        {
            assert_eq!(have.data, want.data, "{name}: sample {index} bytes");
            assert_eq!(
                have.protection, want.protection,
                "{name}: sample {index} aux"
            );
        }
    }
}

fn element(id: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = id.to_vec();
    out.push(0x80 | u8::try_from(body.len()).expect("small element"));
    out.extend_from_slice(body);
    out
}

fn matroska_with_track_encoding(encoded: bool) -> Vec<u8> {
    let mut entry = Vec::new();
    entry.extend(element(&[0xD7], &[1]));
    entry.extend(element(&[0x73, 0xC5], &[1]));
    entry.extend(element(&[0x83], &[1]));
    entry.extend(element(&[0x86], b"V_UNKNOWN"));
    if encoded {
        let encryption = element(&[0x50, 0x35], &element(&[0x47, 0xE1], &[5]));
        let mut encoding = element(&[0x50, 0x31], &[0]);
        encoding.extend(element(&[0x50, 0x32], &[1]));
        encoding.extend(element(&[0x50, 0x33], &[1]));
        encoding.extend(encryption);
        entry.extend(element(&[0x6D, 0x80], &element(&[0x62, 0x40], &encoding)));
    }
    let tracks = element(&[0x16, 0x54, 0xAE, 0x6B], &element(&[0xAE], &entry));
    let mut cluster = element(&[0xE7], &[0]);
    cluster.extend(element(&[0xA3], &[0x81, 0, 0, 0x80, 1, 2, 3]));
    let mut segment = tracks;
    segment.extend(element(&[0x1F, 0x43, 0xB6, 0x75], &cluster));
    let mut file = element(&[0x1A, 0x45, 0xDF, 0xA3], &element(&[0x42, 0x82], b"webm"));
    file.extend(element(&[0x18, 0x53, 0x80, 0x67], &segment));
    file
}

#[test]
fn a_matroska_track_with_content_encryption_is_not_announced_as_clear() {
    let clear = test_harness::collect::media_from_matroska(
        &matroska_with_track_encoding(false),
        CollectMode::Seekable,
    )
    .expect("demux");
    assert_eq!(clear.tracks.len(), 1);
    let encrypted_bytes = matroska_with_track_encoding(true);
    let error = test_harness::collect::media_from_matroska(&encrypted_bytes, CollectMode::Seekable)
        .expect_err("an encrypted-only Matroska file has no playable track");
    let causes = match error {
        transmux::error::Error::NoMatroskaPlayableTrack { causes, .. } => causes,
        other => panic!("the error names the dropped tracks: {other:?}"),
    };
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(
        causes[0].reason,
        transmux::ir::AbandonReason::ContentEncrypted,
        "the one skipped track names its reason"
    );
    assert!(causes[0].cause.is_none());

    use broadcast_core::stage::Stage as _;
    use transmux::DemuxEvent;
    use transmux::matroska_demux::{MatroskaDemux, MatroskaDemuxConfig, MatroskaInput};
    let config = MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Headend)
        .with_limits(test_harness::collect::matroska_limits())
        .with_max_held_bytes(64 << 20)
        .with_max_unspaced_hold_bytes(64 << 20);
    let mut demux = MatroskaDemux::sequential(config);
    let mut skipped = 0;
    for piece in encrypted_bytes.chunks(512) {
        demux
            .feed(
                MatroskaInput::Next(piece),
                broadcast_core::stage::Instant::ZERO,
            )
            .expect("feed");
        while let Some(event) = demux.poll() {
            if let DemuxEvent::TrackAbandoned { .. } = event {
                skipped += 1;
            }
        }
    }
    assert_eq!(
        skipped, 1,
        "the encrypted track is skipped once, not announced"
    );
}

fn cbcs_bytes_under_an_unrecognised_scheme() -> Vec<u8> {
    let clear = video_only("ts/h264/interlaced.ts");
    let mut encrypted = encrypt(&clear, CencScheme::Cbcs, SubsamplePolicy::WholeSample);
    for sample in &mut encrypted.tracks[0].samples {
        sample.protection = None;
    }
    let raw = crate::cmaf::package(&encrypted).expect("CmafMuxStage output");
    let protected = protect_init_segment(
        &raw,
        encrypted.tracks[0].spec.track_id,
        encrypted.tracks[0]
            .spec
            .protection
            .as_ref()
            .expect("protected track"),
        &test_harness::isobmff_limits(),
    )
    .expect("sinf");
    patch_scheme(&protected, b"zzzz")
}

fn cbcs_under_an_unrecognised_scheme() -> Media {
    media_from_mp4(
        &cbcs_bytes_under_an_unrecognised_scheme(),
        CollectMode::Seekable,
    )
    .expect("demux")
}

#[test]
fn an_unrecognised_scheme_track_without_auxiliary_data_passes_through_untouched() {
    assert_unrecognised_passes_through(&cbcs_bytes_under_an_unrecognised_scheme(), *b"zzzz");
}

#[test]
fn every_sample_of_an_unrecognised_scheme_track_carries_the_fact_without_auxiliary_data() {
    let media = cbcs_under_an_unrecognised_scheme();
    let track = &media.tracks[0];
    assert!(track.spec.unrecognised_protection.is_some());
    assert!(!track.samples.is_empty());
    for (index, sample) in track.samples.iter().enumerate() {
        let protection = sample
            .protection
            .as_deref()
            .unwrap_or_else(|| panic!("sample {index} states its protection"));
        assert!(protection.iv.is_empty() && protection.subsamples.is_empty());
        assert!(
            sample.readable_prefix().is_empty(),
            "sample {index}: a whole-sample map leaves nothing to read"
        );
    }
}

#[test]
fn a_direct_reader_of_an_unrecognised_scheme_sample_takes_the_container_flag() {
    let media = cbcs_under_an_unrecognised_scheme();
    let track = &media.tracks[0];
    let length_size = NAL_LENGTH_SIZE;
    let mut join = transmux::live_join::LiveJoin::new(NalCodec::Avc, length_size);
    let mut joined_at = None;
    for (index, sample) in track.samples.iter().enumerate() {
        assert_eq!(
            sample.opens_idr(NalCodec::Avc, length_size),
            sample.flags.is_sync,
            "sample {index}"
        );
        if matches!(
            join.push(sample),
            transmux::live_join::JoinDecision::JoinPoint(_)
        ) {
            joined_at.get_or_insert(index);
        }
    }
    let first_sync = track
        .samples
        .iter()
        .position(|sample| sample.flags.is_sync)
        .expect("a sync sample");
    assert_eq!(joined_at, Some(first_sync));
}

fn derived_alone(encrypted: &Media) -> Result<test_harness::collect::CollectedTrack, Error> {
    test_harness::collect::derive_iframe_track(&encrypted.tracks[0])
}

#[test]
fn trick_play_of_protected_video_stays_decryptable_sample_by_sample() {
    for rel in CASES {
        let clear = video_only(rel);
        for case in policies() {
            let who = format!("{rel} {case:?}");
            let base = comparison_base(&clear, case);
            let keyframes: Vec<&Sample> = base.tracks[0]
                .samples
                .iter()
                .filter(|sample| sample.flags.is_sync)
                .collect();
            let encrypted = encrypt_case(&clear, case);
            let derived = derived_alone(&encrypted).expect("derive");
            assert!(
                derived.spec.protection.is_some(),
                "{who}: labelled protected"
            );
            assert_eq!(derived.samples.len(), keyframes.len(), "{who}");
            let source_protection: Vec<_> = encrypted.tracks[0]
                .samples
                .iter()
                .filter(|sample| sample.flags.is_sync)
                .map(|sample| sample.protection.clone())
                .collect();
            for (index, sample) in derived.samples.iter().enumerate() {
                assert!(sample.protection.is_some(), "{who}: sample {index}");
                assert_eq!(sample.protection, source_protection[index], "{who}");
            }
            let decrypted = decrypt(
                &Media::new(vec![derived], encrypted.movie_timescale),
                keys(),
            )
            .expect("decrypt the derived track");
            for (index, (have, want)) in decrypted.tracks[0]
                .samples
                .iter()
                .zip(&keyframes)
                .enumerate()
            {
                assert_eq!(
                    have.data, want.data,
                    "{who}: keyframe {index} decrypts to the clear one"
                );
            }
        }
    }
}

#[test]
fn trick_play_labelling_protected_samples_as_clear_is_refused() {
    let clear = video_only(CASES[0]);
    let mut encrypted = encrypt(&clear, CencScheme::Cenc, SubsamplePolicy::Video);
    encrypted.tracks[0].spec.protection = None;
    let source = encrypted.tracks[0].spec.track_id;
    match derived_alone(&encrypted) {
        Err(Error::CencUnexpectedSampleProtection { track, .. }) => assert_eq!(track, source),
        other => panic!(
            "expected a typed refusal, got {:?}",
            other.map(|t| t.samples.len())
        ),
    }
}

#[test]
fn trick_play_of_an_unrecognised_scheme_track_carries_the_fact() {
    let media = cbcs_under_an_unrecognised_scheme();
    let derived = derived_alone(&media).expect("derive");
    assert_eq!(
        derived.spec.unrecognised_protection,
        media.tracks[0].spec.unrecognised_protection
    );
    assert!(!derived.samples.is_empty());
    for (index, sample) in derived.samples.iter().enumerate() {
        assert!(
            sample.protection.is_some(),
            "sample {index} states its protection"
        );
        assert!(sample.readable_prefix().is_empty());
    }
}

fn protected_video() -> Media {
    encrypt(
        &video_only(CASES[0]),
        CencScheme::Cenc,
        SubsamplePolicy::Video,
    )
}

fn assert_refused(error: &Error, track: broadcast_core::ids::TrackId, output: &str) {
    match error {
        Error::ProtectionNotCarried {
            track: refused,
            output: from,
            ..
        } => assert_eq!((*refused, *from), (track, output)),
        other => panic!("{output}: expected ProtectionNotCarried, got {other:?}"),
    }
}

fn cli_refusal(file: &str, format: transmux::cli::OutputFormat) -> Error {
    use transmux::cli::{CliError, Opts};
    let opts = Opts {
        format,
        segment_duration: 1,
        ..Opts::default()
    };
    match test_harness::cli_run::run_bytes(&test_fixtures::read(file), &opts) {
        Err(CliError::Transmux(error)) => error,
        Err(CliError::Flv(transmux::FlvError::Codec(error))) => error,
        other => panic!(
            "{format}: expected a typed refusal, got {:?}",
            other.map(|_| ())
        ),
    }
}

#[test]
fn cli_outputs_without_carriage_for_common_encryption_refuse_protected_input() {
    use transmux::cli::OutputFormat;
    let names = [
        (OutputFormat::Ts, "MPEG-2 TS"),
        (OutputFormat::TsHls, "TS HLS"),
        (OutputFormat::Progressive, "progressive MP4"),
        (OutputFormat::Mkv, "Matroska"),
        (OutputFormat::Flv, "FLV"),
        (OutputFormat::Smooth, "Smooth Streaming"),
    ];
    for file in ["mp4/h264-cenc.mp4", "mp4/h264-cbcs.mp4", "mp4/cenc.mp4"] {
        for (format, output) in names {
            let error = cli_refusal(file, format);
            assert_refused(&error, broadcast_core::ids::TrackId::new(1), output);
        }
    }
}

#[test]
fn cmaf_outputs_carry_protected_input() {
    use transmux::cli::{Opts, OutputFormat};
    for format in [
        OutputFormat::Cmaf,
        OutputFormat::Hls,
        OutputFormat::LlHls,
        OutputFormat::Dash,
    ] {
        let opts = Opts {
            format,
            segment_duration: 1,
            ..Opts::default()
        };
        test_harness::cli_run::run_bytes(&test_fixtures::read("mp4/h264-cenc.mp4"), &opts)
            .unwrap_or_else(|error| panic!("{format}: {error}"));
    }
}

#[test]
fn rtp_and_rtmp_refuse_a_protected_track_and_a_protected_sample() {
    use broadcast_core::stage::{Instant, Stage};
    use transmux::mux_stage::MuxInput;
    let media = protected_video();
    let track = &media.tracks[0];
    let id = track.spec.track_id;
    let announce = || MuxInput::Track(Box::new(track.spec.clone()));
    let mut rtp = transmux::RtpPacketiserStage::new(1200);
    let error = rtp.feed(announce(), Instant::ZERO).expect_err("refused");
    assert_refused(&error, id, "the RTP packetiser");
    let mut rtmp = transmux::RtmpMuxStage::new(test_harness::rtmp_chunk_limits());
    match rtmp.feed(announce(), Instant::ZERO) {
        Err(transmux::RtmpFlvError::Flv(transmux::FlvError::Codec(error))) => {
            assert_refused(&error, id, "RTMP");
        }
        other => panic!("RTMP: expected a typed refusal, got {other:?}"),
    }
    let mut clear_spec = track.spec.clone();
    clear_spec.protection = None;
    let mut clear = transmux::RtpPacketiserStage::new(1200);
    clear
        .feed(MuxInput::Track(Box::new(clear_spec)), Instant::ZERO)
        .expect("a clear track is announced");
    let sample = track.samples[0].clone();
    assert!(sample.protection.is_some());
    let error = clear
        .feed(MuxInput::Sample { track: id, sample }, Instant::ZERO)
        .expect_err("a protected sample is refused");
    assert_refused(&error, id, "the RTP packetiser");
}
