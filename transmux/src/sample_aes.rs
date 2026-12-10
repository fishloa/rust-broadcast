//! HLS Sample-AES + full-segment AES-128 content protection.
//!
//! Apple's HLS-native encryption (distinct from ISO/IEC 23001-7 CENC): either
//! the whole segment is AES-128-CBC encrypted (`METHOD=AES-128`) or each
//! audio/video sample carries a clear leader with the remainder encrypted in a
//! 16-byte-block skip pattern (`METHOD=SAMPLE-AES`).
//!
//! # Byte layouts
//!
//! | Stream        | Clear prefix                 | Encrypted region                        |
//! |---------------|------------------------------|-----------------------------------------|
//! | H.264 NAL 1/5 | 1 hdr byte + 31 payload (32) | 16-byte block, then ≤144 clear (~10%)   |
//! | AAC (ADTS)    | ADTS header + 16-byte leader | 16-byte CBC blocks, `<16` trailer clear |
//! | AC-3 / E-AC-3 | 16-byte leader               | 16-byte CBC blocks, `<16` trailer clear |
//! | AES-128       | none (whole segment)         | AES-128-CBC over all bytes, PKCS#7 pad   |
//!
//! # Spec citations
//!
//! - **Apple "MPEG-2 Stream Encryption Format for HTTP Live Streaming"** — the
//!   Sample-AES sample byte patterns and IV rules; transcribed in
//!   `private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` (§2 AES-128, §3 H.264, §4 AAC,
//!   §5 AC-3, §6 E-AC-3, §9 EXT-X-KEY, §10 IV derivation, §11 cipher details).
//! - **ffmpeg `libavformat/hls_sample_aes.c`** — the CBC chaining the H.264 and
//!   E-AC-3 fixtures pin (chained across a NAL's blocks, reset per NAL; reset
//!   per E-AC-3 syncframe). See `../fixtures/mp4/PROVENANCE.md`.
//! - **RFC 8216 §4.3.2.4** — the `EXT-X-KEY` tag (`METHOD`/`URI`/`IV`/
//!   `KEYFORMAT`/`KEYFORMATVERSIONS`).
//! - **NIST SP 800-38A** — AES-128-CBC.
//!
//! No AES is rolled by hand: the [`aes`] block cipher + the [`cbc`] mode crate
//! do the work. The whole module is gated on the `sample-aes` feature; the
//! default `no_std` core build carries no crypto.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;

use aes::cipher::array::Array;
use aes::cipher::{
    BlockModeDecrypt, BlockModeEncrypt, InnerIvInit, KeyInit, KeyIvInit, block_padding::Pkcs7,
};

use broadcast_core::stage::{Instant, Stage};
use bytes::Bytes;

use crate::error::{Error, Result};
use crate::ir::CodecConfig;
use crate::mux_stage::MuxInput;
use broadcast_core::ids::TrackId;

/// AES-128-CBC encryptor (NIST SP 800-38A).
type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;
/// AES-128-CBC decryptor (NIST SP 800-38A).
type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;

// AES-128 key length, in bytes — one definition, in `isobmff::cenc` (also the
// width of a CENC key id).
use isobmff::cenc::KEY_LEN;
/// AES block size, in bytes (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §11).
pub const BLOCK_LEN: usize = 16;

// --- H.264 SAMPLE-AES (private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md §3) ---------------------

/// H.264 NAL unit type carried in the low 5 bits of the NAL header byte:
/// coded slice of a non-IDR picture (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §3.1).
pub const NAL_TYPE_NON_IDR_SLICE: u8 = 1;
/// H.264 NAL unit type: coded slice of an IDR picture
/// (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §3.1).
pub const NAL_TYPE_IDR_SLICE: u8 = 5;
/// Mask selecting the 5-bit `nal_unit_type` from the NAL header byte.
use broadcast_bitstream::nal::NAL_TYPE_MASK;
/// Minimum NAL length (bytes, header included) for encryption to apply; NALs of
/// this length or shorter are left entirely clear (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §3.1).
pub const H264_MIN_ENCRYPTED_NAL_LEN: usize = 48;
/// Clear prefix of an encrypted H.264 NAL: 1 NAL-header byte + 31 payload bytes
/// (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §3.2).
pub const H264_CLEAR_PREFIX_LEN: usize = 32;
/// Bytes left clear after each encrypted block: up to 9 blocks = 144 bytes
/// (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §3.3).
pub const H264_SKIP_LEN: usize = 144;

// --- Audio SAMPLE-AES (private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md §4–§6) ------------------

/// Clear leader after the ADTS header for AAC / after the syncframe start for
/// AC-3 / E-AC-3 (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §4.1, §5, §6).
pub const AUDIO_CLEAR_LEADER_LEN: usize = 16;
// --------------------------------------------------------------------------
// Raw AES-128-CBC primitives.
// --------------------------------------------------------------------------

/// Encrypt whole 16-byte blocks of `data` in place with AES-128-CBC.
///
/// `data.len()` must be a non-zero multiple of [`BLOCK_LEN`]; any trailing
/// partial block is the caller's responsibility (Sample-AES leaves it clear).
fn cbc_encrypt_blocks_in_place(key: &[u8; KEY_LEN], iv: &[u8; BLOCK_LEN], data: &mut [u8]) {
    cbc_encrypt_blocks_with(&aes::Aes128::new(key.into()), iv, data);
}

/// Encrypt with a caller-owned expanded cipher, reused across every block and
/// every pattern run in one sample.
fn cbc_encrypt_blocks_with(cipher: &aes::Aes128, iv: &[u8; BLOCK_LEN], data: &mut [u8]) {
    if data.is_empty() {
        return;
    }
    let mut enc = Aes128CbcEnc::inner_iv_init(cipher.clone(), &(*iv).into());
    for chunk in data.chunks_exact_mut(BLOCK_LEN) {
        let block: &mut aes::cipher::Block<aes::Aes128> = chunk
            .try_into()
            .expect("chunks_exact_mut yields block-sized chunks");
        enc.encrypt_block(block);
    }
}

/// Decrypt whole 16-byte blocks of `data` in place with AES-128-CBC.
fn cbc_decrypt_blocks_in_place(key: &[u8; KEY_LEN], iv: &[u8; BLOCK_LEN], data: &mut [u8]) {
    cbc_decrypt_blocks_with(&aes::Aes128::new(key.into()), iv, data);
}

/// Decrypt with a caller-owned expanded cipher, using the CBC backend's
/// multi-block path for runs longer than one block.
fn cbc_decrypt_blocks_with(cipher: &aes::Aes128, iv: &[u8; BLOCK_LEN], data: &mut [u8]) {
    if data.is_empty() {
        return;
    }
    let (blocks, _) = Array::<u8, aes::cipher::consts::U16>::slice_as_chunks_mut(data);
    Aes128CbcDec::inner_iv_init(cipher.clone(), &(*iv).into()).decrypt_blocks(blocks);
}

