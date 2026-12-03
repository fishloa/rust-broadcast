#![no_main]

use broadcast_core::{Parse, Serialize};
use isobmff::ac3::{Ac3SpecificBox, Ec3SpecificBox};
use isobmff::av1::Av1ConfigurationBox;
use isobmff::box_types::{BOX_HEADER_MIN_SIZE, FULLBOX_EXTRA_SIZE};
use isobmff::cenc::TrackEncryptionBox;
use isobmff::dts::DtsSpecificBox;
use isobmff::flac::FlacSpecificBox;
use isobmff::mpegh::MHADecoderConfigurationRecord;
use isobmff::opus::OpusSpecificBox;
use isobmff::vp9::Vp9ConfigurationBox;
use isobmff::{AVCConfigurationBox, HEVCConfigurationBox, VvcConfigurationBox};
use libfuzzer_sys::fuzz_target;

// Every codec configuration body, at any length: whatever parses is rewritten
// back to the bytes it was read from, reserved bits inside the layout included,
// and the bytes followed by any tail parse again and write back to those same
// bytes, so a box longer than its layout keeps its tail.
fn body_rewrites_exactly<T>(body: &[u8])
where
    T: for<'a> Parse<'a, Error = isobmff::Error> + Serialize<Error = isobmff::Error>,
{
    if let Ok(parsed) = T::parse(body) {
        assert_eq!(
            parsed.try_to_bytes().expect("a parsed body serializes"),
            body
        );
    }
}

fn box_body_rewrites_exactly(body: &[u8], header_len: usize, parsed: Option<Vec<u8>>) {
    if let Some(written) = parsed {
        assert_eq!(written[header_len..], *body);
    }
}

fn body_keeps_its_tail<T>(body: &[u8], tail: &[u8])
where
    T: for<'a> Parse<'a, Error = isobmff::Error> + Serialize<Error = isobmff::Error>,
{
    let Ok(parsed) = T::parse(body) else {
        return;
    };
    let mut extended = parsed.try_to_bytes().expect("a parsed body serializes");
    extended.extend_from_slice(tail);
    let again = T::parse(&extended).expect("canonical bytes and a tail parse");
    assert_eq!(
        again.try_to_bytes().expect("a parsed body serializes"),
        extended
    );
}

// A `dfLa` whose last metadata block is not flagged last has no end its tail
// could be told from: the tail reads as further blocks.
fn flac_keeps_its_tail(body: &[u8], tail: &[u8]) {
    if FlacSpecificBox::parse(body)
        .is_ok_and(|flac| flac.blocks.last().is_some_and(|block| block.last))
    {
        body_keeps_its_tail::<FlacSpecificBox>(body, tail);
    }
}

/// `dac3` body length: the sample-entry reader hands `Ac3SpecificBox::parse` the
/// rest of the entry, so only an exact body is checked for an exact rewrite.
const AC3_BODY_LEN: usize = 3;

fuzz_target!(|data: &[u8]| {
    let Some((&tail_len, body)) = data.split_first() else {
        return;
    };
    let tail = &[0xA5u8; 4][..usize::from(tail_len % 5)];
    body_rewrites_exactly::<OpusSpecificBox>(body);
    body_rewrites_exactly::<Vp9ConfigurationBox>(body);
    body_rewrites_exactly::<MHADecoderConfigurationRecord>(body);
    body_rewrites_exactly::<Av1ConfigurationBox>(body);
    body_rewrites_exactly::<DtsSpecificBox>(body);
    body_rewrites_exactly::<Ec3SpecificBox>(body);
    if body.len() == AC3_BODY_LEN {
        body_rewrites_exactly::<Ac3SpecificBox>(body);
    }
    box_body_rewrites_exactly(
        body,
        BOX_HEADER_MIN_SIZE,
        AVCConfigurationBox::parse_body(body)
            .ok()
            .and_then(|parsed| parsed.try_to_bytes().ok()),
    );
    box_body_rewrites_exactly(
        body,
        BOX_HEADER_MIN_SIZE,
        HEVCConfigurationBox::parse_body(body)
            .ok()
            .and_then(|parsed| parsed.try_to_bytes().ok()),
    );
    box_body_rewrites_exactly(
        body,
        BOX_HEADER_MIN_SIZE,
        VvcConfigurationBox::parse_body(body)
            .ok()
            .and_then(|parsed| parsed.try_to_bytes().ok()),
    );
    if let Some((&version, rest)) = body.split_first() {
        box_body_rewrites_exactly(
            rest,
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE,
            TrackEncryptionBox::parse_body(rest, version % 2)
                .ok()
                .and_then(|parsed| parsed.try_to_bytes().ok()),
        );
    }
    body_keeps_its_tail::<Ac3SpecificBox>(body, tail);
    body_keeps_its_tail::<Ec3SpecificBox>(body, tail);
    body_keeps_its_tail::<DtsSpecificBox>(body, tail);
    body_keeps_its_tail::<OpusSpecificBox>(body, tail);
    flac_keeps_its_tail(body, tail);
    body_keeps_its_tail::<Vp9ConfigurationBox>(body, tail);
    body_keeps_its_tail::<MHADecoderConfigurationRecord>(body, tail);
    body_keeps_its_tail::<Av1ConfigurationBox>(body, tail);
});
