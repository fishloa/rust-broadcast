//! The two reads every AV1 and VP9 header parser makes: one bit as a flag and
//! one field of up to 32 bits, with this crate's error.

use broadcast_core::bits::{BitError, BitReader};
use broadcast_core::error::InvalidValue;

use crate::error::{Error, Result};

pub(crate) fn read_flag(reader: &mut BitReader<'_>, what: &'static str) -> Result<bool> {
    reader
        .read_bool(what)
        .map_err(BitError::into_error::<Error>)
}

pub(crate) fn read_field(
    reader: &mut BitReader<'_>,
    width: u32,
    what: &'static str,
) -> Result<u32> {
    let value = reader
        .read_bits(width, what)
        .map_err(BitError::into_error::<Error>)?;
    u32::try_from(value).map_err(|_| Error::from(InvalidValue::new(what, value, "a 32-bit field")))
}
