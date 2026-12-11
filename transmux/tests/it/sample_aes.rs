//! HLS Sample-AES + full-segment AES-128 integration tests (issue #479).
//!
//! Gated on the `sample-aes` feature (the crypto path). Each test *bites*:
//! - the AES KAT pins the block cipher to the published NIST vector (no stub);
//! - the sample tests assert the exact clear/encrypted byte partition, not just
//!   round-trip (a raw-passthrough "encrypt" would leave the body clear and fail);
//! - the emulation-prevention test round-trips a NAL containing `00 00 03`;
//! - the EXT-X-KEY tests pin the exact tag strings.
#![cfg(feature = "sample-aes")]

use broadcast_hls::{EncryptionMethod, MediaKey, MediaPlaylist};
use transmux::sample_aes::{
    self, BLOCK_LEN, H264_CLEAR_PREFIX_LEN, H264_MIN_ENCRYPTED_NAL_LEN, aac_decrypt_frame,
    aac_encrypt_frame, ac3_decrypt_frame, ac3_encrypt_frame, aes128_decrypt_segment,
    aes128_encrypt_segment, h264_decrypt_nal, h264_encrypt_nal, iv_from_sequence_number,
};

use test_fixtures::vectors::{
    NIST_AES128_KEY as KEY, NIST_CBC_CIPHERTEXT_BLOCK_1 as CT, NIST_CBC_IV as IV,
    NIST_CBC_PLAINTEXT_BLOCK_1 as PT,
};

/// Test 1 — AES-128-CBC known-answer test via the full-segment API.
///
/// Encrypting exactly one 16-byte plaintext block yields (first block ==) the
/// published NIST ciphertext, proving real AES rather than a stub. The trailing
/// PKCS#7 padding block is dropped on decrypt, recovering the plaintext.
#[test]
fn aes128_cbc_known_answer_vector() {
    // Full-segment encrypt of one block → NIST CT block + one PKCS#7 pad block.
    let ct = aes128_encrypt_segment(&KEY, &IV, &PT);
    assert_eq!(ct.len(), 32, "one block + one full pad block");
    assert_eq!(&ct[..16], &CT, "first ciphertext block != NIST vector");
    let pt = aes128_decrypt_segment(&KEY, &IV, &ct).unwrap();
    assert_eq!(pt, PT, "KAT decrypt did not recover plaintext");
}

/// Test 2 — H.264 sample: clear leader, skip pattern, ≤48 untouched, and an
/// emulation-prevention NAL round-trip.
#[test]
fn h264_sample_pattern_and_round_trip() {
    // NAL type 5 (IDR), 200 bytes, payload chosen so escaped == raw.
    let mut nal = vec![0x65u8];
    nal.extend(core::iter::repeat_n(0xAAu8, 199));
    assert_eq!(nal.len(), 200);

    let enc = h264_encrypt_nal(&KEY, &IV, &nal);

    // First 32 bytes (1 hdr + 31 payload) unchanged.
    assert_eq!(&enc[..H264_CLEAR_PREFIX_LEN], &nal[..H264_CLEAR_PREFIX_LEN]);

    // Pattern offsets over 200 raw bytes:
    //   block1 = [32,48) ENC, skip = [48,192) CLEAR, tail = [192,200) CLEAR (<16).
    assert_ne!(&enc[32..48], &nal[32..48], "block1 must be encrypted");
    assert_eq!(&enc[48..192], &nal[48..192], "skip region must be clear");
    assert_eq!(&enc[192..200], &nal[192..200], "trailing <16 clear");

    let dec = h264_decrypt_nal(&KEY, &IV, &enc);
    assert_eq!(dec, nal, "H.264 round-trip mismatch");

    // A NAL of type 5 but <= 48 bytes is left entirely clear.
    let mut short = vec![0x65u8];
    short.extend((0u8..40).map(|i| i.wrapping_mul(9)));
    assert!(short.len() <= H264_MIN_ENCRYPTED_NAL_LEN);
    assert_eq!(
        h264_encrypt_nal(&KEY, &IV, &short),
        short,
        "short NAL untouched"
    );

    // A long non-slice NAL (type 7 SPS) is never encrypted.
    let mut sps = vec![0x67u8];
    sps.extend(core::iter::repeat_n(0x11u8, 80));
    assert_eq!(h264_encrypt_nal(&KEY, &IV, &sps), sps, "SPS untouched");

    // Emulation-prevention: a NAL whose payload contains 00 00 03 sequences
    // round-trips byte-identically (strip/reinsert correct).
    // Each group ends in a non-zero byte so no illegal 00-00-00 run spans
    // groups; `00 00 03 01` is a canonical emulation-prevention sequence.
    let mut emu = vec![0x65u8];
    for _ in 0..30 {
        emu.extend_from_slice(&[0xAA, 0x00, 0x00, 0x03, 0x01, 0x9C]);
    }
    assert!(emu.len() > H264_MIN_ENCRYPTED_NAL_LEN);
    let enc_emu = h264_encrypt_nal(&KEY, &IV, &emu);
    let dec_emu = h264_decrypt_nal(&KEY, &IV, &enc_emu);
    assert_eq!(dec_emu, emu, "emulation-prevention NAL round-trip mismatch");
}

