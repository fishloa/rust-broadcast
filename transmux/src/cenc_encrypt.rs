//! CENC/CBCS sample encryption — [`CencEncryptStage`] (issue #564).
//!
//! Applies AES-128 sample protection (`cenc` CTR / `cbcs` CBC-pattern,
//! Common Encryption (de facto)) to a stream of [`MuxInput`] one sample at a time — the
//! inverse of [`crate::cenc_decrypt::CencDecryptStage`]. A `Track` announcement
//! passes through with [`crate::TrackProtection`] set; every `Sample` is
//! ciphered and carries its own [`crate::ir::SampleProtection`]. The cipher
//! core is shared with the decrypt stage.
//!
//! # IV uniqueness is per *key*, for all time
//!
//! AES-CTR (`cenc`) requires every sample ciphered under one content key to
//! use a distinct IV — not just within one [`CencEncryptStage::feed`] call, but
//! across *every* call ever made with that key (Common Encryption, de facto). A
//! [`CencEncryptStage`] is therefore a **stateful** value bound to one content
//! key ([`CencEncryptStage::new`]): [`IvGen::Counter`]'s running index lives on
//! the encryptor instance, starting at the caller's `base`, so calling `encrypt`
//! twice on the *same* instance continues the counter instead of restarting
//! it. Parallel renditions or restarts under one key need disjoint bases; the
//! library supplies no random or zero default. See [`CencEncryptStage`]'s own
//! docs for the caller obligation this does and does not enforce.
//!
//! # Subsample map
//!
//! For an AVC/HEVC/VVC (NAL-carried) track under [`SubsamplePolicy::Video`],
//! each length-prefixed NAL unit in a sample ([`broadcast_bitstream::annexb::iter_length_prefixed_nals`])
//! contributes one [`isobmff::cenc::SubSampleEntry`]: the 4-byte length prefix
//! plus the codec's NAL header (1 byte AVC, 2 bytes HEVC/VVC — ITU-T H.264
//! §7.3.1 / H.265 §7.3.1.2 / H.266 §7.3.1.2) is left clear, and the rest of
//! the NAL (its payload) is protected, except that under `cenc`, `cens` and `cbcs`
//! the slice header is left clear too (below). Under `cenc`,
//! `cens` and `cbcs`, AVC, HEVC and VVC non-VCL NAL units (SEI, parameter sets,
//! delimiters) are left wholly clear instead, their bytes joining the clear run
//! of the next protected range: verified against Bento4 `mp4encrypt` 1.6.0.0,
//! GPAC `gpac cecrypt` 26.07 and MPEG's HEVC conformance files (FFmpeg 8.1.2
//! protects them; for `cbc1` the tools differ, so `cbc1` protects them), in
//! `private/specs-verified/de-facto/isobmff/cenc.md` section 3.
//!
//! For a VP9 track under `cenc` or `cbcs` and [`SubsamplePolicy::Video`],
//! every frame's uncompressed header is clear and the encrypted bytes of each
//! frame are block-aligned by growing its preceding clear bytes (`cenc` uses
//! [`KEY_LEN`]); a superframe index is clear. `cens` and `cbc1` are refused
//! under `Video`. VP9 support is de facto (VP9 spec v0.6, pinned by libvpx
//! test vectors): the WebM/ISOBMFF binding names only `cenc`, and `cbcs`
//! follows the same clear-header rule by owner decision. Bounds come from the
//! caller through [`EncryptConfig::with_vp9_limits`].
//!
//! For an AV1 track under `cenc` or `cbcs` and [`SubsamplePolicy::Video`], the
//! map leaves every OBU header and size field, temporal delimiter, sequence
//! header, frame header, tile-size field, metadata and padding OBU clear, and
//! protects only tile data as required by the AV1 Codec ISO Media File Format
//! Binding 1.3.0 §4.1 (`private/specs/aom_av1_isobmff_binding.html`). A sample
//! whose tile data cannot be located keeps the whole sample protected and is
//! counted for [`CencEncryptStage::take_damage`]. `cens` and `cbc1` have no AV1
//! map in the binding and are refused under `Video`. The bounds of the AV1
//! OBU and tile walk are the caller's: [`EncryptConfig::with_av1_limits`] must
//! be set before the track is announced, or the announcement is refused.
//!
//! The slice header of an AVC slice is found with
//! [`broadcast_bitstream::slice_header::AvcParamSets::slice_header_len`] from the
//! parameter sets of the track's `avcC` and of the sample itself. A slice whose
//! header cannot be located (a parameter set the stage has not seen, a slice
//! header outside the syntax the reader implements, a malformed one) keeps the
//! map of the NAL header only and is counted for [`CencEncryptStage::take_damage`];
//! the sample is never refused for it. Any other track, or
//! [`SubsamplePolicy::WholeSample`], protects the whole sample in one range
//! (an empty subsample map — Common Encryption (de facto), "no subsample structure").
//!
//! # Spec citations
//!
//! - **Sample encryption / subsamples**: Common Encryption (de facto)
//! - **AES-CTR (`cenc`) / AES-CBC pattern (`cbcs`)**: Common Encryption (de facto) —
//!   see the crate-internal `cenc_crypto` module for the cipher-core citations.
//! - **`tenc`**: Common Encryption (de facto)
//!
//! This module is gated on the `cenc` feature.
//!
//! # Example
//!
//! ```rust
//! use broadcast_core::cenc::CencScheme;
//! use transmux::{CencEncryptStage, EncryptConfig, IvGen, SubsamplePolicy};
//!
//! // The caller supplies `base` from its CSPRNG or a partitioned counter.
//! fn pack(base: u64) -> Result<(), transmux::Error> {
//!     let cfg = EncryptConfig::new(
//!         CencScheme::Cenc,
//!         [0x11; 16],
//!         SubsamplePolicy::Video,
//!         IvGen::Counter { base },
//!     );
//!     let stage = CencEncryptStage::new([0x22; 16], cfg)?;
//!     let _ = stage;
//!     Ok(())
//! }
//! # let _ = pack as fn(u64) -> Result<(), transmux::Error>;
//! ```
//!
//! Two stages under one key must use disjoint IV spaces: distinct bases from
//! the caller's CSPRNG, or a persisted `next_counter` put in `IvGen::Counter`'s
//! `base` for the next stage.

use core::fmt;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::sync::Arc;
use alloc::vec::Vec;

use broadcast_core::stage::{Instant, Stage};

use crate::cenc_crypto::{self, CbcsOp};
use crate::error::{Error, Result};
use crate::ir::{SampleProtection, TrackProtection};
use crate::mux_stage::MuxInput;
use crate::pipeline::CodecConfig;
use broadcast_bitstream::annexb::{NAL_LENGTH_SIZE, iter_length_prefixed_nals};
use broadcast_bitstream::av1::{Av1Limits, FrameTracker, tile_data_ranges, walk_low_overhead};
use broadcast_bitstream::findings::Findings;
use broadcast_bitstream::hevc_slice_header::HevcParamSets;
use broadcast_bitstream::nal::{NalCodec, is_vcl_nal};
use broadcast_bitstream::slice_header::AvcParamSets;
use broadcast_bitstream::vp9::{SuperframeIndex, Vp9FrameHeader, Vp9Limits, Vp9StreamState};
use broadcast_bitstream::vvc::VvcParamSets;
use broadcast_core::cenc::CencScheme;
use broadcast_core::damage::{Damage, DamageKind, DamageLocation, Severity};
use broadcast_core::ids::TrackId;
#[cfg(test)]
use broadcast_core::traits::Serialize;
use bytes::Bytes;
use isobmff::cenc::{KEY_LEN, SampleEncryptionEntry, SubSampleEntry, TrackEncryptionBox};

/// Length of a constant `cbcs` IV: one AES block.
const CONSTANT_IV_LEN: usize = 16;

/// Per-sample IV size (bytes) for [`IvGen::Counter`] (every counter IV is an
/// 8-byte big-endian value) and the fallback for an empty [`IvGen::Explicit`]
/// list — the common CMAF `cenc` convention (Common Encryption (de facto) permits 8
/// or 16). [`IvGen::Constant`] derives `16` per sample when
/// [`ConstantIvSenc::Emit`] (the default), or `0` when
/// [`ConstantIvSenc::Omit`] — see [`tenc_iv_fields`].
const PER_SAMPLE_IV_SIZE: u8 = 8;

/// Default `cbcs` pattern (`crypt_byte_block`:`skip_byte_block`) — 1 crypt
/// block then 9 skip blocks, the common CMAF/DASH-IF `cbcs` convention
/// (`private/specs-verified/de-facto/isobmff/cenc.md`).
const DEFAULT_CBCS_PATTERN: (u8, u8) = (1, 9);

/// Maximum value of a `cbcs` pattern component (`crypt_byte_block` /
/// `skip_byte_block`). `tenc` packs both into a single byte, one nibble each
/// (Common Encryption (de facto): `(default_crypt_byte_block << 4) |
/// default_skip_byte_block`), so any component above 15 would silently
/// truncate to its low 4 bits on the wire rather than error.
const CBCS_PATTERN_MAX: u8 = 0x0F;

/// Valid per-sample IV lengths for a `senc` entry — Common Encryption (de facto)
/// permit exactly 8 or 16 bytes; any other length (including empty) desyncs
/// the AES-CTR/CBC IV derivation from `tenc.default_per_sample_iv_size` and
/// `saiz`'s per-sample aux info size.
const VALID_EXPLICIT_IV_LENS: [usize; 2] = [8, 16];

/// AES block size (16 bytes) as a `u128`, for the AES-CTR counter-range
/// arithmetic ([`assert_ctr_ranges_disjoint`]).
const BLOCK_LEN_U128: u128 = 16;

