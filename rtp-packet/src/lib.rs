#![doc = include_str!("../README.md")]
#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]
// Runnable examples, embedded so they render on docs.rs and stay in sync with
// the actual `examples/*.rs` files (shown, not compiled).
#![doc = "\n## Runnable examples\n"]
#![doc = "Run with `cargo run -p rtp-packet --example <name>`.\n"]
#![doc = "\n### `build_packet`\n\n```rust,ignore"]
#![doc = include_str!("../examples/build_packet.rs")]
#![doc = "```\n\n### `parse_packet`\n\n```rust,ignore"]
#![doc = include_str!("../examples/parse_packet.rs")]
#![doc = "```\n\n### `rfc8285_extensions` (requires `--features rfc8285`)\n\n```rust,ignore"]
#![doc = include_str!("../examples/rfc8285_extensions.rs")]
#![doc = "```\n\n### `build_sender_report`\n\n```rust,ignore"]
#![doc = include_str!("../examples/build_sender_report.rs")]
#![doc = "```\n\n### `parse_compound_packet`\n\n```rust,ignore"]
#![doc = include_str!("../examples/parse_compound_packet.rs")]
#![doc = "```"]

extern crate alloc;

mod error;
mod header;
mod ids;
pub mod payload;
pub mod reorder;
#[cfg(feature = "rfc8285")]
pub mod rfc8285;
pub mod rtcp;
pub mod seq;

pub use error::{Error, Result};
pub use header::{
    FIXED_HEADER_LEN, HeaderExtension, MAX_CSRC_COUNT, MAX_PADDING_COUNT, MAX_PAYLOAD_TYPE,
    RTP_VERSION, RtpPacket,
};
pub use ids::{ExtendedSeqNo, SeqNo, Ssrc};
pub use reorder::{ReorderBuffer, Skipped};
pub use seq::{
    MAX_DROPOUT, MAX_MISORDER, MAX_WILD_JUMP_U16, MIN_SEQUENTIAL, RTP_SEQ_MOD,
    RTP_SEQ_MOD_PLUS_ONE, SeqValidity, SeqVerdict,
};
