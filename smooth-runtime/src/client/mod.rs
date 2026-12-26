//! The Smooth client engine: [`SmoothClient`] and the types it exchanges with a host.

mod action;
pub(crate) mod config;
mod engine;
mod output;
mod stream;
mod timeline;
mod window;

pub use action::{Action, FetchFailure, RequestId, StreamId};
pub use config::{QualitySelector, SmoothClientConfig, SmoothTuning};
pub use engine::SmoothClient;
pub use output::{Dropped, ManifestFault, Output, QualityInfo, Retry};
