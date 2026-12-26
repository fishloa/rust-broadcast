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

/// The object a key is an option of. The key table of the operator pages
/// names every key under its object (`multimux/src/pages.rs` walks it).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Owner {
    Config,
    Route,
    RouteKey,
    Input,
    Output,
    Auth,
    AuthKey,
    Dvr,
}

/// A key and what its value holds.
struct Key {
    name: &'static str,
    shape: Shape,
    /// The object it is an option of.
    owner: Owner,
    /// The other object whose option table describes it too: an input's UDP
    /// socket keys are an output's as well.
    also: Option<Owner>,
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
    Key {
        name,
        shape,
        owner: Owner::Config,
        also: None,
    }
}

/// A key of `owner`.
const fn opt(owner: Owner, name: &'static str) -> Key {
    Key {
        name,
        shape: Shape::Leaf,
        owner,
        also: None,
    }
}

/// A secret key of `owner`.
const fn secret_of(owner: Owner, name: &'static str) -> Key {
    Key {
        name,
        shape: Shape::Secret,
        owner,
        also: None,
    }
}

/// A path key of `owner`.
const fn path_of(owner: Owner, name: &'static str) -> Key {
    Key {
        name,
        shape: Shape::Path,
        owner,
        also: None,
    }
}

/// An input key that an output's table describes as well (UDP socket keys).
const fn in_and_out(name: &'static str) -> Key {
    Key {
        name,
        shape: Shape::Leaf,
        owner: Owner::Input,
        also: Some(Owner::Output),
    }
}

/// A key whose value is an object of `owner`'s own shape: its keys are
/// options of `owner` too.
const fn key_of(owner: Owner, name: &'static str, shape: Shape) -> Key {
    Key {
        name,
        shape,
        owner,
        also: None,
    }
}

const fn nested(owner: Owner, name: &'static str, shape: Shape) -> Key {
    Key {
        name,
        shape,
        owner,
        also: None,
    }
}

const fn output_nested(name: &'static str, shape: Shape) -> Key {
    nested(Owner::Output, name, shape)
}

const fn input_nested(name: &'static str, shape: Shape) -> Key {
    nested(Owner::Input, name, shape)
}

const fn route_nested(name: &'static str, shape: Shape) -> Key {
    nested(Owner::Route, name, shape)
}

const fn config_nested(name: &'static str, shape: Shape) -> Key {
    nested(Owner::Config, name, shape)
}

const TYPE_TAG: &str = "type";
const SCHEME_TAG: &str = "scheme";
const CUSTOM: &str = "custom";

const INPUT_AUTH: Shape = Shape::Forms(&[
    &[&[
        opt(Owner::AuthKey, "username"),
        secret_of(Owner::AuthKey, "password"),
    ]],
    &[&[secret_of(Owner::AuthKey, "bearer_token")]],
]);

const PLUGIN_KEYS: Keys = &[&[
    opt(Owner::Input, "type_tag"),
    input_nested("params", Shape::Plugin),
]];

const OUTPUT_PLUGIN_KEYS: Keys = &[&[
    opt(Owner::Output, "type_tag"),
    output_nested("params", Shape::Plugin),
]];

const LOGIN_KEYS: Keys = &[&[
    opt(Owner::AuthKey, "username"),
    secret_of(Owner::AuthKey, "password"),
]];

const OUTPUT_AUTH: Shape = Shape::Tagged {
    tag: SCHEME_TAG,
    variants: &[
        ("basic", LOGIN_KEYS),
        ("digest", LOGIN_KEYS),
        ("bearer", &[&[secret_of(Owner::AuthKey, "token")]]),
        (
            "forwarded",
            &[&[
                opt(Owner::AuthKey, "user_header"),
                opt(Owner::AuthKey, "forwarded_for_header"),
                opt(Owner::AuthKey, "trusted_proxies"),
            ]],
        ),
        (
            "signed_url",
            &[&[key_of(
                Owner::AuthKey,
                "keys",
                Shape::List(&Shape::Object(&[&[
                    opt(Owner::AuthKey, "kid"),
                    secret_of(Owner::AuthKey, "secret"),
                ]])),
            )]],
        ),
        (CUSTOM, PLUGIN_KEYS),
    ],
};

const UDP_SOCKET: &[Key] = &[
    in_and_out("recv_buffer_bytes"),
    in_and_out("reuse_address"),
    in_and_out("multicast_interface"),
    in_and_out("reuse_port"),
    in_and_out("send_ttl"),
    in_and_out("send_interface"),
];

const SRT_ENCRYPTION: &[Key] = &[
    secret_of(Owner::Input, "passphrase"),
    opt(Owner::Input, "pbkeylen"),
];

