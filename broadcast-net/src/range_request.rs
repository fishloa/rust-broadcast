//! Selecting the byte range an HTTP `GET` asks for (RFC 9110 §13.1.5,
//! §14.1-14.4, §15.3.7, §15.5.17).
//!
//! Given a request's `Range` and `If-Range` field values and the length of
//! the representation being served, [`select`] answers which bytes to send
//! and what the response's status must be. It decides the policy and nothing
//! else: no header map, no socket, no body, so an HTTP adapter renders the
//! answer in its own framework.
//!
//! The policy is the one the HLS origin has always applied to its
//! init/segment/part resources:
//!
//! - no `Range` (or one the helper must ignore) is a [`Selection::Full`];
//! - a single satisfiable `bytes=` range is a [`Selection::Partial`] range,
//!   including a suffix (`bytes=-N`) and an open-ended (`bytes=a-`) one
//!   (§14.1.2);
//! - an unsatisfiable range (first byte position at or past the length) is
//!   [`Selection::Unsatisfiable`] (§15.5.17);
//! - multiple ranges are a [`Selection::Full`]: `multipart/byteranges` is
//!   deliberately not implemented and §14.2 permits answering `200`;
//! - a non-`bytes` unit or a syntactically invalid `Range` is ignored
//!   (§14.2);
//! - an `If-Range` is honoured in the safe, spec-correct way for a resource
//!   that carries no validator: the `Range` is ignored and the whole
//!   representation is served (§13.1.5);
//! - a suffix longer than the representation selects all of it (§14.1.2).

use alloc::vec::Vec;

use broadcast_core::range::ByteRange;

/// The status a selected answer is served with (RFC 9110 §15.2.1, §15.3.7,
/// §15.5.17).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RangeStatus {
    /// `200 OK`: the whole representation.
    Ok,
    /// `206 Partial Content`: the span, with `Content-Range`.
    PartialContent,
    /// `416 Range Not Satisfiable`, with `Content-Range: bytes */<length>`.
    RangeNotSatisfiable,
}

impl RangeStatus {
    /// The status code as a number.
    #[must_use]
    pub fn code(self) -> u16 {
        match self {
            Self::Ok => 200,
            Self::PartialContent => 206,
            Self::RangeNotSatisfiable => 416,
        }
    }
}

/// What a request's `Range` selects out of a representation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Selection {
    /// The whole representation (`200 OK`).
    Full,
    /// The named span of it (`206 Partial Content`); [`select`] only returns a
    /// non-empty one.
    Partial(ByteRange),
    /// No byte of it (`416 Range Not Satisfiable`).
    Unsatisfiable,
}

impl Selection {
    /// The status this selection is served with.
    #[must_use]
    pub fn status(&self) -> RangeStatus {
        match self {
            Self::Full => RangeStatus::Ok,
            Self::Partial(_) => RangeStatus::PartialContent,
            Self::Unsatisfiable => RangeStatus::RangeNotSatisfiable,
        }
    }

    /// The bytes to send from `representation`.
    ///
    /// `None` when a [`Selection::Partial`] span is empty (a `206` names at
    /// least one byte) or does not lie wholly inside `representation` — the caller passed a length other than the one this
    /// selection was made against (every selection [`select`] returns is
    /// resolved against the length it was given). A partial answer is then
    /// served as the whole representation
    /// ([`Selection::over`]).
    #[must_use]
    pub fn bytes<'a>(&self, representation: &'a [u8]) -> Option<&'a [u8]> {
        match self {
            Self::Full => Some(representation),
            Self::Partial(span) if !span.is_empty() => {
                let start = usize::try_from(span.offset()).ok()?;
                let len = usize::try_from(span.len()).ok()?;
                representation.get(start..start.checked_add(len)?)
            }
            Self::Partial(_) => None,
            Self::Unsatisfiable => Some(&[]),
        }
    }

    /// `self` resolved against `representation`'s own length: a partial span
    /// that does not lie inside it answers [`Selection::Full`], exactly as a
    /// range the request did not make would.
    #[must_use]
    pub fn over<B>(self, representation: &B) -> Self
    where
        B: AsRef<[u8]> + ?Sized,
    {
        match self {
            Self::Partial(_) if self.bytes(representation.as_ref()).is_none() => Self::Full,
            other => other,
        }
    }
}

