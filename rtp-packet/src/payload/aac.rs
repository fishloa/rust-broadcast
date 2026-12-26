//! MPEG-4 generic payload, mode `AAC-hbr` — RFC 3640 §3.2 and §3.3.6: the
//! AU-headers section that leads each packet, AU fragmentation across packets
//! that share one timestamp (§3.2.3.1), and the reassembly that reads both
//! back.

use super::boundary::UnitStart;
use crate::error::{Error, Result};
use crate::header::RtpPacket;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use broadcast_core::Parse;
use broadcast_core::bits::BitReader;
use broadcast_core::error::{BufferTooShort, InvalidValue};
use broadcast_core::wire::Reader;

/// `sizeLength` of `AAC-hbr`: the AU-size field width in bits (RFC 3640
/// §3.3.6).
pub const SIZE_LENGTH: u32 = 13;
/// `indexLength` of `AAC-hbr`: the AU-index field width in bits.
pub const INDEX_LENGTH: u32 = 3;
/// `indexDeltaLength` of `AAC-hbr`: the AU-index-delta field width in bits.
pub const INDEX_DELTA_LENGTH: u32 = 3;
/// One `AAC-hbr` AU-header: `sizeLength + indexLength` = 16 bits.
pub const AU_HEADER_LEN: usize = 2;
/// The AU-headers-length prefix: 16 bits (RFC 3640 §3.2.1).
pub const AU_HEADERS_LENGTH_LEN: usize = 2;
/// The AU-headers section of a packet carrying one AU: the length prefix and
/// one AU-header.
pub const SINGLE_AU_SECTION_LEN: usize = AU_HEADERS_LENGTH_LEN + AU_HEADER_LEN;

/// The SDP `a=fmtp` value of an `AAC-hbr` stream (RFC 3640 §4.1): the payload
/// type, then `streamtype`, `profile-level-id`, `mode`, `config` (the hex
/// AudioSpecificConfig) and the three field widths, `; `-joined.
///
/// `profile-level-id` is the lowest level of the AAC, HE-AAC or HE-AAC v2
/// Profile whose channel count and sampling rate hold `config_hex` (ISO/IEC
/// 14496-3:2009 Tables 1.10 to 1.12 and 1.14), and 254 ("no audio profile
/// specified") where none of them does.
#[must_use]
pub fn fmtp(payload_type: u8, config_hex: &str) -> String {
    let profile_level_id = profile_level_id(config_hex).unwrap_or(NO_AUDIO_PROFILE_SPECIFIED);
    format!(
        "{payload_type} streamtype=5; profile-level-id={profile_level_id}; mode=AAC-hbr; config={config_hex}; sizeLength={SIZE_LENGTH}; indexLength={INDEX_LENGTH}; indexDeltaLength={INDEX_DELTA_LENGTH}"
    )
}

const AUDIO_OBJECT_TYPE_BITS: u32 = 5;
const SAMPLING_FREQUENCY_INDEX_BITS: u32 = 4;
const SAMPLING_FREQUENCY_BITS: u32 = 24;
const CHANNEL_CONFIGURATION_BITS: u32 = 4;
const SAMPLING_FREQUENCY_INDEX_EXPLICIT: u64 = 0xF;
/// ISO/IEC 14496-3:2009 Table 1.18.
const SAMPLING_FREQUENCIES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];
const AOT_AAC_LC: u64 = 2;
const AOT_SBR: u64 = 5;
const AOT_PS: u64 = 29;
const STEREO_CHANNEL_CONFIGURATION: u64 = 2;
/// Five main channels and an LFE (ISO/IEC 14496-3:2009 Table 1.19).
const SURROUND_CHANNEL_CONFIGURATION: u64 = 6;
const RATE_24_KHZ: u32 = 24_000;
const RATE_48_KHZ: u32 = 48_000;
const RATE_96_KHZ: u32 = 96_000;
const NO_AUDIO_PROFILE_SPECIFIED: u8 = 0xFE;

/// One profile's `audioProfileLevelIndication` values: for one or two
/// channels, then for up to five, each the highest core sampling rate and the
/// value, lowest level first.
struct ProfileLevels {
    stereo: &'static [(u32, u8)],
    five_channel: &'static [(u32, u8)],
}

