#![doc = include_str!("../README.md")]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]
// Runnable examples, embedded so they render on docs.rs and stay in sync with
// the actual `examples/*.rs` files (shown, not compiled).
#![doc = "\n## Runnable examples\n"]
#![doc = "Run with `cargo run -p broadcast-smooth --example <name>`.\n"]
#![doc = "\n### `parse_manifest`\n\n```rust,ignore"]
#![doc = include_str!("../examples/parse_manifest.rs")]
#![doc = "```\n\n### `build_manifest`\n\n```rust,ignore"]
#![doc = include_str!("../examples/build_manifest.rs")]
#![doc = "```"]

extern crate alloc;

mod fourcc;
mod manifest;
mod url_pattern;

pub use fourcc::FourCc;

pub use manifest::{
    C, CustomAttribute, DEFAULT_MAJOR_VERSION, DEFAULT_MINOR_VERSION, ManifestWriteError,
    Protection, QualityLevel, SMOOTH_DEFAULT_TIMESCALE, SMOOTH_TIMESCALE, SmoothLimits,
    SmoothManifest, SmoothParseError, StreamIndex, StreamType, TOKEN_BITRATE, TOKEN_START_TIME,
    hex_decode,
};
pub use url_pattern::{
    FIRST_STREAM_ORDINAL, FragmentUrlPattern, UrlPatternError, expand_fragment_url, stream_name,
};