/// How to derive each sample's initialization vector.
///
/// # IV uniqueness is per *key*, not per track — and not per call
///
/// Common Encryption (de facto) requires each sample's IV to be unique for the
/// **content key** it is used with. One [`CencEncryptStage`] carries one key
/// and its configuration applies to *every* track of the the input stream, so "unique within this track"
/// is **not** sufficient: under `cenc` (AES-CTR) two samples sharing a key and
/// a counter block produce ciphertexts whose XOR is the XOR of their
/// plaintexts — a two-time pad that discloses both without the key. Every
/// variant below is therefore indexed/counted across the **whole input** of
/// one [`CencEncryptStage::feed`] call — and, for [`IvGen::Counter`], across every
/// call ever made on the same [`CencEncryptStage`] instance (see that type's
/// docs): uniqueness does not reset just because a second call started.
/// [`CencEncryptStage::feed`] additionally rejects any duplicate per-sample IV
/// it is about to use, *before* ciphering a single byte.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum IvGen {
    /// Per-sample IV = big-endian `next_counter + sample_index`, where
    /// `sample_index` runs **continuously across every track** of the
    /// the input stream in (track, sample) order — it does *not* restart per track
    /// (see this enum's docs: that would reuse one AES-CTR keystream between,
    /// say, video sample *i* and audio sample *i*) — and `next_counter` starts
    /// at the caller's `base` and advances after every successful call.
    /// There is no default: two stages under one key must be given disjoint
    /// ranges by the caller (from a CSPRNG or a persisted, partitioned
    /// counter), since a shared counter block cancels the keystream under XOR.
    /// An 8-byte `cenc` IV leaves the upper half of a random 64-bit `base` in
    /// the IV's leading bytes, so a CSPRNG value keeps distinct renditions
    /// disjoint without a 16-byte IV.
    ///
    /// The IV width is **scheme-dependent** (audit r05-W4): 8 bytes under
    /// [`CencScheme::Cenc`], the common CMAF convention the cipher core
    /// zero-pads to a 16-byte counter block (Common Encryption (de facto) permits 8
    /// or 16); 16 bytes under [`CencScheme::Cbcs`] — the 64-bit counter in the
    /// low half of a 16-byte big-endian block — because an 8-byte `cbcs`
    /// per-sample IV is the shape Bento4's `mp4decrypt` silently no-ops (see
    /// [`IvGen::Constant`]).
    Counter {
        /// The first counter block. Pass a CSPRNG value or a disjoint,
        /// persisted range: never a shared constant across stages under one key.
        base: u64,
    },
    /// Caller-supplied per-sample IVs, one per sample of the **whole
    /// input**: exactly one entry per fed sample, consumed in (track, sample) order (track 0's samples first,
    /// then track 1's, …). A list sized to a single track's sample count is
    /// rejected — see this enum's docs for why per-track IV lists are unsafe.
    ///
    /// Each IV must be exactly 8 or 16 bytes (Common Encryption (de facto) — no
    /// other length is valid on the wire, and an empty or otherwise-sized IV
    /// would desync the AES-CTR/CBC derivation), every IV in the list must
    /// have the same length (`tenc.default_per_sample_iv_size` is one value
    /// for the whole track), and no two entries may be equal.
    Explicit(Vec<Vec<u8>>),
    /// A single 16-byte IV shared by every sample of the track, recorded as
    /// `tenc.default_constant_IV` with `default_per_sample_iv_size == 0`
    /// (Common Encryption, de facto) rather than a per-sample `senc` entry.
    ///
    /// **`cbcs`-only** — [`CencEncryptStage::feed`] rejects this variant under
    /// [`CencScheme::Cenc`]. A constant IV is fundamentally incompatible with
    /// AES-CTR: the counter block is derived from the IV alone, so every
    /// sample of the track would be encrypted with the *same* keystream, and
    /// the XOR of any two ciphertexts would disclose the XOR of their
    /// plaintexts (a two-time pad) without the key. `cbcs` is not affected the
    /// same way — its AES-CBC chain is seeded from the IV but every block's
    /// input then depends on the preceding ciphertext, so identical plaintext
    /// blocks in different samples do not yield a recoverable keystream.
    ///
    /// The standard `cbcs` convention — real `cbcs` deployments overwhelmingly
    /// use a constant IV (confirmed against Bento4's `mp4encrypt`, which always
    /// emits one for `cbcs` regardless of the `--key` IV given it), and
    /// Bento4's `mp4decrypt` requires it (or a genuine 16-byte per-sample IV)
    /// to actually decrypt `cbcs` — an 8-byte per-sample IV silently no-ops.
    Constant([u8; KEY_LEN]),
}

pub use super::ir::ConstantIvSenc;

/// How the protected byte ranges (subsample map) of each sample are chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SubsamplePolicy {
    /// NAL-aware: for AVC/HEVC/VVC tracks, clear the length-prefix + NAL
    /// header of every NAL unit and protect the remainder, except that
    /// under `cenc`, `cens` and `cbcs` an AVC or HEVC slice header and every
    /// non-VCL NAL unit are left clear too (see the module docs); `cbc1` and
    /// VVC keep the NAL header only. An AV1 track under `cenc` or `cbcs`
    /// protects only tile data, needs [`EncryptConfig::with_av1_limits`], and
    /// protects the whole sample with a Degraded report when its tile data
    /// cannot be located. Any other track falls back to whole-sample protection.
    Video,
    /// Protect every sample in full (no subsample structure).
    WholeSample,
}

/// Configuration for [`CencEncryptStage::feed`].
///
/// Does **not** carry the content key: the key lives on the [`CencEncryptStage`]
/// instance itself ([`CencEncryptStage::new`]), since one encryptor is bound to
/// one key for its whole lifetime (see that type's docs) — a per-call `key`
/// field here would let a caller silently pair one running [`IvGen::Counter`]
/// with a *different* key from call to call, which is exactly backwards.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct EncryptConfig {
    /// The protection scheme to apply: `cenc` (AES-CTR), `cens` (AES-CTR
    /// pattern), `cbc1` (AES-CBC) or `cbcs` (AES-CBC pattern).
    pub scheme: CencScheme,
    /// The 16-byte Key ID recorded in `tenc.default_KID`.
    pub kid: [u8; KEY_LEN],
    /// How each sample's IV is derived. Supplied by the caller; there is no
    /// default IV source.
    pub iv: IvGen,
    /// `cbcs` and `cens` pattern (`crypt_byte_block`, `skip_byte_block`);
    /// defaults to `1:9` when `None`. Ignored for `cenc` and `cbc1`. Bento4 and
    /// GPAC write a skip of 0 for audio tracks, and GPAC reads an audio track
    /// as fully protected whatever its pattern says, so pass `(1, 0)` when an
    /// audio track must read the same everywhere.
    pub pattern: Option<(u8, u8)>,
    /// How the subsample map is chosen.
    pub subsample: SubsamplePolicy,
    /// Caller-supplied bounds for the AV1 tile-data walk used to build a
    /// subsample map under [`SubsamplePolicy::Video`]. Required for AV1; there
    /// is no library-chosen preset.
    pub av1_limits: Option<Av1Limits>,
    /// Caller-supplied bounds for the VP9 frame walk used to build a subsample
    /// map under [`SubsamplePolicy::Video`]. Required for VP9; there is no
    /// library-chosen preset.
    pub vp9_limits: Option<Vp9Limits>,
    /// Whether to emit a `senc` box for `cbcs` + [`IvGen::Constant`] tracks
    /// (default: [`ConstantIvSenc::Emit`] — emits a `senc` with the constant
    /// IV replicated in each sample entry for maximum decryptor interop).
    /// See [`ConstantIvSenc`] for the rationale and the opt-out shape.
    pub constant_iv_senc: ConstantIvSenc,
}

impl EncryptConfig {
    /// Build a protection configuration from its required scheme, Key ID,
    /// subsample policy and IV source. `pattern` defaults to `None` (the
    /// standard 1:9 `cbcs` pattern), and `constant_iv_senc` to
    /// [`ConstantIvSenc::Emit`]. The caller chooses the IV base or explicit IV
    /// list: no per-key IV policy is hidden behind a library default.
    #[must_use]
    pub fn new(
        scheme: CencScheme,
        kid: [u8; KEY_LEN],
        subsample: SubsamplePolicy,
        iv: IvGen,
    ) -> Self {
        Self {
            scheme,
            kid,
            iv,
            pattern: None,
            subsample,
            av1_limits: None,
            vp9_limits: None,
            constant_iv_senc: ConstantIvSenc::default(),
        }
    }

    /// Set the protection scheme.
    #[must_use]
    pub fn with_scheme(mut self, scheme: CencScheme) -> Self {
        self.scheme = scheme;
        self
    }

    /// Set the 16-byte Key ID.
    #[must_use]
    pub fn with_kid(mut self, kid: [u8; KEY_LEN]) -> Self {
        self.kid = kid;
        self
    }

    /// Set the `cbcs` pattern.
    #[must_use]
    pub fn with_pattern(mut self, pattern: (u8, u8)) -> Self {
        self.pattern = Some(pattern);
        self
    }

    /// Set how the subsample map is chosen.
    #[must_use]
    pub fn with_subsample(mut self, subsample: SubsamplePolicy) -> Self {
        self.subsample = subsample;
        self
    }

    /// Set the bounds for the AV1 tile-data walk. Required before an AV1
    /// track can use [`SubsamplePolicy::Video`] under `cenc` or `cbcs`; the
    /// library chooses no limit. A sample whose walk fails keeps the whole
    /// sample protected and is reported through
    /// [`CencEncryptStage::take_damage`] as [`Severity::Degraded`]. Under
    /// `cbcs`, AV1 also requires one of the binding's 1:9, 5:5 or 10:0
    /// patterns (§4).
    #[must_use]
    pub fn with_av1_limits(mut self, limits: Av1Limits) -> Self {
        self.av1_limits = Some(limits);
        self
    }

    /// Set the bounds for the VP9 frame walk. Required before a VP9 track
    /// can use [`SubsamplePolicy::Video`] under `cenc` or `cbcs`; the library
    /// chooses no limit. `cens` and `cbc1` are refused for VP9 under `Video`,
    /// following the AV1 rule: the VP9 WebM/ISOBMFF binding names only `cenc`,
    /// and `cbcs` follows the same clear-header rule by owner decision.
    #[must_use]
    pub fn with_vp9_limits(mut self, limits: Vp9Limits) -> Self {
        self.vp9_limits = Some(limits);
        self
    }

    /// Set whether to emit a `senc` box for constant-IV `cbcs` tracks.
    #[must_use]
    pub fn with_constant_iv_senc(mut self, constant_iv_senc: ConstantIvSenc) -> Self {
        self.constant_iv_senc = constant_iv_senc;
        self
    }
}

/// Applies CENC/CBCS protection to a stream of [`MuxInput`], one sample at a
/// time.
///
/// A `Track` announcement passes through with its [`TrackProtection`] set;
/// each `Sample` is ciphered and gets its own [`SampleProtection`]. The
/// stage is bound to one content key for its life: AES-CTR IV uniqueness is a
/// property of the key, not of any one call (see [`IvGen`]), so reuse one
/// stage across every stream segment that shares the key. To resume after a
/// restart, build a new stage with the persisted [`next_counter`](Self::next_counter)
/// as [`IvGen::Counter`]'s `base` and keep that range disjoint from every other
/// stage under the key.
///
/// Overlap detection is O(1) under [`IvGen::Counter`] (one high-water mark);
/// under [`IvGen::Explicit`] it holds one range per listed IV, so the caller's
/// list bounds it and a sample past the list is refused.
pub struct CencEncryptStage {
    key: [u8; KEY_LEN],
    cfg: EncryptConfig,
    tenc: TrackEncryptionBox,
    next_counter: u64,
    explicit_pos: usize,
    ranges: BTreeMap<u128, u128>,
    counter_end: u128,
    tracks: BTreeMap<TrackId, Option<TrackNal>>,
    av1: BTreeMap<TrackId, Av1Track>,
    vp9: BTreeMap<TrackId, Vp9StreamState>,
    ready: VecDeque<MuxInput>,
    unlocated_slice_headers: u64,
    av1_unlocated_tiles: u64,
    vp9_unlocated_headers: u64,
    damage: Option<Damage>,
    av1_damage: Option<Damage>,
    vp9_damage: Option<Damage>,
    wide_saiz_samples: u64,
    wide_saiz_damage: Option<Damage>,
}

struct Av1Track {
    tracker: FrameTracker,
    limits: Av1Limits,
}

/// The NAL layout of a track and the parameter sets its slice headers need.
#[derive(Debug)]
struct TrackNal {
    codec: NalCodec,
    avc: Option<AvcParamSets>,
    scratch: Vec<u8>,
    hevc: Option<HevcParamSets>,
    vvc: Option<Box<VvcParamSets>>,
}

