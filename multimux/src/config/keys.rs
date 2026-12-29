//! Refuses a configuration key no object of the configuration has.
//!
//! Every configuration type also carries `#[serde(deny_unknown_fields)]`, so
//! nothing deserializes past an unknown key. serde cannot say where it stood,
//! though: a tagged or untagged enum is buffered before it is read, and a
//! failure inside comes back without a path (for an untagged one, without the
//! key either). This table is walked over the parsed JSON first and names the
//! key and its place. `tests` compares it with what serde accepts, both ways.

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests;

use serde_json::{Map, Value};
use std::fmt::Write as _;

/// The keys of one object, in groups so that flattened ones are written once.
type Keys = &'static [&'static [Key]];

/// A key and what its value holds.
struct Key {
    name: &'static str,
    shape: Shape,
}

/// What a JSON value holds, as far as its keys go.
enum Shape {
    /// No object.
    Leaf,
    /// A string that names a file or a directory, or may:
    /// `super::check_route_paths` confines it.
    Path,
    /// A string that is a secret or may hold one.
    Secret,
    /// A plug-in scheme's own configuration, which only its factory reads.
    Plugin,
    /// One object.
    Object(Keys),
    /// A bare name, or an object whose one key is the name.
    Named(Keys),
    /// A list of one shape.
    List(&'static Shape),
    /// An object whose string `tag` selects the rest of its keys.
    Tagged {
        tag: &'static str,
        variants: &'static [(&'static str, Keys)],
    },
    /// One of several objects, told apart by the keys they have.
    Forms(&'static [Keys]),
}

const fn key(name: &'static str, shape: Shape) -> Key {
    Key { name, shape }
}

const fn leaf(name: &'static str) -> Key {
    key(name, Shape::Leaf)
}

const fn path(name: &'static str) -> Key {
    key(name, Shape::Path)
}

const fn secret(name: &'static str) -> Key {
    key(name, Shape::Secret)
}

const TYPE_TAG: &str = "type";
const SCHEME_TAG: &str = "scheme";
const CUSTOM: &str = "custom";

const INPUT_AUTH: Shape = Shape::Forms(&[
    &[&[leaf("username"), secret("password")]],
    &[&[secret("bearer_token")]],
]);

const PLUGIN_KEYS: Keys = &[&[leaf("type_tag"), key("params", Shape::Plugin)]];

const LOGIN_KEYS: Keys = &[&[leaf("username"), secret("password")]];

const OUTPUT_AUTH: Shape = Shape::Tagged {
    tag: SCHEME_TAG,
    variants: &[
        ("basic", LOGIN_KEYS),
        ("digest", LOGIN_KEYS),
        ("bearer", &[&[secret("token")]]),
        (
            "forwarded",
            &[&[
                leaf("user_header"),
                leaf("forwarded_for_header"),
                leaf("trusted_proxies"),
            ]],
        ),
        (
            "signed_url",
            &[&[key(
                "keys",
                Shape::List(&Shape::Object(&[&[leaf("kid"), secret("secret")]])),
            )]],
        ),
        (CUSTOM, PLUGIN_KEYS),
    ],
};

const UDP_SOCKET: &[Key] = &[
    leaf("recv_buffer_bytes"),
    leaf("reuse_address"),
    leaf("multicast_interface"),
    leaf("reuse_port"),
    leaf("send_ttl"),
    leaf("send_interface"),
];

const SRT_ENCRYPTION: &[Key] = &[secret("passphrase"), leaf("pbkeylen")];

const PULL_KEYS: Keys = &[&[secret("url"), key("auth", INPUT_AUTH)]];

