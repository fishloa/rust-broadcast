//! CENC cipher core — shared by decrypt and encrypt. The four schemes' rules are
//! verified against MPEG's file-format conformance files, Bento4 `mp4encrypt`/
//! `mp4decrypt`, GPAC `MP4Box`/`gpac` and FFmpeg, not read from a held page of
//! ISO/IEC 23001-7; the evidence table, with the points where the tools
//! disagree, is `private/specs-verified/de-facto/isobmff/cenc.md`.
//!
//! - `cenc`: AES-128-CTR over every protected range, the counter running on
//!   across the ranges of one sample ([`apply_ctr`]).
//! - `cens`: AES-128-CTR over a crypt/skip block pattern that restarts at each
//!   subsample's protected range, the counter consuming only encrypted blocks
//!   ([`apply_ctr_pattern`]).
//! - `cbc1`: AES-128-CBC over whole blocks, the chain running on from one
//!   subsample's last ciphertext block into the next, a trailing partial block
//!   clear ([`cbc1_sample`]).
//! - `cbcs`: AES-128-CBC over a crypt/skip block pattern, the chain restarting
//!   at each subsample ([`cbcs_sample`]).
//!
//! AES-128-CTR is symmetric (the same keystream walk both encrypts and
//! decrypts), so [`apply_ctr`] and [`apply_ctr_pattern`] serve both directions
//! unchanged. CBC chaining reads the ciphertext, so encrypt and decrypt need
//! mirrored block loops that differ only in which side of the block cipher
//! call produces the next chain IV; [`cbcs_pattern`], [`cbcs_sample`] and
//! [`cbc1_sample`] take a [`CbcsOp`] to select the direction.
//!
//! # The CBC chain rule (both directions)
//!
//! *Within* one subsample's protected range (or the whole sample, when there
//! is no subsample map), `crypt_byte_block` 16-byte blocks are CBC-en/decrypted,
//! then `skip_byte_block` 16-byte blocks are passed through clear, repeating
//! across every pattern-skip run in that range — this part mirrors how
//! `cenc`'s CTR counter advances continuously across a whole sample. Only the
//! range's very first encrypted block is seeded from the resolved IV; every
//! subsequent encrypted block's CBC input is the immediately *preceding
//! encrypted* block's ciphertext — skipped (pattern) bytes are excluded from
//! the chain entirely, never entering the cipher and never updating the
//! chain state. A trailing partial block (fewer than 16 bytes remaining in a
//! crypt run) is left clear. When both `crypt_byte_block` and
//! `skip_byte_block` are `0` (no pattern configured), the whole range is
//! treated as one `1`:`0` run (Common Encryption (de facto) note).
//!
//! **The chain does NOT carry across subsample boundaries**: [`cbcs_sample`]
//! resets the chain to the sample's resolved seed IV at the start of *every*
//! subsample's protected range (each subsample gets its own fresh
//! [`cbcs_pattern`] call seeded from the same IV). This was triangulated
//! against Bento4's `mp4decrypt` reference decryptor (empirically, with an
//! independent AES-CBC re-derivation) and Shaka Packager's `cbcs` behaviour —
//! ISO/IEC 23001-7 itself is not owned by this project, so the reference
//! implementations are the source of truth here. An earlier version of this
//! module carried the chain continuously across subsample boundaries too;
//! that reproduced only the *first* protected subsample of a multi-subsample
//! sample correctly and diverged from Bento4 on every subsequent subsample's
//! first crypt block, while still round-tripping through this crate's own
//! encrypt/decrypt pair (self-consistent, but not spec/interop-correct) — see
//! `tests/it/cenc_encrypt_e2e.rs`'s `cbcs` case (a real per-NAL subsample map)
//! for the regression coverage. The whole-sample case (an empty subsample
//! map) is unaffected either way: with no subsample boundary to cross, there
//! was never more than one chain in play. This is also consistent with the
//! real fixture in `tests/it/cenc_fragmented_fixture.rs` (Bento4-produced),
//! whose samples each carry exactly one subsample — a fixture that alone
//! cannot distinguish "resets every subsample" from "never resets", since it
//! never has more than one crypt-bearing subsample per sample to cross a
//! boundary between.
//!
//! For **decrypt**, the next chain IV is the run's last *ciphertext* block,
//! captured *before* in-place decryption overwrites it. For **encrypt**, the
//! next chain IV is the run's last *ciphertext* block too — but ciphertext is
//! what encryption *produces*, so it is read *after* the in-place encryption
//! writes it. Both directions therefore chain on ciphertext; only the timing
//! of the read (before vs. after the block-cipher pass) differs, since
//! encrypt doesn't have the ciphertext until it computes it.
//!
//! No AES is rolled by hand: the [`aes`] + [`ctr`] + [`cbc`] RustCrypto crates
//! do the block cipher and mode work. This module is gated on the `cenc`
//! feature.

use aes::cipher::array::Array;
use aes::cipher::{
    Block, BlockModeDecrypt, BlockModeEncrypt, InnerIvInit, KeyInit, KeyIvInit, StreamCipher,
};
use broadcast_core::error::{BufferTooShort, InvalidValue};
use bytes::{Bytes, BytesMut};

use crate::error::{Error, Result};
use broadcast_core::cenc::CencScheme;
use isobmff::cenc::{KEY_LEN, KeyedSubSample, SubSampleEntry, TrackEncryptionBox};

/// Rewrite one sample's [`Bytes`] in place (media plane step 2b, G12 —
/// `docs/superpowers/specs/2026-07-26-media-plane-architecture.md` §4).
///
/// `Bytes` is immutable/shared, so an in-place cipher pass needs a mutable
/// buffer. Takes the zero-copy [`Bytes::try_into_mut`] fast path when the
/// caller holds the only reference to the sample's storage — the common case
/// for a sample encrypted/decrypted before it is fanned out to any other
/// consumer — and falls back to exactly one defensive copy only when the
/// buffer is genuinely shared. Returns whether the fast path was taken, so
/// callers can assert it rather than trust it (never guess-and-hope: see
/// `cenc_encrypt.rs`'s/`cenc_decrypt.rs`'s tests).
///
/// # Contract on `f`: validate, *then* mutate
///
/// Rewriting in place means there is no pristine copy to roll back to, so `f`
/// **must** finish every check that can fail before it writes its first byte.
/// Every cipher entry point in this module honours that: [`apply_ctr`] and
/// [`cbcs_sample`] run [`validate_subsample_map`] (plus their IV checks) to
/// completion up front, after which their block loops are infallible and
/// panic-free — every index has already been bounds-checked. So on `Err` the
/// sample's bytes are returned **unmodified**, which matters because the
/// alternative is committing a half-encrypted payload (e.g. a malformed `senc`
/// that overruns on its *second* subsample, having already keystreamed the
/// first) and presenting it as either plaintext or ciphertext.
///
/// `data` is always restored, `Ok` or `Err` — it is never left empty. A
/// **panic** inside `f` is the one case that does leave `*data` empty (the
/// [`core::mem::take`] below has no unwind guard, and the buffer is dropped
/// during unwind); the cipher core is panic-free by construction as described
/// above, and the crate's fuzz targets cover the parse paths that feed it, so
/// this is documented rather than paid for on every sample.
pub(crate) fn rewrite_in_place(
    data: &mut Bytes,
    f: impl FnOnce(&mut [u8]) -> Result<()>,
) -> Result<bool> {
    let owned = core::mem::take(data);
    let (mut buf, fast_path) = match owned.try_into_mut() {
        Ok(buf) => (buf, true),
        Err(shared) => (BytesMut::from(&shared[..]), false),
    };
    let result = f(&mut buf);
    // Restore the sample's storage either way (never leave `*data` empty); on
    // `Err` the contract above guarantees `buf` still holds the original bytes.
    *data = buf.freeze();
    result.map(|()| fast_path)
}