const PULL_KEYS: Keys = &[&[
    secret_of(Owner::Input, "url"),
    input_nested("auth", INPUT_AUTH),
]];

const INPUT: Shape = Shape::Tagged {
    tag: TYPE_TAG,
    variants: &[
        (
            "rtsp",
            &[
                &[
                    secret_of(Owner::Input, "url"),
                    input_nested("auth", INPUT_AUTH),
                ],
                TLS_CLIENT,
            ],
        ),
        (
            "rtp",
            &[
                &[
                    opt(Owner::Input, "addr"),
                    path_of(Owner::Input, "sdp"),
                    opt(Owner::Input, "multicast_group"),
                ],
                UDP_SOCKET,
            ],
        ),
        (
            "ts_udp",
            &[
                &[
                    opt(Owner::Input, "addr"),
                    opt(Owner::Input, "multicast_group"),
                ],
                UDP_SOCKET,
            ],
        ),
        ("ts_http", PULL_KEYS),
        ("hls_pull", PULL_KEYS),
        (
            "dash_pull",
            &[&[
                secret_of(Owner::Input, "url"),
                input_nested("auth", INPUT_AUTH),
                opt(Owner::Input, "allow_cross_origin"),
            ]],
        ),
        ("smooth_pull", PULL_KEYS),
        (
            "rtmp",
            &[&[
                opt(Owner::Input, "listen"),
                opt(Owner::Input, "app"),
                secret_of(Owner::Input, "stream_key"),
            ]],
        ),
        #[cfg(feature = "whip")]
        ("whip", &[&[opt(Owner::Input, "listen")]]),
        (
            "dashif_ingest",
            &[&[
                opt(Owner::Input, "listen"),
                opt(Owner::Input, "publishing_point"),
                input_nested("auth", OUTPUT_AUTH),
                opt(Owner::Input, "max_object_bytes"),
                opt(Owner::Input, "body_timeout_secs"),
            ]],
        ),
        (
            "dashif_interface2",
            &[&[
                opt(Owner::Input, "listen"),
                opt(Owner::Input, "publishing_point"),
                input_nested("auth", OUTPUT_AUTH),
                opt(Owner::Input, "max_object_bytes"),
                opt(Owner::Input, "max_stored_objects"),
                opt(Owner::Input, "max_stored_bytes"),
                opt(Owner::Input, "on_full"),
                opt(Owner::Input, "body_timeout_secs"),
                opt(Owner::Input, "max_in_flight_bytes"),
            ]],
        ),
        (
            "srt",
            &[
                &[
                    opt(Owner::Input, "listen"),
                    opt(Owner::Input, "remote"),
                    secret_of(Owner::Input, "stream_id"),
                    opt(Owner::Input, "latency"),
                ],
                UDP_SOCKET,
                SRT_ENCRYPTION,
            ],
        ),
        (CUSTOM, PLUGIN_KEYS),
        (
            "file",
            &[&[path_of(Owner::Input, "path"), opt(Owner::Input, "loop")]],
        ),
    ],
};

const DURATION: Shape =
    Shape::Object(&[&[opt(Owner::Output, "secs"), opt(Owner::Output, "nanos")]]);

const PUSH: &[Key] = &[
    secret_of(Owner::Output, "url"),
    opt(Owner::Output, "format"),
    output_nested(
        "reconnect",
        Shape::Object(&[&[
            output_nested(
                "backoff",
                Shape::Object(&[&[
                    output_nested("steps", Shape::List(&DURATION)),
                    output_nested("cap", DURATION),
                ]]),
            ),
            opt(Owner::Output, "max_attempts"),
        ]]),
    ),
];

const PACER: Key = output_nested(
    "pacer",
    Shape::Object(&[&[
        opt(Owner::Output, "max_anchor_offset_secs"),
        opt(Owner::Output, "drift_rebase_interval_secs"),
        opt(Owner::Output, "drift_rebase_tolerance_secs"),
        opt(Owner::Output, "pcr_step_max_secs"),
        opt(Owner::Output, "behind_threshold_secs"),
        opt(Owner::Output, "offset_settle_secs"),
        opt(Owner::Output, "latency_budget_secs"),
        opt(Owner::Output, "latency_decay_windows"),
        opt(Owner::Output, "max_slew_rate_secs"),
    ]]),
);

const CLIENT_CERTIFICATE: Key = output_nested(
    "client_certificate",
    Shape::Object(&[&[
        path_of(Owner::Output, "certificate_pem_file"),
        path_of(Owner::Output, "private_key_pem_file"),
    ]]),
);