const INPUT: Shape = Shape::Tagged {
    tag: TYPE_TAG,
    variants: &[
        (
            "rtsp",
            &[
                &[secret("url"), key("auth", INPUT_AUTH), leaf("rtsp_version")],
                TLS_CLIENT,
            ],
        ),
        (
            "rtp",
            &[
                &[leaf("addr"), path("sdp"), leaf("multicast_group")],
                UDP_SOCKET,
            ],
        ),
        (
            "ts_udp",
            &[&[leaf("addr"), leaf("multicast_group")], UDP_SOCKET],
        ),
        ("ts_http", PULL_KEYS),
        ("hls_pull", PULL_KEYS),
        (
            "dash_pull",
            &[&[
                secret("url"),
                key("auth", INPUT_AUTH),
                leaf("allow_cross_origin"),
            ]],
        ),
        ("smooth_pull", PULL_KEYS),
        (
            "rtmp",
            &[&[leaf("listen"), leaf("app"), secret("stream_key")]],
        ),
        #[cfg(feature = "whip")]
        ("whip", &[&[leaf("listen")]]),
        (
            "dashif_ingest",
            &[&[
                leaf("listen"),
                leaf("publishing_point"),
                key("auth", OUTPUT_AUTH),
                leaf("max_object_bytes"),
                leaf("body_timeout_secs"),
            ]],
        ),
        (
            "dashif_interface2",
            &[&[
                leaf("listen"),
                leaf("publishing_point"),
                key("auth", OUTPUT_AUTH),
                leaf("max_object_bytes"),
                leaf("max_stored_objects"),
                leaf("max_stored_bytes"),
                leaf("on_full"),
                leaf("body_timeout_secs"),
                leaf("max_in_flight_bytes"),
            ]],
        ),
        (
            "srt",
            &[
                &[
                    leaf("listen"),
                    leaf("remote"),
                    secret("stream_id"),
                    leaf("latency"),
                ],
                UDP_SOCKET,
                SRT_ENCRYPTION,
            ],
        ),
        (CUSTOM, PLUGIN_KEYS),
        ("file", &[&[path("path"), leaf("loop")]]),
    ],
};

const DURATION: Shape = Shape::Object(&[&[leaf("secs"), leaf("nanos")]]);

const PUSH: &[Key] = &[
    secret("url"),
    leaf("format"),
    key(
        "reconnect",
        Shape::Object(&[&[
            key(
                "backoff",
                Shape::Object(&[&[key("steps", Shape::List(&DURATION)), key("cap", DURATION)]]),
            ),
            leaf("max_attempts"),
        ]]),
    ),
];

const PACER: Key = key(
    "pacer",
    Shape::Object(&[&[
        leaf("max_anchor_offset_secs"),
        leaf("drift_rebase_interval_secs"),
        leaf("drift_rebase_tolerance_secs"),
        leaf("pcr_step_max_secs"),
        leaf("behind_threshold_secs"),
        leaf("offset_settle_secs"),
        leaf("latency_budget_secs"),
        leaf("latency_decay_windows"),
        leaf("max_slew_rate_secs"),
    ]]),
);

const CLIENT_CERTIFICATE: Key = key(
    "client_certificate",
    Shape::Object(&[&[path("certificate_pem_file"), path("private_key_pem_file")]]),
);

const TLS_CLIENT: &[Key] = &[path("ca_certificate_pem_file"), CLIENT_CERTIFICATE];

const OUTPUT: Shape = Shape::Named(&[&[
    leaf("llhls"),
    leaf("dash"),
    leaf("ll_dash"),
    leaf("smooth"),
    leaf("ts_hls"),
    leaf("catchup"),
    key(
        "srt_push",
        Shape::Object(&[PUSH, UDP_SOCKET, SRT_ENCRYPTION]),
    ),
    key("rtmp_push", Shape::Object(&[PUSH, TLS_CLIENT])),
    key("rtsp_push", Shape::Object(&[PUSH, &[PACER], TLS_CLIENT])),
    key(
        "udp_push",
        Shape::Object(&[PUSH, UDP_SOCKET, &[leaf("datagram_packets"), PACER]]),
    ),
    key(
        "dashif_push",
        Shape::Object(&[&[
            secret("url"),
            leaf("playlist_name"),
            leaf("delete_after_secs"),
            key("auth", INPUT_AUTH),
            CLIENT_CERTIFICATE,
            leaf("manifest"),
        ]]),
    ),
    key(
        "dashif_cmaf_push",
        Shape::Object(&[&[
            secret("url"),
            leaf("naming"),
            key("auth", INPUT_AUTH),
            CLIENT_CERTIFICATE,
        ]]),
    ),
    key(CUSTOM, Shape::Object(PLUGIN_KEYS)),
    #[cfg(feature = "whep")]
    key("whep", Shape::Object(&[&[leaf("listen")]])),
]]);

