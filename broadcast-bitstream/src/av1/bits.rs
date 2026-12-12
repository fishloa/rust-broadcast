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

pub(super) fn skip_field(
    reader: &mut BitReader<'_>,
    width: usize,
    what: &'static str,
) -> Result<()> {
    reader
        .skip_bits(width, what)
        .map_err(BitError::into_error::<Error>)
}

/// `su(n)` (§4.10.6).
pub(super) fn read_su(reader: &mut BitReader<'_>, width: u32, what: &'static str) -> Result<i32> {
    let value = i64::from(read_field(reader, width, what)?);
    let sign = 1i64 << width.saturating_sub(1);
    let signed = if value & sign != 0 {
        value - (sign << 1)
    } else {
        value
    };
    Ok(signed as i32)
}

/// Why a frame-header read stopped before its end.
pub(super) enum Halt {
    /// The bitstream is malformed or truncated.
    Failed(Error),
    /// The next syntax element depends on reference state the caller's
    /// [`DecoderState`] does not hold.
    Unknown,
}

impl From<Error> for Halt {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}

pub(super) type Step<T> = core::result::Result<T, Halt>;

pub(super) fn known<T>(value: Option<T>) -> Step<T> {
    value.ok_or(Halt::Unknown)
}

/// `ns(n)` (§4.10.7): non-symmetric integer with maximum `n`.
pub(super) fn read_ns(reader: &mut BitReader<'_>, n: u32) -> Result<u32> {
    if n <= 1 {
        return Ok(0);
    }
    let w = u32::BITS - (n - 1).leading_zeros();
    let m = (1u64 << w) - u64::from(n);
    let v = u64::from(read_field(reader, w - 1, "ns value")?);
    if v < m {
        return u32::try_from(v).map_err(|_| ns_overflow(v));
    }
    let extra = u64::from(read_field(reader, 1, "ns extra bit")?);
    let value = (v << 1) - m + extra;
    u32::try_from(value).map_err(|_| ns_overflow(value))
}

fn ns_overflow(value: u64) -> Error {
    Error::from(InvalidValue::new("ns value", value, "a 32-bit value"))
}

/// `decode_subexp( numSyms )` (§5.9.28).
fn decode_subexp(reader: &mut BitReader<'_>, num_syms: u32) -> Result<u32> {
    let mut index = 0u32;
    let mut mk = 0u32;
    loop {
        let b2 = if index != 0 {
            SUBEXP_K + index - 1
        } else {
            SUBEXP_K
        };
        if b2 >= u32::BITS {
            return Err(Error::from(InvalidValue::new(
                "subexp_more_bits",
                u64::from(b2),
                "a code within numSyms",
            )));
        }
        let a = 1u32 << b2;
        if u64::from(num_syms) <= u64::from(mk) + u64::from(SUBEXP_FINAL_SPAN) * u64::from(a) {
            let bits = read_ns(reader, num_syms.saturating_sub(mk))?;
            return Ok(bits.saturating_add(mk));
        }
        if read_flag(reader, "subexp_more_bits")? {
            index += 1;
            mk = mk.saturating_add(a);
        } else {
            let bits = read_field(reader, b2, "subexp_bits")?;
            return Ok(bits.saturating_add(mk));
        }
    }
}

/// `inverse_recenter( r, v )` (§5.9.29).
fn inverse_recenter(r: i64, v: i64) -> i64 {
    if v > (r << 1) {
        v
    } else if v & 1 != 0 {
        r - ((v + 1) >> 1)
    } else {
        r + (v >> 1)
    }
}

/// `decode_signed_subexp_with_ref( low, high, r )` (§5.9.26, §5.9.27). The
/// bits read depend only on `high - low`; the value needs `r`, which is
/// `None` when the previous parameters are unknown.
fn decode_signed_subexp_with_ref(
    reader: &mut BitReader<'_>,
    low: i64,
    high: i64,
    r: Option<i64>,
) -> Result<Option<i64>> {
    let mx = high - low;
    let num_syms = u32::try_from(mx).map_err(|_| {
        Error::from(InvalidValue::new(
            "subexp range",
            mx as u64,
            "a 32-bit range",
        ))
    })?;
    let v = i64::from(decode_subexp(reader, num_syms)?);
    Ok(r.map(|r| {
        let r = r - low;
        let x = if (r << 1) <= mx {
            inverse_recenter(r, v)
        } else {
            mx - 1 - inverse_recenter(mx - 1 - r, v)
        };
        x + low
    }))
}

/// `read_global_param( type, ref, idx )` (§5.9.25).
pub(super) fn read_global_param(
    reader: &mut BitReader<'_>,
    gm_type: u8,
    idx: usize,
    previous: Option<i32>,
    allow_high_precision_mv: bool,
) -> Result<Option<i32>> {
    let (abs_bits, prec_bits) = if idx < GM_TRANSLATION_ENTRIES {
        if gm_type == GM_TRANSLATION {
            let coarse = u32::from(!allow_high_precision_mv);
            (
                GM_ABS_TRANS_ONLY_BITS - coarse,
                GM_TRANS_ONLY_PREC_BITS - coarse,
            )
        } else {
            (GM_ABS_TRANS_BITS, GM_TRANS_PREC_BITS)
        }
    } else {
        (GM_ABS_ALPHA_BITS, GM_ALPHA_PREC_BITS)
    };
    let prec_diff = WARPEDMODEL_PREC_BITS - prec_bits;
    let diagonal = idx % GM_ROW_LENGTH == GM_DIAGONAL_COLUMN;
    let round = if diagonal {
        1i64 << WARPEDMODEL_PREC_BITS
    } else {
        0
    };
    let sub = if diagonal { 1i64 << prec_bits } else { 0 };
    let mx = 1i64 << abs_bits;
    let r = previous.map(|value| (i64::from(value) >> prec_diff) - sub);
    let value = decode_signed_subexp_with_ref(reader, -mx, mx + 1, r)?;
    Ok(value.and_then(|value| i32::try_from((value << prec_diff) + round).ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_ns_handles_the_largest_range() {
        let bytes = [0xFF; 8];
        for n in [u32::MAX, u32::MAX - 1, (1 << 31) + 1] {
            let mut reader = BitReader::new(&bytes);
            let value = read_ns(&mut reader, n).expect("ns over the whole u32 range");
            assert!(value < n, "{value} < {n}");
        }
    }
}
