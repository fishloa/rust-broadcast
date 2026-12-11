//! Common Media Client Data (CTA-5004-B, CMCD version 2): the payload
//! codec and the Request-mode transmissions (query argument and headers).
//!
//! **Spec:** CTA-5004-B (14 April 2026) sections 3.1, 3.2, 4.1 and Table 1;
//! the payload is an RFC 8941 Structured Field Values dictionary. Verbatim
//! text: `private/specs-verified/cta/cta-5004-b/cta-5004-b-cmcd.md`.
//!
//! [`CmcdPayload`] is an ordered dictionary of keys to values. [`parse`](CmcdPayload::parse)
//! reads the raw key list and [`Display`](core::fmt::Display) writes it back
//! exactly; [`insert`](CmcdPayload::insert) keeps the keys in alphabetical
//! order (4.1 rule 10) and drops a false boolean (Table 1 sends `bs`, `su`,
//! `bg`, `nr` only when true). [`to_query`](CmcdPayload::to_query) percent-encodes
//! every byte outside the RFC 3986 unreserved set (3.2, 4.1 rule 11) and
//! [`to_headers`](CmcdPayload::to_headers) shards the keys over the four
//! headers of Table 1 (3.1). Event mode (2.2, 3.3) is not offered.

use core::fmt;

use broadcast_core::impl_spec_display;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use url::Url;

/// The query argument name (3.2).
pub const QUERY_NAME: &str = "CMCD";
/// The CMCD version this codec writes (`v`, Table 1).
pub const VERSION: u32 = 2;

/// RFC 3986 section 2.3 unreserved characters stay; every other byte is
/// percent-encoded.
const QUERY_ESCAPE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');
const MEMBER_SEPARATOR: char = ',';
const LIST_SEPARATOR: char = ' ';
const PARAM_SEPARATOR: char = ';';
const QUOTE: char = '"';
const ESCAPE: char = '\\';
/// RFC 8941 section 3.3.1: at most fifteen integer digits.
const MAX_INTEGER_DIGITS: usize = 15;
/// RFC 8941 section 3.3.2: at most twelve integer and three fraction digits.
const MAX_DECIMAL_INTEGER_DIGITS: usize = 12;
/// RFC 8941 §3.3.2: at most three fraction digits.
const MAX_DECIMAL_FRACTION_DIGITS: usize = 3;
const THOUSANDTHS: i64 = 1000;
const DECIMAL_RADIX: i64 = 10;
/// RFC 8941 section 3.3.6 boolean markers.
const BOOLEAN_TRUE: &str = "?1";
const BOOLEAN_FALSE: &str = "?0";
/// Printable ASCII range a String may hold (RFC 8941 section 3.3.3).
const PRINTABLE_FIRST: char = ' ';
const PRINTABLE_LAST: char = '~';

/// The header a key travels in (3.1, Table 1 "Header Name").
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum CmcdHeader {
    /// `CMCD-Request`: values that vary with each request.
    Request,
    /// `CMCD-Object`: values that vary with the object requested.
    Object,
    /// `CMCD-Status`: values that do not vary with every request or object.
    Status,
    /// `CMCD-Session`: values invariant over the session.
    Session,
}

impl CmcdHeader {
    /// The header name.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Request => "CMCD-Request",
            Self::Object => "CMCD-Object",
            Self::Status => "CMCD-Status",
            Self::Session => "CMCD-Session",
        }
    }

    const ORDER: [Self; 4] = [Self::Request, Self::Object, Self::Status, Self::Session];
}
impl_spec_display!(CmcdHeader);

