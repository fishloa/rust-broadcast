//! The single RFC 2326 §15.1 field-value lexer shared by the `Transport` (§12.39)
//! and `Session` (§12.37) header parsers. Owner decision (c): rtsp-runtime owns
//! these two header grammars because `rtsp-types` 0.1.3 mis-parses real-world
//! values (see "rtsp-types gaps" in `private/specs-verified/rtp/rtsp-runtime/transport-header.md`).
//!
//! Spec: `private/specs-verified/rtp/rtsp-runtime/rfc2326.md` §15.1 Base Syntax:
//!
//! ```text
//! LWS           = [CRLF] 1*( SP | HT )
//! tspecials     = "(" | ")" | "<" | ">" | "@" | "," | ";" | ":" | "\" | <">
//!               | "/" | "[" | "]" | "?" | "=" | "{" | "}" | SP | HT
//! token         = 1*<any CHAR except CTLs or tspecials>
//! quoted-string = ( <"> *(qdtext) <"> )      quoted-pair = "\" CHAR
//! ```
//!
//! Implied LWS (RFC 2068 §2.1) is allowed around every separator, so segments
//! are trimmed of SP/HT/CR/LF. Separator splitting never looks inside a
//! quoted-string. Everything above this module works on already-split segments.
//! What RTSP 2.0 (RFC 7826 §20) adds is in [`scan`], behind the feature `rtsp2`.
//! This is the ONLY module of the crate allowed to tokenise header text by hand
//! (see `tests/it/no_handroll_guard.rs`).

/// Separator between transport-specs (§12.39 `1#transport-spec`).
pub(crate) const LIST_SEP: char = ',';
/// Separator between parameters (§12.39).
pub(crate) const PARAM_SEP: char = ';';
/// Separator between a parameter name and its value.
pub(crate) const VALUE_SEP: char = '=';
/// Separator between `transport/profile/lower-transport`.
pub(crate) const SLASH: char = '/';
/// Separator of a `lo-hi` range (`port`, `interleaved`, …).
pub(crate) const RANGE_SEP: char = '-';
const DQUOTE: char = '"';
const BACKSLASH: char = '\\';

/// Why a field value could not be lexed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LexError(pub(crate) String);

fn err<T>(msg: impl Into<String>) -> Result<T, LexError> {
    Err(LexError(msg.into()))
}

/// LWS characters (CRLF folding is treated as whitespace too).
fn is_lws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

/// Trims implied LWS from both ends.
pub(crate) fn trim_lws(s: &str) -> &str {
    s.trim_matches(is_lws)
}

/// `token = 1*<any CHAR except CTLs or tspecials>` (§15.1).
pub(crate) fn is_token(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(|c| {
            c.is_ascii()
                && !c.is_ascii_control()
                && !matches!(
                    c,
                    '(' | ')'
                        | '<'
                        | '>'
                        | '@'
                        | ','
                        | ';'
                        | ':'
                        | '\\'
                        | '"'
                        | '/'
                        | '['
                        | ']'
                        | '?'
                        | '='
                        | '{'
                        | '}'
                        | ' '
                        | '\t'
                )
        })
}

/// True if every `DQUOTE` in `s` is matched (no quote ends up unterminated).
/// A quoted-pair inside a quoted-string escapes the next character, as in
/// [`split_outside_quotes`]. A quote-aware split is meaningful only when this
/// holds; callers fall back to a plain split otherwise.
fn has_balanced_quotes(s: &str) -> bool {
    let (mut in_quote, mut escaped) = (false, false);
    for c in s.chars() {
        if escaped {
            escaped = false;
        } else if in_quote && c == BACKSLASH {
            escaped = true;
        } else if c == DQUOTE {
            in_quote = !in_quote;
        }
    }
    !in_quote
}

/// Splits a received `Session` field value (§12.37) into the id and the parameter
/// segments after it: the id is everything before the first `;` outside a
/// quoted-string, LWS-trimmed. When the quotes do not balance (an unterminated
/// quote such as `ab"c;timeout=30`) the quote-aware split is meaningless, so the
/// id is instead everything before the first `;` — otherwise the `;` would be
/// swallowed and the parameters lost. The returned id refs the input; the
/// parameter segments are the (untrimmed) pieces the caller walks.
pub(crate) fn split_session_value(s: &str) -> (&str, Vec<&str>) {
    let mut segs = if has_balanced_quotes(s) {
        split_outside_quotes(s, PARAM_SEP)
    } else {
        s.split(PARAM_SEP).collect()
    };
    if segs.is_empty() {
        return ("", Vec::new());
    }
    let id = segs.remove(0);
    (trim_lws(id), segs)
}