/// Validate one sample's subsample map against the sample's own length —
/// Common Encryption (de facto) — **before** any cipher pass mutates a byte.
///
/// Walks the `(clear, protected)` runs exactly as the cipher loops do and
/// rejects three things:
///
/// - an offset/length addition that would overflow `usize`,
/// - a range running past the end of the sample, and
/// - a map that does not cover the sample **exactly**: the conformance files and
///   the independent tools require the subsample structure to account for every
///   byte of the sample, so a map
///   declaring (say) 100 bytes of a 1000-byte sample must not be accepted —
///   the remaining 900 bytes would be left as ciphertext and handed back as
///   plaintext (or vice versa on encrypt) with an `Ok`.
///
/// Running this to completion first is what lets [`rewrite_in_place`] promise
/// that a failed cipher call leaves the sample's bytes untouched: after this
/// returns `Ok`, the block loops cannot fail (or panic — every index is
/// already proven in range).
fn validate_subsample_map(subsamples: &[SubSampleEntry], data_len: usize) -> Result<()> {
    let mut offset = 0usize;
    for sub in subsamples {
        offset = offset
            .checked_add(sub.bytes_of_clear_data as usize)
            .ok_or(Error::InvalidInput("CENC subsample clear length overflow"))?;
        let end = offset
            .checked_add(sub.bytes_of_protected_data as usize)
            .ok_or(Error::InvalidInput(
                "CENC subsample protected length overflow",
            ))?;
        if end > data_len {
            return Err(Error::BufferTooShort(BufferTooShort::new(
                end,
                data_len,
                "CENC subsample range exceeds sample",
            )));
        }
        offset = end;
    }
    if offset != data_len {
        return Err(Error::InvalidInput(concat!(
            "CENC subsample map does not cover the whole sample (Common Encryption, de facto): ",
            "the uncovered bytes would be passed through unprotected",
        )));
    }
    Ok(())
}

/// Valid CENC IV lengths, on either the encrypt or decrypt path — the
/// conformance files and the independent tools permit exactly 8 or 16 bytes,
/// no other length. Both are left-justified
/// and zero-padded to a 16-byte block before use (see [`apply_ctr`] /
/// [`resolve_cbcs_iv`]), so two different *invalid* lengths that happen to
/// zero-pad to the same block (e.g. a 12-byte and an empty IV both padding
/// toward all but their non-zero prefix) could otherwise collide — tightened
/// to exactly this pair rather than "anything up to 16 bytes" so that cannot
/// happen. Shared by the encrypt and decrypt paths so both enforce the same
/// bound; the decrypt path applies this to untrusted wire input.
const VALID_IV_LENS: [usize; 2] = [8, 16];

/// Validate a multi-key `senc` subsample map against the sample's own length
/// before per-key shares are built. Each keyed run declares up to `u32::MAX`
/// protected bytes while occupying only one entry, so a map that overruns the
/// sample must be refused here, before a share can expand it into filler runs.
pub(crate) fn validate_keyed_subsample_map(
    subsamples: &[KeyedSubSample],
    data_len: usize,
) -> Result<()> {
    let mut offset = 0u64;
    for sub in subsamples {
        offset = offset
            .checked_add(u64::from(sub.bytes_of_clear_data))
            .and_then(|value| value.checked_add(u64::from(sub.bytes_of_protected_data)))
            .ok_or(Error::InvalidInput("CENC keyed subsample length overflow"))?;
    }
    let len = u64::try_from(data_len).map_err(|_| {
        Error::InvalidInput("CENC keyed subsample sample length does not fit in u64")
    })?;
    if offset > len {
        let need = usize::try_from(offset)
            .map_err(|_| Error::InvalidInput("CENC keyed subsample range exceeds address space"))?;
        return Err(Error::BufferTooShort(BufferTooShort::new(
            need,
            data_len,
            "CENC keyed subsample range exceeds sample",
        )));
    }
    if offset < len {
        return Err(Error::InvalidInput(
            "CENC keyed subsample map does not cover the whole sample: the uncovered bytes would be passed through unprotected",
        ));
    }
    Ok(())
}

/// Reject an IV length that is not exactly 8 or 16 bytes.
fn check_iv_len(len: usize) -> Result<()> {
    if !VALID_IV_LENS.contains(&len) {
        return Err(Error::InvalidValue(InvalidValue::new(
            "CENC IV length",
            len as u64,
            "Common Encryption (de facto) permit only 8 or 16 bytes",
        )));
    }
    Ok(())
}

/// AES-128 in big-endian counter mode (CENC `cenc` cipher). Symmetric: the
/// same keystream apply-in-place both encrypts and
/// decrypts.
type Aes128Ctr = ctr::Ctr128BE<aes::Aes128>;
/// AES-128-CBC decryptor (CENC `cbcs` cipher, Common Encryption (de facto)).
type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;
/// AES-128-CBC encryptor (CENC `cbcs` cipher, Common Encryption (de facto)).
type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;

/// Which direction [`cbcs_pattern`] / [`cbcs_sample`] runs the CBC cipher.
///
/// CTR mode ([`apply_ctr`]) needs no such parameter — XOR-with-keystream is
/// its own inverse — but CBC chaining reads ciphertext, so the two directions
/// need mirrored (not identical) block loops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CbcsOp {
    /// Turn plaintext into ciphertext. Used by the encrypt path
    /// ([`crate::cenc_encrypt::CencEncryptStage`]) and the round-trip unit tests.
    Encrypt,
    /// Turn ciphertext back into plaintext.
    Decrypt,
}

/// Apply the `cenc` AES-CTR cipher (Common Encryption, de facto) to one sample's
/// bytes in place. Symmetric: the same call both encrypts and decrypts.
///
/// The 16-byte AES-CTR counter block is `iv`, left-justified and zero-padded
/// to 16 bytes; the low 64 bits act as the AES block counter, incrementing
/// once per 16-byte cipher block across the concatenated *protected* bytes of
/// the sample (clear subsample ranges are skipped, not counted). When
/// `subsamples` is empty the entire sample is protected.
///
/// # An empty `iv` is rejected, not zero-padded
///
/// `cenc` derives its counter block from the per-sample IV alone — unlike
/// `cbcs`, this cipher is never given the track's `tenc`, and ISO/IEC 23001-7
/// §10.1/§12.2 gives it nothing else to fall back on: a `cenc` track carries a
/// real 8- or 16-byte IV per sample in `senc`, and `default_constant_IV` is a
/// `cbcs` construct. So an empty IV can only mean one of two broken things,
/// both of which must fail loudly:
///
/// - **encrypting**, it would build an all-zero counter block reused for every
///   sample of the track — one keystream for the whole track (a two-time pad),
///   and output no conformant decryptor can read;
/// - **decrypting**, it would "decrypt" a file whose `tenc` declares
///   `default_per_sample_iv_size == 0` plus a `default_constant_IV` against
///   that same all-zero counter and return `Ok` over garbage. Silent wrong
///   output is worse than a failure, so this returns an error instead.
pub(crate) fn apply_ctr(
    iv: &[u8],
    key: &[u8; KEY_LEN],
    subsamples: &[SubSampleEntry],
    data: &mut [u8],
) -> Result<()> {
    apply_ctr_pattern(iv, key, (0, 0), subsamples, data)
}