macro_rules! cmcd_keys {
    ($($variant:ident => $name:literal, $header:expr;)*) => {
        /// A reserved key of CTA-5004-B Table 1.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[non_exhaustive]
        pub enum CmcdKey {
            $(
                #[doc = concat!("`", $name, "`.")]
                $variant,
            )*
        }

        impl CmcdKey {
            /// The key name.
            #[must_use]
            pub fn name(&self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            /// The header the key is sent in, `None` for the Event-mode keys
            /// Table 1 gives no header.
            #[must_use]
            pub fn header(&self) -> Option<CmcdHeader> {
                match self {
                    $(Self::$variant => $header,)*
                }
            }

            /// The reserved key named `name`.
            #[must_use]
            pub fn parse_name(name: &str) -> Option<Self> {
                match name {
                    $($name => Some(Self::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

use CmcdHeader::{Object as O, Request as R, Session as S, Status as T};

cmcd_keys! {
    Ab => "ab", Some(O);
    Bg => "bg", Some(T);
    Bl => "bl", Some(R);
    Br => "br", Some(O);
    Bs => "bs", Some(T);
    Bsa => "bsa", Some(T);
    Bsd => "bsd", Some(T);
    Bsda => "bsda", Some(T);
    Cen => "cen", None;
    Cid => "cid", Some(S);
    Cmsdd => "cmsdd", None;
    Cmsds => "cmsds", None;
    Cs => "cs", Some(R);
    D => "d", Some(O);
    Dfa => "dfa", Some(R);
    Dl => "dl", Some(R);
    E => "e", None;
    Ec => "ec", Some(T);
    H => "h", None;
    Lab => "lab", Some(O);
    Lb => "lb", Some(O);
    Ltc => "ltc", Some(R);
    Msd => "msd", Some(S);
    Mtp => "mtp", Some(R);
    Nor => "nor", Some(R);
    Nr => "nr", Some(T);
    Ot => "ot", Some(O);
    Pb => "pb", Some(R);
    Pr => "pr", Some(T);
    Pt => "pt", Some(T);
    Rc => "rc", None;
    Rtp => "rtp", Some(T);
    Sf => "sf", Some(S);
    Sid => "sid", Some(S);
    Smrt => "smrt", None;
    Sn => "sn", Some(R);
    St => "st", Some(S);
    Sta => "sta", Some(R);
    Su => "su", Some(R);
    Tab => "tab", Some(O);
    Tb => "tb", Some(O);
    Tbl => "tbl", Some(R);
    Tpb => "tpb", Some(O);
    Ts => "ts", None;
    Ttfb => "ttfb", None;
    Ttfbb => "ttfbb", None;
    Ttlb => "ttlb", None;
    Url => "url", None;
    V => "v", Some(S);
}
impl_spec_display!(CmcdKey);

/// A payload key: reserved, or a custom key (4.1 rule 5, hyphenated).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum CmcdKeyName {
    /// A Table 1 key.
    Reserved(CmcdKey),
    /// A custom key.
    Custom(String),
}

impl CmcdKeyName {
    /// The key as written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Reserved(k) => k.name(),
            Self::Custom(s) => s,
        }
    }
}

/// An RFC 8941 Decimal held in thousandths (three fraction digits at most).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CmcdDecimal(i64);

impl CmcdDecimal {
    /// The value in thousandths.
    #[must_use]
    pub const fn thousandths(self) -> i64 {
        self.0
    }
}

impl fmt::Display for CmcdDecimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 < 0 {
            f.write_str("-")?;
        }
        let abs = self.0.unsigned_abs();
        let units = abs / THOUSANDTHS.unsigned_abs();
        let mut frac = abs % THOUSANDTHS.unsigned_abs();
        let mut digits = MAX_DECIMAL_FRACTION_DIGITS;
        while digits > 1 && frac.is_multiple_of(DECIMAL_RADIX.unsigned_abs()) {
            frac /= DECIMAL_RADIX.unsigned_abs();
            digits -= 1;
        }
        write!(f, "{units}.{frac:0digits$}")
    }
}

/// An RFC 8941 Bare Item.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CmcdBare {
    /// Integer.
    Integer(i64),
    /// Decimal.
    Decimal(CmcdDecimal),
    /// String (printable ASCII).
    String(String),
    /// Token.
    Token(String),
    /// Boolean.
    Boolean(bool),
}

impl CmcdBare {
    /// The RFC 8941 type name.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Integer(_) => "integer",
            Self::Decimal(_) => "decimal",
            Self::String(_) => "string",
            Self::Token(_) => "token",
            Self::Boolean(_) => "boolean",
        }
    }
}
impl_spec_display!(CmcdBare);

/// One member of an Inner List with its parameters (4.1 rule 14: an object
/// type token as a true boolean parameter, or `r` for a `nor` range).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CmcdListItem {
    /// The item.
    pub value: CmcdBare,
    /// Its parameters in order.
    pub params: Vec<(String, CmcdBare)>,
}

/// The value of a key.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CmcdValue {
    /// A single item.
    Item(CmcdBare),
    /// An Inner List.
    List(Vec<CmcdListItem>),
}