const TLS_CLIENT: &[Key] = &[
    path_of(Owner::Input, "ca_certificate_pem_file"),
    input_nested(
        "client_certificate",
        Shape::Object(&[&[
            path_of(Owner::Input, "certificate_pem_file"),
            path_of(Owner::Input, "private_key_pem_file"),
        ]]),
    ),
];

const OUTPUT: Shape = Shape::Named(&[&[
    opt(Owner::Output, "llhls"),
    opt(Owner::Output, "dash"),
    opt(Owner::Output, "ll_dash"),
    opt(Owner::Output, "smooth"),
    opt(Owner::Output, "ts_hls"),
    opt(Owner::Output, "catchup"),
    output_nested(
        "srt_push",
        Shape::Object(&[PUSH, UDP_SOCKET, SRT_ENCRYPTION]),
    ),
    output_nested("rtmp_push", Shape::Object(&[PUSH, TLS_CLIENT])),
    output_nested("rtsp_push", Shape::Object(&[PUSH, &[PACER], TLS_CLIENT])),
    output_nested(
        "udp_push",
        Shape::Object(&[
            PUSH,
            UDP_SOCKET,
            &[opt(Owner::Output, "datagram_packets"), PACER],
        ]),
    ),
    output_nested(
        "dashif_push",
        Shape::Object(&[&[
            secret_of(Owner::Output, "url"),
            opt(Owner::Output, "playlist_name"),
            opt(Owner::Output, "delete_after_secs"),
            output_nested("auth", INPUT_AUTH),
            CLIENT_CERTIFICATE,
            opt(Owner::Output, "manifest"),
        ]]),
    ),
    output_nested(
        "dashif_cmaf_push",
        Shape::Object(&[&[
            secret_of(Owner::Output, "url"),
            opt(Owner::Output, "naming"),
            output_nested("auth", INPUT_AUTH),
            CLIENT_CERTIFICATE,
        ]]),
    ),
    output_nested(CUSTOM, Shape::Object(OUTPUT_PLUGIN_KEYS)),
    #[cfg(feature = "whep")]
    output_nested("whep", Shape::Object(&[&[opt(Owner::Output, "listen")]])),
]]);

const AUDIO_TRACK: Shape = Shape::Named(&[&[
    opt(Owner::RouteKey, "index"),
    opt(Owner::RouteKey, "track_id"),
]]);

const DVR: Shape = Shape::Object(&[&[
    opt(Owner::Dvr, "enabled"),
    path_of(Owner::Dvr, "archive_root"),
    opt(Owner::Dvr, "period_duration_secs"),
    opt(Owner::Dvr, "retention_periods"),
    opt(Owner::Dvr, "retention_bytes"),
    opt(Owner::Dvr, "overrun"),
    opt(Owner::Dvr, "dvb_service_id"),
    opt(Owner::Dvr, "store_retries"),
    opt(Owner::Dvr, "index_cache_entries"),
    opt(Owner::Dvr, "index_cache_segments"),
    opt(Owner::Dvr, "lock_retry_first_ms"),
    opt(Owner::Dvr, "lock_retry_max_ms"),
    opt(Owner::Dvr, "final_poll_attempts"),
    opt(Owner::Dvr, "catchup_concurrent_scans"),
    opt(Owner::Dvr, "max_queued_inits"),
    opt(Owner::Dvr, "max_playlist_bytes"),
]]);

const AUDIO_RENDITION_KEYS: Keys = &[&[
    opt(Owner::RouteKey, "group_id"),
    opt(Owner::RouteKey, "name"),
    opt(Owner::RouteKey, "language"),
    opt(Owner::RouteKey, "default"),
    opt(Owner::RouteKey, "autoselect"),
    opt(Owner::RouteKey, "channels"),
    opt(Owner::RouteKey, "characteristics"),
    opt(Owner::RouteKey, "uri"),
]];

const AUDIO_RENDITION: Shape = Shape::Object(AUDIO_RENDITION_KEYS);

const CLOSED_CAPTION: Shape = Shape::Object(&[&[
    opt(Owner::RouteKey, "instream_id"),
    opt(Owner::RouteKey, "name"),
    opt(Owner::RouteKey, "language"),
]]);

const AUDIO_PROFILE: Shape = Shape::Object(&[&[
    route_nested("track", AUDIO_TRACK),
    opt(Owner::RouteKey, "audio_profile"),
]]);

