//! Never let a credential-bearing URL escape into logs, errors, or `Debug`
//! output.
//!
//! A `rtsp://user:pass@host/path` source URL's userinfo (RFC 3986 §3.2.1) is
//! a live camera password. This module's [`redact_url`] is the one place
//! that turns such a URL into a safe-to-print form; every `Debug` impl and
//! error message that might otherwise embed a raw source URL goes through it.

/// The placeholder every redaction leaves in place of a secret.
pub(crate) const REDACTED: &str = "<redacted>";

/// Length of the `://` scheme separator a URL is split on.
const SCHEME_SEPARATOR_LEN: usize = 3;

/// Shortest fragment treated as a secret candidate: shorter pieces are too
/// generic to redact without mangling ordinary text.
const MIN_SECRET_TOKEN_LEN: usize = 3;

/// Redacts the userinfo (`user[:pass]@`) portion of a URL-shaped string to
/// `***@`, leaving the scheme, host, and path intact — e.g.
/// `"rtsp://user:secret@host/s"` becomes `"rtsp://***@host/s"`. A query
/// string is rendered as `?<redacted>` and a fragment is dropped, since
/// either can carry a token.
///
/// A URL the `url` crate parses is redacted through it
/// (`Url::set_username`/`set_password(None)`, then re-serialized), so an
/// IPv6 host stays bracketed and every component is handled per RFC 3986.
/// A URL that fails to parse (the common case for a connect-time error
/// message) falls back to `redact_unparseable_userinfo`, a masking-only
/// text scrub of the `@`-delimited credential prefix. If there is nothing to
/// redact, the string is returned unchanged.
pub fn redact_url(raw: &str) -> String {
    if let Ok(mut url) = url::Url::parse(raw) {
        let had_credentials = !url.username().is_empty() || url.password().is_some();
        let had_query = url.query().is_some();
        let had_fragment = url.fragment().is_some();
        if !had_credentials && !had_query && !had_fragment {
            return raw.to_string();
        }
        if had_credentials {
            // Keep the `***@` marker (the pre-url text scrub wrote it too), so
            // a reader sees a credential WAS present and was redacted, rather
            // than a bare host that looks like the URL never carried one.
            let _ = url.set_username("***");
            let _ = url.set_password(None);
        }
        // A query can carry a token the same way userinfo carries a password,
        // so its text never survives; the fragment is never sent and is
        // dropped outright.
        url.set_query(None);
        url.set_fragment(None);
        let mut out = url.to_string();
        if had_query {
            out.push('?');
            out.push_str(REDACTED);
        }
        return out;
    }
    redact_unparseable_userinfo(raw)
}

/// The masking-only fallback for a URL-shaped string the `url` parser rejects
/// (redact.rs's documented contract: redaction must also work on a URL that
/// "failed to parse in the first place"). This is spec §9.5 documented
/// exception, allowlisted by name in the no-hand-roll guard.
///
/// The credential prefix before the authority's `@` becomes `***@` and the
/// authority and path are kept (`"rtsp://user:secret@host/s"` →
/// `"rtsp://***@host/s"`) — neither is a secret, so both stay legible; only
/// the credential is masked. The `@` is found over the text before the first
/// `?`/`#`, because a password may itself contain `/`, which would otherwise
/// end the authority before its `@`.
///
/// The query and fragment are then handled exactly as in [`redact_url`]'s
/// parsed path: a query becomes `?<redacted>` and a fragment is dropped.
/// Both carry a token as readily in a URL the parser rejects as in one it
/// accepts, and a URL reaches this fallback *because* it is malformed, so
/// leaving them in would hand the malformed case the weaker treatment
/// (#4955). This applies whether or not the string carries a credential: a
/// URL with no `@` still has its query redacted. No `://` leaves the string
/// unchanged.
fn redact_unparseable_userinfo(raw: &str) -> String {
    let Some(scheme_end) = raw.find("://") else {
        return raw.to_string();
    };
    let scheme = &raw[..scheme_end + SCHEME_SEPARATOR_LEN];
    let after_scheme = &raw[scheme_end + SCHEME_SEPARATOR_LEN..];
    let tail_at = after_scheme.find(['?', '#']).unwrap_or(after_scheme.len());
    let (authority_and_path, tail) = after_scheme.split_at(tail_at);
    let body = match authority_and_path.rfind('@') {
        Some(at) => format!("{scheme}***@{}", &authority_and_path[at + 1..]),
        None => format!("{scheme}{authority_and_path}"),
    };
    if tail.starts_with('?') {
        format!("{body}?{REDACTED}")
    } else {
        body
    }
}