impl TrackNal {
    fn for_config(config: &CodecConfig) -> Option<Self> {
        let codec = nal_codec_for(config)?;
        let avc = match config {
            CodecConfig::Avc { config, .. } => {
                let mut sets = AvcParamSets::new();
                for nal in config
                    .config
                    .sps
                    .iter()
                    .map(|n| n.get())
                    .chain(config.config.pps.iter().map(|n| n.get()))
                {
                    sets.observe_nal(nal);
                }
                Some(sets)
            }
            _ => None,
        };
        let hevc = match config {
            CodecConfig::Hevc { config, .. } => {
                let mut sets = HevcParamSets::new();
                for nal in config
                    .config
                    .arrays
                    .iter()
                    .flat_map(|array| array.nalus.iter())
                {
                    sets.observe_nal(nal.get());
                }
                Some(sets)
            }
            _ => None,
        };
        let vvc = match config {
            CodecConfig::Vvc { config, .. } => {
                let mut sets = VvcParamSets::new();
                for nal in config
                    .config
                    .arrays
                    .iter()
                    .flat_map(|array| array.nalus.iter())
                {
                    sets.observe_nal(nal);
                }
                Some(Box::new(sets))
            }
            _ => None,
        };
        Some(Self {
            codec,
            avc,
            hevc,
            vvc,
            scratch: Vec::new(),
        })
    }

    fn observe(&mut self, nal: &[u8]) {
        if let Some(sets) = &mut self.avc {
            sets.observe_nal(nal);
        }
        if let Some(sets) = &mut self.hevc {
            sets.observe_nal(nal);
        }
        if let Some(sets) = &mut self.vvc {
            sets.observe_nal(nal);
        }
    }

    fn slice_header_len(&mut self, nal: &[u8]) -> Option<usize> {
        let mut window = HEADER_PROBE_BYTES;
        loop {
            let found = if let Some(sets) = &mut self.vvc {
                sets.slice_header_len(nal, window)
                    .map(|len| len.nal_bytes())
            } else {
                match (&self.avc, &self.hevc) {
                    (Some(sets), _) => sets
                        .slice_header_len(nal, window, &mut self.scratch)
                        .map(|len| len.nal_bytes()),
                    (None, Some(sets)) => sets
                        .slice_header_len(nal, window, &mut self.scratch)
                        .map(|len| len.nal_bytes()),
                    (None, None) => return None,
                }
            };
            match found {
                Ok(end) => return Some(end),
                Err(broadcast_bitstream::Error::BufferTooShort(_)) if window < nal.len() => {
                    window = window.saturating_mul(HEADER_PROBE_GROWTH);
                }
                Err(_) => return None,
            }
        }
    }
}

fn av1_tracker(config: &isobmff::av1::Av1ConfigurationBox, limits: &Av1Limits) -> FrameTracker {
    let mut findings = Findings::new();
    let obus = walk_low_overhead(&config.config_obus, limits, &mut findings);
    let mut tracker = FrameTracker::new();
    for obu in &obus {
        tracker.push(obu, limits, &mut findings);
    }
    tracker
}

/// Manual `Debug`: redacts the bound content key (a derived `Debug` would
/// print it verbatim).
impl fmt::Debug for CencEncryptStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CencEncryptStage")
            .field("key", &"<redacted>")
            .field("scheme", &self.cfg.scheme)
            .field("next_counter", &self.next_counter)
            .finish()
    }
}

/// Wipe the bound content key on drop (issue #1142).
impl Drop for CencEncryptStage {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.key.zeroize();
    }
}

impl CencEncryptStage {
    /// A stage bound to `key`, applying `cfg` to every track. Under
    /// [`IvGen::Counter`] the running index starts at the caller's `base`;
    /// two stages under one key must be given disjoint IV spaces (distinct
    /// bases, or a persisted `next_counter` placed in `base`).
    ///
    /// # Errors
    ///
    /// A configuration this crate cannot apply: an unknown scheme, a `cbcs`
    /// pattern outside `0..=15` (or `crypt_byte_block == 0` with a nonzero
    /// skip), a constant IV under `cenc`, or an [`IvGen::Explicit`] list with
    /// a non-8/16-byte IV, mixed IV lengths, or a duplicate IV.
    pub fn new(key: [u8; KEY_LEN], cfg: EncryptConfig) -> Result<Self> {
        let next_counter = match cfg.iv {
            IvGen::Counter { base } => base,
            IvGen::Explicit(_) | IvGen::Constant(_) => 0,
        };
        let (pattern, scheme) = validate_config(&cfg)?;
        let (per_sample_iv_size, default_constant_iv) =
            tenc_iv_fields(cfg.scheme, &cfg.iv, cfg.constant_iv_senc)?;
        let tenc = TrackEncryptionBox {
            wire: Default::default(),
            version: u8::from(matches!(scheme, CencScheme::Cbcs | CencScheme::Cens)),
            default_crypt_byte_block: pattern.0,
            default_skip_byte_block: pattern.1,
            default_is_protected: 1,
            default_per_sample_iv_size: per_sample_iv_size,
            default_kid: cfg.kid,
            default_constant_iv,
        };
        Ok(Self {
            key,
            cfg,
            tenc,
            next_counter,
            explicit_pos: 0,
            ranges: BTreeMap::new(),
            counter_end: 0,
            tracks: BTreeMap::new(),
            av1: BTreeMap::new(),
            vp9: BTreeMap::new(),
            ready: VecDeque::new(),
            unlocated_slice_headers: 0,
            av1_unlocated_tiles: 0,
            vp9_unlocated_headers: 0,
            damage: None,
            av1_damage: None,
            vp9_damage: None,
            wide_saiz_samples: 0,
            wide_saiz_damage: None,
        })
    }

    /// Reports since the last call: an AVC/HEVC slice header whose end could
    /// not be found, or an AV1 sample whose tile data could not be located, or
    /// `None` when neither happened.
    ///
    /// Each such NAL unit keeps its slice header protected (the map of the
    /// NAL header only) and the sample is encrypted as usual; an AV1 sample
    /// whose tile map cannot be built protects the whole sample and is
    /// [`Severity::Degraded`]. Reports
    /// coalesce: one report covers every such NAL unit since the previous
    /// call, names the track of the latest, and its ordinal is the running
    /// count, so a stream whose parameter sets never arrive costs one pending
    /// report, not one per sample.
    ///
    /// A sample whose auxiliary information (the IV and its subsample map)
    /// exceeds 255 bytes is stated in `saiz`'s 16-bit form (ISO/IEC 14496-12:2026
    /// 8.7.8.2). Bento4 1.6 and GPAC 26.07 do not read that form (the
    /// evidence is `private/specs-verified/de-facto/isobmff/cenc.md`, section
    /// 3), so the file is written and the sample reported here as a
    /// [`DamageKind::LimitReached`] of [`Severity::Degraded`], coalesced like
    /// the other report and returned after it; the ordinal is the running
    /// count of such samples.
    pub fn take_damage(&mut self) -> Option<Damage> {
        self.damage
            .take()
            .or_else(|| self.av1_damage.take())
            .or_else(|| self.vp9_damage.take())
            .or_else(|| self.wide_saiz_damage.take())
    }

    /// The number of slice headers whose end could not be found, over the
    /// stage's life.
    #[must_use]
    pub fn unlocated_slice_headers(&self) -> u64 {
        self.unlocated_slice_headers
    }

    /// The number of AV1 samples whose tile data could not be located, over
    /// the stage's life.
    #[must_use]
    pub fn av1_unlocated_tiles(&self) -> u64 {
        self.av1_unlocated_tiles
    }

    /// The number of VP9 samples whose frame layout could not be located.
    #[must_use]
    pub fn vp9_unlocated_headers(&self) -> u64 {
        self.vp9_unlocated_headers
    }

    /// The next [`IvGen::Counter`] value this stage will hand out.
    pub fn next_counter(&self) -> u64 {
        self.next_counter
    }

    /// The per-sample IV width (bytes) [`IvGen::Counter`] emits under
    /// `scheme` — 8 under [`CencScheme::Cenc`], 16 under
    /// [`CencScheme::Cbcs`] (see [`IvGen::Counter`]).
    const fn counter_iv_size(scheme: CencScheme) -> usize {
        match scheme {
            CencScheme::Cenc | CencScheme::Cens => PER_SAMPLE_IV_SIZE as usize,
            _ => KEY_LEN,
        }
    }

    fn resolve_iv(&mut self, track: TrackId) -> Result<Vec<u8>> {
        match &self.cfg.iv {
            IvGen::Counter { .. } => {
                let v = self.next_counter;
                if Self::counter_iv_size(self.cfg.scheme) == PER_SAMPLE_IV_SIZE as usize {
                    Ok(v.to_be_bytes().to_vec())
                } else {
                    Ok(u128::from(v).to_be_bytes().to_vec())
                }
            }
            IvGen::Explicit(ivs) => {
                let iv = ivs.get(self.explicit_pos).ok_or(Error::CencIvList {
                    track,
                    message: "IvGen::Explicit has no IV left for this sample",
                })?;
                Ok(iv.clone())
            }
            IvGen::Constant(iv) => match self.cfg.constant_iv_senc {
                ConstantIvSenc::Emit => Ok(iv.to_vec()),
                ConstantIvSenc::Omit => Ok(Vec::new()),
            },
        }
    }