/// Splits `s` at every `sep` that is outside a quoted-string (a quoted-pair
/// escapes the next character). Segments are returned untrimmed.
pub(crate) fn split_outside_quotes(s: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut start, mut in_quote, mut escaped) = (0, false, false);
    for (i, c) in s.char_indices() {
        if escaped {
            escaped = false;
        } else if in_quote && c == BACKSLASH {
            escaped = true;
        } else if c == DQUOTE {
            in_quote = !in_quote;
        } else if c == sep && !in_quote {
            out.push(&s[start..i]);
            start = i + c.len_utf8();
        }
    }
    out.push(&s[start..]);
    out
}

/// A `name[=value]` parameter segment: the name is a token, the value (if any)
/// is everything after the first `=`, LWS-trimmed.
pub(crate) fn split_param(seg: &str) -> Result<(&str, Option<&str>), LexError> {
    let seg = trim_lws(seg);
    let (name, value) = match seg.split_once(VALUE_SEP) {
        Some((n, v)) => (trim_lws(n), Some(trim_lws(v))),
        None => (seg, None),
    };
    if !is_token(name) {
        return err(format!("invalid parameter name {name:?}"));
    }
    Ok((name, value))
}

/// Interprets a value: a quoted-string is unquoted (quoted-pairs resolved) and
/// must end at the closing quote; anything else is returned as written.
/// The flag says whether it was quoted.
pub(crate) fn unquote(v: &str) -> Result<(String, bool), LexError> {
    let v = trim_lws(v);
    if v.chars().any(|c| c.is_ascii_control()) {
        return err("control character in a header value");
    }
    let Some(rest) = v.strip_prefix(DQUOTE) else {
        return Ok((v.to_string(), false));
    };
    let mut out = String::new();
    let mut chars = rest.chars();
    loop {
        match chars.next() {
            None => return err("unterminated quoted-string"),
            Some(BACKSLASH) => match chars.next() {
                Some(c) => out.push(c),
                None => return err("dangling quoted-pair"),
            },
            Some(DQUOTE) => {
                return if trim_lws(chars.as_str()).is_empty() {
                    Ok((out, true))
                } else {
                    err("text after a quoted-string")
                };
            }
            Some(c) => out.push(c),
        }
    }
}

/// Canonical value form: as written when it is a safe bare value, otherwise a
/// quoted-string with quoted-pairs. Parsing the result gives back `v`. A control
/// character (qdtext excludes CTLs, §15.1) is an error: nothing unsafe is emitted.
pub(crate) fn emit_value(v: &str) -> Result<String, LexError> {
    if v.chars().any(|c| c.is_ascii_control()) {
        return err("control character in a header value");
    }
    let bare = !v.is_empty()
        && v.chars()
            .all(|c| !is_lws(c) && !matches!(c, ',' | ';' | '"' | '\\'))
        && v.trim_matches(is_lws) == v;
    if bare {
        return Ok(v.to_string());
    }
    emit_value_quoted(v)
}

/// Always a quoted-string (used for `mode`, whose grammar requires the quotes).
/// Control characters are rejected, never written.
pub(crate) fn emit_value_quoted(v: &str) -> Result<String, LexError> {
    if v.chars().any(|c| c.is_ascii_control()) {
        return err("control character in a header value");
    }
    let mut out = String::from(DQUOTE);
    for c in v.chars() {
        if c == DQUOTE || c == BACKSLASH {
            out.push(BACKSLASH);
        }
        out.push(c);
    }
    out.push(DQUOTE);
    Ok(out)
}

/// True if `s` holds a control character (CR, LF, ...). The only thing a
/// received session-id may not contain, and what makes echoing it unsafe.
pub(crate) fn has_ctl(s: &str) -> bool {
    s.chars().any(|c| c.is_ascii_control())
}

/// `1*<max_digits>DIGIT` into a `u32` (callers range-check against their type).
pub(crate) fn digits(s: &str, max_digits: usize, what: &str) -> Result<u32, LexError> {
    let s = trim_lws(s);
    if s.is_empty() || s.len() > max_digits || !s.bytes().all(|b| b.is_ascii_digit()) {
        return err(format!(
            "{what}: expected 1 to {max_digits} digits, got {s:?}"
        ));
    }
    s.parse::<u32>()
        .or_else(|_| err(format!("{what}: {s:?} out of range")))
}

