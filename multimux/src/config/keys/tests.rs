//! The key table against serde, both ways, and the messages it gives; the
//! option tables of the pages against the key table; and the configurations
//! the documents print.

use super::super::{
    AuthSpec, ClientCertificateSpec, Config, InputSpec, Route, SrtEncryptionSpec, TlsClientSpec,
    UdpSocketSpec, default_push_reconnect,
};
use super::*;
use crate::output::OutputKind;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const PROBE: &str = "__probe__";

/// One object the table describes: its path, the tag that selects it, its
/// keys, and how to build a configuration around it.
struct Site<'a> {
    path: String,
    tag: Option<(&'static str, &'static str)>,
    keys: Keys,
    forms: bool,
    around: &'a dyn Fn(Value) -> Value,
}

impl Site<'_> {
    /// A configuration whose object here has this one key, and its tag.
    fn document(&self, name: &str, value: Value) -> Value {
        let mut map = Map::new();
        if let Some((tag, variant)) = self.tag {
            map.insert(tag.into(), variant.into());
        }
        map.insert(name.into(), value);
        (self.around)(Value::Object(map))
    }

    fn names(&self) -> BTreeSet<String> {
        self.keys
            .iter()
            .copied()
            .flatten()
            .map(|key| key.name.to_string())
            .collect()
    }
}

fn walk(shape: &Shape, path: &str, around: &dyn Fn(Value) -> Value, visit: &mut dyn FnMut(Site)) {
    let object = |path: String, tag, keys: Keys, forms: bool, visit: &mut dyn FnMut(Site)| {
        visit(Site {
            path: path.clone(),
            tag,
            keys,
            forms,
            around,
        });
        for key in keys.iter().copied().flatten() {
            let inside = |value: Value| {
                let mut map = Map::new();
                if let Some((tag, variant)) = tag {
                    map.insert(tag.into(), variant.into());
                }
                map.insert(key.name.into(), value);
                around(Value::Object(map))
            };
            let dot = if path.is_empty() { "" } else { "." };
            walk(
                &key.shape,
                &format!("{path}{dot}{}", key.name),
                &inside,
                visit,
            );
        }
    };
    match shape {
        Shape::Leaf | Shape::Path | Shape::Secret | Shape::Plugin => {}
        Shape::List(item) => walk(
            item,
            &format!("{path}[0]"),
            &|value| around(json!([value])),
            visit,
        ),
        Shape::Object(keys) | Shape::Named(keys) => object(path.into(), None, keys, false, visit),
        Shape::Tagged { tag, variants } => {
            for (variant, keys) in *variants {
                object(path.into(), Some((*tag, *variant)), keys, false, visit);
            }
        }
        Shape::Forms(forms) => {
            for keys in *forms {
                object(path.into(), None, keys, true, visit);
            }
        }
    }
}

fn sites(visit: &mut dyn FnMut(Site)) {
    walk(&CONFIG, "", &|value| value, visit);
}

fn serde_says(document: &Value) -> String {
    serde_json::from_value::<Config>(document.clone())
        .err()
        .map_or_else(|| "nothing".to_string(), |e| e.to_string())
}

fn backticked(text: &str) -> BTreeSet<String> {
    text.split('`')
        .skip(1)
        .step_by(2)
        .map(String::from)
        .collect()
}

fn serialized_keys(value: impl serde::Serialize) -> BTreeSet<String> {
    let value = serde_json::to_value(value).expect("serializes");
    value
        .as_object()
        .expect("an object")
        .keys()
        .cloned()
        .collect()
}

/// The table has the keys serde has. A new field of a configuration type
/// fails here until the table has it, and a removed one until it is gone.
#[test]
fn the_table_has_exactly_the_keys_serde_accepts() {
    let mut unlisted = BTreeSet::new();
    let mut listed = 0;
    sites(&mut |site| {
        let said = serde_says(&site.document(PROBE, json!(0)));
        match said.split_once(", expected ") {
            Some((unknown, expected)) => {
                assert!(unknown.contains(PROBE), "{}: {said}", site.path);
                assert_eq!(backticked(expected), site.names(), "{}", site.path);
                listed += 1;
            }
            None => {
                let variant = site.tag.map_or("", |(_, variant)| variant);
                unlisted.insert(format!("{} {variant}", site.path));
            }
        }
    });
    assert!(listed > 60, "only {listed} objects were compared");
    let by_hand = [
        "routes[0].audio_profiles[0] ",
        "routes[0].audio_renditions[0] ",
        "routes[0].closed_caption_overrides[0] ",
        "routes[0].input rtp",
        "routes[0].input rtsp",
        "routes[0].input srt",
        "routes[0].input ts_udp",
        "routes[0].input.auth ",
        "routes[0].input.client_certificate ",
        "routes[0].outputs[0].dashif_cmaf_push.auth ",
        "routes[0].outputs[0].dashif_push.auth ",
        "routes[0].outputs[0].rtmp_push ",
        "routes[0].outputs[0].rtmp_push.client_certificate ",
        "routes[0].outputs[0].rtmp_push.reconnect ",
        "routes[0].outputs[0].rtmp_push.reconnect.backoff ",
        "routes[0].outputs[0].rtsp_push ",
        "routes[0].outputs[0].rtsp_push.client_certificate ",
        "routes[0].outputs[0].rtsp_push.reconnect ",
        "routes[0].outputs[0].rtsp_push.reconnect.backoff ",
        "routes[0].outputs[0].srt_push ",
        "routes[0].outputs[0].srt_push.reconnect ",
        "routes[0].outputs[0].srt_push.reconnect.backoff ",
        "routes[0].outputs[0].udp_push ",
        "routes[0].outputs[0].udp_push.reconnect ",
        "routes[0].outputs[0].udp_push.reconnect.backoff ",
    ];
    assert_eq!(
        unlisted,
        by_hand.into_iter().map(String::from).collect(),
        "serde lists no keys for these; `the_objects_serde_lists_no_keys_for` compares them"
    );
}

