//! DASH-IF CPIX 2.3 document reader, writer and content-key decryptor.
//!
//! # Reference pages
//!
//! - [`pages::coverage`]: CPIX 2.3 coverage
//! - [`pages::decryption`]: content-key decryption and the key-to-KID binding
//! - [`pages::reader_writer`]: reader and writer behaviour
//! - [`pages::testing`]: how the crate is tested
//!
//! # Specification
//!
//! - `private/specs-verified/dash/cpix/cpix-2.3-dashif.md` — DASH-IF
//!   Implementation Guidelines: CPIX v2.3, §5.2 (hierarchical data model),
//!   §5.2.13.1 (unusable usage rules), §6 (key management), §9.4 (algorithm
//!   defaults).
//! - `private/specs-verified/dash/cpix/cpix-2.3-key-data-structure.md` and
//!   `private/specs-verified/dash/cpix/xsd/*.xsd` — the `Data`/`Secret`
//!   nesting and the schema's types.
//!
//! The reader accepts UTF-8 with or without a BOM and UTF-16LE/BE with a BOM.
//! All input counts are bounded by the caller's [`Limits`]. XML signatures are
//! recorded in [`model::SignatureInfo`] but never verified, and the writer
//! never emits `ds:Signature`: a round-trip drops every signature.
//!
//! # Key-to-KID binding
//!
//! A `pskc:ValueMAC` covers `CipherValue` only, not the KID it is filed under,
//! so two keys can be swapped between KIDs without invalidating either MAC.
//! This crate does not verify XML signatures (#4972), so a key's binding to
//! its KID is only as trustworthy as the transport or storage the caller
//! attests to, for every document. [`crypto::decrypt_content_key`] requires a
//! [`TrustedTransport`] value unconditionally and refuses a clear
//! `pskc:PlainValue` key in a document that also carries `DeliveryData`.
//!
//! # Example
//!
//! ```
//! use broadcast_cpix::{Limits, Profile, parse_str};
//!
//! let limits = Limits::for_profile(Profile::Embedded).with_max_keys(64);
//! let doc = parse_str("<CPIX xmlns=\"urn:dashif:org:cpix\"/>", &limits)?;
//! assert_eq!(doc.content_keys().len(), 0);
//! # Ok::<(), broadcast_cpix::Error>(())
//! ```
//!
//! # Examples
//!
//! - `examples/read_keys.rs`: read a CPIX document (a path argument, or a
//!   built-in one) under explicit limits and list its content keys.
//! - `examples/build_request.rs`: build a key-server request from typed values
//!   and write it.
//!
//! The crate has no cargo features; it is `std` only. MSRV 1.95.0.
//!
//! # Fixtures and oracle
//!
//! Tests read the DASH-IF published CPIX test vectors via `test-fixtures`
//! (`private("cpix/test-vectors/…")`). Expected decrypted key values and
//! DRM system ids come from that set's `Readme.md` and `PROVENANCE.md`, not
//! from this crate's own writer. External-tool tests obtain the document key
//! with `openssl pkcs12` and `openssl pkeyutl -decrypt`, and run whenever the
//! binary is on `PATH` (`REQUIRE_OPENSSL=1` makes absence a hard failure).
//! Secret key bytes are zeroized on drop as a best-effort measure; callers
//! that copy bytes borrowed from [`model::KeyBytes::as_bytes`] must clear
//! their own copies.

#![doc(html_root_url = "https://docs.rs/broadcast-cpix/0.1.1")]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
mod readme_doctests {}

pub mod crypto;
pub mod error;
pub mod limits;
pub mod model;
pub mod parse;
mod write;

pub use broadcast_core::Profile;
pub use crypto::{DeliveryKeys, TrustedTransport};
pub use error::Error;
pub use limits::Limits;
pub use model::{
    AlgorithmParameters, AudioFilter, BitrateFilter, ContentKey, ContentKeyBytes, ContentKeyPeriod,
    CpixDocument, DateTime, DecryptedKey, DeliveryData, DrmSystem, EncryptedValue, Extensions,
    KeyBytes, KeyData, KeyId, KeyPeriodFilter, LabelFilter, MacKeySource, MacMethod, PinPolicy,
    Playlist, Policy, SecretValue, SignatureInfo, UnknownFilter, UnknownFilterAttr,
    UpdateHistoryItem, UsageRule, VideoFilter, X509Certificate,
};
pub use parse::{parse, parse_str};

#[cfg(doc)]
/// Reference pages of this crate, the same files as `docs/` in the repository.
pub mod pages {
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/COVERAGE.md")]
    pub mod coverage {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/DECRYPTION.md")]
    pub mod decryption {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/READER-WRITER.md")]
    pub mod reader_writer {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/TESTING.md")]
    pub mod testing {}
}
