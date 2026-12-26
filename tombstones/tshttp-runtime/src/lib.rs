#![no_std]
#![deny(missing_docs)]

//! Deprecated: `tshttp-runtime` moved to `broadcast-client` as the TS-over-HTTP source of [`broadcast_client::Session`](https://docs.rs/broadcast-client/latest/broadcast_client/session/struct.Session.html).
//!
//! This crate no longer contains code. It exists only so crates.io can carry a
//! final deprecation notice; configure the TS-over-HTTP source in
//! `broadcast-client` instead.
//!
//! ```ignore
//! // Before (tshttp-runtime 0.1):
//! use tshttp_runtime::{TsHttpClient, TsHttpPolicy};
//! let client = TsHttpClient::new(config, policy, now);
//!
//! // After (broadcast-client):
//! use broadcast_client::{Config, SourceKind, TsHttpConfig};
//! let mut config = Config::new(SourceKind::TsHttp, now);
//! config.ts_http = TsHttpConfig::new(/* caller-owned bounds */);
//! ```