impl CmcdValue {
    /// The RFC 8941 member kind.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Item(_) => "item",
            Self::List(_) => "inner_list",
        }
    }

    /// An Integer.
    #[must_use]
    pub fn integer(v: i64) -> Self {
        Self::Item(CmcdBare::Integer(v))
    }

    /// A Decimal of `v` thousandths.
    #[must_use]
    pub fn decimal_thousandths(v: i64) -> Self {
        Self::Item(CmcdBare::Decimal(CmcdDecimal(v)))
    }

    /// A String.
    #[must_use]
    pub fn string(v: &str) -> Self {
        Self::Item(CmcdBare::String(v.to_owned()))
    }

    /// A Token.
    #[must_use]
    pub fn token(v: &str) -> Self {
        Self::Item(CmcdBare::Token(v.to_owned()))
    }

    /// A Boolean.
    #[must_use]
    pub fn boolean(v: bool) -> Self {
        Self::Item(CmcdBare::Boolean(v))
    }

    /// An Inner List of integers, each with an optional object-type token
    /// parameter (4.1 rule 14).
    #[must_use]
    pub fn list(items: Vec<(i64, Option<&str>)>) -> Self {
        Self::List(
            items
                .into_iter()
                .map(|(v, token)| CmcdListItem {
                    value: CmcdBare::Integer(v),
                    params: token
                        .map(|t| vec![(t.to_owned(), CmcdBare::Boolean(true))])
                        .unwrap_or_default(),
                })
                .collect(),
        )
    }

    /// An Inner List of Strings (`nor`, `ec`).
    #[must_use]
    pub fn string_list(items: Vec<String>) -> Self {
        Self::List(
            items
                .into_iter()
                .map(|s| CmcdListItem {
                    value: CmcdBare::String(s),
                    params: Vec::new(),
                })
                .collect(),
        )
    }

    fn is_false(&self) -> bool {
        matches!(self, Self::Item(CmcdBare::Boolean(false)))
    }
}
impl_spec_display!(CmcdValue);

/// Why a payload could not be read or sent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CmcdError {
    /// The text is not an RFC 8941 dictionary of CMCD members.
    #[error("CMCD payload invalid at byte {at}: {what}")]
    #[non_exhaustive]
    Syntax {
        /// Byte offset of the fault.
        at: usize,
        /// What was expected.
        what: &'static str,
    },
    /// A key with no Table 1 header cannot travel in header mode.
    #[error("CMCD key `{key}` has no header (CTA-5004-B Table 1)")]
    #[non_exhaustive]
    NoHeader {
        /// The key.
        key: String,
    },
}

/// An ordered CMCD dictionary.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CmcdPayload {
    members: Vec<(CmcdKeyName, CmcdValue)>,
}

impl CmcdPayload {
    /// An empty payload.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether there is no member.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }

    /// The members in order.
    #[must_use]
    pub fn members(&self) -> &[(CmcdKeyName, CmcdValue)] {
        &self.members
    }

    /// The value of `key`.
    #[must_use]
    pub fn get(&self, key: CmcdKey) -> Option<&CmcdValue> {
        self.members
            .iter()
            .find(|(k, _)| *k == CmcdKeyName::Reserved(key))
            .map(|(_, v)| v)
    }

    /// Set `key`, keeping alphabetical key order (4.1 rule 10); a false
    /// boolean removes the key, since Table 1 sends those keys only when
    /// true. A value outside its RFC 8941 type (an Integer of more than 15
    /// digits, a Decimal of more than 12 integer digits, a String with a
    /// character outside printable ASCII, a malformed Token or parameter
    /// name) would make the whole payload invalid (4.1 rule 12): it is
    /// refused, the key is left out and `false` is returned.
    pub fn insert(&mut self, key: CmcdKey, value: CmcdValue) -> bool {
        if !valid_value(&value) || !within_length(key, &value) {
            self.members
                .retain(|(k, _)| *k != CmcdKeyName::Reserved(key));
            return false;
        }
        self.insert_name(CmcdKeyName::Reserved(key), value);
        true
    }

    fn insert_name(&mut self, key: CmcdKeyName, value: CmcdValue) {
        self.members.retain(|(k, _)| *k != key);
        if value.is_false() {
            return;
        }
        let at = self
            .members
            .partition_point(|(k, _)| k.as_str() < key.as_str());
        self.members.insert(at, (key, value));
    }