const AUDIO_TRACK: Shape = Shape::Named(&[&[leaf("index"), leaf("track_id")]]);

const DVR: Shape = Shape::Object(&[&[
    leaf("enabled"),
    path("archive_root"),
    leaf("period_duration_secs"),
    leaf("retention_periods"),
    leaf("retention_bytes"),
    leaf("overrun"),
    leaf("dvb_service_id"),
    leaf("store_retries"),
    leaf("index_cache_entries"),
    leaf("index_cache_segments"),
    leaf("lock_retry_first_ms"),
    leaf("lock_retry_max_ms"),
    leaf("final_poll_attempts"),
    leaf("catchup_concurrent_scans"),
    leaf("max_queued_inits"),
    leaf("max_playlist_bytes"),
]]);

const ROUTE: Shape = Shape::Object(&[&[
    leaf("name"),
    key("input", INPUT),
    key("outputs", Shape::List(&OUTPUT)),
    leaf("declared_bandwidth_bps"),
    key(
        "audio_renditions",
        Shape::List(&Shape::Object(&[&[
            leaf("group_id"),
            leaf("name"),
            leaf("language"),
            leaf("default"),
            leaf("autoselect"),
            leaf("channels"),
            leaf("characteristics"),
            leaf("uri"),
        ]])),
    ),
    key("audio_rendition_sources", Shape::List(&AUDIO_TRACK)),
    key(
        "closed_caption_overrides",
        Shape::List(&Shape::Object(&[&[
            leaf("instream_id"),
            leaf("name"),
            leaf("language"),
        ]])),
    ),
    key(
        "audio_profiles",
        Shape::List(&Shape::Object(&[&[
            key("track", AUDIO_TRACK),
            leaf("audio_profile"),
        ]])),
    ),
    leaf("subtitles"),
    key("dvr", DVR),
    leaf("ts_hls_cut"),
    key(
        "ts_hls_idr_fallback",
        Shape::Named(&[&[leaf("auto"), leaf("never"), leaf("targets")]]),
    ),
    key(
        "damage_policy",
        Shape::Object(&[&[leaf("informational"), leaf("degraded"), leaf("kinds")]]),
    ),
]]);

const CONFIG: Shape = Shape::Object(&[&[
    leaf("bind"),
    leaf("target_duration_secs"),
    leaf("part_target_ms"),
    leaf("window_segments"),
    key("routes", Shape::List(&ROUTE)),
    leaf("request_timeout_secs"),
    leaf("max_concurrent_requests"),
    leaf("max_concurrent_requests_per_ip"),
    leaf("max_blocking_reloads_per_route"),
    leaf("max_concurrent_warms_per_route"),
    leaf("whep_media_sockets_per_ip"),
    leaf("max_request_body_bytes"),
    leaf("max_ingest_pes_unit_bytes"),
    leaf("damaged_units"),
    leaf("max_http_body_bytes"),
    leaf("max_inflight_fetches"),
    leaf("live_event_queue_bytes"),
    leaf("signalling_max_pending_requests"),
    leaf("signalling_max_body_bytes"),
    leaf("signalling_read_timeout_secs"),
    leaf("signalling_establish_timeout_secs"),
    leaf("concurrency_queue_timeout_secs"),
    leaf("idle_write_timeout_secs"),
    leaf("h2_idle_timeout_secs"),
    leaf("ingest_connect_timeout_secs"),
    leaf("ingest_read_timeout_secs"),
    leaf("healthy_connection_secs"),
    leaf("blocking_wait_timeout_secs"),
    leaf("damage_log_interval_secs"),
    leaf("reconnect_first_wait_secs"),
    leaf("reconnect_max_wait_secs"),
    leaf("reconnect_growth"),
    leaf("playlist_name"),
    leaf("program_date_time"),
    leaf("hold_cold_playlist"),
    key("output_auth", OUTPUT_AUTH),
    key(
        "admin",
        Shape::Object(&[&[
            leaf("bind"),
            key("auth", OUTPUT_AUTH),
            path("allowed_roots"),
        ]]),
    ),
    leaf("allow_open_ingest"),
]]);

/// The longest part of an unknown key a message repeats.
const SHOWN_KEY_CHARS: usize = 64;

/// The fewest letters a key needs before containing another counts as close.
const CONTAINED_KEY_MIN: usize = 3;

