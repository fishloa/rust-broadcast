//! MPEG-TS packet parser and section reassembler — ITU-T H.222.0 §2.4 (= ISO/IEC 13818-1).

use crate::error::{Error, Result};
use crate::pid::Pid;
use broadcast_core::len::{need_in, need_out};

/// Size of one MPEG-TS packet (ETSI EN 300 468 §3.2, ISO/IEC 13818-1 §2.4.3.2).
pub const TS_PACKET_SIZE: usize = 188;
/// Sync byte that every TS packet starts with (ISO/IEC 13818-1 §2.4.3.3).
pub const TS_SYNC_BYTE: u8 = 0x47;
/// The IP datagram that fits a 1500-byte Ethernet MTU: the common outer
/// datagram for TS over UDP/SRT/RTP, in bytes. The 28 bytes are the smallest
/// IP + UDP header pair (IPv4 header, or IPv6 with one extension header, plus
/// the UDP header), so a datagram of this size never fragments even for a
/// transport that sets the Don't-Fragment bit.
pub const MAX_DATAGRAM_PAYLOAD: usize = 1472;
/// TS packets carried in one datagram over IP: 7 whole 188-byte packets
/// (1316 bytes), the largest whole-packet multiple that fits
/// [`MAX_DATAGRAM_PAYLOAD`] — the TS-over-UDP payload size the RTP payload
/// conventions describe. A sender that ignored this and wrote a whole muxed
/// frame per datagram had every frame over about 1.3 kB dropped for
/// exceeding the receiver's MTU-sized cap.
pub const TS_PACKETS_PER_DATAGRAM: usize = 7;
/// Bytes of TS carried in one datagram over IP: [`TS_PACKETS_PER_DATAGRAM`]
/// whole packets.
pub const TS_BYTES_PER_DATAGRAM: usize = TS_PACKETS_PER_DATAGRAM * TS_PACKET_SIZE;
/// Upper bound on a single section: `section_length` is 12 bits (max 4095)
/// plus the 3-byte header = 4098. (Long-form SI caps `section_length` at
/// 4093 → total 4096, but maximal short-form private sections may reach
/// 4098; the reassembler accepts the absolute ceiling.)
const MAX_SECTION_SIZE: usize = 4098;
/// Bytes before the `section_length` payload: `table_id` (1) + the two bytes
/// carrying the syntax/RFU flags and the 12-bit `section_length`
/// (ISO/IEC 13818-1 §2.4.4.1).
const SECTION_HEADER_LEN: usize = 3;
/// Byte offsets within the 3-byte section header (ISO/IEC 13818-1 §2.4.4.1).
const SECTION_TABLE_ID_OFFSET: usize = 0;
const SECTION_FLAGS_OFFSET: usize = SECTION_TABLE_ID_OFFSET + 1;
const SECTION_LENGTH_LO_OFFSET: usize = SECTION_FLAGS_OFFSET + 1;
/// Mask for the 4 most-significant `section_length` bits in a section's second
/// byte (ISO/IEC 13818-1 §2.4.4.1 — `section_length` is 12 bits). Shared with
/// the packetiser in `mux.rs`.
pub(crate) const SECTION_LENGTH_HI_MASK: u8 = 0x0F;

/// MPEG-2 stuffing byte (ISO/IEC 13818-1 §2.4.4.1: `0xFF` fill after the last section in a payload; also the packet fill value).
pub(crate) const STUFFING_BYTE: u8 = 0xFF;

/// Bit shift that places the high byte of a 16-bit field in position.
const HIGH_BYTE_SHIFT: u32 = 8;

/// Decode the 12-bit `section_length` field from a section's first 3 bytes
/// (byte 1 bits 3-0 hi, byte 2 lo) and return the section's **total** size:
/// `section_length + SECTION_HEADER_LEN`, the 3-byte common header plus every
/// declared byte after it (ISO/IEC 13818-1 §2.4.4.1). Returns `None` if
/// `bytes` has fewer than `SECTION_HEADER_LEN` bytes.
///
/// W14 (#1074): this decode used to be written out separately in four places
/// (twice in this file, once in `mux.rs`, once in `section.rs`).
pub(crate) fn section_total_len(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < SECTION_HEADER_LEN {
        return None;
    }
    let section_length = ((bytes[SECTION_FLAGS_OFFSET] & SECTION_LENGTH_HI_MASK) as usize)
        << HIGH_BYTE_SHIFT
        | bytes[SECTION_LENGTH_LO_OFFSET] as usize;
    Some(SECTION_HEADER_LEN + section_length)
}

/// 2-bit `transport_scrambling_control` field — ITU-T H.222.0 (08/2023) Table 2-4
/// (defines only `00` = not scrambled); DVB assigns `01`/`10`/`11` in ETSI TS 100 289
/// V1.1.1 §5.1 Table 1 (reserved, even CW, odd CW).
///
/// MPEG-2 leaves `01`/`10`/`11` as user-defined; DVB's common-scrambling convention
/// assigns `10` = even control word, `11` = odd control word, `01` = reserved for future
/// DVB use. The field lives in the TS header and is never applied to the header itself —
/// only to the packet payload.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum ScramblingControl {
    /// `00` — not scrambled. The only MPEG-2-defined value (H.222.0 Table 2-4).
    NotScrambled,
    /// `01` — reserved for future DVB use (ETSI TS 100 289 V1.1.1 §5.1 Table 1).
    Reserved,
    /// `10` — TS packet payload scrambled with the **even** control word
    /// (DVB common scrambling, ETSI TS 100 289 V1.1.1 §5.1 Table 1).
    EvenKey,
    /// `11` — TS packet payload scrambled with the **odd** control word
    /// (DVB common scrambling, ETSI TS 100 289 V1.1.1 §5.1 Table 1).
    OddKey,
}

impl ScramblingControl {
    /// Decode from the 2-bit `transport_scrambling_control` value (masked to `[1:0]`).
    pub fn from_bits(bits: u8) -> Self {
        match bits & SCRAMBLING_BITS {
            0b00 => Self::NotScrambled,
            0b01 => Self::Reserved,
            0b10 => Self::EvenKey,
            _ => Self::OddKey,
        }
    }

    /// Encode as the 2-bit `transport_scrambling_control` field value (`[1:0]`).
    ///
    /// The returned byte is in the range `0x00`–`0x03`; the caller shifts it
    /// into position within the TS header byte 3 (H.222.0 Table 2-4).
    pub fn to_bits(self) -> u8 {
        match self {
            Self::NotScrambled => 0b00,
            Self::Reserved => 0b01,
            Self::EvenKey => 0b10,
            Self::OddKey => 0b11,
        }
    }

    /// Short label for this value, per the #204 convention.
    pub fn name(&self) -> &'static str {
        match self {
            Self::NotScrambled => "not_scrambled",
            Self::Reserved => "reserved",
            Self::EvenKey => "even_key",
            Self::OddKey => "odd_key",
        }
    }
}

broadcast_core::impl_spec_display!(ScramblingControl);

/// 2-bit `adaptation_field_control` field — ITU-T H.222.0 (08/2023) Table 2-5.
///
/// Decoders shall discard packets with value `00` (`Reserved`). Null packets use `01`
/// (`PayloadOnly`). [`TsHeader::adaptation_field_control`] carries the value;
/// [`TsHeader::has_adaptation`] / [`TsHeader::has_payload`] answer the two flag
/// questions.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum AdaptationFieldControl {
    /// `00` — reserved for future use; decoders shall discard (H.222.0 Table 2-5).
    Reserved,
    /// `01` — no adaptation_field, payload only (H.222.0 Table 2-5).
    PayloadOnly,
    /// `10` — adaptation_field only, no payload (H.222.0 Table 2-5).
    AdaptationOnly,
    /// `11` — adaptation_field followed by payload (H.222.0 Table 2-5).
    AdaptationAndPayload,
}

impl AdaptationFieldControl {
    /// Convert the two decoded boolean flags into the field's value.
    pub fn from_flags(has_adaptation: bool, has_payload: bool) -> Self {
        match (has_adaptation, has_payload) {
            (false, false) => Self::Reserved,
            (false, true) => Self::PayloadOnly,
            (true, false) => Self::AdaptationOnly,
            (true, true) => Self::AdaptationAndPayload,
        }
    }

    /// The `(has_adaptation, has_payload)` flag pair; the inverse of
    /// [`from_flags`](Self::from_flags).
    pub fn to_flags(self) -> (bool, bool) {
        match self {
            Self::Reserved => (false, false),
            Self::PayloadOnly => (false, true),
            Self::AdaptationOnly => (true, false),
            Self::AdaptationAndPayload => (true, true),
        }
    }

    /// Encode as the 2-bit `adaptation_field_control` field value (`[1:0]`).
    ///
    /// Bit 1 = adaptation present, bit 0 = payload present (H.222.0 Table 2-5).
    /// The returned byte is in the range `0x00`–`0x03`; the caller shifts it
    /// into bits `[5:4]` of TS header byte 3.
    pub fn to_bits(self) -> u8 {
        match self {
            Self::Reserved => 0b00,
            Self::PayloadOnly => 0b01,
            Self::AdaptationOnly => 0b10,
            Self::AdaptationAndPayload => 0b11,
        }
    }

    /// Short label for this value, per the #204 convention.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Reserved => "reserved",
            Self::PayloadOnly => "payload_only",
            Self::AdaptationOnly => "adaptation_only",
            Self::AdaptationAndPayload => "adaptation_and_payload",
        }
    }
}

broadcast_core::impl_spec_display!(AdaptationFieldControl);

/// ISO/IEC 13818-1 §2.4.3.3: transport header byte 1 bit 7 = tei (Transport Error Indicator).
const TEI_MASK: u8 = 0x80;
/// ISO/IEC 13818-1 §2.4.3.3: byte 1 bit 6 = pusi (Payload Unit Start Indicator).
const PUSI_MASK: u8 = 0x40;
/// ISO/IEC 13818-1 §2.4.3.3: byte 1 bits `[4:0]` = 13-bit PID (upper 5 bits).
pub const PID_MASK_HI: u8 = 0x1F;
/// ISO/IEC 13818-1 §2.4.3.3: byte 3 bits `[7:6]` = 2-bit scrambling control.
pub const SCRAMBLING_MASK: u8 = 0xC0;
/// Shift of the 2-bit `transport_scrambling_control` in header byte 3.
const SCRAMBLING_SHIFT: u32 = 6;
/// Width mask of the 2-bit `transport_scrambling_control` value.
const SCRAMBLING_BITS: u8 = SCRAMBLING_MASK >> SCRAMBLING_SHIFT;
/// Shift of the 2-bit `adaptation_field_control` in header byte 3.
const ADAPTATION_SHIFT: u32 = 4;
/// Width mask of the 2-bit `adaptation_field_control` value.
const ADAPTATION_CONTROL_MASK: u8 = 0b11;
/// ISO/IEC 13818-1 §2.4.3.3: byte 3 bit 5 = adaptation_field_control (bit 5 = 1 means adaptation present).
pub const ADAPTATION_FLAG: u8 = 0x20;
/// ISO/IEC 13818-1 §2.4.3.3: byte 3 bit 4 = adaptation_field_control (bit 4 = 1 means payload present).
pub const PAYLOAD_FLAG: u8 = 0x10;
/// ISO/IEC 13818-1 §2.4.3.3: byte 3 bits `[3:0]` = 4-bit continuity_counter.
pub const CC_MASK: u8 = 0x0F;

/// Byte offset of the `tei`/`pusi`/PID-high-byte byte in the 4-byte TS header
/// (ISO/IEC 13818-1 §2.4.3.3).
const TEI_PUSI_PID_HI_OFFSET: usize = 1;
/// Byte offset of the PID low byte in the 4-byte TS header.
const PID_LO_OFFSET: usize = 2;
/// Byte offset of the `transport_scrambling_control`/`adaptation_field_control`/
/// `continuity_counter` byte in the 4-byte TS header.
pub(crate) const SCRAMBLING_AFC_CC_OFFSET: usize = 3;

/// The 4-bit `continuity_counter` field (ISO/IEC 13818-1 §2.4.3.3).
///
/// Wraps modulo 16 per PID; only packets that carry a payload increment it.
/// The value is always `0..=15`, so an out-of-range counter cannot be written
/// into a header.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct ContinuityCounter(u8);

impl ContinuityCounter {
    /// The counter value that starts a stream (`0`).
    pub const ZERO: Self = Self(0);

    /// The counter after `self`: `(self + 1) mod 16`.
    #[must_use]
    pub const fn next(self) -> Self {
        Self((self.0 + 1) % COUNT_MODULUS)
    }

    /// The raw 4-bit value (`0..=15`).
    #[must_use]
    pub const fn value(self) -> u8 {
        self.0
    }

    /// The forward distance from `from` to `self`, `(self - from) mod 16`:
    /// `1` for an in-order step, `0` for a duplicate, `2` for one lost
    /// packet, wrapping correctly from 15 to 0.
    #[must_use]
    pub const fn forward_distance_from(self, from: Self) -> u8 {
        (self.0 + COUNT_MODULUS - from.0) % COUNT_MODULUS
    }

    /// Construct from a raw value, rejecting anything wider than 4 bits.
    ///
    /// # Errors
    /// [`ContinuityCounterOutOfRange`] when `value > 15`.
    pub const fn try_new(value: u8) -> core::result::Result<Self, ContinuityCounterOutOfRange> {
        if value > CC_MASK {
            Err(ContinuityCounterOutOfRange { value })
        } else {
            Ok(Self(value))
        }
    }

    /// Construct from the low 4 bits of `value`, **deliberately** discarding
    /// the rest: the explicit name for extracting the field out of header
    /// byte 3 (ISO/IEC 13818-1 §2.4.3.3, bits `[3:0]`).
    #[must_use]
    pub const fn from_wire_masked(value: u8) -> Self {
        Self(value & CC_MASK)
    }
}

/// The modulus of the 4-bit `continuity_counter` (ISO/IEC 13818-1 §2.4.3.3).
const COUNT_MODULUS: u8 = CC_MASK + 1;

impl From<ContinuityCounter> for u8 {
    fn from(cc: ContinuityCounter) -> Self {
        cc.0
    }
}

impl TryFrom<u8> for ContinuityCounter {
    type Error = ContinuityCounterOutOfRange;
    fn try_from(value: u8) -> core::result::Result<Self, Self::Error> {
        Self::try_new(value)
    }
}

impl core::fmt::Debug for ContinuityCounter {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "ContinuityCounter({})", self.0)
    }
}

impl core::fmt::Display for ContinuityCounter {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A value that does not fit the 4-bit `continuity_counter` field
/// (ISO/IEC 13818-1 §2.4.3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("continuity_counter {value} exceeds the 4-bit range 0..=15")]
#[non_exhaustive]
pub struct ContinuityCounterOutOfRange {
    /// The rejected value.
    pub value: u8,
}

/// Parsed TS header — the 4-byte transport header fields.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct TsHeader {
    /// Transport Error Indicator — set by the demodulator when an
    /// uncorrectable error is present in the packet.
    pub tei: bool,
    /// Payload Unit Start Indicator — first byte of the payload is a new
    /// PES packet or PSI section header when set.
    pub pusi: bool,
    /// 13-bit Packet Identifier.
    pub pid: Pid,
    /// 2-bit `transport_scrambling_control` (ISO/IEC 13818-1 Table 2-4; DVB
    /// assigns `01`/`10`/`11`, see [`ScramblingControl`]).
    pub scrambling: ScramblingControl,
    /// 2-bit `adaptation_field_control` (ISO/IEC 13818-1 Table 2-5): whether
    /// the adaptation field and/or the payload follow the header.
    ///
    /// The enum, not a pair of flags: the reserved `00` state is a named
    /// variant and swapping the two flags is no longer possible.
    #[cfg_attr(feature = "serde", serde(rename = "adaptation"))]
    pub adaptation_field_control: AdaptationFieldControl,
    /// 4-bit `continuity_counter` (wraps 0..=15 per PID).
    pub continuity_counter: ContinuityCounter,
}

/// Borrowed view into one 188-byte TS packet.
///
/// Serde: Serialize-only (re-parse from wire bytes to reconstruct). `raw` is
/// excluded from the serialized form because it is redundant once the header
/// has been parsed.
#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct TsPacket<'a> {
    /// Parsed header fields.
    pub header: TsHeader,
    /// Slice into the packet's payload, or `None` when there is no payload
    /// (`adaptation_field_control` has its payload bit clear) or the
    /// adaptation field consumed the whole packet body.
    pub payload: Option<&'a [u8]>,
    /// The adaptation-field bytes (after the length byte). Internal capture
    /// feeding [`adaptation_field`](Self::adaptation_field); not public.
    #[cfg_attr(feature = "serde", serde(skip))]
    adaptation: Option<&'a [u8]>,
    /// The raw 188 bytes of the packet — kept for cheap forwarding.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub raw: &'a [u8; TS_PACKET_SIZE],
}

