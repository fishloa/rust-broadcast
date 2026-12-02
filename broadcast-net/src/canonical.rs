//! Canonical decimal numbers in resource names.
//!
//! A resource name has exactly one spelling: `seg-5` names segment 5 and
//! `seg-+5` or `seg-005` name nothing. [`decimal`] is the one parse a route
//! uses for a number it took from a request path.

use core::str::FromStr;

/// `text` as a number, only when it is exactly how a writer spells it: ASCII
/// decimal digits, no sign, no whitespace, and no leading zero except `0`
/// itself. `None` for any other spelling, and for a value `T` cannot hold.
#[must_use]
pub fn decimal<T: FromStr>(text: &str) -> Option<T> {
    if text.is_empty()
        || !text.bytes().all(|b| b.is_ascii_digit())
        || (text.len() > 1 && text.starts_with('0'))
    {
        return None;
    }
    text.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::decimal;

    #[test]
    fn only_the_canonical_spelling_parses() {
        assert_eq!(decimal::<u32>("0"), Some(0));
        assert_eq!(decimal::<u32>("5"), Some(5));
        assert_eq!(decimal::<u32>("4294967295"), Some(u32::MAX));
        for refused in [
            "",
            "+5",
            "-5",
            "005",
            "00",
            " 5",
            "5 ",
            "5_0",
            "0x5",
            "४",
            "4294967296",
        ] {
            assert_eq!(decimal::<u32>(refused), None, "{refused:?}");
        }
    }
}