/// The objects whose keys serde does not list: a flattened or an untagged one,
/// and types of other crates that ignore an unknown key.
#[test]
fn the_objects_serde_lists_no_keys_for() {
    let table = |wanted: &str, variant: &str| {
        let mut found = None;
        sites(&mut |site| {
            if site.path == wanted && site.tag.map_or("", |(_, v)| v) == variant {
                found.get_or_insert_with(BTreeSet::new).extend(site.names());
            }
        });
        found.unwrap_or_else(|| panic!("no {wanted} {variant}"))
    };
    let set =
        |names: &[&str]| -> BTreeSet<String> { names.iter().map(|n| n.to_string()).collect() };

    assert_eq!(
        table("routes[0].audio_renditions[0]", ""),
        serialized_keys(hls_runtime::server::AudioRenditionDecl::default())
    );
    assert_eq!(
        table("routes[0].closed_caption_overrides[0]", ""),
        serialized_keys(hls_runtime::server::ClosedCaptionDecl::default())
    );
    let policy = default_push_reconnect();
    assert_eq!(
        table("routes[0].outputs[0].srt_push.reconnect", ""),
        serialized_keys(&policy)
    );
    assert_eq!(
        table("routes[0].outputs[0].srt_push.reconnect.backoff", ""),
        serialized_keys(&policy.backoff)
    );

    let socket = serialized_keys(
        UdpSocketSpec::default()
            .with_send_ttl(1)
            .with_send_interface("127.0.0.1".into()),
    );
    let with_socket = |own: &[&str]| -> BTreeSet<String> { &set(own) | &socket };
    let read_input = |json: Value| serde_json::from_value::<InputSpec>(json).expect("an input");
    let InputSpec::Rtp {
        addr: _,
        sdp: _,
        multicast_group: _,
        socket: _,
    } = read_input(json!({"type": "rtp", "addr": "a", "sdp": "s"}))
    else {
        panic!("not rtp")
    };
    assert_eq!(
        table("routes[0].input", "rtp"),
        with_socket(&["addr", "sdp", "multicast_group"])
    );
    let InputSpec::TsUdp {
        addr: _,
        multicast_group: _,
        socket: _,
    } = read_input(json!({"type": "ts_udp", "addr": "a"}))
    else {
        panic!("not ts_udp")
    };
    assert_eq!(
        table("routes[0].input", "ts_udp"),
        with_socket(&["addr", "multicast_group"])
    );
    let encryption = serialized_keys(
        SrtEncryptionSpec::default()
            .with_passphrase("p")
            .with_pbkeylen(16),
    );
    let InputSpec::Srt {
        listen: _,
        remote: _,
        stream_id: _,
        latency: _,
        socket: _,
        encryption: _,
    } = read_input(json!({"type": "srt"}))
    else {
        panic!("not srt")
    };
    assert_eq!(
        table("routes[0].input", "srt"),
        &with_socket(&["listen", "remote", "stream_id", "latency"]) | &encryption
    );

    let certificate = ClientCertificateSpec::new("c", "k");
    for path in [
        "routes[0].input",
        "routes[0].outputs[0].rtsp_push",
        "routes[0].outputs[0].rtmp_push",
    ] {
        assert_eq!(
            table(&format!("{path}.client_certificate"), ""),
            serialized_keys(&certificate)
        );
    }
    let tls = serialized_keys(
        TlsClientSpec::default()
            .with_ca_certificate_pem_file("ca")
            .with_client_certificate(certificate),
    );
    let InputSpec::Rtsp {
        url: _,
        auth: _,
        rtsp_version: _,
        tls: _,
    } = read_input(json!({"type": "rtsp", "url": "u"}))
    else {
        panic!("not rtsp")
    };
    assert_eq!(
        table("routes[0].input", "rtsp"),
        &set(&["url", "auth", "rtsp_version"]) | &tls
    );

    let read_output = |json: Value| serde_json::from_value::<OutputKind>(json).expect("an output");
    let OutputKind::SrtPush {
        url: _,
        format: _,
        reconnect: _,
        socket: _,
        encryption: _,
    } = read_output(json!({"srt_push": {"url": "u"}}))
    else {
        panic!("not srt_push")
    };
    assert_eq!(
        table("routes[0].outputs[0].srt_push", ""),
        &with_socket(&["url", "format", "reconnect"]) | &encryption
    );
    let OutputKind::RtmpPush {
        url: _,
        format: _,
        reconnect: _,
        tls: _,
    } = read_output(json!({"rtmp_push": {"url": "u"}}))
    else {
        panic!("not rtmp_push")
    };
    assert_eq!(
        table("routes[0].outputs[0].rtmp_push", ""),
        &set(&["url", "format", "reconnect"]) | &tls
    );
    let OutputKind::RtspPush {
        url: _,
        format: _,
        reconnect: _,
        pacer: _,
        tls: _,
    } = read_output(json!({"rtsp_push": {"url": "u"}}))
    else {
        panic!("not rtsp_push")
    };
    assert_eq!(
        table("routes[0].outputs[0].rtsp_push", ""),
        &set(&["url", "format", "reconnect", "pacer"]) | &tls
    );
    let OutputKind::UdpPush {
        url: _,
        format: _,
        reconnect: _,
        socket: _,
        datagram_packets: _,
        pacer: _,
    } = read_output(json!({"udp_push": {"url": "u"}}))
    else {
        panic!("not udp_push")
    };
    assert_eq!(
        table("routes[0].outputs[0].udp_push", ""),
        with_socket(&["url", "format", "reconnect", "datagram_packets", "pacer"])
    );

    let transmux::audio_profile::AudioProfileOverride {
        track: _,
        audio_profile: _,
    } = serde_json::from_value(json!({"track": {"index": 0}, "audio_profile": "he-aac"}))
        .expect("an override");
    assert_eq!(
        table("routes[0].audio_profiles[0]", ""),
        set(&["track", "audio_profile"])
    );

    match serde_json::from_value(json!({"bearer_token": "t"})).expect("credentials") {
        AuthSpec::Password {
            username: _,
            password: _,
        }
        | AuthSpec::Bearer { bearer_token: _ } => {}
    }
    assert_eq!(
        table("routes[0].input.auth", ""),
        set(&["username", "password", "bearer_token"])
    );
}