impl TsHeader {
    /// Parse a 4-byte TS transport header.
    pub fn parse(raw4: &[u8]) -> Result<Self> {
        need_in(raw4, TsHeader::serialized_len(), "TsHeader")?;
        let b1 = raw4[TEI_PUSI_PID_HI_OFFSET];
        let b2 = raw4[PID_LO_OFFSET];
        let b3 = raw4[SCRAMBLING_AFC_CC_OFFSET];

        let tei = (b1 & TEI_MASK) != 0;
        let pusi = (b1 & PUSI_MASK) != 0;
        let pid =
            Pid::from_wire_masked((u16::from(b1 & PID_MASK_HI) << HIGH_BYTE_SHIFT) | u16::from(b2));
        let has_adaptation = (b3 & ADAPTATION_FLAG) != 0;
        let has_payload = (b3 & PAYLOAD_FLAG) != 0;

        Ok(Self {
            tei,
            pusi,
            pid,
            scrambling: ScramblingControl::from_bits(b3 >> SCRAMBLING_SHIFT),
            adaptation_field_control: AdaptationFieldControl::from_flags(
                has_adaptation,
                has_payload,
            ),
            continuity_counter: ContinuityCounter::from_wire_masked(b3),
        })
    }

    /// Number of bytes written by [`serialize_into`](Self::serialize_into).
    pub const fn serialized_len() -> usize {
        4
    }

    /// The 4 header bytes, infallibly encoded.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; 4] {
        let mut b = [0u8; 4];
        b[0] = TS_SYNC_BYTE;
        if self.tei {
            b[1] |= TEI_MASK;
        }
        if self.pusi {
            b[1] |= PUSI_MASK;
        }
        let pid = self.pid.value();
        b[TEI_PUSI_PID_HI_OFFSET] |= ((pid >> HIGH_BYTE_SHIFT) as u8) & PID_MASK_HI;
        b[PID_LO_OFFSET] = pid.to_be_bytes()[1];
        b[SCRAMBLING_AFC_CC_OFFSET] = (self.scrambling.to_bits() << SCRAMBLING_SHIFT)
            | ((self.adaptation_field_control.to_bits() & ADAPTATION_CONTROL_MASK)
                << ADAPTATION_SHIFT)
            | self.continuity_counter.value();
        b
    }

    /// Serialize this header into the first 4 bytes of `buf`.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, TsHeader::serialized_len())?;
        buf[..TsHeader::serialized_len()].copy_from_slice(&self.to_bytes());
        Ok(TsHeader::serialized_len())
    }

    /// Whether an adaptation field follows the header
    /// (`adaptation_field_control` bit 1, ISO/IEC 13818-1 Table 2-5).
    pub fn has_adaptation(&self) -> bool {
        self.adaptation_field_control.to_flags().0
    }

    /// Whether a payload follows the header/adaptation field
    /// (`adaptation_field_control` bit 0, ISO/IEC 13818-1 Table 2-5).
    pub fn has_payload(&self) -> bool {
        self.adaptation_field_control.to_flags().1
    }
}

impl<'a> broadcast_core::Parse<'a> for TsHeader {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        TsHeader::parse(bytes)
    }
}

impl broadcast_core::Serialize for TsHeader {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        TsHeader::serialized_len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        TsHeader::serialize_into(self, buf)
    }
}

/// Byte range of the adaptation field's **body** (flags byte through the end
/// of the declared field) within a raw TS packet — ISO/IEC 13818-1 §2.4.3.4.
///
/// Returns `None` when `has_adaptation` is false, when the packet is too short
/// to carry the length byte, when `adaptation_field_length` is zero, or when
/// the declared field would run past the end of `pkt`. This is the single
/// adaptation-field locator: `TsPacket::parse`, `extract_ts_payload`,
/// `OwnedTsPacket::adaptation_field` and the clock-reference lookup all derive
/// the field's position from it.
pub(crate) fn adaptation_field_body_range(
    pkt: &[u8],
    has_adaptation: bool,
) -> Option<core::ops::Range<usize>> {
    if !has_adaptation || pkt.len() <= AF_LEN_BYTE {
        return None;
    }
    let af_len = pkt[AF_LEN_BYTE] as usize;
    if af_len == 0 {
        return None;
    }
    let start = AF_FLAGS_BYTE;
    let end = start + af_len;
    if end > pkt.len() {
        return None;
    }
    Some(start..end)
}

/// Bytes to skip from byte 4 (right after the 4-byte header) to reach the
/// payload: `0` when there is no adaptation field, else
/// `1 + adaptation_field_length` (the length byte itself, plus its declared
/// body) — ISO/IEC 13818-1 §2.4.3.4. Derived from
/// [`adaptation_field_body_range`], the one adaptation-field locator.
fn adaptation_field_skip(pkt: &[u8], has_adaptation: bool) -> usize {
    if !has_adaptation || pkt.len() <= AF_LEN_BYTE {
        return 0;
    }
    1 + pkt[AF_LEN_BYTE] as usize
}

/// Outcome of locating a clock-reference (PCR or OPCR) field within a raw TS
/// packet — ISO/IEC 13818-1 §2.4.3.4. [`clock_reference_slot`] is the one
/// locator `set_pcr`/`set_opcr` (`owned.rs`) and the duplicate-detection PCR
/// exemption (`ts_dup.rs`) both use.
pub(crate) enum ClockReferenceSlot {
    /// The field's 6-byte byte range within the packet.
    Field(core::ops::Range<usize>),
    /// No adaptation field, or a zero-length one.
    NoAdaptationField,
    /// The adaptation field is shorter than the flags byte plus the field.
    TooShort {
        /// Bytes the field needs (`flags byte + fields before it + 6`).
        need: usize,
        /// `adaptation_field_length` the packet declares.
        have: usize,
    },
    /// The adaptation field's flags byte does not set this field's flag.
    FlagClear,
    /// The declared field runs past the end of `pkt` (a truncated capture).
    Truncated {
        /// Bytes the field needs to reach its end.
        need: usize,
        /// Bytes actually available.
        have: usize,
    },
}

/// Locate the `PCR` (`flag == AF_PCR_FLAG`) or `OPCR` (`flag == AF_OPCR_FLAG`)
/// field within `pkt`, accounting for the flags byte and the field order
/// (PCR precedes OPCR, each 6 bytes) — ISO/IEC 13818-1 §2.4.3.4/§2.4.3.5.
pub(crate) fn clock_reference_slot(pkt: &[u8], flag: u8) -> ClockReferenceSlot {
    if pkt.len() <= AF_LEN_BYTE || pkt[SCRAMBLING_AFC_CC_OFFSET] & ADAPTATION_FLAG == 0 {
        return ClockReferenceSlot::NoAdaptationField;
    }
    let af_len = pkt[AF_LEN_BYTE] as usize;
    if af_len == 0 {
        return ClockReferenceSlot::NoAdaptationField;
    }
    // Flags byte (1) + every clock-reference field preceding `flag` + the
    // field itself. Only PCR and OPCR exist, PCR first.
    let preceding = if flag == AF_OPCR_FLAG {
        PCR_FIELD_LEN
    } else {
        0
    };
    let need = 1 + preceding + PCR_FIELD_LEN;
    if af_len < need {
        return ClockReferenceSlot::TooShort { need, have: af_len };
    }
    if pkt.len() <= AF_FLAGS_BYTE || pkt[AF_FLAGS_BYTE] & flag == 0 {
        return ClockReferenceSlot::FlagClear;
    }
    let start = CLOCK_REFERENCE_START + preceding;
    let end = start + PCR_FIELD_LEN;
    if end > pkt.len() {
        return ClockReferenceSlot::Truncated {
            need: end,
            have: pkt.len(),
        };
    }
    ClockReferenceSlot::Field(start..end)
}

/// Byte range of the payload within a 188-byte TS packet, or `None` when the
/// packet carries none (`adaptation_field_control` without the payload bit,
/// or an adaptation field that fills the packet). Lets a caller that must
/// write into its own buffer find the payload without a second walk of the
/// adaptation field.
#[must_use]
pub fn payload_range(raw: &[u8; TS_PACKET_SIZE]) -> Option<core::ops::Range<usize>> {
    let header = TsHeader::parse(&raw[..TsHeader::serialized_len()]).ok()?;
    if !header.has_payload() {
        return None;
    }
    let start = TsHeader::serialized_len() + adaptation_field_skip(raw, header.has_adaptation());
    (start < TS_PACKET_SIZE).then_some(start..TS_PACKET_SIZE)
}

impl<'a> TsPacket<'a> {
    /// Parse a single 188-byte TS packet from a buffer.
    ///
    /// Returns `Err(Error::InvalidSync)` if the first byte is not `0x47`,
    /// `Err(Error::BufferTooShort)` if fewer than 188 bytes, or `Ok` with
    /// the parsed packet otherwise.
    pub fn parse(buf: &'a [u8]) -> Result<Self> {
        need_in(buf, TS_PACKET_SIZE, "TsPacket")?;
        if buf[0] != TS_SYNC_BYTE {
            return Err(Error::InvalidSync(broadcast_core::error::InvalidSync {
                what: "TS sync byte",
                expected: u32::from(TS_SYNC_BYTE),
                found: u32::from(buf[0]),
            }));
        }

        let raw: &[u8; TS_PACKET_SIZE] = buf[..TS_PACKET_SIZE].try_into().map_err(|_| {
            Error::BufferTooShort(broadcast_core::error::BufferTooShort {
                need: TS_PACKET_SIZE,
                have: buf.len(),
                what: "TsPacket::parse (array conversion)",
            })
        })?;

        let header = TsHeader::parse(&raw[..TsHeader::serialized_len()])?;

        let mut payload = None;

        // Capture the adaptation field if present, then skip it (the section
        // path does not need it; decode lazily via `adaptation_field`).
        //
        // W6 (#1074): `adaptation_field_length` is only valid up to 183 (the
        // 183 bytes remaining after the 4-byte header + this length byte,
        // ISO/IEC 13818-1 §2.4.3.4). An oversized value used to be silently
        // `.min()`-truncated to a shorter slice here, while
        // `OwnedTsPacket::adaptation_field` rejected the same bytes as `None`
        // — two views of one wire format disagreeing on a malformed AF.
        // Reject (this crate's existing policy in `owned.rs`) rather than
        // truncate: leave `adaptation` as `None` for an over-long field, same
        // as `OwnedTsPacket`.
        let adaptation = adaptation_field_body_range(raw, header.has_adaptation()).map(|r| &raw[r]);
        if let Some(range) = payload_range(raw) {
            payload = Some(&raw[range]);
        }

        Ok(TsPacket {
            header,
            payload,
            adaptation,
            raw,
        })
    }

    /// Decode the adaptation field, if present.
    ///
    /// Returns `None` when the packet carries no adaptation field, and
    /// `Some(Err(..))` when a present field is truncated. Layout per
    /// ISO/IEC 13818-1:2007 §2.4.3.4 (`private/specs-verified/mpeg/mpeg-ts/tables/h222_0/transport_packet.md`).
    pub fn adaptation_field(&self) -> Option<crate::Result<AdaptationField<'a>>> {
        self.adaptation.map(AdaptationField::parse)
    }
}

// Adaptation-field flag bits, byte 0 (ISO/IEC 13818-1:2007 §2.4.3.4).
/// `discontinuity_indicator` bit of the adaptation-field flags byte (§2.4.3.5).
pub const AF_DISCONTINUITY: u8 = 0x80;
pub(crate) const AF_RANDOM_ACCESS: u8 = 0x40;
pub(crate) const AF_ES_PRIORITY: u8 = 0x20;
/// PCR present flag (bit 4 of adaptation field flags byte — §2.4.3.4).
pub const AF_PCR_FLAG: u8 = 0x10;
pub(crate) const AF_OPCR_FLAG: u8 = 0x08;
pub(crate) const AF_SPLICING_FLAG: u8 = 0x04;
pub(crate) const AF_TRANSPORT_PRIVATE_DATA_FLAG: u8 = 0x02;
pub(crate) const AF_EXTENSION_FLAG: u8 = 0x01;
/// PCR field byte 4 bits 6-1: six reserved bits, all set to `1`
/// (ISO/IEC 13818-1 §2.4.3.5).
pub(crate) const PCR_RESERVED_BITS: u8 = 0x7E;
/// Number of reserved bits beside the PCR/OPCR base bits (six).
const PCR_RESERVED_BITS_COUNT: u32 = 6;
/// The 6 reserved bits sit at bits 6-1 of PCR byte 4.
pub(crate) const PCR_RESERVED_SHIFT: u32 = 1;
/// Byte offset of the reserved bits inside the 6-byte PCR/OPCR field.
pub(crate) const PCR_RESERVED_BYTE_OFFSET: usize = 4;
/// 6-bit value of those reserved bits per the spec convention (all `1`).
const PCR_RESERVED_VALUE: u8 = 0x3F;
/// Encoded PCR / OPCR field width: 33-bit base + 6 reserved + 9-bit extension.
pub(crate) const PCR_FIELD_LEN: usize = 6;
/// Mask of one packed byte of the PCR/OPCR field.
const PCR_FIELD_BYTE_MASK: u64 = 0xFF;
/// Bit shifts of the packed 33-bit PCR/OPCR base within the 6-byte field
/// (ISO/IEC 13818-1 §2.4.3.5).
const PCR_BASE_SHIFT_HI: u32 = 25;
const PCR_BASE_SHIFT_HI_MID: u32 = 17;
const PCR_BASE_SHIFT_LO_MID: u32 = 9;
const PCR_BASE_SHIFT_LO: u32 = 1;
/// Bit shift of the base's least-significant bit inside the reserved-bits byte.
const PCR_BASE_LSB_SHIFT: u32 = 7;
/// Mask of the base's least-significant bit.
const PCR_BASE_LSB_MASK: u64 = 0x01;
/// Bit shift of the extension's most-significant bit inside the reserved-bits
/// byte.
const PCR_EXTENSION_HI_SHIFT: u32 = 8;
/// Mask of the extension's most-significant bit.
const PCR_EXTENSION_HI_MASK: u8 = 0x01;

/// Byte offset of `adaptation_field_length` within a raw TS packet —
/// ISO/IEC 13818-1 §2.4.3.4.
pub(crate) const AF_LEN_BYTE: usize = 4;
/// Byte offset of the adaptation-field flags byte, immediately after
/// `adaptation_field_length` — ISO/IEC 13818-1 §2.4.3.4 Table 2-6.
pub(crate) const AF_FLAGS_BYTE: usize = 5;
/// Byte offset of the first clock-reference (PCR/OPCR) byte, immediately
/// after the flags byte — ISO/IEC 13818-1 §2.4.3.4.
pub(crate) const CLOCK_REFERENCE_START: usize = AF_FLAGS_BYTE + 1;

/// Program Clock Reference (ISO/IEC 13818-1:2007 §2.4.3.5): a 33-bit base on a
/// 90 kHz clock plus a 9-bit extension on a 27 MHz clock.
///
/// Constructing is strict: [`from_parts`](Self::from_parts) / [`from_27mhz`](Self::from_27mhz)
/// reject parts that do not name a position on the 27 MHz clock, and
/// [`clock`](Self::clock) hands back the validated
/// [`broadcast_common::clock33::Clock27`] shared with the ESCR and the
/// program-stream SCR. Parsing is lossless: the wire extension is 9 bits, so a
/// real capture can carry `300..=511`, which this type keeps exactly as written
/// and re-serializes byte-identically; [`to_clock27`](Self::to_clock27) is the
/// checked view that reports such a value as
/// [`Error::ClockOutOfRange`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Pcr(broadcast_common::clock33::Clock27);

impl Pcr {
    /// Construct from the two wire parts, checking both widths.
    ///
    /// # Errors
    /// [`Error::ClockOutOfRange`] when `base >= 2^33` or `extension >= 300`.
    pub fn from_parts(base: u64, extension: u16) -> Result<Self> {
        Ok(Self(broadcast_common::clock33::Clock27::from_parts(
            base, extension,
        )?))
    }

    /// Construct from an absolute 27 MHz clock value, clamping nothing.
    ///
    /// # Errors
    /// [`Error::ClockOutOfRange`] when `ticks >= 2^33 * 300`.
    pub fn from_27mhz(ticks: u64) -> Result<Self> {
        Ok(Self(broadcast_common::clock33::Clock27::from_27mhz(ticks)?))
    }

    /// The validated 27 MHz value.
    ///
    /// # Errors
    /// [`Error::ClockOutOfRange`] for a parsed PCR whose extension is at or
    /// above 300 (off the 27 MHz clock).
    pub fn to_clock27(self) -> Result<broadcast_common::clock33::Clock27> {
        Ok(self.0.to_clock27()?)
    }

    /// The underlying value, kept exactly as the wire carried it (see the
    /// type's docs on the lossless parse).
    #[must_use]
    pub const fn clock(self) -> broadcast_common::clock33::Clock27 {
        self.0
    }

    /// 33-bit base (90 kHz units).
    #[must_use]
    pub const fn base(self) -> u64 {
        self.0.base.ticks()
    }

    /// 9-bit extension as carried: `0..=299` on the 27 MHz clock, `300..=511`
    /// for a parsed value off it (see [`to_clock27`](Self::to_clock27)).
    #[must_use]
    pub const fn extension(self) -> u16 {
        self.0.ext
    }

    /// Full PCR value on the 27 MHz clock: `base * 300 + extension`.
    ///
    /// ISO/IEC 13818-1:2007 §2.4.3.5: PCR = `PCR_base * 300 + PCR_ext`. For a
    /// parsed value whose extension is at or above 300 this is not a time on
    /// the clock; check [`to_clock27`](Self::to_clock27) first.
    #[must_use]
    pub fn as_27mhz(self) -> u64 {
        self.0.ticks()
    }

