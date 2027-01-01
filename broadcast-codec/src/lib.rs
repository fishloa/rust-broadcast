//! The codec seam of the rust-broadcast workspace: the raw frame vocabulary
//! ([`CodecId`], [`CodecParameters`], [`Packet`], [`AudioFrame`],
//! [`VideoFrame`], [`Frame`]), the two object-safe, sans-IO traits an outside
//! codec library plugs into ([`Decoder`] and [`Encoder`]), and the
//! [`Registry`] an application builds from [`CodecProvider`] adapters to pick
//! one implementation per codec, profile and direction. It also carries
//! gapless-playback trim ([`TrimStage`]) and the run-time inventory of what
//! each provider offers and whether it opens on this machine.
//!
//! **This crate holds no codec.** A library such as `symphonia` or `rav1e` is
//! wrapped in an adapter crate outside the workspace; `transmux`'s optional
//! `codec` feature runs a track through whatever `Decoder`/`Encoder` the
//! registry hands back, so neither `transmux` nor any other crate names an
//! adapter. There is no static registry and no link-time registration: a
//! registry is a value. The crate depends only on `broadcast-core`, is
//! `no_std` + `alloc`, and its API is 0.x and expected to change while real
//! codecs are brought through it.
//!
//! # Reference pages
//!
//! - [`pages::contract`]: the driving contract and configuration records
//! - [`pages::gapless_trim`]: gapless trim
//! - [`pages::registry`]: providers, selection, preferences, inventory
//! - [`pages::vocabulary`]: the frame vocabulary
//!
//! # Quickstart
//!
//! Register a provider that offers a 16-bit PCM decoder, ask the registry for
//! a decoder, and drive the send/receive/finish contract:
//!
//! ```
//! use std::collections::VecDeque;
//! use std::num::NonZeroU32;
//!
//! use broadcast_codec::{
//!     AudioFrame, AudioParameters, AudioSamples, ChannelLayout, CodecDescriptor, CodecError,
//!     CodecId, CodecParameters, CodecProvider, Decoder, Direction, Encoder, EncoderConfig,
//!     Frame, Packet, ProviderInfo, Registry, SampleLayout,
//! };
//! use broadcast_core::timescale::Timescale;
//!
//! struct Pcm16 {
//!     parameters: CodecParameters,
//!     ready: VecDeque<Frame>,
//! }
//!
//! impl Decoder for Pcm16 {
//!     fn parameters(&self) -> &CodecParameters {
//!         &self.parameters
//!     }
//!     fn send(&mut self, packet: Packet<'_>) -> Result<(), CodecError> {
//!         let audio = self.parameters.audio().ok_or(CodecError::refused("not audio"))?;
//!         let samples = packet
//!             .data()
//!             .chunks_exact(2)
//!             .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
//!             .collect();
//!         let frame = AudioFrame::new(
//!             audio.sample_rate(),
//!             audio.channels(),
//!             SampleLayout::Interleaved,
//!             AudioSamples::S16(samples),
//!         )
//!         .ok_or(CodecError::refused("partial sample"))?;
//!         self.ready.push_back(Frame::Audio(frame));
//!         Ok(())
//!     }
//!     fn receive(&mut self) -> Result<Option<Frame>, CodecError> {
//!         Ok(self.ready.pop_front())
//!     }
//!     fn finish(&mut self) -> Result<(), CodecError> {
//!         Ok(())
//!     }
//!     fn reset(&mut self) {
//!         self.ready.clear();
//!     }
//! }
//!
//! struct Builtin;
//!
//! impl CodecProvider for Builtin {
//!     fn name(&self) -> &str {
//!         "builtin"
//!     }
//!     fn info(&self) -> ProviderInfo {
//!         ProviderInfo::new("builtin", "0.1.0")
//!     }
//!     fn descriptors(&self) -> Vec<CodecDescriptor> {
//!         vec![CodecDescriptor::new("builtin", "pcm16", CodecId::Pcm, Direction::Decode)]
//!     }
//!     fn make_decoder(
//!         &self,
//!         _: &str,
//!         parameters: &CodecParameters,
//!     ) -> Result<Box<dyn Decoder>, CodecError> {
//!         Ok(Box::new(Pcm16 { parameters: parameters.clone(), ready: VecDeque::new() }))
//!     }
//!     fn make_encoder(&self, _: &str, _: &EncoderConfig) -> Result<Box<dyn Encoder>, CodecError> {
//!         Err(CodecError::unsupported("no PCM encoder here"))
//!     }
//! }
//!
//! let registry = Registry::new().with(Box::new(Builtin))?;
//! let rate = NonZeroU32::new(48_000).ok_or("zero rate")?;
//! let parameters = CodecParameters::new(CodecId::Pcm, Timescale::from_nonzero(rate))
//!     .with_audio(AudioParameters::new(rate, ChannelLayout::Stereo));
//!
//! let mut decoder = registry.decoder(&parameters)?;
//! let mut decoded = 0;
//! for packet in [[0u8; 8], [1u8; 8]] {
//!     decoder.send(Packet::borrowed(&packet))?;
//!     while let Some(Frame::Audio(frame)) = decoder.receive()? {
//!         decoded += frame.frames();
//!     }
//! }
//! decoder.finish()?;
//! while let Some(Frame::Audio(frame)) = decoder.receive()? {
//!     decoded += frame.frames();
//! }
//! assert_eq!(decoded, 4);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # How do I...
//!
//! - Wrap a codec library as a decoder or encoder: implement [`Decoder`] or
//!   [`Encoder`], `examples/pcm_passthrough.rs`.
//! - Drive a decoder that holds input until the end: the send/receive/finish
//!   contract on [`Decoder`], `examples/drain_contract.rs`.
//! - Offer implementations from an adapter crate: implement
//!   [`CodecProvider`] with [`CodecDescriptor`] and [`ProviderInfo`],
//!   `examples/registry.rs`.
//! - Choose between providers and prefer one: [`Registry::with`],
//!   [`Registry::prefer`], [`parse_preferences`], `examples/registry.rs`.
//! - Build one preference in code: [`Preference`]; no example yet.
//! - Fall back to the next candidate when one fails to open:
//!   [`Registry::fallback`], [`Fallback`]; no example yet.
//! - Ask for a decoder or encoder: [`Registry::decoder`],
//!   [`Registry::encoder`] with [`EncoderConfig`], `examples/registry.rs`.
//! - List what is available: [`Registry::inventory`], [`render_inventory`],
//!   `examples/registry.rs`.
//! - Report whether an implementation opens on this machine:
//!   [`CodecProvider::probe`], [`Probe`]; no example yet.
//! - Restrict an implementation to codec profiles: [`CodecProfile`],
//!   [`CodecDescriptor`] profiles, [`CodecParameters::with_profile`]; no
//!   example yet.
//! - Describe a stream before its first packet: [`CodecParameters`] with
//!   [`AudioParameters`] or [`VideoParameters`] and its configuration record;
//!   the Quickstart above.
//! - Apply gapless trim (encoder priming and padding):
//!   [`Registry::trimmed_decoder`], [`TrimStage`], [`DecoderDelay`],
//!   [`CodecParameters::with_initial_padding`]; no example yet.
//! - Build a video frame with HDR metadata: [`VideoFrame`], [`VideoPlane`],
//!   [`PixelFormat`], [`MasteringDisplay`], [`ContentLightLevel`]; no example
//!   yet.
//!
//! # Modules
//!
//! The crate has no public modules: every item is exported at the root. By
//! area:
//!
//! - Stream description: [`CodecId`], [`CodecProfile`], [`CodecParameters`],
//!   [`AudioParameters`], [`VideoParameters`], [`ConfigurationRecord`].
//! - Coded and raw data: [`Packet`], [`Frame`], [`AudioFrame`],
//!   [`AudioSamples`], [`SampleFormat`], [`SampleLayout`], [`ChannelLayout`],
//!   [`VideoFrame`], [`VideoPlane`], [`VideoStorage`], [`PixelFormat`],
//!   [`ColourDescription`], [`MasteringDisplay`], [`ContentLightLevel`],
//!   [`ItuT35`].
//! - The codec traits: [`Decoder`], [`Encoder`], [`EncoderConfig`],
//!   [`CodecError`].
//! - Providers and selection: [`CodecProvider`], [`CodecDescriptor`],
//!   [`ProviderInfo`], [`Direction`], [`Registry`], [`Selector`],
//!   [`Preference`], [`parse_preferences`], [`Fallback`],
//!   [`ProfileRejection`], [`Availability`], [`Probe`], [`InventoryEntry`],
//!   [`render_inventory`].
//! - Gapless trim: [`TrimStage`], [`DecoderDelay`], [`DecoderTrim`].
//! - Errors: [`CodecError`], [`RegistryError`], [`PreferenceError`],
//!   [`ProfileError`], [`PaddingError`].
//!
//! # Feature flags
//!
//! - `std` (default): forwards `std` to `broadcast-core`; the crate is
//!   `no_std` + `alloc` either way.
//!
//! # Spec citations
//!
//! None: this crate defines an interface, not a wire format. The codecs it
//! names are identified by the codec-specific crates and containers that
//! carry them.
#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod audio;
mod availability;
mod codec;
mod delay;
mod descriptor;
mod direction;
mod encoder_config;
mod error;
mod fallback;
mod frame;
mod inventory;
mod packet;
mod padding_error;
mod preference;
mod preference_error;
mod profile;
mod profile_error;
mod provider;
mod provider_info;
mod registry;
mod registry_error;
mod rejection;
mod sample_format;
mod traits;
mod trim;
mod video;

