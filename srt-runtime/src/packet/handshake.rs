//! Handshake control packet — `draft-sharabayko-srt-01` §3.2.1, Figure 5, and
//! its extension messages: Handshake Extension Message (§3.2.1.1 / Figure 6,
//! flags in §3.2.1.1.1 / Table 6), Key Material Extension (§3.2.1.2, content
//! is a [`super::KeyMaterial`] — §3.2.2), Stream ID Extension (§3.2.1.3 /
//! Figure 7), and Group Membership Extension (§3.2.1.4 / Figures 8-9).
//!
//! ```text
//! word0..0   Version (32)
//! word1      Encryption Field (16) | Extension Field (16)
//! word2      Initial Packet Sequence Number (32)
//! word3      Maximum Transmission Unit Size (32)
//! word4      Maximum Flow Window Size (32)
//! word5      Handshake Type (32)
//! word6      SRT Socket ID (32)
//! word7      SYN Cookie (32)
//! word8..11  Peer IP Address (128)
//! ── repeated ──
//!            Extension Type (16) | Extension Length (16, in 4-byte blocks)
//!            Extension Contents (Extension Length * 4 bytes)
//! ```
//!
//! This module covers *structure* only: parsing the fixed CIF fields and
//! walking/decoding extension blocks. The handshake *exchange* (caller /
//! listener / rendezvous state machine, §4.3) is an explicit follow-up.

use alloc::string::String;
use alloc::vec::Vec;
use broadcast_core::error::InvalidField;
use broadcast_core::error::{BufferTooShort, OutputBufferTooSmall};
use broadcast_core::len::need_in;

use super::key_material::KeyMaterial;
use super::number::{SocketId, SrtTimestamp};
use super::{Error, Result, put_be16, put_be32};
use core::time::Duration;

/// Length in bytes of the fixed Handshake CIF core (Version through Peer IP
/// Address, §3.2.1 Figure 5) — 12 header words.
pub const HANDSHAKE_CIF_FIXED_LEN: usize = 48;

/// `Extension Type (16) | Extension Length (16)` — the header of one
/// Handshake Extension block (§3.2.1 Figure 5).
pub const HANDSHAKE_EXT_BLOCK_HEADER_LEN: usize = 4;

/// Bytes of `Extension Contents` per `Extension Length` unit (§3.2.1: the
/// length is "in a number of 32-bit words").
pub const HANDSHAKE_EXT_WORD_LEN: usize = 4;

/// Byte offset of the `Extension Length` field inside an extension block's
/// header (§3.2.1, Figure 4).
const HS_EXT_BLOCK_LEN_OFFSET: usize = 2;

/// Byte offsets of the Handshake CIF fields (§3.2.1, Figure 5).
const CIF_ENCRYPTION_OFFSET: usize = 4;
const CIF_INITIAL_SEQ_OFFSET: usize = 8;
const CIF_MTU_OFFSET: usize = 12;
const CIF_FLOW_WINDOW_OFFSET: usize = 16;
const CIF_HANDSHAKE_TYPE_OFFSET: usize = 20;
const CIF_SOCKET_ID_OFFSET: usize = 24;
const CIF_SYN_COOKIE_OFFSET: usize = 28;
const CIF_PEER_IP_OFFSET: usize = 32;

/// Bytes in one IPv4 address word of the peer-IP array.
const IPV4_ADDR_LEN: usize = 4;
/// IPv4 address words a Handshake CIF's `SRTPeerIP` field carries
/// (`draft-sharabayko-srt-01` §3.2.1, Figure 5).
pub const PEER_IP_WORDS: usize = 4;

/// Shifts and mask of the Handshake CIF's second word: `Encryption Field`
/// above `Extension Field` (§3.2.1, Figure 5).
const CIF_ENCRYPTION_SHIFT: u32 = 16;
const CIF_EXTENSION_MASK: u32 = 0xFFFF;

/// Byte offsets of the Handshake Extension Message fields (§3.2.1.1,
/// Figure 6).
const HS_EXT_FLAGS_OFFSET: usize = 4;
const HS_EXT_RECEIVER_DELAY_OFFSET: usize = 8;
const HS_EXT_SENDER_DELAY_OFFSET: usize = 10;

/// Byte offset of a group membership extension's second word, and the shifts
/// and mask of the fields packed into it (§3.2.1.4, Figure 10).
const GROUP_MEMBERSHIP_FIELDS_OFFSET: usize = 4;
const GROUP_TYPE_SHIFT: u32 = 24;
const GROUP_FLAGS_SHIFT: u32 = 16;
const GROUP_WEIGHT_MASK: u32 = 0xFFFF;

/// `Encryption Field` wire values (§3.2.1, Table 2). Crate-private: they back
/// [`EncryptionField`]'s conversions, which the enum exposes.
pub(crate) const ENCRYPTION_FIELD_NONE: u16 = 0;
/// AES-128.
pub(crate) const ENCRYPTION_FIELD_AES_128: u16 = 2;
/// AES-192.
pub(crate) const ENCRYPTION_FIELD_AES_192: u16 = 3;
/// AES-256.
pub(crate) const ENCRYPTION_FIELD_AES_256: u16 = 4;

/// `Encryption Field`: block cipher family and key size advertised in the
/// handshake (`draft-sharabayko-srt-01` §3.2.1, Table 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum EncryptionField {
    /// `0`: no encryption advertised.
    NoEncryption,
    /// `2`: AES-128 (the default).
    Aes128,
    /// `3`: AES-192.
    Aes192,
    /// `4`: AES-256.
    Aes256,
    /// A value Table 2 does not define (includes `1`).
    Reserved(u16),
}

impl EncryptionField {
    /// Decode the 16-bit `Encryption Field`.
    pub fn from_bits(v: u16) -> Self {
        match v {
            ENCRYPTION_FIELD_NONE => EncryptionField::NoEncryption,
            ENCRYPTION_FIELD_AES_128 => EncryptionField::Aes128,
            ENCRYPTION_FIELD_AES_192 => EncryptionField::Aes192,
            ENCRYPTION_FIELD_AES_256 => EncryptionField::Aes256,
            other => EncryptionField::Reserved(other),
        }
    }

    /// The wire value.
    pub fn to_bits(self) -> u16 {
        match self {
            EncryptionField::NoEncryption => ENCRYPTION_FIELD_NONE,
            EncryptionField::Aes128 => ENCRYPTION_FIELD_AES_128,
            EncryptionField::Aes192 => ENCRYPTION_FIELD_AES_192,
            EncryptionField::Aes256 => ENCRYPTION_FIELD_AES_256,
            EncryptionField::Reserved(v) => v,
        }
    }

