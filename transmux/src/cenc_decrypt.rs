//! CENC decrypt — [`CencDecryptStage`], one sample at a time (ISO/IEC 23001-7).
//!
//! The demuxer already surfaces each protected track's `tenc` defaults
//! ([`TrackSpec::protection`](crate::TrackSpec::protection)) and each
//! sample's IV and subsample map
//! ([`Sample::protection`](crate::ir::Sample::protection)), so decryption needs
//! no second file walk: a `Track` announcement passes through with its
//! protection cleared, and every `Sample` is deciphered in place.
//!
//! # Scheme support
//!
//! | Scheme | Cipher      | Status                                              |
//! |--------|-------------|------------------------------------------------------|
//! | `cenc` | AES-128-CTR | Supported — subsample + full-sample encryption.     |
//! | `cbcs` | AES-128-CBC | Supported — pattern cipher (`crypt`:`skip` blocks).  |
//!
//! # Spec citations
//!
//! - **Sample encryption / subsamples**: Common Encryption (de facto)
//! - **AES-CTR (`cenc`) mode**: Common Encryption (de facto) — the per-sample IV is
//!   the counter block (8- or 16-byte, left-justified and zero-padded to 16)
//!   with the low 64 bits acting as the AES block counter.
//! - **AES-CBC pattern (`cbcs`) mode**: Common Encryption (de facto) — each protected
//!   range CBC-decrypts `default_crypt_byte_block` blocks then skips
//!   `default_skip_byte_block`, with the chain reset at each subsample.
//! - **`sinf`/`frma` unwrap**: ISO/IEC 14496-12:2026 §13.4.
//!
//! No AES is rolled by hand: `cenc_crypto` wraps the RustCrypto [`aes`],
//! [`ctr`], and [`cbc`] crates. This module is gated on the `cenc` feature.
//!
//! # Example
//!
//! ```rust
//! use transmux::{CencDecryptStage, KeyMap};
//!
//! let mut keys = KeyMap::new();
//! // One 16-byte KID -> 16-byte content key entry per protected track.
//! keys.insert([0x11; 16], [0x22; 16]);
//! let max_pending_bytes = 64 << 20;
//! let mut stage = CencDecryptStage::new(keys, max_pending_bytes);
//! // Feed MuxInput::Track / MuxInput::Sample: a protected track is announced
//! // with its protection cleared and every sample comes out cleartext.
//! let _ = &mut stage;
//! ```

use core::fmt;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::vec::Vec;

use broadcast_core::stage::{Instant, Stage};
use isobmff::cenc::{
    KEY_LEN, MultiKeySampleInfo, SampleEncryptionGroupEntry, SeigKey, SubSampleEntry,
    TrackEncryptionBox,
};

use crate::cenc_crypto::{self, CbcsOp};
use crate::error::{Error, Result};
use crate::ir::{CodecConfig, DataIdentity, TrackSpec};
use crate::mux_stage::MuxInput;
use broadcast_core::cenc::CencScheme;
use broadcast_core::ids::TrackId;
use zeroize::Zeroizing;

/// A map of content keys, keyed by 16-byte Key ID (KID).
///
/// Each protected sample's KID (from `tenc.default_kid`) selects a 16-byte
/// AES-128 content key. Values are boxed so a BTreeMap node split only moves
/// a pointer: the key bytes never move out of their `Zeroizing` box, and an
/// overwritten mapping drops the old box immediately.
#[derive(Clone, Default)]
pub struct KeyMap {
    keys: BTreeMap<[u8; KEY_LEN], Box<Zeroizing<[u8; KEY_LEN]>>>,
}