/// Encrypt whole 16-byte blocks of `data` in place with AES-128-CBC, returning
/// the running IV the next call must use (the final ciphertext block).
///
/// Used by the H.264 skip-pattern ([`h264_transform_pattern`]), whose CBC
/// chain runs across the encrypted blocks *within one NAL* and is reset per NAL
/// (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §3.4; verified against ffmpeg's
/// `hls_sample_aes.c` decryptor). The E-AC-3 path does **not** use these: it
/// resets the IV at every syncframe (§6).
fn cbc_encrypt_blocks_chained(
    cipher: &aes::Aes128,
    iv: &[u8; BLOCK_LEN],
    data: &mut [u8],
) -> [u8; BLOCK_LEN] {
    let mut state = *iv;
    if data.is_empty() {
        return state;
    }
    cbc_encrypt_blocks_with(cipher, iv, data);
    if let Some(last) = data.chunks_exact(BLOCK_LEN).next_back() {
        state.copy_from_slice(last);
    }
    state
}

/// Decrypt whole 16-byte blocks of `data` in place with AES-128-CBC, returning
/// the running IV the next call must use.
///
/// AES-CBC decryption chains on the *ciphertext*, so the carried value is the
/// last ciphertext block of `data`, captured before the in-place decrypt.
fn cbc_decrypt_blocks_chained(
    cipher: &aes::Aes128,
    iv: &[u8; BLOCK_LEN],
    data: &mut [u8],
) -> [u8; BLOCK_LEN] {
    let mut state = *iv;
    if data.is_empty() {
        return state;
    }
    if let Some(last) = data.chunks_exact(BLOCK_LEN).next_back() {
        state.copy_from_slice(last);
    }
    cbc_decrypt_blocks_with(cipher, iv, data);
    state
}

// --------------------------------------------------------------------------
// AES-128 full-segment mode (private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md §2).
// --------------------------------------------------------------------------

/// Encrypt a whole segment with AES-128-CBC and PKCS#7 padding
/// (`METHOD=AES-128`, `private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §2).
///
/// The output length is `plaintext.len()` rounded up to the next multiple of
/// [`BLOCK_LEN`] (a full padding block is appended when already aligned).
pub fn aes128_encrypt_segment(
    key: &[u8; KEY_LEN],
    iv: &[u8; BLOCK_LEN],
    plaintext: &[u8],
) -> Vec<u8> {
    let enc = Aes128CbcEnc::new(key.into(), iv.into());
    enc.encrypt_padded_vec::<Pkcs7>(plaintext)
}

/// Decrypt an AES-128 full-segment ciphertext, stripping PKCS#7 padding
/// (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §2).
///
/// Returns [`Error::InvalidInput`] if the ciphertext length is not a positive
/// multiple of [`BLOCK_LEN`] or the padding is malformed.
pub fn aes128_decrypt_segment(
    key: &[u8; KEY_LEN],
    iv: &[u8; BLOCK_LEN],
    ciphertext: &[u8],
) -> Result<Vec<u8>> {
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(BLOCK_LEN) {
        return Err(Error::InvalidInput(
            "AES-128 segment ciphertext length not a positive multiple of 16",
        ));
    }
    let dec = Aes128CbcDec::new(key.into(), iv.into());
    dec.decrypt_padded_vec::<Pkcs7>(ciphertext)
        .map_err(|_| Error::InvalidInput("AES-128 segment PKCS#7 padding invalid"))
}

// --------------------------------------------------------------------------
// H.264 SAMPLE-AES (private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md §3).
// --------------------------------------------------------------------------

/// Whether a single H.264 NAL unit (header byte included, no start code, no
/// emulation-prevention bytes) is a Sample-AES-encryptable slice
/// (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §3.1): NAL type 1 or 5 with length `> 48`.
pub fn h264_nal_is_encrypted(nal: &[u8]) -> bool {
    if nal.len() <= H264_MIN_ENCRYPTED_NAL_LEN || nal.is_empty() {
        return false;
    }
    let nal_type = nal[0] & NAL_TYPE_MASK;
    nal_type == NAL_TYPE_NON_IDR_SLICE || nal_type == NAL_TYPE_IDR_SLICE
}

/// Apply the H.264 skip-encrypt pattern (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §3.2–§3.3)
/// to the *unescaped* NAL bytes in place. `encrypt = true` encrypts, `false`
/// decrypts; the same clear/encrypted block partition is used for both.
///
/// CBC **chains across the encrypted blocks within one NAL**: the first
/// encrypted block uses `iv`, and each later encrypted block uses the previous
/// encrypted block's ciphertext as its IV. The IV is reset only at the start of
/// each NAL (i.e. per call). This is what ffmpeg's Sample-AES decryptor does
/// (`libavformat/hls_sample_aes.c` `decrypt_nal_unit`: one IV per NAL, then
/// `av_aes_crypt(..., 1, ctx->iv, 1)` updating `ctx->iv` in place across the
/// blocks); decrypting a chained stream with a per-block IV reset yields
/// garbage. Issue #1080 r05-W1.
fn h264_transform_pattern(
    key: &[u8; KEY_LEN],
    iv: &[u8; BLOCK_LEN],
    nal: &mut [u8],
    encrypt: bool,
) {
    let cipher = aes::Aes128::new(key.into());
    let mut offset = H264_CLEAR_PREFIX_LEN;
    // Running CBC state, seeded from the NAL's IV and updated with each
    // encrypted block's ciphertext (the chain input for the next block).
    let mut chain = *iv;
    while offset < nal.len() {
        let remaining = nal.len() - offset;
        // Encrypt one 16-byte block only when MORE than a whole block
        // remains (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §3.2: `bytes_remaining() >
        // 16`, strictly greater). A remainder of exactly 16 bytes is the
        // trailing block and stays clear — using `>=` here encrypted it,
        // corrupting the last 16 bytes of ~1/160 slice NALs (issue #1014).
        if remaining > BLOCK_LEN {
            let block = &mut nal[offset..offset + BLOCK_LEN];
            chain = if encrypt {
                cbc_encrypt_blocks_chained(&cipher, &chain, block)
            } else {
                cbc_decrypt_blocks_chained(&cipher, &chain, block)
            };
            offset += BLOCK_LEN;
        } else {
            // Trailing partial block (`< 16`): left clear.
            break;
        }
        offset += H264_SKIP_LEN.min(nal.len().saturating_sub(offset));
    }
}

/// Sample-AES-encrypt one H.264 NAL unit (header byte first, no Annex B start
/// code) given as *raw byte-stream* bytes (emulation-prevention bytes present),
/// returning the re-escaped encrypted NAL (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §3).
///
/// NALs that are not encryptable (type not 1/5, or `len <= 48` after
/// unescaping) are returned unchanged. The CBC chain is reset to `iv` at the
/// start of each NAL, then carried across that NAL's encrypted blocks.
pub fn h264_encrypt_nal(key: &[u8; KEY_LEN], iv: &[u8; BLOCK_LEN], nal: &[u8]) -> Vec<u8> {
    let mut raw = broadcast_bitstream::rbsp::unescape(nal);
    if !h264_nal_is_encrypted(&raw) {
        return nal.to_vec();
    }
    h264_transform_pattern(key, iv, &mut raw, true);
    broadcast_bitstream::rbsp::escape(&raw)
}