/// One `byte-range-spec` (RFC 9110 §14.1.1), already resolved against the
/// representation's length.
enum Spec {
    /// `bytes=<first>-`: from `first` to the end.
    From(u64),
    /// `bytes=<first>-<last>`, both inclusive.
    Within(u64, u64),
    /// `bytes=-<suffix>`: the last `suffix` bytes.
    Suffix(u64),
}

/// The range unit and its `=`, matched without regard to case (RFC 9110 §14.1).
const BYTES_PREFIX: &str = "bytes=";

/// Parse a `Range` field value into its `bytes=` specs; `None` for any other
/// unit or a malformed value (§14.1.1's grammar: `bytes=<spec>[,...]`, each
/// spec `first-last`, `first-` or `-suffix`).
fn specs(value: &str) -> Option<Vec<Spec>> {
    let (unit, list) = value.trim().split_at_checked(BYTES_PREFIX.len())?;
    if !unit.eq_ignore_ascii_case(BYTES_PREFIX) {
        return None;
    }
    let mut out = Vec::new();
    for item in list.split(',') {
        let item = item.trim();
        let (first, last) = item.split_once('-')?;
        let spec = if first.is_empty() {
            Spec::Suffix(digits(last)?)
        } else {
            let first = digits(first)?;
            if last.is_empty() {
                Spec::From(first)
            } else {
                let last = digits(last)?;
                if last < first {
                    return None;
                }
                Spec::Within(first, last)
            }
        };
        out.push(spec);
    }
    (!out.is_empty()).then_some(out)
}