/// A misspelling changes at most one letter in this many.
const LETTERS_PER_TYPO: usize = 3;

const PLUGIN_PARAMS: &str = "a plug-in scheme's own keys go inside `params`";

/// Parse a whole configuration file.
pub(super) fn read_config(bytes: &[u8]) -> Result<super::Config, String> {
    let json: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    missing_feature(&json)?;
    CONFIG.check(&json, Place::ROOT)?;
    named_values(&json)?;
    serde_json::from_slice(bytes).map_err(|e| without_value(&e.to_string()))
}

/// Refuses a value of a key whose values have names, naming the key and the values it takes.
/// serde's own message names only the values, at a byte offset.
fn named_values(json: &Value) -> Result<(), String> {
    let Some(routes) = json.get("routes").and_then(Value::as_array) else {
        return Ok(());
    };
    for (index, route) in routes.iter().enumerate() {
        let Some(value) = route
            .get("input")
            .and_then(|input| input.get("rtsp_version"))
        else {
            continue;
        };
        if value.is_null()
            || value
                .as_str()
                .is_some_and(|v| super::RtspInputVersion::NAMES.contains(&v))
        {
            continue;
        }
        let takes = listed(super::RtspInputVersion::NAMES.iter().copied());
        return Err(format!(
            "`routes[{index}].input.rtsp_version` must be one of {takes}"
        ));
    }
    Ok(())
}

/// Refuses a route this build has no code for, naming the Cargo feature that
/// would add it, where the key table would only say the key is unknown.
fn missing_feature(json: &Value) -> Result<(), String> {
    let Some(routes) = json.get("routes").and_then(Value::as_array) else {
        return Ok(());
    };
    for (index, route) in routes.iter().enumerate() {
        let input = route.get("input");
        let input_type = input.and_then(|i| i.get("type")).and_then(Value::as_str);
        let needs = |feature: &str, what: &str| {
            Err(format!(
                "routes[{index}]: {what} needs multimux's `{feature}` feature, which this build does not have"
            ))
        };
        if !cfg!(feature = "whip") && input_type == Some("whip") {
            return needs("whip", "the input `whip`");
        }
        if !cfg!(feature = "tls") {
            let rtsps = |value: Option<&Value>| {
                value.and_then(Value::as_str).is_some_and(|url| {
                    url.get(..RTSPS_PREFIX.len())
                        .is_some_and(|p| p.eq_ignore_ascii_case(RTSPS_PREFIX))
                })
            };
            if input_type == Some("rtsp") && rtsps(input.and_then(|i| i.get("url"))) {
                return needs("tls", "an `rtsps://` input");
            }
            let outputs = route.get("outputs").and_then(Value::as_array);
            for output in outputs.into_iter().flatten() {
                if rtsps(output.get("rtsp_push").and_then(|o| o.get("url"))) {
                    return needs("tls", "an `rtsps://` push output");
                }
            }
        }
        if !cfg!(feature = "whep") {
            let outputs = route.get("outputs").and_then(Value::as_array);
            if outputs
                .into_iter()
                .flatten()
                .any(|o| o.get("whep").is_some())
            {
                return needs("whep", "the output `whep`");
            }
        }
    }
    Ok(())
}

const RTSPS_PREFIX: &str = "rtsps://";

/// serde's type and value errors without the value they quote: after the
/// check above none is of a key that holds a secret, except for a key that is
/// written twice, or an object that is written as a list.
pub(crate) fn without_value(message: &str) -> String {
    for error in ["invalid type", "invalid value", "unknown variant"] {
        if let Some((before, quoted)) = message.split_once(error)
            && let Some((_, expected)) = quoted.rsplit_once(", expected ")
        {
            return format!("{before}{error}, expected {expected}");
        }
    }
    message.to_string()
}

/// Refuse a key no route has, or a secret of the wrong type, naming it and its
/// place from the route down.
pub(crate) fn check_route(route: &Value) -> Result<(), String> {
    ROUTE.check(route, Place::ROOT)
}

/// One object of the document and the keys it may have.
struct Object<'a> {
    map: &'a Map<String, Value>,
    keys: Keys,
    /// Every form it may take, when none of its keys tells which.
    forms: &'static [Keys],
    /// The key that selected `keys`.
    tag: Option<&'static str>,
    /// The value of `tag`.
    variant: Option<&'static str>,
}