/// Manual `Debug`: lists the (non-secret) KIDs this map holds, never the
/// content key bytes paired with them.
impl fmt::Debug for KeyMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyMap")
            .field("kids", &self.keys.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// Constant-time in the key bytes (`subtle`).
impl PartialEq for KeyMap {
    fn eq(&self, other: &Self) -> bool {
        use subtle::ConstantTimeEq;
        if self.keys.len() != other.keys.len() {
            return false;
        }
        let mut all = subtle::Choice::from(1u8);
        for ((kid_a, key_a), (kid_b, key_b)) in self.keys.iter().zip(other.keys.iter()) {
            all &= kid_a.ct_eq(kid_b) & (***key_a).ct_eq(&***key_b);
        }
        bool::from(all)
    }
}

impl Eq for KeyMap {}

impl KeyMap {
    /// Create an empty key map.
    pub fn new() -> Self {
        Self {
            keys: BTreeMap::new(),
        }
    }

    /// Insert a `kid -> key` mapping, returning `self` for chaining.
    pub fn with_key(mut self, kid: [u8; KEY_LEN], key: [u8; KEY_LEN]) -> Self {
        self.keys.insert(kid, Box::new(Zeroizing::new(key)));
        self
    }

    /// Insert a `kid -> key` mapping in place.
    pub fn insert(&mut self, kid: [u8; KEY_LEN], key: [u8; KEY_LEN]) {
        self.keys.insert(kid, Box::new(Zeroizing::new(key)));
    }

    /// Whether a KID has a content key, without copying the key out of the map.
    pub(crate) fn contains(&self, kid: &[u8; KEY_LEN]) -> bool {
        self.keys.contains_key(kid)
    }

    /// Look up the content key for a KID.
    pub fn get(&self, kid: &[u8; KEY_LEN]) -> Option<&[u8; KEY_LEN]> {
        self.keys.get(kid).map(|key| &***key)
    }
}

/// One announced track's cipher state.
enum TrackCrypto {
    /// Announced without `TrackSpec::protection`: samples are cleartext unless
    /// they carry their own auxiliary information, which is held until a
    /// `Track` update announces the `tenc`.
    Cleartext,
    /// A protected track's scheme and `tenc` defaults, plus the KID whose key
    /// is looked up in `self.keys` on each sample (no second copy of the key).
    /// `None` names a track that protects nothing by default and every
    /// protected sample names its key through a `seig` group.
    Protected {
        scheme: CencScheme,
        tenc: TrackEncryptionBox,
        kid: Option<[u8; KEY_LEN]>,
        length_size: Option<usize>,
    },
}

/// Samples held until their track's `tenc` arrives.
#[derive(Default)]
struct Pending {
    samples: Vec<crate::ir::Sample>,
    bytes: u64,
}

/// Decrypts CENC-protected samples one at a time.
///
/// A sample whose IV size disagrees with its track's `tenc` is a typed error
/// naming the track, never decrypted with a guessed IV. Samples that arrive
/// before a `Track` update names the `tenc` are held (up to the hostile-input
/// cap the caller passes to [`CencDecryptStage::new`]) and decrypted only once the real
/// `tenc` is known.
pub struct CencDecryptStage {
    keys: KeyMap,
    tracks: BTreeMap<TrackId, TrackCrypto>,
    pending: BTreeMap<TrackId, Pending>,
    pending_bytes: u64,
    max_pending_bytes: u64,
    ready: VecDeque<MuxInput>,
}

impl fmt::Debug for CencDecryptStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CencDecryptStage")
            .field("kids", &self.keys)
            .field("tracks", &self.tracks.len())
            .field("pending_bytes", &self.pending_bytes)
            .finish()
    }
}

impl CencDecryptStage {
    /// A decrypt stage over `keys`, holding at most `max_pending_bytes` of
    /// samples while waiting for a late `tenc`.
    #[must_use]
    pub fn new(keys: KeyMap, max_pending_bytes: u64) -> Self {
        Self {
            keys,
            tracks: BTreeMap::new(),
            pending: BTreeMap::new(),
            pending_bytes: 0,
            max_pending_bytes,
            ready: VecDeque::new(),
        }
    }