/// Sample-AES-decrypt one H.264 NAL unit produced by [`h264_encrypt_nal`],
/// returning the re-escaped cleartext NAL (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §3).
///
/// The CBC chain is reset to `iv` at the start of each NAL, then carried across
/// that NAL's encrypted blocks (see [`h264_encrypt_nal`] for the chaining rule).
pub fn h264_decrypt_nal(key: &[u8; KEY_LEN], iv: &[u8; BLOCK_LEN], nal: &[u8]) -> Vec<u8> {
    let mut raw = broadcast_bitstream::rbsp::unescape(nal);
    if !h264_nal_is_encrypted(&raw) {
        return nal.to_vec();
    }
    h264_transform_pattern(key, iv, &mut raw, false);
    broadcast_bitstream::rbsp::escape(&raw)
}

// --------------------------------------------------------------------------
// Audio SAMPLE-AES: shared leader + block loop (private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md §4–§6).
// --------------------------------------------------------------------------

/// Encrypt the whole-block region of an audio frame after `clear_prefix` clear
/// bytes, leaving the `< 16` trailer clear.
fn audio_transform(
    key: &[u8; KEY_LEN],
    iv: &[u8; BLOCK_LEN],
    frame: &mut [u8],
    clear_prefix: usize,
    encrypt: bool,
) {
    if frame.len() <= clear_prefix {
        return;
    }
    let body = &mut frame[clear_prefix..];
    let whole = (body.len() / BLOCK_LEN) * BLOCK_LEN;
    if whole == 0 {
        return;
    }
    let blocks = &mut body[..whole];
    if encrypt {
        cbc_encrypt_blocks_in_place(key, iv, blocks);
    } else {
        cbc_decrypt_blocks_in_place(key, iv, blocks);
    }
}

/// Sample-AES-encrypt one AAC ADTS frame: ADTS header + 16-byte leader clear,
/// then 16-byte CBC blocks, `< 16` trailer clear
/// (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §4). IV is reset per frame (§4.2).
pub fn aac_encrypt_frame(
    key: &[u8; KEY_LEN],
    iv: &[u8; BLOCK_LEN],
    frame: &[u8],
) -> Result<Vec<u8>> {
    let parsed = broadcast_bitstream::aac_asc::parse_adts_header(frame)?;
    let hdr = broadcast_bitstream::aac_asc::adts_header_len(&parsed);
    let mut out = frame.to_vec();
    audio_transform(key, iv, &mut out, hdr + AUDIO_CLEAR_LEADER_LEN, true);
    Ok(out)
}

/// Sample-AES-decrypt one AAC ADTS frame produced by [`aac_encrypt_frame`]
/// (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §4).
pub fn aac_decrypt_frame(
    key: &[u8; KEY_LEN],
    iv: &[u8; BLOCK_LEN],
    frame: &[u8],
) -> Result<Vec<u8>> {
    let parsed = broadcast_bitstream::aac_asc::parse_adts_header(frame)?;
    let hdr = broadcast_bitstream::aac_asc::adts_header_len(&parsed);
    let mut out = frame.to_vec();
    audio_transform(key, iv, &mut out, hdr + AUDIO_CLEAR_LEADER_LEN, false);
    Ok(out)
}

/// Sample-AES-encrypt one AC-3 or E-AC-3 frame: 16-byte leader clear, then
/// 16-byte CBC blocks, `< 16` trailer clear
/// (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §5, §6). IV is reset per frame.
pub fn ac3_encrypt_frame(key: &[u8; KEY_LEN], iv: &[u8; BLOCK_LEN], frame: &[u8]) -> Vec<u8> {
    let mut out = frame.to_vec();
    audio_transform(key, iv, &mut out, AUDIO_CLEAR_LEADER_LEN, true);
    out
}

/// Sample-AES-decrypt one AC-3 or E-AC-3 frame produced by [`ac3_encrypt_frame`]
/// (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §5, §6).
pub fn ac3_decrypt_frame(key: &[u8; KEY_LEN], iv: &[u8; BLOCK_LEN], frame: &[u8]) -> Vec<u8> {
    let mut out = frame.to_vec();
    audio_transform(key, iv, &mut out, AUDIO_CLEAR_LEADER_LEN, false);
    out
}

/// The protected block of an E-AC-3 stream is a **single syncframe**.
///
/// `eac3_encrypt_frame`/`eac3_decrypt_frame` walk the syncframes of a frame via
/// `broadcast_bitstream::ac3_syncframe::split_eac3_syncframe_ranges` (ETSI TS 102 366 §E.1.3.1.3
/// `frmsiz`), applying a 16-byte clear leader and a whole-block CBC pass to
/// each, with the **IV reset at every syncframe**.
///
/// The reset is what the independent oracle shows
/// (`../fixtures/crypto/sample-aes-eac3/`): ffmpeg decodes the reset reference 9/9
/// audio frames identical to clear but the carried-IV variant only 1/9, and
/// Bento4's `mp4hls` output is byte-identical to the reset reference. See that
/// fixture's `PROVENANCE.md` / `bento4/proof.log`.
///
/// The per-*syncframe* reset differs from the "IV is not reset at syncframe
/// boundaries within an audio frame" reading: every stream ffmpeg or Bento4 can
/// produce has one independent syncframe per audio frame, so both tools reset
/// there. IV carried across an independent + dependent syncframe pair has **NO
/// independent oracle** (see `fixtures/mp4/PROVENANCE.md` B3) — those dependent syncframes are
/// treated like independent ones (reset) until an oracle says otherwise.
///
/// # Errors
///
/// A payload that is not a clean run of syncframes (no sync word, or a
/// truncated trailing syncframe) is [`Error::InvalidInput`] rather than being
/// returned partly encrypted: an encryptor must never emit plaintext or a
/// half-encrypted access unit, which no conformant client can decrypt.
///
/// NO independent oracle for the dependent-syncframe case above.
fn eac3_transform(
    key: &[u8; KEY_LEN],
    iv: &[u8; BLOCK_LEN],
    frame: &[u8],
    encrypt: bool,
) -> Result<Vec<u8>> {
    let ranges = broadcast_bitstream::ac3_syncframe::split_eac3_syncframe_ranges(
        frame,
        &mut broadcast_bitstream::Findings::new(),
    );
    if ranges.is_empty() {
        return Err(Error::InvalidInput(
            "E-AC-3 frame does not start with a valid syncframe",
        ));
    }
    // The walk must cover the whole frame: a truncated trailing syncframe would
    // otherwise be left in the clear while the head is encrypted.
    if ranges.last().map(|&(_, end)| end) != Some(frame.len()) {
        return Err(Error::InvalidInput(
            "E-AC-3 frame has a trailing partial syncframe (walk did not cover the frame)",
        ));
    }
    let mut out = frame.to_vec();
    for (start, end) in ranges {
        // IV reset at every syncframe (see the oracle note above).
        audio_transform(
            key,
            iv,
            &mut out[start..end],
            AUDIO_CLEAR_LEADER_LEN,
            encrypt,
        );
    }
    Ok(out)
}