/// Reduces a push/pull destination URL to `scheme://host[:port]` plus a
/// `/<redacted>` marker when anything followed (path, query, fragment) — safe to log
/// or `Debug`-print. Unlike [`redact_url`], which keeps the path, this also
/// hides what a destination URL commonly smuggles there: an RTMP stream key
/// (`rtmp://host/app/STREAMKEY`) or an SRT `streamid`/`passphrase` query.
/// The userinfo (`user:pass@`) is dropped entirely. Text with no `://` is
/// returned as `<redacted>` (a bare token could itself be the secret).
///
/// A parseable URL goes through the `url` crate (host/port from the parsed
/// authority, never a hand split). A URL the parser rejects falls back to
/// `redact_unparseable_destination`, a MASKING-ONLY scrub that keeps no host.
pub fn redact_destination(raw: &str) -> String {
    if let Ok(mut url) = url::Url::parse(raw) {
        let scheme = format!("{}://", url.scheme());
        let Some(host) = url.host_str() else {
            return REDACTED.to_string();
        };
        let host = host.to_string();
        // The port only when the URL named one explicitly (`Url::port` is
        // `None` for a non-special scheme with no explicit port — rtmp/srt
        // have no registered default).
        let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
        let had_tail = !url.path().is_empty() && url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some();
        // Drop the userinfo so it can never be re-serialized.
        let _ = url.set_username("");
        let _ = url.set_password(None);
        if had_tail {
            format!("{scheme}{host}{port}/{REDACTED}")
        } else {
            format!("{scheme}{host}{port}")
        }
    } else {
        redact_unparseable_destination(raw)
    }
}

/// What stands in serialized output for a value that is a secret as a whole.
pub(crate) const HIDDEN: &str = "***";

/// Why a value that holds a placeholder is refused.
pub(crate) const PLACEHOLDER_REFUSED: &str = "holds the text that the admin API and the log show \
     in place of a secret; write the real value";

/// Serializes a destination URL as [`redact_destination`] shows it. A login
/// leaves the marker too, so that what is read can never pass for the whole
/// URL ([`holds_placeholder`]).
pub(crate) fn serialize_destination<S: serde::Serializer>(
    url: &str,
    json: S,
) -> Result<S::Ok, S::Error> {
    let mut shown = redact_destination(url);
    let login =
        url::Url::parse(url).is_ok_and(|u| !u.username().is_empty() || u.password().is_some());
    if login && !shown.contains(REDACTED) {
        shown = format!("{shown}/{REDACTED}");
    }
    json.serialize_str(&shown)
}

/// Serializes a plug-in's parameters, which may be anything, as [`HIDDEN`].
pub(crate) fn serialize_params<S: serde::Serializer>(
    params: &serde_json::Value,
    json: S,
) -> Result<S::Ok, S::Error> {
    if params.is_null() {
        json.serialize_unit()
    } else {
        json.serialize_str(HIDDEN)
    }
}

/// Whether `url` was copied from a redacted one: it holds the marker, as
/// written or percent-encoded, or the masked login of [`redact_url`].
pub(crate) fn holds_placeholder(url: &str) -> bool {
    const ENCODED: &str = "%3credacted%3e";
    url.contains(REDACTED)
        || url.to_ascii_lowercase().contains(ENCODED)
        || url::Url::parse(url).is_ok_and(|u| u.username() == HIDDEN)
}