/// Apply the `cens` pattern counter cipher to one sample's bytes in place, or
/// the `cenc` full-range cipher when `pattern` is `(0, 0)`. Symmetric.
///
/// Within each subsample's protected range (or the whole sample when
/// `subsamples` is empty) `crypt_byte_block` 16-byte blocks are keystreamed
/// then `skip_byte_block` blocks are left clear, repeating; the pattern
/// restarts at the start of every subsample's protected range. The counter
/// advances only over the blocks that are encrypted, so one cipher instance
/// spans the sample and skipped blocks never consume keystream. A trailing
/// partial block inside a crypt run is keystreamed too (counter mode needs no
/// padding); one inside a skip run stays clear.
///
/// Layout evidence: `private/specs-verified/de-facto/isobmff/cenc.md`.
pub(crate) fn apply_ctr_pattern(
    iv: &[u8],
    key: &[u8; KEY_LEN],
    pattern: (u8, u8),
    subsamples: &[SubSampleEntry],
    data: &mut [u8],
) -> Result<()> {
    if iv.is_empty() {
        return Err(Error::InvalidInput(
            "cenc (AES-CTR) sample has no per-sample IV: an all-zero counter block would reuse \
             one keystream for every sample. cenc requires a per-sample IV in senc — a \
             tenc.default_constant_IV (default_per_sample_iv_size == 0) is cbcs-only",
        ));
    }
    check_iv_len(iv.len())?;
    check_ctr_pattern(pattern)?;
    if !subsamples.is_empty() {
        validate_subsample_map(subsamples, data.len())?;
    }

    let mut counter = [0u8; KEY_LEN];
    counter[..iv.len()].copy_from_slice(iv);

    let mut cipher = Aes128Ctr::new(key.into(), (&counter).into());

    if subsamples.is_empty() {
        ctr_range(&mut cipher, pattern, data);
        return Ok(());
    }

    let mut offset = 0usize;
    for sub in subsamples {
        offset += sub.bytes_of_clear_data as usize;
        let end = offset + sub.bytes_of_protected_data as usize;
        ctr_range(&mut cipher, pattern, &mut data[offset..end]);
        offset = end;
    }
    Ok(())
}

fn check_ctr_pattern(pattern: (u8, u8)) -> Result<()> {
    if pattern.0 == 0 && pattern.1 != 0 {
        return Err(Error::InvalidInput(
            "cens pattern crypt_byte_block=0 with nonzero skip leaves data unprotected",
        ));
    }
    Ok(())
}

fn ctr_range(cipher: &mut Aes128Ctr, pattern: (u8, u8), range: &mut [u8]) {
    let (crypt_blocks, skip_blocks) = pattern;
    if skip_blocks == 0 {
        cipher.apply_keystream(range);
        return;
    }
    let crypt_len = usize::from(crypt_blocks) * KEY_LEN;
    let skip_len = usize::from(skip_blocks) * KEY_LEN;
    let mut offset = 0usize;
    while offset < range.len() {
        let end = offset.saturating_add(crypt_len).min(range.len());
        cipher.apply_keystream(&mut range[offset..end]);
        offset = end.saturating_add(skip_len);
    }
}

/// Run every content-dependent check the decrypt path would perform for one
/// sample, **without mutating a byte**.
///
/// [`apply_ctr`] and [`cbcs_sample`] each validate their inputs before they
/// touch the buffer (IV length, subsample-map coverage of the sample exactly,
/// `cbcs` pattern preconditions), so a single sample's decryption is already
/// atomic. This exposes that same validation as a standalone pass so a caller
/// decrypting a whole input can prove *every* sample decryptable before
/// decrypting *any* of them — otherwise a failure on track 2's sample `k`
/// leaves track 1 already decrypted in place, and the caller cannot tell which
/// samples are now plaintext (audit r05-W5).
///
/// Returns `Ok` exactly when the corresponding [`apply_ctr`]/[`cbcs_sample`]
/// call on the same inputs and the same `data_len` would not fail on anything
/// content-dependent. It deliberately does not run the cipher.
///
/// The checks below mirror the preambles of [`apply_ctr`]/[`cbcs_sample`]
/// (IV presence/length, subsample-map coverage, `cbcs` pattern precondition)
/// on purpose: those functions must validate *before* mutating so that a
/// single sample's cipher call is itself atomic, and this pass must do the
/// same without mutating at all. Sharing one "plan" helper would couple them
/// to a single call shape and lose the property that each cipher entry point
/// is independently safe to call. The `cenc_crypto` unit tests exercise both
/// paths with the same bad inputs so they cannot drift.
pub(crate) fn validate_sample_decrypt(
    scheme: CencScheme,
    tenc: &TrackEncryptionBox,
    iv: &[u8],
    subsamples: &[SubSampleEntry],
    data_len: usize,
) -> Result<()> {
    match scheme {
        CencScheme::Cenc => {
            if iv.is_empty() {
                return Err(Error::InvalidInput(
                    "cenc (AES-CTR) sample has no per-sample IV: an all-zero counter block would \
                     reuse one keystream for every sample. cenc requires a per-sample IV in senc \
                     — a tenc.default_constant_IV (default_per_sample_iv_size == 0) is cbcs-only",
                ));
            }
            check_iv_len(iv.len())?;
            if !subsamples.is_empty() {
                validate_subsample_map(subsamples, data_len)?;
            }
            Ok(())
        }
        CencScheme::Cbcs => {
            if tenc.default_crypt_byte_block == 0 && tenc.default_skip_byte_block != 0 {
                return Err(Error::InvalidInput(
                    "cbcs pattern crypt_byte_block=0 with nonzero skip leaves data unprotected",
                ));
            }
            resolve_cbcs_iv(iv, tenc)?;
            if !subsamples.is_empty() {
                validate_subsample_map(subsamples, data_len)?;
            }
            Ok(())
        }
        CencScheme::Cens => {
            if iv.is_empty() {
                return Err(Error::InvalidInput(
                    "cens (AES-CTR) sample has no per-sample IV",
                ));
            }
            check_iv_len(iv.len())?;
            check_ctr_pattern((tenc.default_crypt_byte_block, tenc.default_skip_byte_block))?;
            if !subsamples.is_empty() {
                validate_subsample_map(subsamples, data_len)?;
            }
            Ok(())
        }
        CencScheme::Cbc1 => {
            cbc1_iv(iv)?;
            if !subsamples.is_empty() {
                validate_subsample_map(subsamples, data_len)?;
            }
            Ok(())
        }
        other => Err(Error::UnsupportedCencScheme { scheme: other }),
    }
}