/// `1*<max_digits>DIGIT` into a `u64` (`delta-seconds`, RFC 2326 §12.37).
pub(crate) fn digits_u64(s: &str, max_digits: usize, what: &str) -> Result<u64, LexError> {
    let s = trim_lws(s);
    if s.is_empty() || s.len() > max_digits || !s.bytes().all(|b| b.is_ascii_digit()) {
        return err(format!(
            "{what}: expected 1 to {max_digits} digits, got {s:?}"
        ));
    }
    s.parse::<u64>()
        .or_else(|_| err(format!("{what}: {s:?} out of range")))
}

/// Radix of the hex fields RFC 2326 §15.1 defines.
const HEX_RADIX: u32 = 16;

/// Exactly `digits` hex digits (`ssrc = 8*8(HEX)`), as a `u32`.
pub(crate) fn hex_exact(s: &str, digits: usize, what: &str) -> Result<u32, LexError> {
    let s = trim_lws(s);
    if s.len() != digits || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return err(format!("{what} must be {digits} hex digits, got {s:?}"));
    }
    u32::from_str_radix(s, HEX_RADIX).or_else(|_| err(format!("{what}: bad hex {s:?}")))
}

/// `value [ "-" value ]` -> (lo, hi); a missing `hi` is `lo`.
pub(crate) fn range(
    v: &str,
    max_digits: usize,
    max: u32,
    what: &str,
) -> Result<(u32, u32), LexError> {
    let mut parts = v.split(RANGE_SEP);
    let lo = digits(parts.next().unwrap_or(""), max_digits, what)?;
    let hi = match parts.next() {
        Some(h) => digits(h, max_digits, what)?,
        None => lo,
    };
    if parts.next().is_some() {
        return err(format!("{what}: more than two range ends in {v:?}"));
    }
    if lo > max || hi > max {
        return err(format!("{what}: {v:?} exceeds {max}"));
    }
    if hi < lo {
        return err(format!("{what}: {v:?} is a reversed range"));
    }
    Ok((lo, hi))
}

/// What RFC 7826 §20 adds to the shared rules above
/// (`private/specs-verified/rtp/rtsp2/rfc7826-20-syntax-abnf.md`). The `token` set and LWS are the
/// same; a quoted-pair escapes only `\` and `"`, white space is legal only where the grammar says
/// SWS or LWS, and number fields have fixed digit counts.
#[cfg(feature = "rtsp2")]
pub(crate) mod scan {
    use super::{BACKSLASH, DQUOTE, HEX_RADIX, SLASH, VALUE_SEP, has_balanced_quotes, is_token};
    use std::borrow::Cow;

    const SP: char = ' ';
    const HT: char = '\t';
    const PORT_SEP: char = ':';
    const IP_LITERAL_CLOSE: char = ']';
    const CRLF: &str = "\r\n";
    /// The digits of a `ssrc` (RFC 7826 §20.2.3 `ssrc = 8HEX`).
    const SSRC_DIGITS: usize = 8;
    /// The hex digits after the `%` of a `pct-encoded` (RFC 3986 §2.1).
    const PCT_DIGITS: usize = 2;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum QuoteFault {
        Unterminated,
        Malformed,
    }