/// The masking-only fallback for [`redact_destination`] on a URL the parser
/// rejects (spec §9.5 documented exception, allowlisted by name in the guard).
/// The whole authority — userinfo AND host — collapses to the single mask
/// token, and anything after the authority (path, query, fragment) collapses
/// to `/<redacted>`: neither the host nor the tail is reconstructed from the
/// raw text, so an RTMP stream key (`rtmp://host/app/KEY`) or an SRT
/// `streamid` in the path/query can never reach a log line even when the URL as
/// a whole did not parse.
fn redact_unparseable_destination(raw: &str) -> String {
    let Some(scheme_end) = raw.find("://") else {
        return REDACTED.to_string();
    };
    let scheme = &raw[..scheme_end + SCHEME_SEPARATOR_LEN];
    let after_scheme = &raw[scheme_end + SCHEME_SEPARATOR_LEN..];
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let had_tail = authority_end < after_scheme.len();
    if had_tail {
        format!("{scheme}{REDACTED}/{REDACTED}")
    } else {
        format!("{scheme}{REDACTED}")
    }
}

/// Remove every secret derived from `url` from `text` (an error message, a
/// `Display` of a transport error that may echo what it was asked to dial):
/// the whole URL, its userinfo, its path segments and its query keys/values
/// each become `<redacted>`, as written and percent-decoded. The scheme, host and port are kept. Tokens of
/// fewer than three bytes are left alone (they cannot be told from prose), and a
/// path segment that [`is_ordinary_word`] only where it stands in the prose.
pub(crate) fn scrub_destination_secrets(text: &str, url: &str) -> String {
    let (ordinary, segments): (Vec<String>, Vec<String>) = path_segments(url)
        .map(str::to_owned)
        .partition(|segment| is_ordinary_word(segment));
    let mut tokens: Vec<String> = vec![url.to_string()];
    tokens.extend(segments);
    if let Some(scheme_end) = url.find("://") {
        let after = &url[scheme_end + 3..];
        let authority_end = after.find(['/', '?', '#']).unwrap_or(after.len());
        let (authority, rest) = after.split_at(authority_end);
        if let Some((userinfo, _host)) = authority.rsplit_once('@') {
            tokens.push(userinfo.to_string());
            tokens.extend(userinfo.split(':').map(str::to_string));
        }
        tokens.push(rest.to_string());
        tokens.extend(query_pieces(rest));
    } else {
        // Scheme-less (`host:9000?streamid=..`): everything after the first
        // `?` or `/` is a secret candidate.
        if let Some(at) = url.find(['?', '/']) {
            tokens.push(url[at..].to_string());
            tokens.extend(query_pieces(&url[at..]));
        }
    }
    let decoded: Vec<String> = tokens
        .iter()
        .skip(1)
        .filter(|token| token.contains('%'))
        .flat_map(|token| url::form_urlencoded::parse(token.as_bytes()))
        .flat_map(|(name, value)| [name.into_owned(), value.into_owned()])
        .collect();
    tokens.extend(decoded);
    tokens.retain(|t| t.len() >= MIN_SECRET_TOKEN_LEN);
    // Longest first, so a whole URL goes before the pieces inside it.
    tokens.sort_by_key(|t| std::cmp::Reverse(t.len()));
    tokens.dedup();
    let host = url::Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned));
    let (around_host, others): (Vec<String>, Vec<String>) = tokens
        .into_iter()
        .partition(|token| host.as_ref().is_some_and(|host| token.contains(host)));
    let replace = |text: &str, tokens: &[String]| {
        let text = tokens.iter().fold(text.to_owned(), |text, token| {
            text.replace(token.as_str(), REDACTED)
        });
        ordinary.iter().fold(text, |text, word| {
            ["/", "=", "\"", "'"].iter().fold(text, |text, before| {
                text.replace(&format!("{before}{word}"), &format!("{before}{REDACTED}"))
            })
        })
    };
    let text = replace(text, &around_host);
    let Some(host) = host else {
        return replace(&text, &others);
    };
    between_words(&text, &host)
        .into_iter()
        .map(|piece| replace(piece, &others))
        .collect::<Vec<_>>()
        .join(&host)
}

