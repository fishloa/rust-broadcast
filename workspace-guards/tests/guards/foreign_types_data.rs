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
    // tombstone: no code
    "tombstones/mp4-emsg",
    "tombstones/rtcp-packet",
    "tombstones/tshttp-runtime",
];

macro_rules! plain {
    ($name:literal) => {
        Crate {
            name: $name,
            allow: &[],
            type_allow: &[],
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
        type_allow: &[],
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
        type_allow: &[],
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
        ],
        type_allow: &[],
        facade: &[(
            "transmux",
            "`push::rtsp::RTCP_SENDER_REPORT_INTERVAL` re-exports the shared RTP-over-TS sender's report interval (its owner is `transmux::rtp`), as the public path it was before the sender moved there",
        )],
    },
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
        type_allow: &[],
        facade: &[],
    },
    plain!("mpeg-pes"),
    plain!("dvb-subtitle"),
    Crate {
        name: "broadcast-subtitle",
        allow: &[],
        type_allow: &[],
        facade: &[(
            "dvb-vbi",
            "`Span` is the teletext styled span `dvb-vbi` renders (`StyledSpan`), carried unchanged in `Item::TextRow` rather than redefined",
        )],
    },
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
    Crate {
        name: "transmux",
        allow: &[],
        type_allow: &[(
            "motion-imagery-metadata",
            "St0601Packet",
            "the owner-decided `Sample::misb()` read-out (#4266) is this packet borrowing the sample's bytes; no other type from that crate is allowed in this API",
        )],
        facade: &[],
    },
    Crate {
        name: "rtsp-runtime",
        allow: &[],
        type_allow: &[
            (
                "rustls",
                "crypto::CryptoProvider",
                "`tls_provider::crypto_provider` (hidden from the docs) is the workspace's one rustls provider, built where `multimux` and the tests can share it without a new crate; no other type from rustls is allowed in this API (#5317)",
            ),
            (
                "rustls",
                "client::danger::ServerCertVerifier",
                "`tls_provider::platform_verifier` (hidden from the docs) is the one platform certificate check, handed to the rustls client configurations of `multimux` and of this crate (#5370)",
            ),
            (
                "rustls",
                "Error",
                "the error of `tls_provider::platform_verifier`, the one rustls error type in this API (#5370)",
            ),
        ],
        facade: &[],
    },
    plain!("rtmp-runtime"),
    Crate {
        name: "srt-runtime",
        allow: &[(
            "zeroize",
            "`Zeroize`/`ZeroizeOnDrop`/`Zeroizing` are the ecosystem contract for wiping key material; 1.x",
        )],
        type_allow: &[],
        facade: &[],
    },
    plain!("rtp-packet"),
    plain!("st12-1"),
    plain!("st337"),
    plain!("rdd29"),
    plain!("st377-1"),
    plain!("hls-runtime"),
    Crate {
        name: "dash-runtime",
        allow: &[],
        type_allow: &[],
        facade: &[(
            "broadcast-common",
            "`dash_runtime::mpd::urls::append_query` re-exports `broadcast_common::url::append_query` under its old path so existing callers and tests keep working unchanged",
        )],
    },
    plain!("media-plane"),
    plain!("ttml-subtitle"),
    plain!("broadcast-hls"),
    plain!("broadcast-dash"),
    Crate {
        name: "broadcast-cpix",
        allow: &[],
        type_allow: &[],
        facade: &[(
            "broadcast-core",
            "`Profile` is deliberately re-exported so CPIX callers can select a preset without depending on the core crate directly",
        )],
    },
    plain!("broadcast-loudness"),
    plain!("buffering-runtime"),
    Crate {
        name: "broadcast-client",
        allow: &[],
        type_allow: &[],
        facade: &[(
            "rtsp-runtime",
            "`broadcast_client::rtsp_version` re-exports the RTSP version policy types of `rtsp_runtime::auto::version` unchanged, as the owner's API; the RTSP source of this crate uses them and the module keeps one home",
        )],
    },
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
        type_allow: &[],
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