const AAC_PROFILE: ProfileLevels = ProfileLevels {
    stereo: &[
        (RATE_24_KHZ, 0x28),
        (RATE_48_KHZ, 0x29),
        (RATE_96_KHZ, 0x2B),
    ],
    five_channel: &[(RATE_48_KHZ, 0x2A), (RATE_96_KHZ, 0x2B)],
};
const HE_AAC_PROFILE: ProfileLevels = ProfileLevels {
    stereo: &[(RATE_24_KHZ, 0x2C), (RATE_48_KHZ, 0x2D)],
    five_channel: &[(RATE_24_KHZ, 0x2E), (RATE_48_KHZ, 0x2F)],
};
const HE_AAC_V2_PROFILE: ProfileLevels = ProfileLevels {
    stereo: &[(RATE_24_KHZ, 0x30), (RATE_48_KHZ, 0x32)],
    five_channel: &[(RATE_24_KHZ, 0x32), (RATE_48_KHZ, 0x33)],
};

fn profile_level_id(config_hex: &str) -> Option<u8> {
    let config = broadcast_common::hex::hex_decode(config_hex)?;
    let mut r = BitReader::new(&config);
    let mut read = |bits| r.read_bits(bits, "AudioSpecificConfig").ok();
    let profile = match read(AUDIO_OBJECT_TYPE_BITS)? {
        AOT_AAC_LC => AAC_PROFILE,
        AOT_SBR => HE_AAC_PROFILE,
        AOT_PS => HE_AAC_V2_PROFILE,
        _ => return None,
    };
    let rate = match read(SAMPLING_FREQUENCY_INDEX_BITS)? {
        SAMPLING_FREQUENCY_INDEX_EXPLICIT => read(SAMPLING_FREQUENCY_BITS)? as u32,
        index => *SAMPLING_FREQUENCIES.get(index as usize)?,
    };
    let levels = match read(CHANNEL_CONFIGURATION_BITS)? {
        0 => return None,
        ..=STEREO_CHANNEL_CONFIGURATION => profile.stereo,
        ..=SURROUND_CHANNEL_CONFIGURATION => profile.five_channel,
        _ => return None,
    };
    levels
        .iter()
        .find(|(max_rate, _)| rate <= *max_rate)
        .map(|&(_, value)| value)
}

/// The split of an access unit of `au_len` bytes into fragments of at most
/// `budget` bytes (RFC 3640 §3.2.3.1), as ranges of the access unit.
///
/// # Errors
///
/// [`Error::InvalidValue`] for a zero `budget`.
pub fn fragments(au_len: usize, budget: usize) -> Result<Vec<core::ops::Range<usize>>> {
    if budget == 0 {
        return Err(Error::InvalidValue(InvalidValue::new(
            "aac_fragment_budget",
            0,
            "a fragment needs at least one byte",
        )));
    }
    Ok(super::chunks(au_len, budget))
}

/// The AU-headers section for a packet carrying (a fragment of) one access
/// unit of `au_len` bytes: `AU-headers-length` then one AU-header holding the
/// **whole** AU's size, also on a fragment (RFC 3640 §3.2.3.2).
///
/// # Errors
///
/// [`Error::InvalidValue`] (`aac_au_size`) when `au_len` does not fit the
/// 13-bit AU-size field.
pub fn au_headers_section(au_len: usize) -> Result<[u8; SINGLE_AU_SECTION_LEN]> {
    if au_len >= (1usize << SIZE_LENGTH) {
        return Err(Error::InvalidValue(InvalidValue::new(
            "aac_au_size",
            au_len as u64,
            "exceeds 13-bit AAC-hbr AU-size field",
        )));
    }
    let bits = (AU_HEADER_LEN * u8::BITS as usize) as u16;
    let header = (au_len as u16) << INDEX_LENGTH;
    let mut out = [0u8; SINGLE_AU_SECTION_LEN];
    out[..AU_HEADERS_LENGTH_LEN].copy_from_slice(&bits.to_be_bytes());
    out[AU_HEADERS_LENGTH_LEN..].copy_from_slice(&header.to_be_bytes());
    Ok(out)
}

/// One access unit read back from its RTP packets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessUnit {
    /// The raw 32-bit RTP timestamp of the unit's packets (RFC 3550 §5.1).
    pub timestamp: u32,
    /// The access unit.
    pub data: Vec<u8>,
}

struct Pending {
    timestamp: u32,
    size: usize,
    seq: u16,
    gap: bool,
    data: Vec<u8>,
}

fn complete_if_exact(aus: &mut Vec<AccessUnit>, pending: &mut Option<Pending>) {
    if pending
        .as_ref()
        .is_some_and(|p| !p.gap && !p.data.is_empty() && p.data.len() == p.size)
        && let Some(p) = pending.take()
    {
        aus.push(AccessUnit {
            timestamp: p.timestamp,
            data: p.data,
        });
    }
}