    /// Spec label.
    pub fn name(&self) -> &'static str {
        match self {
            EncryptionField::NoEncryption => "no encryption advertised",
            EncryptionField::Aes128 => "AES-128",
            EncryptionField::Aes192 => "AES-192",
            EncryptionField::Aes256 => "AES-256",
            EncryptionField::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(EncryptionField, Reserved);

/// `Handshake Type` wire values (§3.2.1, Table 4). Crate-private: they back
/// [`HandshakeType`]'s conversions, which the enum exposes.
pub(crate) const HANDSHAKE_TYPE_DONE: u32 = 0xFFFF_FFFD;
/// AGREEMENT.
pub(crate) const HANDSHAKE_TYPE_AGREEMENT: u32 = 0xFFFF_FFFE;
/// CONCLUSION.
pub(crate) const HANDSHAKE_TYPE_CONCLUSION: u32 = 0xFFFF_FFFF;
/// WAVEHAND.
pub(crate) const HANDSHAKE_TYPE_WAVEHAND: u32 = 0x0000_0000;
/// INDUCTION.
pub(crate) const HANDSHAKE_TYPE_INDUCTION: u32 = 0x0000_0001;

/// `Handshake Type` (`draft-sharabayko-srt-01` §3.2.1, Table 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum HandshakeType {
    /// `0xFFFFFFFD`.
    Done,
    /// `0xFFFFFFFE`.
    Agreement,
    /// `0xFFFFFFFF`.
    Conclusion,
    /// `0x00000000`.
    Wavehand,
    /// `0x00000001`.
    Induction,
    /// A value Table 4 does not define (real SRT implementations also use
    /// this range for `REJ_*` rejection-reason codes, not standardised here).
    Reserved(u32),
}

impl HandshakeType {
    /// Decode the 32-bit `Handshake Type`.
    pub fn from_bits(v: u32) -> Self {
        match v {
            HANDSHAKE_TYPE_DONE => HandshakeType::Done,
            HANDSHAKE_TYPE_AGREEMENT => HandshakeType::Agreement,
            HANDSHAKE_TYPE_CONCLUSION => HandshakeType::Conclusion,
            HANDSHAKE_TYPE_WAVEHAND => HandshakeType::Wavehand,
            HANDSHAKE_TYPE_INDUCTION => HandshakeType::Induction,
            other => HandshakeType::Reserved(other),
        }
    }

    /// The wire value.
    pub fn to_bits(self) -> u32 {
        match self {
            HandshakeType::Done => HANDSHAKE_TYPE_DONE,
            HandshakeType::Agreement => HANDSHAKE_TYPE_AGREEMENT,
            HandshakeType::Conclusion => HANDSHAKE_TYPE_CONCLUSION,
            HandshakeType::Wavehand => HANDSHAKE_TYPE_WAVEHAND,
            HandshakeType::Induction => HANDSHAKE_TYPE_INDUCTION,
            HandshakeType::Reserved(v) => v,
        }
    }

    /// Spec label.
    pub fn name(&self) -> &'static str {
        match self {
            HandshakeType::Done => "DONE",
            HandshakeType::Agreement => "AGREEMENT",
            HandshakeType::Conclusion => "CONCLUSION",
            HandshakeType::Wavehand => "WAVEHAND",
            HandshakeType::Induction => "INDUCTION",
            HandshakeType::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(HandshakeType, Reserved);

/// `Extension Field` bitmask values (§3.2.1, Table 3). Only meaningful on a
/// CONCLUSION handshake; on an INDUCTION response this 16-bit field is
/// instead echoed back opaquely by the Listener.
pub const HS_EXT_FLAG_HSREQ: u16 = 0x0001;
/// KMREQ.
pub const HS_EXT_FLAG_KMREQ: u16 = 0x0002;
/// CONFIG.
pub const HS_EXT_FLAG_CONFIG: u16 = 0x0004;

/// The `Extension Field` (§3.2.1, Table 3) — a 16-bit bitmask on a CONCLUSION
/// handshake, or an opaque echoed value on an INDUCTION response.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct HandshakeExtensionFlags(u16);

impl HandshakeExtensionFlags {
    /// The extension field with the wire value `bits`.
    #[must_use]
    pub const fn new(bits: u16) -> Self {
        Self(bits)
    }

    /// The wire value.
    #[must_use]
    pub const fn get(self) -> u16 {
        self.0
    }

    /// `HSREQ` bit set.
    pub fn hsreq(self) -> bool {
        self.0 & HS_EXT_FLAG_HSREQ != 0
    }
    /// `KMREQ` bit set.
    pub fn kmreq(self) -> bool {
        self.0 & HS_EXT_FLAG_KMREQ != 0
    }
    /// `CONFIG` bit set.
    pub fn config(self) -> bool {
        self.0 & HS_EXT_FLAG_CONFIG != 0
    }
}

/// `Extension Type` wire values (§3.2.1, Table 5).
pub const EXT_TYPE_HSREQ: u16 = 1;
/// `SRT_CMD_HSRSP`.
pub const EXT_TYPE_HSRSP: u16 = 2;
/// `SRT_CMD_KMREQ` — also used as the control-packet `Subtype` for a Key
/// Material message delivered as a User-Defined control packet (§3.2.2).
pub const EXT_TYPE_KMREQ: u16 = 3;
/// `SRT_CMD_KMRSP`.
pub const EXT_TYPE_KMRSP: u16 = 4;
/// `SRT_CMD_SID`.
pub const EXT_TYPE_SID: u16 = 5;
/// `SRT_CMD_CONGESTION`.
pub const EXT_TYPE_CONGESTION: u16 = 6;
/// `SRT_CMD_FILTER`.
pub const EXT_TYPE_FILTER: u16 = 7;
/// `SRT_CMD_GROUP`.
pub const EXT_TYPE_GROUP: u16 = 8;

/// Handshake Extension `Extension Type` (`draft-sharabayko-srt-01` §3.2.1,
/// Table 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ExtensionType {
    /// `1`: `SRT_CMD_HSREQ` — Handshake Extension request (§3.2.1.1).
    HsReq,
    /// `2`: `SRT_CMD_HSRSP` — Handshake Extension response (§3.2.1.1).
    HsRsp,
    /// `3`: `SRT_CMD_KMREQ` — Key Material request (§3.2.1.2).
    KmReq,
    /// `4`: `SRT_CMD_KMRSP` — Key Material response (§3.2.1.2).
    KmRsp,
    /// `5`: `SRT_CMD_SID` — Stream ID (§3.2.1.3).
    Sid,
    /// `6`: `SRT_CMD_CONGESTION`.
    Congestion,
    /// `7`: `SRT_CMD_FILTER`.
    Filter,
    /// `8`: `SRT_CMD_GROUP` — Group Membership (§3.2.1.4).
    Group,
    /// A value Table 5 does not define.
    Reserved(u16),
}

impl ExtensionType {
    /// Decode the 16-bit `Extension Type`.
    pub fn from_bits(v: u16) -> Self {
        match v {
            EXT_TYPE_HSREQ => ExtensionType::HsReq,
            EXT_TYPE_HSRSP => ExtensionType::HsRsp,
            EXT_TYPE_KMREQ => ExtensionType::KmReq,
            EXT_TYPE_KMRSP => ExtensionType::KmRsp,
            EXT_TYPE_SID => ExtensionType::Sid,
            EXT_TYPE_CONGESTION => ExtensionType::Congestion,
            EXT_TYPE_FILTER => ExtensionType::Filter,
            EXT_TYPE_GROUP => ExtensionType::Group,
            other => ExtensionType::Reserved(other),
        }
    }

