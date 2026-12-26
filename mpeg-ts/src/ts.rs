//! MPEG-TS packet parser and section reassembler — ITU-T H.222.0 §2.4 (= ISO/IEC 13818-1).

use crate::error::{Error, Result};
use crate::pid::Pid;
use broadcast_core::len::{need_in, need_out};

/// Size of one MPEG-TS packet (ETSI EN 300 468 §3.2, ISO/IEC 13818-1 §2.4.3.2).
pub const TS_PACKET_SIZE: usize = 188;
/// Sync byte that every TS packet starts with (ISO/IEC 13818-1 §2.4.3.3).
pub const TS_SYNC_BYTE: u8 = 0x47;
/// TS packets carried in one datagram over IP: 7 whole 188-byte packets
/// (1316 bytes), the largest whole-packet multiple that fits a datagram of a
/// 1500-byte Ethernet MTU — the TS-over-UDP payload size the RTP payload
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
/// ISO/IEC 13818-1 §2.4.3.2: the transport header is 4 bytes.
const TS_HEADER_LEN: usize = 4;
/// ISO/IEC 13818-1 §2.4.3.3: byte 1 bit 6 = pusi (Payload Unit Start Indicator).
const PUSI_MASK: u8 = 0x40;
/// ISO/IEC 13818-1 §2.4.3.3: byte 1 bit 5 = `transport_priority`.
pub const TRANSPORT_PRIORITY_MASK: u8 = 0x20;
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

    /// The `transport_priority` bit of a 4-byte TS transport header
    /// (ISO/IEC 13818-1 §2.4.3.3), which [`TsHeader`] does not carry.
    pub fn transport_priority(raw4: &[u8]) -> Result<bool> {
        need_in(raw4, TsHeader::serialized_len(), "TsHeader")?;
        Ok(raw4[TEI_PUSI_PID_HI_OFFSET] & TRANSPORT_PRIORITY_MASK != 0)
    }

    /// The 4 header bytes with `transport_priority` set as given; a caller
    /// that passes a packet on takes the bit from
    /// [`transport_priority`](Self::transport_priority).
    #[must_use]
    pub fn to_bytes_with_priority(&self, transport_priority: bool) -> [u8; TS_HEADER_LEN] {
        let mut b = self.to_bytes();
        if transport_priority {
            b[TEI_PUSI_PID_HI_OFFSET] |= TRANSPORT_PRIORITY_MASK;
        }
        b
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
        need_out(buf, TsHeader::serialized_len(), "TsHeader")?;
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
    /// The packet's `transport_priority` bit (ISO/IEC 13818-1 §2.4.3.3).
    pub fn transport_priority(&self) -> bool {
        self.raw[TEI_PUSI_PID_HI_OFFSET] & TRANSPORT_PRIORITY_MASK != 0
    }

    /// Parse a single 188-byte TS packet from a buffer.
    ///
    /// Returns `Err(Error::InvalidSync)` if the first byte is not `0x47`,
    /// `Err(Error::BufferTooShort)` if fewer than 188 bytes, or `Ok` with
    /// the parsed packet otherwise.
    pub fn parse(buf: &'a [u8]) -> Result<Self> {
        need_in(buf, TS_PACKET_SIZE, "TsPacket")?;
        if buf[0] != TS_SYNC_BYTE {
            return Err(Error::InvalidSync(broadcast_core::error::InvalidSync::new(
                "TS sync byte",
                u32::from(TS_SYNC_BYTE),
                u32::from(buf[0]),
            )));
        }

        let raw: &[u8; TS_PACKET_SIZE] = buf[..TS_PACKET_SIZE].try_into().map_err(|_| {
            Error::BufferTooShort(broadcast_core::error::BufferTooShort::new(
                TS_PACKET_SIZE,
                buf.len(),
                "TsPacket::parse (array conversion)",
            ))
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
                    broadcast_core::error::BufferTooShort::new(
                        end,
                        buf.len(),
                        "adaptation_field PCR",
                    ),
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
    /// Offset from the PCR to the start of the legal time window, in
    /// 27 MHz clock ticks (ISO/IEC 13818-1 §2.4.3.5); meaningful only when
    /// `ltw_valid_flag` is set.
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
                broadcast_core::error::BufferTooShort::new(
                    2.max(1 + ext_len),
                    data.len(),
                    "adaptation_field_extension body",
                ),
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
        need_out(buf, need, "AdaptationFieldExtension")?;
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
            broadcast_core::error::BufferTooShort::new(1, 0, "adaptation_field flags"),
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
                broadcast_core::error::BufferTooShort::new(
                    cursor + 1,
                    af.len(),
                    "adaptation_field splice_countdown",
                ),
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
                broadcast_core::error::BufferTooShort::new(
                    cursor + 1,
                    af.len(),
                    "transport_private_data_length",
                ),
            ))? as usize;
            cursor += 1;
            let end = cursor + tpd_len;
            let slice = af.get(cursor..end).ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(end, af.len(), "transport_private_data"),
            ))?;
            cursor = end;
            Some(slice)
        } else {
            None
        };

        // adaptation_field_extension (ISO/IEC 13818-1 §2.4.3.5):
        let extension = if flags & AF_EXTENSION_FLAG != 0 {
            let ext_data = af.get(cursor..).ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    cursor + 1,
                    af.len(),
                    "adaptation_field_extension",
                ),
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
        need_out(buf, need, "AdaptationField")?;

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

