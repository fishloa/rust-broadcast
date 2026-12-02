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
    Crate {
        name: "broadcast-common",
        allow: &[(
            "quick-xml",
            "`xml_chars` is the one place `quick-xml` reader and event types are shared, so the XML-reading crates (`dvb-mabr`, `ttml-subtitle`, `broadcast-dash`, `broadcast-smooth`, `transmux`) read the same events; it is `std` + feature `xml` only. OPEN: audit-26 #4566 (hide the reader behind an own event vocabulary)",
        )],
        facade: &[],
    },
    plain!("broadcast-net"),
    plain!("broadcast-core"),
    plain!("broadcast-matroska"),
    plain!("broadcast-auth"),
    Crate {
        name: "dvb-si",
        allow: &[(
            "yoke",
            "the optional `yoke` feature is the integration: `Owned<Y>` is generic over `yoke::Yokeable` by definition",
        )],
        facade: &[],
    },
    plain!("dvb-t2mi"),
    plain!("dvb-bbframe"),
    plain!("dvb-conformance"),
    plain!("dvb-tools"),
    plain!("media-doctor"),
    Crate {
        name: "multimux",
        allow: &[
            (
                "axum",
                "`Output::manifest_routes` and the origin layers are an axum 0.8 service by contract (the extension seam third-party schemes plug into); OPEN: audit-26 #4566 (hide behind a handler trait)",
            ),
            (
                "http-body",
                "the budget-limit body wrapper implements `http_body::Body` for the axum service; same contract as `axum`",
            ),
            (
                "tower",
                "the budget-limit layer implements `tower::Layer`/`Service` for the axum service; same contract as `axum`",
            ),
            (
                "tokio-util",
                "`CancellationToken`/`TaskTracker` are the supervisor handles every source and output takes; 0.7 pre-1.0, OPEN: audit-26 #4566 (an own cancel handle)",
            ),
            (
                "metrics-exporter-prometheus",
                "`install()` returns the exporter handle the application renders; OPEN: audit-26 #4566",
            ),
            (
                "serde-json",
                "`serde_json::Value` is the opaque parameter bag of a plug-in scheme (`Custom { params }`); 1.x",
            ),
            (
                "parking-lot",
                "pub fields of the `test-seams` listener table; removed with the test-seam item of audit-26 #4566",
            ),
        ],
        facade: &[(
            "broadcast-auth",
            "an external crate registering an `AuthFactory` builds a `broadcast_auth::Verifier` through this path without its own dependency (documented facade, issue #663)",
        )],
    },
    plain!("multimux-cli"),
    plain!("scte35-splice"),
    Crate {
        name: "dvb-stream",
        allow: &[
            (
                "futures-core",
                "the crate is the async adapter layer: its streams implement `futures_core::Stream`, the trait `tokio` streams use (0.3, not replaceable by a std trait)",
            ),
            (
                "tokio-util",
                "`TsDecoder` is a `tokio_util::codec::Decoder`: the crate is the tokio adapter layer; 0.7 pre-1.0, OPEN: audit-26 #4566",
            ),
        ],
        facade: &[],
    },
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
    Crate {
        name: "rtsp-runtime",
        allow: &[(
            "rustls",
            "the `tls` feature takes a `rustls::ClientConfig`/`ServerConfig` and names its error types; 0.x, OPEN: audit-26 #4566 (own TLS config handle)",
        )],
        facade: &[],
    },
    plain!("rtmp-runtime"),
    Crate {
        name: "srt-runtime",
        allow: &[(
            "zeroize",
            "`Zeroize`/`ZeroizeOnDrop`/`Zeroizing` are the ecosystem contract for wiping key material; 1.x",
        )],
        facade: &[],
    },
    plain!("rtp-packet"),
    plain!("st12-1"),
    plain!("st337"),
    plain!("rdd29"),
    Crate {
        name: "st377-1",
        allow: &[],
        facade: &[(
            "broadcast-common",
            "the MXF KLV/BER paths a consumer uses resolve from `st377_1`; the facade is pinned by `tests/it/reexport_paths.rs`",
        )],
    },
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
    Crate {
        name: "webrtc-runtime",
        allow: &[(
            "rtc-dtls",
            "the `test-seams` feature (`#[doc(hidden)]`) takes a DTLS certificate; removed with the test-seam item of audit-26 #4566",
        )],
        facade: &[],
    },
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