    fn encrypt_sample(&mut self, track: TrackId, mut sample: crate::ir::Sample) -> Result<()> {
        if !self.tracks.contains_key(&track) {
            return Err(Error::UnannouncedTrack { track });
        }
        let iv = self.resolve_iv(track)?;
        if iv.len() != usize::from(self.tenc.default_per_sample_iv_size) {
            return Err(Error::CencIvSizeMismatch {
                track,
                tenc: self.tenc.default_per_sample_iv_size,
                sample: iv.len(),
            });
        }
        let scheme = self.cfg.scheme;
        let av1 = if self.cfg.subsample == SubsamplePolicy::Video {
            self.av1.get_mut(&track)
        } else {
            None
        };
        let (subsamples, unlocated, av1_failed, vp9_failed) = if let Some(state) = av1 {
            let Av1Track { tracker, limits } = state;
            match av1_subsamples(scheme, &sample.data, tracker, limits) {
                Ok(entries) => (entries, 0, 0, 0),
                Err(_) => (Vec::new(), 0, 1, 0),
            }
        } else if self.cfg.subsample == SubsamplePolicy::Video && self.vp9.contains_key(&track) {
            let limits = self
                .cfg
                .vp9_limits
                .ok_or(Error::InvalidInput(VP9_LIMITS_REQUIRED))?;
            let state = self
                .vp9
                .get_mut(&track)
                .ok_or(Error::InvalidInput(VP9_LIMITS_REQUIRED))?;
            match vp9_subsamples(scheme, &sample.data, &limits, state) {
                Ok(entries) => (entries, 0, 0, 0),
                Err(_) => (Vec::new(), 0, 0, 1),
            }
        } else {
            let nal = self.tracks.get_mut(&track).and_then(|nal| nal.as_mut());
            match (self.cfg.subsample, nal) {
                (SubsamplePolicy::Video, Some(nal)) => {
                    let codec = nal.codec;
                    let mut locate = |unit: &[u8], vcl: bool| {
                        if vcl {
                            nal.slice_header_len(unit)
                        } else {
                            nal.observe(unit);
                            None
                        }
                    };
                    let locator: Option<&mut SliceHeaderLocator<'_>> =
                        clears_slice_header(codec, scheme).then_some(&mut locate);
                    let map = nal_subsamples(
                        codec,
                        &sample.data,
                        alignment_for(scheme),
                        clears_non_vcl(codec, scheme),
                        locator,
                    )?;
                    (map.entries, map.unlocated, 0, 0)
                }
                _ => (Vec::new(), 0, 0, 0),
            }
        };
        if unlocated > 0 {
            self.unlocated_slice_headers = self.unlocated_slice_headers.saturating_add(unlocated);
            self.damage = Some(
                Damage::new(
                    DamageKind::MetadataUninterpreted,
                    Severity::Informational,
                    UNLOCATED_SLICE_HEADER,
                )
                .with_location(
                    DamageLocation::new()
                        .with_track(track)
                        .with_ordinal(self.unlocated_slice_headers),
                ),
            );
        }
        if av1_failed > 0 {
            self.av1_unlocated_tiles = self.av1_unlocated_tiles.saturating_add(av1_failed);
            self.av1_damage = Some(
                Damage::new(
                    DamageKind::MetadataUninterpreted,
                    Severity::Degraded,
                    AV1_TILE_DATA_NOT_LOCATED,
                )
                .with_location(
                    DamageLocation::new()
                        .with_track(track)
                        .with_ordinal(self.av1_unlocated_tiles),
                ),
            );
        }
        if vp9_failed > 0 {
            self.vp9_unlocated_headers = self.vp9_unlocated_headers.saturating_add(vp9_failed);
            self.vp9_damage = Some(
                Damage::new(
                    DamageKind::MetadataUninterpreted,
                    Severity::Degraded,
                    VP9_HEADER_NOT_LOCATED,
                )
                .with_location(
                    DamageLocation::new()
                        .with_track(track)
                        .with_ordinal(self.vp9_unlocated_headers),
                ),
            );
        }
        let aux_size = iv.len()
            + if subsamples.is_empty() {
                0
            } else {
                SUBSAMPLE_COUNT_LEN + subsamples.len() * SUBSAMPLE_ENTRY_LEN
            };
        if aux_size > usize::from(u8::MAX) {
            self.wide_saiz_samples = self.wide_saiz_samples.saturating_add(1);
            self.wide_saiz_damage = Some(
                Damage::new(
                    DamageKind::LimitReached,
                    Severity::Degraded,
                    WIDE_SAIZ_SAMPLE,
                )
                .with_location(
                    DamageLocation::new()
                        .with_track(track)
                        .with_ordinal(self.wide_saiz_samples),
                ),
            );
        }
        self.check_ctr_range(&iv, sample.data.len(), &subsamples)?;
        let entry = SampleEncryptionEntry {
            initialization_vector: iv,
            subsamples,
        };
        match self.cfg.scheme {
            CencScheme::Cenc => cenc_crypto::rewrite_in_place(&mut sample.data, |buf| {
                cenc_crypto::apply_ctr(
                    &entry.initialization_vector,
                    &self.key,
                    &entry.subsamples,
                    buf,
                )
            })?,
            CencScheme::Cens => cenc_crypto::rewrite_in_place(&mut sample.data, |buf| {
                cenc_crypto::apply_ctr_pattern(
                    &entry.initialization_vector,
                    &self.key,
                    (
                        self.tenc.default_crypt_byte_block,
                        self.tenc.default_skip_byte_block,
                    ),
                    &entry.subsamples,
                    buf,
                )
            })?,
            CencScheme::Cbcs => cenc_crypto::rewrite_in_place(&mut sample.data, |buf| {
                cenc_crypto::cbcs_sample(
                    &self.tenc,
                    &entry.initialization_vector,
                    &entry.subsamples,
                    &self.key,
                    buf,
                    CbcsOp::Encrypt,
                )
            })?,
            CencScheme::Cbc1 => cenc_crypto::rewrite_in_place(&mut sample.data, |buf| {
                cenc_crypto::cbc1_sample(
                    &entry.initialization_vector,
                    &entry.subsamples,
                    &self.key,
                    buf,
                    CbcsOp::Encrypt,
                )
            })?,
            other => return Err(Error::UnsupportedCencScheme { scheme: other }),
        };
        sample.protection = Some(Arc::new(SampleProtection {
            iv: Bytes::from(entry.initialization_vector),
            subsamples: entry.subsamples,
            key_group: None,
            keyed_entry: None,
        }));
        if matches!(self.cfg.iv, IvGen::Counter { .. }) {
            self.next_counter = self
                .next_counter
                .checked_add(1)
                .ok_or(Error::InvalidInput("CENC IV counter overflow"))?;
        } else if matches!(self.cfg.iv, IvGen::Explicit(_)) {
            self.explicit_pos = self.explicit_pos.saturating_add(1);
        }
        self.ready.push_back(MuxInput::Sample { track, sample });
        Ok(())
    }

    /// Reject a planned `cenc` AES-CTR counter-block range overlapping an
    /// earlier one (Common Encryption, de facto). `cbcs` has no counter.
    fn check_ctr_range(
        &mut self,
        iv: &[u8],
        len: usize,
        subsamples: &[SubSampleEntry],
    ) -> Result<()> {
        if !matches!(self.cfg.scheme, CencScheme::Cenc | CencScheme::Cens) || iv.is_empty() {
            return Ok(());
        }
        let mut counter = [0u8; KEY_LEN];
        counter[..iv.len()].copy_from_slice(iv);
        let start = u128::from_be_bytes(counter);
        let blocks = protected_block_count(len, subsamples).ok_or(Error::InvalidInput(
            "CENC protected byte count overflows the u128 counter space",
        ))?;
        if blocks == 0 {
            return Ok(());
        }
        let end = start.checked_add(blocks).ok_or(Error::InvalidInput(
            "CENC AES-CTR counter block range overflows 128 bits",
        ))?;
        if matches!(self.cfg.iv, IvGen::Counter { .. }) {
            if self.counter_end > start {
                return Err(Error::InvalidInput(CTR_OVERLAP));
            }
            self.counter_end = end;
            return Ok(());
        }
        if let Some((_, previous_end)) = self.ranges.range(..=start).next_back()
            && *previous_end > start
        {
            return Err(Error::InvalidInput(CTR_OVERLAP));
        }
        if let Some((next_start, _)) = self.ranges.range(start..).next()
            && *next_start < end
        {
            return Err(Error::InvalidInput(CTR_OVERLAP));
        }
        self.ranges.insert(start, end);
        Ok(())
    }

    #[cfg(test)]
    fn recorded_ranges(&self) -> usize {
        self.ranges.len()
    }

    #[cfg(test)]
    fn counter_high_water(&self) -> u128 {
        self.counter_end
    }
}

const CTR_OVERLAP: &str = concat!(
    "overlapping CENC AES-CTR counter-block ranges: under cenc the per-sample IV is the 128-bit ",
    "counter block and the counter advances once per 16-byte protected block (ISO/IEC 23001-7 ",
    "§10.1), so a sequential IV list such as base+i reuses sample i's later keystream blocks as ",
    "sample i+1's first (a two-time pad)",
);

impl Stage for CencEncryptStage {
    type In<'a> = MuxInput;
    type Out = MuxInput;
    type Error = Error;

    fn feed(&mut self, input: Self::In<'_>, _now: Instant) -> Result<()> {
        match input {
            MuxInput::Track(mut spec) => {
                self.av1.remove(&spec.track_id);
                self.vp9.remove(&spec.track_id);
                if let Some(unrecognised) = &spec.unrecognised_protection {
                    return Err(Error::UnrecognisedProtectionScheme {
                        track: spec.track_id,
                        scheme_type: unrecognised.scheme_type,
                    });
                }
                if self.cfg.subsample == SubsamplePolicy::Video
                    && matches!(&spec.config, CodecConfig::Av1 { .. })
                {
                    if !matches!(self.cfg.scheme, CencScheme::Cenc | CencScheme::Cbcs) {
                        return Err(Error::InvalidInput(concat!(
                            "only cenc and cbcs define an AV1 subsample map (AV1 ISOBMFF binding 1.3.0 ",
                            "section 4.1): use SubsamplePolicy::WholeSample for this scheme",
                        )));
                    }
                    if self.cfg.av1_limits.is_none() {
                        return Err(Error::InvalidInput(AV1_LIMITS_REQUIRED));
                    }
                    if self.cfg.scheme == CencScheme::Cbcs
                        && !AV1_CBCS_PATTERNS.contains(&(
                            self.tenc.default_crypt_byte_block,
                            self.tenc.default_skip_byte_block,
                        ))
                    {
                        return Err(Error::InvalidInput(AV1_CBCS_PATTERN_REQUIRED));
                    }
                }
                if self.cfg.subsample == SubsamplePolicy::Video
                    && matches!(&spec.config, CodecConfig::Vp9 { .. })
                {
                    if !matches!(self.cfg.scheme, CencScheme::Cenc | CencScheme::Cbcs) {
                        return Err(Error::InvalidInput(VP9_SCHEME_REQUIRED));
                    }
                    if self.cfg.vp9_limits.is_none() {
                        return Err(Error::InvalidInput(VP9_LIMITS_REQUIRED));
                    }
                    self.vp9.insert(spec.track_id, Vp9StreamState::default());
                }
                let nal = TrackNal::for_config(&spec.config);
                if self.cfg.subsample == SubsamplePolicy::Video
                    && matches!(&spec.config, CodecConfig::Av1 { .. })
                    && matches!(self.cfg.scheme, CencScheme::Cenc | CencScheme::Cbcs)
                {
                    let limits = self
                        .cfg
                        .av1_limits
                        .ok_or(Error::InvalidInput(AV1_LIMITS_REQUIRED))?;
                    if let CodecConfig::Av1 { config, .. } = &spec.config {
                        self.av1.insert(
                            spec.track_id,
                            Av1Track {
                                tracker: av1_tracker(config, &limits),
                                limits,
                            },
                        );
                    }
                }
                spec.protection = Some(TrackProtection::new(
                    self.cfg.scheme,
                    self.tenc.clone(),
                    self.cfg.constant_iv_senc,
                ));
                self.tracks.insert(spec.track_id, nal);
                self.ready.push_back(MuxInput::Track(spec));
            }
            MuxInput::Sample { track, sample } => self.encrypt_sample(track, sample)?,
            MuxInput::TrackRemoved { track } => {
                self.tracks.remove(&track);
                self.av1.remove(&track);
                self.vp9.remove(&track);
                self.ready.push_back(MuxInput::TrackRemoved { track });
            }
            other => self.ready.push_back(other),
        }
        Ok(())
    }

    fn poll(&mut self) -> Option<MuxInput> {
        self.ready.pop_front()
    }

    fn finish(&mut self) -> Result<()> {
        if let IvGen::Explicit(ivs) = &self.cfg.iv
            && self.explicit_pos != ivs.len()
        {
            return Err(Error::InvalidInput(
                "IvGen::Explicit must supply exactly one IV per sample",
            ));
        }
        Ok(())
    }
}