    /// Encode as the exact 6-byte PCR/OPCR field used in the adaptation field
    /// (ISO/IEC 13818-1:2007 §2.4.3.5).
    ///
    /// Wire layout (big-endian, 48 bits):
    /// `[base[32:25]][base[24:17]][base[16:9]][base[8:1]][base[0] | 6×reserved(1) | ext[8]][ext[7:0]]`
    ///
    /// The 6 reserved bits are set to `1` as per the spec's "reserved" convention.
    /// Exact inverse of the private `parse` function, including an off-clock
    /// extension a parsed value kept.
    #[must_use]
    pub fn to_field_bytes(self) -> [u8; PCR_FIELD_LEN] {
        let b = self.0.base.ticks();
        let e = u64::from(self.0.ext);
        [
            ((b >> PCR_BASE_SHIFT_HI) & PCR_FIELD_BYTE_MASK) as u8,
            ((b >> PCR_BASE_SHIFT_HI_MID) & PCR_FIELD_BYTE_MASK) as u8,
            ((b >> PCR_BASE_SHIFT_LO_MID) & PCR_FIELD_BYTE_MASK) as u8,
            ((b >> PCR_BASE_SHIFT_LO) & PCR_FIELD_BYTE_MASK) as u8,
            // byte 4: base[0] in bit 7, bits 6-1 = reserved (set to 1), ext[8] in bit 0.
            (((b & PCR_BASE_LSB_MASK) as u8) << PCR_BASE_LSB_SHIFT)
                | PCR_RESERVED_BITS
                | ((e >> PCR_EXTENSION_HI_SHIFT) as u8 & PCR_EXTENSION_HI_MASK),
            (e & PCR_FIELD_BYTE_MASK) as u8,
        ]
    }

    /// The 6-byte PCR/OPCR field, keeping the 6 `reserved` bits a captured
    /// packet already carries in `reserved`.
    ///
    /// # Errors
    ///
    /// [`Error::FieldOverflow`] when `reserved` is wider than the 6-bit field.
    pub fn to_field_bytes_with_reserved(self, reserved: u8) -> Result<[u8; PCR_FIELD_LEN]> {
        let mut field = self.to_field_bytes();
        set_pcr_reserved(&mut field, reserved)?;
        Ok(field)
    }

    /// Decode six PCR/OPCR field bytes (`buf[from..from + 6]`).
    ///
    /// Lossless for every field the wire can carry: the 9-bit extension is kept
    /// as read (`0..=511`) so the packet round-trips byte-identically, and a
    /// value off the 27 MHz clock is reported by
    /// [`to_clock27`](Self::to_clock27), not here.
    pub(crate) fn parse(buf: &[u8], from: usize) -> Result<Self> {
        let end = from + PCR_FIELD_LEN;
        let b: &[u8; PCR_FIELD_LEN] =
            buf.get(from..end)
                .and_then(|s| s.try_into().ok())
                .ok_or(Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort {
                        need: end,
                        have: buf.len(),
                        what: "adaptation_field PCR",
                    },
                ))?;
        let [b0, b1, b2, b3, b4, b5] = *b;
        let base = (u64::from(b0) << PCR_BASE_SHIFT_HI)
            | (u64::from(b1) << PCR_BASE_SHIFT_HI_MID)
            | (u64::from(b2) << PCR_BASE_SHIFT_LO_MID)
            | (u64::from(b3) << PCR_BASE_SHIFT_LO)
            | (u64::from(b4) >> PCR_BASE_LSB_SHIFT);
        let extension =
            (u16::from(b4 & PCR_EXTENSION_HI_MASK) << PCR_EXTENSION_HI_SHIFT) | u16::from(b5);
        Ok(Self(broadcast_common::clock33::Clock27::from_wire_parts(
            base, extension,
        )))
    }
}

// ── Adaptation-field extension sub-structures (ISO/IEC 13818-1 §2.4.3.5) ──────

/// `legal_time_window` field within the adaptation-field extension
/// (ISO/IEC 13818-1:2007 §2.4.3.5, `ltw_flag == 1`).
///
/// Wire layout: `ltw_valid_flag(1) | ltw_offset(15)` = 2 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Ltw {
    /// LTW offset valid flag.
    pub ltw_valid_flag: bool,
    pub ltw_offset: LtwOffset,
}

/// A 15-bit `ltw_offset` (ISO/IEC 13818-1 §2.4.3.5), the lower bound of the
/// legal time window.
///
/// Construction checks the wire width, so a value that does not fit cannot
/// reach the serializer and become a different valid offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct LtwOffset(u16);

/// Number of bits in the `ltw_offset` wire field (ISO/IEC 13818-1 Table 2-6).
const LTW_OFFSET_BITS: u32 = 15;

impl LtwOffset {
    /// The largest offset the 15-bit wire field carries.
    pub const MAX: Self = Self((1 << LTW_OFFSET_BITS) - 1);

    /// A zero offset.
    pub const ZERO: Self = Self(0);

    /// Wrap a value, or [`Error::FieldOverflow`] if it does not fit 15 bits.
    pub fn new(value: u16) -> Result<Self> {
        let fitted =
            broadcast_core::len::fit_bits(u64::from(value), LTW_OFFSET_BITS, "ltw_offset")?;
        Ok(Self(fitted as u16))
    }

    /// Parse the `ltw_offset` field as written on the wire.
    ///
    /// The masked value is at most 15 bits, so the narrowing conversion is
    /// lossless.
    #[must_use]
    pub(crate) fn from_wire_masked(high: u8, low: u8) -> Self {
        Self((u16::from(high & LTW_OFFSET_HI_MASK) << HIGH_BYTE_SHIFT) | u16::from(low))
    }

    /// The offset value.
    #[must_use]
    pub fn get(self) -> u16 {
        self.0
    }
}

impl From<LtwOffset> for u16 {
    fn from(value: LtwOffset) -> Self {
        value.0
    }
}

impl core::fmt::Display for LtwOffset {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// `seamless_splice` field within the adaptation-field extension
/// (ISO/IEC 13818-1:2007 §2.4.3.5, `seamless_splice_flag == 1`).
///
/// Wire layout: 5 bytes — `splice_type(4) | DTS_next_AU[32:30](3) | marker(1) |
/// DTS_next_AU[29:15](15) | marker(1) | DTS_next_AU[14:0](15) | marker(1)`.
/// The DTS field uses the same marker-bit encoding as PTS/DTS in PES headers.
///
/// `#[non_exhaustive]`: build with [`SeamlessSplice::new`].
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SeamlessSplice {
    /// 4-bit `splice_type`.
    pub splice_type: u8,
    /// 33-bit `DTS_next_AU` (90 kHz decoding time of the next splice unit).
    pub dts_next_au: u64,
    /// The three `marker_bit`s of `DTS_next_AU` (Table 2-6), packed as
    /// `0b<byte0><byte2><byte4>`; the spec fixes them to `1` (`0b111`), but a
    /// real stream (TSDuck `test-147.ts`) carries `0`, so they are kept for a
    /// byte-exact round trip.
    pub marker_bits: u8,
}

/// Bits in the `splice_type` nibble (`DTS_next_AU` field, Table 2-6).
const SPLICE_TYPE_BITS: u32 = 4;
/// Bits in `DTS_next_AU` (a 33-bit decoding time, as in a PES PTS/DTS field).
const DTS_NEXT_AU_BITS: u32 = 33;
/// Bits in the three `marker_bit`s of `DTS_next_AU`.
const SPLICE_MARKER_BITS: u32 = 3;

impl SeamlessSplice {
    /// A seamless-splice field with spec-conformant marker bits (all `1`).
    #[must_use]
    pub const fn new(splice_type: u8, dts_next_au: u64) -> Self {
        Self {
            splice_type,
            dts_next_au,
            marker_bits: SPLICE_MARKERS_VALUE,
        }
    }

    /// The number of bits the `DTS_next_AU` wire field carries.
    pub const DTS_NEXT_AU_BITS: u32 = DTS_NEXT_AU_BITS;

    /// Parse the 5-byte `DTS_next_AU` field as written on the wire.
    #[must_use]
    pub(crate) fn from_marked_field(field: &[u8; DTS_NEXT_AU_FIELD_LEN]) -> Self {
        let m = broadcast_common::clock33::unpack_marked(field);
        Self {
            splice_type: m.prefix,
            dts_next_au: m.timestamp,
            marker_bits: m.markers,
        }
    }

    /// The 5 `DTS_next_AU` field bytes, or [`Error::FieldOverflow`] when a
    /// field does not fit its wire width.
    pub fn to_marked_field(&self) -> Result<[u8; DTS_NEXT_AU_FIELD_LEN]> {
        broadcast_core::len::fit_bits(
            u64::from(self.splice_type),
            SPLICE_TYPE_BITS,
            "seamless_splice.splice_type",
        )?;
        broadcast_core::len::fit_bits(
            self.dts_next_au,
            DTS_NEXT_AU_BITS,
            "seamless_splice.DTS_next_AU",
        )?;
        broadcast_core::len::fit_bits(
            u64::from(self.marker_bits),
            SPLICE_MARKER_BITS,
            "seamless_splice.marker_bit",
        )?;
        Ok(broadcast_common::clock33::pack_marked_with(
            self.dts_next_au,
            self.splice_type,
            self.marker_bits,
        ))
    }
}

// W15 (#1074): named flag/mask bits for the adaptation-field extension's
// flags byte and its LTW/piecewise-rate sub-fields (ISO/IEC 13818-1 §2.4.3.5).
/// All three `DTS_next_AU` `marker_bit`s set (`0b111`).
const SPLICE_MARKERS_VALUE: u8 = 0x07;
const AFE_LTW_FLAG: u8 = 0x80;
const AFE_PIECEWISE_RATE_FLAG: u8 = 0x40;
const AFE_SEAMLESS_SPLICE_FLAG: u8 = 0x20;
/// `ltw_valid_flag` (1 bit) + `ltw_offset` high 7 bits share byte 0 of the LTW field.
const LTW_OFFSET_HI_MASK: u8 = 0x7F;
/// 2 reserved bits (set to `1` on serialize) + `piecewise_rate` high 6 bits.
const PIECEWISE_RATE_HI_MASK: u8 = 0x3F;
/// `af_descriptor_not_present_flag` (Table 2-6; a reserved bit pre-2012).
const AFE_AF_DESCRIPTOR_NOT_PRESENT_FLAG: u8 = 0x10;
/// The 4 `reserved` bits of the extension flags byte.
const AFE_RESERVED_FLAGS_MASK: u8 = 0x0F;
/// Spec-convention value of those reserved bits (all `1`).
const AFE_RESERVED_FLAGS_VALUE: u8 = 0x0F;
/// The 2 `reserved` bits sit in the top of the first `piecewise_rate` byte.
const PIECEWISE_RATE_RESERVED_SHIFT: u32 = 6;
/// Spec-convention value of the 2 `reserved` bits (`'11'`).
const PIECEWISE_RATE_RESERVED_VALUE: u8 = 0x03;
/// Number of bits in the `piecewise_rate` wire field (ISO/IEC 13818-1 Table 2-6).
const PIECEWISE_RATE_BITS: u32 = 22;
/// Wire width of the `ltw_offset` field in the adaptation-field extension
/// (ISO/IEC 13818-1 Table 2-6).
const LTW_FIELD_LEN: usize = 2;
/// Wire width of the `piecewise_rate` field in the adaptation-field extension.
const PIECEWISE_RATE_FIELD_LEN: usize = 3;
/// Byte offsets of the `piecewise_rate` field's high, middle and low bytes.
const PIECEWISE_RATE_HI_OFFSET: usize = 0;
const PIECEWISE_RATE_MID_OFFSET: usize = PIECEWISE_RATE_HI_OFFSET + 1;
const PIECEWISE_RATE_LO_OFFSET: usize = PIECEWISE_RATE_MID_OFFSET + 1;
/// Bit shift of the `piecewise_rate` high byte within its 3-byte field.
const PIECEWISE_RATE_HI_SHIFT: u32 = 16;
/// Width in bytes of the `seamless_splice` `DTS_next_AU` field (ISO/IEC
/// 13818-1 §2.4.3.5, Table 2-6).
pub const DTS_NEXT_AU_FIELD_LEN: usize = 5;
/// Length of the `adaptation_field_extension_length` byte plus the extension
/// flags byte.
const AFE_PREFIX_LEN: usize = 2;

/// Adaptation-field extension (ISO/IEC 13818-1 Table 2-6 / §2.4.3.5,
/// `adaptation_field_extension_flag == 1`).
///
/// Wire layout after `adaptation_field_extension_length`: `ltw_flag(1) |
/// piecewise_rate_flag(1) | seamless_splice_flag(1) |
/// af_descriptor_not_present_flag(1) | reserved(4)`, then the gated `ltw`,
/// `piecewise_rate` (`reserved(2) | rate(22)`) and `seamless_splice` fields,
/// then the remainder of the extension: `af_descriptor()` loop when
/// `af_descriptor_not_present_flag == 0`, otherwise `reserved` bytes.
///
/// Every bit the wire carries is kept in a typed field so parse -> serialize
/// is byte-exact; the only bits not preserved are the spec-mandated `1`
/// `marker_bit`s inside `DTS_next_AU`. The reserved nibble plus
/// `af_descriptor_not_present_flag` were one 5-bit `reserved` field in the
/// 1995/2000 editions, so a legacy stream (all five bits `1`) reads as
/// `af_descriptor_not_present_flag == true`.
///
/// `#[non_exhaustive]`: build with [`AdaptationFieldExtension::new`] and set
/// fields, so further additions are not a breaking change again.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct AdaptationFieldExtension<'a> {
    /// LTW (legal time window), if `ltw_flag` is set.
    pub ltw: Option<Ltw>,
    /// 22-bit piecewise rate, if `piecewise_rate_flag` is set.
    pub piecewise_rate: Option<PiecewiseRate>,
    /// The 2 `reserved` bits preceding `piecewise_rate` (spec convention
    /// `0b11`); only written when `piecewise_rate` is `Some`.
    pub piecewise_rate_reserved: u8,
    /// Seamless splice info, if `seamless_splice_flag` is set.
    pub seamless_splice: Option<SeamlessSplice>,
    /// `af_descriptor_not_present_flag`: `true` means the bytes in
    /// [`trailing`](Self::trailing) are `reserved`, `false` means they are an
    /// `af_descriptor()` loop (ISO/IEC 13818-1 Table 2-6).
    pub af_descriptor_not_present_flag: bool,
    /// The 4 `reserved` bits of the flags byte (spec convention `0b1111`).
    pub reserved_flags: u8,
    /// Bytes after the optional fields up to the end of
    /// `adaptation_field_extension_length`: an opaque `af_descriptor()` loop
    /// (flag `false`) or `reserved` bytes (flag `true`) per Table 2-6.
    pub trailing: &'a [u8],
}

impl Default for AdaptationFieldExtension<'_> {
    fn default() -> Self {
        Self::new()
    }
}

/// A 22-bit `piecewise_rate` (ISO/IEC 13818-1 §2.4.3.5), the bit rate of the
/// stream between two characters with a legal time window.
///
/// Construction checks the wire width, so a value that does not fit cannot
/// reach the serializer and become a different valid rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct PiecewiseRate(u32);

impl PiecewiseRate {
    /// The largest rate the 22-bit wire field carries.
    pub const MAX: Self = Self((1 << PIECEWISE_RATE_BITS) - 1);

    /// Wrap a value, or [`Error::FieldOverflow`] if it does not fit 22 bits.
    pub fn new(value: u32) -> Result<Self> {
        let fitted =
            broadcast_core::len::fit_bits(u64::from(value), PIECEWISE_RATE_BITS, "piecewise_rate")?;
        Ok(Self(fitted as u32))
    }

    /// Parse the `piecewise_rate` field as written on the wire.
    ///
    /// The masked value is at most 22 bits, so the narrowing conversion is
    /// lossless.
    #[must_use]
    pub(crate) fn from_wire_masked(high: u8, mid: u8, low: u8) -> Self {
        Self(
            (u32::from(high & PIECEWISE_RATE_HI_MASK) << PIECEWISE_RATE_HI_SHIFT)
                | (u32::from(mid) << HIGH_BYTE_SHIFT)
                | u32::from(low),
        )
    }

    /// The rate value.
    #[must_use]
    pub fn get(self) -> u32 {
        self.0
    }
}

impl From<PiecewiseRate> for u32 {
    fn from(value: PiecewiseRate) -> Self {
        value.0
    }
}

