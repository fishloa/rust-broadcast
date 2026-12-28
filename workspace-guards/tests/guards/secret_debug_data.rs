//! Per-crate data for the `secret_debug` guard. Add a line for a crate that
//! holds secrets (passwords, tokens, stream keys, passphrases, ICE credentials).

use crate::secret_debug::Crate;

pub const TABLE: &[Crate] = &[
    Crate {
        name: "broadcast-client",
        allow: &[(
            "source/fetch/mod.rs",
            "BodyLimits",
            "`key` is the byte cap on an HLS key fetch, not key material",
        )],
        ct_compare: false,
    },
    Crate {
        name: "broadcast-auth",
        allow: &[],
        ct_compare: true,
    },
    // CPIX decrypts content keys and carries key material in its typed model;
    Crate {
        name: "broadcast-cpix",
        allow: &[
            (
                "src/limits.rs",
                "Limits",
                "`max_keys` is a caller-supplied document cardinality bound, not key material",
            ),
            (
                "src/model.rs",
                "KeyData",
                "`secret` is the typed `pskc:Secret` value; its `KeyBytes`/`DecryptedKey` Debug impls redact key bytes",
            ),
            (
                "src/model.rs",
                "ContentKey",
                "`depends_on_key` is an RFC 6030 key-reference id, not key material",
            ),
            (
                "src/model.rs",
                "DeliveryData",
                "`delivery_key` is an `X509Certificate` and `document_key` an `EncryptedValue`; neither exposes raw key bytes in Debug",
            ),
            (
                "src/model.rs",
                "MacMethod",
                "`encrypted_key` is an `EncryptedValue` (algorithm URI plus opaque cipher bytes), not key material",
            ),
            (
                "src/model.rs",
                "CpixDocument",
                "`content_keys` is the CPIX `ContentKeyList` of typed keys, whose bytes redact themselves in Debug",
            ),
            (
                "src/model.rs",
                "DrmSystem",
                "`uri_ext_x_key` is the legacy HLS URI/key-data signalling field, not a secret value",
            ),
        ],
        ct_compare: true,
    },
    Crate {
        name: "dash-runtime",
        allow: &[
            (
                "src/ingest/mod.rs",
                "IngestState",
                "`headers` is the set of Interface-1 representation ids whose init segment arrived, not HTTP headers",
            ),
            (
                "src/cmcd.rs",
                "CmcdError",
                "`key` names the CMCD key (CTA-5004 `br`, `sid`, ...) a value was refused for, not a secret",
            ),
            (
                "src/client/cmcd.rs",
                "CmcdPlan",
                "`keys` and `request_types` are the MPD's CMCD key list and request-type filter (ed6 5.13.7), not secrets",
            ),
        ],
        ct_compare: true,
    },
    Crate {
        name: "dvb-ci-runtime",
        allow: &[],
        ct_compare: false,
    },
    Crate {
        name: "dvb-csa",
        allow: &[],
        ct_compare: false,
    },
    Crate {
        name: "hls-runtime",
        allow: &[],
        ct_compare: true,
    },
    Crate {
        name: "media-plane",
        allow: &[],
        ct_compare: false,
    },
    Crate {
        name: "multimux",
        allow: &[],
        ct_compare: false,
    },
    Crate {
        name: "rist-runtime",
        allow: &[
            (
                "src/tunnel/keep_alive.rs",
                "Capabilities",
                "`passphrase_change` is the TR-06-2 F capability flag, a bool, not a passphrase",
            ),
            (
                "src/tunnel/endpoint.rs",
                "Tunnel",
                "its `psk` holds SendKeys and PskDecryptor, whose Debug prints no passphrase or key",
            ),
        ],
        ct_compare: false,
    },
    Crate {
        name: "rtmp-runtime",
        allow: &[],
        ct_compare: true,
    },
    Crate {
        name: "rtsp-runtime",
        allow: &[
            (
                "src/client.rs",
                "ClientSession",
                "its `credentials` is a broadcast_auth::Credentials and its `pending` map holds `Pending`, both with a Debug that redacts the secret",
            ),
            (
                "src/v2/client/mod.rs",
                "Client",
                "its `credentials` is a broadcast_auth::Credentials and its `authenticator` an Authenticator, both with a Debug that redacts the secret",
            ),
            (
                "src/v2/server/event.rs",
                "ServerEvent",
                "its `request` is a Ticket, two numbers that name an open request to the host",
            ),
            (
                "src/v2/client/connection.rs",
                "Pending",
                "its `headers` are those of the caller; `Authorization` is computed when the request is written and never stored (client_credentials.rs pins it)",
            ),
            (
                "src/v2/client/event.rs",
                "Event",
                "`request` is a RequestId, a counter",
            ),
            (
                "src/v1/mod.rs",
                "ClientEvent",
                "`request` is a v1::RequestId, a counter",
            ),
            (
                "src/v2/client/incoming.rs",
                "Notification",
                "`request` is a RequestId, a counter, and `request_status` the status of that request as the server tells it",
            ),
            (
                "src/v2/client/ledger.rs",
                "Step",
                "`request` is a RequestId, a counter",
            ),
            (
                "src/v2/client/answer.rs",
                "Answer",
                "`request_uri` has its user information removed before the request is made (client_credentials.rs pins it)",
            ),
        ],
        ct_compare: true,
    },
    Crate {
        name: "srt-runtime",
        allow: &[
            (
                "src/handshake_sm.rs",
                "NegotiatedParams",
                "its `sek` is a SecretBytes, whose Debug prints only the length",
            ),
            (
                "src/caller.rs",
                "CallerHandshake",
                "its `keys` is a key_schedule::StreamKeys, whose Debug prints only the lengths",
            ),
            (
                "src/listener.rs",
                "ListenerHandshake",
                "its `kek_cache` is a crypto::KekCache, whose Debug prints only counts",
            ),
            (
                "src/rendezvous.rs",
                "RendezvousHandshake",
                "its `keys` is a key_schedule::StreamKeys, whose Debug prints only the lengths",
            ),
            (
                "src/url.rs",
                "SrtUrl",
                "`SrtUrl` has a hand-written Debug that redacts `passphrase`",
            ),
        ],
        ct_compare: true,
    },
    Crate {
        name: "transmux",
        allow: &[
            (
                "src/klv.rs",
                "KlvItem",
                "`key` is the SMPTE KLV universal label, a public identifier",
            ),
            (
                "src/payload.rs",
                "PayloadValue",
                "`key` is the decoded value's name (e.g. an ST 0601 tag), not key material",
            ),
        ],
        ct_compare: true,
    },
    Crate {
        name: "webrtc-runtime",
        allow: &[],
        ct_compare: true,
    },
];
