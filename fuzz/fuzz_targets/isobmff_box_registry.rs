#![no_main]

//! A box registered through `BoxDef` and one through `BoxDefWith` parse hostile
//! bytes under caller limits: a parsed value writes back to bytes that parse
//! to the same value, and a `BoxDefWith` table never holds more entries than
//! the limit the caller passed.

#[path = "../support/isobmff_limits.rs"]
mod isobmff_limits;

use broadcast_core::{Parse, ParseWith, Serialize};
use isobmff::box_types::{BOX_HEADER_MIN_SIZE, parse_box, write_box_header};
use isobmff::registry::{BoxDef, BoxDefWith, BoxRegistry};
use isobmff::{Error, Limits};
use libfuzzer_sys::fuzz_target;

const PLAIN: [u8; 4] = *b"fzpl";
const TABLE: [u8; 4] = *b"fztb";

#[derive(Debug, Clone, PartialEq)]
struct Plain(Vec<u8>);

impl<'a> Parse<'a> for Plain {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self, Error> {
        Ok(Self(parse_box(bytes)?.0.body.to_vec()))
    }
}

impl Serialize for Plain {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        BOX_HEADER_MIN_SIZE + self.0.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize, Error> {
        let at = write_box_header(buf, &PLAIN, self.serialized_len())?;
        buf[at..at + self.0.len()].copy_from_slice(&self.0);
        Ok(at + self.0.len())
    }
}

impl BoxDef for Plain {
    const FOURCC: [u8; 4] = PLAIN;
}

#[derive(Debug, Clone, PartialEq)]
struct Table(Vec<u8>);

impl<'a> ParseWith<'a> for Table {
    type Limits = Limits;
    type Error = Error;

    fn parse_with(bytes: &'a [u8], limits: &Limits) -> Result<Self, Error> {
        let body = parse_box(bytes)?.0.body;
        if u32::try_from(body.len()).map_or(true, |len| len > limits.max_items) {
            return Err(Error::InvalidInput("fztb exceeds max_items"));
        }
        Ok(Self(body.to_vec()))
    }
}

impl Serialize for Table {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        BOX_HEADER_MIN_SIZE + self.0.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize, Error> {
        let at = write_box_header(buf, &TABLE, self.serialized_len())?;
        buf[at..at + self.0.len()].copy_from_slice(&self.0);
        Ok(at + self.0.len())
    }
}

impl BoxDefWith for Table {
    const FOURCC: [u8; 4] = TABLE;
}

fuzz_target!(|data: &[u8]| {
    let Some((&cap, bytes)) = data.split_first() else {
        return;
    };
    let limits = Limits {
        max_items: u32::from(cap),
        ..isobmff_limits::base()
    };
    let mut registry = BoxRegistry::new();
    registry.register::<Plain>().expect("a private four-CC");
    registry
        .register_with::<Table>()
        .expect("a private four-CC");
    let Ok(Some(entry)) = registry.parse(None, bytes, &limits) else {
        return;
    };
    if let Some(table) = entry.downcast_ref::<Table>() {
        assert!(
            table.0.len() <= usize::from(cap),
            "the table exceeds the limit"
        );
    }
    let written = entry.try_to_bytes().expect("a parsed box writes back");
    let again = registry
        .parse(None, &written, &limits)
        .expect("what was written parses")
        .expect("and is registered");
    assert_eq!(again, entry, "the write-back parses to a different value");
});