/// Sample-AES-encrypt one E-AC-3 audio frame, walking its syncframes with a
/// 16-byte clear leader each and resetting the IV at every syncframe
/// (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §6).
///
/// Prefer this over [`ac3_encrypt_frame`] for any E-AC-3 stream: a frame with
/// more than one syncframe (the norm for 5.1 at 1536 samples) needs a leader
/// per syncframe, which the single-leader form skips.
///
/// # Unverified corner
///
/// Carrying the IV across an independent syncframe *and its dependent
/// syncframes* (a 7.1 access unit) has **no independent oracle** — every stream
/// ffmpeg or Bento4 can produce has one independent syncframe per audio frame,
/// and both reset there (`fixtures/mp4/PROVENANCE.md` B3). This implementation resets at every
/// syncframe, including a dependent one; treat that case as unverified.
///
/// # Errors
///
/// [`Error::InvalidInput`] if the frame does not begin with a valid syncframe,
/// or if the syncframe walk does not cover the whole frame (a truncated or
/// trailing partial syncframe) — never a partial or plaintext output.
pub fn eac3_encrypt_frame(
    key: &[u8; KEY_LEN],
    iv: &[u8; BLOCK_LEN],
    frame: &[u8],
) -> Result<Vec<u8>> {
    eac3_transform(key, iv, frame, true)
}

/// Sample-AES-decrypt one E-AC-3 audio frame produced by
/// [`eac3_encrypt_frame`] (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §6).
///
/// Same unverified corner and error contract as [`eac3_encrypt_frame`]: the IV
/// resets at every syncframe, and a payload that is not a clean run of
/// syncframes is [`Error::InvalidInput`].
pub fn eac3_decrypt_frame(
    key: &[u8; KEY_LEN],
    iv: &[u8; BLOCK_LEN],
    frame: &[u8],
) -> Result<Vec<u8>> {
    eac3_transform(key, iv, frame, false)
}

// --------------------------------------------------------------------------
// EXT-X-KEY IV derivation (RFC 8216 §4.3.2.4, private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md §10).
// The tag line itself is `broadcast_hls::MediaKey::to_tag_line`'s.
// --------------------------------------------------------------------------

/// Derive the implicit IV from the media sequence number: the sequence number
/// as a 128-bit big-endian integer, zero-padded to 16 bytes
/// (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §10).
pub fn iv_from_sequence_number(media_sequence: u128) -> [u8; BLOCK_LEN] {
    media_sequence.to_be_bytes()
}

/// Which direction [`SampleAesStage`] transforms samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SampleAesOp {
    /// Protect cleartext samples (`h264_encrypt_nal`, `aac_encrypt_frame`, …).
    Encrypt,
    /// Restore protected samples (`h264_decrypt_nal`, `aac_decrypt_frame`, …).
    Decrypt,
}

impl SampleAesOp {
    /// The operation's label.
    pub fn name(&self) -> &'static str {
        match self {
            SampleAesOp::Encrypt => "encrypt",
            SampleAesOp::Decrypt => "decrypt",
        }
    }
}

broadcast_core::impl_spec_display!(SampleAesOp);

/// What [`SampleAesStage`] does to one track's samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SampleAesKind {
    H264,
    Aac,
    Ac3,
    Eac3,
    /// A codec Apple's SAMPLE-AES does not define; samples pass through.
    PassThrough,
}

/// Applies HLS SAMPLE-AES to a stream of [`MuxInput`], one sample at a time.
///
/// The IV is the caller's (an `EXT-X-KEY` `IV` or the media-sequence-derived
/// one); every sample and every NAL/frame is transformed with it, which is the
/// per-segment constant-IV shape of the format. H.264, AAC, AC-3 and E-AC-3
/// transform; any other codec passes through untouched (SAMPLE-AES defines no
/// transformation for it).
pub struct SampleAesStage {
    key: [u8; KEY_LEN],
    iv: [u8; BLOCK_LEN],
    op: SampleAesOp,
    kinds: BTreeMap<TrackId, SampleAesKind>,
    ready: VecDeque<MuxInput>,
}

impl core::fmt::Debug for SampleAesStage {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SampleAesStage")
            .field("key", &"<redacted>")
            .field("op", &self.op)
            .finish()
    }
}

/// Wipe the bound key on drop (issue #1142).
impl Drop for SampleAesStage {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.key.zeroize();
    }
}

impl SampleAesStage {
    /// A stage bound to `key` and `iv`, applying `op` to every transformable
    /// track.
    #[must_use]
    pub fn new(key: [u8; KEY_LEN], iv: [u8; BLOCK_LEN], op: SampleAesOp) -> Self {
        Self {
            key,
            iv,
            op,
            kinds: BTreeMap::new(),
            ready: VecDeque::new(),
        }
    }

    fn kind(config: &CodecConfig) -> SampleAesKind {
        match config {
            CodecConfig::Avc { .. } => SampleAesKind::H264,
            CodecConfig::Aac { .. } => SampleAesKind::Aac,
            CodecConfig::Ac3 { .. } => SampleAesKind::Ac3,
            CodecConfig::Eac3 { .. } => SampleAesKind::Eac3,
            _ => SampleAesKind::PassThrough,
        }
    }

    fn transform_h264(&self, data: &[u8]) -> Result<Vec<u8>> {
        let nals = broadcast_bitstream::annexb::iter_length_prefixed_nals(data)?;
        let mut out = Vec::with_capacity(data.len());
        for nal in nals {
            let transformed = match self.op {
                SampleAesOp::Encrypt => h264_encrypt_nal(&self.key, &self.iv, nal),
                SampleAesOp::Decrypt => h264_decrypt_nal(&self.key, &self.iv, nal),
            };
            let len = u32::try_from(transformed.len())
                .map_err(|_| Error::InvalidInput("SAMPLE-AES NAL exceeds u32 length"))?;
            out.extend_from_slice(&len.to_be_bytes());
            out.extend_from_slice(&transformed);
        }
        Ok(out)
    }

    fn transform(&self, kind: SampleAesKind, data: &[u8]) -> Result<Vec<u8>> {
        match (kind, self.op) {
            (SampleAesKind::H264, _) => self.transform_h264(data),
            (SampleAesKind::Aac, SampleAesOp::Encrypt) => {
                aac_encrypt_frame(&self.key, &self.iv, data)
            }
            (SampleAesKind::Aac, SampleAesOp::Decrypt) => {
                aac_decrypt_frame(&self.key, &self.iv, data)
            }
            (SampleAesKind::Ac3, SampleAesOp::Encrypt) => {
                Ok(ac3_encrypt_frame(&self.key, &self.iv, data))
            }
            (SampleAesKind::Ac3, SampleAesOp::Decrypt) => {
                Ok(ac3_decrypt_frame(&self.key, &self.iv, data))
            }
            (SampleAesKind::Eac3, SampleAesOp::Encrypt) => {
                eac3_encrypt_frame(&self.key, &self.iv, data)
            }
            (SampleAesKind::Eac3, SampleAesOp::Decrypt) => {
                eac3_decrypt_frame(&self.key, &self.iv, data)
            }
            (SampleAesKind::PassThrough, _) => Ok(data.to_vec()),
        }
    }
}

impl Stage for SampleAesStage {
    type In<'a> = MuxInput;
    type Out = MuxInput;
    type Error = Error;

    fn feed(&mut self, input: Self::In<'_>, _now: Instant) -> Result<()> {
        match input {
            MuxInput::Track(spec) => {
                self.kinds.insert(spec.track_id, Self::kind(&spec.config));
                self.ready.push_back(MuxInput::Track(spec));
            }
            MuxInput::Sample { track, mut sample } => {
                sample.require_no_key_group(track, "SAMPLE-AES")?;
                let kind = *self
                    .kinds
                    .get(&track)
                    .ok_or(Error::UnannouncedTrack { track })?;
                let data = self.transform(kind, &sample.data)?;
                sample.data = Bytes::from(data);
                self.ready.push_back(MuxInput::Sample { track, sample });
            }
            other => self.ready.push_back(other),
        }
        Ok(())
    }