/// Resolve the 16-byte CBC IV for one sample's `cbcs` en/decryption
/// (Common Encryption, de facto): the per-sample IV from `senc` when the track
/// carries one (`default_Per_Sample_IV_Size != 0`, or an encoder that still
/// emits per-sample IVs under `cbcs`), otherwise the track's
/// `tenc.default_constant_IV` (mandatory when `default_Per_Sample_IV_Size ==
/// 0` — Common Encryption (de facto)). Either form is left-justified and
/// zero-padded to 16 bytes, mirroring the `cenc` CTR counter convention.
fn resolve_cbcs_iv(iv: &[u8], tenc: &TrackEncryptionBox) -> Result<[u8; KEY_LEN]> {
    let src: &[u8] = if !iv.is_empty() {
        iv
    } else if let Some(civ) = tenc.default_constant_iv.as_deref() {
        civ
    } else {
        return Err(Error::InvalidInput(
            "cbcs sample has no per-sample IV and tenc carries no default_constant_IV",
        ));
    };
    check_iv_len(src.len())?;
    let mut iv = [0u8; KEY_LEN];
    iv[..src.len()].copy_from_slice(src);
    Ok(iv)
}

/// Apply the `cbcs` pattern cipher (Common Encryption, de facto) to one protected
/// byte range in place, in the direction selected by `op`: en/decrypt
/// `crypt_byte_block` 16-byte blocks, then leave `skip_byte_block` 16-byte
/// blocks untouched, repeating across `range`. A trailing partial block
/// (fewer than 16 bytes remaining) is left clear.
///
/// `chain_iv` in/out: the CBC chain input for `range`'s first en/decrypted
/// block — the caller ([`cbcs_sample`]) always seeds this from the sample's
/// resolved IV fresh for every subsample's `range` (see the module docs for
/// why the chain resets per subsample rather than carrying over). *Within*
/// this one call, skipped (pattern) bytes are excluded from the chain
/// entirely — they are never fed to the cipher and never update `chain_iv` —
/// so the *next* en/decrypted block's CBC input is always the immediately
/// *preceding* block's ciphertext, not the fresh `chain_iv` a naive
/// per-pattern-run reading of Common Encryption (de facto) might suggest (see the
/// module docs for why encrypt and decrypt both chain on ciphertext).
///
/// When both `crypt_byte_block` and `skip_byte_block` are `0` (no pattern
/// configured — full-sample protection, e.g. some `cbcs` audio tracks) the
/// entire range is treated as one `1`:`0` run (Common Encryption (de facto) note).
#[cfg(test)]
pub(crate) fn cbcs_pattern(
    key: &[u8; KEY_LEN],
    chain_iv: &mut [u8; KEY_LEN],
    crypt_byte_block: u8,
    skip_byte_block: u8,
    range: &mut [u8],
    op: CbcsOp,
) {
    cbcs_pattern_with_cipher(
        &aes::Aes128::new(key.into()),
        chain_iv,
        crypt_byte_block,
        skip_byte_block,
        range,
        op,
    );
}

/// One expanded key shared by every pattern run of a sample. Each CBC mode
/// still needs its own IV state, so its clone of the key expansion is
/// short-lived; the `aes` `zeroize` feature wipes those states on drop.
fn cbcs_pattern_with_cipher(
    cipher: &aes::Aes128,
    chain_iv: &mut [u8; KEY_LEN],
    crypt_byte_block: u8,
    skip_byte_block: u8,
    range: &mut [u8],
    op: CbcsOp,
) {
    let (crypt_blocks, skip_blocks) = if crypt_byte_block == 0 && skip_byte_block == 0 {
        (1usize, 0usize)
    } else {
        (crypt_byte_block as usize, skip_byte_block as usize)
    };

    let mut offset = 0usize;
    while offset < range.len() {
        let remaining = range.len() - offset;
        let want = crypt_blocks * KEY_LEN;
        let run_len = (want.min(remaining) / KEY_LEN) * KEY_LEN;
        if run_len == 0 {
            // Fewer than one whole block remains in this crypt run: the
            // trailing partial block is left clear (CBCS pattern rule).
            break;
        }

        match op {
            CbcsOp::Decrypt => {
                // Capture this run's last ciphertext block (before it is
                // overwritten in place) to seed the chain for whatever
                // encrypted block follows later in this same range —
                // possibly across an intervening skip run (never across a
                // subsample boundary: each subsample gets its own fresh
                // `cbcs_pattern` call in `cbcs_sample`).
                let mut next_chain = [0u8; KEY_LEN];
                next_chain.copy_from_slice(&range[offset + run_len - KEY_LEN..offset + run_len]);

                let (blocks, _) = Array::<u8, aes::cipher::consts::U16>::slice_as_chunks_mut(
                    &mut range[offset..offset + run_len],
                );
                let mut dec = Aes128CbcDec::inner_iv_init(cipher.clone(), &(*chain_iv).into());
                dec.decrypt_blocks(blocks);
                *chain_iv = next_chain;
            }
            CbcsOp::Encrypt => {
                // The next chain IV is this run's last block's ciphertext —
                // but ciphertext is what encryption *produces*, so it can
                // only be read *after* the in-place encryption pass writes
                // it (unlike decrypt, which already holds the ciphertext
                // before touching the buffer).
                let mut enc = Aes128CbcEnc::inner_iv_init(cipher.clone(), &(*chain_iv).into());
                for chunk in range[offset..offset + run_len].chunks_exact_mut(KEY_LEN) {
                    let block: &mut Block<aes::Aes128> = chunk
                        .try_into()
                        .expect("chunks_exact_mut yields block-sized chunks");
                    enc.encrypt_block(block);
                }
                chain_iv.copy_from_slice(&range[offset + run_len - KEY_LEN..offset + run_len]);
            }
        }

        offset += run_len;
        if run_len < want {
            // The crypt run itself was truncated by end-of-range: nothing
            // left to skip.
            break;
        }
        offset += (skip_blocks * KEY_LEN).min(range.len() - offset);
    }
}