/// Validate an [`EncryptConfig`] once, returning the effective `cbcs`
/// pattern (zero for `cenc`) and the scheme.
fn validate_config(cfg: &EncryptConfig) -> Result<((u8, u8), CencScheme)> {
    if matches!(cfg.scheme, CencScheme::Cenc | CencScheme::Cens)
        && matches!(cfg.iv, IvGen::Constant(_))
    {
        return Err(Error::InvalidInput(
            "IvGen::Constant is cbcs-only: a constant IV under cenc or cens (AES-CTR) derives \
             one counter block for every sample, reusing a single keystream (two-time pad)",
        ));
    }
    if cfg.scheme == CencScheme::Cbc1 && matches!(cfg.iv, IvGen::Constant(_)) {
        return Err(Error::InvalidInput(
            "cbc1 carries a per-sample IV: no tool wrote or read a constant IV under cbc1",
        ));
    }
    let pattern = match cfg.scheme {
        CencScheme::Cbcs | CencScheme::Cens => {
            let p = cfg.pattern.unwrap_or(DEFAULT_CBCS_PATTERN);
            if p.0 > CBCS_PATTERN_MAX || p.1 > CBCS_PATTERN_MAX {
                return Err(Error::InvalidInput(
                    "cbcs pattern block counts must each be 0..=15",
                ));
            }
            if p.0 == 0 && p.1 != 0 {
                return Err(Error::InvalidInput(
                    "cbcs pattern crypt_byte_block=0 with nonzero skip leaves data unprotected",
                ));
            }
            p
        }
        CencScheme::Cenc | CencScheme::Cbc1 => (0, 0),
        other => return Err(Error::UnsupportedCencScheme { scheme: other }),
    };
    if let IvGen::Explicit(ivs) = &cfg.iv {
        let mut seen: BTreeSet<&[u8]> = BTreeSet::new();
        let mut width = None;
        for iv in ivs {
            if !VALID_EXPLICIT_IV_LENS.contains(&iv.len()) {
                return Err(Error::InvalidInput(
                    "CENC per-sample IV must be 8 or 16 bytes",
                ));
            }
            if let Some(width) = width
                && iv.len() != width
            {
                return Err(Error::InvalidInput(
                    "IvGen::Explicit IVs must all share one length",
                ));
            }
            width = Some(iv.len());
            if !seen.insert(iv.as_slice()) {
                return Err(Error::InvalidInput(concat!(
                    "duplicate IvGen::Explicit per-sample IV: an IV must be unique per content key ",
                    "(Common Encryption, de facto) — reuse under cenc (AES-CTR) reuses its keystream",
                )));
            }
        }
    }
    Ok((pattern, cfg.scheme))
}

/// The number of AES-CTR counter blocks a sample consumes: one per 16 protected
/// bytes, across the concatenated *protected* ranges (clear ranges are skipped
/// and never advance the counter — see [`cenc_crypto::apply_ctr`]).
///
/// When the subsample map is empty the whole sample is protected, so the count
/// is `ceil(sample_len / 16)`. Returns `None` when the count does not fit a
/// `u128`, which cannot happen for a real sample but keeps the arithmetic
/// total.
fn protected_block_count(sample_len: usize, subsamples: &[SubSampleEntry]) -> Option<u128> {
    let protected: u128 = if subsamples.is_empty() {
        sample_len as u128
    } else {
        subsamples.iter().try_fold(0u128, |acc, s| {
            acc.checked_add(s.bytes_of_protected_data as u128)
        })?
    };
    // ceil(protected / 16)
    protected
        .checked_add(BLOCK_LEN_U128 - 1)
        .map(|v| v / BLOCK_LEN_U128)
}

/// Map a track's codec config to the NAL-header layout used to build its
/// subsample map, or `None` for a track this encryptor cannot walk as NAL
/// units (audio, or any other non-NAL-carried codec) — such tracks always
/// fall back to whole-sample protection regardless of [`SubsamplePolicy`].
fn nal_codec_for(config: &CodecConfig) -> Option<NalCodec> {
    match config {
        CodecConfig::Avc { .. } => Some(NalCodec::Avc),
        CodecConfig::Hevc { .. } => Some(NalCodec::Hevc),
        CodecConfig::Vvc { .. } => Some(NalCodec::Vvc),
        _ => None,
    }
}

/// Called for every NAL unit of a sample in order: for a VCL unit it returns the
/// NAL bytes, header included, that hold its slice header (`None` when it
/// cannot be located); for any other unit (`false`) it only observes it, so a
/// parameter set reaches the slices that follow it.
pub(crate) type SliceHeaderLocator<'a> = dyn FnMut(&[u8], bool) -> Option<usize> + 'a;

/// Which protected ranges of a subsample map are whole 16-byte blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Alignment {
    None,
    Always,
    WithSliceHeader,
}

fn alignment_for(scheme: CencScheme) -> Alignment {
    match scheme {
        CencScheme::Cens | CencScheme::Cbc1 => Alignment::Always,
        CencScheme::Cenc => Alignment::WithSliceHeader,
        _ => Alignment::None,
    }
}

/// The subsample map of one sample and how many slice headers it could not
/// locate.
#[derive(Debug)]
pub(crate) struct NalMap {
    pub(crate) entries: Vec<SubSampleEntry>,
    pub(crate) unlocated: u64,
}

/// Build the AV1 subsample map of one sample from the tile-data ranges of its
/// temporal unit (AV1 Codec ISO Media File Format Binding 1.3.0 §4.1,
/// `private/specs/aom_av1_isobmff_binding.html`).
///
/// Under `cenc` each protected range is the whole 16-byte blocks ending on the
/// tile's last byte, and a tile shorter than one block joins the clear run;
/// under `cbcs` the whole tile is the protected range, with the pattern applied
/// inside it by the cipher core. Every OBU header, size field, frame header,
/// tile-size field and other OBU stays clear because only the ranges returned
/// by the bitstream layer are protected.
fn av1_subsamples(
    scheme: CencScheme,
    data: &[u8],
    tracker: &mut FrameTracker,
    limits: &Av1Limits,
) -> Result<Vec<SubSampleEntry>> {
    let ranges = tile_data_ranges(data, tracker, limits).map_err(|_| {
        Error::InvalidInput("AV1 tile data could not be located for a subsample map")
    })?;
    av1_entries(data.len(), &ranges, scheme)
}

fn vp9_subsamples(
    scheme: CencScheme,
    data: &[u8],
    limits: &Vp9Limits,
    state: &mut Vp9StreamState,
) -> Result<Vec<SubSampleEntry>> {
    let ranges = SuperframeIndex::split_sample(data, limits)
        .map_err(|_| Error::InvalidInput("VP9 frame layout could not be located"))?;
    let mut out = Vec::new();
    let mut cursor = 0usize;
    let mut pending_clear = 0usize;
    for range in ranges {
        let start = usize::try_from(range.offset())
            .map_err(|_| Error::InvalidInput("VP9 frame offset is not representable"))?;
        let end = start
            .checked_add(
                usize::try_from(range.len())
                    .map_err(|_| Error::InvalidInput("VP9 frame length is not representable"))?,
            )
            .ok_or(Error::InvalidInput("VP9 frame range overflows"))?;
        if start != cursor || end > data.len() {
            return Err(Error::InvalidInput("VP9 frame ranges are not contiguous"));
        }
        let frame = &data[start..end];
        let header = Vp9FrameHeader::parse(frame, state, limits)
            .map_err(|_| Error::InvalidInput("VP9 uncompressed header could not be located"))?;
        let clear_len = if header.show_existing_frame() {
            frame.len()
        } else {
            header.uncompressed_header_len().min(frame.len())
        };
        let remaining = frame.len().saturating_sub(clear_len);
        let protected = match scheme {
            CencScheme::Cenc => remaining - remaining % KEY_LEN,
            CencScheme::Cbcs => remaining,
            _ => return Err(Error::InvalidInput(VP9_SCHEME_REQUIRED)),
        };
        pending_clear = pending_clear
            .checked_add(clear_len + (remaining - protected))
            .ok_or(Error::InvalidInput("VP9 clear run overflows"))?;
        if protected > 0 {
            push_entry(&mut out, pending_clear, protected)?;
            pending_clear = 0;
        }
        cursor = end;
    }
    if cursor < data.len() {
        pending_clear = pending_clear
            .checked_add(data.len() - cursor)
            .ok_or(Error::InvalidInput("VP9 clear run overflows"))?;
    }
    if pending_clear > 0 {
        push_entry(&mut out, pending_clear, 0)?;
    }
    let total: usize = out
        .iter()
        .map(|entry| {
            usize::from(entry.bytes_of_clear_data) + entry.bytes_of_protected_data as usize
        })
        .sum();
    if total != data.len() {
        return Err(Error::InvalidInput(
            "VP9 subsample map does not cover the sample",
        ));
    }
    Ok(out)
}

fn av1_entries(
    sample_len: usize,
    ranges: &[core::ops::Range<usize>],
    scheme: CencScheme,
) -> Result<Vec<SubSampleEntry>> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    for range in ranges {
        let protected = match scheme {
            CencScheme::Cenc => range.len() - range.len() % KEY_LEN,
            CencScheme::Cbcs => range.len(),
            _ => return Err(Error::InvalidInput("no AV1 subsample map for this scheme")),
        };
        if protected == 0 {
            continue;
        }
        let clear = range.start.saturating_sub(cursor) + (range.len() - protected);
        push_entry(&mut out, clear, protected)?;
        cursor = range.end;
    }
    if cursor < sample_len {
        push_entry(&mut out, sample_len - cursor, 0)?;
    }
    let total: usize = out
        .iter()
        .map(|entry| {
            usize::from(entry.bytes_of_clear_data) + entry.bytes_of_protected_data as usize
        })
        .sum();
    if total != sample_len {
        return Err(Error::InvalidInput(
            "AV1 subsample map does not cover the whole sample",
        ));
    }
    Ok(out)
}

/// Build a NAL-aware subsample map for one sample's length-prefixed NAL data:
/// each VCL NAL's 4-byte length prefix + `codec`'s NAL header is clear, and the
/// remainder of the NAL (its payload) is protected (Common Encryption, de
/// facto). `non_vcl_clear` leaves every non-VCL NAL unit (parameter sets, SEI,
/// access unit delimiters) wholly clear; its bytes join the clear run of the
/// next protected range, or a clear-only entry when none follows. Evidence:
/// `private/specs-verified/de-facto/isobmff/cenc.md` section 3.
///
/// With a `slice_header` locator the clear run of a VCL NAL covers its slice
/// header too: the locator returns the NAL bytes (header byte(s) included) that
/// hold it, and a NAL it returns `None` for keeps the header-only run and is
/// counted in [`NalMap::unlocated`].
///
/// With [`Alignment::Always`] the protected range of each NAL is the whole
/// 16-byte blocks counted back from its end, and the leading remainder joins
/// the clear range: `cens` and `cbc1` tools write only whole blocks (a partial
/// block under `cbc1` is not read back by Bento4 `mp4decrypt`).
/// [`Alignment::WithSliceHeader`] does so only for a NAL whose slice header the
/// locator found, as GPAC writes `cenc`.
pub(crate) fn nal_subsamples(
    codec: NalCodec,
    data: &[u8],
    alignment: Alignment,
    non_vcl_clear: bool,
    mut slice_header: Option<&mut SliceHeaderLocator<'_>>,
) -> Result<NalMap> {
    let header_len: usize = match codec {
        NalCodec::Avc => 1,
        NalCodec::Hevc | NalCodec::Vvc => 2,
        _ => 2,
    };
    let nals = iter_length_prefixed_nals(data)?;
    let mut out = Vec::with_capacity(nals.len());
    let mut pending_clear = 0usize;
    let mut unlocated = 0u64;
    for nal in nals {
        let vcl = is_vcl_nal(codec, nal);
        if !vcl && let Some(locate) = slice_header.as_mut() {
            locate(nal, false);
        }
        if non_vcl_clear && !vcl {
            pending_clear += NAL_LENGTH_SIZE + nal.len();
            continue;
        }
        let mut clear_header = header_len.min(nal.len());
        let mut header_located = false;
        if let Some(locate) = slice_header.as_mut() {
            match locate(nal, true) {
                Some(end) => {
                    clear_header = end.min(nal.len());
                    header_located = true;
                }
                None => unlocated += 1,
            }
        }
        let payload = nal.len() - clear_header;
        let block_aligned = match alignment {
            Alignment::None => false,
            Alignment::Always => true,
            Alignment::WithSliceHeader => header_located,
        };
        let protected = if block_aligned {
            payload - payload % KEY_LEN
        } else {
            payload
        };
        let clear = pending_clear + NAL_LENGTH_SIZE + nal.len() - protected;
        pending_clear = 0;
        push_entry(&mut out, clear, protected)?;
    }
    if pending_clear > 0 {
        push_entry(&mut out, pending_clear, 0)?;
    }

    let total: usize = out
        .iter()
        .map(|s| s.bytes_of_clear_data as usize + s.bytes_of_protected_data as usize)
        .sum();
    if total != data.len() {
        return Err(Error::InvalidInput(
            "NAL subsample map does not cover the whole sample",
        ));
    }
    Ok(NalMap {
        entries: out,
        unlocated,
    })
}