/// Every input type, output name and auth scheme serde knows is in the table.
#[test]
fn the_table_has_every_variant_of_a_tagged_object() {
    let expected = |document: Value| {
        let said = serde_says(&document);
        let (_, names) = said.split_once(", expected ").expect("a list of names");
        backticked(names)
    };
    let of = |shape: &Shape| -> BTreeSet<String> {
        let Shape::Tagged { variants, .. } = shape else {
            panic!("not tagged")
        };
        variants.iter().map(|(name, _)| name.to_string()).collect()
    };
    assert_eq!(
        expected(json!({"routes": [{"input": {"type": PROBE}}]})),
        of(&INPUT)
    );
    assert_eq!(
        expected(json!({"output_auth": {"scheme": PROBE}})),
        of(&OUTPUT_AUTH)
    );
}

/// The guard: no key of any configuration object may hold an object that
/// ignores a key it does not know. One the table takes for a plain value is
/// asked of serde, which must refuse the object as a whole or the key in it.
#[test]
fn no_object_of_the_configuration_ignores_an_unknown_key() {
    let mut asked = 0;
    sites(&mut |site| {
        for key in site.keys.iter().copied().flatten() {
            if !matches!(key.shape, Shape::Leaf | Shape::Path | Shape::Secret) || site.forms {
                continue;
            }
            for value in [json!({PROBE: 0}), json!([{PROBE: 0}])] {
                let said = if UDP_SOCKET.iter().any(|socket| socket.name == key.name) {
                    serde_json::from_value::<UdpSocketSpec>(json!({key.name: value}))
                        .expect_err("a plain value")
                        .to_string()
                } else if SRT_ENCRYPTION.iter().any(|srt| srt.name == key.name) {
                    serde_json::from_value::<SrtEncryptionSpec>(json!({key.name: value}))
                        .expect_err("a plain value")
                        .to_string()
                } else if key.name == "ca_certificate_pem_file" {
                    serde_json::from_value::<TlsClientSpec>(json!({key.name: value}))
                        .expect_err("a plain value")
                        .to_string()
                } else if site.path.ends_with("client_certificate") {
                    serde_json::from_value::<ClientCertificateSpec>(json!({key.name: value}))
                        .expect_err("a plain value")
                        .to_string()
                } else {
                    serde_says(&site.document(key.name, value))
                };
                assert!(
                    [
                        "unknown field",
                        "unknown variant",
                        "invalid type",
                        "invalid value"
                    ]
                    .iter()
                    .any(|refusal| said.starts_with(refusal)),
                    "`{}` of {} {:?} is a plain value in the table, but serde reads an object \
                     there and ignores the key {PROBE}: {said}",
                    key.name,
                    site.path,
                    site.tag
                );
            }
            asked += 1;
        }
    });
    assert!(asked > 200, "only {asked} keys were asked");
}

#[test]
fn an_unknown_key_is_refused_in_every_object_with_its_place_and_not_its_value() {
    let mut objects = 0;
    sites(&mut |site| {
        let document = site.document("zzzqqq", json!("S3CRET"));
        let message = CONFIG
            .check(&document, Place::ROOT)
            .expect_err("an unknown key");
        let dot = if site.path.is_empty() { "" } else { "." };
        assert!(
            message.starts_with(&format!("unknown key `{}{dot}zzzqqq`: ", site.path)),
            "{message}"
        );
        assert!(!message.contains("S3CRET"), "{message}");
        assert!(
            serde_json::from_slice::<Config>(document.to_string().as_bytes()).is_err(),
            "serde alone took {document}"
        );
        objects += 1;
    });
    assert!(objects > 60, "only {objects} objects");
}

fn refusal(config: Value) -> String {
    read_config(config.to_string().as_bytes()).expect_err("an unknown key")
}

fn input(input: Value) -> String {
    refusal(json!({"routes": [{"name": "a", "input": input}]}))
}

fn output(output: Value) -> String {
    refusal(json!({"routes": [{
        "name": "a",
        "input": {"type": "file", "path": "x.ts"},
        "outputs": ["llhls", output],
    }]}))
}

fn srt_input(keys: &str) -> String {
    format!(r#"{{"name": "a", "input": {{"type": "srt", {keys}}}, "outputs": ["llhls"]}}"#)
}

fn srt_push(keys: &str) -> String {
    format!(
        r#"{{"name": "a", "input": {{"type": "file", "path": "x.ts"}},
            "outputs": ["llhls", {{"srt_push": {{{keys}}}}}]}}"#
    )
}