/// How a PSI/SI section is delimited: `table_id`, then flags and a 12-bit
/// `section_length` (ISO/IEC 13818-1 §2.4.4); `0xFF` where a `table_id` is
/// expected is stuffing.
struct SectionFraming;

impl crate::unit::Framing for SectionFraming {
    fn length(&self, buf: &[u8]) -> crate::unit::UnitLength {
        match section_total_len(buf) {
            None => crate::unit::UnitLength::NeedMore,
            Some(_) if buf[0] == STUFFING_BYTE => crate::unit::UnitLength::Stuffing,
            Some(total) => crate::unit::UnitLength::Total(total),
        }
    }
}

/// Reassembles PSI/SI sections from TS packets on a single PID.
///
/// Feed each TS packet's payload with `feed`. Complete sections are
/// appended to an internal queue; drain them with `pop_section`. A
/// [`crate::unit::UnitReassembler`] with the PSI framing and options.
pub struct SectionReassembler {
    inner: alloc::boxed::Box<crate::unit::UnitReassembler<SectionFraming>>,
    pending_gap: bool,
    sync_dropped: bool,
    discarded: u64,
    kept: alloc::collections::VecDeque<bytes::Bytes>,
}

impl Default for SectionReassembler {
    fn default() -> Self {
        Self {
            inner: alloc::boxed::Box::new(crate::unit::UnitReassembler::new(
                SectionFraming,
                crate::unit::UnitOptions::new(
                    crate::unit::AfterContinuation::DiscardRest,
                    crate::unit::PointerCheck::Authoritative,
                    crate::unit::Duplicates::ContinuationOnly,
                    core::num::NonZeroUsize::MIN.saturating_add(MAX_SECTION_SIZE - 1),
                )
                .with_on_gap(crate::unit::OnGap::Discard),
            )),
            pending_gap: false,
            sync_dropped: false,
            discarded: 0,
            kept: alloc::collections::VecDeque::new(),
        }
    }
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
        self.feed_inner(payload, pusi, None);
    }

    /// Like [`feed`](Self::feed), additionally taking the packet's
    /// `continuity_counter` so a legally retransmitted packet is discarded
    /// rather than appended twice.
    ///
    /// ISO/IEC 13818-1 §2.4.3.3 (`continuity_counter` semantics, see
    /// `private/specs-verified/mpeg/mpeg-ts/tables/h222_0/transport_packet.md`)
    /// permits a packet to be repeated once with the same counter; a
    /// continuation packet whose counter and payload repeat the previous one
    /// is dropped. Call this
    /// for payload-bearing packets only: the counter does not advance on
    /// packets without payload. `discontinuity` is the packet's
    /// adaptation-field `discontinuity_indicator` (ISO/IEC 13818-1 §2.4.3.5):
    /// when it is set an unchanged continuity counter is legal and the packet
    /// is not a duplicate.
    pub fn feed_with_continuity(
        &mut self,
        payload: &[u8],
        pusi: bool,
        continuity_counter: ContinuityCounter,
        discontinuity: bool,
    ) {
        self.feed_inner(
            payload,
            pusi,
            Some(crate::unit::Continuity::new(
                continuity_counter,
                discontinuity,
            )),
        );
    }

    fn feed_inner(
        &mut self,
        payload: &[u8],
        pusi: bool,
        continuity: Option<crate::unit::Continuity>,
    ) {
        if pusi {
            self.settle_start(payload);
        }
        let _ = self.inner.feed(payload, pusi, continuity);
        self.settle_continuation(continuity.is_some());
    }

    /// A unit start closes the section in progress inside the reassembler: an
    /// open-ended one is handed out and a bounded one still short of its
    /// length is reported. That report is moved to the PUSI itself only when
    /// the continuity reference was kept (the first PUSI after a gap gets a
    /// fresh reference).
    fn settle_start(&mut self, payload: &[u8]) {
        let dropped = self.sync_dropped;
        self.sync_dropped = false;
        if !dropped || self.pending_gap {
            return;
        }
        let hidden = usize::from(payload.first().copied().unwrap_or_default()).min(payload.len());
        while let Some(unit) = self.inner.pop() {
            self.kept.push_back(unit);
        }
        if hidden < payload.len() {
            self.inner.push_buffered(&payload[..hidden]);
            while let Some(unit) = self.inner.pop() {
                self.kept.push_back(unit);
            }
        }
    }

    fn settle_continuation(&mut self, continuity: bool) {
        while self.inner.take_loss().is_some() {}
        if continuity && self.inner.discarded_partials() != self.discarded {
            self.discarded = self.inner.discarded_partials();
            self.pending_gap = true;
            self.sync_dropped = true;
        }
    }

    /// Pop one complete section. Returns `None` when the queue is empty.
    pub fn pop_section(&mut self) -> Option<bytes::Bytes> {
        if let Some(unit) = self.kept.pop_front() {
            return Some(unit);
        }
        self.inner.pop()
    }

    /// How many partial sections a continuity gap has discarded.
    ///
    /// A gap inside a section (a `continuity_counter` that skips a value, with no
    /// `discontinuity_indicator`) drops the
    /// section in progress and resynchronises at the next PUSI packet, so two
    /// sections are never spliced into one. Only
    /// [`feed_with_continuity`](Self::feed_with_continuity) sees a gap.
    #[must_use]
    pub fn discarded_partials(&self) -> u64 {
        self.inner.discarded_partials()
    }

    /// Number of bytes currently buffered (incomplete section).
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// True if no bytes are currently buffered.
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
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
mod tests;
