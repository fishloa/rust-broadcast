use super::*;

pub(super) fn read_flag(reader: &mut BitReader<'_>, what: &'static str) -> Result<bool> {
    reader
        .read_bool(what)
        .map_err(BitError::into_error::<Error>)
}

pub(super) fn read_field(
    reader: &mut BitReader<'_>,
    width: u32,
    what: &'static str,
) -> Result<u32> {
    let value = reader
        .read_bits(width, what)
        .map_err(BitError::into_error::<Error>)?;
    u32::try_from(value).map_err(|_| Error::from(InvalidValue::new(what, value, "a 32-bit field")))
}

pub(super) fn read_byte(reader: &mut BitReader<'_>, what: &'static str) -> Result<u8> {
    read_field(reader, BITS_PER_BYTE as u32, what).map(|value| value as u8)
}

pub(super) fn read_signed(
    reader: &mut BitReader<'_>,
    width: u32,
    what: &'static str,
) -> Result<i32> {
    let magnitude = read_field(reader, width, what)?;
    let negative = read_flag(reader, what)?;
    let value = i32::try_from(magnitude)
        .map_err(|_| invalid(what, u64::from(magnitude), "a signed field"))?;
    Ok(if negative { -value } else { value })
}

pub(super) fn invalid(what: &'static str, value: u64, reason: &'static str) -> Error {
    Error::from(InvalidValue::new(what, value, reason))
}

pub(super) fn field_too_long(what: &'static str, need: usize, have: usize) -> Error {
    Error::from(OutputBufferTooSmall::new(need, have, what))
}

pub(super) fn write_field(
    writer: &mut broadcast_core::bits::BitWriter<'_>,
    value: u64,
    width: u32,
    what: &'static str,
) -> Result<()> {
    writer
        .write_bits(value, width, what)
        .map_err(BitError::into_error::<Error>)
}