/// Test 3 — AAC ADTS frame: header + 16-byte leader clear, CBC body, round-trip.
#[test]
fn aac_frame_round_trip_clear_leader() {
    // byte1 bit0 = 1 → 7-byte header (no CRC); frame_length 107 = header + body.
    let mut frame = vec![0xFF, 0xF1, 0x00, 0x00, 0x0D, 0x60, 0x00];
    frame.extend((0u8..100).map(|i| i.wrapping_mul(3)));

    let enc = aac_encrypt_frame(&KEY, &IV, &frame).unwrap();
    assert_eq!(enc.len(), frame.len(), "AAC has no padding");
    // 7-byte header + 16-byte leader = 23 clear bytes.
    let clear = 7 + 16;
    assert_eq!(&enc[..clear], &frame[..clear], "leader clear");
    assert_ne!(&enc[clear..], &frame[clear..], "body encrypted");

    let dec = aac_decrypt_frame(&KEY, &IV, &enc).unwrap();
    assert_eq!(dec, frame, "AAC round-trip mismatch");
}

/// AC-3 frame: 16-byte leader clear, CBC body, round-trip.
#[test]
fn ac3_frame_round_trip() {
    let mut frame = vec![0x0B, 0x77]; // AC-3 syncword
    frame.extend((0u8..90).map(|i| i.wrapping_add(5)));
    let enc = ac3_encrypt_frame(&KEY, &IV, &frame);
    assert_eq!(&enc[..16], &frame[..16], "16-byte leader clear");
    assert_eq!(ac3_decrypt_frame(&KEY, &IV, &enc), frame);
}

/// NIST SP 800-38A F.2.5 CBC-AES128.Encrypt, applied to the AC-3 protected
/// body: leader stays clear, the one plaintext block becomes the published
/// ciphertext block.
#[test]
fn ac3_frame_encrypt_matches_nist_cbc_vector() {
    let mut frame = vec![0u8; 16];
    frame.extend_from_slice(&PT);
    let enc = ac3_encrypt_frame(&KEY, &IV, &frame);
    assert_eq!(&enc[..16], &frame[..16], "leader clear");
    assert_eq!(
        &enc[16..],
        &CT,
        "protected body must be the NIST ciphertext"
    );
    assert_eq!(ac3_decrypt_frame(&KEY, &IV, &enc), frame);
}

/// Same NIST vector through the AAC path: ADTS header and 16-byte leader
/// clear, then the protected plaintext block encrypted.
#[test]
fn aac_frame_encrypt_matches_nist_cbc_vector() {
    let mut frame = vec![0xFF, 0xF1, 0x00, 0x00, 0x0D, 0x60, 0x00];
    frame.extend(core::iter::repeat_n(0u8, 16));
    frame.extend_from_slice(&PT);
    let enc = aac_encrypt_frame(&KEY, &IV, &frame).unwrap();
    assert_eq!(&enc[..23], &frame[..23], "header and leader clear");
    assert_eq!(
        &enc[23..],
        &CT,
        "protected body must be the NIST ciphertext"
    );
    assert_eq!(aac_decrypt_frame(&KEY, &IV, &enc).unwrap(), frame);
}