    /// The wire value.
    pub fn to_bits(self) -> u16 {
        match self {
            ExtensionType::HsReq => EXT_TYPE_HSREQ,
            ExtensionType::HsRsp => EXT_TYPE_HSRSP,
            ExtensionType::KmReq => EXT_TYPE_KMREQ,
            ExtensionType::KmRsp => EXT_TYPE_KMRSP,
            ExtensionType::Sid => EXT_TYPE_SID,
            ExtensionType::Congestion => EXT_TYPE_CONGESTION,
            ExtensionType::Filter => EXT_TYPE_FILTER,
            ExtensionType::Group => EXT_TYPE_GROUP,
            ExtensionType::Reserved(v) => v,
        }
    }

    /// Spec label.
    pub fn name(&self) -> &'static str {
        match self {
            ExtensionType::HsReq => "SRT_CMD_HSREQ",
            ExtensionType::HsRsp => "SRT_CMD_HSRSP",
            ExtensionType::KmReq => "SRT_CMD_KMREQ",
            ExtensionType::KmRsp => "SRT_CMD_KMRSP",
            ExtensionType::Sid => "SRT_CMD_SID",
            ExtensionType::Congestion => "SRT_CMD_CONGESTION",
            ExtensionType::Filter => "SRT_CMD_FILTER",
            ExtensionType::Group => "SRT_CMD_GROUP",
            ExtensionType::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(ExtensionType, Reserved);

/// `SRT Flags` bitmask values of the Handshake Extension Message (§3.2.1.1.1,
/// Table 6).
pub const HS_MSG_FLAG_TSBPDSND: u32 = 0x0000_0001;
/// TSBPDRCV.
pub const HS_MSG_FLAG_TSBPDRCV: u32 = 0x0000_0002;
/// CRYPT.
pub const HS_MSG_FLAG_CRYPT: u32 = 0x0000_0004;
/// TLPKTDROP.
pub const HS_MSG_FLAG_TLPKTDROP: u32 = 0x0000_0008;
/// PERIODICNAK.
pub const HS_MSG_FLAG_PERIODICNAK: u32 = 0x0000_0010;
/// REXMITFLG.
pub const HS_MSG_FLAG_REXMITFLG: u32 = 0x0000_0020;
/// STREAM.
pub const HS_MSG_FLAG_STREAM: u32 = 0x0000_0040;
/// PACKET_FILTER.
pub const HS_MSG_FLAG_PACKET_FILTER: u32 = 0x0000_0080;

/// `SRT Flags` of a Handshake Extension Message (§3.2.1.1.1, Table 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct HandshakeExtensionMessageFlags(u32);

impl HandshakeExtensionMessageFlags {
    /// The SRT flags with the wire value `bits`.
    #[must_use]
    pub const fn new(bits: u32) -> Self {
        Self(bits)
    }

    /// The wire value.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// `TSBPDSND`: TSBPD is used for sending.
    pub fn tsbpdsnd(self) -> bool {
        self.0 & HS_MSG_FLAG_TSBPDSND != 0
    }
    /// `TSBPDRCV`: TSBPD is used for receiving.
    pub fn tsbpdrcv(self) -> bool {
        self.0 & HS_MSG_FLAG_TSBPDRCV != 0
    }
    /// Legacy flag: peer understands the data packet `KK` field. MUST be set.
    pub fn crypt(self) -> bool {
        self.0 & HS_MSG_FLAG_CRYPT != 0
    }
    /// Too-late packet drop will be used.
    pub fn tlpktdrop(self) -> bool {
        self.0 & HS_MSG_FLAG_TLPKTDROP != 0
    }
    /// `PERIODICNAK`: the peer will send periodic NAK packets.
    pub fn periodicnak(self) -> bool {
        self.0 & HS_MSG_FLAG_PERIODICNAK != 0
    }
    /// Legacy flag: peer understands the data packet `R` field. MUST be set.
    pub fn rexmitflg(self) -> bool {
        self.0 & HS_MSG_FLAG_REXMITFLG != 0
    }
    /// Buffer mode (`true`) vs message mode (`false`).
    pub fn stream(self) -> bool {
        self.0 & HS_MSG_FLAG_STREAM != 0
    }
    /// `PACKET_FILTER`: the peer supports packet filter.
    pub fn packet_filter(self) -> bool {
        self.0 & HS_MSG_FLAG_PACKET_FILTER != 0
    }
}

/// Handshake Extension Message contents (§3.2.1.1, Figure 6) — the payload of
/// an [`ExtensionType::HsReq`] / [`ExtensionType::HsRsp`] block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct HsExtMessage {
    /// SRT library version: `major * 0x10000 + minor * 0x100 + patch`.
    pub srt_version: u32,
    /// SRT configuration flags.
    pub srt_flags: HandshakeExtensionMessageFlags,
    /// Receiver TSBPD Delay (the wire field is whole milliseconds).
    pub receiver_tsbpd_delay: Duration,
    /// Sender TSBPD Delay (the wire field is whole milliseconds).
    pub sender_tsbpd_delay: Duration,
}

/// Wire length of a Handshake Extension Message (Figure 6).
pub const HS_EXT_MESSAGE_LEN: usize = 12;

/// A TSBPD delay as the whole milliseconds its `u16` wire field carries; a
/// sub-millisecond remainder is dropped and anything past `u16::MAX` ms
/// saturates.
fn wire_delay_ms(delay: Duration) -> u16 {
    u16::try_from(delay.as_millis()).unwrap_or(u16::MAX)
}

impl HsExtMessage {
    /// Parse a Handshake Extension Message from an extension block's
    /// contents (must be exactly 12 bytes).
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != HS_EXT_MESSAGE_LEN {
            return Err(Error::BufferTooShort(BufferTooShort::new(
                HS_EXT_MESSAGE_LEN,
                bytes.len(),
                "handshake extension message",
            )));
        }
        Ok(HsExtMessage {
            srt_version: broadcast_core::wire::Reader::at(bytes, 0).u32("srt_version")?,
            srt_flags: HandshakeExtensionMessageFlags::new(
                broadcast_core::wire::Reader::at(bytes, HS_EXT_FLAGS_OFFSET).u32("srt_flags")?,
            ),
            receiver_tsbpd_delay: Duration::from_millis(u64::from(
                broadcast_core::wire::Reader::at(bytes, HS_EXT_RECEIVER_DELAY_OFFSET)
                    .u16("receiver_tsbpd_delay")?,
            )),
            sender_tsbpd_delay: Duration::from_millis(u64::from(
                broadcast_core::wire::Reader::at(bytes, HS_EXT_SENDER_DELAY_OFFSET)
                    .u16("sender_tsbpd_delay")?,
            )),
        })
    }