impl Shape {
    fn check(&self, json: &Value, place: Place<'_>) -> Result<(), String> {
        if let (Shape::List(item), Value::Array(values)) = (self, json) {
            return values
                .iter()
                .enumerate()
                .try_for_each(|(n, value)| item.check(value, place.below(Step::Item(n))));
        }
        let hidden = json.as_str() == Some(crate::redact::HIDDEN);
        if hidden && matches!(self, Shape::Secret | Shape::Forms(_) | Shape::Plugin) {
            return Err(format!("`{place}` {}", crate::redact::PLACEHOLDER_REFUSED));
        }
        if let Some(wanted) = self.wants_other_than(json) {
            return Err(format!("`{place}` must be {wanted}"));
        }
        match self.object(json) {
            Some(object) => object.check(Place {
                keys: object.keys,
                ..place
            }),
            None => Ok(()),
        }
    }

    /// What `json` must be, when it is of another type and serde would quote
    /// it. A `null` stands for an absent key.
    fn wants_other_than(&self, json: &Value) -> Option<String> {
        if json.is_null() {
            return None;
        }
        let scalar = !json.is_object() && !json.is_array();
        match self {
            Shape::Leaf | Shape::Path | Shape::Plugin => None,
            Shape::Secret => (!json.is_string()).then(|| "a string".to_string()),
            Shape::List(_) => (!json.is_array()).then(|| "a list".to_string()),
            Shape::Object(_) | Shape::Tagged { .. } | Shape::Forms(_) => {
                scalar.then(|| "an object".to_string())
            }
            Shape::Named(keys) => {
                let known = json.as_str().is_some_and(|name| find(keys, name).is_some());
                (scalar && !known).then(|| {
                    let names = keys.iter().copied().flatten().map(|key| key.name);
                    format!(
                        "one of {}, or an object with one of them as its key",
                        listed(names)
                    )
                })
            }
        }
    }

    /// The object `json` is under this shape; `None` when it is none, or when
    /// it names a variant that does not exist, which serde reports.
    fn object<'a>(&self, json: &'a Value) -> Option<Object<'a>> {
        let map = json.as_object()?;
        let (keys, tag, variant) = match self {
            Shape::Leaf | Shape::Path | Shape::Secret | Shape::Plugin | Shape::List(_) => {
                return None;
            }
            Shape::Object(keys) | Shape::Named(keys) => (*keys, None, None),
            Shape::Tagged { tag, variants } => {
                let named = map.get(*tag)?.as_str()?;
                let (variant, keys) = variants.iter().find(|(name, _)| *name == named)?;
                (*keys, Some(*tag), Some(*variant))
            }
            Shape::Forms(forms) => {
                let present =
                    |keys: Keys| map.keys().filter(|name| find(keys, name).is_some()).count();
                let best = forms.iter().rev().max_by_key(|keys| present(keys))?;
                let undecided = present(best) == 0;
                return Some(Object {
                    map,
                    keys: best,
                    forms: if undecided { forms } else { &[] },
                    tag: None,
                    variant: None,
                });
            }
        };
        Some(Object {
            map,
            keys,
            forms: &[],
            tag,
            variant,
        })
    }
}

impl Object<'_> {
    fn check(&self, place: Place<'_>) -> Result<(), String> {
        for (name, value) in self.map {
            if self.tag == Some(name) {
                continue;
            }
            let Some(key) = find(self.keys, name) else {
                return Err(self.refusal(name, place));
            };
            key.shape.check(value, place.below(Step::Key(name)))?;
        }
        Ok(())
    }

    fn refusal(&self, name: &str, place: Place<'_>) -> String {
        let shown: String = name.chars().take(SHOWN_KEY_CHARS).collect();
        let shown = shown.escape_debug().to_string();
        let mut message = format!("unknown key `{}`", place.below(Step::Key(&shown)));
        let within = self.variant.or(place.name());
        let hint = if within == Some(CUSTOM) {
            PLUGIN_PARAMS.to_string()
        } else if let Some(owner) = self
            .owner_below(name, place)
            .or_else(|| place.owner_above(name))
        {
            format!("`{shown}` belongs in {owner}")
        } else if let Some(known) = closest(&shown, self.known()) {
            format!("did you mean `{known}`?")
        } else {
            format!("the keys here are {}", listed(self.known()))
        };
        let _ = write!(message, ": {hint}");
        message
    }

    fn known(&self) -> impl Iterator<Item = &'static str> {
        let decided = self.forms.is_empty().then_some(self.keys);
        self.tag.into_iter().chain(
            decided
                .into_iter()
                .chain(self.forms.iter().copied())
                .flat_map(|keys| keys.iter().copied().flatten())
                .map(|key| key.name),
        )
    }

    /// The object directly inside this one that has the key `name`.
    fn owner_below(&self, name: &str, place: Place<'_>) -> Option<String> {
        self.keys.iter().copied().flatten().find_map(|key| {
            let object = key.shape.object(self.map.get(key.name)?)?;
            find(object.keys, name)?;
            Some(format!("`{}`", place.below(Step::Key(key.name))))
        })
    }
}