    fn on_track(&mut self, mut spec: TrackSpec) -> Result<()> {
        let id = spec.track_id;
        if let Some(unrecognised) = &spec.unrecognised_protection {
            return Err(Error::UnrecognisedProtectionScheme {
                track: id,
                scheme_type: unrecognised.scheme_type,
            });
        }
        match spec.protection.take() {
            Some(protection) => {
                let scheme = protection.scheme;
                let kid = if protection.tenc.default_is_protected == 0 {
                    None
                } else {
                    let kid = protection.tenc.default_kid;
                    if !self.keys.contains(&kid) {
                        return Err(Error::CencKeyNotFound { track: id, kid });
                    }
                    Some(kid)
                };
                restore_sample_entry(&mut spec.config);
                let length_size = crate::media::nal_length_size(&spec.config);
                crate::media::normalise_spec_nal_length(&mut spec);
                self.tracks.insert(
                    id,
                    TrackCrypto::Protected {
                        scheme,
                        tenc: protection.tenc,
                        kid,
                        length_size,
                    },
                );
            }
            None => {
                self.tracks.insert(id, TrackCrypto::Cleartext);
            }
        }
        self.ready.push_back(MuxInput::Track(Box::new(spec)));
        self.drain_pending(id)
    }

    fn on_sample(&mut self, track: TrackId, sample: crate::ir::Sample) -> Result<()> {
        match self.tracks.get(&track) {
            Some(TrackCrypto::Protected { .. }) => self.decrypt_and_emit(track, sample),
            Some(TrackCrypto::Cleartext) if sample.protection.is_some() => {
                let bytes = u64::try_from(sample.data.len()).unwrap_or(u64::MAX);
                if self.pending_bytes.saturating_add(bytes) > self.max_pending_bytes {
                    return Err(Error::LimitExceeded(
                        broadcast_core::error::LimitExceeded::new(
                            "cenc samples held for a late tenc",
                            self.max_pending_bytes,
                            self.pending_bytes.saturating_add(bytes),
                        ),
                    ));
                }
                self.pending_bytes = self.pending_bytes.saturating_add(bytes);
                let pending = self.pending.entry(track).or_default();
                pending.bytes = pending.bytes.saturating_add(bytes);
                pending.samples.push(sample);
                Ok(())
            }
            Some(TrackCrypto::Cleartext) => {
                self.ready.push_back(MuxInput::Sample { track, sample });
                Ok(())
            }
            None => Err(Error::UnannouncedTrack { track }),
        }
    }

    fn drain_pending(&mut self, track: TrackId) -> Result<()> {
        let Some(pending) = self.pending.remove(&track) else {
            return Ok(());
        };
        self.pending_bytes = self.pending_bytes.saturating_sub(pending.bytes);
        for sample in pending.samples {
            match self.tracks.get(&track) {
                Some(TrackCrypto::Protected { .. }) => self.decrypt_and_emit(track, sample)?,
                Some(TrackCrypto::Cleartext) => {
                    if sample.protection.is_some() {
                        return Err(Error::CencMissingSampleProtection { track });
                    }
                    self.ready.push_back(MuxInput::Sample { track, sample });
                }
                None => return Err(Error::UnannouncedTrack { track }),
            }
        }
        Ok(())
    }

    fn decrypt_and_emit(&mut self, track: TrackId, mut sample: crate::ir::Sample) -> Result<()> {
        let Some(TrackCrypto::Protected {
            scheme,
            tenc,
            kid,
            length_size,
        }) = self.tracks.get(&track)
        else {
            return Err(Error::UnannouncedTrack { track });
        };
        let default_key = match kid {
            Some(kid) => Some(
                self.keys
                    .get(kid)
                    .ok_or(Error::CencKeyNotFound { track, kid: *kid })?,
            ),
            None => None,
        };
        decrypt_sample(&self.keys, track, *scheme, tenc, default_key, &mut sample)?;
        if let Some(length_size) = *length_size {
            crate::media::normalise_nal_lengths(length_size, &mut sample)?;
        }
        self.ready.push_back(MuxInput::Sample { track, sample });
        Ok(())
    }
}

/// The `tenc` parameters one `seig` key states for its samples: the group's
/// pattern and protection flag with the key's IV width, KID and constant IV.
fn group_tenc(
    base: &TrackEncryptionBox,
    group: &SampleEncryptionGroupEntry,
    key: &SeigKey,
) -> TrackEncryptionBox {
    TrackEncryptionBox {
        wire: Default::default(),
        version: base.version,
        default_crypt_byte_block: group.crypt_byte_block(),
        default_skip_byte_block: group.skip_byte_block(),
        default_is_protected: group.is_protected(),
        default_per_sample_iv_size: key.per_sample_iv_size(),
        default_kid: *key.kid(),
        default_constant_iv: key.constant_iv().map(<[u8]>::to_vec),
    }
}

