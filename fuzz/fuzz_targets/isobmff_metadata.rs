#![no_main]

use broadcast_core::{ParseWith, Serialize};

#[path = "../support/isobmff_limits.rs"]
mod isobmff_limits;
use libfuzzer_sys::fuzz_target;

/// The parse must accept only a complete, compact box (`size` outside the
/// `0`/`1` sentinels and equal to the input length): the typed boxes keep the
/// body only, so a `largesize` or to-end form would not round-trip the header.
fn compact(input: &[u8]) -> bool {
    let mut size = [0u8; 4];
    size.copy_from_slice(&input[..4]);
    let size = u32::from_be_bytes(size);
    size > 1 && usize::try_from(size).ok() == Some(input.len())
}

fuzz_target!(|data: &[u8]| {
    // The `iTunSMPB` value is hex text, not a box; fuzz that parser on any
    // input and require a successful parse to reproduce its own text.
    if let Ok(text) = core::str::from_utf8(data)
        && let Ok(itunsmpb) = isobmff::metadata::Itunsmpb::parse_text(text)
    {
        assert_eq!(itunsmpb.text(), text);
        let _ = (
            itunsmpb.priming(),
            itunsmpb.padding(),
            itunsmpb.original_samples(),
        );
    }
    let limits = isobmff::gpmf::GpmfLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(8)
        .with_max_entries(1 << 12)
        .with_max_values(1 << 16);
    let (gpmf, _damage) = isobmff::gpmf::Gpmf::parse_report(data, &limits);
    assert_eq!(
        gpmf.try_to_bytes().expect("gpmf serialises"),
        data,
        "gpmf round trip"
    );
    if let Some(atom_type) = data.get(..4)
        && let Ok(atom_type) = <[u8; 4]>::try_from(atom_type)
        && let Ok(atom) = isobmff::metadata::GoProAtom::parse_body(atom_type, &data[4..])
    {
        let mut buf = vec![0u8; atom.serialized_len()];
        atom.serialize_into(&mut buf)
            .expect("gopro atom serialises");
        assert_eq!(&buf[8..], &data[4..], "gopro atom round trip");
    }
    if data.len() < 8 || !compact(data) {
        return;
    }
    match &data[4..8] {
        b"udta" => {
            if let Ok(udta) = isobmff::metadata::Udta::parse_with(data, &isobmff_limits::base()) {
                let bytes = udta.try_to_bytes().expect("udta serialises");
                assert_eq!(bytes, data, "udta round trip");
            }
        }
        b"meta" => {
            if let Ok(meta) = isobmff::metadata::Meta::parse_with(data, &isobmff_limits::base()) {
                let bytes = meta.try_to_bytes().expect("meta serialises");
                assert_eq!(bytes, data, "meta round trip");
            }
        }
        _ => {}
    }
});