/// En/decrypt one sample's bytes in place, given its crypto entry + content
/// key (`cbcs` — AES-CBC pattern cipher, Common Encryption (de facto)), in the
/// direction selected by `op`.
///
/// Resolves the sample's chain-seed IV ([`resolve_cbcs_iv`]) then walks the
/// subsample map (or the whole sample, if unset), running one fresh
/// [`cbcs_pattern`] call *per subsample*, each reseeded from the same
/// resolved IV — see the module docs for why the chain resets at every
/// subsample boundary rather than carrying over.
pub(crate) fn cbcs_sample(
    tenc: &TrackEncryptionBox,
    iv: &[u8],
    subsamples: &[SubSampleEntry],
    key: &[u8; KEY_LEN],
    data: &mut [u8],
    op: CbcsOp,
) -> Result<()> {
    let crypt_blocks = tenc.default_crypt_byte_block;
    let skip_blocks = tenc.default_skip_byte_block;
    // `crypt_byte_block == 0` with a nonzero `skip_byte_block` is not the
    // "no pattern configured" case (that's 0:0, remapped to a 1:0 whole-range
    // run by `cbcs_pattern`) — it is a pattern whose crypt run length is zero,
    // so `cbcs_pattern`'s `want` computes to 0 and its loop's very first
    // `run_len` is `0`, breaking immediately and leaving the whole range
    // clear while `tenc.default_is_protected` still claims it is protected
    // (Common Encryption, de facto). Reject rather than silently ship/accept
    // unprotected data — reachable both when building `tenc` for encryption
    // and when parsing an untrusted file's `tenc` for decryption.
    if crypt_blocks == 0 && skip_blocks != 0 {
        return Err(Error::InvalidInput(
            "cbcs pattern crypt_byte_block=0 with nonzero skip leaves data unprotected",
        ));
    }
    let seed_iv = resolve_cbcs_iv(iv, tenc)?;
    // Validate the whole subsample map before touching a byte (see
    // `rewrite_in_place`'s contract and `validate_subsample_map`) — including
    // that it covers the sample exactly, so no tail of the sample is silently
    // passed through unprotected/undecrypted.
    if !subsamples.is_empty() {
        validate_subsample_map(subsamples, data.len())?;
    }

    cbc_ranges(
        key,
        seed_iv,
        (crypt_blocks, skip_blocks),
        subsamples,
        data,
        op,
        ChainScope::Subsample,
    );
    Ok(())
}

/// Where the CBC chain restarts at the seed IV.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChainScope {
    /// At the start of every subsample's protected range (`cbcs`).
    Subsample,
    /// Only at the start of the sample: the last ciphertext block of one
    /// protected range seeds the next (`cbc1`).
    Sample,
}

/// Walk a sample's protected ranges with [`cbcs_pattern`]. The subsample map
/// must already have been validated against `data`.
fn cbc_ranges(
    key: &[u8; KEY_LEN],
    seed_iv: [u8; KEY_LEN],
    pattern: (u8, u8),
    subsamples: &[SubSampleEntry],
    data: &mut [u8],
    op: CbcsOp,
    scope: ChainScope,
) {
    let cipher = aes::Aes128::new(key.into());
    let mut chain_iv = seed_iv;
    if subsamples.is_empty() {
        cbcs_pattern_with_cipher(&cipher, &mut chain_iv, pattern.0, pattern.1, data, op);
        return;
    }
    let mut offset = 0usize;
    for sub in subsamples {
        offset += sub.bytes_of_clear_data as usize;
        let end = offset + sub.bytes_of_protected_data as usize;
        if scope == ChainScope::Subsample {
            chain_iv = seed_iv;
        }
        cbcs_pattern_with_cipher(
            &cipher,
            &mut chain_iv,
            pattern.0,
            pattern.1,
            &mut data[offset..end],
            op,
        );
        offset = end;
    }
}

/// En/decrypt one sample's bytes in place under `cbc1` (AES-CBC over whole
/// 16-byte blocks, no pattern), in the direction selected by `op`.
///
/// The seed is the sample's own 16-byte IV (no constant IV, and an 8-byte IV
/// is refused: no tool agreed on how one is widened). The chain runs on from
/// the last ciphertext block of one subsample's protected range into the
/// next; a trailing partial block of a range stays clear.
///
/// Layout evidence: `private/specs-verified/de-facto/isobmff/cenc.md`.
pub(crate) fn cbc1_sample(
    iv: &[u8],
    subsamples: &[SubSampleEntry],
    key: &[u8; KEY_LEN],
    data: &mut [u8],
    op: CbcsOp,
) -> Result<()> {
    let seed_iv = cbc1_iv(iv)?;
    if !subsamples.is_empty() {
        validate_subsample_map(subsamples, data.len())?;
    }
    cbc_ranges(
        key,
        seed_iv,
        (0, 0),
        subsamples,
        data,
        op,
        ChainScope::Sample,
    );
    Ok(())
}