    /// Remove `key`.
    pub fn remove(&mut self, key: CmcdKey) {
        self.members
            .retain(|(k, _)| *k != CmcdKeyName::Reserved(key));
    }

    /// Keep only the members `keep` accepts.
    pub fn retain(&mut self, mut keep: impl FnMut(&CmcdKeyName) -> bool) {
        self.members.retain(|(k, _)| keep(k));
    }

    /// Read a raw key list (4.1), keeping its order. Whitespace after a
    /// `,` is accepted (RFC 8941 section 4.2.2); parameters on a top-level
    /// item, which no CMCD key uses, are refused.
    ///
    /// # Errors
    /// [`CmcdError::Syntax`] at the first byte that breaks the grammar.
    pub fn parse(text: &str) -> Result<Self, CmcdError> {
        let mut p = Parser { text, at: 0 };
        let mut members: Vec<(CmcdKeyName, CmcdValue)> = Vec::new();
        loop {
            let key = p.key()?;
            let value = if p.eat('=') {
                p.member_value()?
            } else {
                CmcdValue::Item(CmcdBare::Boolean(true))
            };
            let name = match CmcdKey::parse_name(&key) {
                Some(k) => CmcdKeyName::Reserved(k),
                None => CmcdKeyName::Custom(key),
            };
            match members.iter_mut().find(|(k, _)| *k == name) {
                Some(slot) => slot.1 = value,
                None => members.push((name, value)),
            }
            if p.done() {
                return Ok(Self { members });
            }
            if !p.eat(MEMBER_SEPARATOR) {
                return Err(p.fail("',' between members"));
            }
            while p.eat(LIST_SEPARATOR) || p.eat('\t') {}
            if p.done() {
                return Err(p.fail("a member after ','"));
            }
        }
    }

    /// The query argument `CMCD=<encoded payload>` (3.2).
    #[must_use]
    pub fn to_query(&self) -> String {
        format!(
            "{QUERY_NAME}={}",
            utf8_percent_encode(&self.to_string(), QUERY_ESCAPE)
        )
    }

    /// Append [`to_query`](Self::to_query) to `url`, after an `&` when the
    /// URL already has a query (3.2).
    pub fn append_to_url(&self, url: &mut Url) {
        let arg = self.to_query();
        let query = match url.query().filter(|q| !q.is_empty()) {
            Some(q) => format!("{q}&{arg}"),
            None => arg,
        };
        url.set_query(Some(&query));
    }

    /// The headers carrying the payload (3.1), in Table 1 header order, each
    /// with its keys in payload order; a header with no key is left out.
    ///
    /// # Errors
    /// [`CmcdError::NoHeader`] for a custom key or an Event-mode key.
    pub fn to_headers(&self) -> Result<Vec<(String, String)>, CmcdError> {
        let mut shards: Vec<(CmcdHeader, Vec<String>)> = Vec::new();
        for (key, value) in &self.members {
            let header = match key {
                CmcdKeyName::Reserved(k) => k.header(),
                CmcdKeyName::Custom(_) => None,
            }
            .ok_or_else(|| CmcdError::NoHeader {
                key: key.as_str().to_owned(),
            })?;
            let member = member_text(key.as_str(), value);
            match shards.iter_mut().find(|(h, _)| *h == header) {
                Some((_, v)) => v.push(member),
                None => shards.push((header, vec![member])),
            }
        }
        Ok(CmcdHeader::ORDER
            .iter()
            .filter_map(|h| {
                shards.iter().find(|(s, _)| s == h).map(|(_, members)| {
                    (
                        h.name().to_owned(),
                        members.join(&MEMBER_SEPARATOR.to_string()),
                    )
                })
            })
            .collect())
    }
}

/// RFC 8941 section 3.3.1: the largest Integer.
const MAX_INTEGER: i64 = 999_999_999_999_999;
/// RFC 8941 section 3.3.2: the largest Decimal, in thousandths.
const MAX_DECIMAL_THOUSANDTHS: i64 = 999_999_999_999_999;

/// CTA-5004-B Table 1: `sid` holds at most 64 characters.
const MAX_SID_CHARS: usize = 64;
/// CTA-5004-B Table 1: `cid` holds at most 128 characters.
const MAX_CID_CHARS: usize = 128;