/// Test 4 — AES-128 full-segment: PKCS#7-padded, block-aligned length, round-trip.
#[test]
fn aes128_full_segment_padded_round_trip() {
    let segment: Vec<u8> = (0u16..300).map(|i| i as u8).collect(); // 300 bytes
    let ct = aes128_encrypt_segment(&KEY, &IV, &segment);
    assert_eq!(ct.len() % BLOCK_LEN, 0, "ciphertext block-padded");
    assert_eq!(ct.len(), 304, "300 → 304 (next multiple of 16)");
    assert_ne!(&ct[..segment.len()], &segment[..], "actually encrypted");
    let pt = aes128_decrypt_segment(&KEY, &IV, &ct).unwrap();
    assert_eq!(pt, segment, "full-segment round-trip mismatch");
    // Malformed length rejected (no panic).
    assert!(matches!(
        aes128_decrypt_segment(&KEY, &IV, &[0u8; 17]),
        Err(transmux::error::Error::InvalidInput(..))
    ));
}

/// Sample-AES §3.1: only NAL type 1 or 5 whose length is strictly greater
/// than 48 is encryptable. The bound and both type checks are asserted
/// directly, including the zero-length NAL (which must not be read as type 0
/// or as a satisfied length bound).
#[test]
fn h264_nal_encryptability_boundary() {
    assert!(
        !sample_aes::h264_nal_is_encrypted(&[0x65; 48]),
        "48 bytes is at the bound and stays clear"
    );
    assert!(
        sample_aes::h264_nal_is_encrypted(&[0x65; 49]),
        "49-byte IDR slice is encryptable"
    );
    assert!(
        !sample_aes::h264_nal_is_encrypted(&[0x65; 10]),
        "short IDR slice stays clear"
    );
    assert!(
        !sample_aes::h264_nal_is_encrypted(&[0x67; 100]),
        "an SPS (type 7) is never encrypted, however long"
    );
    assert!(!sample_aes::h264_nal_is_encrypted(&[]));
}

/// The length check is the only producer of the documented length error: a
/// zero-length or non-block-multiple segment must name the length, not fall
/// through to the PKCS#7 padding message.
#[test]
fn aes128_segment_length_errors_name_the_length() {
    const EXPECTED: &str = "AES-128 segment ciphertext length not a positive multiple of 16";
    for bad in [&[][..], &[0u8; 17][..]] {
        match aes128_decrypt_segment(&KEY, &IV, bad) {
            Err(transmux::error::Error::InvalidInput(msg)) => assert_eq!(msg, EXPECTED),
            other => panic!(
                "expected the length error for {} bytes, got {other:?}",
                bad.len()
            ),
        }
    }
}

/// Test 5 — the `EXT-X-KEY` line a parsed key renders (the tag itself is
/// `broadcast_hls`'s; this pins what a playlist pointing at an
/// `iv_from_sequence_number` IV emits) + the IV-from-sequence-number rule.
#[test]
fn ext_x_key_exact_strings() {
    let sae = MediaKey::parse(
        "METHOD=SAMPLE-AES,URI=\"skd://asset-42\",\
         KEYFORMAT=\"com.apple.streamingkeydelivery\",KEYFORMATVERSIONS=\"1\"",
    )
    .unwrap();
    assert_eq!(
        sae.to_tag_line().unwrap(),
        "#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://asset-42\",\
         KEYFORMAT=\"com.apple.streamingkeydelivery\",KEYFORMATVERSIONS=\"1\""
    );
    assert_eq!(sae.method, EncryptionMethod::SampleAes);

    let parsed = MediaPlaylist::parse(
        "#EXTM3U\n#EXT-X-VERSION:5\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n\
         #EXT-X-KEY:METHOD=AES-128,URI=\"https://keyserver.example.com/key\",\
         IV=0x00000000000000000000000000000001\n#EXTINF:4.0,\ns0.ts\n#EXT-X-ENDLIST\n",
        &test_harness::limits::hls(),
    )
    .unwrap();
    let aes = parsed.open_segment_key().unwrap().unwrap();
    assert_eq!(
        aes.to_tag_line().unwrap(),
        "#EXT-X-KEY:METHOD=AES-128,URI=\"https://keyserver.example.com/key\",\
         IV=0x00000000000000000000000000000001"
    );

    // IV-when-absent = media sequence number as u128 BE.
    let iv = iv_from_sequence_number(7);
    assert_eq!(iv, [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7]);
    assert_eq!(
        iv,
        *MediaKey::parse("METHOD=AES-128,URI=\"k\",IV=0x00000000000000000000000000000007")
            .unwrap()
            .iv
            .as_ref()
            .unwrap()
    );

    // Method label helper.
    assert_eq!(EncryptionMethod::SampleAes.name(), "SAMPLE-AES");
    assert_eq!(EncryptionMethod::Aes128.name(), "AES-128");
}