impl core::fmt::Display for PiecewiseRate {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl<'a> AdaptationFieldExtension<'a> {
    /// An extension with no optional fields, spec-convention reserved bits
    /// (all `1`), `af_descriptor_not_present_flag` set and no trailing bytes.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            ltw: None,
            piecewise_rate: None,
            piecewise_rate_reserved: PIECEWISE_RATE_RESERVED_VALUE,
            seamless_splice: None,
            af_descriptor_not_present_flag: true,
            reserved_flags: AFE_RESERVED_FLAGS_VALUE,
            trailing: &[],
        }
    }

    /// Parse the adaptation-field extension starting at `data[0]`
    /// (the `adaptation_field_extension_length` byte).
    fn parse(data: &'a [u8]) -> Result<Self> {
        need_in(data, 1, "adaptation_field_extension_length")?;
        let ext_len = data[0] as usize;
        // At least 1 byte (the flags byte) must be present inside the extension.
        if data.len() < 1 + ext_len || ext_len < 1 {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: 2.max(1 + ext_len),
                    have: data.len(),
                    what: "adaptation_field_extension body",
                },
            ));
        }
        let ext = &data[1..1 + ext_len]; // extension bytes, starts with flags byte
        let flags = ext[0];
        let mut cursor = 1usize;

        let ltw = if flags & AFE_LTW_FLAG != 0 {
            need_in(ext, cursor + LTW_FIELD_LEN, "ltw_offset")?;
            let w0 = ext[cursor];
            let w1 = ext[cursor + 1];
            cursor += LTW_FIELD_LEN;
            Some(Ltw {
                ltw_valid_flag: (w0 & AFE_LTW_FLAG) != 0,
                ltw_offset: LtwOffset::from_wire_masked(w0, w1),
            })
        } else {
            None
        };

        let mut piecewise_rate_reserved = PIECEWISE_RATE_RESERVED_VALUE;
        let piecewise_rate = if flags & AFE_PIECEWISE_RATE_FLAG != 0 {
            need_in(ext, cursor + PIECEWISE_RATE_FIELD_LEN, "piecewise_rate")?;
            piecewise_rate_reserved = ext[cursor] >> PIECEWISE_RATE_RESERVED_SHIFT;
            let r = PiecewiseRate::from_wire_masked(
                ext[cursor + PIECEWISE_RATE_HI_OFFSET],
                ext[cursor + PIECEWISE_RATE_MID_OFFSET],
                ext[cursor + PIECEWISE_RATE_LO_OFFSET],
            );
            cursor += PIECEWISE_RATE_FIELD_LEN;
            Some(r)
        } else {
            None
        };

        // seamless_splice: 5 bytes with splice_type(4) + DTS_next_AU in PTS-field encoding
        let seamless_splice = if flags & AFE_SEAMLESS_SPLICE_FLAG != 0 {
            need_in(
                ext,
                cursor + DTS_NEXT_AU_FIELD_LEN,
                "seamless_splice DTS_next_AU",
            )?;
            let mut field = [0_u8; DTS_NEXT_AU_FIELD_LEN];
            field.copy_from_slice(&ext[cursor..cursor + DTS_NEXT_AU_FIELD_LEN]);
            // DTS_next_AU uses the same 5-byte marker-bit encoding as PTS/DTS,
            // with `splice_type` in the prefix nibble.
            let splice = SeamlessSplice::from_marked_field(&field);
            cursor += DTS_NEXT_AU_FIELD_LEN;
            Some(splice)
        } else {
            None
        };

        Ok(AdaptationFieldExtension {
            ltw,
            piecewise_rate,
            piecewise_rate_reserved,
            seamless_splice,
            af_descriptor_not_present_flag: flags & AFE_AF_DESCRIPTOR_NOT_PRESENT_FLAG != 0,
            reserved_flags: flags & AFE_RESERVED_FLAGS_MASK,
            trailing: &ext[cursor..],
        })
    }

    /// Number of bytes written by [`serialize_into`](Self::serialize_into),
    /// **including** the leading `adaptation_field_extension_length` byte.
    #[must_use]
    pub fn serialized_len(&self) -> usize {
        let body = 1 // flags byte
            + self.ltw.map_or(0, |_| LTW_FIELD_LEN)
            + self.piecewise_rate.map_or(0, |_| PIECEWISE_RATE_FIELD_LEN)
            + self.seamless_splice.map_or(0, |_| DTS_NEXT_AU_FIELD_LEN)
            + self.trailing.len();
        1 + body // + length byte itself
    }

    /// Serialize into `buf` (includes the `adaptation_field_extension_length` byte).
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need)?;
        buf[0] = broadcast_core::len::fit_u8(need - 1, "adaptation_field_extension_length")?;

        let mut flags = broadcast_core::len::fit_mask(
            self.reserved_flags,
            AFE_RESERVED_FLAGS_MASK,
            "adaptation_field_extension.reserved",
        )?;
        if self.ltw.is_some() {
            flags |= AFE_LTW_FLAG;
        }
        if self.piecewise_rate.is_some() {
            flags |= AFE_PIECEWISE_RATE_FLAG;
        }
        if self.seamless_splice.is_some() {
            flags |= AFE_SEAMLESS_SPLICE_FLAG;
        }
        if self.af_descriptor_not_present_flag {
            flags |= AFE_AF_DESCRIPTOR_NOT_PRESENT_FLAG;
        }
        buf[1] = flags;
        let mut cursor = AFE_PREFIX_LEN;

        if let Some(ltw) = self.ltw {
            let ltw_valid = if ltw.ltw_valid_flag { AFE_LTW_FLAG } else { 0 };
            let offset = broadcast_core::len::fit_bits(
                u64::from(ltw.ltw_offset.get()),
                LTW_OFFSET_BITS,
                "ltw_offset",
            )?;
            buf[cursor] = ltw_valid | ((offset >> HIGH_BYTE_SHIFT) as u8 & LTW_OFFSET_HI_MASK);
            buf[cursor + 1] = offset as u8;
            cursor += LTW_FIELD_LEN;
        }
        if let Some(rate) = self.piecewise_rate {
            let rate = broadcast_core::len::fit_bits(
                u64::from(rate.get()),
                PIECEWISE_RATE_BITS,
                "piecewise_rate",
            )?;
            // reserved(2) | 22-bit rate (ISO/IEC 13818-1 Table 2-6).
            buf[cursor] = (broadcast_core::len::fit_mask(
                self.piecewise_rate_reserved,
                PIECEWISE_RATE_RESERVED_VALUE,
                "piecewise_rate.reserved",
            )? << PIECEWISE_RATE_RESERVED_SHIFT)
                | ((rate >> PIECEWISE_RATE_HI_SHIFT) as u8 & PIECEWISE_RATE_HI_MASK);
            buf[cursor + 1] = (rate >> HIGH_BYTE_SHIFT) as u8;
            buf[cursor + PIECEWISE_RATE_LO_OFFSET] = rate as u8;
            cursor += PIECEWISE_RATE_FIELD_LEN;
        }
        if let Some(ss) = self.seamless_splice {
            // byte 0: splice_type(4) | DTS[32:30](3) | marker(1) ... (5 bytes)
            buf[cursor..cursor + DTS_NEXT_AU_FIELD_LEN].copy_from_slice(&ss.to_marked_field()?);
            cursor += DTS_NEXT_AU_FIELD_LEN;
        }
        buf[cursor..cursor + self.trailing.len()].copy_from_slice(self.trailing);
        cursor += self.trailing.len();
        Ok(cursor)
    }
}

/// Decoded adaptation field — full §2.4.3.4 layout including transport-private
/// data and the adaptation-field extension sub-structure.
///
/// The `transport_private_data` slice borrows from the original packet buffer
/// (it is genuinely opaque caller-defined bytes per the spec — `&[u8]` is the
/// correct public type). All other fields are fully typed.
///
/// ISO/IEC 13818-1:2007 §2.4.3.4.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct AdaptationField<'a> {
    /// A timing/continuity discontinuity starts at this packet.
    pub discontinuity_indicator: bool,
    /// This packet is a random-access point.
    pub random_access_indicator: bool,
    /// Elementary-stream priority hint.
    pub elementary_stream_priority_indicator: bool,
    /// Program Clock Reference, present iff the PCR flag is set.
    pub pcr: Option<Pcr>,
    /// Original PCR, present iff the OPCR flag is set.
    pub opcr: Option<Pcr>,
    /// Splice countdown (packets until the splice point), iff the flag is set.
    pub splice_countdown: Option<i8>,
    /// Opaque transport-private data (caller-defined; `&[u8]` is spec-correct here).
    ///
    /// Present iff `transport_private_data_flag` is set in the flags byte
    /// (ISO/IEC 13818-1:2007 §2.4.3.4).
    pub transport_private_data: Option<&'a [u8]>,
    /// Typed adaptation-field extension sub-structure, if the flag is set.
    pub extension: Option<AdaptationFieldExtension<'a>>,
    /// The 6 `reserved` bits between `program_clock_reference_base` and
    /// `program_clock_reference_extension` of the PCR (Table 2-6; spec
    /// convention `0b111111`). Real streams (e.g. TSDuck's `test-002.ts`)
    /// carry `0`, so the value is kept for a byte-exact round trip. Only
    /// meaningful when `pcr` is `Some`.
    pub pcr_reserved: u8,
    /// The 6 `reserved` bits of the OPCR (same layout as `pcr_reserved`).
    pub opcr_reserved: u8,
    /// The stuffing bytes that pad the adaptation-field body out to its
    /// declared `adaptation_field_length` (ISO/IEC 13818-1 Table 2-6 —
    /// "stuffing_byte: fixed 8-bit value `0xFF`").
    ///
    /// Real encoders pad the adaptation field so the packet payload begins at a
    /// fixed offset; these bytes are part of the wire image. They are kept
    /// verbatim (not just counted) so a non-`0xFF` filler from a
    /// non-conforming encoder also round-trips byte-for-byte. Use `&[]` when
    /// constructing an adaptation field with no stuffing.
    pub stuffing: &'a [u8],
}

impl Default for AdaptationField<'_> {
    fn default() -> Self {
        Self::new()
    }
}

/// Overwrite the 6 reserved bits of an encoded PCR/OPCR field.
pub(crate) fn set_pcr_reserved(field: &mut [u8], reserved: u8) -> Result<()> {
    let reserved = broadcast_core::len::fit_bits(
        u64::from(reserved),
        PCR_RESERVED_BITS_COUNT,
        "pcr_reserved",
    )?;
    field[PCR_RESERVED_BYTE_OFFSET] = (field[PCR_RESERVED_BYTE_OFFSET] & !PCR_RESERVED_BITS)
        | (((reserved as u8) << PCR_RESERVED_SHIFT) & PCR_RESERVED_BITS);
    Ok(())
}

impl<'a> AdaptationField<'a> {
    /// An adaptation field with every flag clear, no optional fields, no
    /// stuffing and spec-convention reserved bits (all `1`). Set fields on the
    /// result (the struct is `#[non_exhaustive]`).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            discontinuity_indicator: false,
            random_access_indicator: false,
            elementary_stream_priority_indicator: false,
            pcr: None,
            opcr: None,
            splice_countdown: None,
            transport_private_data: None,
            extension: None,
            pcr_reserved: PCR_RESERVED_VALUE,
            opcr_reserved: PCR_RESERVED_VALUE,
            stuffing: &[],
        }
    }

    /// Parse the adaptation-field bytes (those following the length byte).
    ///
    /// `af` must be exactly the adaptation-field body bytes: the slice starts
    /// at the **flags byte** (byte 0 of `af`), i.e. the bytes AFTER the
    /// `adaptation_field_length` byte itself. This matches how
    /// `TsPacket::parse` captures and hands them off.
    pub(crate) fn parse(af: &'a [u8]) -> Result<Self> {
        let flags = *af.first().ok_or(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort {
                need: 1,
                have: 0,
                what: "adaptation_field flags",
            },
        ))?;
        let mut cursor = 1usize;

        let mut pcr_reserved = PCR_RESERVED_VALUE;
        let mut opcr_reserved = PCR_RESERVED_VALUE;
        let pcr = if flags & AF_PCR_FLAG != 0 {
            let p = Pcr::parse(af, cursor)?;
            pcr_reserved =
                (af[cursor + PCR_RESERVED_BYTE_OFFSET] & PCR_RESERVED_BITS) >> PCR_RESERVED_SHIFT;
            cursor += PCR_FIELD_LEN;
            Some(p)
        } else {
            None
        };
        let opcr = if flags & AF_OPCR_FLAG != 0 {
            let p = Pcr::parse(af, cursor)?;
            opcr_reserved =
                (af[cursor + PCR_RESERVED_BYTE_OFFSET] & PCR_RESERVED_BITS) >> PCR_RESERVED_SHIFT;
            cursor += PCR_FIELD_LEN;
            Some(p)
        } else {
            None
        };
        let splice_countdown = if flags & AF_SPLICING_FLAG != 0 {
            let b = *af.get(cursor).ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: cursor + 1,
                    have: af.len(),
                    what: "adaptation_field splice_countdown",
                },
            ))?;
            cursor += 1;
            Some(b as i8)
        } else {
            None
        };

        // transport_private_data (ISO/IEC 13818-1 §2.4.3.4):
        // transport_private_data_length(8) + transport_private_data_byte * N
        let transport_private_data = if flags & AF_TRANSPORT_PRIVATE_DATA_FLAG != 0 {
            let tpd_len = *af.get(cursor).ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: cursor + 1,
                    have: af.len(),
                    what: "transport_private_data_length",
                },
            ))? as usize;
            cursor += 1;
            let end = cursor + tpd_len;
            let slice = af.get(cursor..end).ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: end,
                    have: af.len(),
                    what: "transport_private_data",
                },
            ))?;
            cursor = end;
            Some(slice)
        } else {
            None
        };

        // adaptation_field_extension (ISO/IEC 13818-1 §2.4.3.5):
        let extension = if flags & AF_EXTENSION_FLAG != 0 {
            let ext_data = af.get(cursor..).ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: cursor + 1,
                    have: af.len(),
                    what: "adaptation_field_extension",
                },
            ))?;
            let ext = AdaptationFieldExtension::parse(ext_data)?;
            // advance cursor past the extension (ext_data[0] = length byte)
            if !ext_data.is_empty() {
                let _ext_len = ext_data[0] as usize;
                cursor += 1 + _ext_len;
            }
            Some(ext)
        } else {
            None
        };

        // Any bytes after the last present field, up to `adaptation_field_length`
        // (= `af.len()`), are `0xFF` stuffing (ISO/IEC 13818-1:2007 §2.4.3.4).
        // Record the count so serialization reproduces the body byte-for-byte.
        let stuffing = af.get(cursor..).unwrap_or(&[]);

        Ok(AdaptationField {
            discontinuity_indicator: flags & AF_DISCONTINUITY != 0,
            random_access_indicator: flags & AF_RANDOM_ACCESS != 0,
            elementary_stream_priority_indicator: flags & AF_ES_PRIORITY != 0,
            pcr,
            opcr,
            splice_countdown,
            transport_private_data,
            extension,
            pcr_reserved,
            opcr_reserved,
            stuffing,
        })
    }

    /// Number of bytes written by [`serialize_into`](Self::serialize_into).
    ///
    /// This is the body length **excluding** the leading `adaptation_field_length`
    /// byte — it is the value carried in that length byte itself
    /// (ISO/IEC 13818-1:2007 §2.4.3.4).
    #[must_use]
    pub fn serialized_len(&self) -> usize {
        let mut n = 1usize; // flags byte
        if self.pcr.is_some() {
            n += PCR_FIELD_LEN;
        }
        if self.opcr.is_some() {
            n += PCR_FIELD_LEN;
        }
        if self.splice_countdown.is_some() {
            n += 1;
        }
        if let Some(tpd) = self.transport_private_data {
            n += 1 + tpd.len(); // length byte + data
        }
        if let Some(ref ext) = self.extension {
            n += ext.serialized_len();
        }
        n += self.stuffing.len();
        n
    }

    /// Serialize the adaptation field into `buf`.
    ///
    /// Writes the **body** bytes — the flags byte plus optional fields in the
    /// order specified by ISO/IEC 13818-1:2007 §2.4.3.4. The
    /// `adaptation_field_length` byte itself is **not** written here; the caller
    /// must prepend it (it equals `serialized_len()`).
    ///
    /// Returns the number of bytes written on success, or
    /// [`Error::OutputBufferTooSmall`] if `buf` is shorter than
    /// `serialized_len()`.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need)?;

        // Byte 0: flags (ISO/IEC 13818-1:2007 §2.4.3.4).
        let mut flags = 0u8;
        if self.discontinuity_indicator {
            flags |= AF_DISCONTINUITY;
        }
        if self.random_access_indicator {
            flags |= AF_RANDOM_ACCESS;
        }
        if self.elementary_stream_priority_indicator {
            flags |= AF_ES_PRIORITY;
        }
        if self.pcr.is_some() {
            flags |= AF_PCR_FLAG;
        }
        if self.opcr.is_some() {
            flags |= AF_OPCR_FLAG;
        }
        if self.splice_countdown.is_some() {
            flags |= AF_SPLICING_FLAG;
        }
        if self.transport_private_data.is_some() {
            flags |= AF_TRANSPORT_PRIVATE_DATA_FLAG;
        }
        if self.extension.is_some() {
            flags |= AF_EXTENSION_FLAG;
        }
        buf[0] = flags;

        let mut cursor = 1usize;
        if let Some(pcr) = self.pcr {
            buf[cursor..cursor + PCR_FIELD_LEN].copy_from_slice(&pcr.to_field_bytes());
            set_pcr_reserved(&mut buf[cursor..cursor + PCR_FIELD_LEN], self.pcr_reserved)?;
            cursor += PCR_FIELD_LEN;
        }
        if let Some(opcr) = self.opcr {
            buf[cursor..cursor + PCR_FIELD_LEN].copy_from_slice(&opcr.to_field_bytes());
            set_pcr_reserved(&mut buf[cursor..cursor + PCR_FIELD_LEN], self.opcr_reserved)?;
            cursor += PCR_FIELD_LEN;
        }
        if let Some(sc) = self.splice_countdown {
            buf[cursor] = sc as u8;
            cursor += 1;
        }
        if let Some(tpd) = self.transport_private_data {
            buf[cursor] = broadcast_core::len::fit_u8(
                tpd.len(),
                "adaptation_field.transport_private_data_length",
            )?;
            cursor += 1;
            buf[cursor..cursor + tpd.len()].copy_from_slice(tpd);
            cursor += tpd.len();
        }
        if let Some(ref ext) = self.extension {
            let written = ext.serialize_into(&mut buf[cursor..])?;
            cursor += written;
        }

        // Trailing `0xFF` stuffing (ISO/IEC 13818-1:2007 §2.4.3.4), reproducing
        // the padding the encoder used to fill `adaptation_field_length`.
        buf[cursor..cursor + self.stuffing.len()].copy_from_slice(self.stuffing);
        cursor += self.stuffing.len();

        Ok(cursor)
    }
}

