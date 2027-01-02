//! URL text helpers.
//!
//! One query-appending helper for the manifest readers that add query text to
//! a URL they were handed as text. RFC 3986 §3.4 and §3.5 separate the query
//! and the fragment; ISO/IEC 23009-1 Annex I.2.3 step 4 joins the query with
//! `?` when there is none and `&` when there is one.

use alloc::format;
use alloc::string::String;

/// Append `query` to `url`: `?` when it has none, `&` when it has one
/// (ISO/IEC 23009-1 Annex I.2.3 step 4), keeping any fragment at the end.
#[must_use]
pub fn append_query(url: &str, query: &str) -> String {
    let (base, fragment) = match url.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (url, None),
    };
    let sep = if base.contains('?') { '&' } else { '?' };
    let mut out = format!("{base}{sep}{query}");
    if let Some(f) = fragment {
        out.push('#');
        out.push_str(f);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::append_query;

    #[test]
    fn append_query_keeps_the_existing_query_and_the_fragment() {
        assert_eq!(append_query("http://h/a.m4s", "q=1"), "http://h/a.m4s?q=1");
        assert_eq!(
            append_query("http://h/a.m4s?x=2", "q=1"),
            "http://h/a.m4s?x=2&q=1"
        );
        assert_eq!(
            append_query("http://h/a.m4s?x=2#frag", "q=1"),
            "http://h/a.m4s?x=2&q=1#frag"
        );
        assert_eq!(
            append_query("http://h/a.m4s#frag", "q=1"),
            "http://h/a.m4s?q=1#frag"
        );
        assert_eq!(
            append_query("http://h/a.m4s?", "q=1"),
            "http://h/a.m4s?&q=1"
        );
    }
}