    /// Serialize into a fresh 12-byte buffer.
    pub fn to_bytes(&self) -> [u8; HS_EXT_MESSAGE_LEN] {
        let mut buf = [0u8; HS_EXT_MESSAGE_LEN];
        put_be32(&mut buf, 0, self.srt_version);
        put_be32(&mut buf, HS_EXT_FLAGS_OFFSET, self.srt_flags.0);
        put_be16(
            &mut buf,
            HS_EXT_RECEIVER_DELAY_OFFSET,
            wire_delay_ms(self.receiver_tsbpd_delay),
        );
        put_be16(
            &mut buf,
            HS_EXT_SENDER_DELAY_OFFSET,
            wire_delay_ms(self.sender_tsbpd_delay),
        );
        buf
    }
}

impl<'a> broadcast_core::Parse<'a> for HsExtMessage {
    type Error = crate::Error;

    fn parse(bytes: &'a [u8]) -> core::result::Result<Self, Self::Error> {
        HsExtMessage::parse(bytes)
    }
}

impl broadcast_core::Serialize for HsExtMessage {
    type Error = crate::Error;

    fn serialized_len(&self) -> usize {
        HS_EXT_MESSAGE_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        if buf.len() < HS_EXT_MESSAGE_LEN {
            return Err(crate::Error::OutputBufferTooSmall(
                OutputBufferTooSmall::new(HS_EXT_MESSAGE_LEN, buf.len(), "HsExtMessage"),
            ));
        }
        buf[..HS_EXT_MESSAGE_LEN].copy_from_slice(&self.to_bytes());
        Ok(HS_EXT_MESSAGE_LEN)
    }
}

/// `Type` (Group Type) wire values of the Group Membership Extension
/// (§3.2.1.4).
pub const GROUP_TYPE_UNDEFINED: u8 = 0;
/// Broadcast.
pub const GROUP_TYPE_BROADCAST: u8 = 1;
/// Main/backup.
pub const GROUP_TYPE_MAIN_BACKUP: u8 = 2;
/// Balancing.
pub const GROUP_TYPE_BALANCING: u8 = 3;
/// Multicast (reserved for future use).
pub const GROUP_TYPE_MULTICAST: u8 = 4;

/// Group Membership Extension `Type` (`draft-sharabayko-srt-01` §3.2.1.4,
/// `SRT_GTYPE_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum GroupType {
    /// `0`: undefined group type.
    Undefined,
    /// `1`: broadcast group type.
    Broadcast,
    /// `2`: main/backup group type.
    MainBackup,
    /// `3`: balancing group type.
    Balancing,
    /// `4`: multicast group type (reserved for future use).
    Multicast,
    /// A value not defined above.
    Reserved(u8),
}

impl GroupType {
    /// Decode the 8-bit `Type`.
    pub fn from_bits(v: u8) -> Self {
        match v {
            GROUP_TYPE_UNDEFINED => GroupType::Undefined,
            GROUP_TYPE_BROADCAST => GroupType::Broadcast,
            GROUP_TYPE_MAIN_BACKUP => GroupType::MainBackup,
            GROUP_TYPE_BALANCING => GroupType::Balancing,
            GROUP_TYPE_MULTICAST => GroupType::Multicast,
            other => GroupType::Reserved(other),
        }
    }

    /// The wire value.
    pub fn to_bits(self) -> u8 {
        match self {
            GroupType::Undefined => GROUP_TYPE_UNDEFINED,
            GroupType::Broadcast => GROUP_TYPE_BROADCAST,
            GroupType::MainBackup => GROUP_TYPE_MAIN_BACKUP,
            GroupType::Balancing => GROUP_TYPE_BALANCING,
            GroupType::Multicast => GROUP_TYPE_MULTICAST,
            GroupType::Reserved(v) => v,
        }
    }

    /// Spec label.
    pub fn name(&self) -> &'static str {
        match self {
            GroupType::Undefined => "undefined",
            GroupType::Broadcast => "broadcast",
            GroupType::MainBackup => "main/backup",
            GroupType::Balancing => "balancing",
            GroupType::Multicast => "multicast",
            GroupType::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(GroupType, Reserved);

/// Group Membership Extension `Flags` (§3.2.1.4, Figure 9): only the `M` bit
/// is defined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct GroupFlags(u8);

impl GroupFlags {
    /// The flags with the wire value `value`.
    #[must_use]
    pub const fn new(value: u8) -> Self {
        Self(value)
    }

    /// The wrapped value.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }
}

impl GroupFlags {
    const M_BIT: u8 = 0x01;

    /// `M`: synchronize on message numbers (`true`) vs sequence numbers
    /// (`false`).
    pub fn message_number_sync(self) -> bool {
        self.0 & Self::M_BIT != 0
    }
}

/// Group Membership Extension (§3.2.1.4, Figure 8) — the payload of an
/// [`ExtensionType::Group`] block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct GroupMembershipExtension {
    /// Group ID.
    pub group_id: u32,
    /// Group Type.
    pub group_type: GroupType,
    /// Flags.
    pub flags: GroupFlags,
    /// Link priority (main/backup) or otherwise reserved.
    pub weight: u16,
}

/// Wire length of a Group Membership Extension (Figure 8).
pub const GROUP_MEMBERSHIP_EXT_LEN: usize = 8;

impl GroupMembershipExtension {
    /// Parse from an extension block's contents (must be exactly 8 bytes).
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != GROUP_MEMBERSHIP_EXT_LEN {
            return Err(Error::BufferTooShort(BufferTooShort::new(
                GROUP_MEMBERSHIP_EXT_LEN,
                bytes.len(),
                "group membership extension",
            )));
        }
        let group_id = broadcast_core::wire::Reader::at(bytes, 0).u32("group_id")?;
        let word1 =
            broadcast_core::wire::Reader::at(bytes, GROUP_MEMBERSHIP_FIELDS_OFFSET).u32("word1")?;
        Ok(GroupMembershipExtension {
            group_id,
            group_type: GroupType::from_bits((word1 >> GROUP_TYPE_SHIFT) as u8),
            flags: GroupFlags::new((word1 >> GROUP_FLAGS_SHIFT) as u8),
            weight: (word1 & GROUP_WEIGHT_MASK) as u16,
        })
    }