/// Decimal digits only (no sign, no whitespace); `None` on overflow.
fn digits(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// What `range` and `if_range` (the field values as sent, `None` when
/// absent) select out of a representation `length` bytes long.
///
/// A single `byte-range-spec` resolves with the `Range` header's own
/// rules; two or more, or a spec the grammar rejects, are [`Selection::Full`]
/// because this helper never assembles `multipart/byteranges`.
#[must_use]
pub fn select(range: Option<&str>, if_range: Option<&str>, length: u64) -> Selection {
    if if_range.is_some() {
        return Selection::Full;
    }
    let Some(value) = range else {
        return Selection::Full;
    };
    let Some(specs) = specs(value) else {
        return Selection::Full;
    };
    let [spec] = specs.as_slice() else {
        return Selection::Full;
    };
    resolved(spec, length)
}

fn resolved(spec: &Spec, length: u64) -> Selection {
    match *spec {
        Spec::Suffix(suffix) => {
            if length == 0 || suffix == 0 {
                return Selection::Unsatisfiable;
            }
            let span = suffix.min(length);
            ByteRange::from_inclusive(length - span, length - 1)
                .map_or(Selection::Full, Selection::Partial)
        }
        Spec::From(first) => span(first, length.saturating_sub(1), length),
        Spec::Within(first, last) => span(first, last.min(length.saturating_sub(1)), length),
    }
}

fn span(first: u64, last: u64, length: u64) -> Selection {
    if length == 0 || first >= length || first > last {
        return Selection::Unsatisfiable;
    }
    ByteRange::from_inclusive(first, last).map_or(Selection::Full, Selection::Partial)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn partial(first: u64, last: u64) -> Selection {
        Selection::Partial(ByteRange::new(first, last - first + 1))
    }

    #[test]
    fn no_range_and_an_if_range_are_the_whole_representation() {
        assert_eq!(select(None, None, 100), Selection::Full);
        assert_eq!(select(None, Some("\"v1\""), 100), Selection::Full);
        assert_eq!(
            select(Some("bytes=0-9"), Some("\"v1\""), 100),
            Selection::Full
        );
    }

    #[test]
    fn the_range_unit_is_matched_without_regard_to_case() {
        assert_eq!(select(Some("Bytes=0-9"), None, 100), partial(0, 9));
        assert_eq!(select(Some("BYTES=0-9"), None, 100), partial(0, 9));
        assert_eq!(select(Some("bytes =0-9"), None, 100), Selection::Full);
        assert_eq!(select(Some("é=0-9"), None, 100), Selection::Full);
    }

    #[test]
    fn a_single_range_is_partial_and_clamps_its_last_position() {
        assert_eq!(select(Some("bytes=0-9"), None, 100), partial(0, 9));
        assert_eq!(select(Some("bytes=50-500"), None, 100), partial(50, 99));
        assert_eq!(select(Some("bytes=99-99"), None, 100), partial(99, 99));
        assert_eq!(select(Some(" bytes=0-9 "), None, 100), partial(0, 9));
    }

    #[test]
    fn an_open_ended_and_a_suffix_range_resolve_against_the_length() {
        assert_eq!(select(Some("bytes=90-"), None, 100), partial(90, 99));
        assert_eq!(select(Some("bytes=-10"), None, 100), partial(90, 99));
        assert_eq!(
            select(Some("bytes=-500"), None, 100),
            partial(0, 99),
            "a suffix longer than the representation selects all of it"
        );
    }

    #[test]
    fn an_unsatisfiable_range_is_its_own_answer() {
        assert_eq!(
            select(Some("bytes=100-200"), None, 100),
            Selection::Unsatisfiable
        );
        assert_eq!(
            select(Some("bytes=-0"), None, 100),
            Selection::Unsatisfiable
        );
        assert_eq!(select(Some("bytes=0-"), None, 0), Selection::Unsatisfiable);
        assert_eq!(
            Selection::Unsatisfiable.status(),
            RangeStatus::RangeNotSatisfiable
        );
        assert_eq!(RangeStatus::RangeNotSatisfiable.code(), 416);
    }

    #[test]
    fn multiple_ranges_and_a_foreign_unit_are_the_whole_representation() {
        assert_eq!(select(Some("bytes=0-9,20-29"), None, 100), Selection::Full);
        assert_eq!(select(Some("items=0-9"), None, 100), Selection::Full);
        assert_eq!(select(Some("bytes=9-0"), None, 100), Selection::Full);
        assert_eq!(select(Some("bytes=-"), None, 100), Selection::Full);
        assert_eq!(select(Some("bytes=+0-9"), None, 100), Selection::Full);
        assert_eq!(select(Some("bytes="), None, 100), Selection::Full);
    }

    #[test]
    fn the_selected_bytes_are_the_span_and_each_status_is_its_own() {
        let body = [0u8, 1, 2, 3, 4, 5, 6, 7, 8, 9];
        assert_eq!(Selection::Full.bytes(&body), Some(&body[..]));
        assert_eq!(Selection::Full.status().code(), 200);
        assert_eq!(partial(2, 5).bytes(&body), Some(&body[2..=5]));
        assert_eq!(partial(2, 5).status().code(), 206);
        assert_eq!(Selection::Unsatisfiable.bytes(&body), Some(&[][..]));
    }

    /// A span resolved against one length is `None` against a shorter
    /// representation rather than an empty slice, and `over` answers `Full`
    /// when its bytes do not lie inside it.
    #[test]
    fn a_partial_span_outside_the_representation_is_not_an_empty_slice() {
        let selection = select(Some("bytes=90-99"), None, 100);
        assert_eq!(selection, partial(90, 99));
        assert_eq!(selection.bytes(&[0u8; 100]), Some(&[0u8; 10][..]));
        assert_eq!(
            selection.bytes(&[0u8; 50]),
            None,
            "a span past the representation has no bytes in it"
        );
        let short = [0u8; 50];
        assert_eq!(selection.over(&short), Selection::Full);
        assert_eq!(selection.over(&[0u8; 100]), partial(90, 99));
    }

    #[test]
    fn an_empty_partial_span_is_not_a_partial_answer() {
        let empty = Selection::Partial(ByteRange::new(2, 0));
        assert_eq!(empty.bytes(&[0u8; 10]), None);
        assert_eq!(empty.over(&[0u8; 10]), Selection::Full);
    }
}