    fn poll(&mut self) -> Option<MuxInput> {
        self.ready.pop_front()
    }

    fn finish(&mut self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use test_fixtures::vectors::{
        NIST_AES128_KEY as NIST_KEY, NIST_CBC_CIPHERTEXT_BLOCK_1 as NIST_CT,
        NIST_CBC_IV as NIST_IV, NIST_CBC_PLAINTEXT_BLOCK_1 as NIST_PT,
    };

    #[test]
    fn aes128_cbc_known_answer() {
        // Encrypting one raw block must match the published NIST ciphertext.
        let mut block = NIST_PT;
        cbc_encrypt_blocks_in_place(&NIST_KEY, &NIST_IV, &mut block);
        assert_eq!(block, NIST_CT, "AES-128-CBC block != NIST vector");

        let mut back = NIST_CT;
        cbc_decrypt_blocks_in_place(&NIST_KEY, &NIST_IV, &mut back);
        assert_eq!(back, NIST_PT, "decrypt did not recover plaintext");
    }

    #[test]
    fn aes128_segment_pkcs7_round_trip() {
        // 37 bytes → pads to 48 (next multiple of 16).
        let segment: Vec<u8> = (0u8..37).collect();
        let ct = aes128_encrypt_segment(&NIST_KEY, &NIST_IV, &segment);
        assert_eq!(ct.len(), 48, "ciphertext must be block-padded");
        assert_ne!(&ct[..segment.len()], &segment[..], "must actually encrypt");
        let pt = aes128_decrypt_segment(&NIST_KEY, &NIST_IV, &ct).unwrap();
        assert_eq!(pt, segment, "segment round-trip mismatch");

        // Already-aligned input gets a full extra padding block.
        let aligned = vec![0xABu8; 32];
        let ct2 = aes128_encrypt_segment(&NIST_KEY, &NIST_IV, &aligned);
        assert_eq!(ct2.len(), 48);
        assert_eq!(
            aes128_decrypt_segment(&NIST_KEY, &NIST_IV, &ct2).unwrap(),
            aligned
        );

        // Malformed ciphertext length is rejected, not panicked.
        assert!(matches!(
            aes128_decrypt_segment(&NIST_KEY, &NIST_IV, &[0u8; 15]),
            Err(crate::error::Error::InvalidInput(..))
        ));
        assert!(matches!(
            aes128_decrypt_segment(&NIST_KEY, &NIST_IV, &[]),
            Err(crate::error::Error::InvalidInput(..))
        ));
    }

    #[test]
    fn h264_short_nal_untouched() {
        // NAL type 5 but <= 48 bytes: left entirely clear.
        let mut nal = vec![0x65u8]; // header: type 5
        nal.extend((0u8..40).map(|i| i.wrapping_mul(7)));
        assert!(nal.len() <= H264_MIN_ENCRYPTED_NAL_LEN);
        let out = h264_encrypt_nal(&NIST_KEY, &NIST_IV, &nal);
        assert_eq!(out, nal, "short NAL must not be encrypted");
    }

    #[test]
    fn h264_wrong_type_untouched() {
        // NAL type 7 (SPS), long: never encrypted.
        let mut nal = vec![0x67u8];
        nal.extend((0u8..80).map(|i| i.wrapping_add(1)));
        assert!(nal.len() > H264_MIN_ENCRYPTED_NAL_LEN);
        let out = h264_encrypt_nal(&NIST_KEY, &NIST_IV, &nal);
        assert_eq!(out, nal, "non-slice NAL must not be encrypted");
    }

    #[test]
    fn h264_pattern_and_round_trip() {
        // A NAL with no emulation sequences so escaped == raw: type 5, 200 bytes.
        // Fill payload with a value that never forms 00 00 0x.
        let mut nal = vec![0x65u8];
        nal.extend(core::iter::repeat_n(0xAAu8, 199));
        assert_eq!(nal.len(), 200);
        assert!(h264_nal_is_encrypted(&nal));

        let enc = h264_encrypt_nal(&NIST_KEY, &NIST_IV, &nal);
        // No emulation bytes introduced (0xAA ciphertext rarely forms 00 00 0x,
        // but assert length preserved when none are needed by re-deriving).
        // First 32 bytes (clear prefix) unchanged.
        assert_eq!(&enc[..H264_CLEAR_PREFIX_LEN], &nal[..H264_CLEAR_PREFIX_LEN]);

        // Pattern offsets (no escaping expansion here → offsets are byte-exact):
        // [32 clear][16 enc][144 clear][16 enc][... ] over 200 bytes.
        // block1 = [32,48), skip = [48,192), block2 = [192,200) → only 8 bytes
        // remain (<16) so block2 is NOT encrypted (trailing partial clear).
        // Encrypted region [32,48) must differ; [48,192) and [192,200) clear.
        // Because escaping could shift bytes, compare on the unescaped form:
        let raw = broadcast_bitstream::rbsp::unescape(&nal);
        let enc_raw = broadcast_bitstream::rbsp::unescape(&enc);
        assert_eq!(raw.len(), enc_raw.len());
        assert_ne!(&enc_raw[32..48], &raw[32..48], "block1 must be encrypted");
        assert_eq!(
            &enc_raw[48..192],
            &raw[48..192],
            "skip region must be clear"
        );
        assert_eq!(
            &enc_raw[192..200],
            &raw[192..200],
            "trailing <16 must be clear"
        );

        let dec = h264_decrypt_nal(&NIST_KEY, &NIST_IV, &enc);
        assert_eq!(dec, nal, "H.264 NAL round-trip mismatch");
    }

    #[test]
    fn h264_exact_16_byte_trailer_left_clear() {
        // Oracle: `private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §3.2 (transcribed from Apple's
        // "MPEG-2 Stream Encryption Format for HTTP Live Streaming" §3.2),
        // `while (bytes_remaining() > 0) { if (bytes_remaining() > 16) {
        // encrypted_block } unencrypted_block [min(144, bytes_remaining())] }`
        // — the comparison is strictly `> 16`, so a remainder of *exactly*
        // 16 bytes at a block boundary is the trailing partial-block case
        // and must stay clear. Issue #1014: this crate used `>= 16`, so it
        // encrypted that last block instead (confirmed by temporarily
        // reverting the fix to `>=`: `enc_raw[192..208]` then differs from
        // `raw[192..208]` and the assertion below fails).
        //
        // Layout: 32 clear prefix + 16-byte encrypted block1 [32,48) +
        // 144-byte skip [48,192) + exactly 16 bytes left [192,208) — the
        // *second* loop iteration's `bytes_remaining()` is exactly 16 there,
        // which is the case the spec leaves clear.
        let mut nal = vec![0x65u8]; // type 5 (IDR slice)
        nal.extend(core::iter::repeat_n(0xAAu8, 207)); // 1 + 207 = 208 bytes, no 00 00 0x runs
        assert_eq!(nal.len(), 208);
        assert!(h264_nal_is_encrypted(&nal));

        let enc = h264_encrypt_nal(&NIST_KEY, &NIST_IV, &nal);
        let raw = broadcast_bitstream::rbsp::unescape(&nal);
        let enc_raw = broadcast_bitstream::rbsp::unescape(&enc);
        assert_eq!(raw.len(), enc_raw.len());
        assert_ne!(&enc_raw[32..48], &raw[32..48], "block1 must be encrypted");
        assert_eq!(
            &enc_raw[48..192],
            &raw[48..192],
            "144-byte skip region must be clear"
        );
        assert_eq!(
            &enc_raw[192..208],
            &raw[192..208],
            "exact-16-byte trailer must stay clear (spec: bytes_remaining() > 16)"
        );

        let dec = h264_decrypt_nal(&NIST_KEY, &NIST_IV, &enc);
        assert_eq!(dec, nal, "H.264 NAL round-trip mismatch");
    }

    #[test]
    fn h264_emulation_prevention_round_trips() {
        // Build a NAL whose payload contains 00 00 03 sequences.
        let mut nal = vec![0x65u8]; // type 5
        // `00 00 03 01` is a canonical emulation-prevention triplet; the
        // trailing 0xFF 0xEE keep groups apart so no illegal 00-00-00 run forms.
        for _ in 0..30 {
            nal.extend_from_slice(&[0x00, 0x00, 0x03, 0x01, 0xFF, 0xEE]);
        }
        assert!(nal.len() > H264_MIN_ENCRYPTED_NAL_LEN);
        // Sanity: unescape then re-escape is identity for a valid stream.
        let round = broadcast_bitstream::rbsp::escape(&broadcast_bitstream::rbsp::unescape(&nal));
        assert_eq!(round, nal, "escape/unescape not identity on valid NAL");

        let enc = h264_encrypt_nal(&NIST_KEY, &NIST_IV, &nal);
        let dec = h264_decrypt_nal(&NIST_KEY, &NIST_IV, &enc);
        assert_eq!(dec, nal, "emulation-prevention NAL round-trip mismatch");
    }

    #[test]
    fn aac_round_trip_and_clear_leader() {
        // ADTS frame: byte1 bit0 = 1 → 7-byte header (no CRC).
        let mut frame = vec![0xFF, 0xF1, 0x00, 0x00, 0x0D, 0x60, 0x00];
        frame.extend((0u8..100).map(|i| i.wrapping_mul(3)));
        let parsed = broadcast_bitstream::aac_asc::parse_adts_header(&frame).unwrap();
        let hdr = broadcast_bitstream::aac_asc::adts_header_len(&parsed);
        assert_eq!(hdr, broadcast_bitstream::aac_asc::ADTS_HEADER_SIZE);

        let enc = aac_encrypt_frame(&NIST_KEY, &NIST_IV, &frame).unwrap();
        assert_eq!(enc.len(), frame.len(), "AAC length preserved (no padding)");
        // Header + 16-byte leader clear.
        let clear = hdr + AUDIO_CLEAR_LEADER_LEN;
        assert_eq!(&enc[..clear], &frame[..clear], "leader must be clear");
        // Something in the body was encrypted.
        assert_ne!(&enc[clear..], &frame[clear..], "body must be encrypted");

        let dec = aac_decrypt_frame(&NIST_KEY, &NIST_IV, &enc).unwrap();
        assert_eq!(dec, frame, "AAC round-trip mismatch");
    }

    #[test]
    fn adts_header_len_with_crc() {
        // byte1 bit0 = 0 → 9-byte header (CRC present).
        let frame = vec![0xFF, 0xF0, 0, 0, 0x01, 0x20, 0, 0, 0];
        let parsed = broadcast_bitstream::aac_asc::parse_adts_header(&frame).unwrap();
        assert_eq!(broadcast_bitstream::aac_asc::adts_header_len(&parsed), 9);
    }

    #[test]
    fn ac3_round_trip() {
        let mut frame = vec![0x0B, 0x77]; // AC-3 syncword
        frame.extend((0u8..90).map(|i| i.wrapping_add(5)));
        let enc = ac3_encrypt_frame(&NIST_KEY, &NIST_IV, &frame);
        assert_eq!(enc.len(), frame.len());
        assert_eq!(
            &enc[..AUDIO_CLEAR_LEADER_LEN],
            &frame[..AUDIO_CLEAR_LEADER_LEN],
            "16-byte leader clear"
        );
        let dec = ac3_decrypt_frame(&NIST_KEY, &NIST_IV, &enc);
        assert_eq!(dec, frame);
    }

    /// Audit r05-W2, corrected by the independent oracle: our E-AC-3 encryptor
    /// must reproduce `../fixtures/crypto/sample-aes-eac3/enc-reset.ec3`
    /// byte-for-byte (IV reset at **every** syncframe), and must NOT reproduce
    /// `enc-carried.ec3`. ffmpeg decodes the reset file 9/9 audio frames
    /// identical to clear and the carried one 1/9; Bento4's encryptor is
    /// byte-identical to the reset reference. See that fixture's `proof.log`.
    #[test]
    fn eac3_reset_per_syncframe_matches_oracle() {
        let read = |name: &str| {
            std::fs::read(test_fixtures::path(&format!(
                "crypto/sample-aes-eac3/{}",
                name
            )))
            .unwrap_or_else(|e| panic!("read {name}: {e}"))
        };
        let clear = read("clear.ec3");
        let want_reset = read("enc-reset.ec3");
        let carried = read("enc-carried.ec3");

        // The fixture's key/IV (the playlist IV).
        const KEY: [u8; KEY_LEN] = [
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
            0x0e, 0x0f,
        ];
        const IV: [u8; BLOCK_LEN] = [
            0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d,
            0x1e, 0x1f,
        ];

        // One call for the whole frame: our walker resets per syncframe.
        let got = eac3_encrypt_frame(&KEY, &IV, &clear).expect("encrypt");
        assert_eq!(
            got, want_reset,
            "our E-AC-3 encryptor must reproduce the reset-per-syncframe reference byte-for-byte"
        );
        assert_ne!(
            got, carried,
            "our output must NOT equal the carried-IV negative control"
        );

        // Our decryptor inverts the reference exactly.
        let dec = eac3_decrypt_frame(&KEY, &IV, &want_reset).expect("decrypt");
        assert_eq!(dec, clear, "our decryptor must recover the clear E-AC-3 ES");

        // Bento4's independent encryptor output must decrypt to the clear ES.
        let bento4 = read("bento4/packed/bento4-encrypted-es.ec3");
        let dec_b = eac3_decrypt_frame(&KEY, &IV, &bento4).expect("decrypt bento4");
        assert_eq!(
            dec_b, clear,
            "Bento4's E-AC-3 output must decrypt to the clear ES (independent encryptor)"
        );
    }

    /// Audit r05-W2 fail-open fix: a payload that is not a clean run of
    /// syncframes must be an error, never returned unchanged/partly encrypted.
    #[test]
    fn eac3_unwalkable_payload_is_err() {
        // Not a syncframe at all.
        let garbage = alloc::vec![0x00u8; 64];
        assert!(matches!(
            eac3_encrypt_frame(&NIST_KEY, &NIST_IV, &garbage),
            Err(crate::error::Error::InvalidInput(..))
        ));
        assert!(matches!(
            eac3_decrypt_frame(&NIST_KEY, &NIST_IV, &garbage),
            Err(crate::error::Error::InvalidInput(..))
        ));

        // A truncated trailing syncframe must also be rejected, not left clear.
        let Ok(clear) = std::fs::read(test_fixtures::path("crypto/sample-aes-eac3/clear.ec3"))
        else {
            panic!(
                "eac3 fixture missing at {}",
                test_fixtures::path("crypto/sample-aes-eac3/clear.ec3").display()
            );
        };
        // Chop 100 bytes off the end: the last syncframe no longer completes.
        let truncated = &clear[..clear.len() - 100];
        assert!(
            matches!(
                eac3_encrypt_frame(&NIST_KEY, &NIST_IV, truncated),
                Err(crate::error::Error::InvalidInput(..))
            ),
            "a truncated trailing syncframe must be an error, not silently left clear"
        );

        // Trailing junk after the last complete syncframe: the walk stops at
        // the junk, so it no longer covers the frame — must be an error, never
        // a frame whose head is encrypted and tail left in the clear.
        let mut with_junk = clear.clone();
        with_junk.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x11]);
        assert!(
            matches!(
                eac3_encrypt_frame(&NIST_KEY, &NIST_IV, &with_junk),
                Err(crate::error::Error::InvalidInput(..))
            ),
            "trailing junk after the last syncframe must be an error"
        );
        assert!(
            matches!(
                eac3_decrypt_frame(&NIST_KEY, &NIST_IV, &with_junk),
                Err(crate::error::Error::InvalidInput(..))
            ),
            "trailing junk must also be rejected on decrypt"
        );
    }

    /// A single-syncframe chunk still encrypts (the per-syncframe walk is a
    /// no-op distinction for one syncframe), and the IV reset is what a caller
    /// passing syncframes one at a time already got.
    #[test]
    fn eac3_single_syncframe_matches_ac3_form() {
        let Ok(clear) = std::fs::read(test_fixtures::path("crypto/sample-aes-eac3/clear.ec3"))
        else {
            panic!("eac3 fixture missing");
        };
        let ranges = broadcast_bitstream::ac3_syncframe::split_eac3_syncframe_ranges(
            &clear,
            &mut broadcast_bitstream::Findings::new(),
        );
        let (s, e) = ranges[0];
        let one = &clear[s..e];
        let via_frame = eac3_encrypt_frame(&NIST_KEY, &NIST_IV, one).expect("encrypt one");
        let via_ac3 = ac3_encrypt_frame(&NIST_KEY, &NIST_IV, one);
        assert_eq!(
            via_frame, via_ac3,
            "one syncframe through either API must agree (both reset at the frame start)"
        );
    }

    #[test]
    fn iv_from_sequence_number_be() {
        assert_eq!(
            iv_from_sequence_number(7),
            [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7]
        );
        let key = broadcast_hls::MediaKey::parse(&alloc::format!(
            "METHOD=AES-128,URI=\"k\",IV=0x{}",
            broadcast_common::hex::hex_encode(&iv_from_sequence_number(5))
        ))
        .expect("the IV renders as a key attribute");
        assert_eq!(
            key.to_tag_line().expect("the key renders"),
            "#EXT-X-KEY:METHOD=AES-128,URI=\"k\",IV=0x00000000000000000000000000000005"
        );
    }

    #[test]
    fn rbsp_unescape_matches_every_former_caller_on_the_issue_inputs() {
        // Audit #2456: Sample-AES kept the `03` of these inputs while the
        // bitreader/SEI path dropped it.
        let trailing = [0x01u8, 0x00, 0x00, 0x03];
        let followed = [0x00u8, 0x00, 0x03, 0x04];
        assert_eq!(
            broadcast_bitstream::rbsp::unescape(&trailing),
            &[0x01, 0x00, 0x00]
        );
        assert_eq!(
            broadcast_bitstream::rbsp::unescape(&followed),
            &[0x00, 0x00, 0x04]
        );
        // `h264_encrypt_nal` unescapes with the Sample-AES rule; on a NAL it
        // cannot encrypt it returns the input untouched, so the two escaping
        // choices are observable through the public entry point only on an
        // encryptable NAL, which the round-trip test below covers.
        let mut encryptable: Vec<u8> = vec![0x65];
        encryptable.extend_from_slice(&trailing);
        for i in 0..96u8 {
            encryptable.push(i.wrapping_mul(7).wrapping_add(1));
        }
        let enc = h264_encrypt_nal(&NIST_KEY, &NIST_IV, &encryptable);
        let dec = h264_decrypt_nal(&NIST_KEY, &NIST_IV, &enc);
        assert_eq!(dec, encryptable);
        assert_ne!(enc, encryptable, "the NAL really was encrypted");
        // The SPS/SEI parse path unescapes through `BitReader::with_unescape`
        // and must reach the same RBSP: a `3`-byte read yields the first three
        // bytes of exactly these values.
        let mut reader =
            broadcast_bitstream::bitreader::BitReader::with_unescape(&trailing, "test")
                .expect("a non-empty NAL always unescapes");
        assert_eq!(
            reader.read_bits(24, "test").expect("3 bytes"),
            u64::from_be_bytes([0, 0, 0, 0, 0, 0x01, 0x00, 0x00])
        );
        let mut reader =
            broadcast_bitstream::bitreader::BitReader::with_unescape(&followed, "test")
                .expect("a non-empty NAL always unescapes");
        assert_eq!(
            reader.read_bits(24, "test").expect("3 bytes"),
            u64::from_be_bytes([0, 0, 0, 0, 0, 0x00, 0x00, 0x04])
        );
    }

    #[test]
    fn rbsp_escape_round_trips_a_nal_ending_in_00_00_03() {
        // A slice NAL whose cabac_zero_words leave a trailing `00 00 03`
        // (ITU-T H.264 §7.4.1): re-escaping must reproduce the input byte for
        // byte, not append a second `03`.
        let mut nal: Vec<u8> = vec![0x65];
        for i in 0..96u8 {
            nal.push(i.wrapping_mul(7).wrapping_add(1));
        }
        nal.extend_from_slice(&[0x00, 0x00, 0x03]);
        assert!(h264_nal_is_encrypted(&nal));
        let unescaped = broadcast_bitstream::rbsp::unescape(&nal);
        assert!(unescaped.ends_with(&[0x00, 0x00]));
        assert_eq!(
            broadcast_bitstream::rbsp::escape(&unescaped),
            nal,
            "escape(unescape(x)) must be byte-identical"
        );
        let enc = h264_encrypt_nal(&NIST_KEY, &NIST_IV, &nal);
        let dec = h264_decrypt_nal(&NIST_KEY, &NIST_IV, &enc);
        assert_eq!(dec, nal, "Sample-AES round trip must reproduce the NAL");
    }
    #[test]
    fn sample_aes_stage_h264_round_trips_one_length_prefixed_nal() {
        let mut nal: Vec<u8> = vec![0x65];
        for i in 0..96u8 {
            nal.push(i.wrapping_mul(3).wrapping_add(5));
        }
        let mut data = Vec::new();
        data.extend_from_slice(&u32::try_from(nal.len()).expect("len").to_be_bytes());
        data.extend_from_slice(&nal);

        let encrypt = SampleAesStage::new(NIST_KEY, NIST_IV, SampleAesOp::Encrypt);
        let protected = encrypt.transform_h264(&data).expect("encrypt");
        assert_ne!(protected, data, "encryption changes the slice payload");

        let decrypt = SampleAesStage::new(NIST_KEY, NIST_IV, SampleAesOp::Decrypt);
        let clear = decrypt.transform_h264(&protected).expect("decrypt");
        assert_eq!(clear, data, "stage round trip is byte-identical");
    }

    #[test]
    fn sample_aes_stage_passes_an_undefined_codec_through() {
        use crate::ir::DataCarriage;
        let mut stage = SampleAesStage::new(NIST_KEY, NIST_IV, SampleAesOp::Encrypt);
        let spec = crate::TrackSpec::new(
            TrackId::new(1),
            broadcast_core::timescale::Timescale::try_new(90_000).expect("timescale"),
            CodecConfig::Data {
                identity: crate::ir::DataIdentity::Ts {
                    stream_type: 6,
                    descriptors: Vec::new(),
                    carriage: DataCarriage::Pes,
                },
            },
        );
        stage
            .feed(
                MuxInput::Track(Box::new(spec)),
                broadcast_core::stage::Instant::ZERO,
            )
            .expect("track");
        while stage.poll().is_some() {}
        let sample =
            crate::ir::Sample::new(vec![1, 2, 3], Some(0), Some(0), Some(1), true).expect("timing");
        stage
            .feed(
                MuxInput::Sample {
                    track: TrackId::new(1),
                    sample,
                },
                broadcast_core::stage::Instant::ZERO,
            )
            .expect("sample");
        match stage.poll() {
            Some(MuxInput::Sample { sample, .. }) => assert_eq!(&sample.data[..], &[1, 2, 3]),
            other => panic!("expected a sample, got {other:?}"),
        }
    }
    /// Pre-optimisation Sample-AES CBC helpers, kept as a test oracle: a fresh
    /// `Aes128Cbc*::new(key, iv)` for every block/pattern run.
    fn old_cbc_chained(
        key: &[u8; KEY_LEN],
        iv: &[u8; BLOCK_LEN],
        data: &mut [u8],
        encrypt: bool,
    ) -> [u8; BLOCK_LEN] {
        let mut state = *iv;
        if data.is_empty() {
            return state;
        }
        if encrypt {
            let mut enc = Aes128CbcEnc::new(key.into(), iv.into());
            for chunk in data.chunks_exact_mut(BLOCK_LEN) {
                let block: &mut aes::cipher::Block<aes::Aes128> = chunk
                    .try_into()
                    .expect("chunks_exact_mut yields block-sized chunks");
                enc.encrypt_block(block);
            }
            state.copy_from_slice(data.chunks_exact(BLOCK_LEN).next_back().expect("non-empty"));
        } else {
            state.copy_from_slice(data.chunks_exact(BLOCK_LEN).next_back().expect("non-empty"));
            let mut dec = Aes128CbcDec::new(key.into(), iv.into());
            for chunk in data.chunks_exact_mut(BLOCK_LEN) {
                let block: &mut aes::cipher::Block<aes::Aes128> = chunk
                    .try_into()
                    .expect("chunks_exact_mut yields block-sized chunks");
                dec.decrypt_block(block);
            }
        }
        state
    }

    fn old_cbc_whole(key: &[u8; KEY_LEN], iv: &[u8; BLOCK_LEN], data: &mut [u8], encrypt: bool) {
        if data.is_empty() {
            return;
        }
        if encrypt {
            let mut enc = Aes128CbcEnc::new(key.into(), iv.into());
            for chunk in data.chunks_exact_mut(BLOCK_LEN) {
                let block: &mut aes::cipher::Block<aes::Aes128> = chunk
                    .try_into()
                    .expect("chunks_exact_mut yields block-sized chunks");
                enc.encrypt_block(block);
            }
        } else {
            let mut dec = Aes128CbcDec::new(key.into(), iv.into());
            for chunk in data.chunks_exact_mut(BLOCK_LEN) {
                let block: &mut aes::cipher::Block<aes::Aes128> = chunk
                    .try_into()
                    .expect("chunks_exact_mut yields block-sized chunks");
                dec.decrypt_block(block);
            }
        }
    }

    fn old_h264_transform(
        key: &[u8; KEY_LEN],
        iv: &[u8; BLOCK_LEN],
        nal: &mut [u8],
        encrypt: bool,
    ) {
        let mut offset = H264_CLEAR_PREFIX_LEN;
        let mut chain = *iv;
        while offset < nal.len() {
            if nal.len() - offset > BLOCK_LEN {
                let block = &mut nal[offset..offset + BLOCK_LEN];
                chain = old_cbc_chained(key, &chain, block, encrypt);
                offset += BLOCK_LEN;
            } else {
                break;
            }
            offset += H264_SKIP_LEN.min(nal.len().saturating_sub(offset));
        }
    }

    fn old_audio_transform(
        key: &[u8; KEY_LEN],
        iv: &[u8; BLOCK_LEN],
        frame: &mut [u8],
        clear_prefix: usize,
        encrypt: bool,
    ) {
        if frame.len() <= clear_prefix {
            return;
        }
        let body = &mut frame[clear_prefix..];
        let whole = (body.len() / BLOCK_LEN) * BLOCK_LEN;
        if whole == 0 {
            return;
        }
        old_cbc_whole(key, iv, &mut body[..whole], encrypt);
    }

    fn rng(state: &mut u64) -> u64 {
        *state ^= *state >> 12;
        *state ^= *state << 25;
        *state ^= *state >> 27;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// The key-reuse path must produce byte-identical bytes to the old
    /// key-per-block code over randomized inputs and the real H.264 fixture,
    /// including empty/short NALs and a pattern run at the very end.
    #[test]
    fn sample_aes_cipher_matches_old_key_per_block_oracle() {
        let key = [0x37u8; KEY_LEN];
        let iv = [0x91u8; BLOCK_LEN];
        let mut state = 0xD1B5_4A32_D192_ED03u64;
        for len in [0usize, 1, 31, 32, 47, 48, 49, 64, 176, 1024, 4096] {
            for encrypt in [true, false] {
                let mut data = vec![0u8; len];
                for byte in &mut data {
                    *byte = rng(&mut state) as u8;
                }
                let mut fast = data.clone();
                let mut slow = data.clone();
                h264_transform_pattern(&key, &iv, &mut fast, encrypt);
                old_h264_transform(&key, &iv, &mut slow, encrypt);
                assert_eq!(fast, slow, "h264 len {len} encrypt {encrypt}");

                let prefix = 16usize;
                let mut fast_audio = data.clone();
                let mut slow_audio = data.clone();
                audio_transform(&key, &iv, &mut fast_audio, prefix, encrypt);
                old_audio_transform(&key, &iv, &mut slow_audio, prefix, encrypt);
                assert_eq!(fast_audio, slow_audio, "audio len {len} encrypt {encrypt}");
            }
        }
        let es = test_fixtures::read("crypto/sample-aes-h264/clear.h264");
        for nal in broadcast_bitstream::annexb::iter_annexb_nals(&es) {
            for encrypt in [true, false] {
                let mut fast = nal.to_vec();
                let mut slow = nal.to_vec();
                h264_transform_pattern(&key, &iv, &mut fast, encrypt);
                old_h264_transform(&key, &iv, &mut slow, encrypt);
                assert_eq!(
                    fast,
                    slow,
                    "fixture NAL len {} encrypt {encrypt}",
                    nal.len()
                );
            }
        }
    }
}