    /// Serialize into a fresh 8-byte buffer.
    pub fn to_bytes(&self) -> [u8; GROUP_MEMBERSHIP_EXT_LEN] {
        let mut buf = [0u8; GROUP_MEMBERSHIP_EXT_LEN];
        let word1 = (u32::from(self.group_type.to_bits()) << GROUP_TYPE_SHIFT)
            | (u32::from(self.flags.0) << GROUP_FLAGS_SHIFT)
            | u32::from(self.weight);
        put_be32(&mut buf, 0, self.group_id);
        put_be32(&mut buf, GROUP_MEMBERSHIP_FIELDS_OFFSET, word1);
        buf
    }
}

impl<'a> broadcast_core::Parse<'a> for GroupMembershipExtension {
    type Error = crate::Error;

    fn parse(bytes: &'a [u8]) -> core::result::Result<Self, Self::Error> {
        GroupMembershipExtension::parse(bytes)
    }
}

impl broadcast_core::Serialize for GroupMembershipExtension {
    type Error = crate::Error;

    fn serialized_len(&self) -> usize {
        GROUP_MEMBERSHIP_EXT_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        if buf.len() < GROUP_MEMBERSHIP_EXT_LEN {
            return Err(crate::Error::OutputBufferTooSmall(
                OutputBufferTooSmall::new(
                    GROUP_MEMBERSHIP_EXT_LEN,
                    buf.len(),
                    "GroupMembershipExtension",
                ),
            ));
        }
        buf[..GROUP_MEMBERSHIP_EXT_LEN].copy_from_slice(&self.to_bytes());
        Ok(GROUP_MEMBERSHIP_EXT_LEN)
    }
}

/// One decoded Handshake Extension block (§3.2.1): `Extension Type` /
/// `Extension Length` / `Extension Contents`. Serialization writes any length,
/// so [`build_extension_block`] is the checked path for a block assembled from
/// scratch. Serialization writes any length,
/// so [`build_extension_block`] is the checked path for a block assembled from
/// scratch. Data-carrying (borrows the raw
/// contents) — decode the contents with [`Self::as_hs_ext_message`],
/// [`Self::as_key_material`], [`Self::as_stream_id`], or
/// [`Self::as_group_membership`] as appropriate for [`Self::ext_type`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct HandshakeExtensionBlock<'a> {
    /// The extension's type.
    pub ext_type: ExtensionType,
    /// The raw contents (`Extension Length * 4` bytes).
    pub contents: &'a [u8],
}

impl<'a> HandshakeExtensionBlock<'a> {
    /// Decode [`Self::contents`] as a Handshake Extension Message (§3.2.1.1)
    /// — valid for [`ExtensionType::HsReq`] / [`ExtensionType::HsRsp`].
    pub fn as_hs_ext_message(&self) -> Result<HsExtMessage> {
        HsExtMessage::parse(self.contents)
    }

    /// Decode [`Self::contents`] as a Key Material message (§3.2.2) — valid
    /// for [`ExtensionType::KmReq`] / [`ExtensionType::KmRsp`].
    pub fn as_key_material(&self) -> Result<KeyMaterial<'a>> {
        KeyMaterial::parse(self.contents)
    }

    /// Decode [`Self::contents`] as the Stream ID extension (§3.2.1.3) —
    /// valid for [`ExtensionType::Sid`].
    ///
    /// Per §3.2.1.3 "The content is stored as 32-bit little endian words":
    /// each 4-byte word of `contents` is byte-reversed before concatenation,
    /// trailing NUL padding is trimmed, and the result is validated as UTF-8.
    pub fn as_stream_id(&self) -> Result<String> {
        if !self.contents.len().is_multiple_of(HANDSHAKE_EXT_WORD_LEN) {
            return Err(Error::BufferTooShort(BufferTooShort::new(
                self.contents.len().div_ceil(HANDSHAKE_EXT_WORD_LEN) * HANDSHAKE_EXT_WORD_LEN,
                self.contents.len(),
                "stream ID extension (not a whole number of 4-byte words)",
            )));
        }
        let mut bytes = Vec::with_capacity(self.contents.len());
        for word in self.contents.chunks_exact(HANDSHAKE_EXT_WORD_LEN) {
            bytes.extend(word.iter().rev());
        }
        while bytes.last() == Some(&0u8) {
            bytes.pop();
        }
        String::from_utf8(bytes).map_err(|_| Error::InvalidStreamIdUtf8)
    }

    /// Decode [`Self::contents`] as a Group Membership Extension (§3.2.1.4) —
    /// valid for [`ExtensionType::Group`].
    pub fn as_group_membership(&self) -> Result<GroupMembershipExtension> {
        GroupMembershipExtension::parse(self.contents)
    }
}

/// Encode the Stream ID extension's 32-bit-little-endian-word storage
/// (§3.2.1.3) from a plain UTF-8 stream id string, padding with `0x00` up to
/// the next 4-byte boundary. Inverse of [`HandshakeExtensionBlock::as_stream_id`].
pub fn encode_stream_id(id: &str) -> Vec<u8> {
    let mut bytes = Vec::from(id.as_bytes());
    while bytes.len() % HANDSHAKE_EXT_WORD_LEN != 0 {
        bytes.push(0);
    }
    let mut out = Vec::with_capacity(bytes.len());
    for word in bytes.chunks_exact(HANDSHAKE_EXT_WORD_LEN) {
        out.extend(word.iter().rev());
    }
    out
}

/// Build one Handshake Extension block's raw bytes (`Extension Type` +
/// `Extension Length` + `Extension Contents`, §3.2.1) — append the result of
/// repeated calls to chain multiple blocks.
///
/// # Errors
/// [`Error::FieldOverflow`] if `contents` is not a whole number of 4-byte
/// words, or has more than `0xFFFF` such words.
pub fn build_extension_block(ext_type: ExtensionType, contents: &[u8]) -> Result<Vec<u8>> {
    whole_words(contents)?;
    let words = contents.len() / HANDSHAKE_EXT_WORD_LEN;
    let words_u16 = broadcast_core::len::fit_u16(words, "Extension Length")?;
    let mut out = Vec::with_capacity(HANDSHAKE_EXT_BLOCK_HEADER_LEN + contents.len());
    out.extend_from_slice(&ext_type.to_bits().to_be_bytes());
    out.extend_from_slice(&words_u16.to_be_bytes());
    out.extend_from_slice(contents);
    Ok(out)
}

fn whole_words(contents: &[u8]) -> Result<()> {
    if contents.len().is_multiple_of(HANDSHAKE_EXT_WORD_LEN) {
        Ok(())
    } else {
        Err(Error::InvalidField(InvalidField::new(
            "Extension Contents",
            "length must be a whole number of 4-byte words",
        )))
    }
}

/// The decoded Handshake Extension blocks (§3.2.1). Each block's contents
/// borrow the packet's cipher-independent extension section, so a parsed
/// handshake costs one decode at the edge and a hand-built one is checked when
/// it is built (see [`build_extension_block`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct HandshakeExtensions<'a>(pub Vec<HandshakeExtensionBlock<'a>>);

impl<'a> HandshakeExtensions<'a> {
    /// The blocks.
    pub fn iter(&self) -> core::slice::Iter<'_, HandshakeExtensionBlock<'a>> {
        self.0.iter()
    }