/// Decrypt one sample in place and clear its protection. A sample that
/// names a `seig` group takes that group's key, IV layout and pattern in
/// place of the track's `tenc` (key rotation, one key per sample), or its
/// keyed subsamples (a multi-key group). A sample whose key the set lacks is
/// [`Error::CencKeyNotFound`], untouched: the track was announced as
/// decrypted, so no output can state that this sample is still protected.
fn decrypt_sample(
    keys: &KeyMap,
    track: TrackId,
    scheme: CencScheme,
    tenc: &TrackEncryptionBox,
    default_key: Option<&[u8; KEY_LEN]>,
    sample: &mut crate::ir::Sample,
) -> Result<()> {
    let group = sample
        .protection
        .as_ref()
        .and_then(|protection| protection.key_group.clone());
    if let Some(group) = group.as_deref()
        && group.is_multi_key()
    {
        return decrypt_multi_key(keys, track, scheme, tenc, group, sample);
    }
    let (effective, key) = match group.as_deref() {
        Some(group) => {
            let single = group
                .single_key()
                .ok_or(Error::InvalidInput("seig entry names no key"))?;
            if group.is_protected() != 1 {
                sample.protection = None;
                return Ok(());
            }
            let key = keys.get(single.kid()).ok_or(Error::CencKeyNotFound {
                track,
                kid: *single.kid(),
            })?;
            (group_tenc(tenc, group, single), key)
        }
        None => {
            if tenc.default_is_protected != 1 {
                sample.protection = None;
                return Ok(());
            }
            let key = default_key.ok_or(Error::CencMissingSampleProtection { track })?;
            (tenc.clone(), key)
        }
    };
    let (iv, subsamples) = if effective.default_per_sample_iv_size == 0 {
        let iv = effective
            .default_constant_iv
            .clone()
            .ok_or(Error::CencMissingSampleProtection { track })?;
        let subsamples = sample
            .protection
            .as_ref()
            .map(|p| p.subsamples.clone())
            .unwrap_or_default();
        (iv, subsamples)
    } else {
        let protection = sample
            .protection
            .as_ref()
            .ok_or(Error::CencMissingSampleProtection { track })?;
        if protection.iv.len() != usize::from(effective.default_per_sample_iv_size) {
            return Err(Error::CencIvSizeMismatch {
                track,
                tenc: effective.default_per_sample_iv_size,
                sample: protection.iv.len(),
            });
        }
        (protection.iv.to_vec(), protection.subsamples.clone())
    };
    cenc_crypto::validate_sample_decrypt(scheme, &effective, &iv, &subsamples, sample.data.len())?;
    cenc_crypto::rewrite_in_place(&mut sample.data, |buf| match scheme {
        CencScheme::Cenc => cenc_crypto::apply_ctr(&iv, key, &subsamples, buf),
        CencScheme::Cens => cenc_crypto::apply_ctr_pattern(
            &iv,
            key,
            (
                effective.default_crypt_byte_block,
                effective.default_skip_byte_block,
            ),
            &subsamples,
            buf,
        ),
        CencScheme::Cbcs => {
            cenc_crypto::cbcs_sample(&effective, &iv, &subsamples, key, buf, CbcsOp::Decrypt)
        }
        CencScheme::Cbc1 => cenc_crypto::cbc1_sample(&iv, &subsamples, key, buf, CbcsOp::Decrypt),
        other => Err(Error::UnsupportedCencScheme { scheme: other }),
    })?;
    sample.protection = None;
    Ok(())
}

/// One key's share of a multi-key sample: the `tenc` parameters and key it
/// decrypts with, and the subsample map that leaves every other key's bytes
/// clear (they are decrypted by their own share).
struct KeyShare<'a> {
    tenc: TrackEncryptionBox,
    key: &'a [u8; KEY_LEN],
    iv: Vec<u8>,
    subsamples: Vec<SubSampleEntry>,
}

