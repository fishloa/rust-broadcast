//! Payload plug-ins: one sample of an opaque data track, rendered as values.
//!
//! A [`CodecConfig::Data`](crate::ir::CodecConfig::Data) track carries coded
//! bytes this crate deliberately never interprets (camera telemetry, KLV
//! metadata, a broadcaster's private stream). A [`PayloadDecoder`] is the
//! plug-in that does interpret one: it claims the tracks it understands and
//! turns one sample into named [`PayloadValue`]s, so a diagnostic tool can
//! print readable values without the muxing hub taking a dependency on every
//! metadata standard it might carry.
//!
//! The registry is caller-owned ([`PayloadRegistry`]): there is no global or
//! static plug-in table, so which decoders exist is decided by the binary's
//! cargo features and nothing is linked that the caller did not ask for. This
//! crate holds no plug-in of its own; one lives where the standard it decodes
//! does (e.g. `media-doctor`'s MISB ST 0601 plug-in).
//!
//! `no_std` + `alloc`.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use bytes::Bytes;

use crate::error::Result;
use crate::ir::{Sample, TrackSpec};

/// One decoded value of a data-track sample.
///
/// `#[non_exhaustive]`: a future plug-in's value shape is additive.
#[derive(Debug, Clone, PartialEq, PartialOrd)]
#[non_exhaustive]
pub enum PayloadScalar {
    /// UTF-8 text.
    Text(String),
    /// A signed integer.
    Integer(i64),
    /// An unsigned integer.
    Unsigned(u64),
    /// A real number.
    Float(f64),
    /// Raw bytes a plug-in does not interpret further.
    Bytes(Bytes),
    /// An instant, in microseconds since the POSIX epoch.
    Timestamp(u64),
    /// A boolean flag.
    Boolean(bool),
}

/// One named value a [`PayloadDecoder`] read out of a sample.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct PayloadValue {
    /// The value's name within the payload, e.g. an ST 0601 `tag_5`.
    pub key: String,
    /// The decoded value.
    pub value: PayloadScalar,
}

impl PayloadValue {
    /// A named value.
    pub fn new(key: impl Into<String>, value: PayloadScalar) -> Self {
        Self {
            key: key.into(),
            value,
        }
    }
}

/// A plug-in that renders one sample of a data track as structured values.
pub trait PayloadDecoder: Send + Sync {
    /// The plug-in's stable name, as a caller selects it (e.g. on a CLI).
    fn name(&self) -> &'static str;

    /// Whether this plug-in understands `sample` on the track `spec` describes.
    ///
    /// A claim is about the *content* as well as the track: two data tracks in
    /// one file may carry different payloads under the same container identity.
    fn claims(&self, spec: &TrackSpec, sample: &Sample) -> bool;

    /// Decode one sample this plug-in claims.
    ///
    /// # Errors
    ///
    /// A malformed payload is reported here, never as a panic and never by
    /// silently dropping the sample — the caller decides what a bad sample
    /// means.
    fn decode(&self, sample: &Sample) -> Result<Vec<PayloadValue>>;
}

/// A caller-owned set of payload plug-ins.
///
/// [`decode`](Self::decode) runs the first decoder whose
/// [`claims`](PayloadDecoder::claims) accepts the sample, so registration
/// order is claim precedence.
#[derive(Default)]
pub struct PayloadRegistry {
    decoders: Vec<Box<dyn PayloadDecoder>>,
}

impl PayloadRegistry {
    /// A registry with no plug-ins.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a plug-in after every one already registered.
    pub fn register(&mut self, decoder: Box<dyn PayloadDecoder>) {
        self.decoders.push(decoder);
    }

    /// Whether no plug-in is registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.decoders.is_empty()
    }

    /// Decode `sample` with the first registered plug-in that claims it.
    ///
    /// Returns `None` when no plug-in claims the sample, else the claiming
    /// plug-in's name and its result.
    pub fn decode(
        &self,
        spec: &TrackSpec,
        sample: &Sample,
    ) -> Option<Result<(&'static str, Vec<PayloadValue>)>> {
        let decoder = self.decoders.iter().find(|d| d.claims(spec, sample))?;
        Some(
            decoder
                .decode(sample)
                .map(|values| (decoder.name(), values)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{CodecConfig, DataIdentity};
    use bytes::Bytes;

    struct NeverClaims;

    impl PayloadDecoder for NeverClaims {
        fn name(&self) -> &'static str {
            "never"
        }

        fn claims(&self, _spec: &TrackSpec, _sample: &Sample) -> bool {
            false
        }

        fn decode(&self, _sample: &Sample) -> Result<Vec<PayloadValue>> {
            Ok(Vec::new())
        }
    }

    struct AlwaysClaims;

    impl PayloadDecoder for AlwaysClaims {
        fn name(&self) -> &'static str {
            "always"
        }

        fn claims(&self, _spec: &TrackSpec, _sample: &Sample) -> bool {
            true
        }

        fn decode(&self, _sample: &Sample) -> Result<Vec<PayloadValue>> {
            Ok(vec![PayloadValue::new("k", PayloadScalar::Unsigned(1))])
        }
    }

    fn timescale() -> broadcast_core::timescale::Timescale {
        broadcast_core::timescale::Timescale::try_new(90_000).expect("90 kHz")
    }

    fn data_track() -> TrackSpec {
        TrackSpec::new(
            broadcast_core::ids::TrackId::new(1),
            timescale(),
            CodecConfig::Data {
                identity: DataIdentity::Mp4 {
                    handler: *b"meta",
                    sample_entry: Bytes::new(),
                },
            },
        )
    }

    /// A registry with no claiming decoder returns `None`, and registration
    /// order is claim precedence.
    #[test]
    fn no_claiming_decoder_is_none() {
        let sample = Sample::timed(vec![0u8], 0, 0, None);
        let spec = data_track();
        let mut registry = PayloadRegistry::new();
        assert!(registry.is_empty());
        registry.register(Box::new(NeverClaims));
        assert_eq!(registry.decode(&spec, &sample), None);
        registry.register(Box::new(AlwaysClaims));
        let (name, values) = registry
            .decode(&spec, &sample)
            .expect("the second decoder claims")
            .expect("decode succeeds");
        assert_eq!(name, "always");
        assert_eq!(values.len(), 1);
        assert!(!registry.is_empty());
    }

    /// The registry stays `Send + Sync`, so a caller can hold it in a worker
    /// thread or a shared service.
    #[test]
    fn registry_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<PayloadRegistry>();
    }
}