    /// Decode the extension section of a Handshake CIF, one block per
    /// `Extension Type (16) | Extension Length (16) | Extension Contents`.
    ///
    /// # Errors
    /// [`Error::BufferTooShort`] for a trailing partial block header, and
    /// [`Error::ExtensionOverrun`] for a block whose declared length runs past
    /// the bytes present.
    pub fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut rest = bytes;
        let mut blocks = Vec::with_capacity(rest.len() / HANDSHAKE_EXT_BLOCK_HEADER_LEN);
        while !rest.is_empty() {
            if rest.len() < HANDSHAKE_EXT_BLOCK_HEADER_LEN {
                return Err(Error::BufferTooShort(BufferTooShort::new(
                    HANDSHAKE_EXT_BLOCK_HEADER_LEN,
                    rest.len(),
                    "handshake extension block header",
                )));
            }
            let ext_type_bits = broadcast_core::wire::Reader::at(rest, 0).u16("ext_type_bits")?;
            let ext_len_words = broadcast_core::wire::Reader::at(rest, HS_EXT_BLOCK_LEN_OFFSET)
                .u16("ext_len_words")?;
            let ext_len_bytes = usize::from(ext_len_words) * HANDSHAKE_EXT_WORD_LEN;
            if rest.len() < HANDSHAKE_EXT_BLOCK_HEADER_LEN + ext_len_bytes {
                return Err(Error::ExtensionOverrun {
                    declared: ext_len_words,
                    remaining: rest.len() - HANDSHAKE_EXT_BLOCK_HEADER_LEN,
                });
            }
            blocks.push(HandshakeExtensionBlock {
                ext_type: ExtensionType::from_bits(ext_type_bits),
                contents: &rest[HANDSHAKE_EXT_BLOCK_HEADER_LEN
                    ..HANDSHAKE_EXT_BLOCK_HEADER_LEN + ext_len_bytes],
            });
            rest = &rest[HANDSHAKE_EXT_BLOCK_HEADER_LEN + ext_len_bytes..];
        }
        Ok(HandshakeExtensions(blocks))
    }
}

/// Handshake control packet (§3.2.1, Figure 5).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct HandshakePacket<'a> {
    /// Timestamp (§3).
    pub timestamp: SrtTimestamp,
    /// Destination Socket ID (§3).
    pub dest_socket_id: SocketId,
    /// A base protocol version number (`4` or `5`; `>5` reserved).
    pub version: u32,
    /// Block cipher family and key size (Table 2).
    pub encryption_field: EncryptionField,
    /// Message-specific extension flags/echo (Table 3, or opaque on
    /// INDUCTION).
    pub extension_field: HandshakeExtensionFlags,
    /// The sequence number of the very first data packet to be sent.
    pub initial_seq_number: u32,
    /// Typically `1500` (Ethernet MTU) or less.
    pub mtu: u32,
    /// Maximum number of data packets allowed in flight.
    pub max_flow_window_size: u32,
    /// The handshake packet type (Table 4).
    pub handshake_type: HandshakeType,
    /// The ID of the source SRT socket issuing this handshake packet.
    pub srt_socket_id: u32,
    /// Randomized value for processing the handshake.
    pub syn_cookie: u32,
    /// IPv4 or IPv6 address of the packet's sender, as 4 wire words (IPv4:
    /// only the first word is non-zero).
    pub peer_ip: [u32; PEER_IP_WORDS],
    /// The trailing Handshake Extension blocks (possibly empty).
    pub extensions: HandshakeExtensions<'a>,
}

impl<'a> HandshakePacket<'a> {
    pub(crate) fn parse_cif(
        timestamp: SrtTimestamp,
        dest_socket_id: SocketId,
        cif: &'a [u8],
    ) -> Result<Self> {
        need_in(cif, HANDSHAKE_CIF_FIXED_LEN, "handshake CIF")?;
        let version = broadcast_core::wire::Reader::at(cif, 0).u32("version")?;
        let word1 = broadcast_core::wire::Reader::at(cif, CIF_ENCRYPTION_OFFSET).u32("word1")?;
        let encryption_field = EncryptionField::from_bits((word1 >> CIF_ENCRYPTION_SHIFT) as u16);
        let extension_field = HandshakeExtensionFlags::new((word1 & CIF_EXTENSION_MASK) as u16);
        let initial_seq_number = broadcast_core::wire::Reader::at(cif, CIF_INITIAL_SEQ_OFFSET)
            .u32("initial_seq_number")?;
        let mtu = broadcast_core::wire::Reader::at(cif, CIF_MTU_OFFSET).u32("mtu")?;
        let max_flow_window_size = broadcast_core::wire::Reader::at(cif, CIF_FLOW_WINDOW_OFFSET)
            .u32("max_flow_window_size")?;
        let handshake_type = HandshakeType::from_bits(
            broadcast_core::wire::Reader::at(cif, CIF_HANDSHAKE_TYPE_OFFSET)
                .u32("HandshakeType")?,
        );
        let srt_socket_id =
            broadcast_core::wire::Reader::at(cif, CIF_SOCKET_ID_OFFSET).u32("srt_socket_id")?;
        let syn_cookie =
            broadcast_core::wire::Reader::at(cif, CIF_SYN_COOKIE_OFFSET).u32("syn_cookie")?;
        let mut peer_ip = [0u32; PEER_IP_WORDS];
        for (word, slot) in peer_ip.iter_mut().enumerate() {
            *slot =
                broadcast_core::wire::Reader::at(cif, CIF_PEER_IP_OFFSET + word * IPV4_ADDR_LEN)
                    .u32("parse_cif")?;
        }
        let extensions = HandshakeExtensions::parse(&cif[HANDSHAKE_CIF_FIXED_LEN..])?;
        Ok(HandshakePacket {
            timestamp,
            dest_socket_id,
            version,
            encryption_field,
            extension_field,
            initial_seq_number,
            mtu,
            max_flow_window_size,
            handshake_type,
            srt_socket_id,
            syn_cookie,
            peer_ip,
            extensions,
        })
    }

    pub(crate) fn cif_len(&self) -> usize {
        HANDSHAKE_CIF_FIXED_LEN
            + self
                .extensions
                .0
                .iter()
                .map(|b| HANDSHAKE_EXT_BLOCK_HEADER_LEN + b.contents.len())
                .sum::<usize>()
    }