/// The AU sizes a payload's AU-headers section states, and where its AU data
/// starts (RFC 3640 §3.2.1).
fn au_sizes(payload: &[u8]) -> Result<(Vec<usize>, usize)> {
    if payload.len() < AU_HEADERS_LENGTH_LEN {
        return Err(Error::BufferTooShort(BufferTooShort::new(
            AU_HEADERS_LENGTH_LEN,
            payload.len(),
            "AAC AU-headers-length",
        )));
    }
    let headers_bits = Reader::new(payload).u16("AAC AU-headers-length")? as usize;
    let header_bytes = headers_bits.div_ceil(u8::BITS as usize);
    let num_headers = headers_bits / (AU_HEADER_LEN * u8::BITS as usize);
    let off = AU_HEADERS_LENGTH_LEN;
    if off + header_bytes > payload.len() {
        return Err(Error::BufferTooShort(BufferTooShort::new(
            off + header_bytes,
            payload.len(),
            "AAC AU headers",
        )));
    }
    let mut sizes = Vec::with_capacity(num_headers);
    for h in 0..num_headers {
        let header = Reader::at(payload, off + h * AU_HEADER_LEN).u16("AAC AU headers")?;
        sizes.push((header >> INDEX_LENGTH) as usize);
    }
    Ok((sizes, off + header_bytes))
}

/// The place of an `AAC-hbr` payload in its RTP access-unit group: a packet that
/// holds every AU it announces in full depends on no other packet. A packet
/// short of its announced size is one of several fragments (RFC 3640
/// §3.2.3.2), and nothing in it says which.
#[must_use]
pub fn unit_start(payload: &[u8]) -> UnitStart {
    match au_sizes(payload) {
        Ok((sizes, off)) if sizes.iter().sum::<usize>() <= payload.len() - off => UnitStart::Opens,
        _ => UnitStart::MayOpen,
    }
}

/// Reassemble access units from whole RTP packets in sequence order
/// (RFC 3640 §3.2): packets with several whole AUs, and AUs fragmented across
/// packets that share one timestamp with the marker on the last (§3.1).
///
/// A fragment run is accepted only when contiguous (each fragment the next
/// sequence number) and when its bytes equal the declared `AU-size` exactly; a
/// run with a hole or an excess is discarded and reassembly resumes at the
/// next access unit. A packet with an empty payload is received, not lost, and
/// carries no media.
///
/// # Errors
///
/// The RTP header's own error for an unparseable packet, and
/// [`Error::BufferTooShort`] for a payload shorter than its AU-headers section
/// declares.
pub fn reassemble(packets: &[Vec<u8>]) -> Result<Vec<AccessUnit>> {
    let mut aus = Vec::new();
    let mut pending: Option<Pending> = None;

    for pkt in packets {
        let hdr = RtpPacket::parse(pkt)?;
        let payload = hdr.payload;
        let sequence = hdr.sequence_number.get();
        if payload.is_empty() {
            // Received, not lost: a run of fragments goes on behind it.
            if let Some(p) = pending.as_mut()
                && p.seq.wrapping_add(1) == sequence
            {
                p.seq = sequence;
            }
            continue;
        }
        let (sizes, mut off) = au_sizes(payload)?;

        if pending
            .as_ref()
            .is_some_and(|p| p.timestamp != hdr.timestamp)
        {
            complete_if_exact(&mut aus, &mut pending);
            pending = None;
        }

        for size in sizes {
            let take = size.min(payload.len().saturating_sub(off));
            let fragment = &payload[off..off + take];
            match pending.as_mut() {
                Some(p) if p.size == size && p.seq.wrapping_add(1) == sequence => {
                    p.data.extend_from_slice(fragment);
                    p.seq = sequence;
                }
                Some(p) if p.size == size => {
                    complete_if_exact(&mut aus, &mut pending);
                    pending = Some(Pending {
                        timestamp: hdr.timestamp,
                        size,
                        seq: sequence,
                        gap: true,
                        data: fragment.to_vec(),
                    });
                }
                _ => {
                    complete_if_exact(&mut aus, &mut pending);
                    pending = Some(Pending {
                        timestamp: hdr.timestamp,
                        size,
                        seq: sequence,
                        gap: false,
                        data: fragment.to_vec(),
                    });
                }
            }
            off += take;
            complete_if_exact(&mut aus, &mut pending);
        }
        if hdr.marker {
            complete_if_exact(&mut aus, &mut pending);
            pending = None;
        }
    }
    complete_if_exact(&mut aus, &mut pending);
    Ok(aus)
}