    /// One field value with every fold and HT replaced by SP (RFC 7826 §20.1), trimmed. `None`
    /// when a control character is left, which includes a line break that is not a fold.
    pub(crate) fn unfold(value: &str) -> Option<Cow<'_, str>> {
        if !value.contains(|c: char| c.is_ascii_control()) {
            return Some(Cow::Borrowed(value.trim_matches(SP)));
        }
        let mut out = String::with_capacity(value.len());
        let mut rest = value;
        while let Some(c) = rest.chars().next() {
            if let Some(after) = rest.strip_prefix(CRLF) {
                let text = after.trim_start_matches([SP, HT]);
                if text.len() == after.len() {
                    return None;
                }
                out.push(SP);
                rest = text;
                continue;
            }
            match c {
                HT => out.push(SP),
                c if c.is_ascii_control() => return None,
                c => out.push(c),
            }
            rest = &rest[c.len_utf8()..];
        }
        Some(Cow::Owned(out.trim_matches(SP).to_owned()))
    }

    /// `text` split at every `sep` outside a quoted-string, each piece trimmed. When the quotes do
    /// not balance there is no telling which `sep` is quoted, so every one splits and the damage
    /// stays inside the piece that has it.
    pub(crate) fn split_list(text: &str, sep: char) -> Vec<&str> {
        let pieces = if has_balanced_quotes(text) {
            super::split_outside_quotes(text, sep)
        } else {
            text.split(sep).collect()
        };
        pieces.into_iter().map(|p| p.trim_matches(SP)).collect()
    }

    /// `name [EQUAL value]` with SWS around the `=`; `None` when the name is not a token.
    pub(crate) fn name_value(text: &str) -> Option<(&str, Option<&str>)> {
        let (name, value) = match text.split_once(VALUE_SEP) {
            Some((name, value)) => (name, Some(value.trim_matches(SP))),
            None => (text, None),
        };
        let name = name.trim_matches(SP);
        is_token(name).then_some((name, value))
    }

    /// The text before and after the first `sep`.
    pub(crate) fn halves(text: &str, sep: char) -> Option<(&str, &str)> {
        text.split_once(sep)
    }

    /// `transport-id`: tokens around `/`, with no white space (RFC 7826 §20.2.3).
    pub(crate) fn slashed_tokens(text: &str) -> Option<Vec<&str>> {
        let tokens: Vec<_> = text.split(SLASH).collect();
        tokens.iter().all(|token| is_token(token)).then_some(tokens)
    }

    /// `host [":" port] / ":" port`: the host and the port. The `:` inside an IP literal is not a
    /// separator.
    pub(crate) fn host_port(text: &str) -> (&str, Option<&str>) {
        match text.rsplit_once(PORT_SEP) {
            Some((host, port)) if !port.contains(IP_LITERAL_CLOSE) => (host, Some(port)),
            _ => (text, None),
        }
    }

    /// `1*DIGIT`.
    pub(crate) fn is_digits(text: &str) -> bool {
        !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
    }

    /// `1*max_digits DIGIT`, with no white space.
    pub(crate) fn number(text: &str, max_digits: usize) -> Option<u64> {
        if text.len() > max_digits || !is_digits(text) {
            return None;
        }
        text.parse().ok()
    }

    /// `ssrc = 8HEX`.
    pub(crate) fn ssrc(text: &str) -> Option<u32> {
        if text.len() != SSRC_DIGITS || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(text, HEX_RADIX).ok()
    }

    fn is_safe(c: char) -> bool {
        matches!(c, '$' | '-' | '_' | '.' | '+')
    }

    /// The characters of `session-id`: `ALPHA / DIGIT / safe`.
    pub(crate) fn is_session_text(text: &str) -> bool {
        text.chars()
            .all(|c| c.is_ascii_alphanumeric() || is_safe(c))
    }

    fn is_rtsp_unreserved(c: char) -> bool {
        c.is_ascii_alphanumeric() || is_safe(c) || matches!(c, '!' | '*' | '\'' | '(' | ')')
    }

    /// `1*rtsp-unreserved`.
    pub(crate) fn is_rtsp_unreserved_text(text: &str) -> bool {
        !text.is_empty() && text.chars().all(is_rtsp_unreserved)
    }

    /// `1*(rtsp-unreserved / quoted-string / ":")`.
    pub(crate) fn is_range_value(text: &str) -> bool {
        !text.is_empty() && is_quoted_or(text, |c| is_rtsp_unreserved(c) || c == ':')
    }

    /// That `text` is a mix of complete quoted-strings and characters other than white space.
    pub(crate) fn check_quotes(text: &str) -> Result<(), QuoteFault> {
        let mut cursor = Cursor::new(text);
        while let Some(c) = cursor.peek() {
            if c == DQUOTE {
                cursor.quoted()?;
            } else if c == SP {
                return Err(QuoteFault::Malformed);
            } else {
                cursor.advance(c);
            }
        }
        Ok(())
    }

    fn is_quoted_or(text: &str, bare: impl Fn(char) -> bool) -> bool {
        let mut cursor = Cursor::new(text);
        while let Some(c) = cursor.peek() {
            if c == DQUOTE {
                if cursor.quoted().is_err() {
                    return false;
                }
            } else if bare(c) {
                cursor.advance(c);
            } else {
                return false;
            }
        }
        true
    }

    fn pct_encoding_is_whole(text: &str) -> bool {
        text.split('%').skip(1).all(|after| {
            after
                .as_bytes()
                .get(..PCT_DIGITS)
                .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
        })
    }

    fn is_reg_name_char(c: char) -> bool {
        c.is_ascii_alphanumeric()
            || matches!(c, '-' | '.' | '_' | '~' | '%' | '!' | '$' | '&' | '\'')
            || matches!(c, '(' | ')' | '*' | '+' | ',' | ';' | '=')
    }

    /// A non-empty `reg-name` (RFC 3986 §3.2.2).
    pub(crate) fn is_reg_name(text: &str) -> bool {
        !text.is_empty() && text.chars().all(is_reg_name_char) && pct_encoding_is_whole(text)
    }

    /// The characters of a URI reference without a fragment (RFC 3986 §2, `RTSP-REQ-Ref`).
    pub(crate) fn is_uri_text(text: &str) -> bool {
        text.chars()
            .all(|c| is_reg_name_char(c) || matches!(c, ':' | '/' | '?' | '[' | ']' | '@'))
            && pct_encoding_is_whole(text)
    }

    /// `text` as a quoted-string. The caller has checked that it holds no control character.
    pub(crate) fn quote(text: &str) -> String {
        let mut out = String::with_capacity(text.len() + DQUOTE.len_utf8() + DQUOTE.len_utf8());
        out.push(DQUOTE);
        for c in text.chars() {
            if matches!(c, DQUOTE | BACKSLASH) {
                out.push(BACKSLASH);
            }
            out.push(c);
        }
        out.push(DQUOTE);
        out
    }

    /// The text between the first character of `text`, a DQUOTE, and its last, another one. Only
    /// `Request-Status` is written this way: its `Reason-Phrase` may hold a bare DQUOTE and has no
    /// quoted-pair.
    pub(crate) fn between_outer_quotes(text: &str) -> Option<&str> {
        text.strip_prefix(DQUOTE)?.strip_suffix(DQUOTE)
    }

    /// The whole of `text` as one quoted-string, unescaped.
    pub(crate) fn unquote_whole(text: &str) -> Option<Result<String, QuoteFault>> {
        let mut cursor = Cursor::new(text);
        if cursor.peek() != Some(DQUOTE) {
            return None;
        }
        Some(cursor.quoted().and_then(|value| {
            if cursor.is_end() {
                Ok(value)
            } else {
                Err(QuoteFault::Malformed)
            }
        }))
    }

    /// An RFC 5322 date-time without its comments, or `None` when one is not closed.
    pub(crate) fn without_comments(text: &str) -> Option<String> {
        let mut out = String::with_capacity(text.len());
        let mut depth: usize = 0;
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            match c {
                BACKSLASH if depth > 0 => {
                    chars.next()?;
                }
                '(' => depth = depth.checked_add(1)?,
                ')' if depth > 0 => {
                    depth -= 1;
                    out.push(SP);
                }
                c if depth == 0 => out.push(c),
                _ => {}
            }
        }
        (depth == 0).then_some(out)
    }

    /// Whether the time-of-day of a comment-free RFC 5322 date-time names `second`: the number
    /// after its second colon.
    pub(crate) fn names_second(text: &str, second: u8) -> bool {
        const COLON: char = ':';
        halves(text, COLON)
            .and_then(|(_, rest)| halves(rest, COLON))
            .map(|(_, rest)| rest.trim_start_matches(SP))
            .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
            .is_some_and(|digits| digits.parse() == Ok(second))
    }

    /// Reads a field value from left to right, for the grammars that splitting cannot express.
    #[derive(Debug, Clone)]
    pub(crate) struct Cursor<'a> {
        rest: &'a str,
    }

    impl<'a> Cursor<'a> {
        pub(crate) fn new(text: &'a str) -> Self {
            Cursor { rest: text }
        }

        pub(crate) fn peek(&self) -> Option<char> {
            self.rest.chars().next()
        }

        pub(crate) fn is_end(&self) -> bool {
            self.rest.is_empty()
        }

        pub(crate) fn rest(&self) -> &'a str {
            self.rest
        }

        fn advance(&mut self, c: char) {
            self.rest = &self.rest[c.len_utf8()..];
        }

        /// Skips SWS and says whether there was any.
        pub(crate) fn skip_ws(&mut self) -> bool {
            let after = self.rest.trim_start_matches(SP);
            let skipped = after.len() != self.rest.len();
            self.rest = after;
            skipped
        }

        /// `SWS sep SWS`; leaves the cursor in place when `sep` is not there.
        pub(crate) fn separator(&mut self, sep: char) -> bool {
            match self.rest.trim_start_matches(SP).strip_prefix(sep) {
                Some(after) => {
                    self.rest = after.trim_start_matches(SP);
                    true
                }
                None => false,
            }
        }

        /// Everything up to white space or one of `stops`.
        pub(crate) fn run(&mut self, stops: &[char]) -> &'a str {
            let end = self
                .rest
                .find(|c: char| c == SP || stops.contains(&c))
                .unwrap_or(self.rest.len());
            let (run, after) = self.rest.split_at(end);
            self.rest = after;
            run
        }

        /// A quoted-string with its quotes, or a [`Self::run`].
        pub(crate) fn value(&mut self, stops: &[char]) -> Result<&'a str, QuoteFault> {
            if self.peek() != Some(DQUOTE) {
                return Ok(self.run(stops));
            }
            let start = self.rest;
            self.quoted()?;
            Ok(start.strip_suffix(self.rest).unwrap_or(start))
        }

        /// `word` in any case, as a whole run before `=`, then the `=`.
        pub(crate) fn assignment(&mut self, word: &str) -> bool {
            let mut ahead = self.clone();
            let found =
                ahead.run(&[VALUE_SEP]).eq_ignore_ascii_case(word) && ahead.separator(VALUE_SEP);
            if found {
                *self = ahead;
            }
            found
        }

        /// A quoted-string at the cursor, unescaped.
        pub(crate) fn quoted(&mut self) -> Result<String, QuoteFault> {
            let mut chars = self.rest.chars();
            if chars.next() != Some(DQUOTE) {
                return Err(QuoteFault::Malformed);
            }
            let mut out = String::new();
            loop {
                match chars.next() {
                    None => return Err(QuoteFault::Unterminated),
                    Some(DQUOTE) => break,
                    Some(BACKSLASH) => match chars.next() {
                        Some(c @ (DQUOTE | BACKSLASH)) => out.push(c),
                        Some(_) => return Err(QuoteFault::Malformed),
                        None => return Err(QuoteFault::Unterminated),
                    },
                    Some(c) => out.push(c),
                }
            }
            self.rest = chars.as_str();
            Ok(out)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn unfolding_replaces_folds_and_tabs_and_refuses_other_controls() {
            assert_eq!(unfold(" a\r\n \t b\tc ").as_deref(), Some("a b c"));
            assert_eq!(unfold("a  b").as_deref(), Some("a  b"));
            for bad in ["a\r\nb", "a\r\n", "a\nb", "a\rb", "a\0", "\x7f", "a\n b"] {
                assert_eq!(unfold(bad), None, "{bad:?}");
            }
        }

        #[test]
        fn a_quoted_pair_escapes_only_a_quote_and_a_backslash() {
            assert_eq!(unquote_whole(r#""a\"b\\c""#), Some(Ok("a\"b\\c".into())));
            assert_eq!(unquote_whole(r#""a\bc""#), Some(Err(QuoteFault::Malformed)));
            assert_eq!(unquote_whole(r#""a\"#), Some(Err(QuoteFault::Unterminated)));
            assert_eq!(unquote_whole(r#""a" b"#), Some(Err(QuoteFault::Malformed)));
            assert_eq!(unquote_whole("a"), None);
            assert_eq!(unquote_whole(&quote("q\"\\ é")), Some(Ok("q\"\\ é".into())));
        }

        #[test]
        fn an_unbalanced_quote_splits_at_every_separator() {
            assert_eq!(split_list(r#"a="x;y" ; b"#, ';'), [r#"a="x;y""#, "b"]);
            assert_eq!(split_list(r#"a="x;y ; b"#, ';'), [r#"a="x"#, "y", "b"]);
        }

        #[test]
        fn uri_text_wants_whole_percent_escapes_and_no_fragment() {
            assert!(is_uri_text("rtsp://[::1]:554/a;b?c=%2F"));
            for bad in ["a%2", "a%zz", "a#b", "a b", "a\"b", "é", "a%é"] {
                assert!(!is_uri_text(bad), "{bad:?}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitting_respects_quoted_strings_and_quoted_pairs() {
        assert_eq!(
            split_outside_quotes(r#"a;b="x;y";c"#, ';'),
            vec!["a", r#"b="x;y""#, "c"]
        );
        assert_eq!(
            split_outside_quotes(r#"a="q\";x";b"#, ';'),
            vec![r#"a="q\";x""#, "b"]
        );
        assert_eq!(split_outside_quotes("", ','), vec![""]);
    }

    #[test]
    fn unquote_and_emit_round_trip() {
        for v in ["PLAY", "a b", "a,b", "q\"x", "back\\slash", "", " lead"] {
            assert_eq!(unquote(&emit_value(v).unwrap()).unwrap().0, v, "{v:?}");
        }
        assert!(matches!(unquote("\"open"), Err(crate::lex::LexError(..))));
        assert!(matches!(
            emit_value("a\r\nb"),
            Err(crate::lex::LexError(..))
        ));
        assert!(matches!(
            emit_value_quoted("a\nb"),
            Err(crate::lex::LexError(..))
        ));
        assert!(matches!(
            unquote("\"a\r\nb\""),
            Err(crate::lex::LexError(..))
        ));
        assert!(matches!(
            unquote("\"a\"junk"),
            Err(crate::lex::LexError(..))
        ));
        assert_eq!(unquote("  tok ").unwrap(), ("tok".into(), false));
    }

    #[test]
    fn tokens_follow_the_tspecials_list() {
        assert!(is_token("client_port") && is_token("3056-3057"));
        assert!(!is_token("") && !is_token("a;b") && !is_token("a b") && !is_token("a=b"));
    }

    #[test]
    fn ranges_check_digits_and_bounds() {
        assert_eq!(range("1-2", 5, 65535, "port").unwrap(), (1, 2));
        assert_eq!(range(" 7 ", 3, 255, "ch").unwrap(), (7, 7));
        assert!(matches!(
            range("65536", 5, 65535, "port"),
            Err(crate::lex::LexError(..))
        ));
        assert!(matches!(
            range("123456", 5, 65535, "port"),
            Err(crate::lex::LexError(..))
        ));
        assert!(matches!(
            range("1-2-3", 5, 65535, "port"),
            Err(crate::lex::LexError(..))
        ));
        assert!(matches!(
            range("a", 5, 65535, "port"),
            Err(crate::lex::LexError(..))
        ));
        assert!(matches!(
            range("-3", 5, 65535, "port"),
            Err(crate::lex::LexError(..))
        ));
    }

    #[test]
    fn digits_accept_one_to_max_digits_of_ascii_digits_only() {
        assert_eq!(digits("123", 3, "n").unwrap(), 123);
        assert_eq!(digits(" 7 ", 3, "n").unwrap(), 7);
        assert!(matches!(digits("", 3, "n"), Err(LexError(..))));
        assert!(matches!(digits("1234", 3, "n"), Err(LexError(..))));
        assert!(matches!(digits("12a", 3, "n"), Err(LexError(..))));
        assert_eq!(digits_u64("123", 3, "n").unwrap(), 123);
        assert_eq!(digits_u64(" 7 ", 3, "n").unwrap(), 7);
        assert!(matches!(digits_u64("", 3, "n"), Err(LexError(..))));
        assert!(matches!(digits_u64("1234", 3, "n"), Err(LexError(..))));
        assert!(matches!(digits_u64("12a", 3, "n"), Err(LexError(..))));
    }

    #[test]
    fn a_range_end_at_the_maximum_is_accepted_and_one_over_is_not() {
        assert_eq!(range("255", 3, 255, "ch").unwrap(), (255, 255));
        assert_eq!(range("0-255", 3, 255, "ch").unwrap(), (0, 255));
        assert!(matches!(range("256", 3, 255, "ch"), Err(LexError(..))));
        assert!(matches!(range("1-300", 3, 255, "ch"), Err(LexError(..))));
        assert!(matches!(range("5-3", 3, 255, "ch"), Err(LexError(..))));
    }

    #[test]
    fn the_bound_check_precedes_the_reversal_check() {
        assert!(matches!(
            range("300-1", 3, 255, "ch"),
            Err(LexError(ref msg)) if msg.contains("exceeds 255")
        ));
        assert!(matches!(range("1-300", 3, 255, "ch"), Err(LexError(..))));
    }
}