fn within_length(key: CmcdKey, value: &CmcdValue) -> bool {
    let max = match key {
        CmcdKey::Sid => MAX_SID_CHARS,
        CmcdKey::Cid => MAX_CID_CHARS,
        _ => return true,
    };
    !matches!(value, CmcdValue::Item(CmcdBare::String(s)) if s.chars().count() > max)
}

fn valid_key(k: &str) -> bool {
    let mut chars = k.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == '*')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-.*".contains(c))
}

fn valid_token(t: &str) -> bool {
    let mut chars = t.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '*')
        && chars.all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~:/".contains(c))
}

fn valid_bare(b: &CmcdBare) -> bool {
    match b {
        CmcdBare::Integer(v) => v.unsigned_abs() <= MAX_INTEGER.unsigned_abs(),
        CmcdBare::Decimal(d) => d.0.unsigned_abs() <= MAX_DECIMAL_THOUSANDTHS.unsigned_abs(),
        CmcdBare::String(s) => s
            .chars()
            .all(|c| (PRINTABLE_FIRST..=PRINTABLE_LAST).contains(&c)),
        CmcdBare::Token(t) => valid_token(t),
        CmcdBare::Boolean(_) => true,
    }
}

fn valid_value(v: &CmcdValue) -> bool {
    match v {
        CmcdValue::Item(b) => valid_bare(b),
        CmcdValue::List(items) => items.iter().all(|i| {
            valid_bare(&i.value) && i.params.iter().all(|(k, v)| valid_key(k) && valid_bare(v))
        }),
    }
}

fn write_bare(out: &mut String, b: &CmcdBare) {
    match b {
        CmcdBare::Integer(v) => out.push_str(&v.to_string()),
        CmcdBare::Decimal(v) => out.push_str(&v.to_string()),
        CmcdBare::String(s) => {
            out.push(QUOTE);
            for c in s.chars() {
                if c == QUOTE || c == ESCAPE {
                    out.push(ESCAPE);
                }
                out.push(c);
            }
            out.push(QUOTE);
        }
        CmcdBare::Token(t) => out.push_str(t),
        CmcdBare::Boolean(true) => out.push_str(BOOLEAN_TRUE),
        CmcdBare::Boolean(false) => out.push_str(BOOLEAN_FALSE),
    }
}

fn write_params(out: &mut String, params: &[(String, CmcdBare)]) {
    for (name, value) in params {
        out.push(PARAM_SEPARATOR);
        out.push_str(name);
        if *value != CmcdBare::Boolean(true) {
            out.push('=');
            write_bare(out, value);
        }
    }
}

fn member_text(key: &str, value: &CmcdValue) -> String {
    let mut out = key.to_owned();
    match value {
        CmcdValue::Item(CmcdBare::Boolean(true)) => {}
        CmcdValue::Item(b) => {
            out.push('=');
            write_bare(&mut out, b);
        }
        CmcdValue::List(items) => {
            out.push_str("=(");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(LIST_SEPARATOR);
                }
                write_bare(&mut out, &item.value);
                write_params(&mut out, &item.params);
            }
            out.push(')');
        }
    }
    out
}

impl fmt::Display for CmcdPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, (k, v)) in self.members.iter().enumerate() {
            if i > 0 {
                f.write_str(",")?;
            }
            f.write_str(&member_text(k.as_str(), v))?;
        }
        Ok(())
    }
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