const ROUTE: Shape = Shape::Object(&[&[
    opt(Owner::Route, "name"),
    route_nested("input", INPUT),
    route_nested("outputs", Shape::List(&OUTPUT)),
    opt(Owner::Route, "declared_bandwidth_bps"),
    route_nested("audio_renditions", Shape::List(&AUDIO_RENDITION)),
    route_nested("audio_rendition_sources", Shape::List(&AUDIO_TRACK)),
    route_nested("closed_caption_overrides", Shape::List(&CLOSED_CAPTION)),
    route_nested("audio_profiles", Shape::List(&AUDIO_PROFILE)),
    opt(Owner::Route, "subtitles"),
    route_nested("dvr", DVR),
    opt(Owner::Route, "ts_hls_cut"),
    route_nested(
        "ts_hls_idr_fallback",
        Shape::Named(&[&[
            opt(Owner::Route, "auto"),
            opt(Owner::Route, "never"),
            opt(Owner::Route, "targets"),
        ]]),
    ),
    route_nested(
        "damage_policy",
        Shape::Object(&[&[
            opt(Owner::Route, "informational"),
            opt(Owner::Route, "degraded"),
            opt(Owner::Route, "kinds"),
        ]]),
    ),
]]);

const ADMIN_KEYS: Keys = &[&[
    opt(Owner::Auth, "bind"),
    key("auth", OUTPUT_AUTH),
    path_of(Owner::Auth, "allowed_roots"),
]];

const CONFIG: Shape = Shape::Object(&[&[
    opt(Owner::Config, "bind"),
    opt(Owner::Config, "target_duration_secs"),
    opt(Owner::Config, "part_target_ms"),
    opt(Owner::Config, "window_segments"),
    key("routes", Shape::List(&ROUTE)),
    opt(Owner::Config, "request_timeout_secs"),
    opt(Owner::Config, "max_concurrent_requests"),
    opt(Owner::Config, "max_concurrent_requests_per_ip"),
    opt(Owner::Config, "max_blocking_reloads_per_route"),
    opt(Owner::Config, "max_concurrent_warms_per_route"),
    opt(Owner::Config, "whep_media_sockets_per_ip"),
    opt(Owner::Config, "max_request_body_bytes"),
    opt(Owner::Config, "max_ingest_pes_unit_bytes"),
    opt(Owner::Config, "damaged_units"),
    opt(Owner::Config, "max_http_body_bytes"),
    opt(Owner::Config, "max_inflight_fetches"),
    opt(Owner::Config, "live_event_queue_bytes"),
    opt(Owner::Config, "signalling_max_pending_requests"),
    opt(Owner::Config, "signalling_max_body_bytes"),
    opt(Owner::Config, "signalling_read_timeout_secs"),
    opt(Owner::Config, "signalling_establish_timeout_secs"),
    opt(Owner::Config, "concurrency_queue_timeout_secs"),
    opt(Owner::Config, "idle_write_timeout_secs"),
    opt(Owner::Config, "h2_idle_timeout_secs"),
    opt(Owner::Config, "ingest_connect_timeout_secs"),
    opt(Owner::Config, "ingest_read_timeout_secs"),
    opt(Owner::Config, "healthy_connection_secs"),
    opt(Owner::Config, "blocking_wait_timeout_secs"),
    opt(Owner::Config, "damage_log_interval_secs"),
    opt(Owner::Config, "reconnect_first_wait_secs"),
    opt(Owner::Config, "reconnect_max_wait_secs"),
    opt(Owner::Config, "reconnect_growth"),
    opt(Owner::Config, "playlist_name"),
    opt(Owner::Config, "program_date_time"),
    opt(Owner::Config, "hold_cold_playlist"),
    key("output_auth", OUTPUT_AUTH),
    config_nested("admin", Shape::Object(ADMIN_KEYS)),
    opt(Owner::Config, "allow_open_ingest"),
]]);

/// The longest part of an unknown key a message repeats.
const SHOWN_KEY_CHARS: usize = 64;

/// The fewest letters a key needs before containing another counts as close.
const CONTAINED_KEY_MIN: usize = 3;

/// A misspelling changes at most one letter in this many.
const LETTERS_PER_TYPO: usize = 3;

const PLUGIN_PARAMS: &str = "a plug-in scheme's own keys go inside `params`";

/// One line for each option of the key table, for the documentation test:
/// `<owner> <name> <variant> <shape> <details> <place>`, tabs between the
/// fields. `owner` is the object the key is an option of; `variant` is the
/// input `type` or auth `scheme` the key is for, or `-` when it is for any;
/// `shape` is one of `leaf`, `path`, `secret`, `plugin`, `object`, `list`,
/// `tag`, `choice`.
#[doc(hidden)]
pub fn dump() -> String {
    let mut rows = std::collections::BTreeSet::new();
    walk_shape(&CONFIG, "root", None, &mut rows);
    let mut out = String::new();
    for row in rows {
        out.push_str(&row.join("\t"));
        out.push('\n');
    }
    out
}