    pub(crate) fn write_cif(&self, buf: &mut [u8]) -> Result<()> {
        let word1 = (u32::from(self.encryption_field.to_bits()) << CIF_ENCRYPTION_SHIFT)
            | u32::from(self.extension_field.0);
        put_be32(buf, 0, self.version);
        put_be32(buf, CIF_ENCRYPTION_OFFSET, word1);
        put_be32(buf, CIF_INITIAL_SEQ_OFFSET, self.initial_seq_number);
        put_be32(buf, CIF_MTU_OFFSET, self.mtu);
        put_be32(buf, CIF_FLOW_WINDOW_OFFSET, self.max_flow_window_size);
        put_be32(
            buf,
            CIF_HANDSHAKE_TYPE_OFFSET,
            self.handshake_type.to_bits(),
        );
        put_be32(buf, CIF_SOCKET_ID_OFFSET, self.srt_socket_id);
        put_be32(buf, CIF_SYN_COOKIE_OFFSET, self.syn_cookie);
        for (word, value) in self.peer_ip.iter().enumerate() {
            put_be32(buf, CIF_PEER_IP_OFFSET + word * IPV4_ADDR_LEN, *value);
        }
        let mut off = HANDSHAKE_CIF_FIXED_LEN;
        for block in &self.extensions.0 {
            whole_words(block.contents)?;
            let words = broadcast_core::len::fit_u16(
                block.contents.len() / HANDSHAKE_EXT_WORD_LEN,
                "Extension Length",
            )?;
            put_be16(buf, off, block.ext_type.to_bits());
            put_be16(buf, off + HS_EXT_BLOCK_LEN_OFFSET, words);
            off += HANDSHAKE_EXT_BLOCK_HEADER_LEN;
            buf[off..off + block.contents.len()].copy_from_slice(block.contents);
            off += block.contents.len();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::SRT_HEADER_LEN;
    use super::super::control::ControlPacket;
    use super::*;

    #[test]
    fn extension_contents_that_do_not_fill_their_words_are_refused() {
        let mut hp = sample_no_ext();
        hp.extensions.0.push(HandshakeExtensionBlock {
            ext_type: ExtensionType::Sid,
            contents: &[1, 2, 3, 4, 5],
        });
        let pkt = ControlPacket::Handshake(hp);
        let mut buf = alloc::vec![0u8; pkt.serialized_len()];
        assert!(matches!(
            pkt.serialize_into(&mut buf),
            Err(Error::InvalidField(_))
        ));
    }

    fn sample_no_ext() -> HandshakePacket<'static> {
        HandshakePacket {
            timestamp: SrtTimestamp::from_wire(111),
            dest_socket_id: SocketId::from_wire(222),
            version: 5,
            encryption_field: EncryptionField::Aes128,
            extension_field: HandshakeExtensionFlags::new(0),
            initial_seq_number: 1000,
            mtu: 1500,
            max_flow_window_size: 8192,
            handshake_type: HandshakeType::Induction,
            srt_socket_id: 0xABCD_EF01,
            syn_cookie: 0x1234_5678,
            peer_ip: [0x0A00_0001, 0, 0, 0],
            extensions: HandshakeExtensions(Vec::new()),
        }
    }

    #[test]
    fn round_trips_hand_computed_bytes_no_extensions() {
        let pkt = ControlPacket::Handshake(sample_no_ext());
        let mut buf = [0u8; 16 + HANDSHAKE_CIF_FIXED_LEN];
        let n = pkt.serialize_into(&mut buf).unwrap();
        assert_eq!(n, buf.len());
        assert_eq!(&buf[0..4], &0x8000_0000u32.to_be_bytes()); // control type 0
        assert_eq!(&buf[16..20], &5u32.to_be_bytes()); // Version
        // Extension Field is 0 (no extensions on this sample).
        let expected_word1 = u32::from(ENCRYPTION_FIELD_AES_128) << 16;
        assert_eq!(&buf[20..24], &expected_word1.to_be_bytes());
        assert_eq!(&buf[36..40], &HANDSHAKE_TYPE_INDUCTION.to_be_bytes());
        assert_eq!(ControlPacket::parse(&buf).unwrap(), pkt);
    }

    /// The TSBPD delays travel as whole milliseconds in their `u16` wire
    /// field: a sub-millisecond remainder is dropped, never rounded up into a
    /// longer peer-side buffer.
    #[test]
    fn the_tsbpd_delays_are_whole_wire_milliseconds() {
        let msg = HsExtMessage {
            srt_version: 0x0105_0000,
            srt_flags: HandshakeExtensionMessageFlags::new(0),
            receiver_tsbpd_delay: Duration::from_micros(120_999),
            sender_tsbpd_delay: Duration::from_millis(250),
        };
        let bytes = msg.to_bytes();
        assert_eq!(&bytes[8..10], &120u16.to_be_bytes());
        assert_eq!(&bytes[10..12], &250u16.to_be_bytes());
        let parsed = HsExtMessage::parse(&bytes).unwrap();
        assert_eq!(parsed.receiver_tsbpd_delay, Duration::from_millis(120));
        assert_eq!(parsed.sender_tsbpd_delay, Duration::from_millis(250));
    }

    #[test]
    fn round_trips_with_hsreq_and_sid_extensions() {
        let hs_msg = HsExtMessage {
            srt_version: 0x0105_0000,
            srt_flags: HandshakeExtensionMessageFlags::new(
                HS_MSG_FLAG_TSBPDSND | HS_MSG_FLAG_TSBPDRCV | HS_MSG_FLAG_CRYPT,
            ),
            receiver_tsbpd_delay: Duration::from_millis(120),
            sender_tsbpd_delay: Duration::from_millis(120),
        };
        let hsreq_block = build_extension_block(ExtensionType::HsReq, &hs_msg.to_bytes()).unwrap();

        let sid_contents = encode_stream_id("live/stream1");
        let sid_block = build_extension_block(ExtensionType::Sid, &sid_contents).unwrap();

        let mut ext_bytes = Vec::new();
        ext_bytes.extend_from_slice(&hsreq_block);
        ext_bytes.extend_from_slice(&sid_block);

        // The typed blocks must encode to exactly the bytes
        // `build_extension_block` produced above.
        let wire_blocks = HandshakeExtensions::parse(&ext_bytes).unwrap();
        let mut hp = sample_no_ext();
        hp.handshake_type = HandshakeType::Conclusion;
        hp.extension_field = HandshakeExtensionFlags::new(HS_EXT_FLAG_HSREQ);
        hp.extensions = wire_blocks;

        let pkt = ControlPacket::Handshake(hp.clone());
        let mut buf = alloc::vec![0u8; pkt.serialized_len()];
        pkt.serialize_into(&mut buf).unwrap();
        assert_eq!(
            &buf[SRT_HEADER_LEN + HANDSHAKE_CIF_FIXED_LEN..],
            &ext_bytes[..]
        );
        let parsed = ControlPacket::parse(&buf).unwrap();
        assert_eq!(parsed, pkt);

        if let ControlPacket::Handshake(h) = parsed {
            let blocks: Vec<_> = h.extensions.iter().collect();
            assert_eq!(blocks.len(), 2);
            assert_eq!(blocks[0].ext_type, ExtensionType::HsReq);
            assert_eq!(blocks[0].as_hs_ext_message().unwrap(), hs_msg);
            assert_eq!(blocks[1].ext_type, ExtensionType::Sid);
            assert_eq!(blocks[1].as_stream_id().unwrap(), "live/stream1");
        } else {
            panic!("expected handshake");
        }
    }

    #[test]
    fn stream_id_padding_is_trimmed() {
        // "abc" is not a multiple of 4 bytes; encode_stream_id pads with a
        // NUL, and as_stream_id must trim it back off.
        let contents = encode_stream_id("abc");
        assert_eq!(contents.len(), 4);
        let block = HandshakeExtensionBlock {
            ext_type: ExtensionType::Sid,
            contents: &contents,
        };
        assert_eq!(block.as_stream_id().unwrap(), "abc");
    }

    #[test]
    fn group_membership_extension_round_trips() {
        let g = GroupMembershipExtension {
            group_id: 42,
            group_type: GroupType::MainBackup,
            flags: GroupFlags::new(0x01),
            weight: 7,
        };
        let bytes = g.to_bytes();
        assert_eq!(GroupMembershipExtension::parse(&bytes).unwrap(), g);
        assert!(g.flags.message_number_sync());
    }

    #[test]
    fn extension_overrun_does_not_panic() {
        // Declares 0xFFFF words (huge) but supplies none.
        let bytes = [0x00, 0x05, 0xFF, 0xFF];
        assert!(matches!(
            HandshakeExtensions::parse(&bytes),
            Err(Error::ExtensionOverrun { .. })
        ));
    }

    /// The lossy-bytes shape is gone: a handshake whose extension section
    /// declares a length it does not carry is rejected by the control-packet
    /// parser, not handed out as a packet whose later walk fails.
    #[test]
    fn the_dispatcher_rejects_a_malformed_extension_section() {
        let mut hp = sample_no_ext();
        let mut buf = alloc::vec![0u8; SRT_HEADER_LEN + HANDSHAKE_CIF_FIXED_LEN];
        ControlPacket::Handshake(hp.clone())
            .serialize_into(&mut buf)
            .unwrap();
        hp.extension_field = HandshakeExtensionFlags::new(HS_EXT_FLAG_HSREQ);
        buf.extend_from_slice(&[0x00, 0x01, 0xFF, 0xFF]);
        assert!(matches!(
            ControlPacket::parse(&buf),
            Err(Error::ExtensionOverrun { .. })
        ));
    }

    #[test]
    fn truncated_extension_header_reports_available_bytes() {
        let bytes = [0x00, 0x05, 0x00];
        match HandshakeExtensions::parse(&bytes) {
            Err(Error::BufferTooShort(b)) => {
                assert_eq!(b.need, 4);
                assert_eq!(b.have, 3);
            }
            other => panic!("expected BufferTooShort, got {other:?}"),
        }
    }

    #[test]
    fn all_encryption_fields_and_types_round_trip() {
        for e in [
            EncryptionField::NoEncryption,
            EncryptionField::Aes128,
            EncryptionField::Aes192,
            EncryptionField::Aes256,
        ] {
            assert_eq!(EncryptionField::from_bits(e.to_bits()), e);
        }
        for t in [
            HandshakeType::Done,
            HandshakeType::Agreement,
            HandshakeType::Conclusion,
            HandshakeType::Wavehand,
            HandshakeType::Induction,
        ] {
            assert_eq!(HandshakeType::from_bits(t.to_bits()), t);
        }
    }

    #[test]
    fn every_flag_accessor_reads_only_its_own_bit() {
        assert!(HandshakeExtensionFlags::new(HS_EXT_FLAG_HSREQ).hsreq());
        assert!(!HandshakeExtensionFlags::new(HS_EXT_FLAG_KMREQ | HS_EXT_FLAG_CONFIG).hsreq());

        type Accessor = fn(HandshakeExtensionMessageFlags) -> bool;
        let accessors: [(u32, Accessor); 8] = [
            (
                HS_MSG_FLAG_TSBPDSND,
                HandshakeExtensionMessageFlags::tsbpdsnd,
            ),
            (
                HS_MSG_FLAG_TSBPDRCV,
                HandshakeExtensionMessageFlags::tsbpdrcv,
            ),
            (HS_MSG_FLAG_CRYPT, HandshakeExtensionMessageFlags::crypt),
            (
                HS_MSG_FLAG_TLPKTDROP,
                HandshakeExtensionMessageFlags::tlpktdrop,
            ),
            (
                HS_MSG_FLAG_PERIODICNAK,
                HandshakeExtensionMessageFlags::periodicnak,
            ),
            (
                HS_MSG_FLAG_REXMITFLG,
                HandshakeExtensionMessageFlags::rexmitflg,
            ),
            (HS_MSG_FLAG_STREAM, HandshakeExtensionMessageFlags::stream),
            (
                HS_MSG_FLAG_PACKET_FILTER,
                HandshakeExtensionMessageFlags::packet_filter,
            ),
        ];
        for (i, (bit, accessor)) in accessors.iter().enumerate() {
            assert_eq!(*bit, 1 << i, "Table 6 assigns bit {i}");
            for (j, (_, other)) in accessors.iter().enumerate() {
                assert_eq!(
                    other(HandshakeExtensionMessageFlags::new(*bit)),
                    i == j,
                    "flag {i} read by accessor {j}"
                );
            }
            assert!(!accessor(HandshakeExtensionMessageFlags::new(!*bit)));
            assert!(accessor(HandshakeExtensionMessageFlags::new(u32::MAX)));
        }
    }
}

#[cfg(test)]
mod enum_tests {
    use super::*;