fn cbc1_iv(iv: &[u8]) -> Result<[u8; KEY_LEN]> {
    iv.try_into().map_err(|_| {
        Error::InvalidValue(InvalidValue::new(
            "cbc1 IV length",
            iv.len() as u64,
            "cbc1 carries a 16-byte per-sample IV",
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use isobmff::cenc::SampleEncryptionEntry;

    const KEY: [u8; KEY_LEN] = [
        0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F,
        0x10,
    ];
    const IV8: [u8; 8] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];

    /// `validate_sample_decrypt` must accept exactly what `apply_ctr`/
    /// `cbcs_sample` accept, and reject exactly what they reject — the doc
    /// comment claims the three checks cannot drift; this proves it with a
    /// small input matrix, comparing the *validation* verdict against the
    /// cipher's own verdict on the same inputs.
    #[test]
    fn validate_sample_decrypt_matches_cipher_verdicts() {
        let tenc_cenc = TrackEncryptionBox {
            wire: Default::default(),
            version: 0,
            default_crypt_byte_block: 0,
            default_skip_byte_block: 0,
            default_is_protected: 1,
            default_per_sample_iv_size: 8,
            default_kid: [0u8; KEY_LEN],
            default_constant_iv: None,
        };
        let mut tenc_cbcs = tenc_cenc.clone();
        tenc_cbcs.version = 1;
        tenc_cbcs.default_crypt_byte_block = 1;
        tenc_cbcs.default_skip_byte_block = 9;
        tenc_cbcs.default_per_sample_iv_size = 16;

        // (scheme, iv, subsamples, data_len)
        let bad_iv_len = SampleEncryptionEntry {
            initialization_vector: alloc::vec![0u8; 12],
            subsamples: Vec::new(),
        };
        let empty_iv = SampleEncryptionEntry {
            initialization_vector: Vec::new(),
            subsamples: Vec::new(),
        };
        let bad_map = SampleEncryptionEntry {
            initialization_vector: alloc::vec![0u8; 8],
            subsamples: alloc::vec![SubSampleEntry {
                bytes_of_clear_data: 0,
                bytes_of_protected_data: 100, // > data_len
            }],
        };
        let ok_cenc = SampleEncryptionEntry {
            initialization_vector: alloc::vec![0u8; 8],
            subsamples: Vec::new(),
        };

        let cases: [(CencScheme, &SampleEncryptionEntry, usize); 5] = [
            (CencScheme::Cenc, &ok_cenc, 64),
            (CencScheme::Cenc, &bad_iv_len, 64),
            (CencScheme::Cenc, &empty_iv, 64),
            (CencScheme::Cenc, &bad_map, 64),
            (CencScheme::Cbcs, &ok_cenc, 64),
        ];
        for (scheme, entry, len) in cases {
            let tenc = if scheme == CencScheme::Cbcs {
                &tenc_cbcs
            } else {
                &tenc_cenc
            };
            let validate = validate_sample_decrypt(
                scheme,
                tenc,
                &entry.initialization_vector,
                &entry.subsamples,
                len,
            );
            // The cipher's own verdict on the same inputs.
            let mut buf = alloc::vec![0u8; len];
            let cipher = match scheme {
                CencScheme::Cenc => apply_ctr(
                    &entry.initialization_vector,
                    &KEY,
                    &entry.subsamples,
                    &mut buf,
                ),
                CencScheme::Cbcs => cbcs_sample(
                    tenc,
                    &entry.initialization_vector,
                    &entry.subsamples,
                    &KEY,
                    &mut buf,
                    CbcsOp::Decrypt,
                ),
                other => Err(Error::UnsupportedCencScheme { scheme: other }),
            };
            assert_eq!(
                validate.is_ok(),
                cipher.is_ok(),
                "validate vs cipher disagreed for {scheme:?} (iv_len={}, subs={}):                  validate={validate:?} cipher={cipher:?}",
                entry.initialization_vector.len(),
                entry.subsamples.len(),
            );
        }

        // A cbcs pattern that leaves data unprotected must be rejected by both.
        let mut bad_pattern = tenc_cbcs.clone();
        bad_pattern.default_crypt_byte_block = 0;
        bad_pattern.default_skip_byte_block = 9;
        let entry = SampleEncryptionEntry {
            initialization_vector: alloc::vec![0u8; 16],
            subsamples: Vec::new(),
        };
        let mut buf = alloc::vec![0u8; 32];
        assert!(matches!(
            validate_sample_decrypt(
                CencScheme::Cbcs,
                &bad_pattern,
                &entry.initialization_vector,
                &entry.subsamples,
                32,
            ),
            Err(Error::InvalidInput(_))
        ));
        assert!(matches!(
            cbcs_sample(
                &bad_pattern,
                &entry.initialization_vector,
                &entry.subsamples,
                &KEY,
                &mut buf,
                CbcsOp::Decrypt,
            ),
            Err(Error::InvalidInput(_))
        ));
    }

    /// CTR: encrypt then decrypt with the same iv/key/subsamples returns the
    /// original plaintext (CTR is its own inverse).
    #[test]
    fn ctr_encrypt_then_decrypt_round_trips() {
        let plaintext: Vec<u8> = (0u8..97).collect(); // spans several 16B blocks + a partial one
        let subsamples = alloc::vec![
            SubSampleEntry {
                bytes_of_clear_data: 5,
                bytes_of_protected_data: 32,
            },
            SubSampleEntry {
                bytes_of_clear_data: 3,
                bytes_of_protected_data: 57,
            },
        ];

        let mut buf = plaintext.clone();
        apply_ctr(&IV8, &KEY, &subsamples, &mut buf).unwrap();
        assert_ne!(
            buf, plaintext,
            "encryption should change the protected bytes"
        );

        // Same call decrypts (CTR keystream XOR is its own inverse).
        apply_ctr(&IV8, &KEY, &subsamples, &mut buf).unwrap();
        assert_eq!(buf, plaintext);
    }

    /// CBCS: encrypt a multi-block range with a non-trivial 1:9 pattern, then
    /// decrypt with the same key/iv/pattern, recovering the original bytes.
    /// Length exercises: several full crypt/skip runs plus a trailing partial
    /// (<16B) crypt block, which must be left clear by both directions.
    #[test]
    fn cbcs_encrypt_then_decrypt_round_trips_with_pattern_and_trailing_partial() {
        // Pattern 1:9 -> each run is 1 crypt block (16B) + 9 skip blocks (144B) = 160B.
        // Use 2 full runs (320B) plus a partial 40-byte tail (< 1 crypt block skip
        // territory) so the trailing bytes exercise the "final block only if
        // whole" leftover-clear rule inside a crypt run boundary.
        const CRYPT_BLOCKS: u8 = 1;
        const SKIP_BLOCKS: u8 = 9;
        let plaintext: Vec<u8> = (0u8..=255).cycle().take(320 + 10).collect();

        let tenc = TrackEncryptionBox {
            wire: Default::default(),
            version: 1,
            default_crypt_byte_block: CRYPT_BLOCKS,
            default_skip_byte_block: SKIP_BLOCKS,
            default_is_protected: 1,
            default_per_sample_iv_size: 16,
            default_kid: [0u8; KEY_LEN],
            default_constant_iv: None,
        };
        let entry = SampleEncryptionEntry {
            initialization_vector: IV8.to_vec(),
            subsamples: Vec::new(),
        };

        let mut buf = plaintext.clone();
        cbcs_sample(
            &tenc,
            &entry.initialization_vector,
            &entry.subsamples,
            &KEY,
            &mut buf,
            CbcsOp::Encrypt,
        )
        .unwrap();
        assert_ne!(
            buf, plaintext,
            "encryption should change the protected blocks"
        );

        cbcs_sample(
            &tenc,
            &entry.initialization_vector,
            &entry.subsamples,
            &KEY,
            &mut buf,
            CbcsOp::Decrypt,
        )
        .unwrap();
        assert_eq!(buf, plaintext);
    }

    /// A `tenc` with `default_crypt_byte_block == 0` and a nonzero
    /// `default_skip_byte_block` (e.g. a hostile or malformed file) must be
    /// rejected on the **decrypt** path too — without this guard,
    /// `cbcs_pattern`'s crypt-run length computes to 0, its loop breaks
    /// immediately, and the "protected" range is returned untouched
    /// (ciphertext masquerading as plaintext) while `default_is_protected`
    /// still claims protection.
    #[test]
    fn cbcs_sample_decrypt_rejects_zero_crypt_nonzero_skip() {
        let tenc = TrackEncryptionBox {
            wire: Default::default(),
            version: 1,
            default_crypt_byte_block: 0,
            default_skip_byte_block: 9,
            default_is_protected: 1,
            default_per_sample_iv_size: 8,
            default_kid: [0u8; KEY_LEN],
            default_constant_iv: None,
        };
        let entry = SampleEncryptionEntry {
            initialization_vector: IV8.to_vec(),
            subsamples: Vec::new(),
        };
        let mut data: Vec<u8> = (0u8..64).collect();
        let err = cbcs_sample(
            &tenc,
            &entry.initialization_vector,
            &entry.subsamples,
            &KEY,
            &mut data,
            CbcsOp::Decrypt,
        )
        .unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }

    /// `cenc` (AES-CTR) with **no** per-sample IV must error rather than build
    /// an all-zero counter block. On the decrypt side this is a real
    /// conformant-file case: `tenc.default_per_sample_iv_size == 0` +
    /// `default_constant_IV` (a `cbcs` construct) yields empty `senc` IVs, and
    /// the `cenc` path is never handed `tenc`, so without this guard it would
    /// return `Ok(())` over garbage.
    #[test]
    fn ctr_rejects_empty_iv() {
        let mut data: Vec<u8> = (0u8..64).collect();
        let untouched = data.clone();
        let err = apply_ctr(&[], &KEY, &[], &mut data).unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
        assert_eq!(data, untouched, "a rejected call must not cipher anything");
    }

    /// F3: `apply_ctr` must reject any IV length other than 8 or 16 bytes —
    /// not just empty or `> 16` (Common Encryption (de facto) permits no other
    /// length). A 12-byte IV used to be silently zero-padded to a 16-byte
    /// counter block indistinguishable from a genuine (differently-valued)
    /// 8- or 16-byte IV that happened to share the same non-zero bytes.
    #[test]
    fn ctr_rejects_non_8_or_16_byte_iv() {
        for len in [1usize, 7, 9, 12, 15, 17, 20] {
            let iv = alloc::vec![0x42u8; len];
            let mut data: Vec<u8> = (0u8..64).collect();
            let untouched = data.clone();
            let err = apply_ctr(&iv, &KEY, &[], &mut data).unwrap_err();
            assert!(
                matches!(err, Error::InvalidValue(..)),
                "len {len}: expected InvalidValue, got {err:?}"
            );
            assert_eq!(
                data, untouched,
                "len {len}: a rejected call must not cipher anything"
            );
        }
    }

    /// F3: `cbcs_sample`/`resolve_cbcs_iv` must reject the same non-8/16-byte
    /// lengths, whether the IV comes from a per-sample `senc` entry or from
    /// `tenc.default_constant_IV` — both are validated by the same shared
    /// `check_iv_len`.
    #[test]
    fn cbcs_rejects_non_8_or_16_byte_iv() {
        let tenc = TrackEncryptionBox {
            wire: Default::default(),
            version: 1,
            default_crypt_byte_block: 1,
            default_skip_byte_block: 9,
            default_is_protected: 1,
            default_per_sample_iv_size: 12,
            default_kid: [0u8; KEY_LEN],
            default_constant_iv: None,
        };
        let entry = SampleEncryptionEntry {
            initialization_vector: alloc::vec![0x42u8; 12],
            subsamples: Vec::new(),
        };
        let mut data: Vec<u8> = (0u8..64).collect();
        let err = cbcs_sample(
            &tenc,
            &entry.initialization_vector,
            &entry.subsamples,
            &KEY,
            &mut data,
            CbcsOp::Decrypt,
        )
        .unwrap_err();
        assert!(matches!(err, Error::InvalidValue(..)), "got {err:?}");

        // Same rejection when the 12-byte IV instead comes from
        // `tenc.default_constant_IV` (empty per-sample IV, constant-IV
        // fallback).
        let tenc_constant = TrackEncryptionBox {
            wire: Default::default(),
            default_per_sample_iv_size: 0,
            default_constant_iv: Some(alloc::vec![0x42u8; 12]),
            ..tenc
        };
        let entry_empty = SampleEncryptionEntry {
            initialization_vector: Vec::new(),
            subsamples: Vec::new(),
        };
        let mut data2: Vec<u8> = (0u8..64).collect();
        let err = cbcs_sample(
            &tenc_constant,
            &entry_empty.initialization_vector,
            &entry_empty.subsamples,
            &KEY,
            &mut data2,
            CbcsOp::Decrypt,
        )
        .unwrap_err();
        assert!(matches!(err, Error::InvalidValue(..)), "got {err:?}");
    }

    /// A subsample map covering only part of the sample must error — ISO/IEC
    /// 23001-7 §9.3 requires it to account for every byte. Without the check,
    /// the uncovered tail is handed back untouched: on decrypt, 900 bytes of
    /// ciphertext presented as plaintext with an `Ok`.
    #[test]
    fn ctr_rejects_partial_subsample_coverage() {
        let mut data: Vec<u8> = (0u8..=255).cycle().take(1000).collect();
        let untouched = data.clone();
        let subsamples = alloc::vec![SubSampleEntry {
            bytes_of_clear_data: 4,
            bytes_of_protected_data: 96,
        }];
        let err = apply_ctr(&IV8, &KEY, &subsamples, &mut data).unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)), "got {err:?}");
        assert_eq!(
            data, untouched,
            "the sample must be left byte-identical, not partially keystreamed"
        );
    }

    /// The same coverage rule on the `cbcs` path.
    #[test]
    fn cbcs_rejects_partial_subsample_coverage() {
        let tenc = TrackEncryptionBox {
            wire: Default::default(),
            version: 1,
            default_crypt_byte_block: 1,
            default_skip_byte_block: 9,
            default_is_protected: 1,
            default_per_sample_iv_size: 8,
            default_kid: [0u8; KEY_LEN],
            default_constant_iv: None,
        };
        let entry = SampleEncryptionEntry {
            initialization_vector: IV8.to_vec(),
            subsamples: alloc::vec![SubSampleEntry {
                bytes_of_clear_data: 4,
                bytes_of_protected_data: 96,
            }],
        };
        let mut data: Vec<u8> = (0u8..=255).cycle().take(1000).collect();
        let untouched = data.clone();
        let err = cbcs_sample(
            &tenc,
            &entry.initialization_vector,
            &entry.subsamples,
            &KEY,
            &mut data,
            CbcsOp::Decrypt,
        )
        .unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)), "got {err:?}");
        assert_eq!(data, untouched, "the sample must be left byte-identical");
    }

    /// **The half-encrypted-payload regression test.** A `senc` subsample map
    /// whose *second* subsample overruns the sample is exactly the shape that
    /// used to keystream the first subsample, fail on the second, and still
    /// commit the half-encrypted buffer into `sample.data`. The cipher core now
    /// validates the whole map first, so the sample comes back byte-identical
    /// — verified here through [`rewrite_in_place`] (i.e. on a real
    /// `Bytes`-backed sample, both schemes).
    #[test]
    fn second_subsample_overrun_leaves_the_sample_unchanged() {
        let plaintext: Vec<u8> = (0u8..=255).cycle().take(200).collect();
        let overrunning = alloc::vec![
            SubSampleEntry {
                bytes_of_clear_data: 4,
                bytes_of_protected_data: 60, // fine on its own
            },
            SubSampleEntry {
                bytes_of_clear_data: 4,
                bytes_of_protected_data: 4096, // runs past the 200-byte sample
            },
        ];
        let tenc = TrackEncryptionBox {
            wire: Default::default(),
            version: 1,
            default_crypt_byte_block: 1,
            default_skip_byte_block: 9,
            default_is_protected: 1,
            default_per_sample_iv_size: 8,
            default_kid: [0u8; KEY_LEN],
            default_constant_iv: None,
        };
        let entry = SampleEncryptionEntry {
            initialization_vector: IV8.to_vec(),
            subsamples: overrunning.clone(),
        };

        for label in ["cenc", "cbcs"] {
            let mut data = Bytes::from(plaintext.clone());
            let err = rewrite_in_place(&mut data, |buf| {
                if label == "cenc" {
                    apply_ctr(&IV8, &KEY, &overrunning, buf)
                } else {
                    cbcs_sample(
                        &tenc,
                        &entry.initialization_vector,
                        &entry.subsamples,
                        &KEY,
                        buf,
                        CbcsOp::Encrypt,
                    )
                }
            })
            .expect_err("an overrunning subsample map must be rejected");
            assert!(matches!(err, Error::BufferTooShort(..)), "{label}: {err:?}");
            assert_eq!(
                &data[..],
                &plaintext[..],
                "{label}: sample.data must be unchanged — not half-encrypted, not empty"
            );
        }
    }

    /// A failing closure must never leave `sample.data` **empty**: the
    /// `mem::take` inside [`rewrite_in_place`] hands the storage to the closure,
    /// and the buffer has to be put back on the error path too.
    #[test]
    fn rewrite_in_place_restores_the_buffer_on_err() {
        let original: Vec<u8> = (0u8..32).collect();
        let mut data = Bytes::from(original.clone());
        let err = rewrite_in_place(&mut data, |_buf| {
            Err(Error::InvalidInput("closure failed before mutating"))
        })
        .expect_err("the closure's error must propagate");
        assert!(matches!(err, Error::InvalidInput(_)));
        assert_eq!(
            &data[..],
            &original[..],
            "a validate-then-mutate closure's failure must leave the sample intact"
        );
    }

    // -----------------------------------------------------------------
    // `rewrite_in_place` (media plane step 2b, G12) — the try_into_mut
    // fast-path mechanism itself. Proved directly here (not trusted): the
    // MANDATORY MEASUREMENT in `tests/alloc_measurement.rs` covers the
    // whole-pipeline allocation count; these two prove the *mechanism*
    // picks the right branch and never corrupts a genuinely shared buffer.
    // -----------------------------------------------------------------

    /// A uniquely-owned `Bytes` (refcount 1, the common case — a sample that
    /// hasn't been fanned out to any other consumer yet) must take the
    /// zero-copy `try_into_mut` fast path.
    #[test]
    fn rewrite_in_place_takes_fast_path_when_unique() {
        let mut data = Bytes::from(alloc::vec![1u8, 2, 3, 4]);
        let took_fast_path = rewrite_in_place(&mut data, |buf| {
            buf[0] = 0xFF;
            Ok(())
        })
        .expect("rewrite ok");
        assert!(
            took_fast_path,
            "uniquely-owned Bytes must take the zero-copy try_into_mut fast path"
        );
        assert_eq!(&data[..], &[0xFF, 2, 3, 4]);
    }

    /// A shared `Bytes` (another handle holds a clone — refcount > 1) must
    /// NOT take the fast path, and the fallback copy must not corrupt the
    /// other holder's view (proving the copy-on-write branch is genuinely
    /// safe, not just "doesn't panic").
    #[test]
    fn rewrite_in_place_copies_and_leaves_other_holder_untouched_when_shared() {
        let original = Bytes::from(alloc::vec![9u8, 9, 9, 9]);
        let mut shared_handle = original.clone(); // refcount 2: original + shared_handle
        let took_fast_path = rewrite_in_place(&mut shared_handle, |buf| {
            buf[0] = 0x00;
            Ok(())
        })
        .expect("rewrite ok");
        assert!(
            !took_fast_path,
            "shared Bytes must not take the fast path — that would alias/corrupt the other holder"
        );
        assert_eq!(
            &original[..],
            &[9, 9, 9, 9],
            "the other holder's bytes must be untouched by shared_handle's rewrite"
        );
        assert_eq!(
            &shared_handle[..],
            &[0x00, 9, 9, 9],
            "the rewriting handle's own view must reflect the mutation"
        );
    }
    /// NIST SP 800-38A F.2.1 CBC-AES128 blocks 1-4: both directions must
    /// reproduce the published ciphertext and carry the last ciphertext
    /// block out as the chain IV, across one long run, a 1:1 pattern and a
    /// trailing partial block.
    #[test]
    fn cbcs_pattern_matches_nist_cbc_vectors() {
        use test_fixtures::vectors::{
            NIST_AES128_KEY, NIST_CBC_CIPHERTEXT_BLOCK_1 as C1, NIST_CBC_CIPHERTEXT_BLOCK_2 as C2,
            NIST_CBC_CIPHERTEXT_BLOCK_3 as C3, NIST_CBC_CIPHERTEXT_BLOCK_4 as C4, NIST_CBC_IV,
            NIST_CBC_PLAINTEXT_BLOCK_1 as P1, NIST_CBC_PLAINTEXT_BLOCK_2 as P2,
            NIST_CBC_PLAINTEXT_BLOCK_3 as P3, NIST_CBC_PLAINTEXT_BLOCK_4 as P4,
        };

        let mut plaintext = Vec::new();
        for block in [P1, P2, P3, P4] {
            plaintext.extend_from_slice(&block);
        }
        let mut ciphertext = Vec::new();
        for block in [C1, C2, C3, C4] {
            ciphertext.extend_from_slice(&block);
        }
        let zero = [0u8; KEY_LEN];
        let mut patterned_plaintext = Vec::new();
        let mut patterned_ciphertext = Vec::new();
        for (plain, cipher) in [(P1, C1), (P2, C2), (P3, C3), (P4, C4)] {
            patterned_plaintext.extend_from_slice(&plain);
            patterned_plaintext.extend_from_slice(&zero);
            patterned_ciphertext.extend_from_slice(&cipher);
            patterned_ciphertext.extend_from_slice(&zero);
        }
        let mut tailed_plaintext = plaintext.clone();
        let mut tailed_ciphertext = ciphertext.clone();
        tailed_plaintext.extend_from_slice(&[0x55; 8]);
        tailed_ciphertext.extend_from_slice(&[0x55; 8]);

        struct Case {
            crypt: u8,
            skip: u8,
            clear: Vec<u8>,
            expected: Vec<u8>,
        }
        let cases = [
            Case {
                crypt: 4,
                skip: 0,
                clear: plaintext.clone(),
                expected: ciphertext.clone(),
            },
            Case {
                crypt: 0,
                skip: 0,
                clear: plaintext,
                expected: ciphertext,
            },
            Case {
                crypt: 1,
                skip: 1,
                clear: patterned_plaintext,
                expected: patterned_ciphertext,
            },
            Case {
                crypt: 4,
                skip: 0,
                clear: tailed_plaintext,
                expected: tailed_ciphertext,
            },
        ];
        for Case {
            crypt,
            skip,
            clear,
            expected,
        } in cases
        {
            let mut encrypted = clear.clone();
            let mut chain = NIST_CBC_IV;
            cbcs_pattern(
                &NIST_AES128_KEY,
                &mut chain,
                crypt,
                skip,
                &mut encrypted,
                CbcsOp::Encrypt,
            );
            assert_eq!(encrypted, expected, "encrypt pattern {crypt}:{skip}");
            assert_eq!(chain, C4, "encrypt chain pattern {crypt}:{skip}");

            let mut chain = NIST_CBC_IV;
            cbcs_pattern(
                &NIST_AES128_KEY,
                &mut chain,
                crypt,
                skip,
                &mut encrypted,
                CbcsOp::Decrypt,
            );
            assert_eq!(encrypted, clear, "decrypt pattern {crypt}:{skip}");
            assert_eq!(chain, C4, "decrypt chain pattern {crypt}:{skip}");
        }
    }

    #[test]
    fn keyed_subsample_underrun_has_its_own_error() {
        let error = validate_keyed_subsample_map(
            &[KeyedSubSample {
                key_index: 1,
                bytes_of_clear_data: 2,
                bytes_of_protected_data: 0,
            }],
            8,
        )
        .expect_err("the map covers only two of eight bytes");
        assert!(
            matches!(&error, Error::InvalidInput(message) if message.contains("does not cover the whole sample")),
            "got {error:?}"
        );
    }
}