/// Reassembles PSI/SI sections from TS packets on a single PID.
///
/// Feed each TS packet's payload with `feed`. Complete sections are
/// appended to an internal queue; drain them with `pop_section`.
#[derive(Default)]
pub struct SectionReassembler {
    buf: bytes::BytesMut,
    ready: alloc::collections::VecDeque<bytes::Bytes>,
    last_continuity_counter: Option<ContinuityCounter>,
}

impl SectionReassembler {
    /// Feed a TS payload and whether its packet had PUSI set.
    ///
    /// Extracts complete SI sections into the internal queue. A single call
    /// can produce zero, one, or **several** sections — a payload may
    /// concatenate multiple complete sections after the `pointer_field`
    /// (EN 300 468 §5.1.4; common on EMM PIDs). Drain with a
    /// `while let Some(s) = r.pop_section()` loop, not a single `if let`.
    pub fn feed(&mut self, payload: &[u8], pusi: bool) {
        self.last_continuity_counter = None;
        self.feed_payload(payload, pusi);
    }

    /// Like [`feed`](Self::feed), additionally taking the packet's
    /// `continuity_counter` so a legally retransmitted continuation packet is
    /// discarded rather than appended twice.
    ///
    /// ISO/IEC 13818-1 §2.4.3.3 (`continuity_counter` semantics, see
    /// `private/specs/`) permits a packet to be repeated once with the same
    /// counter; such a duplicate of the previous packet on this PID is dropped
    /// when it is a continuation (non-PUSI) packet. Call this for payload-bearing
    /// packets only: the counter does not advance on packets without payload.
    /// `discontinuity` is the packet's adaptation-field
    /// `discontinuity_indicator` (ISO/IEC 13818-1 §2.4.3.5): when it is
    /// set an unchanged continuity counter is legal and the packet is not a
    /// duplicate.
    pub fn feed_with_continuity(
        &mut self,
        payload: &[u8],
        pusi: bool,
        continuity_counter: ContinuityCounter,
        discontinuity: bool,
    ) {
        let duplicate = !discontinuity && self.last_continuity_counter == Some(continuity_counter);
        self.last_continuity_counter = Some(continuity_counter);
        if duplicate && !pusi {
            return;
        }
        self.feed_payload(payload, pusi);
    }

    fn feed_payload(&mut self, payload: &[u8], pusi: bool) {
        if pusi {
            // A PUSI packet whose adaptation field consumed the whole body is
            // malformed but constructible — drop sync rather than panic.
            if payload.is_empty() {
                self.buf.clear();
                return;
            }
            let pointer = payload[0] as usize;

            // The `pointer_field` counts bytes that belong to a section still
            // in progress from a previous packet (ISO/IEC 13818-1 §2.4.4): the
            // `pointer` bytes immediately after it are that section's tail and
            // must complete it BEFORE new sections begin at `1 + pointer`.
            // Skipping them (or clearing `buf` first) drops any section that
            // spans into a PUSI packet — silent loss biased toward whichever
            // section happens to straddle a packet boundary.
            if !self.buf.is_empty() && pointer > 0 {
                let avail = payload.len() - 1;
                let tail_len = pointer.min(avail);
                if self.buf.len() + tail_len > MAX_SECTION_SIZE {
                    self.buf.clear();
                } else {
                    self.buf.extend_from_slice(&payload[1..1 + tail_len]);
                    self.drain_complete_sections();
                }
            }

            // New sections start at `1 + pointer`; anything still buffered is
            // an incomplete (corrupt / lost-packet) section — discard it.
            self.buf.clear();

            let start = 1 + pointer;
            if start >= payload.len() {
                // Pointer spans to (or past) the end — no new section here.
                return;
            }
            let new_data = &payload[start..];
            if new_data.len() > MAX_SECTION_SIZE {
                return;
            }
            self.buf.extend_from_slice(new_data);
        } else {
            if self.buf.is_empty() {
                return;
            }
            // Append only the bytes the in-progress section still needs. A new
            // section cannot start in a continuation (non-PUSI) packet
            // (ISO/IEC 13818-1 §2.4.4), so once the section's declared length
            // is satisfied the remaining payload bytes are 0xFF stuffing and
            // are ignored. Counting that stuffing toward `MAX_SECTION_SIZE`
            // previously dropped valid near-maximal sections (#148). Because
            // the 12-bit `section_length` caps a section at `MAX_SECTION_SIZE`,
            // `take` is inherently bounded and the buffer cannot grow without
            // limit.
            let take = if let Some(exp) = section_total_len(&self.buf) {
                exp.saturating_sub(self.buf.len()).min(payload.len())
            } else {
                // Header not yet complete (split across the packet boundary) —
                // take enough to read `section_length` on the next drain,
                // bounded by the maximum possible section size.
                payload.len().min(MAX_SECTION_SIZE - self.buf.len())
            };
            self.buf.extend_from_slice(&payload[..take]);
        }

        self.drain_complete_sections();
    }

    /// Queue every complete section the buffer currently holds.
    ///
    /// A single TS payload may concatenate multiple complete sections after
    /// the `pointer_field` (legal per ETSI EN 300 468 §5.1.4 and common on
    /// EMM PIDs, which pack several short messages into one payload). We must
    /// keep extracting until the buffer holds only a partial (multi-packet
    /// spanning) section, whose bytes stay buffered for the next packet to
    /// continue (the expected length is recomputed from the section header on
    /// each drain). A `0xFF` where a `table_id` is expected marks the rest of
    /// the payload as stuffing.
    fn drain_complete_sections(&mut self) {
        loop {
            if self.buf.len() < SECTION_HEADER_LEN {
                // Not enough for a section header yet; keep the partial bytes
                // and wait for the next packet to complete the header.
                break;
            }
            if self.buf[0] == STUFFING_BYTE {
                // Stuffing where a table_id is expected — payload tail is fill.
                self.buf.clear();
                break;
            }
            // `self.buf.len() >= SECTION_HEADER_LEN` was just checked above,
            // so `section_total_len` cannot return `None` here.
            let Some(exp) = section_total_len(&self.buf) else {
                break;
            };
            if self.buf.len() >= exp {
                let section = self.buf.split_to(exp).freeze();
                self.ready.push_back(section);
            } else {
                // Partial section spanning into later packets.
                break;
            }
        }
    }

    /// Pop one complete section. Returns `None` when the queue is empty.
    pub fn pop_section(&mut self) -> Option<bytes::Bytes> {
        self.ready.pop_front()
    }

    /// Number of bytes currently buffered (incomplete section).
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// True if no bytes are currently buffered.
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }
}

/// Iterate over all valid TS packets in a byte buffer.
///
/// Slices `buf` into 188-byte chunks (using [`slice::chunks_exact`]) and yields
/// each chunk for which [`TsPacket::parse`] succeeds. Chunks with a bad sync byte
/// (`!= 0x47`) or insufficient length are silently skipped — use
/// [`crate::resync::TsResync`] for byte-stream resynchronisation before calling
/// this when byte alignment is not guaranteed.
///
/// # Example
///
/// ```no_run
/// # use mpeg_ts::ts::iter_packets;
/// # let data: &[u8] = &[];
/// for pkt in iter_packets(data) {
///     println!("PID: 0x{:04X}", pkt.header.pid);
/// }
/// ```
pub fn iter_packets(buf: &[u8]) -> impl Iterator<Item = TsPacket<'_>> {
    buf.chunks_exact(TS_PACKET_SIZE)
        .filter_map(|chunk| TsPacket::parse(chunk).ok())
}