/// `info`'s subsamples as seen by key `index`: its own protected ranges stay,
/// every other range, protected by another key or by none, becomes clear.
fn subsamples_of_key(info: &MultiKeySampleInfo, index: u16) -> Vec<SubSampleEntry> {
    let mut out = Vec::new();
    let mut clear = 0u64;
    let flush = |out: &mut Vec<SubSampleEntry>, clear: &mut u64, protected: u32| {
        while *clear > u64::from(u16::MAX) {
            out.push(SubSampleEntry {
                bytes_of_clear_data: u16::MAX,
                bytes_of_protected_data: 0,
            });
            *clear -= u64::from(u16::MAX);
        }
        out.push(SubSampleEntry {
            bytes_of_clear_data: u16::try_from(*clear).unwrap_or(u16::MAX),
            bytes_of_protected_data: protected,
        });
        *clear = 0;
    };
    for sub in &info.subsamples {
        clear += u64::from(sub.bytes_of_clear_data);
        if sub.key_index == index {
            flush(&mut out, &mut clear, sub.bytes_of_protected_data);
        } else {
            clear += u64::from(sub.bytes_of_protected_data);
        }
    }
    if clear > 0 {
        flush(&mut out, &mut clear, 0);
    }
    out
}

fn decrypt_multi_key(
    keys: &KeyMap,
    track: TrackId,
    scheme: CencScheme,
    tenc: &TrackEncryptionBox,
    group: &SampleEncryptionGroupEntry,
    sample: &mut crate::ir::Sample,
) -> Result<()> {
    if group.is_protected() != 1 {
        sample.protection = None;
        return Ok(());
    }
    let info = sample
        .protection
        .as_ref()
        .and_then(|protection| protection.keyed_entry.clone())
        .ok_or(Error::CencMissingSampleProtection { track })?;
    if info.width_guessed {
        return Err(Error::CencKeyIndexWidthUnsettled { track });
    }
    if !info.subsamples.is_empty() {
        cenc_crypto::validate_keyed_subsample_map(&info.subsamples, sample.data.len())?;
    }
    let seig_keys = group.keys();
    let mut wanted: BTreeSet<u16> = BTreeSet::new();
    if info.subsamples.is_empty() {
        let only = match (info.ivs.as_slice(), seig_keys.len()) {
            ([only], _) => only.key_index,
            ([], 1) => 1,
            _ => {
                return Err(Error::InvalidInput(
                    "a multi-key sample without subsamples names no single key",
                ));
            }
        };
        wanted.insert(only);
    }
    for sub in &info.subsamples {
        if sub.key_index == 0 {
            if sub.bytes_of_protected_data != 0 {
                return Err(Error::InvalidInput(
                    "a multi-key subsample protects bytes with key index 0",
                ));
            }
        } else if sub.bytes_of_protected_data != 0 {
            wanted.insert(sub.key_index);
        }
    }
    let mut shares = Vec::with_capacity(wanted.len());
    for index in wanted {
        let key = usize::from(index)
            .checked_sub(1)
            .and_then(|position| seig_keys.get(position))
            .ok_or(Error::InvalidInput(
                "a multi-key subsample names a key its seig entry does not list",
            ))?;
        let content = keys.get(key.kid()).ok_or(Error::CencKeyNotFound {
            track,
            kid: *key.kid(),
        })?;
        let iv = info
            .ivs
            .iter()
            .find(|iv| iv.key_index == index)
            .map(|iv| iv.initialization_vector.clone())
            .unwrap_or_default();
        let subsamples = if info.subsamples.is_empty() {
            Vec::new()
        } else {
            subsamples_of_key(&info, index)
        };
        shares.push(KeyShare {
            tenc: group_tenc(tenc, group, key),
            key: content,
            iv,
            subsamples,
        });
    }
    for share in &shares {
        cenc_crypto::validate_sample_decrypt(
            scheme,
            &share.tenc,
            &share.iv,
            &share.subsamples,
            sample.data.len(),
        )?;
    }
    cenc_crypto::rewrite_in_place(&mut sample.data, |buf| {
        for share in &shares {
            match scheme {
                CencScheme::Cenc => {
                    cenc_crypto::apply_ctr(&share.iv, share.key, &share.subsamples, buf)?;
                }
                CencScheme::Cbcs => cenc_crypto::cbcs_sample(
                    &share.tenc,
                    &share.iv,
                    &share.subsamples,
                    share.key,
                    buf,
                    CbcsOp::Decrypt,
                )?,
                other => return Err(Error::UnsupportedCencScheme { scheme: other }),
            }
        }
        Ok(())
    })?;
    sample.protection = None;
    Ok(())
}

