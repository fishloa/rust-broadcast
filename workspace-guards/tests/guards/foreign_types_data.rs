//! Data for the `foreign_types` guard: the rule's definition. A third-party
//! crate named here may appear in any crate's public API; every entry carries
//! its reason, and `docs/API-CONVENTIONS.md` ("Third-party types in a public
//! API") records the same list. A per-crate `allow` is a reasoned exception for
//! one dependency in one crate, and an open one names the issue that removes it.

use crate::foreign_types::Crate;

pub const GLOBAL_EXCEPTIONS: &[(&str, &str)] = &[
    (
        "serde",
        "the `Serialize`/`Deserialize` traits behind the `serde` feature; 1.x",
    ),
    (
        "bytes",
        "`Bytes` is the suite's one shared payload type (`transmux::Sample::data` and the rings built on it); 1.x",
    ),
    (
        "jiff",
        "the wall-clock and duration types the API conventions name (`Time`); 1.x",
    ),
    (
        "url",
        "the URL type the API conventions name (`Types`: URLs as `url::Url`); 2.x",
    ),
    (
        "http",
        "`Method`/`StatusCode`/`HeaderMap` as the API conventions name them (`Types`); 1.x",
    ),
    (
        "thiserror",
        "a derive macro; its name never appears in a signature",
    ),
    (
        "tokio",
        "the explicitly async adapter APIs are about tokio's types; 1.x",
    ),
];

pub const EXEMPT: &[&str] = &[
    "test-alloc",
    "test-fixtures",
    "test-harness",
    "workspace-guards",
    "examples/isobmff-private-format",
];

macro_rules! plain {
    ($name:literal) => {
        Crate {
            name: $name,
            allow: &[],
            facade: &[],
        }
    };
}

pub const TABLE: &[Crate] = &[
    plain!("broadcast-bitstream"),
    plain!("broadcast-codec"),
    plain!("broadcast-common"),
    plain!("broadcast-net"),
    plain!("broadcast-core"),
    plain!("broadcast-matroska"),
    plain!("broadcast-auth"),
    plain!("dvb-si"),
    plain!("dvb-t2mi"),
    plain!("dvb-bbframe"),
    plain!("dvb-conformance"),
    plain!("dvb-tools"),
    plain!("media-doctor"),
    plain!("multimux"),
    plain!("multimux-cli"),
    plain!("scte35-splice"),
    plain!("dvb-stream"),
    plain!("mpeg-pes"),
    plain!("dvb-subtitle"),
    plain!("mpeg-ps"),
    plain!("scte104"),
    plain!("cc-data"),
    plain!("dvb-ci"),
    plain!("st291"),
    plain!("ule"),
    plain!("dvb-simulcrypt"),
    plain!("dvb-vbi"),
    plain!("rmt-flute"),
    plain!("dvb-ci-runtime"),
    plain!("timed-metadata"),
    plain!("mpeg-ts"),
    plain!("ts-fix"),
    plain!("ts-remux"),
    plain!("transmux"),
    plain!("rtsp-runtime"),
    plain!("rtmp-runtime"),
    plain!("srt-runtime"),
    plain!("rtp-packet"),
    plain!("st12-1"),
    plain!("st337"),
    plain!("rdd29"),
    plain!("st377-1"),
    plain!("hls-runtime"),
    plain!("dash-runtime"),
    plain!("media-plane"),
    plain!("ttml-subtitle"),
    plain!("broadcast-hls"),
    plain!("broadcast-dash"),
    plain!("broadcast-loudness"),
    plain!("buffering-runtime"),
    plain!("broadcast-client"),
    plain!("dvb-csa"),
    plain!("dvb-mabr"),
    plain!("atsc3-route"),
    plain!("st2022"),
    plain!("rist-runtime"),
    plain!("webrtc-runtime"),
    plain!("caption-convert"),
    plain!("compliance-probe"),
    plain!("ssai-runtime"),
    plain!("playout-runtime"),
    plain!("container-probe"),
    plain!("broadcast-smooth"),
    plain!("smooth-runtime"),
    plain!("dvr-runtime"),
    plain!("isobmff"),
    plain!("isobmff-tokio"),
];