/// Extract the payload bytes from a raw 188-byte TS packet slice.
///
/// Returns `None` when:
/// - `pkt` is fewer than 4 bytes,
/// - `adaptation_field_control` is `00` (reserved) or `10` (adaptation only), or
/// - the adaptation field length would place the payload start past the packet end.
///
/// No sync-byte check is performed — the caller is responsible for ensuring the
/// slice is properly aligned. Spec: ITU-T H.222.0 (08/2023) §2.4.3.3 Table 2-5.
pub fn extract_ts_payload(pkt: &[u8]) -> Option<&[u8]> {
    if pkt.len() < TsHeader::serialized_len() {
        return None;
    }
    let header = TsHeader::parse(&pkt[..TsHeader::serialized_len()]).ok()?;
    if !header.has_payload() {
        return None;
    }
    let cursor = TsHeader::serialized_len() + adaptation_field_skip(pkt, header.has_adaptation());
    if cursor < pkt.len() {
        Some(&pkt[cursor..])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_range_follows_adaptation_field_control() {
        let mut raw = [0u8; TS_PACKET_SIZE];
        raw[0] = TS_SYNC_BYTE;
        raw[3] = 0x10;
        assert_eq!(payload_range(&raw), Some(4..TS_PACKET_SIZE));
        raw[3] = 0x20;
        assert_eq!(payload_range(&raw), None);
        raw[3] = 0x30;
        raw[4] = 7;
        assert_eq!(payload_range(&raw), Some(12..TS_PACKET_SIZE));
        raw[4] = 183;
        assert_eq!(payload_range(&raw), None);
        raw[4] = 0;
        assert_eq!(payload_range(&raw), Some(5..TS_PACKET_SIZE));
        raw[3] = 0x00;
        assert_eq!(payload_range(&raw), None);
    }

    #[test]
    fn payload_range_agrees_with_the_parsed_payload() {
        let mut raw = [0x55u8; TS_PACKET_SIZE];
        raw[0] = TS_SYNC_BYTE;
        for control in [0x10u8, 0x20, 0x30] {
            for af_len in [0u8, 1, 50, 182, 183, 184, 255] {
                raw[3] = control;
                raw[4] = af_len;
                let parsed = TsPacket::parse(&raw).expect("sync byte present");
                let expected = parsed
                    .payload
                    .map(|p| TS_PACKET_SIZE - p.len()..TS_PACKET_SIZE);
                assert_eq!(payload_range(&raw), expected, "{control:#x}/{af_len}");
            }
        }
    }

    fn cc(v: u8) -> ContinuityCounter {
        ContinuityCounter::try_new(v).expect("4-bit counter")
    }
    use alloc::string::ToString;
    use alloc::vec;
    use alloc::vec::Vec;

    /// Helper: construct a minimal 188-byte TS packet buffer with given header flags and payload.
    fn make_packet(b1: u8, b2: u8, b3: u8, payload_data: &[u8]) -> [u8; TS_PACKET_SIZE] {
        let mut pkt = [0u8; TS_PACKET_SIZE];
        pkt[0] = TS_SYNC_BYTE;
        pkt[1] = b1;
        pkt[2] = b2;
        pkt[3] = b3;
        let payload_start = 4;
        let end = (payload_start + payload_data.len()).min(TS_PACKET_SIZE);
        let len = (end - payload_start).min(payload_data.len());
        pkt[payload_start..payload_start + len].copy_from_slice(&payload_data[..len]);
        pkt
    }

    #[test]
    fn parse_rejects_non_0x47_sync_byte() {
        let mut pkt = [0u8; TS_PACKET_SIZE];
        pkt[0] = 0x46; // wrong sync byte
        let err = TsPacket::parse(&pkt).unwrap_err();
        match err {
            Error::InvalidSync(e) => assert_eq!(e.found, 0x46),
            other => panic!("expected InvalidSyncByte, got {other:?}"),
        }
    }

    #[test]
    fn ts_header_round_trip() {
        // struct → serialize → parse must reproduce the header (the project's
        // symmetric Parse/Serialize invariant) across flag/field combinations.
        let cases = [
            TsHeader {
                tei: false,
                pusi: true,
                pid: Pid::from_const(0x0000),
                scrambling: ScramblingControl::NotScrambled,
                adaptation_field_control: AdaptationFieldControl::PayloadOnly,
                continuity_counter: ContinuityCounter::ZERO,
            },
            TsHeader {
                tei: true,
                pusi: false,
                pid: Pid::from_const(0x1FFF),
                scrambling: ScramblingControl::OddKey,
                adaptation_field_control: AdaptationFieldControl::AdaptationAndPayload,
                continuity_counter: ContinuityCounter::try_new(0x0F).expect("4-bit counter"),
            },
            TsHeader {
                tei: false,
                pusi: false,
                pid: Pid::from_const(0x0100),
                scrambling: ScramblingControl::EvenKey,
                adaptation_field_control: AdaptationFieldControl::AdaptationOnly,
                continuity_counter: ContinuityCounter::try_new(7).expect("4-bit counter"),
            },
        ];
        for h in cases {
            let mut buf = [0u8; 4];
            assert_eq!(h.serialize_into(&mut buf).unwrap(), 4);
            assert_eq!(TsHeader::parse(&buf).unwrap(), h, "round-trip mismatch");
        }
    }

    #[test]
    fn parse_extracts_pid_and_continuity_counter() {
        // PID = 0x1234 → upper 5 bits = 0x12, lower 8 bits = 0x34
        // CC = 5 → 0x05
        // b1 bits: [tei:1][pusi:1][pid_hi:5]
        // pid_hi = 0x12 = 0b00100_10 → bits 5..=1 = 0x12
        // b1 = 0b00_010010 = 0x12 (no tei, no pusi)
        let pkt = make_packet(0x12, 0x34, 0x05, &[]);
        let pkt = TsPacket::parse(&pkt).unwrap();
        assert_eq!(pkt.header.pid, Pid::from_const(0x1234));
        assert_eq!(pkt.header.continuity_counter.value(), 5);
    }

    #[test]
    fn payload_unit_start_indicator_flag_extracted() {
        // b1 = 0x40 → pusi = true (bit 6 set, no tei, no pid bits)
        let pkt1 = make_packet(0x40, 0x00, 0x00, &[]);
        let pkt1 = TsPacket::parse(&pkt1).unwrap();
        assert!(pkt1.header.pusi);

        // b1 = 0x00 → pusi = false
        let pkt2 = make_packet(0x00, 0x00, 0x00, &[]);
        let pkt2 = TsPacket::parse(&pkt2).unwrap();
        assert!(!pkt2.header.pusi);
    }

    /// Build a PSI-carrying TS payload: `pointer_field` byte followed by
    /// (optionally) some tail of a previous section, followed by a fresh
    /// section. `pointer_field` is the number of bytes of the previous
    /// section that precede the new one (per ETSI EN 300 468 §5.1.4).
    fn build_pusi_payload(pointer_field: u8, previous_tail: &[u8], section: &[u8]) -> Vec<u8> {
        assert_eq!(pointer_field as usize, previous_tail.len());
        let mut v = Vec::with_capacity(1 + previous_tail.len() + section.len());
        v.push(pointer_field);
        v.extend_from_slice(previous_tail);
        v.extend_from_slice(section);
        v
    }

    // The reassembler tests below feed raw payload slices directly to
    // `feed()` rather than wrapping them in 188-byte TS packets. This avoids
    // the TS stuffing-byte tail (0xFF padding) bleeding into the reassembled
    // section and keeps the assertions exact.

    #[test]
    fn reassembler_accumulates_multi_packet_section() {
        // 200-byte section that spans two payload slices.
        let body = vec![0xAAu8; 197];
        let section = test_fixtures::psi::short_section(0x02, &body);
        assert_eq!(section.len(), 200);

        let first_chunk = 100;
        let payload1 = build_pusi_payload(0, &[], &section[..first_chunk]);
        let payload2 = section[first_chunk..].to_vec();

        let mut reasm = SectionReassembler::default();
        reasm.feed(&payload1, true);
        reasm.feed(&payload2, false);

        let out = reasm.pop_section().expect("section should be ready");
        assert_eq!(out.len(), 200);
        assert_eq!(out.as_ref(), &section[..]);
    }

    #[test]
    fn reassembler_yields_complete_section_once_length_satisfied() {
        // 1-byte-body section: table_id=0x42, section_length=1, total=4 bytes.
        let section = test_fixtures::psi::short_section(0x42, &[0xAA]);
        assert_eq!(section.len(), 4);
        let payload = build_pusi_payload(0, &[], &section);

        let mut reasm = SectionReassembler::default();
        reasm.feed(&payload, true);

        let out = reasm
            .pop_section()
            .expect("single-packet section should pop");
        assert_eq!(out.as_ref(), &section[..]);
    }

    /// A 12-bit `section_length` declaring the maximum may not make the
    /// reassembler hold or reserve more than the bytes actually fed: the
    /// buffer grows one fed payload at a time, capped by `MAX_SECTION_SIZE`.
    #[test]
    fn a_maximum_section_length_holds_only_the_bytes_supplied() {
        // table_id, section_syntax_indicator=1, section_length=0xFFF.
        let head = [0x00u8, 0xB0, 0xFF, 0x00, 0x00];
        let payload = build_pusi_payload(0, &[], &head);
        let mut reasm = SectionReassembler::default();
        reasm.feed(&payload, true);
        assert_eq!(reasm.buf.len(), head.len(), "only the bytes fed");
        assert!(reasm.pop_section().is_none(), "the section is incomplete");

        let continuation = [0xAAu8; 16];
        reasm.feed(&continuation, false);
        assert_eq!(reasm.buf.len(), head.len() + continuation.len());
        assert!(reasm.buf.len() <= MAX_SECTION_SIZE);
    }

    #[test]
    fn reassembler_extracts_all_concatenated_sections_in_one_payload() {
        // Issue #29: a single PUSI payload packing three complete short
        // sections after the pointer_field. All three must be queued — the
        // old `feed` stopped after the first and the rest were silently lost
        // (the CAS/EMM data-loss bug: SHARED EMMs landing as the 2nd+ section).
        let s1 = test_fixtures::psi::short_section(0x42, &[0x11, 0x22]); // 5 bytes
        let s2 = test_fixtures::psi::short_section(0x46, &[0x33]); // 4 bytes
        let s3 = test_fixtures::psi::short_section(0x4A, &[0x44, 0x55, 0x66]); // 6 bytes

        let mut concat = Vec::new();
        concat.extend_from_slice(&s1);
        concat.extend_from_slice(&s2);
        concat.extend_from_slice(&s3);
        let payload = build_pusi_payload(0, &[], &concat);

        let mut reasm = SectionReassembler::default();
        reasm.feed(&payload, true);

        // Consumers must drain with a loop, not a single `if let`.
        let got: Vec<_> = core::iter::from_fn(|| reasm.pop_section()).collect();
        assert_eq!(got.len(), 3, "all three concatenated sections must pop");
        assert_eq!(got[0].as_ref(), &s1[..]);
        assert_eq!(got[1].as_ref(), &s2[..]);
        assert_eq!(got[2].as_ref(), &s3[..]);
    }

    #[test]
    fn reassembler_stops_at_stuffing_after_concatenated_sections() {
        // Two sections then 0xFF stuffing fill — the stuffing must not be
        // mistaken for a section header (0xFF table_id) nor leak into a
        // section; both real sections still pop.
        let s1 = test_fixtures::psi::short_section(0x42, &[0xAA]); // 4 bytes
        let s2 = test_fixtures::psi::short_section(0x46, &[0xBB, 0xCC]); // 5 bytes
        let mut concat = Vec::new();
        concat.extend_from_slice(&s1);
        concat.extend_from_slice(&s2);
        concat.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]); // stuffing tail
        let payload = build_pusi_payload(0, &[], &concat);

        let mut reasm = SectionReassembler::default();
        reasm.feed(&payload, true);

        let got: Vec<_> = core::iter::from_fn(|| reasm.pop_section()).collect();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].as_ref(), &s1[..]);
        assert_eq!(got[1].as_ref(), &s2[..]);
        assert!(
            reasm.is_empty(),
            "stuffing tail must be discarded, not buffered"
        );
    }

    #[test]
    fn reassembler_concatenated_then_spanning_tail() {
        // One complete section followed by the head of a second that spans
        // into a continuation packet: first pops immediately, second pops
        // once the continuation arrives.
        let s1 = test_fixtures::psi::short_section(0x42, &[0x01, 0x02]); // 5 bytes
        let s2 = test_fixtures::psi::short_section(0x46, &[0x09u8; 60]); // 63 bytes
        let split = 30;

        let mut head = Vec::new();
        head.extend_from_slice(&s1);
        head.extend_from_slice(&s2[..split]);
        let payload1 = build_pusi_payload(0, &[], &head);
        let payload2 = s2[split..].to_vec();

        let mut reasm = SectionReassembler::default();
        reasm.feed(&payload1, true);
        let first = reasm.pop_section().expect("first section pops at once");
        assert_eq!(first.as_ref(), &s1[..]);
        assert!(reasm.pop_section().is_none(), "second is still partial");

        reasm.feed(&payload2, false);
        let second = reasm.pop_section().expect("second pops after continuation");
        assert_eq!(second.as_ref(), &s2[..]);
    }

    #[test]
    fn reassembler_completes_section_spanning_into_pusi_packet() {
        // Issue #29 (second case): a section starts late in packet A and spills
        // into packet B, but B is itself PUSI=1 because new sections begin in it.
        // B's pointer_field = the count of leading tail bytes belonging to the
        // section from A. Those bytes MUST complete A's section before new
        // sections start. 3.1.1 cleared buf + skipped them → the spanning
        // section was lost (the SHARED EMM the smartcard needed).
        let spanning = test_fixtures::psi::short_section(0x42, &[0x5Au8; 62]); // 65 bytes
        let head = 41;
        let tail = &spanning[head..]; // 24 bytes — lands in packet B
        assert_eq!(tail.len(), 24);

        // New section that begins in packet B after the spanning tail.
        let next = test_fixtures::psi::short_section(0x46, &[0x77, 0x88]); // 5 bytes

        // Packet A (PUSI): pointer 0, then the 41-byte head (incomplete).
        let payload_a = build_pusi_payload(0, &[], &spanning[..head]);
        // Packet B (PUSI): pointer = 24 (tail of A's section), then `next`.
        let payload_b = build_pusi_payload(24, tail, &next);

        let mut reasm = SectionReassembler::default();
        reasm.feed(&payload_a, true);
        assert!(reasm.pop_section().is_none(), "head alone is incomplete");

        reasm.feed(&payload_b, true);
        let got: Vec<_> = core::iter::from_fn(|| reasm.pop_section()).collect();
        assert_eq!(got.len(), 2, "spanning section + new section must both pop");
        assert_eq!(
            got[0].as_ref(),
            &spanning[..],
            "spanning section completed from B's pointer tail"
        );
        assert_eq!(got[1].as_ref(), &next[..]);
    }

    #[test]
    fn reassembler_pusi_pointer_spans_whole_payload() {
        // A section spans into a PUSI packet whose pointer covers the ENTIRE
        // remaining payload (no new section starts here) — the tail must be
        // appended and the section completed once the count is satisfied.
        let spanning = test_fixtures::psi::short_section(0x42, &[0x33u8; 40]); // 43 bytes
        let head = 20;
        let payload_a = build_pusi_payload(0, &[], &spanning[..head]);
        let tail = &spanning[head..]; // 23 bytes — exactly the rest of payload B

        let mut reasm = SectionReassembler::default();
        reasm.feed(&payload_a, true);
        // Packet B: pointer = 23 = all remaining bytes; no new section follows.
        reasm.feed(&build_pusi_payload_pointer_spanning_all(tail), true);

        let out = reasm.pop_section().expect("spanning section completes");
        assert_eq!(out.as_ref(), &spanning[..]);
        assert!(reasm.pop_section().is_none());
    }

    /// Build a PUSI payload whose `pointer_field` equals the whole tail (so the
    /// pointer spans to the end of the payload and no new section starts).
    fn build_pusi_payload_pointer_spanning_all(tail: &[u8]) -> Vec<u8> {
        let mut v = Vec::with_capacity(1 + tail.len());
        v.push(tail.len() as u8);
        v.extend_from_slice(tail);
        v
    }

    #[test]
    fn reassembler_discards_a_retransmitted_continuation_packet() {
        let mut section = vec![0x4Eu8, 0xB0, 0x00];
        section.resize(300, 0x5A);
        section[1] = 0xB0 | (((300 - 3) >> 8) as u8);
        section[2] = ((300 - 3) & 0xFF) as u8;
        let mut first = vec![0x00u8];
        first.extend_from_slice(&section[..183]);

        let mut reasm = SectionReassembler::default();
        reasm.feed_with_continuity(&first, true, cc(0), false);
        reasm.feed_with_continuity(&section[183..250], false, cc(1), false);
        reasm.feed_with_continuity(&section[183..250], false, cc(1), false);
        reasm.feed_with_continuity(&section[250..], false, cc(2), false);

        let out = reasm.pop_section().expect("section survives the duplicate");
        assert_eq!(out.as_ref(), &section[..]);
        assert!(reasm.pop_section().is_none());
    }

    #[test]
    fn a_packet_after_a_discontinuity_with_an_unchanged_counter_is_not_a_duplicate() {
        let mut section = vec![0x4Eu8, 0xB0, 0x00];
        section.resize(300, 0x5A);
        section[1] = 0xB0 | (((300 - 3) >> 8) as u8);
        section[2] = ((300 - 3) & 0xFF) as u8;
        let mut first = vec![0x00u8];
        first.extend_from_slice(&section[..183]);

        let mut reasm = SectionReassembler::default();
        reasm.feed_with_continuity(&first, true, cc(0), false);
        reasm.feed_with_continuity(&section[183..250], false, cc(0), true);
        reasm.feed_with_continuity(&section[250..], false, cc(1), false);

        let out = reasm
            .pop_section()
            .expect("section survives the discontinuity");
        assert_eq!(out.as_ref(), &section[..]);
        assert!(reasm.pop_section().is_none());
    }

    #[test]
    fn reassembler_completes_max_length_section_and_stays_usable() {
        // A section declaring the maximum `section_length` (0xFFF → 4098 bytes
        // total). The 12-bit length structurally caps the buffer at
        // MAX_SECTION_SIZE, so there is no unbounded growth — and (unlike the
        // pre-#148 guard, which discarded once buf+payload crossed the cap) a
        // valid max-length section completes at its declared length.
        let mut section = Vec::with_capacity(MAX_SECTION_SIZE);
        section.push(0x00); // table_id
        section.push(0xB0 | ((4095u16 >> 8) as u8 & 0x0F));
        section.push(0xFF); // section_length = 0xFFF
        section.resize(MAX_SECTION_SIZE, 0u8);
        assert_eq!(section.len(), MAX_SECTION_SIZE);

        let mut reasm = SectionReassembler::default();
        let mut first = vec![0x00u8]; // pointer_field 0
        first.extend_from_slice(&section[..183]);
        reasm.feed(&first, true);
        assert!(
            reasm.pop_section().is_none(),
            "incomplete until the declared length arrives"
        );

        for chunk in section[183..].chunks(184) {
            reasm.feed(chunk, false);
        }
        let out = reasm
            .pop_section()
            .expect("max-length section completes at its declared length");
        assert_eq!(out.len(), MAX_SECTION_SIZE);
        assert_eq!(out.as_ref(), &section[..]);
        assert!(reasm.is_empty());

        // Extra trailing continuation data after completion is ignored (the
        // buffer is empty, so a non-PUSI payload is dropped) — no panic, no
        // spurious section.
        reasm.feed(&[0u8; 184], false);
        assert!(reasm.pop_section().is_none());

        // State must be resettable — a fresh valid PUSI section works.
        let valid_section = test_fixtures::psi::short_section(0x00, &[0xAA]);
        let payload2 = build_pusi_payload(0, &[], &valid_section);
        reasm.feed(&payload2, true);
        let out = reasm
            .pop_section()
            .expect("fresh section should pop after reset");
        assert_eq!(out.as_ref(), &valid_section[..]);
    }

    #[test]
    fn reassembler_handles_pusi_with_nonzero_pointer_field() {
        // payload = pointer_field=3, 3 bytes of prior-section tail, then new section.
        let prior_tail = vec![0x11, 0x22, 0x33];
        let new_section = test_fixtures::psi::short_section(0x02, &[0xBB]);
        assert_eq!(new_section.len(), 4);
        let payload = build_pusi_payload(3, &prior_tail, &new_section);

        let mut reasm = SectionReassembler::default();
        reasm.feed(&payload, true);

        let out = reasm
            .pop_section()
            .expect("section after pointer_field skip should pop");
        assert_eq!(out.as_ref(), &new_section[..]);
    }

    #[test]
    fn reassembler_ignores_continuation_before_pusi() {
        // Feed a non-PUSI payload first (no prior PUSI seen).
        // SectionReassembler should discard it and stay empty.
        let pkt = make_packet(0x00, 0x00, PAYLOAD_FLAG, &[0xAA, 0xBB, 0xCC]);

        let mut reasm = SectionReassembler::default();
        reasm.feed(&pkt[4..], false); // no PUSI

        assert!(
            reasm.pop_section().is_none(),
            "no section should appear without prior PUSI"
        );
        assert!(
            reasm.pop_section().is_none(),
            "second pop should also be none"
        );
    }

    /// A PUSI packet with an empty payload (adaptation field ate the body)
    /// is malformed but must not panic — it drops sync.
    #[test]
    fn reassembler_empty_pusi_payload_does_not_panic() {
        let mut reasm = SectionReassembler::default();
        reasm.feed(&[], true);
        assert!(reasm.pop_section().is_none());
        // Recovers on the next clean PUSI.
        let payload = vec![0x00u8, 0x72, 0x70, 0x01, 0x00];
        reasm.feed(&payload, true);
        assert!(reasm.pop_section().is_some());
    }

    /// A maximal short-form private section (section_length 0xFFF, total
    /// 4098 bytes) reassembles — the ceiling is 12-bit length + 3-byte
    /// header, not 4096.
    #[test]
    fn reassembler_accepts_maximal_private_section() {
        let mut section = vec![0x80u8, 0x7F, 0xFF]; // user-private tid, SSI=0, len 0xFFF
        section.resize(3 + 0xFFF, 0xAB);

        let mut reasm = SectionReassembler::default();
        // First TS payload: pointer_field 0 then the section start.
        let mut first = vec![0x00];
        first.extend_from_slice(&section[..183]);
        reasm.feed(&first, true);
        for chunk in section[183..].chunks(184) {
            reasm.feed(chunk, false);
        }
        let out = reasm.pop_section().expect("4098-byte section should pop");
        assert_eq!(out.len(), 4098);
        assert_eq!(out.as_ref(), &section[..]);
    }

    /// Issue #148: a near-maximal section whose final continuation packet
    /// carries the section tail followed by `0xFF` **stuffing** must still
    /// complete. The old overflow guard counted the trailing stuffing toward
    /// `MAX_SECTION_SIZE` and dropped the section.
    #[test]
    fn reassembler_completes_large_section_with_trailing_stuffing() {
        let body = vec![0x5Au8; 4096 - 3];
        let section = test_fixtures::psi::short_section(0x50, &body); // 4096 bytes total
        assert_eq!(section.len(), 4096);

        let mut reasm = SectionReassembler::default();
        // First payload (PUSI): pointer_field 0 + first 183 section bytes.
        let mut first = vec![0x00u8];
        first.extend_from_slice(&section[..183]);
        reasm.feed(&first, true);

        // Continuation payloads of a full 184 bytes each; the final one is
        // padded with 0xFF stuffing to a complete 184-byte payload, exactly as
        // a real TS packet would carry it.
        let mut pos = 183usize;
        while pos < section.len() {
            let take = (section.len() - pos).min(184);
            let mut payload = section[pos..pos + take].to_vec();
            if take < 184 {
                payload.resize(184, 0xFF); // stuffing
            }
            reasm.feed(&payload, false);
            pos += take;
        }

        let out = reasm
            .pop_section()
            .expect("4096-byte section must complete despite trailing stuffing (#148)");
        assert_eq!(out.len(), 4096);
        assert_eq!(out.as_ref(), &section[..]);
        assert!(reasm.is_empty(), "stuffing tail must be discarded");
    }

    // ── adaptation field / PCR (ISO/IEC 13818-1 §2.4.3.4–2.4.3.5) ──

    #[test]
    fn pcr_as_27mhz_known_value() {
        assert_eq!(
            Pcr::from_parts(10_000, 0).expect("in range").as_27mhz(),
            3_000_000
        );
        // base*300 + extension: 1*300 + 100 = 400.
        assert_eq!(Pcr::from_parts(1, 100).expect("in range").as_27mhz(), 400);
    }

    #[test]
    fn pcr_decode_from_bytes() {
        // 6-byte PCR encoding base=10000, extension=0 (reserved bits set).
        let af = [0x10u8, 0x00, 0x00, 0x13, 0x88, 0x7E, 0x00];
        let pcr = Pcr::parse(&af, 1).expect("6 bytes present");
        assert_eq!(pcr, Pcr::from_parts(10_000, 0).expect("in range"));
        assert_eq!((pcr.base(), pcr.extension()), (10_000, 0));
        assert_eq!(pcr.as_27mhz(), 3_000_000);
    }

    #[test]
    fn adaptation_field_flags_and_pcr() {
        let mut raw = [0xAAu8; TS_PACKET_SIZE];
        raw[0] = TS_SYNC_BYTE;
        raw[1] = 0x01; // pid 0x0100
        raw[2] = 0x00;
        raw[3] = ADAPTATION_FLAG | PAYLOAD_FLAG;
        raw[4] = 7; // adaptation_field_length: 1 flags + 6 PCR
        raw[5] = AF_DISCONTINUITY | AF_PCR_FLAG;
        raw[6..12].copy_from_slice(&[0x00, 0x00, 0x13, 0x88, 0x7E, 0x00]);
        // raw[12..] stays 0xAA = payload.

        let pkt = TsPacket::parse(&raw).expect("valid packet");
        let af = pkt
            .adaptation_field()
            .expect("has adaptation field")
            .expect("adaptation field parses");
        assert!(af.discontinuity_indicator);
        assert!(!af.random_access_indicator);
        assert_eq!(af.pcr, Some(Pcr::from_parts(10_000, 0).expect("in range")));
        assert_eq!(af.pcr.unwrap().as_27mhz(), 3_000_000);
        assert!(af.opcr.is_none());
        assert!(af.splice_countdown.is_none());
        // Payload begins right after the adaptation field (cursor 4+1+7=12).
        let payload = pkt.payload.expect("payload present");
        assert_eq!(payload.len(), TS_PACKET_SIZE - 12);
        assert_eq!(payload[0], 0xAA);
    }

    /// The one clock-reference locator agrees with the packet layout for both
    /// PCR and OPCR, and never reports a field the adaptation field does not
    /// actually reach. Pre-dedupe `ts_dup.rs` handled only PCR and `owned.rs`
    /// walked flags with its own bit-walk; a shared locator must give both
    /// callers the same answer for an OPCR that follows a PCR.
    #[test]
    fn clock_reference_slot_locates_pcr_then_opcr_and_rejects_unreached_fields() {
        let mut raw = [0xAAu8; TS_PACKET_SIZE];
        raw[0] = TS_SYNC_BYTE;
        raw[3] = ADAPTATION_FLAG | PAYLOAD_FLAG;
        raw[4] = (1 + 2 * PCR_FIELD_LEN) as u8; // flags + PCR + OPCR
        raw[5] = AF_PCR_FLAG | AF_OPCR_FLAG;

        // PCR occupies the first 6 bytes after the flags byte, OPCR the next.
        assert!(matches!(
            clock_reference_slot(&raw, AF_PCR_FLAG),
            ClockReferenceSlot::Field(r) if r == (CLOCK_REFERENCE_START..CLOCK_REFERENCE_START + PCR_FIELD_LEN)
        ));
        assert!(matches!(
            clock_reference_slot(&raw, AF_OPCR_FLAG),
            ClockReferenceSlot::Field(r) if r == (CLOCK_REFERENCE_START + PCR_FIELD_LEN..CLOCK_REFERENCE_START + 2 * PCR_FIELD_LEN)
        ));

        // A field-only adaptation field (af_len == 1 + 6) reaches PCR but not
        // OPCR: the OPCR flag claims a field the declared length cannot hold.
        raw[4] = (1 + PCR_FIELD_LEN) as u8;
        assert!(matches!(
            clock_reference_slot(&raw, AF_OPCR_FLAG),
            ClockReferenceSlot::TooShort { need, have }
                if need == 1 + 2 * PCR_FIELD_LEN && have == 1 + PCR_FIELD_LEN
        ));

        // No adaptation field at all.
        let payload_only = {
            let mut p = raw;
            p[3] = PAYLOAD_FLAG;
            p
        };
        assert!(matches!(
            clock_reference_slot(&payload_only, AF_PCR_FLAG),
            ClockReferenceSlot::NoAdaptationField
        ));

        // Flag clear on a packet with enough adaptation field to hold it.
        raw[4] = (1 + PCR_FIELD_LEN) as u8;
        raw[5] = AF_OPCR_FLAG;
        assert!(matches!(
            clock_reference_slot(&raw, AF_PCR_FLAG),
            ClockReferenceSlot::FlagClear
        ));

        // A slice truncated before the declared field ends reports the field
        // as unreachable, not a `Field` that runs past the buffer (the old
        // `ts_dup` copy checked `end > pkt.len()`; the locator must too).
        raw[5] = AF_PCR_FLAG;
        let truncated = &raw[..8];
        assert!(matches!(
            clock_reference_slot(truncated, AF_PCR_FLAG),
            ClockReferenceSlot::Truncated { need, have } if need == 12 && have == 8
        ));
    }

    #[test]
    fn oversized_adaptation_field_length_is_rejected_not_truncated() {
        // W6 (#1074): `adaptation_field_length` (raw[4]) can only be 0..=183
        // (5 + af_len <= 188). 200 doesn't fit; pre-fix, `TsPacket::parse`
        // `.min()`-truncated the slice to whatever bytes remained instead of
        // rejecting it, disagreeing with `OwnedTsPacket::adaptation_field`
        // (which already returned `None` for the same bytes).
        let mut raw = [0xAAu8; TS_PACKET_SIZE];
        raw[0] = TS_SYNC_BYTE;
        raw[1] = 0x01;
        raw[2] = 0x00;
        raw[3] = ADAPTATION_FLAG; // no payload flag: has_payload = false
        raw[4] = 200; // adaptation_field_length: does not fit in 188 bytes

        let pkt = TsPacket::parse(&raw).expect("header + af_len byte still parse");
        assert!(
            pkt.adaptation_field().is_none(),
            "an over-long adaptation field must be rejected, not truncated"
        );
        assert!(pkt.payload.is_none());

        // Cross-check against the owned view, which already rejected this.
        let owned = crate::owned::OwnedTsPacket::parse(raw).unwrap();
        assert!(owned.adaptation_field().is_none());
    }

    #[test]
    fn no_adaptation_returns_none() {
        let mut raw = [0x00u8; TS_PACKET_SIZE];
        raw[0] = TS_SYNC_BYTE;
        raw[1] = 0x01;
        raw[3] = PAYLOAD_FLAG; // payload only
        let pkt = TsPacket::parse(&raw).expect("valid");
        assert!(pkt.adaptation_field().is_none());
        assert!(pkt.adaptation.is_none());
    }

    #[test]
    fn adaptation_field_splice_countdown_negative() {
        let mut raw = [0xAAu8; TS_PACKET_SIZE];
        raw[0] = TS_SYNC_BYTE;
        raw[1] = 0x01;
        raw[2] = 0x00;
        raw[3] = ADAPTATION_FLAG | PAYLOAD_FLAG;
        raw[4] = 2; // 1 flags + 1 splice_countdown
        raw[5] = AF_SPLICING_FLAG;
        raw[6] = 0xFB; // -5 as i8
        let pkt = TsPacket::parse(&raw).expect("valid");
        let af = pkt.adaptation_field().unwrap().unwrap();
        assert_eq!(af.splice_countdown, Some(-5));
        assert!(af.pcr.is_none());
    }

    // ── ScramblingControl / AdaptationFieldControl enums ──

    #[test]
    fn scrambling_control_all_values() {
        assert_eq!(
            ScramblingControl::from_bits(0b00),
            ScramblingControl::NotScrambled
        );
        assert_eq!(
            ScramblingControl::from_bits(0b01),
            ScramblingControl::Reserved
        );
        assert_eq!(
            ScramblingControl::from_bits(0b10),
            ScramblingControl::EvenKey
        );
        assert_eq!(
            ScramblingControl::from_bits(0b11),
            ScramblingControl::OddKey
        );
        // name() labels
        assert_eq!(ScramblingControl::NotScrambled.name(), "not_scrambled");
        assert_eq!(ScramblingControl::Reserved.name(), "reserved");
        assert_eq!(ScramblingControl::EvenKey.name(), "even_key");
        assert_eq!(ScramblingControl::OddKey.name(), "odd_key");
        // Display delegates to name()
        assert_eq!(ScramblingControl::NotScrambled.to_string(), "not_scrambled");
        assert_eq!(ScramblingControl::OddKey.to_string(), "odd_key");
        // Masking: only low 2 bits matter
        assert_eq!(
            ScramblingControl::from_bits(0xFF),
            ScramblingControl::OddKey
        );
    }

    #[test]
    fn adaptation_field_control_all_values() {
        assert_eq!(
            AdaptationFieldControl::from_flags(false, false),
            AdaptationFieldControl::Reserved
        );
        assert_eq!(
            AdaptationFieldControl::from_flags(false, true),
            AdaptationFieldControl::PayloadOnly
        );
        assert_eq!(
            AdaptationFieldControl::from_flags(true, false),
            AdaptationFieldControl::AdaptationOnly
        );
        assert_eq!(
            AdaptationFieldControl::from_flags(true, true),
            AdaptationFieldControl::AdaptationAndPayload
        );
        // name()
        assert_eq!(AdaptationFieldControl::Reserved.name(), "reserved");
        assert_eq!(AdaptationFieldControl::PayloadOnly.name(), "payload_only");
        assert_eq!(
            AdaptationFieldControl::AdaptationOnly.name(),
            "adaptation_only"
        );
        assert_eq!(
            AdaptationFieldControl::AdaptationAndPayload.name(),
            "adaptation_and_payload"
        );
        // Display
        assert_eq!(
            AdaptationFieldControl::PayloadOnly.to_string(),
            "payload_only"
        );
    }

    #[test]
    fn ts_header_field_types_carry_the_decoded_values() {
        let hdr = TsHeader {
            tei: false,
            pusi: false,
            pid: Pid::from_const(0x0100),
            scrambling: ScramblingControl::EvenKey,
            adaptation_field_control: AdaptationFieldControl::PayloadOnly,
            continuity_counter: ContinuityCounter::ZERO,
        };
        assert_eq!(hdr.scrambling, ScramblingControl::EvenKey);
        assert_eq!(
            hdr.adaptation_field_control,
            AdaptationFieldControl::PayloadOnly
        );
        assert!(hdr.has_payload());
        assert!(!hdr.has_adaptation());

        let hdr_both = TsHeader {
            adaptation_field_control: AdaptationFieldControl::AdaptationAndPayload,
            ..hdr
        };
        assert_eq!(
            hdr_both.adaptation_field_control,
            AdaptationFieldControl::AdaptationAndPayload
        );
        assert!(hdr_both.has_adaptation() && hdr_both.has_payload());
    }

    #[test]
    fn reserved_adaptation_field_control_is_preserved_through_parse_and_serialize() {
        // `00` is already a named variant; a header carrying it round-trips
        // instead of collapsing into a pair of false flags.
        let bytes = [TS_SYNC_BYTE, 0x00, 0x00, 0x05];
        let hdr = TsHeader::parse(&bytes).expect("parse");
        assert_eq!(
            hdr.adaptation_field_control,
            AdaptationFieldControl::Reserved
        );
        assert!(!hdr.has_adaptation() && !hdr.has_payload());
        let mut out = [0u8; 4];
        hdr.serialize_into(&mut out).expect("serialize");
        assert_eq!(out, bytes);
    }

    // ── iter_packets / extract_ts_payload helpers ──

    #[test]
    fn iter_packets_yields_valid_and_skips_bad_sync() {
        // Two valid packets back-to-back, then one bad-sync packet.
        let pkt1 = make_packet(0x00, 0x00, PAYLOAD_FLAG, &[0xAA; 10]);
        let pkt2 = make_packet(0x40, 0x64, PAYLOAD_FLAG, &[0xBB; 10]);
        let mut bad = [0u8; TS_PACKET_SIZE];
        bad[0] = 0x00; // bad sync byte

        let mut buf = Vec::new();
        buf.extend_from_slice(&pkt1);
        buf.extend_from_slice(&pkt2);
        buf.extend_from_slice(&bad);

        let pkts: Vec<_> = super::iter_packets(&buf).collect();
        assert_eq!(pkts.len(), 2, "bad sync packet must be skipped");
        assert_eq!(pkts[0].header.pid, Pid::from_const(0x0000));
        assert_eq!(pkts[1].header.pid, Pid::from_const(0x0064));
    }

    #[test]
    fn extract_ts_payload_payload_only() {
        let pkt = make_packet(0x00, 0x00, PAYLOAD_FLAG, &[0xABu8; 10]);
        let p = super::extract_ts_payload(&pkt).expect("payload present");
        assert_eq!(p[0], 0xAB);
        assert_eq!(p.len(), TS_PACKET_SIZE - 4);
    }

    #[test]
    fn extract_ts_payload_adaptation_only_returns_none() {
        let pkt = make_packet(0x00, 0x00, ADAPTATION_FLAG, &[]);
        assert!(super::extract_ts_payload(&pkt).is_none());
    }

    // ── Pcr write-side ──────────────────────────────────────────────────────

    /// `from_27mhz(v).as_27mhz() == v` for representative values
    /// (ISO/IEC 13818-1:2007 §2.4.3.5).
    #[test]
    fn pcr_from_27mhz_round_trips() {
        for &ticks in &[0u64, 1, 300, 27_000_000, u64::from(u32::MAX), 8_589_934_591] {
            let pcr = Pcr::from_27mhz(ticks).expect("in range");
            assert_eq!(pcr.as_27mhz(), ticks, "ticks={ticks}");
        }
    }

    /// `to_field_bytes` → `parse` → same `Pcr` (field-bytes round-trip).
    ///
    /// The extension cases stop at 299: the 9-bit wire field can carry
    /// `300..=511`, but those cannot name a 27 MHz position, and
    /// `pcr_wire_extension_at_or_above_300_is_rejected` pins that.
    #[test]
    fn pcr_to_field_bytes_round_trips_parse() {
        let cases = [
            Pcr::from_parts(0, 0).expect("in range"),
            Pcr::from_parts(10_000, 0).expect("in range"),
            Pcr::from_parts(1, 100).expect("in range"),
            Pcr::from_parts(0x1_FFFF_FFFF, 299).expect("in range"),
        ];
        for pcr in cases {
            let bytes = pcr.to_field_bytes();
            // Prefix the 6 bytes with a dummy flags byte so the offset is 1,
            // matching the parse() calling convention inside AdaptationField::parse.
            let mut af = [0u8; 7];
            af[1..7].copy_from_slice(&bytes);
            let decoded = Pcr::parse(&af, 1).expect("parse round-trip");
            assert_eq!(decoded, pcr, "round-trip failed for {pcr:?}");
        }
    }

    /// A full-width PCR survives the wire codec byte-exactly.
    #[test]
    fn pcr_full_width_extension_round_trips_the_field() {
        let pcr = Pcr::from_parts(0x1_FFFF_FFFF, 299).expect("in range");
        // byte 4: base[0] = 1 (bit 7), reserved 6 bits (0x7E), ext[8] = 1 (bit 0).
        assert_eq!(pcr.to_field_bytes(), [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x2B]);
        assert_eq!(Pcr::parse(&pcr.to_field_bytes(), 0).expect("parse"), pcr);
        assert_eq!(
            pcr.as_27mhz(),
            broadcast_common::clock33::PCR_WRAP_27MHZ - 1
        );
    }

    /// The 9-bit wire extension can encode 300..=511, which is off the 27 MHz
    /// clock. Parsing keeps it (lossless round trip) and the checked view
    /// reports it, so a real capture still parses and re-serializes.
    #[test]
    fn pcr_off_clock_wire_extension_parses_losslessly_and_reports() {
        let mut bytes = Pcr::from_parts(5, 0).expect("in range").to_field_bytes();
        bytes[4] |= 0x01; // extension bit 8
        bytes[5] = 0x2C; // extension = 0x12C = 300
        let pcr = Pcr::parse(&bytes, 0).expect("a wire-legal field parses");
        assert_eq!((pcr.base(), pcr.extension()), (5, 300));
        assert_eq!(
            pcr.to_field_bytes(),
            bytes,
            "re-serializes byte-identically"
        );
        assert!(!pcr.clock().is_valid());
        assert!(matches!(
            pcr.to_clock27(),
            Err(Error::ClockOutOfRange(
                broadcast_common::clock33::ClockOutOfRange {
                    field: "27 MHz extension",
                    value: 300,
                    ..
                }
            ))
        ));
        // Every extension the 9-bit field can carry survives the codec.
        for ext in 0u16..512 {
            let mut bytes = Pcr::from_parts(0x1_2345_6789 & ((1 << 33) - 1), 0)
                .expect("in range")
                .to_field_bytes();
            bytes[4] = (bytes[4] & !0x01) | ((ext >> 8) as u8 & 0x01);
            bytes[5] = (ext & 0xFF) as u8;
            let decoded = Pcr::parse(&bytes, 0).expect("extension is 9 bits on the wire");
            assert_eq!(decoded.extension(), ext);
            assert_eq!(decoded.to_field_bytes(), bytes);
            assert_eq!(decoded.to_clock27().is_ok(), ext < 300);
        }
    }

    /// Known vector from ts.rs existing test — base=10000, extension=0 produces
    /// the 6-byte encoding `[0x00, 0x00, 0x13, 0x88, 0x7E, 0x00]`.
    #[test]
    fn pcr_to_field_bytes_known_vector() {
        let pcr = Pcr::from_parts(10_000, 0).expect("in range");
        let bytes = pcr.to_field_bytes();
        assert_eq!(bytes, [0x00, 0x00, 0x13, 0x88, 0x7E, 0x00]);
    }

    // ── ScramblingControl to_bits ───────────────────────────────────────────

    #[test]
    fn scrambling_control_to_bits_inverse_of_from_bits() {
        for bits in 0u8..=3 {
            let sc = ScramblingControl::from_bits(bits);
            assert_eq!(sc.to_bits(), bits, "to_bits() != from_bits() for {bits}");
        }
    }

    // ── AdaptationFieldControl to_bits / to_flags ──────────────────────────

    #[test]
    fn adaptation_field_control_to_bits_inverse_of_from_flags() {
        let cases = [
            (false, false, 0b00u8),
            (false, true, 0b01),
            (true, false, 0b10),
            (true, true, 0b11),
        ];
        for (has_af, has_pl, expected_bits) in cases {
            let afc = AdaptationFieldControl::from_flags(has_af, has_pl);
            assert_eq!(afc.to_bits(), expected_bits);
            assert_eq!(afc.to_flags(), (has_af, has_pl));
        }
    }

    // ── AdaptationField serialize_into ─────────────────────────────────────

    /// Build an adaptation field with PCR, serialize → parse → verify equal.
    #[test]
    fn adaptation_field_serialize_round_trip_with_pcr() {
        let original = AdaptationField {
            discontinuity_indicator: true,
            random_access_indicator: false,
            elementary_stream_priority_indicator: false,
            pcr: Some(Pcr::from_parts(10_000, 0).expect("in range")),
            opcr: None,
            splice_countdown: None,
            transport_private_data: None,
            extension: None,
            stuffing: &[],
            pcr_reserved: PCR_RESERVED_VALUE,
            opcr_reserved: PCR_RESERVED_VALUE,
        };
        let len = original.serialized_len();
        assert_eq!(len, 7); // 1 flags + 6 PCR
        let mut buf = vec![0u8; len];
        let written = original.serialize_into(&mut buf).expect("serialize");
        assert_eq!(written, len);
        let decoded = AdaptationField::parse(&buf).expect("parse round-trip");
        assert_eq!(decoded, original);
    }

    /// W10 (#1129): `transport_private_data_length` is an 8-bit field but
    /// used to be written with `tpd.len() as u8`, wrapping to a short length
    /// while the full data was still copied after it.
    #[test]
    fn transport_private_data_over_255_bytes_rejected_not_wrapped() {
        let data = vec![0u8; 256];
        let af = AdaptationField {
            discontinuity_indicator: false,
            random_access_indicator: false,
            elementary_stream_priority_indicator: false,
            pcr: None,
            opcr: None,
            splice_countdown: None,
            transport_private_data: Some(&data),
            extension: None,
            stuffing: &[],
            pcr_reserved: PCR_RESERVED_VALUE,
            opcr_reserved: PCR_RESERVED_VALUE,
        };
        let mut buf = vec![0u8; af.serialized_len()];
        assert!(matches!(
            &(af.serialize_into(&mut buf)),
            Err(crate::error::Error::FieldOverflow(_))
        ));
    }

    /// Known-bytes test: flags=0x30 (discontinuity + PCR), known PCR vector.
    #[test]
    fn adaptation_field_serialize_produces_known_bytes() {
        // Matches the packet in ts.rs `adaptation_field_flags_and_pcr` test:
        // raw[5] = AF_DISCONTINUITY | AF_PCR_FLAG = 0x90
        // raw[6..12] = [0x00, 0x00, 0x13, 0x88, 0x7E, 0x00]
        let af = AdaptationField {
            discontinuity_indicator: true,
            random_access_indicator: false,
            elementary_stream_priority_indicator: false,
            pcr: Some(Pcr::from_parts(10_000, 0).expect("in range")),
            opcr: None,
            splice_countdown: None,
            transport_private_data: None,
            extension: None,
            stuffing: &[],
            pcr_reserved: PCR_RESERVED_VALUE,
            opcr_reserved: PCR_RESERVED_VALUE,
        };
        let mut buf = [0u8; 7];
        af.serialize_into(&mut buf).unwrap();
        assert_eq!(buf[0], AF_DISCONTINUITY | AF_PCR_FLAG);
        assert_eq!(&buf[1..7], &[0x00, 0x00, 0x13, 0x88, 0x7E, 0x00]);
    }

    /// Serialize → parse round-trip for AdaptationField with OPCR + splice_countdown.
    #[test]
    fn adaptation_field_serialize_round_trip_opcr_and_splice() {
        let original = AdaptationField {
            discontinuity_indicator: false,
            random_access_indicator: true,
            elementary_stream_priority_indicator: true,
            pcr: Some(Pcr::from_parts(1, 100).expect("in range")),
            opcr: Some(Pcr::from_parts(999, 5).expect("in range")),
            splice_countdown: Some(-3),
            transport_private_data: None,
            extension: None,
            stuffing: &[],
            pcr_reserved: PCR_RESERVED_VALUE,
            opcr_reserved: PCR_RESERVED_VALUE,
        };
        let len = original.serialized_len();
        assert_eq!(len, 1 + 6 + 6 + 1); // flags + PCR + OPCR + splice
        let mut buf = vec![0u8; len];
        original.serialize_into(&mut buf).unwrap();
        let decoded = AdaptationField::parse(&buf).expect("parse");
        assert_eq!(decoded, original);
    }

    /// Flags-only AdaptationField (no PCR/OPCR/splice).
    #[test]
    fn adaptation_field_serialize_flags_only() {
        let af = AdaptationField {
            discontinuity_indicator: false,
            random_access_indicator: true,
            elementary_stream_priority_indicator: false,
            pcr: None,
            opcr: None,
            splice_countdown: None,
            transport_private_data: None,
            extension: None,
            stuffing: &[],
            pcr_reserved: PCR_RESERVED_VALUE,
            opcr_reserved: PCR_RESERVED_VALUE,
        };
        assert_eq!(af.serialized_len(), 1);
        let mut buf = [0u8; 1];
        af.serialize_into(&mut buf).unwrap();
        assert_eq!(buf[0], AF_RANDOM_ACCESS);
        let decoded = AdaptationField::parse(&buf).unwrap();
        assert_eq!(decoded, af);
    }

    /// OutputBufferTooSmall returned when buffer is too short.
    #[test]
    fn adaptation_field_serialize_rejects_small_buffer() {
        let af = AdaptationField {
            discontinuity_indicator: false,
            random_access_indicator: false,
            elementary_stream_priority_indicator: false,
            pcr: Some(Pcr::from_parts(0, 0).expect("in range")),
            opcr: None,
            splice_countdown: None,
            transport_private_data: None,
            extension: None,
            stuffing: &[],
            pcr_reserved: PCR_RESERVED_VALUE,
            opcr_reserved: PCR_RESERVED_VALUE,
        };
        let mut buf = [0u8; 3]; // need 7
        assert!(matches!(
            af.serialize_into(&mut buf),
            Err(Error::OutputBufferTooSmall(..))
        ));
    }

    // ── AdaptationFieldExtension (§2.4.3.5) ────────────────────────────────

    /// Round-trip LTW field.
    #[test]
    fn adaptation_field_extension_ltw_round_trip() {
        let ext = AdaptationFieldExtension {
            ltw: Some(Ltw {
                ltw_valid_flag: true,
                ltw_offset: LtwOffset::new(0x1234).expect("in range"),
            }),
            piecewise_rate: None,
            seamless_splice: None,
            ..AdaptationFieldExtension::new()
        };
        let mut buf = vec![0u8; ext.serialized_len()];
        ext.serialize_into(&mut buf).unwrap();
        // Parse via AdaptationField (extension is the last field)
        // Build a full AdaptationField with only the extension set.
        let af = AdaptationField {
            discontinuity_indicator: false,
            random_access_indicator: false,
            elementary_stream_priority_indicator: false,
            pcr: None,
            opcr: None,
            splice_countdown: None,
            transport_private_data: None,
            extension: Some(ext),
            stuffing: &[],
            pcr_reserved: PCR_RESERVED_VALUE,
            opcr_reserved: PCR_RESERVED_VALUE,
        };
        let len = af.serialized_len();
        let mut abuf = vec![0u8; len];
        af.serialize_into(&mut abuf).unwrap();
        let decoded = AdaptationField::parse(&abuf).unwrap();
        assert_eq!(decoded.extension, Some(ext));
    }

    /// Round-trip piecewise_rate field.
    #[test]
    fn adaptation_field_extension_piecewise_rate_round_trip() {
        let af = AdaptationField {
            discontinuity_indicator: false,
            random_access_indicator: false,
            elementary_stream_priority_indicator: false,
            pcr: None,
            opcr: None,
            splice_countdown: None,
            transport_private_data: None,
            extension: Some(AdaptationFieldExtension {
                ltw: None,
                piecewise_rate: Some(PiecewiseRate::MAX),
                seamless_splice: None,
                ..AdaptationFieldExtension::new()
            }),
            stuffing: &[],
            pcr_reserved: PCR_RESERVED_VALUE,
            opcr_reserved: PCR_RESERVED_VALUE,
        };
        let mut buf = vec![0u8; af.serialized_len()];
        af.serialize_into(&mut buf).unwrap();
        let decoded = AdaptationField::parse(&buf).unwrap();
        assert_eq!(
            decoded.extension.unwrap().piecewise_rate,
            Some(PiecewiseRate::MAX)
        );
    }

    /// Round-trip seamless_splice field.
    #[test]
    fn adaptation_field_extension_seamless_splice_round_trip() {
        let af = AdaptationField {
            discontinuity_indicator: false,
            random_access_indicator: false,
            elementary_stream_priority_indicator: false,
            pcr: None,
            opcr: None,
            splice_countdown: None,
            transport_private_data: None,
            extension: Some(AdaptationFieldExtension {
                ltw: None,
                piecewise_rate: None,
                seamless_splice: Some(SeamlessSplice::new(0xA, 0x1_2345_6789)),
                ..AdaptationFieldExtension::new()
            }),
            stuffing: &[],
            pcr_reserved: PCR_RESERVED_VALUE,
            opcr_reserved: PCR_RESERVED_VALUE,
        };
        let mut buf = vec![0u8; af.serialized_len()];
        af.serialize_into(&mut buf).unwrap();
        let decoded = AdaptationField::parse(&buf).unwrap();
        let ss = decoded.extension.unwrap().seamless_splice.unwrap();
        assert_eq!(ss.splice_type, 0xA);
        assert_eq!(ss.dts_next_au, 0x1_2345_6789);
    }

    /// A `DTS_next_AU` wider than 33 bits or a `splice_type` wider than the
    /// nibble used to be reduced modulo the field width and written as a
    /// different, valid-looking value.
    #[test]
    fn adaptation_field_extension_seamless_splice_rejects_over_range_fields() {
        let mut ss = SeamlessSplice::new(0xA, 0x1_2345_6789);
        ss.dts_next_au = 1 << SeamlessSplice::DTS_NEXT_AU_BITS;
        assert!(matches!(ss.to_marked_field(), Err(Error::FieldOverflow(_))));
        ss.dts_next_au = (1 << SeamlessSplice::DTS_NEXT_AU_BITS) - 1;
        assert!(ss.to_marked_field().is_ok());

        let mut ss = SeamlessSplice::new(0x10, 0x1_2345_6789);
        assert!(matches!(ss.to_marked_field(), Err(Error::FieldOverflow(_))));
        ss.splice_type = 0x0F;
        ss.marker_bits = SPLICE_MARKERS_VALUE + 1;
        assert!(matches!(ss.to_marked_field(), Err(Error::FieldOverflow(_))));
        ss.marker_bits = SPLICE_MARKERS_VALUE;
        assert!(ss.to_marked_field().is_ok());
    }

    /// `ltw_offset` and `piecewise_rate` used to be written with their wire
    /// masks, so an over-range value became a different valid value; the
    /// bounded newtypes refuse it at construction and the serializer rechecks.
    #[test]
    fn adaptation_field_extension_rejects_over_range_ltw_and_rate() {
        assert!(matches!(
            LtwOffset::new(0x8000),
            Err(Error::FieldOverflow(_))
        ));
        assert_eq!(LtwOffset::new(LtwOffset::MAX.get()), Ok(LtwOffset::MAX));
        assert!(matches!(
            PiecewiseRate::new(0x40_0000),
            Err(Error::FieldOverflow(_))
        ));
        assert_eq!(PiecewiseRate::new(0x3F_FFFF), Ok(PiecewiseRate::MAX));

        let mut ext = AdaptationFieldExtension::new();
        ext.ltw = Some(Ltw {
            ltw_valid_flag: true,
            ltw_offset: LtwOffset::MAX,
        });
        ext.piecewise_rate = Some(PiecewiseRate::MAX);
        let mut buf = vec![0u8; ext.serialized_len()];
        ext.serialize_into(&mut buf).unwrap();
        assert_eq!(buf[1..3], [0xDF, 0xFF]);
        assert_eq!(buf[3..6], [0xFF, 0xFF, 0xFF]);
        assert_eq!(AdaptationFieldExtension::parse(&buf).unwrap(), ext);
    }

    /// An over-range `pcr_reserved` used to be shifted into the PCR base bits
    /// (writing a different clock value) instead of being rejected.
    #[test]
    fn adaptation_field_serialize_rejects_over_range_reserved_bits() {
        let mut af = AdaptationField::new();
        af.pcr = Some(Pcr::from_parts(0, 0).expect("in range"));
        let mut ok = [0u8; 7];
        af.serialize_into(&mut ok).unwrap();
        assert_eq!(&ok[1..6], &[0x00, 0x00, 0x00, 0x00, 0x7E]);

        af.pcr_reserved = PCR_RESERVED_VALUE + 1;
        let mut buf = [0u8; 7];
        assert!(matches!(
            af.serialize_into(&mut buf),
            Err(Error::FieldOverflow(_))
        ));
    }

    /// Round-trip with transport_private_data.
    #[test]
    fn adaptation_field_transport_private_data_round_trip() {
        let tpd = [0xDE, 0xAD, 0xBE, 0xEF];
        let af = AdaptationField {
            discontinuity_indicator: false,
            random_access_indicator: false,
            elementary_stream_priority_indicator: false,
            pcr: None,
            opcr: None,
            splice_countdown: None,
            transport_private_data: Some(&tpd),
            extension: None,
            stuffing: &[],
            pcr_reserved: PCR_RESERVED_VALUE,
            opcr_reserved: PCR_RESERVED_VALUE,
        };
        let mut buf = vec![0u8; af.serialized_len()];
        af.serialize_into(&mut buf).unwrap();
        let decoded = AdaptationField::parse(&buf).unwrap();
        assert_eq!(decoded.transport_private_data, Some(tpd.as_slice()));
    }

    /// PCR + `0xFF` stuffing round-trips byte-identical, and the stuffing is
    /// re-emitted as `0xFF` (ISO/IEC 13818-1:2007 §2.4.3.4).
    #[test]
    fn adaptation_field_stuffing_round_trip() {
        let af = AdaptationField {
            discontinuity_indicator: false,
            random_access_indicator: false,
            elementary_stream_priority_indicator: false,
            pcr: Some(Pcr::from_parts(12_345, 7).expect("in range")),
            opcr: None,
            splice_countdown: None,
            transport_private_data: None,
            extension: None,
            stuffing: &[0xFF; 20],
            pcr_reserved: PCR_RESERVED_VALUE,
            opcr_reserved: PCR_RESERVED_VALUE,
        };
        // 1 flags + 6 PCR + 20 stuffing.
        assert_eq!(af.serialized_len(), 27);
        let mut buf = vec![0u8; af.serialized_len()];
        af.serialize_into(&mut buf).unwrap();
        // Trailing bytes are 0xFF stuffing.
        assert!(buf[7..27].iter().all(|&b| b == 0xFF));
        let decoded = AdaptationField::parse(&buf).unwrap();
        assert_eq!(decoded.stuffing.len(), 20);
        assert_eq!(decoded, af);
        // Pure stuffing (flags-only body padded out) also round-trips.
        let pure = AdaptationField {
            discontinuity_indicator: false,
            random_access_indicator: false,
            elementary_stream_priority_indicator: false,
            pcr: None,
            opcr: None,
            splice_countdown: None,
            transport_private_data: None,
            extension: None,
            stuffing: &[0xFF; 5],
            pcr_reserved: PCR_RESERVED_VALUE,
            opcr_reserved: PCR_RESERVED_VALUE,
        };
        let mut pbuf = vec![0u8; pure.serialized_len()];
        pure.serialize_into(&mut pbuf).unwrap();
        assert_eq!(pbuf, vec![0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!(AdaptationField::parse(&pbuf).unwrap(), pure);
    }

    /// All optional fields together: PCR + splice + TPD + extension.
    #[test]
    fn adaptation_field_all_fields_round_trip() {
        let tpd = [0x01u8, 0x02, 0x03];
        let af = AdaptationField {
            discontinuity_indicator: true,
            random_access_indicator: false,
            elementary_stream_priority_indicator: false,
            pcr: Some(Pcr::from_parts(90_000, 50).expect("in range")),
            opcr: None,
            splice_countdown: Some(10),
            transport_private_data: Some(&tpd),
            extension: Some(AdaptationFieldExtension {
                ltw: Some(Ltw {
                    ltw_valid_flag: false,
                    ltw_offset: LtwOffset::new(500).expect("in range"),
                }),
                piecewise_rate: Some(PiecewiseRate::new(12345).expect("in range")),
                seamless_splice: None,
                ..AdaptationFieldExtension::new()
            }),
            stuffing: &[],
            pcr_reserved: PCR_RESERVED_VALUE,
            opcr_reserved: PCR_RESERVED_VALUE,
        };
        let len = af.serialized_len();
        let mut buf = vec![0u8; len];
        af.serialize_into(&mut buf).unwrap();
        let decoded = AdaptationField::parse(&buf).unwrap();
        assert_eq!(decoded.pcr, af.pcr);
        assert_eq!(decoded.splice_countdown, af.splice_countdown);
        assert_eq!(decoded.transport_private_data, af.transport_private_data);
        assert_eq!(decoded.extension, af.extension);
        assert!(decoded.discontinuity_indicator);
    }

    /// Full round-trip: build a packet with PCR in adaptation field, parse
    /// it, re-serialize the adaptation field, re-parse, assert PCR matches.
    #[test]
    fn adaptation_field_serialize_from_real_packet_bytes() {
        // Replicate the raw packet from `adaptation_field_flags_and_pcr`.
        let mut raw = [0xAAu8; TS_PACKET_SIZE];
        raw[0] = TS_SYNC_BYTE;
        raw[1] = 0x01;
        raw[2] = 0x00;
        raw[3] = ADAPTATION_FLAG | PAYLOAD_FLAG;
        raw[4] = 7;
        raw[5] = AF_DISCONTINUITY | AF_PCR_FLAG;
        raw[6..12].copy_from_slice(&[0x00, 0x00, 0x13, 0x88, 0x7E, 0x00]);

        let pkt = TsPacket::parse(&raw).unwrap();
        let af = pkt.adaptation_field().unwrap().unwrap();

        // Re-serialize.
        let mut ser = vec![0u8; af.serialized_len()];
        af.serialize_into(&mut ser).unwrap();
        let decoded = AdaptationField::parse(&ser).unwrap();
        assert_eq!(
            decoded.pcr,
            Some(Pcr::from_parts(10_000, 0).expect("in range"))
        );
        assert!(decoded.discontinuity_indicator);
    }
}