/// Append one subsample, splitting a clear run longer than the 16-bit
/// `BytesOfClearData` into clear-only entries ahead of it.
fn push_entry(out: &mut Vec<SubSampleEntry>, mut clear: usize, protected: usize) -> Result<()> {
    let protected = u32::try_from(protected)
        .map_err(|_| Error::InvalidInput("a protected range exceeds the 32-bit subsample field"))?;
    while clear > usize::from(u16::MAX) {
        out.push(SubSampleEntry {
            bytes_of_clear_data: u16::MAX,
            bytes_of_protected_data: 0,
        });
        clear -= usize::from(u16::MAX);
    }
    out.push(SubSampleEntry {
        bytes_of_clear_data: u16::try_from(clear)
            .map_err(|_| Error::InvalidInput("a clear run exceeds the 16-bit subsample field"))?,
        bytes_of_protected_data: protected,
    });
    Ok(())
}

/// Whether the subsample map leaves non-VCL NAL units clear: AVC, HEVC and
/// VVC under `cenc`, `cens` and `cbcs`, where GPAC writes them clear (VVC:
/// `private/specs-verified/de-facto/isobmff/cenc.md` section 3, GPAC 26.07 on
/// `fixtures/mp4/frag/vvc.frag.mp4` clears the APS unit). `cbc1` (the tools
/// differ) keeps every NAL's payload protected.
fn clears_non_vcl(codec: NalCodec, scheme: CencScheme) -> bool {
    matches!(codec, NalCodec::Avc | NalCodec::Hevc | NalCodec::Vvc)
        && matches!(
            scheme,
            CencScheme::Cenc | CencScheme::Cens | CencScheme::Cbcs
        )
}

/// Whether the clear run of a VCL NAL unit covers its slice header: `cenc`,
/// `cens` and `cbcs` on AVC, HEVC and VVC, whose slice headers a reader here
/// locates, where GPAC leaves it clear. `cbc1` (the tools differ) keeps the
/// NAL header only.
fn clears_slice_header(codec: NalCodec, scheme: CencScheme) -> bool {
    matches!(codec, NalCodec::Avc | NalCodec::Hevc | NalCodec::Vvc)
        && matches!(
            scheme,
            CencScheme::Cenc | CencScheme::Cens | CencScheme::Cbcs
        )
}

/// NAL bytes a slice header is first read from; doubled while the header runs
/// past them, so a longer header is still found and the cost follows the header,
/// not the NAL unit (a probe size, not a limit).
const HEADER_PROBE_BYTES: usize = 16;
/// The factor the probe window grows by while the header runs past it.
const HEADER_PROBE_GROWTH: usize = 2;

const AV1_CBCS_PATTERNS: [(u8, u8); 3] = [(1, 9), (5, 5), (10, 0)];
const AV1_CBCS_PATTERN_REQUIRED: &str = concat!(
    "AV1 cbcs requires crypt_byte_block:skip_byte_block of 1:9, 5:5 or 10:0 ",
    "(AV1 ISOBMFF binding 1.3.0 section 4)",
);
const AV1_LIMITS_REQUIRED: &str = concat!(
    "an AV1 track under SubsamplePolicy::Video needs caller-supplied bounds: ",
    "call EncryptConfig::with_av1_limits before building CencEncryptStage",
);

/// What a [`Damage`] from [`CencEncryptStage::take_damage`] names.
const UNLOCATED_SLICE_HEADER: &str = "slice header end (kept protected)";
const VP9_SCHEME_REQUIRED: &str = concat!(
    "only cenc and cbcs define a VP9 subsample map; the VP9 WebM/ISOBMFF binding names cenc, ",
    "and cbcs uses the same clear-header rule by owner decision: use SubsamplePolicy::WholeSample for this scheme",
);
const VP9_LIMITS_REQUIRED: &str = concat!(
    "a VP9 track under SubsamplePolicy::Video needs caller-supplied bounds: ",
    "call EncryptConfig::with_vp9_limits before building CencEncryptStage",
);
const VP9_HEADER_NOT_LOCATED: &str =
    "VP9 uncompressed header not located (whole sample protected, outside the binding)";
const AV1_TILE_DATA_NOT_LOCATED: &str =
    "AV1 tile data not located (whole sample protected, outside the binding)";

/// What the [`Damage`] for a sample whose auxiliary information needs `saiz`'s
/// 16-bit form names: written, but not read by Bento4 1.6 or GPAC 26.07.
const WIDE_SAIZ_SAMPLE: &str = "saiz 16-bit form (read by few tools)";

/// Bytes of a `senc` entry's `subsample_count`.
const SUBSAMPLE_COUNT_LEN: usize = 2;

/// Bytes of one `senc` subsample entry: a 16-bit clear and a 32-bit protected count.
const SUBSAMPLE_ENTRY_LEN: usize = 6;