/// The names and values of the query and the fragment of `rest`, the part of a
/// URL after its authority.
fn query_pieces(rest: &str) -> impl Iterator<Item = String> + '_ {
    rest.split(['?', '#'])
        .skip(1)
        .flat_map(|part| part.split(['/', '&', '=']))
        .map(str::to_owned)
}

fn path_segments(url: &str) -> impl Iterator<Item = &str> {
    let after = url.split_once("://").map_or(url, |(_, after)| after);
    let path = after.split(['?', '#']).next().unwrap_or_default();
    path.split('/').skip(1)
}

/// Whether a path segment may as well be a word of the message (`live`,
/// `stream`, `refused`) or its status code: short and of small letters only, or
/// three digits. It is then hidden
/// where it is quoted or part of a path, and the message stays readable.
fn is_ordinary_word(segment: &str) -> bool {
    const LONGEST: usize = 7;
    let status = segment.len() == http::StatusCode::OK.as_str().len()
        && segment.bytes().all(|b| b.is_ascii_digit());
    status || segment.len() <= LONGEST && segment.bytes().all(|b| b.is_ascii_lowercase())
}

/// `text` split at every `word` that no letter or digit touches, so that what
/// is replaced in the pieces leaves the word whole.
fn between_words<'a>(text: &'a str, word: &str) -> Vec<&'a str> {
    let touches = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let mut pieces = Vec::new();
    let mut from = 0;
    for (at, _) in text.match_indices(word) {
        let end = at + word.len();
        if !touches(text[..at].chars().next_back()) && !touches(text[end..].chars().next()) {
            pieces.push(&text[from..at]);
            from = end;
        }
    }
    pieces.push(&text[from..]);
    pieces
}

/// `text` with every URL in it as [`redact_destination`] shows it: an error may
/// name an address nobody configured, such as the target of a redirect.
fn redact_urls_in(text: &str) -> String {
    const ENDS: [char; 5] = ['"', '\'', '`', '\\', '|'];
    const AFTER: [char; 6] = [')', ']', ',', ';', '.', ':'];
    let mut out = String::with_capacity(text.len());
    for word in text.split_inclusive(|c: char| c.is_whitespace() || ENDS.contains(&c)) {
        let Some(separator) = word.find("://") else {
            out.push_str(word);
            continue;
        };
        let scheme = word[..separator]
            .rfind(|c: char| !c.is_ascii_alphanumeric() && !"+-.".contains(c))
            .map_or(0, |at| at + 1);
        let end = word
            .trim_end_matches(|c: char| c.is_whitespace() || ENDS.contains(&c))
            .trim_end_matches(AFTER)
            .len()
            .max(separator + SCHEME_SEPARATOR_LEN);
        out.push_str(&word[..scheme]);
        out.push_str(&redact_destination(&word[scheme..end]));
        out.push_str(&word[end..]);
    }
    out
}

/// What the text of a source's failure must not show: the login, the path and
/// the query of its URLs, its keys and its passphrases.
#[derive(Clone, Default)]
pub(crate) struct SourceSecrets {
    urls: Vec<String>,
    words: Vec<String>,
}

impl SourceSecrets {
    pub(crate) fn with_url(mut self, url: &str) -> Self {
        let host_and_port_only = !url.contains(['/', '?', '@']);
        if !host_and_port_only {
            self.urls.push(url.to_owned());
        }
        self
    }

