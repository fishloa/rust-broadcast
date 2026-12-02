#![no_main]

use libfuzzer_sys::fuzz_target;

// Fuzz the CENC per-sample aux-info box parsers — `senc` (ISO/IEC 23001-7
// §12.3), `saiz` (ISO/IEC 14496-12:2026 §8.7.8) and `saio` (§8.7.9).
//
// These read third-party media (a protected fMP4 arriving over the network), and
// every one of them takes a sample/entry count straight off the wire before
// sizing a `Vec`. They must never panic and never allocate on an unverified
// count: `senc`'s `sample_count` at 0xFFFFFFFF in a 20-byte box previously asked
// the allocator for hundreds of GB and aborted the process.
//
// The first three bytes of the input drive the out-of-band parameters a real
// caller would supply from the track's `tenc`/FullBox header (per-sample IV
// size, version, flags), so the fuzzer explores every branch — including the
// degenerate "no per-sample IV and no subsample map" shape — rather than only
// the default one.
fuzz_target!(|data: &[u8]| {
    if data.len() < 3 {
        return;
    }
    let per_sample_iv_size = data[0];
    let version = data[1];
    let flags = u32::from(data[2]);
    let body = &data[3..];

    let _ =
        isobmff::cenc::SampleEncryptionBox::parse_body(body, version, flags, per_sample_iv_size);
    let _ = isobmff::cenc::SampleAuxInfoSizesBox::parse_body(body, version, flags);
    let _ = isobmff::cenc::SampleAuxInfoOffsetsBox::parse_body(body, version, flags);
    // The `seig` entry (single- or multi-key) and, for a multi-key one, the
    // keyed `senc` entry its samples carry.
    if let Ok(entry) = isobmff::cenc::SampleEncryptionGroupEntry::parse(body) {
        let mut written = vec![0u8; broadcast_core::Serialize::serialized_len(&entry)];
        let _ = broadcast_core::Serialize::serialize_into(&entry, &mut written);
        if entry.is_multi_key() {
            let mut at = 0;
            while let Ok((info, next)) =
                isobmff::cenc::MultiKeySampleInfo::parse_at(
                    body,
                    at,
                    entry.keys(),
                    isobmff::cenc::KeyIndexWidth::Wide,
                )
            {
                let mut again = vec![0u8; info.encoded_len()];
                let wrote = info.write_into(&mut again, 0).expect("a parsed entry writes");
                assert_eq!(wrote, again.len());
                assert_eq!(again[..], body[at..next]);
                at = next;
            }
        }
    }
    // The full-box entry points too (they re-read version/flags from the bytes).
    let _ = isobmff::cenc::SampleAuxInfoSizesBox::parse_box(data);
    let _ = isobmff::cenc::SampleAuxInfoOffsetsBox::parse_box(data);
});