/// Derive `tenc`'s `(default_per_sample_iv_size, default_constant_IV)` pair
/// from the chosen [`IvGen`] and [`ConstantIvSenc`] choice (Common Encryption, de facto):
///
/// - [`IvGen::Constant`] + [`ConstantIvSenc::Emit`]: `default_per_sample_iv_size = 16`,
///   `default_constant_IV = Some(iv)` — the constant IV is carried in both
///   `tenc` and replicated into every `senc` entry (the default for maximum
///   interop).
/// - [`IvGen::Constant`] + [`ConstantIvSenc::Omit`]: `default_per_sample_iv_size = 0`,
///   `default_constant_IV = Some(iv)` — the spec-minimal, `tenc`-only shape
///   (no `senc`/`saiz`/`saio`).
/// - [`IvGen::Counter`]: `default_per_sample_iv_size` is
///   [`CencEncryptStage::counter_iv_size`] of the scheme — 8 under `cenc`
///   (every counter IV is an 8-byte big-endian value), 16 under `cbcs`
///   (a genuine 16-byte per-sample IV is what a `cbcs` decryptor requires;
///   see that method) — no constant IV.
/// - [`IvGen::Explicit`]: `default_per_sample_iv_size` is the shared length of
///   every supplied IV (checked uniform here, since the wire format has only
///   one track-wide size — a per-sample length mismatch would otherwise
///   silently desync `senc`'s IV field width from `saiz`'s per-sample aux
///   size), no constant IV. That shared length is also validated here to be
///   exactly 8 or 16 bytes — an empty (or any other length) IV would build an
///   all-zero or malformed AES-CTR/CBC counter (a two-time-pad, in the
///   all-zero case). An empty list falls back to the scheme's counter IV
///   width (there is no sample to measure; [`CencEncryptStage::validate_iv_gen`]
///   will itself reject the count mismatch against the input's real total
///   sample count).
fn tenc_iv_fields(
    scheme: CencScheme,
    iv_gen: &IvGen,
    constant_iv_senc: ConstantIvSenc,
) -> Result<(u8, Option<Vec<u8>>)> {
    match iv_gen {
        IvGen::Constant(iv) => match constant_iv_senc {
            ConstantIvSenc::Emit => Ok((CONSTANT_IV_LEN as u8, None)),
            ConstantIvSenc::Omit => Ok((0, Some(iv.to_vec()))),
        },
        IvGen::Counter { .. } => Ok((CencEncryptStage::counter_iv_size(scheme) as u8, None)),
        IvGen::Explicit(ivs) => {
            let len = match ivs.first() {
                Some(first) => {
                    if ivs.iter().any(|iv| iv.len() != first.len()) {
                        return Err(Error::InvalidInput(
                            "IvGen::Explicit IVs must all share one length (tenc.default_per_sample_iv_size is one value for the whole track)",
                        ));
                    }
                    first.len()
                }
                None => CencEncryptStage::counter_iv_size(scheme),
            };
            if !VALID_EXPLICIT_IV_LENS.contains(&len) {
                return Err(Error::InvalidInput(
                    "CENC per-sample IV must be 8 or 16 bytes",
                ));
            }
            Ok((len as u8, None))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::collect::Collected as Media;

    const KID: [u8; 16] = [
        0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF,
        0x00,
    ];
    const KEY: [u8; 16] = [
        0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F,
        0x10,
    ];

    fn clear_media() -> Media {
        let bytes = test_fixtures::read("ts/h264/main.ts");

        let media = crate::collect::media_from_ts(bytes.as_slice()).expect("demux main.ts");
        crate::collect::CollectedSelectExt::select_tracks_by(&media, |t| {
            matches!(t.spec.config, CodecConfig::Avc { .. })
        })
        .expect("AVC video track present")
    }

    fn multi_track_media() -> Media {
        let bytes = test_fixtures::read("ts/h264-aac.ts");

        let media = crate::collect::media_from_ts(bytes.as_slice()).expect("demux h264-aac.ts");
        assert!(media.tracks.len() > 1, "a multi-track fixture");
        media
    }

    fn snapshot_all(media: &Media) -> Vec<Bytes> {
        media
            .tracks
            .iter()
            .flat_map(|t| t.samples.iter().map(|s| s.data.clone()))
            .collect()
    }

    fn cenc_cfg_with(iv: IvGen) -> EncryptConfig {
        EncryptConfig::new(CencScheme::Cenc, KID, SubsamplePolicy::Video, iv)
    }

    fn cenc_cfg() -> EncryptConfig {
        cenc_cfg_with(IvGen::Counter { base: 0 })
    }

    /// Drive `stage` over `media`, rebuilding the `Media` from its output.
    fn drive(stage: &mut CencEncryptStage, media: &Media) -> Result<Media> {
        for track in &media.tracks {
            stage.feed(MuxInput::Track(Box::new(track.spec.clone())), Instant::ZERO)?;
        }
        let mut order: Vec<(usize, TrackId)> = media
            .tracks
            .iter()
            .enumerate()
            .map(|(i, t)| (i, t.spec.track_id))
            .collect();
        order.sort_by_key(|&(_, id)| id);
        for (index, _) in &order {
            let track = &media.tracks[*index];
            for sample in &track.samples {
                stage.feed(
                    MuxInput::Sample {
                        track: track.spec.track_id,
                        sample: sample.clone(),
                    },
                    Instant::ZERO,
                )?;
            }
        }
        let mut tracks: Vec<crate::collect::CollectedTrack> = Vec::new();
        let mut index: BTreeMap<TrackId, usize> = BTreeMap::new();
        while let Some(item) = stage.poll() {
            match item {
                MuxInput::Track(spec) => {
                    index.insert(spec.track_id, tracks.len());
                    tracks.push(crate::collect::CollectedTrack::new(*spec, Vec::new()));
                }
                MuxInput::Sample { track, sample } => {
                    if let Some(&at) = index.get(&track) {
                        tracks[at].samples.push(sample);
                    }
                }
                _ => {}
            }
        }
        Ok(Media::new(tracks, media.movie_timescale))
    }

    #[test]
    fn debug_redacts_content_key() {
        let stage = CencEncryptStage::new(KEY, cenc_cfg()).expect("config");
        let out = alloc::format!("{stage:?}");
        assert!(!out.contains(&alloc::format!("{KEY:?}")));
        assert!(out.contains("<redacted>"));
    }

    #[test]
    fn cenc_round_trip_reverses_byte_identical() {
        let media = clear_media();
        let original = snapshot_all(&media);
        let mut stage =
            CencEncryptStage::new(KEY, cenc_cfg_with(IvGen::Counter { base: 7 })).expect("config");
        let mut out = drive(&mut stage, &media).expect("encrypt");
        let track = &mut out.tracks[0];
        let enc = track.spec.protection.clone().expect("spec.protection Some");
        assert_eq!(enc.scheme, CencScheme::Cenc);
        assert_eq!(enc.tenc.default_kid, KID);
        assert!(track.samples.iter().all(|s| s.protection.is_some()));
        assert!(
            track
                .samples
                .iter()
                .zip(original.iter())
                .any(|(s, o)| s.data != *o),
            "encrypt must change protected bytes"
        );
        for sample in track.samples.iter_mut() {
            let protection = sample
                .protection
                .clone()
                .expect("every sample carries its protection");
            cenc_crypto::rewrite_in_place(&mut sample.data, |buf| {
                cenc_crypto::apply_ctr(&protection.iv, &KEY, &protection.subsamples, buf)
            })
            .expect("reverse apply_ctr");
        }
        let reversed: Vec<Bytes> = track.samples.iter().map(|s| s.data.clone()).collect();
        assert_eq!(reversed, original, "cenc round trip must be byte-identical");
    }

    #[test]
    fn cbcs_round_trip_reverses_byte_identical() {
        let media = clear_media();
        let original = snapshot_all(&media);
        let mut cfg = EncryptConfig::new(
            CencScheme::Cbcs,
            KID,
            SubsamplePolicy::Video,
            IvGen::Counter { base: 0 },
        );
        cfg.pattern = Some((1, 9));
        let mut stage = CencEncryptStage::new(KEY, cfg).expect("config");
        let mut out = drive(&mut stage, &media).expect("encrypt");
        let track = &mut out.tracks[0];
        let enc = track.spec.protection.clone().expect("spec.protection Some");
        assert_eq!(enc.scheme, CencScheme::Cbcs);
        assert_eq!(enc.tenc.default_crypt_byte_block, 1);
        assert_eq!(enc.tenc.default_skip_byte_block, 9);
        for sample in track.samples.iter_mut() {
            let protection = sample
                .protection
                .clone()
                .expect("every sample carries its protection");
            cenc_crypto::rewrite_in_place(&mut sample.data, |buf| {
                cenc_crypto::cbcs_sample(
                    &enc.tenc,
                    &protection.iv,
                    &protection.subsamples,
                    &KEY,
                    buf,
                    CbcsOp::Decrypt,
                )
            })
            .expect("reverse cbcs_sample");
        }
        let reversed: Vec<Bytes> = track.samples.iter().map(|s| s.data.clone()).collect();
        assert_eq!(reversed, original, "cbcs round trip must be byte-identical");
    }

    #[test]
    fn whole_sample_policy_yields_empty_subsample_map() {
        let media = clear_media();
        let cfg = EncryptConfig::new(
            CencScheme::Cenc,
            KID,
            SubsamplePolicy::WholeSample,
            IvGen::Counter { base: 0 },
        );
        let mut stage = CencEncryptStage::new(KEY, cfg).expect("config");
        let out = drive(&mut stage, &media).expect("encrypt");
        assert!(
            out.tracks[0].samples.iter().all(|s| s
                .protection
                .as_ref()
                .expect("Some")
                .subsamples
                .is_empty())
        );
    }

    #[test]
    fn explicit_iv_invalid_length_errors_at_construction() {
        for ivs in [
            alloc::vec![alloc::vec![0u8; 17]; 2],
            alloc::vec![alloc::vec![]; 2],
            alloc::vec![alloc::vec![0u8; 12]; 2],
        ] {
            let cfg = cenc_cfg_with(IvGen::Explicit(ivs));
            assert!(matches!(
                CencEncryptStage::new(KEY, cfg),
                Err(Error::InvalidInput(_))
            ));
        }
    }

    #[test]
    fn explicit_duplicate_iv_errors_at_construction() {
        let cfg = cenc_cfg_with(IvGen::Explicit(alloc::vec![
            alloc::vec![0u8; 8],
            alloc::vec![0u8; 8]
        ]));
        assert!(matches!(
            CencEncryptStage::new(KEY, cfg),
            Err(Error::InvalidInput(_))
        ));
    }

    #[test]
    fn explicit_iv_count_mismatch_errors() {
        let media = clear_media();
        let n = media.tracks[0].samples.len();
        let mut cfg = cenc_cfg();
        cfg.iv = IvGen::Explicit(distinct_ivs(n - 1, 8));
        let mut stage = CencEncryptStage::new(KEY, cfg).expect("config");
        let err = drive(&mut stage, &media).expect_err("one IV short");
        assert!(matches!(err, Error::CencIvList { .. }));
    }

    #[test]
    fn explicit_iv_valid_lengths_are_ok() {
        for len in [8usize, 16] {
            let media = clear_media();
            let n = media.tracks[0].samples.len();
            let mut cfg = cenc_cfg();
            cfg.iv = IvGen::Explicit(distinct_ivs(n, len));
            let mut stage = CencEncryptStage::new(KEY, cfg).expect("config");
            let out = drive(&mut stage, &media).expect("encrypt");
            let enc = out.tracks[0].spec.protection.as_ref().expect("Some");
            assert_eq!(enc.tenc.default_per_sample_iv_size, len as u8);
            assert!(
                out.tracks[0]
                    .samples
                    .iter()
                    .all(|s| s.protection.as_ref().expect("Some").iv.len() == len)
            );
        }
    }

    #[test]
    fn cbcs_default_counter_emits_16_byte_ivs() {
        let media = clear_media();
        let mut cfg = EncryptConfig::new(
            CencScheme::Cbcs,
            KID,
            SubsamplePolicy::WholeSample,
            IvGen::Counter { base: 0 },
        );
        cfg.pattern = None;
        let mut stage = CencEncryptStage::new(KEY, cfg).expect("config");
        let out = drive(&mut stage, &media).expect("encrypt");
        let enc = out.tracks[0].spec.protection.as_ref().expect("Some");
        assert_eq!(enc.tenc.default_per_sample_iv_size, 16);
        assert!(
            out.tracks[0]
                .samples
                .iter()
                .all(|s| s.protection.as_ref().expect("Some").iv.len() == 16)
        );
    }

    #[test]
    fn cenc_default_counter_emits_8_byte_ivs() {
        let media = clear_media();
        let cfg = EncryptConfig::new(
            CencScheme::Cenc,
            KID,
            SubsamplePolicy::WholeSample,
            IvGen::Counter { base: 0 },
        );
        let mut stage = CencEncryptStage::new(KEY, cfg).expect("config");
        let out = drive(&mut stage, &media).expect("encrypt");
        let enc = out.tracks[0].spec.protection.as_ref().expect("Some");
        assert_eq!(enc.tenc.default_per_sample_iv_size, 8);
        assert!(
            out.tracks[0]
                .samples
                .iter()
                .all(|s| s.protection.as_ref().expect("Some").iv.len() == 8)
        );
    }

    #[test]
    fn cenc_sequential_16_byte_ivs_overlap_is_rejected() {
        let media = clear_media();
        let n = media.tracks[0].samples.len();
        let ivs: Vec<Vec<u8>> = (0..n)
            .map(|i| {
                let mut iv = alloc::vec![0u8; 16];
                iv[14] = (i >> 8) as u8;
                iv[15] = i as u8;
                iv
            })
            .collect();
        let unique: BTreeSet<&Vec<u8>> = ivs.iter().collect();
        assert_eq!(unique.len(), n, "the test IVs must all differ");
        let mut cfg = cenc_cfg();
        cfg.iv = IvGen::Explicit(ivs);
        let mut stage = CencEncryptStage::new(KEY, cfg).expect("config");
        let err = drive(&mut stage, &media).expect_err("overlapping ranges");
        assert!(matches!(err, Error::InvalidInput(_)), "got {err:?}");
    }

    const LONG_RUN_SAMPLES: usize = 2_000;

    #[test]
    fn counter_mode_keeps_constant_overlap_state_over_a_long_run() {
        let media = clear_media();
        let track = &media.tracks[0];
        let id = track.spec.track_id;
        let template = crate::Sample::timed(alloc::vec![0u8; 16], 0, 0, None);
        let mut cfg = cenc_cfg();
        cfg.subsample = SubsamplePolicy::WholeSample;
        let mut stage = CencEncryptStage::new(KEY, cfg).expect("config");
        stage
            .feed(MuxInput::Track(Box::new(track.spec.clone())), Instant::ZERO)
            .expect("track");
        for _ in 0..LONG_RUN_SAMPLES {
            stage
                .feed(
                    MuxInput::Sample {
                        track: id,
                        sample: template.clone(),
                    },
                    Instant::ZERO,
                )
                .expect("sample");
            while stage.poll().is_some() {}
        }
        assert_eq!(stage.next_counter(), LONG_RUN_SAMPLES as u64);
        assert_eq!(stage.recorded_ranges(), 0);
        assert!(stage.counter_high_water() > 0);
    }

    #[test]
    fn explicit_mode_map_is_bounded_by_the_callers_list() {
        const LIST: usize = 64;
        let media = clear_media();
        let track = &media.tracks[0];
        let id = track.spec.track_id;
        let ivs: Vec<Vec<u8>> = (0..LIST)
            .map(|i| ((i as u64) << 32).to_be_bytes().to_vec())
            .collect();
        let mut cfg = cenc_cfg();
        cfg.subsample = SubsamplePolicy::WholeSample;
        cfg.iv = IvGen::Explicit(ivs);
        let mut stage = CencEncryptStage::new(KEY, cfg).expect("config");
        stage
            .feed(MuxInput::Track(Box::new(track.spec.clone())), Instant::ZERO)
            .expect("track");
        let template = crate::Sample::timed(alloc::vec![0u8; 16], 0, 0, None);
        for _ in 0..LIST {
            stage
                .feed(
                    MuxInput::Sample {
                        track: id,
                        sample: template.clone(),
                    },
                    Instant::ZERO,
                )
                .expect("sample");
        }
        assert_eq!(stage.recorded_ranges(), LIST);
        let beyond = stage.feed(
            MuxInput::Sample {
                track: id,
                sample: template,
            },
            Instant::ZERO,
        );
        assert!(
            matches!(beyond, Err(Error::CencIvList { .. })),
            "{beyond:?}"
        );
        assert_eq!(stage.recorded_ranges(), LIST);
    }

    #[test]
    fn counter_mode_still_refuses_a_reused_counter_range() {
        let mut stage = CencEncryptStage::new(KEY, cenc_cfg()).expect("config");
        let iv = 5u64.to_be_bytes();
        stage.check_ctr_range(&iv, 32, &[]).expect("first");
        let earlier = 4u64.to_be_bytes();
        stage
            .check_ctr_range(&earlier, 32, &[])
            .expect_err("a counter behind the high-water mark");
        stage
            .check_ctr_range(&iv, 32, &[])
            .expect_err("the same counter again");
    }

    #[test]
    fn cbcs_sequential_16_byte_ivs_accepted() {
        let media = clear_media();
        let n = media.tracks[0].samples.len();
        let ivs: Vec<Vec<u8>> = (0..n)
            .map(|i| {
                let mut iv = alloc::vec![0u8; 16];
                iv[14] = (i >> 8) as u8;
                iv[15] = i as u8;
                iv
            })
            .collect();
        let mut cfg = EncryptConfig::new(
            CencScheme::Cbcs,
            KID,
            SubsamplePolicy::WholeSample,
            IvGen::Counter { base: 0 },
        );
        cfg.iv = IvGen::Explicit(ivs);
        let mut stage = CencEncryptStage::new(KEY, cfg).expect("config");
        drive(&mut stage, &media).expect("cbcs accepts sequential IVs");
    }

    #[test]
    fn cbcs_zero_crypt_block_pattern_errors() {
        let cfg = EncryptConfig::new(
            CencScheme::Cbcs,
            KID,
            SubsamplePolicy::WholeSample,
            IvGen::Counter { base: 0 },
        )
        .with_pattern((0, 9));
        assert!(matches!(
            CencEncryptStage::new(KEY, cfg),
            Err(Error::InvalidInput(_))
        ));
    }

    #[test]
    fn constant_iv_under_cenc_errors() {
        let cfg = cenc_cfg_with(IvGen::Constant([0x5Au8; KEY_LEN]));
        assert!(matches!(
            CencEncryptStage::new(KEY, cfg),
            Err(Error::InvalidInput(_))
        ));
    }

    #[test]
    fn counter_ivs_are_unique_across_tracks_and_continuous_in_feed_order() {
        const BASE: u64 = 0x0102_0304_0506_0708;
        let media = multi_track_media();
        let cfg = EncryptConfig::new(
            CencScheme::Cenc,
            KID,
            SubsamplePolicy::WholeSample,
            IvGen::Counter { base: BASE },
        );
        let mut stage = CencEncryptStage::new(KEY, cfg).expect("config");
        let out = drive(&mut stage, &media).expect("encrypt");
        let ivs: Vec<Bytes> = out
            .tracks
            .iter()
            .flat_map(|t| {
                t.samples
                    .iter()
                    .map(|s| s.protection.as_ref().expect("Some").iv.clone())
            })
            .collect();
        let unique: BTreeSet<&Bytes> = ivs.iter().collect();
        assert_eq!(unique.len(), ivs.len(), "every IV is unique");
        for (i, iv) in ivs.iter().enumerate() {
            assert_eq!(&iv[..], &(BASE + i as u64).to_be_bytes()[..]);
        }
        assert_eq!(
            stage.next_counter(),
            BASE + u64::try_from(ivs.len()).expect("sample count")
        );
    }

    #[test]
    fn successive_runs_on_one_stage_produce_disjoint_ivs() {
        let cfg = cenc_cfg();
        let mut stage = CencEncryptStage::new(KEY, cfg).expect("config");
        let a = drive(&mut stage, &clear_media()).expect("first");
        let b = drive(&mut stage, &clear_media()).expect("second");
        let ivs_a: BTreeSet<Vec<u8>> = a.tracks[0]
            .samples
            .iter()
            .map(|s| s.protection.as_ref().expect("Some").iv.to_vec())
            .collect();
        let ivs_b: BTreeSet<Vec<u8>> = b.tracks[0]
            .samples
            .iter()
            .map(|s| s.protection.as_ref().expect("Some").iv.to_vec())
            .collect();
        assert!(ivs_a.is_disjoint(&ivs_b), "one key, disjoint IVs");
    }

    #[test]
    fn counter_overflow_is_rejected() {
        let media = clear_media();
        let cfg = cenc_cfg_with(IvGen::Counter { base: u64::MAX });
        let mut stage = CencEncryptStage::new(KEY, cfg).expect("config");
        let err = drive(&mut stage, &media).expect_err("counter overflow");
        assert!(matches!(err, Error::InvalidInput(_)));
        assert_eq!(stage.next_counter(), u64::MAX);
    }

    #[test]
    fn unannounced_track_errors() {
        let media = clear_media();
        let sample = media.tracks[0].samples[0].clone();
        let mut stage = CencEncryptStage::new(KEY, cenc_cfg()).expect("config");
        let err = stage
            .feed(
                MuxInput::Sample {
                    track: media.tracks[0].spec.track_id,
                    sample,
                },
                Instant::ZERO,
            )
            .expect_err("track not announced");
        assert!(matches!(err, Error::UnannouncedTrack { .. }));
    }

    #[test]
    fn real_fixture_samples_take_the_zero_copy_fast_path() {
        let mut media = clear_media();
        let track = &mut media.tracks[0];
        assert!(track.samples.len() > 1, "fixture must carry samples");
        for sample in &mut track.samples {
            let took_fast_path =
                cenc_crypto::rewrite_in_place(&mut sample.data, |_buf| Ok(())).expect("no-op ok");
            assert!(took_fast_path, "freshly-demuxed samples are uniquely owned");
        }
    }

    fn distinct_ivs(n: usize, len: usize) -> Vec<Vec<u8>> {
        (0..n)
            .map(|i| {
                let mut iv = alloc::vec![0xABu8; len];
                iv[len - 5] = (i & 0xFF) as u8;
                iv[len - 6] = ((i >> 8) & 0xFF) as u8;
                iv[len - 7] = ((i >> 16) & 0xFF) as u8;
                iv[len - 8] = ((i >> 24) & 0xFF) as u8;
                iv
            })
            .collect()
    }
    fn av1_map(
        scheme: CencScheme,
        sample_len: usize,
        ranges: &[core::ops::Range<usize>],
    ) -> Vec<(u16, u32)> {
        av1_entries(sample_len, ranges, scheme)
            .expect("map")
            .iter()
            .map(|entry| (entry.bytes_of_clear_data, entry.bytes_of_protected_data))
            .collect()
    }

    fn tile(start: usize, end: usize) -> core::ops::Range<usize> {
        start..end
    }

    #[test]
    fn vp9_entries_clear_every_header_and_align_the_protected_part() {
        let bits = "10000010".to_owned()
            + "01001001"
            + "10000011"
            + "01000010"
            + "0000"
            + "0000000000000111"
            + "0000000000000111"
            + "0"
            + "1"
            + "0"
            + "00"
            + "000000"
            + "000"
            + "0"
            + "00000000"
            + "000"
            + "0"
            + "0"
            + "0000000000000010"
            + "0000000";
        let mut header = Vec::new();
        for chunk in bits.as_bytes().chunks(8) {
            header.push(
                chunk
                    .iter()
                    .fold(0u8, |value, bit| (value << 1) | u8::from(*bit == b'1')),
            );
        }
        assert_eq!(header.len(), 15);
        let limits = Vp9Limits::for_profile(broadcast_core::Profile::Embedded);
        let mut cenc_sample = header.clone();
        cenc_sample.extend_from_slice(&[0x55; 21]);
        let map = vp9_subsamples(
            CencScheme::Cenc,
            &cenc_sample,
            &limits,
            &mut Vp9StreamState::default(),
        )
        .unwrap();
        assert_eq!(map.len(), 1);
        assert_eq!(
            (map[0].bytes_of_clear_data, map[0].bytes_of_protected_data),
            (20, 16)
        );
        let mut cbcs_sample = header;
        cbcs_sample.extend_from_slice(&[0x55; 20]);
        let map = vp9_subsamples(
            CencScheme::Cbcs,
            &cbcs_sample,
            &limits,
            &mut Vp9StreamState::default(),
        )
        .unwrap();
        assert_eq!(map.len(), 1);
        let clear = Vp9FrameHeader::parse(&cbcs_sample, &mut Vp9StreamState::default(), &limits)
            .unwrap()
            .uncompressed_header_len();
        assert_eq!(usize::from(map[0].bytes_of_clear_data), clear);
        assert_eq!(
            map[0].bytes_of_protected_data as usize,
            cbcs_sample.len() - clear
        );
        assert!(
            vp9_subsamples(
                CencScheme::Cbc1,
                &cenc_sample,
                &limits,
                &mut Vp9StreamState::default()
            )
            .is_err()
        );
    }

    #[test]
    fn vp9_subsamples_split_a_superframe() {
        let bits = "10000010".to_owned()
            + "01001001"
            + "10000011"
            + "01000010"
            + "0000"
            + "0000000000000111"
            + "0000000000000111"
            + "0"
            + "1"
            + "0"
            + "00"
            + "000000"
            + "000"
            + "0"
            + "00000000"
            + "000"
            + "0"
            + "0"
            + "0000000000000010"
            + "0000000";
        let mut header = Vec::new();
        for chunk in bits.as_bytes().chunks(8) {
            header.push(
                chunk
                    .iter()
                    .fold(0u8, |value, bit| (value << 1) | u8::from(*bit == b'1')),
            );
        }
        let limits = Vp9Limits::for_profile(broadcast_core::Profile::Embedded);
        let mut payload = header;
        payload.extend_from_slice(&[0x33; 16]);
        let index = SuperframeIndex::new(&[payload.len(), payload.len()]).unwrap();
        let mut sample = payload.clone();
        sample.extend_from_slice(&payload);
        index.serialize_append(&mut sample).unwrap();
        let map = vp9_subsamples(
            CencScheme::Cenc,
            &sample,
            &limits,
            &mut Vp9StreamState::default(),
        )
        .expect("superframe map");
        assert_eq!(
            map.iter()
                .map(|entry| (entry.bytes_of_clear_data, entry.bytes_of_protected_data))
                .collect::<Vec<_>>(),
            vec![(15, 16), (15, 16), (4, 0)],
        );
    }

    #[test]
    fn av1_entries_follow_the_binding_per_tile_rules() {
        assert_eq!(
            av1_map(CencScheme::Cenc, 20, &[tile(5, 15)]),
            vec![(20, 0)],
            "a ten-byte tile joins the clear run"
        );
        assert_eq!(
            av1_map(CencScheme::Cenc, 24, &[tile(3, 19)]),
            vec![(3, 16), (5, 0)]
        );
        assert_eq!(
            av1_map(CencScheme::Cenc, 24, &[tile(2, 19)]),
            vec![(3, 16), (5, 0)]
        );
        assert_eq!(
            av1_map(CencScheme::Cenc, 40, &[4..20, 20..37]),
            vec![(4, 16), (1, 16), (3, 0)]
        );
        assert_eq!(
            av1_map(CencScheme::Cenc, 70_020, &[tile(70_000, 70_016)]),
            vec![(u16::MAX, 0), (4_465, 16), (4, 0)]
        );
        assert_eq!(
            av1_map(CencScheme::Cbcs, 30, &[tile(7, 24)]),
            vec![(7, 17), (6, 0)]
        );
    }
}