fn load(route: &str) -> Result<Config, String> {
    let config = read_config(format!(r#"{{"routes": [{route}]}}"#).as_bytes())?;
    match config.validate() {
        Ok(()) => Ok(config),
        Err(crate::MultimuxError::ConfigInvalid { field, reason }) => {
            Err(format!("{field}: {reason}"))
        }
        Err(e) => Err(e.to_string()),
    }
}

#[test]
fn srt_encryption_keys_are_read_beside_the_others_and_checked() {
    let longest = "x".repeat(79);
    let too_long = "x".repeat(80);
    type Endpoint = (fn(&str) -> String, &'static str, &'static str);
    let endpoints: [Endpoint; 3] = [
        (srt_input, r#""listen": "0.0.0.0:9000""#, "routes.input"),
        (srt_input, r#""remote": "h:9000""#, "routes.input"),
        (srt_push, r#""url": "srt://h:9000""#, "routes.outputs[]"),
    ];
    for (route, endpoint, place) in endpoints {
        let with = |keys: &str| load(&route(&format!("{endpoint}, {keys}")));
        for good in [
            r#""passphrase": "ten bytes.""#.to_string(),
            format!(r#""passphrase": "{longest}", "pbkeylen": 16"#),
            r#""passphrase": "S3CRET-S3CRET", "pbkeylen": 24"#.to_string(),
            r#""passphrase": "S3CRET-S3CRET", "pbkeylen": 32, "recv_buffer_bytes": 9"#.to_string(),
        ] {
            let config = with(&good).unwrap_or_else(|e| panic!("{good}: {e}"));
            let shown = format!("{config:?}");
            assert!(shown.contains("***"), "{shown}");
            assert!(
                !shown.contains("S3CRET") && !shown.contains("ten bytes.") && !shown.contains("xx"),
                "{shown}"
            );
        }
        for (bad, field, reason) in [
            (
                r#""passphrase": "S3CRET-S3""#,
                "passphrase",
                "10 to 79 bytes",
            ),
            (r#""passphrase": """#, "passphrase", "10 to 79 bytes"),
            (
                &format!(r#""passphrase": "{too_long}""#),
                "passphrase",
                "10 to 79 bytes",
            ),
            (
                r#""passphrase": "S3CRET-S3CRET", "pbkeylen": 20"#,
                "pbkeylen",
                "16, 24 or 32",
            ),
            (
                r#""passphrase": "S3CRET-S3CRET", "pbkeylen": 0"#,
                "pbkeylen",
                "16, 24 or 32",
            ),
            (r#""pbkeylen": 32"#, "pbkeylen", "without a passphrase"),
        ] {
            let message = with(bad).expect_err(bad);
            assert!(message.contains(&format!("{place}.{field}")), "{message}");
            assert!(message.contains(reason), "{message}");
            assert!(
                !message.contains("S3CRET") && !message.contains("xx"),
                "{message}"
            );
        }
        let message = with(r#""passphrase": null"#).expect_err("no passphrase, not no encryption");
        assert!(message.contains("`passphrase` is null"), "{message}");
        let message = with(r#""pass_phrase": "S3CRET-S3CRET""#).expect_err("a misspelling");
        assert!(message.ends_with("did you mean `passphrase`?"), "{message}");
    }
}

/// A passphrase in an address is refused, with the key it belongs in and
/// without its value; so is a key length that would not be used.
#[test]
fn srt_encryption_is_not_read_from_an_address() {
    for (route, key) in [
        (
            srt_push(r#""url": "srt://h:9000?passphrase=S3CRET-S3CRET""#),
            "`passphrase`",
        ),
        (
            srt_push(r#""url": "h:9000?%70assphrase=S3CRET-S3CRET""#),
            "`passphrase`",
        ),
        (
            srt_push(
                r#""url": "srt://h:9000?passphrase=S3CRET-S3CRET", "passphrase": "S3CRET-S3CRET""#,
            ),
            "`passphrase`",
        ),
        (
            srt_push(r#""url": "srt://h:9000?pbkeylen=32", "passphrase": "S3CRET-S3CRET""#),
            "`pbkeylen`",
        ),
        (
            srt_input(r#""remote": "h:9000?passphrase=S3CRET-S3CRET""#),
            "`passphrase`",
        ),
        (
            srt_input(r#""listen": "127.0.0.1:9000?passphrase=S3CRET-S3CRET""#),
            "h:9000",
        ),
        (srt_input(r#""remote": "u:S3CRET@h:9000""#), "<redacted>"),
    ] {
        let message = load(&route).expect_err(&route);
        assert!(message.contains(key) || key == "h:9000", "{message}");
        assert!(!message.contains("S3CRET"), "{message}");
    }
    load(&srt_push(r#""url": "srt://h:9000?pbkeylen=32""#)).expect("ignored, as before");
}

/// A listener that has a passphrase is not open to every publisher.
#[test]
fn an_srt_listener_on_every_address_needs_a_passphrase_or_the_opt_in() {
    const LISTEN: &str = r#""listen": "0.0.0.0:9000""#;
    let message = load(&srt_input(LISTEN)).expect_err("open to all");
    assert!(message.contains("passphrase"), "{message}");
    load(&srt_input(&format!(
        r#"{LISTEN}, "passphrase": "S3CRET-S3CRET""#
    )))
    .expect("guarded");
}

#[test]
fn a_message_names_the_right_key_or_the_right_place() {
    let cases = [
        (
            input(json!({"type": "rtsp", "url": "rtsp://h/s", "auht": {"bearer_token": "S3CRET"}})),
            "unknown key `routes[0].input.auht`: did you mean `auth`?",
        ),
        (
            input(json!({"type": "rtsp", "url": "rtsp://h/s", "auth": {"token": "S3CRET"}})),
            "unknown key `routes[0].input.auth.token`: did you mean `bearer_token`?",
        ),
        (
            input(json!({"type": "rtsp", "url": "rtsp://h/s", "ingest_read_timeout_secs": 3})),
            "unknown key `routes[0].input.ingest_read_timeout_secs`: `ingest_read_timeout_secs` \
             belongs in the outermost object",
        ),
        (
            refusal(json!({"routes": [{
                "name": "a",
                "input": {"type": "rtsp", "url": "rtsp://h/s"},
                "auth": {"bearer_token": "S3CRET"},
            }]})),
            "unknown key `routes[0].auth`: `auth` belongs in `routes[0].input`",
        ),
        (
            input(json!({"type": "file", "path": "x.ts", "outputs": ["dash"]})),
            "unknown key `routes[0].input.outputs`: `outputs` belongs in `routes[0]`",
        ),
        (
            input(json!({"type": "custom", "type_tag": "x", "api_key": "S3CRET"})),
            "unknown key `routes[0].input.api_key`: a plug-in scheme's own keys go inside `params`",
        ),
        (
            output(json!({"rtmp_push": {"url": "rtmp://h/a/k", "reconnect": {"backof": {}}}})),
            "unknown key `routes[0].outputs[1].rtmp_push.reconnect.backof`: did you mean `backoff`?",
        ),
        (
            input(json!({"type": "rtmp", "listen": "127.0.0.1:1", "zzz\n": 1})),
            "unknown key `routes[0].input.zzz\\n`: the keys here are `type`, `listen`, `app`, \
             `stream_key`",
        ),
    ];
    for (message, expected) in cases {
        assert_eq!(message, expected);
    }
}

#[test]
fn a_long_key_is_cut_in_the_message() {
    let message = refusal(json!({"k".repeat(100_000): 1}));
    assert!(message.starts_with(&format!("unknown key `{}`", "k".repeat(SHOWN_KEY_CHARS))));
}

#[test]
fn both_forms_of_input_credentials_at_once_are_refused() {
    let message = input(json!({"type": "rtsp", "url": "rtsp://h/s", "auth": {
        "username": "u", "password": "S3CRET", "bearer_token": "S3CRET",
    }}));
    assert_eq!(
        message,
        "unknown key `routes[0].input.auth.bearer_token`: the keys here are `username`, `password`"
    );
}

#[test]
fn a_plug_in_scheme_gets_every_key_of_its_params() {
    let params = json!({"passphrase": "p", "nested": [{"any": {"thing": 1}}], "type": "x"});
    let custom = json!({"type_tag": "x", "params": params});
    let mut custom_input = custom.clone();
    custom_input["type"] = json!("custom");
    let mut custom_auth = custom.clone();
    custom_auth["scheme"] = json!("custom");
    let config = json!({
        "output_auth": custom_auth,
        "routes": [{"name": "a", "input": custom_input, "outputs": [{"custom": custom}]}],
    });
    let config = read_config(config.to_string().as_bytes()).expect("a plug-in's keys are its own");
    let route = &config.routes[0];
    assert!(matches!(&route.input, InputSpec::Custom { params: p, .. } if *p == params));
    assert!(matches!(&route.outputs[0], OutputKind::Custom { params: p, .. } if *p == params));
    assert!(matches!(
        &config.output_auth,
        Some(super::super::OutputAuthSpec::Custom { params: p, .. }) if *p == params
    ));
}

#[test]
fn flattened_socket_keys_and_repeated_keys_read_as_before() {
    let input: InputSpec = serde_json::from_value(json!({
        "type": "srt", "remote": "h:9000", "latency": 200, "recv_buffer_bytes": 4096,
        "reuse_address": true,
    }))
    .expect("an srt input with its socket keys");
    let InputSpec::Srt { socket, .. } = input else {
        panic!("not srt")
    };
    assert_eq!(socket.recv_buffer_bytes, Some(4096));
    assert!(socket.reuse_address);
    let twice = read_config(br#"{"bind": "a", "bind": "b"}"#).expect_err("a repeated key");
    assert!(twice.starts_with("duplicate field `bind`"), "{twice}");
}

/// Every configuration the documents of the two crates print.
#[test]
fn the_configurations_in_the_documents_have_no_unknown_key() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut read = 0;
    for file in [
        "README.md",
        "docs/ADMIN-API.md",
        "docs/CONFIGURATION.md",
        "docs/GETTING-STARTED.md",
        "docs/INPUTS.md",
        "docs/OUTPUTS.md",
        "docs/PRODUCTION.md",
        "docs/RECORDING.md",
        "docs/SECURITY.md",
        "docs/STANDARDS.md",
        "examples/broadcast-origin.md",
        "skills/multimux-basics/SKILL.md",
    ] {
        let text = std::fs::read_to_string(root.join(file)).expect("a document");
        for (info, body) in text.split("```json").skip(1).map(|rest| {
            let block = rest.split("```").next().expect("a block");
            let (info, body) = block.split_once('\n').unwrap_or(("", block));
            (info.trim().to_string(), body)
        }) {
            if info.split_whitespace().any(|word| word == "response") {
                continue;
            }
            let block = body;
            let mut json = String::new();
            let mut rest = body;
            while let Some((before, comment)) = rest.split_once("/*") {
                json.push_str(before);
                rest = comment.split_once("*/").expect("a closed comment").1;
            }
            json.push_str(rest);
            if !json.trim_start().starts_with('{') {
                json = format!("{{{json}}}");
            }
            let Ok(value) = serde_json::from_str::<Value>(&json) else {
                assert!(block.contains("..."), "{file}: not JSON: {block}");
                continue;
            };
            let outcome = if value.get("input").is_some() {
                check_route(&value).and_then(|()| {
                    serde_json::from_value::<Route>(value)
                        .map(drop)
                        .map_err(|e| e.to_string())
                })
            } else {
                read_config(json.as_bytes()).map(drop)
            };
            outcome.unwrap_or_else(|e| panic!("{file}: {e}\n{block}"));
            read += 1;
        }
    }
    assert!(read >= 12, "only {read} configurations were read");
}

#[test]
#[cfg(feature = "tls")]
fn an_rtmps_push_is_a_valid_target_with_and_without_a_port() {
    for url in [
        "rtmps://h.example/live/S3CRET",
        "RTMPS://h.example:8443/live",
    ] {
        let route = serde_json::from_value::<Route>(json!({
            "name": "a",
            "input": {"type": "file", "path": "x.ts"},
            "outputs": [{"rtmp_push": {"url": url}}],
        }))
        .expect("a route");
        route.validate_standalone("media.m3u8").expect(url);
    }
}

/// A secret of the wrong type is named with the type it must have, and not
/// printed: every such key of the table, in every object that has it.
#[test]
fn a_secret_of_the_wrong_type_is_named_and_not_printed() {
    let mut seen = BTreeSet::new();
    let mut asked = 0;
    sites(&mut |site| {
        for key in site.keys.iter().copied().flatten() {
            if !matches!(key.shape, Shape::Secret) {
                continue;
            }
            for value in [
                json!(90_210_777),
                json!([90_210_777]),
                json!({"a": 90_210_777}),
            ] {
                let document = site.document(key.name, value);
                let message = read_config(document.to_string().as_bytes()).expect_err("a number");
                assert_eq!(
                    message,
                    format!("`{}.{}` must be a string", site.path, key.name)
                );
            }
            seen.insert(key.name);
            asked += 1;
        }
    });
    let secrets = [
        "bearer_token",
        "passphrase",
        "password",
        "secret",
        "stream_id",
        "stream_key",
        "token",
        "url",
    ];
    assert_eq!(seen, secrets.into_iter().collect());
    assert!(asked > 20, "only {asked} secrets were asked");
}

/// A secret written where an object or a list belongs is not printed either.
#[test]
fn a_string_in_place_of_an_object_or_a_list_is_not_printed() {
    let mut asked = 0;
    sites(&mut |site| {
        for key in site.keys.iter().copied().flatten() {
            if matches!(
                key.shape,
                Shape::Leaf | Shape::Path | Shape::Secret | Shape::Plugin
            ) {
                continue;
            }
            for value in [
                json!("S3CRET"),
                json!(["S3CRET"]),
                json!(["S3CRET", "S3CRET"]),
            ] {
                let document = site.document(key.name, value);
                let message = read_config(document.to_string().as_bytes()).expect_err("no object");
                assert!(!message.contains("S3CRET"), "{message}");
                asked += 1;
            }
        }
    });
    assert!(asked > 60, "only {asked} values were asked");
}

#[test]
fn a_secret_written_twice_or_in_a_list_is_not_printed() {
    for config in [
        r#"{"output_auth": {"scheme": "basic", "password": 90210777, "password": "x"}}"#,
        r#"{"output_auth": ["basic", "u", 90210777]}"#,
    ] {
        let message = read_config(config.as_bytes()).expect_err("a bad secret");
        assert!(!message.contains("90210777"), "{message}");
    }
    assert_eq!(
        without_value("a: invalid type: string \"x, expected y\", expected u16 at line 3"),
        "a: invalid type, expected u16 at line 3"
    );
}

#[test]
fn a_damage_disposition_is_read_in_both_spellings() {
    use super::super::DispositionConfig::{Fail, Report};
    for (text, wanted) in [
        ("fail", Fail),
        ("Fail", Fail),
        ("report", Report),
        ("Report", Report),
    ] {
        let config = json!({"routes": [{
            "name": "a",
            "input": {"type": "file", "path": "x.ts"},
            "damage_policy": {"degraded": text},
        }]});
        let config = read_config(config.to_string().as_bytes()).expect("a configuration");
        assert_eq!(config.routes[0].damage_policy.degraded, wanted);
        assert_eq!(wanted.name(), text.to_lowercase());
    }
}

/// Every key of a route that holds a path, with a route whose other paths are
/// inside the allowed roots.
fn routes_with_a_path(inside: &str, outside: &str) -> Vec<(String, Value)> {
    let input = json!({"type": "ts_http", "url": "http://h/a.ts"});
    let certificate = |chain: &str, key: &str| json!({"certificate_pem_file": chain, "private_key_pem_file": key});
    let mut routes = vec![
        (
            "input.path".to_string(),
            json!({"input": {"type": "file", "path": outside}}),
        ),
        (
            "input.sdp".to_string(),
            json!({"input": {"type": "rtp", "addr": "a", "sdp": format!("@{outside}")}}),
        ),
        (
            "dvr.archive_root".to_string(),
            json!({"input": input, "dvr": {"enabled": true, "archive_root": outside}}),
        ),
        (
            "input.ca_certificate_pem_file".to_string(),
            json!({"input": {
                "type": "rtsp", "url": "rtsps://h", "ca_certificate_pem_file": outside,
            }}),
        ),
        (
            "outputs[0].rtmp_push.ca_certificate_pem_file".to_string(),
            json!({"input": input, "outputs": [
                {"rtmp_push": {"url": "rtmps://h", "ca_certificate_pem_file": outside}},
            ]}),
        ),
        (
            "outputs[0].rtsp_push.ca_certificate_pem_file".to_string(),
            json!({"input": input, "outputs": [
                {"rtsp_push": {"url": "rtsps://h", "ca_certificate_pem_file": outside}},
            ]}),
        ),
    ];
    for (key, client) in [
        ("certificate_pem_file", certificate(outside, inside)),
        ("private_key_pem_file", certificate(inside, outside)),
    ] {
        routes.push((
            format!("input.client_certificate.{key}"),
            json!({"input": {
                "type": "rtsp", "url": "rtsps://h", "client_certificate": client,
            }}),
        ));
        for push in ["rtsp_push", "rtmp_push", "dashif_push", "dashif_cmaf_push"] {
            routes.push((
                format!("outputs[0].{push}.client_certificate.{key}"),
                json!({"input": input, "outputs": [
                    {push: {"url": "rtsps://h", "client_certificate": client}},
                ]}),
            ));
        }
    }
    routes
}

/// The guard of `admin.allowed_roots`: a key of a route is known to hold no
/// path, or it is declared one, and then `check_route_paths` refuses it
/// outside the roots.
#[test]
fn every_path_of_a_route_is_confined() {
    let mut paths = BTreeSet::new();
    let mut plain = BTreeSet::new();
    walk(&ROUTE, "", &|value| value, &mut |site| {
        for key in site.keys.iter().copied().flatten() {
            let dot = if site.path.is_empty() { "" } else { "." };
            match key.shape {
                Shape::Path => paths.insert(format!("{}{dot}{}", site.path, key.name)),
                Shape::Leaf => plain.insert(key.name),
                _ => continue,
            };
        }
    });
    let holds_no_path = BTreeSet::from([
        "addr",
        "allow_cross_origin",
        "app",
        "audio_profile",
        "auto",
        "autoselect",
        "behind_threshold_secs",
        "body_timeout_secs",
        "catchup",
        "catchup_concurrent_scans",
        "channels",
        "characteristics",
        "dash",
        "datagram_packets",
        "declared_bandwidth_bps",
        "default",
        "degraded",
        "delete_after_secs",
        "drift_rebase_interval_secs",
        "drift_rebase_tolerance_secs",
        "dvb_service_id",
        "enabled",
        "final_poll_attempts",
        "format",
        "forwarded_for_header",
        "group_id",
        "index",
        "index_cache_entries",
        "index_cache_segments",
        "informational",
        "instream_id",
        "kid",
        "kinds",
        "language",
        "latency",
        "latency_budget_secs",
        "latency_decay_windows",
        "listen",
        "ll_dash",
        "llhls",
        "lock_retry_first_ms",
        "lock_retry_max_ms",
        "loop",
        "manifest",
        "max_anchor_offset_secs",
        "max_attempts",
        "max_in_flight_bytes",
        "max_object_bytes",
        "max_playlist_bytes",
        "max_queued_inits",
        "max_slew_rate_secs",
        "max_stored_bytes",
        "max_stored_objects",
        "multicast_group",
        "multicast_interface",
        "name",
        "naming",
        "nanos",
        "never",
        "offset_settle_secs",
        "on_full",
        "overrun",
        "pbkeylen",
        "pcr_step_max_secs",
        "period_duration_secs",
        "playlist_name",
        "publishing_point",
        "recv_buffer_bytes",
        "remote",
        "retention_bytes",
        "retention_periods",
        "reuse_address",
        "reuse_port",
        "rtsp_version",
        "secs",
        "send_interface",
        "send_ttl",
        "smooth",
        "store_retries",
        "subtitles",
        "targets",
        "track_id",
        "trusted_proxies",
        "ts_hls",
        "ts_hls_cut",
        "type_tag",
        "uri",
        "user_header",
        "username",
    ]);
    assert_eq!(
        plain, holds_no_path,
        "a key that holds a path is `path(..)` in the table; list any other here"
    );

    let root = test_fixtures::process::scratch_dir("multimux-allowed-roots");
    let elsewhere = test_fixtures::process::scratch_dir("multimux-elsewhere");
    let roots = [root.canonicalize().expect("root")];
    let file = |dir: &std::path::Path| dir.join("f").to_string_lossy().into_owned();
    let (inside, outside) = (file(&root), file(&elsewhere));
    let check = |mut route: Value| {
        route["name"] = "a".into();
        super::super::check_route_paths(&roots, &serde_json::from_value(route).expect("a route"))
    };
    for (_, route) in routes_with_a_path(&inside, &inside) {
        check(route).expect("inside");
    }
    let routes = routes_with_a_path(&inside, &outside);
    for (key, route) in &routes {
        assert!(check(route.clone()).is_err(), "{key} is not confined");
    }
    assert_eq!(paths, routes.into_iter().map(|(key, _)| key).collect());
}

/// The keys of the table, by the place each stands in: the name of the
/// section of the pages that describes them. `config` and `route` are the
/// two top objects; `input rtsp`, `output srt_push` and `auth basic` are the
/// variants of a tagged object; any other object is named by its key (`dvr`,
/// `reconnect`, `client_certificate`, `pacer`, ...), and a shape shared by
/// several keys keeps one name (`login`, `audio track`, `duration`,
/// `socket options`).
fn places() -> BTreeMap<String, BTreeSet<String>> {
    let mut out = BTreeMap::new();
    let Shape::Object(keys) = &CONFIG else {
        unreachable!("the configuration is an object");
    };
    walk_object(keys, "config", &mut out);
    out
}

type Places = BTreeMap<String, BTreeSet<String>>;

fn names_of(keys: Keys) -> BTreeSet<String> {
    keys.iter()
        .copied()
        .flatten()
        .map(|key| key.name.to_string())
        .collect()
}

fn place_names(place: &str, names: impl IntoIterator<Item = String>, out: &mut Places) {
    out.entry(place.to_string()).or_default().extend(names);
}

fn walk_object(keys: Keys, place: &str, out: &mut Places) {
    place_names(place, names_of(keys), out);
    for key in keys.iter().copied().flatten() {
        walk_key(key, out);
    }
}

fn walk_key(key: &Key, out: &mut Places) {
    let place = place_of(key);
    if key.name == "routes"
        && let Shape::List(item) = &key.shape
    {
        walk_shape(item, "route", key, out);
        return;
    }
    match &key.shape {
        Shape::Leaf | Shape::Path | Shape::Secret | Shape::Plugin => {}
        Shape::Object(keys) => walk_object(keys, &place, out),
        Shape::List(item) => walk_shape(item, &place, key, out),
        Shape::Tagged { variants, .. } => walk_tagged(&place, key.name, variants, out),
        Shape::Named(keys) => walk_named(&place, key.name, keys, out),
        Shape::Forms(forms) => {
            for keys in *forms {
                place_names(&place, names_of(keys), out);
            }
        }
    }
}

fn walk_shape(shape: &Shape, place: &str, key: &Key, out: &mut Places) {
    match shape {
        Shape::Object(keys) => walk_object(keys, place, out),
        Shape::List(item) => walk_shape(item, place, key, out),
        Shape::Tagged { variants, .. } => walk_tagged(place, key.name, variants, out),
        Shape::Named(keys) => walk_named(place, key.name, keys, out),
        Shape::Forms(forms) => {
            for keys in *forms {
                place_names(place, names_of(keys), out);
            }
        }
        Shape::Leaf | Shape::Path | Shape::Secret | Shape::Plugin => {}
    }
}

fn walk_tagged(
    place: &str,
    key: &str,
    variants: &'static [(&'static str, Keys)],
    out: &mut Places,
) {
    let prefix = match key {
        "outputs" => "output",
        "input" => "input",
        "output_auth" | "auth" => "auth",
        _ => place,
    };
    for (variant, keys) in variants {
        walk_object(keys, &format!("{prefix} {variant}"), out);
    }
}

fn walk_named(place: &str, key: &str, keys: Keys, out: &mut Places) {
    if key == "outputs" {
        for group in keys.iter() {
            for inner in group.iter() {
                let place = format!("output {}", inner.name);
                match &inner.shape {
                    Shape::Object(keys) => walk_object(keys, &place, out),
                    _ => {
                        out.entry(place).or_default();
                    }
                }
            }
        }
        return;
    }
    place_names(place, names_of(keys), out);
}

/// The place of an object a key leads to: the key's name, except the shapes
/// several keys share, which keep one name of their own.
fn place_of(key: &Key) -> String {
    match (key.name, &key.shape) {
        ("auth", Shape::Forms(_)) => "login".to_string(),
        ("steps" | "cap", _) => "duration".to_string(),
        ("track", Shape::Named(_)) | ("audio_rendition_sources", Shape::List(_)) => {
            "audio track".to_string()
        }
        (name, _) => name.to_string(),
    }
}

/// One row of a Markdown table on the pages.
struct Table {
    page: String,
    heading: String,
    columns: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Table {
    fn column(&self, name: &str) -> Option<usize> {
        self.columns
            .iter()
            .position(|c| c.trim_matches('*').eq_ignore_ascii_case(name))
    }

    fn key_column(&self) -> Option<usize> {
        self.column("key")
    }

    fn scheme_column(&self) -> Option<usize> {
        self.column("scheme")
    }
}

fn cells(line: &str) -> Vec<String> {
    line.trim()
        .trim_matches('|')
        .split('|')
        .map(|c| c.trim().to_string())
        .collect()
}

fn backticked_names(cell: &str) -> Vec<String> {
    cell.split('`')
        .skip(1)
        .step_by(2)
        .map(|name| name.trim().to_string())
        .collect()
}

/// The tables of the pages under `docs/`: those with a column headed `Key`.
fn page_tables() -> Vec<Table> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs");
    let mut pages: Vec<_> = std::fs::read_dir(&root)
        .expect("the docs directory")
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|e| e == "md"))
        .collect();
    pages.sort();
    let mut tables = Vec::new();
    for path in pages {
        let page = path
            .file_stem()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let text = std::fs::read_to_string(&path).expect("a page");
        let mut heading = String::new();
        let mut rows: Vec<Vec<String>> = Vec::new();
        let mut columns: Vec<String> = Vec::new();
        let mut in_table = false;
        for line in text.lines().chain(std::iter::once("")) {
            let trimmed = line.trim();
            if trimmed.starts_with('#') {
                heading = trimmed.trim_start_matches('#').trim().to_string();
                rows.clear();
                in_table = false;
                continue;
            }
            if !trimmed.starts_with('|') {
                if in_table {
                    if columns
                        .iter()
                        .any(|c| c.trim_matches('*').eq_ignore_ascii_case("key"))
                    {
                        tables.push(Table {
                            page: page.clone(),
                            heading: heading.clone(),
                            columns: std::mem::take(&mut columns),
                            rows: std::mem::take(&mut rows),
                        });
                    }
                    columns.clear();
                    rows.clear();
                    in_table = false;
                }
                continue;
            }
            if !in_table {
                in_table = true;
                columns = cells(trimmed);
                continue;
            }
            let row = cells(trimmed);
            if row
                .iter()
                .all(|c| c.chars().all(|ch| ch == '-' || ch == ':'))
            {
                continue;
            }
            rows.push(row);
        }
    }
    tables
}

/// The heading name of a place: `input rtsp` is the section `rtsp` on
/// INPUTS, `output srt_push` the section `srt_push` on OUTPUTS, `auth basic`
/// a row of the scheme table in SECURITY; every other place is the heading
/// of that name on any page.
fn page_keys(place: &str, tables: &[Table], page: &mut Option<String>) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    match place.split_once(' ') {
        Some(("input", kind)) => {
            *page = Some("INPUTS".to_string());
            for table in tables {
                if table.page == "INPUTS" && table.heading.trim_matches('`') == kind {
                    let Some(column) = table.key_column() else {
                        continue;
                    };
                    for row in &table.rows {
                        if let Some(cell) = row.get(column) {
                            keys.extend(backticked_names(cell));
                        }
                    }
                }
            }
        }
        Some(("output", kind)) => {
            *page = Some("OUTPUTS".to_string());
            for table in tables {
                if table.page == "OUTPUTS" && table.heading.trim_matches('`') == kind {
                    let Some(column) = table.key_column() else {
                        continue;
                    };
                    for row in &table.rows {
                        if let Some(cell) = row.get(column) {
                            keys.extend(backticked_names(cell));
                        }
                    }
                }
            }
        }
        Some(("auth", scheme)) => {
            *page = Some("SECURITY".to_string());
            for table in tables {
                if table.page != "SECURITY" || table.heading.trim_matches('`') != "output_auth" {
                    continue;
                }
                let (Some(key_column), Some(scheme_column)) =
                    (table.key_column(), table.scheme_column())
                else {
                    continue;
                };
                for row in &table.rows {
                    let named = row
                        .get(scheme_column)
                        .map(|cell| backticked_names(cell))
                        .unwrap_or_default();
                    if named.iter().any(|name| name == scheme)
                        && let Some(cell) = row.get(key_column)
                    {
                        keys.extend(backticked_names(cell));
                    }
                }
            }
        }
        _ => {
            for table in tables {
                if table.heading.trim_matches('`') == place {
                    if page.is_none() {
                        *page = Some(format!("{} (heading {})", table.page, table.heading));
                    }
                    let Some(column) = table.key_column() else {
                        continue;
                    };
                    for row in &table.rows {
                        if let Some(cell) = row.get(column) {
                            keys.extend(backticked_names(cell));
                        }
                    }
                }
            }
        }
    }
    keys
}

/// Every place of the key table has an option table on the pages with
/// exactly the keys of the table, and no other key: a key added to the table
/// must be on the page, and a key the page names must be in the table.
#[test]
fn every_key_is_in_the_option_table_of_its_place_on_the_pages() {
    let tables = page_tables();
    let places = places();
    let mut problems = Vec::new();
    let mut checked = 0;
    for (place, keys) in &places {
        if keys.is_empty() {
            continue;
        }
        let mut page = None;
        let on_page = page_keys(place, &tables, &mut page);
        let page = page.unwrap_or_else(|| "(no section found)".to_string());
        // The selected pages share one place name: `input rtsp` on INPUTS.
        for key in keys.difference(&on_page) {
            problems.push(format!("`{key}` of `{place}` is missing from {page}"));
        }
        for key in on_page.difference(keys) {
            problems.push(format!("`{key}` of {page} is not a key of `{place}`"));
        }
        checked += 1;
    }
    assert!(checked > 30, "only {checked} places were compared");
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn rtsp_version_takes_only_auto_1_0_2_0_and_names_what_it_refused() {
    for (text, version) in [
        ("auto", crate::config::RtspInputVersion::Auto),
        ("1.0", crate::config::RtspInputVersion::V1),
        ("2.0", crate::config::RtspInputVersion::V2),
    ] {
        let route = load(&format!(
            r#"{{"name": "a", "input": {{"type": "rtsp", "url": "rtsp://h/s", "rtsp_version": "{text}"}}, "outputs": ["llhls"]}}"#
        ))
        .unwrap_or_else(|e| panic!("{text}: {e}"));
        assert!(matches!(
            route.routes[0].input,
            InputSpec::Rtsp {
                rtsp_version,
                ..
            } if rtsp_version == version
        ));
        assert_eq!(version.name(), text);
    }
    let default = load(
        r#"{"name": "a", "input": {"type": "rtsp", "url": "rtsp://h/s"}, "outputs": ["llhls"]}"#,
    )
    .expect("no rtsp_version is auto");
    assert!(matches!(
        default.routes[0].input,
        InputSpec::Rtsp {
            rtsp_version: crate::config::RtspInputVersion::Auto,
            ..
        }
    ));
    for wrong in ["1", "2", "2.0.0", "1.1", "RTSP/2.0", "", "automatic"] {
        let message = load(&format!(
            r#"{{"name": "a", "input": {{"type": "rtsp", "url": "rtsp://h/s", "rtsp_version": "{wrong}"}}, "outputs": ["llhls"]}}"#
        ))
        .expect_err(wrong);
        assert!(
            message.contains("routes[0].input.rtsp_version")
                && message.contains("`auto`, `1.0`, `2.0`"),
            "refused {wrong:?} without naming the key and its values: {message}"
        );
        assert!(
            !message.contains("\""),
            "the refused value is not printed: {message}"
        );
    }
}