type Variant = (&'static str, &'static str);

type Rows = std::collections::BTreeSet<Vec<String>>;

/// The variant cell of a dump line: the input type or auth scheme the key
/// is for, or `-` when it is for any.
fn variant_cell(variant: Option<Variant>) -> String {
    match variant {
        Some((_, name)) => name.to_string(),
        None => String::from("-"),
    }
}

fn walk_shape(shape: &'static Shape, place: &str, variant: Option<Variant>, rows: &mut Rows) {
    match shape {
        Shape::List(item) => {
            walk_shape(item, &format!("{place}[]"), variant, rows);
        }
        Shape::Named(keys) => {
            for group in *keys {
                for key in *group {
                    walk_key(key, place, variant, rows);
                }
            }
        }
        Shape::Object(keys) => {
            for group in *keys {
                for key in *group {
                    walk_key(key, place, variant, rows);
                }
            }
        }
        Shape::Forms(forms) => {
            for keys in *forms {
                for group in *keys {
                    for key in *group {
                        walk_key(key, place, variant, rows);
                    }
                }
            }
        }
        Shape::Tagged { tag, variants } => {
            for (name, keys) in *variants {
                for group in *keys {
                    for key in *group {
                        walk_key(key, place, Some((tag, name)), rows);
                    }
                }
            }
        }
        Shape::Leaf | Shape::Path | Shape::Secret | Shape::Plugin => {}
    }
}

fn walk_key(key: &'static Key, place: &str, variant: Option<Variant>, rows: &mut Rows) {
    let (kind, details) = match &key.shape {
        Shape::Leaf => ("leaf", String::new()),
        Shape::Path => ("path", String::new()),
        Shape::Secret => ("secret", String::new()),
        Shape::Plugin => ("plugin", String::new()),
        Shape::Object(_) => ("object", String::new()),
        Shape::Named(keys) => {
            let names: Vec<&str> = keys
                .iter()
                .filter_map(|group| group.first().map(|k| k.name))
                .collect();
            ("choice", format!("one of {}", names.join(",")))
        }
        Shape::Forms(_) => ("choice", String::new()),
        Shape::List(item) => {
            let item_kind = match *item {
                Shape::Object(_) | Shape::Named(_) | Shape::Forms(_) => "object",
                Shape::Path => "path",
                Shape::Secret => "secret",
                _ => "leaf",
            };
            ("list", item_kind.to_string())
        }
        Shape::Tagged { tag, variants } => {
            let names: Vec<&str> = variants.iter().map(|(name, _)| *name).collect();
            ("tag", format!("tag={tag} one of {}", names.join(",")))
        }
    };
    let variant_name = variant_cell(variant);
    let inner = format!("{place}.{}", key.name);
    for owner in std::iter::once(key.owner).chain(key.also) {
        rows.insert(vec![
            owner.label().to_string(),
            key.name.to_string(),
            variant_name.clone(),
            kind.to_string(),
            details.clone(),
            inner.clone(),
        ]);
    }
    match &key.shape {
        Shape::Object(keys) | Shape::Named(keys) => {
            for group in *keys {
                for child in *group {
                    walk_key(child, &inner, variant, rows);
                }
            }
        }
        Shape::Forms(forms) => {
            for keys in *forms {
                for group in *keys {
                    for child in *group {
                        walk_key(child, &inner, variant, rows);
                    }
                }
            }
        }
        Shape::List(item) => walk_shape(item, &inner, variant, rows),
        Shape::Tagged {
            tag: field,
            variants,
        } => {
            for (name, keys) in *variants {
                for group in *keys {
                    for child in *group {
                        walk_key(child, &inner, Some((field, name)), rows);
                    }
                }
            }
        }
        Shape::Leaf | Shape::Path | Shape::Secret | Shape::Plugin => {}
    }
}

impl Owner {
    fn label(self) -> &'static str {
        match self {
            Owner::Config => "config",
            Owner::Route => "route",
            Owner::RouteKey => "route-key",
            Owner::Input => "input",
            Owner::Output => "output",
            Owner::Auth => "auth",
            Owner::AuthKey => "auth-key",
            Owner::Dvr => "dvr",
        }
    }
}

/// Parse a whole configuration file.
pub(super) fn read_config(bytes: &[u8]) -> Result<super::Config, String> {
    let json: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    missing_feature(&json)?;
    CONFIG.check(&json, Place::ROOT)?;
    serde_json::from_slice(bytes).map_err(|e| without_value(&e.to_string()))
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