    pub(crate) fn with_words<'a>(mut self, words: impl IntoIterator<Item = &'a String>) -> Self {
        let words = words
            .into_iter()
            .filter(|word| word.len() >= MIN_SECRET_TOKEN_LEN)
            .cloned();
        self.words.extend(words);
        self
    }

    /// `text` for a log line or an answer of the admin API.
    pub(crate) fn scrub(&self, text: &str) -> String {
        let text = redact_urls_in(text);
        let text = self
            .urls
            .iter()
            .fold(text, |text, url| scrub_destination_secrets(&text, url));
        self.words
            .iter()
            .fold(text, |text, word| text.replace(word.as_str(), REDACTED))
    }
}

/// An HTTP client error with its causes, its address as [`redact_destination`]
/// shows it: `reqwest` writes the whole URL into its text.
pub(crate) fn http_error(error: reqwest::Error) -> String {
    let address = error.url().map(|url| redact_destination(url.as_str()));
    let text = crate::error::with_causes(&error.without_url());
    match address {
        Some(address) => format!("{address}: {text}"),
        None => text,
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;

    #[test]
    fn the_host_and_a_status_code_outlive_a_path_that_spells_them() {
        assert_eq!(
            scrub_destination_secrets(
                "connect live.example:1935 refused: 404 for live /live/KEY123",
                "rtmp://live.example:1935/live/404/refused/KEY123"
            ),
            "connect live.example:1935 refused: 404 for live /<redacted>/<redacted>"
        );
        assert_eq!(
            scrub_destination_secrets("live refused by h", "rtmp://live:pw@h/live"),
            "<redacted> refused by h",
            "a login is hidden whatever it spells"
        );
        assert_eq!(
            scrub_destination_secrets("h: hunter2 refused", "rtmp://admin:hunter2@h/app"),
            "h: <redacted> refused"
        );
    }

    #[test]
    fn a_failure_shows_neither_a_configured_nor_an_unknown_address() {
        let words = ["PASSPHRASE".to_string()];
        let secrets = SourceSecrets::default()
            .with_url("https://u:hunter2@cam.example/S3CRET?t=T0KEN")
            .with_words(&words);
        for (text, shown) in [
            (
                "redirected to (https://cdn.example:8443/K3Y?sig=S1G): refused",
                "redirected to (https://cdn.example:8443/<redacted>): refused",
            ),
            (
                "url=\"http://u:p@h/K3Y\", then http://x.",
                "url=\"http://h/<redacted>\", then http://x.",
            ),
            (
                "cam.example: no S3CRET for hunter2, T0KEN, PASSPHRASE",
                "cam.example: no <redacted> for <redacted>, <redacted>, <redacted>",
            ),
        ] {
            assert_eq!(secrets.scrub(text), shown);
        }
    }

    #[test]
    fn scrub_removes_a_secret_the_url_spells_percent_encoded() {
        let url = "rtmp://admin:p%40ss-word@h/app/STREAM%20KEY?token=a%2Fb%2Fc";
        let text = "login p@ss-word refused, no stream STREAM KEY with token a/b/c";
        assert_eq!(
            scrub_destination_secrets(text, url),
            "login <redacted> refused, no stream <redacted> with <redacted> <redacted>"
        );
    }

    #[test]
    fn scrub_removes_every_secret_derived_from_the_url() {
        let url = "rtmp://admin:hunter2@live.example:1935/app/STREAMKEY123?token=abc&k=v";
        let text = format!(
            "connect to {url} failed: user admin pass hunter2 key STREAMKEY123 token=abc, \
             live.example:1935 refused"
        );
        let scrubbed = scrub_destination_secrets(&text, url);
        for secret in ["admin", "hunter2", "STREAMKEY123", "abc", "rtmp://admin"] {
            assert!(!scrubbed.contains(secret), "{secret} left in {scrubbed}");
        }
        assert!(scrubbed.contains("live.example:1935 refused"), "{scrubbed}");
        assert!(scrubbed.contains(REDACTED), "{scrubbed}");
        // Short tokens are prose, not secrets.
        assert_eq!(
            scrub_destination_secrets("k is v", "rtmp://h/a/k?k=v"),
            "k is v"
        );
    }

    #[test]
    fn destination_keeps_only_scheme_and_host() {
        assert_eq!(
            redact_destination("rtmp://user:pw@live.example:1935/app/SECRETKEY?k=v"),
            "rtmp://live.example:1935/<redacted>"
        );
        assert_eq!(
            redact_destination("srt://host:9000?streamid=secret&latency=200"),
            "srt://host:9000/<redacted>"
        );
        assert_eq!(redact_destination("rtsp://host:554"), "rtsp://host:554");
        assert_eq!(
            redact_destination("rtsp://u@host/p"),
            "rtsp://host/<redacted>"
        );
        assert_eq!(redact_destination("SECRETKEY"), "<redacted>");
    }

    #[test]
    fn redacts_userinfo_from_credentialed_url() {
        let redacted = redact_url("rtsp://user:secretpass@host/s");
        assert_eq!(redacted, "rtsp://***@host/s");
        assert!(!redacted.contains("user"));
        assert!(!redacted.contains("secretpass"));
    }

    #[test]
    fn leaves_url_without_userinfo_unchanged() {
        assert_eq!(redact_url("rtsp://host/s"), "rtsp://host/s");
    }

    /// A query string is a secret carrier (`?token=…`): its text never
    /// survives, only a redaction marker showing one was present.
    #[test]
    fn redacts_a_query_string_and_keeps_the_path() {
        let redacted = redact_url("https://cdn.example/x.m3u8?token=SECRET&k=v");
        assert_eq!(redacted, "https://cdn.example/x.m3u8?<redacted>");
        assert!(!redacted.contains("SECRET"), "{redacted}");
        assert!(!redacted.contains("token"), "{redacted}");
    }

    /// The fragment names media the client selects itself and is never sent,
    /// so it is dropped from the printed form.
    #[test]
    fn drops_the_fragment() {
        assert_eq!(
            redact_url("https://cdn.example/x.m3u8#track-2"),
            "https://cdn.example/x.m3u8"
        );
    }

    /// An unparseable URL whose password contains `/` still has its userinfo
    /// masked: the `@` is located past the slash rather than at the first
    /// authority terminator.
    #[test]
    fn masks_a_password_containing_a_slash_in_the_fallback() {
        let redacted = redact_url("rtsp://u:pa/ss@host/s");
        assert_eq!(redacted, "rtsp://***@host/s");
        assert!(!redacted.contains("pa/ss"), "{redacted}");
    }

    #[test]
    fn leaves_non_url_string_unchanged() {
        assert_eq!(redact_url("not a url"), "not a url");
    }

    #[test]
    fn does_not_mistake_a_path_at_sign_for_userinfo() {
        // No userinfo here — the `@` is in the path, after the authority.
        assert_eq!(
            redact_url("rtsp://host/user@host/s"),
            "rtsp://host/user@host/s"
        );
    }

    #[test]
    fn redacts_username_only_credentials() {
        let redacted = redact_url("rtsp://user@host/s");
        assert_eq!(redacted, "rtsp://***@host/s");
        assert!(!redacted.contains("user"));
    }

    /// The fallback's `scheme_end + 3` boundary: the credential mask starts
    /// exactly after `://`. A short userinfo keeps the last `@` early in the
    /// string, so a wrong offset either skips it (returning the raw URL, with
    /// the credentials intact) or folds the userinfo back into the host half.
    #[test]
    fn unparseable_url_masks_userinfo_at_the_scheme_boundary() {
        // Rejected by the `url` crate (port out of range), so this exercises
        // the fallback rather than the parser.
        assert_eq!(redact_url("rtsp://u@h:99999/s"), "rtsp://***@h:99999/s");
        assert_eq!(
            redact_url("rtsp://user:p@ss@[::1/s?x=1"),
            "rtsp://***@[::1/s?<redacted>"
        );
        assert!(!redact_url("rtsp://user:p@ss@[::1/s?x=1").contains("p@ss"));
        // A two-character scheme leaves no room to step back from the `://`;
        // stepping past the authority instead must land on it exactly.
        assert_eq!(
            redact_url("s3://user:p@ss@[::1/key?x=1"),
            "s3://***@[::1/key?<redacted>"
        );
        // No `@` before the query: nothing to mask, but the query still goes.
        assert_eq!(redact_url("rtsp://[::1/s?x=1"), "rtsp://[::1/s?<redacted>");
    }

    /// A URL the parser rejects must not get weaker treatment than one it
    /// accepts: its query can carry the same token, and the parsed path
    /// always replaces a query with `?<redacted>` (#4955). Each case here
    /// fails the `url` crate's parse (port out of range, or an unclosed IPv6
    /// literal), so it exercises the fallback.
    #[test]
    fn unparseable_url_redacts_the_query_and_drops_the_fragment() {
        for raw in [
            "rtsp://h:99999/s?token=secret",
            "rtsp://u@h:99999/s?token=secret",
            "rtsp://[::1/s?token=secret",
            "rtsp://user:p@ss@[::1/s?token=secret",
        ] {
            let out = redact_url(raw);
            assert!(!out.contains("secret"), "{raw} -> {out}");
            assert!(out.ends_with("?<redacted>"), "{raw} -> {out}");
        }
        // A fragment is dropped outright, as in the parsed path, including a
        // `?` that sits inside it rather than starting a real query.
        assert_eq!(redact_url("rtsp://[::1/s#f?x=1"), "rtsp://[::1/s");
        // The query marker is only added when there was a query.
        assert_eq!(redact_url("rtsp://u@h:99999/s"), "rtsp://***@h:99999/s");
    }

    /// Same boundary in the destination fallback, over a URL short enough that
    /// a too-large offset runs past the end of the string.
    #[test]
    fn unparseable_destination_keeps_the_scheme_and_hides_the_tail() {
        let dest = redact_destination("rtmp://[bad/app/KEY?k=v");
        assert!(dest.starts_with("rtmp://"), "{dest}");
        assert!(!dest.contains("KEY"), "{dest}");
        assert!(!dest.contains("k=v"), "{dest}");
        assert_eq!(dest, "rtmp://<redacted>/<redacted>");
        assert_eq!(
            redact_destination("rtmp://[h/K"),
            "rtmp://<redacted>/<redacted>"
        );
    }

    /// Guard (I4): the two masking-only fallbacks must not reconstruct a
    /// secret from the raw text. Asserted by BEHAVIOUR, not by a source-string
    /// match: a respelling of the host extraction (e.g. `rfind('@')` rather
    /// than `rsplit_once('@')`) must still fail this.
    #[test]
    fn masking_fallbacks_do_not_reconstruct_a_secret() {
        // `redact_unparseable_userinfo` masks the credential and keeps host +
        // path; the credential must never survive.
        let userinfo = redact_unparseable_userinfo("rtsp://user:secretpass@host/s");
        assert!(
            !userinfo.contains("user") && !userinfo.contains("secretpass"),
            "the userinfo fallback must not echo the credential: {userinfo}"
        );
        assert_eq!(userinfo, "rtsp://***@host/s");

        // `redact_unparseable_destination` echoes NEITHER the host NOR the
        // path/query — a stream key or token in the tail must not survive.
        let dest = redact_unparseable_destination("rtmp://host/app/STREAMKEY123?token=abc");
        for secret in ["host", "app", "STREAMKEY123", "token", "abc"] {
            assert!(
                !dest.contains(secret),
                "the destination fallback must not echo {secret}: {dest}"
            );
        }
        assert_eq!(dest, "rtmp://<redacted>/<redacted>");
        // No tail: still no host.
        assert_eq!(
            redact_unparseable_destination("rtsp://cam.local:554"),
            "rtsp://<redacted>"
        );
    }
}