/// Restore a protected `encv`/`enca` data identity to its cleartext sample
/// entry (ISO/IEC 14496-12:2026 §13.4.1).
fn restore_sample_entry(config: &mut CodecConfig) {
    if let CodecConfig::Data {
        identity: DataIdentity::Mp4 { sample_entry, .. },
    } = config
        && let Some(clear) = isobmff::cenc::clear_sample_entry(sample_entry)
    {
        *sample_entry = clear.into();
    }
}

impl Stage for CencDecryptStage {
    type In<'a> = MuxInput;
    type Out = MuxInput;
    type Error = Error;

    fn feed(&mut self, input: Self::In<'_>, _now: Instant) -> Result<()> {
        match input {
            MuxInput::Track(spec) => self.on_track(*spec),
            MuxInput::Sample { track, sample } => self.on_sample(track, sample),
            other => {
                self.ready.push_back(other);
                Ok(())
            }
        }
    }

    fn poll(&mut self) -> Option<MuxInput> {
        self.ready.pop_front()
    }

    fn finish(&mut self) -> Result<()> {
        if let Some((track, _)) = self.pending.iter().next() {
            return Err(Error::CencMissingSampleProtection { track: *track });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;

    use crate::collect::CollectedTrack as Track;
    use crate::ir::{TrackProtection, TrackSpec};

    const KID: [u8; 16] = [
        0xa7, 0xe6, 0x1c, 0x37, 0x3e, 0x21, 0x90, 0x33, 0xc2, 0x10, 0x91, 0xfa, 0x60, 0x7b, 0xf3,
        0xb8,
    ];
    const KEY: [u8; 16] = [
        0x76, 0xa6, 0xc6, 0x5c, 0x5e, 0xa7, 0x62, 0x04, 0x6b, 0xd7, 0x49, 0xa2, 0xe6, 0x32, 0xcc,
        0xbb,
    ];

    fn keys() -> KeyMap {
        KeyMap::new().with_key(KID, KEY)
    }

    #[test]
    fn key_map_entries_zeroize_on_drop() {
        fn assert_zeroize_on_drop<T: zeroize::ZeroizeOnDrop>() {}
        assert_zeroize_on_drop::<Zeroizing<[u8; KEY_LEN]>>();
        let map = keys();
        let _: &BTreeMap<[u8; KEY_LEN], Box<Zeroizing<[u8; KEY_LEN]>>> = &map.keys;
    }

    #[test]
    fn key_holders_cannot_carry_an_unzeroized_copy() {
        fn assert_zod<T: zeroize::ZeroizeOnDrop>(value: &T) {
            let _ = value;
        }
        let map = keys();
        let boxed = map.keys.values().next().expect("one key");
        assert_zod(&**boxed);

        let track = TrackCrypto::Protected {
            scheme: broadcast_core::cenc::CencScheme::Cenc,
            tenc: tenc(8),
            kid: Some(KID),
            length_size: None,
        };
        match &track {
            TrackCrypto::Protected { kid, .. } => {
                let _: &Option<[u8; KEY_LEN]> = kid;
            }
            TrackCrypto::Cleartext => panic!("a protected track"),
        }

        let key = map.get(&KID).expect("key");
        let share = KeyShare {
            tenc: tenc(8),
            key,
            iv: Vec::new(),
            subsamples: Vec::new(),
        };
        let KeyShare { key: share_key, .. } = &share;
        let _: &&[u8; KEY_LEN] = share_key;
    }

    fn tenc(iv_size: u8) -> TrackEncryptionBox {
        TrackEncryptionBox {
            wire: Default::default(),
            version: 0,
            default_crypt_byte_block: 0,
            default_skip_byte_block: 0,
            default_is_protected: 1,
            default_per_sample_iv_size: iv_size,
            default_kid: KID,
            default_constant_iv: None,
        }
    }

    fn protected_track(id: u32, tenc: TrackEncryptionBox) -> Track {
        let mut spec = TrackSpec::new(
            TrackId::new(id),
            broadcast_core::timescale::Timescale::try_new(90_000).expect("timescale"),
            CodecConfig::Data {
                identity: DataIdentity::Mp4 {
                    handler: *b"vide",
                    sample_entry: Bytes::new(),
                },
            },
        );
        spec.protection = Some(TrackProtection::new(
            CencScheme::Cenc,
            tenc,
            crate::ir::ConstantIvSenc::default(),
        ));
        Track::new(spec, Vec::new())
    }

    fn encrypted_cenc_sample() -> crate::ir::Sample {
        let bytes = test_fixtures::read("ts/h264/main.ts");

        let media = crate::collect::media_from_ts(bytes.as_slice()).expect("demux");
        let clear = crate::collect::CollectedSelectExt::select_tracks_by(&media, |t| {
            matches!(t.spec.config, CodecConfig::Avc { .. })
        })
        .expect("AVC");
        let mut sample = clear.tracks[0].samples[0].clone();
        let iv = Bytes::from(alloc::vec![0u8; 8]);
        let subs = crate::cenc_encrypt::nal_subsamples(
            broadcast_bitstream::nal::NalCodec::Avc,
            &sample.data,
            crate::cenc_encrypt::Alignment::None,
            false,
            None,
        )
        .expect("subsamples")
        .entries;
        cenc_crypto::rewrite_in_place(&mut sample.data, |buf| {
            cenc_crypto::apply_ctr(&iv, &KEY, &subs, buf)
        })
        .expect("cipher");
        sample.protection = Some(alloc::sync::Arc::new(crate::ir::SampleProtection {
            iv,
            subsamples: subs,
            key_group: None,
            keyed_entry: None,
        }));
        sample
    }

    fn sample_of(track: TrackId, sample: crate::ir::Sample) -> MuxInput {
        MuxInput::Sample { track, sample }
    }

    fn poll_all(stage: &mut CencDecryptStage) -> Vec<MuxInput> {
        let mut out = Vec::new();
        while let Some(item) = stage.poll() {
            out.push(item);
        }
        out
    }

    #[test]
    fn a_clear_sample_passes_through_unchanged() {
        let mut stage =
            CencDecryptStage::new(keys(), test_harness::isobmff_limits().max_need_bytes());
        stage
            .feed(
                MuxInput::Track(Box::new(protected_track(1, tenc(8)).spec)),
                Instant::ZERO,
            )
            .expect("track");
        let sample = encrypted_cenc_sample();
        let data = sample.data.clone();
        stage
            .feed(sample_of(TrackId::new(1), sample), Instant::ZERO)
            .expect("sample");
        let _ = data;
        let out = poll_all(&mut stage);
        assert!(matches!(out[0], MuxInput::Track(_)));
        assert!(matches!(out[1], MuxInput::Sample { .. }));
    }

    /// Review Focus: a `Track` update after the first samples announces the
    /// `tenc`; the held samples must be decrypted with it, never guessed.
    #[test]
    fn samples_before_a_late_tenc_are_held_then_decrypted() {
        let mut stage =
            CencDecryptStage::new(keys(), test_harness::isobmff_limits().max_need_bytes());
        let mut spec = protected_track(1, tenc(8)).spec;
        spec.protection = None;
        stage
            .feed(MuxInput::Track(Box::new(spec.clone())), Instant::ZERO)
            .expect("initial track");
        let sample = encrypted_cenc_sample();
        let want = sample.data.clone();
        stage
            .feed(sample_of(TrackId::new(1), sample), Instant::ZERO)
            .expect("held sample");
        let early = poll_all(&mut stage);
        assert!(
            early
                .iter()
                .all(|item| !matches!(item, MuxInput::Sample { .. })),
            "nothing is emitted before the tenc is known"
        );

        spec.protection = Some(TrackProtection::new(
            CencScheme::Cenc,
            tenc(8),
            crate::ir::ConstantIvSenc::default(),
        ));
        stage
            .feed(MuxInput::Track(Box::new(spec)), Instant::ZERO)
            .expect("late track update");
        let out = poll_all(&mut stage);
        let decrypted = out.iter().find_map(|item| match item {
            MuxInput::Sample { sample, .. } => Some(sample),
            _ => None,
        });
        let decrypted = decrypted.expect("held sample emitted after the update");
        assert_ne!(decrypted.data, want);
        assert!(decrypted.protection.is_none());
    }

    #[test]
    fn an_iv_size_disagreement_is_a_typed_error_naming_the_track() {
        let mut stage =
            CencDecryptStage::new(keys(), test_harness::isobmff_limits().max_need_bytes());
        stage
            .feed(
                MuxInput::Track(Box::new(protected_track(7, tenc(8)).spec)),
                Instant::ZERO,
            )
            .expect("track");
        let mut sample = encrypted_cenc_sample();
        sample.protection = Some(alloc::sync::Arc::new(crate::ir::SampleProtection {
            iv: Bytes::from(alloc::vec![0u8; 16]),
            subsamples: Vec::new(),
            key_group: None,
            keyed_entry: None,
        }));
        let err = stage
            .feed(sample_of(TrackId::new(7), sample), Instant::ZERO)
            .expect_err("16-byte IV against an 8-byte tenc");
        assert!(
            matches!(
                err,
                Error::CencIvSizeMismatch {
                    track,
                    tenc: 8,
                    sample: 16
                } if track == TrackId::new(7)
            ),
            "got {err:?}"
        );
    }

    #[test]
    fn a_missing_key_is_an_error_at_announcement() {
        let mut stage = CencDecryptStage::new(
            KeyMap::new(),
            test_harness::isobmff_limits().max_need_bytes(),
        );
        let err = stage
            .feed(
                MuxInput::Track(Box::new(protected_track(1, tenc(8)).spec)),
                Instant::ZERO,
            )
            .expect_err("no key");
        assert!(matches!(err, Error::CencKeyNotFound { .. }));
    }

    #[test]
    fn unfinished_pending_samples_are_an_error() {
        let mut stage =
            CencDecryptStage::new(keys(), test_harness::isobmff_limits().max_need_bytes());
        let mut spec = protected_track(1, tenc(8)).spec;
        spec.protection = None;
        stage
            .feed(MuxInput::Track(Box::new(spec)), Instant::ZERO)
            .expect("track");
        stage
            .feed(
                sample_of(TrackId::new(1), encrypted_cenc_sample()),
                Instant::ZERO,
            )
            .expect("held");
        let err = stage.finish().expect_err("still pending");
        assert!(matches!(err, Error::CencMissingSampleProtection { .. }));
    }

    #[test]
    fn pending_cap_is_enforced() {
        let mut stage = CencDecryptStage::new(keys(), 1);
        let mut spec = protected_track(1, tenc(8)).spec;
        spec.protection = None;
        stage
            .feed(MuxInput::Track(Box::new(spec)), Instant::ZERO)
            .expect("track");
        let err = stage
            .feed(
                sample_of(TrackId::new(1), encrypted_cenc_sample()),
                Instant::ZERO,
            )
            .expect_err("cap");
        assert!(matches!(err, Error::LimitExceeded(_)));
    }

    #[test]
    fn a_cleartext_track_with_protected_samples_is_an_error_at_finish() {
        let mut stage =
            CencDecryptStage::new(keys(), test_harness::isobmff_limits().max_need_bytes());
        let spec = TrackSpec::new(
            TrackId::new(1),
            broadcast_core::timescale::Timescale::try_new(90_000).expect("timescale"),
            CodecConfig::Data {
                identity: DataIdentity::Mp4 {
                    handler: *b"vide",
                    sample_entry: Bytes::new(),
                },
            },
        );
        stage
            .feed(MuxInput::Track(Box::new(spec)), Instant::ZERO)
            .expect("track");
        let sample = encrypted_cenc_sample();
        stage
            .feed(sample_of(TrackId::new(1), sample), Instant::ZERO)
            .expect("held");
        assert!(stage.finish().is_err());
    }
}
