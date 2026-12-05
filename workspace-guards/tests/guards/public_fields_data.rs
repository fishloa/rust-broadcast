//! Published-crate exceptions to the private-field rule.

/// Wire newtypes whose tuple field is part of the format's data model.
///
/// Each entry is crate, type and the reason the field stays public.
pub const WIRE_NEWTYPES: &[(&str, &str, &str)] = &[
    (
        "rtp-packet",
        "OneByteElements",
        "the parsed RFC 8285 element list is consumed as a slice and by value by codec layers",
    ),
    (
        "rtp-packet",
        "TwoByteElements",
        "the parsed RFC 8285 element list is consumed as a slice and by value by codec layers",
    ),
    (
        "srt-runtime",
        "HandshakeExtensions",
        "the parsed handshake extension list is the wire block sequence callers iterate",
    ),
    (
        "st377-1",
        "UlBytes",
        "the typed UL byte string is passed verbatim into KLV keys and builders",
    ),
    (
        "st377-1",
        "StrongRef",
        "the typed strong reference is a wire byte string written verbatim",
    ),
    (
        "st377-1",
        "Auid",
        "the typed AUID is a wire byte string used as a dictionary key",
    ),
];

/// Workspace members that never publish and are outside this guard.
pub const UNPUBLISHED: &[&str] = &[
    "test-alloc",
    "test-fixtures",
    "test-harness",
    "workspace-guards",
];