    #[test]
    fn every_encryption_field_round_trips_its_table_2_wire_value() {
        for (field, value) in [
            (EncryptionField::NoEncryption, 0u16),
            (EncryptionField::Aes128, 2),
            (EncryptionField::Aes192, 3),
            (EncryptionField::Aes256, 4),
        ] {
            assert_eq!(field.to_bits(), value, "{}", field.name());
            assert_eq!(EncryptionField::from_bits(value), field);
        }
        // 1 is not assigned by Table 2.
        assert_eq!(EncryptionField::from_bits(1), EncryptionField::Reserved(1));
    }

    #[test]
    fn every_handshake_type_round_trips_its_table_4_wire_value() {
        for (ty, value) in [
            (HandshakeType::Done, 0xFFFF_FFFD),
            (HandshakeType::Agreement, 0xFFFF_FFFE),
            (HandshakeType::Conclusion, 0xFFFF_FFFF),
            (HandshakeType::Wavehand, 0x0000_0000),
            (HandshakeType::Induction, 0x0000_0001),
        ] {
            assert_eq!(ty.to_bits(), value, "{}", ty.name());
            assert_eq!(HandshakeType::from_bits(value), ty);
        }
        assert_eq!(
            HandshakeType::from_bits(2),
            HandshakeType::Reserved(2),
            "2 is not assigned by Table 4"
        );
    }
}