/// Where in the document a value stands.
#[derive(Clone, Copy)]
struct Place<'a> {
    parent: Option<&'a Place<'a>>,
    step: Step<'a>,
    /// The keys of the object here.
    keys: Keys,
}

#[derive(Clone, Copy)]
enum Step<'a> {
    Root,
    Key(&'a str),
    Item(usize),
}

impl<'a> Place<'a> {
    const ROOT: Place<'static> = Place {
        parent: None,
        step: Step::Root,
        keys: &[],
    };

    fn below(&'a self, step: Step<'a>) -> Place<'a> {
        Place {
            parent: Some(self),
            step,
            keys: &[],
        }
    }

    fn name(&self) -> Option<&'a str> {
        match self.step {
            Step::Key(name) => Some(name),
            Step::Root | Step::Item(_) => None,
        }
    }

    /// The nearest object around this one that has the key `name`.
    fn owner_above(&self, name: &str) -> Option<String> {
        let around = self.parent?;
        if find(around.keys, name).is_none() {
            return around.owner_above(name);
        }
        Some(match around.step {
            Step::Root => "the outermost object".to_string(),
            Step::Key(_) | Step::Item(_) => format!("`{around}`"),
        })
    }
}

impl std::fmt::Display for Place<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(parent) = self.parent {
            parent.fmt(f)?;
            if matches!(self.step, Step::Key(_)) && !matches!(parent.step, Step::Root) {
                f.write_str(".")?;
            }
        }
        match self.step {
            Step::Root => Ok(()),
            Step::Key(name) => f.write_str(name),
            Step::Item(n) => write!(f, "[{n}]"),
        }
    }
}

fn listed(names: impl Iterator<Item = &'static str>) -> String {
    let names: Vec<String> = names.map(|name| format!("`{name}`")).collect();
    names.join(", ")
}

fn find(keys: Keys, name: &str) -> Option<&'static Key> {
    keys.iter().copied().flatten().find(|key| key.name == name)
}

/// The candidate `name` is most likely a misspelling or a variation of.
fn closest(name: &str, candidates: impl Iterator<Item = &'static str>) -> Option<&'static str> {
    let name = name.to_lowercase();
    let contained = |known: &str| {
        name.len().min(known.len()) >= CONTAINED_KEY_MIN
            && (known.contains(&name) || name.contains(known))
    };
    candidates
        .map(|known| {
            let swapped = letters(&name) == letters(known);
            let edits = if swapped { 1 } else { edits(&name, known) };
            (edits, known)
        })
        .filter(|(edits, known)| *edits <= known.len() / LETTERS_PER_TYPO || contained(known))
        .min_by_key(|(edits, _)| *edits)
        .map(|(_, known)| known)
}

fn letters(name: &str) -> Vec<char> {
    let mut letters: Vec<char> = name.chars().collect();
    letters.sort_unstable();
    letters
}

/// The Levenshtein distance between two names.
fn edits(a: &str, b: &str) -> usize {
    let mut row: Vec<usize> = (0..=b.chars().count()).collect();
    for (i, from) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, to) in b.chars().enumerate() {
            let replaced = diagonal + usize::from(from != to);
            diagonal = row[j + 1];
            row[j + 1] = replaced.min(row[j] + 1).min(diagonal + 1);
        }
    }
    row[b.chars().count()]
}