impl Parser<'_> {
    fn fail(&self, what: &'static str) -> CmcdError {
        CmcdError::Syntax { at: self.at, what }
    }

    fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    fn done(&self) -> bool {
        self.at >= self.text.len()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.at += c.len_utf8();
            true
        } else {
            false
        }
    }

    /// RFC 8941 section 3.1.2 `key`.
    fn key(&mut self) -> Result<String, CmcdError> {
        let start = self.at;
        match self.peek() {
            Some(c) if c.is_ascii_lowercase() || c == '*' => self.at += 1,
            _ => return Err(self.fail("a key")),
        }
        while let Some(c) = self.peek() {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '.' | '*') {
                self.at += 1;
            } else {
                break;
            }
        }
        Ok(self.text[start..self.at].to_owned())
    }

    fn member_value(&mut self) -> Result<CmcdValue, CmcdError> {
        if !self.eat('(') {
            return Ok(CmcdValue::Item(self.bare()?));
        }
        let mut items = Vec::new();
        loop {
            while self.eat(LIST_SEPARATOR) {}
            if self.eat(')') {
                return Ok(CmcdValue::List(items));
            }
            let value = self.bare()?;
            let params = self.params()?;
            items.push(CmcdListItem { value, params });
            match self.peek() {
                Some(LIST_SEPARATOR | ')') => {}
                _ => return Err(self.fail("' ' or ')' in an inner list")),
            }
        }
    }

    fn params(&mut self) -> Result<Vec<(String, CmcdBare)>, CmcdError> {
        let mut out = Vec::new();
        while self.eat(PARAM_SEPARATOR) {
            let name = self.key()?;
            let value = if self.eat('=') {
                self.bare()?
            } else {
                CmcdBare::Boolean(true)
            };
            out.push((name, value));
        }
        Ok(out)
    }

    fn bare(&mut self) -> Result<CmcdBare, CmcdError> {
        match self.peek() {
            Some(c) if c == '-' || c.is_ascii_digit() => self.number(),
            Some(QUOTE) => self.string(),
            Some('?') => {
                let rest = &self.text[self.at..];
                let v = if rest.starts_with(BOOLEAN_TRUE) {
                    true
                } else if rest.starts_with(BOOLEAN_FALSE) {
                    false
                } else {
                    return Err(self.fail("?0 or ?1"));
                };
                self.at += BOOLEAN_TRUE.len();
                Ok(CmcdBare::Boolean(v))
            }
            Some(c) if c.is_ascii_alphabetic() || c == '*' => Ok(CmcdBare::Token(self.token())),
            _ => Err(self.fail("an item")),
        }
    }

    /// RFC 8941 section 3.3.4 `sf-token`.
    fn token(&mut self) -> String {
        let start = self.at;
        self.at += 1;
        while let Some(c) = self.peek() {
            if c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~:/".contains(c) {
                self.at += 1;
            } else {
                break;
            }
        }
        self.text[start..self.at].to_owned()
    }

    fn string(&mut self) -> Result<CmcdBare, CmcdError> {
        self.at += 1;
        let mut out = String::new();
        loop {
            let Some(c) = self.peek() else {
                return Err(self.fail("closing '\"'"));
            };
            self.at += 1;
            match c {
                QUOTE => return Ok(CmcdBare::String(out)),
                ESCAPE => match self.peek() {
                    Some(e @ (QUOTE | ESCAPE)) => {
                        self.at += 1;
                        out.push(e);
                    }
                    _ => return Err(self.fail("'\"' or '\\' after '\\'")),
                },
                c if (PRINTABLE_FIRST..=PRINTABLE_LAST).contains(&c) => out.push(c),
                _ => return Err(self.fail("printable ASCII in a string")),
            }
        }
    }

    /// RFC 8941 sections 3.3.1 and 3.3.2.
    fn number(&mut self) -> Result<CmcdBare, CmcdError> {
        let negative = self.eat('-');
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        let int = &self.text[start..self.at];
        if int.is_empty() {
            return Err(self.fail("a digit"));
        }
        let sign = if negative { -1 } else { 1 };
        if !self.eat('.') {
            if int.len() > MAX_INTEGER_DIGITS {
                return Err(self.fail("at most 15 integer digits"));
            }
            let v: i64 = int.parse().map_err(|_| self.fail("an integer"))?;
            return Ok(CmcdBare::Integer(sign * v));
        }
        let frac_start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        let frac = &self.text[frac_start..self.at];
        if int.len() > MAX_DECIMAL_INTEGER_DIGITS
            || frac.is_empty()
            || frac.len() > MAX_DECIMAL_FRACTION_DIGITS
        {
            return Err(self.fail("a decimal of at most 12.3 digits"));
        }
        let units: i64 = int.parse().map_err(|_| self.fail("a decimal"))?;
        let mut thousandths: i64 = frac.parse().map_err(|_| self.fail("a decimal"))?;
        for _ in frac.len()..MAX_DECIMAL_FRACTION_DIGITS {
            thousandths *= DECIMAL_RADIX;
        }
        Ok(CmcdBare::Decimal(CmcdDecimal(
            sign * (units * THOUSANDTHS + thousandths),
        )))
    }
}