pub use audio::{AudioFrame, AudioSamples, ChannelLayout, SampleLayout};
pub use availability::{Availability, Probe};
// A consumer builds `CodecParameters::new` with this type, so re-export it
// rather than make every adapter depend on `broadcast-core` for one name.
pub use codec::{AudioParameters, CodecId, CodecParameters, ConfigurationRecord, VideoParameters};
pub use delay::{DecoderDelay, DecoderTrim};
pub use descriptor::CodecDescriptor;
pub use direction::Direction;
pub use encoder_config::EncoderConfig;
pub use error::CodecError;
pub use fallback::Fallback;
pub use frame::Frame;
pub use inventory::{InventoryEntry, render_inventory};
pub use packet::Packet;
pub use padding_error::PaddingError;
pub use preference::{Preference, parse_preferences};
pub use preference_error::PreferenceError;
pub use profile::CodecProfile;
pub use profile_error::ProfileError;
pub use provider::CodecProvider;
pub use provider_info::ProviderInfo;
pub use registry::{Registry, Selector};
pub use registry_error::RegistryError;
pub use rejection::ProfileRejection;
pub use sample_format::SampleFormat;
pub use traits::{Decoder, Encoder};
pub use trim::TrimStage;
pub use video::{
    ColourDescription, ContentLightLevel, ItuT35, MasteringDisplay, PixelFormat, VideoFrame,
    VideoPlane, VideoStorage,
};

#[cfg(doc)]
/// Reference pages of this crate, the same files as `docs/` in the repository.
pub mod pages {
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/CONTRACT.md")]
    pub mod contract {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/GAPLESS-TRIM.md")]
    pub mod gapless_trim {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/REGISTRY.md")]
    pub mod registry {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/VOCABULARY.md")]
    pub mod vocabulary {}
}
