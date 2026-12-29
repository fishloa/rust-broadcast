//! RTCP control packets (RFC 3550 §6): SR/RR/SDES/BYE/APP and the §6.1
//! compound packet. Absorbed from the former `rtcp-packet` crate.

mod error;
mod packet;

pub use error::{Error, PaddingCountError, Result};
pub use packet::{
    APP_NAME_LEN, App, BLP_BIT_WIDTH, Bye, CommonHeader, CompoundPacket, FMT_GENERIC_NACK, FMT_PLI,
    GenericNack, LenientCompound, NACK_FCI_LEN, NackFci, OtherFeedback, OtherPayloadFeedback,
    PLI_LEN, PT_APP, PT_BYE, PT_PSFB, PT_RECEIVER_REPORT, PT_RTPFB, PT_SENDER_REPORT,
    PT_SOURCE_DESCRIPTION, PayloadFeedback, PictureLossIndication, REPORT_BLOCK_LEN,
    RTCP_HEADER_LEN, RTCP_VERSION, ReceiverReport, ReportBlock, RtcpPacket, RtcpPacketType,
    RtcpPadding, SDES_CNAME, SDES_EMAIL, SDES_LOC, SDES_NAME, SDES_NOTE, SDES_PHONE, SDES_PRIV,
    SDES_TOOL, SdesChunk, SdesItem, SdesItemType, SenderReport, SourceDescription, SubPacket,
    SubPackets, TransportFeedback, WORD_LEN, padding_count, write_sub_packet,
};
