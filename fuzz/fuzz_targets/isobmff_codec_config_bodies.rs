#![no_main]

use broadcast_core::{Parse, Serialize};
use isobmff::ac3::{Ac3SpecificBox, Ec3SpecificBox};
use isobmff::av1::Av1ConfigurationBox;
use isobmff::dts::DtsSpecificBox;
use isobmff::flac::FlacSpecificBox;
use isobmff::mpegh::MHADecoderConfigurationRecord;
use isobmff::opus::OpusSpecificBox;
use isobmff::vp9::Vp9ConfigurationBox;
use libfuzzer_sys::fuzz_target;

// Every codec configuration body, at any length: whatever parses is rewritten
// canonically, and the canonical bytes followed by any tail parse again and
// write back to those same bytes, so a box longer than its layout keeps its
// tail. (Reserved bits inside the layout are the canonical rewrite's concern.)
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

fuzz_target!(|data: &[u8]| {
    let Some((&tail_len, body)) = data.split_first() else {
        return;
    };
    let tail = &[0xA5u8; 4][..usize::from(tail_len % 5)];
    body_keeps_its_tail::<Ac3SpecificBox>(body, tail);
    body_keeps_its_tail::<Ec3SpecificBox>(body, tail);
    body_keeps_its_tail::<DtsSpecificBox>(body, tail);
    body_keeps_its_tail::<OpusSpecificBox>(body, tail);
    flac_keeps_its_tail(body, tail);
    body_keeps_its_tail::<Vp9ConfigurationBox>(body, tail);
    body_keeps_its_tail::<MHADecoderConfigurationRecord>(body, tail);
    body_keeps_its_tail::<Av1ConfigurationBox>(body, tail);
});
