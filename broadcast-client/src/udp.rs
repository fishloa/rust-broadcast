//! Datagram-socket vocabulary shared by the UDP, RTP and SRT sources: how the host binds a
//! socket, the multicast join it performs, the reorder settings and the counters a session keeps.

use alloc::string::String;
use core::time::Duration;

use broadcast_net::net::UdpOptions;

/// UDP and RTP source settings ([`crate::Config::udp`]).
///
/// The host applies the socket-level settings ([`UdpOptions`]: `SO_RCVBUF`, the multicast
/// interface, the source-specific join) when it executes [`crate::Action::UdpBind`]; the session
/// only decides them. A live multicast feed of a few Mbit/s overruns the usual 200 KB receive
/// buffer during a decoder hiccup, so `options.recv_buffer_bytes` is worth setting.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UdpConfig {
    /// The socket options for the bind, the multicast join included. The session fills in the
    /// join's group from the URL; a join set here is only valid for a multicast URL.
    pub options: UdpOptions,
    /// RTP only: an out-of-band SDP (RFC 4566) describing the streams, which switches an `rtp://`
    /// session from MPEG-2 transport stream (payload type 33) to the H.264 (RFC 6184) and AAC
    /// (RFC 3640) streams the SDP declares, played by RTP payload type. The tracks are announced
    /// before the first packet. Not valid for a `udp://` URL; the reorder settings do not apply to an
    /// SDP session.
    pub sdp: Option<String>,
    /// RTP only: most packets the reorder buffer holds while it waits for a missing one.
    pub reorder_packets: usize,
    /// RTP only: most bytes the reorder buffer holds while it waits for a missing one, whatever
    /// [`UdpConfig::reorder_packets`] allows. The sender chooses a payload's size (any multiple
    /// of a TS packet), so the packet window alone bounds the buffer only in packets: reaching
    /// this many bytes gives up on every held packet, counts the gaps lost and delivers the
    /// packet that would have overrun the budget.
    pub reorder_bytes: usize,
    /// RTP only: longest a held packet waits for the missing one before the gap is counted lost.
    pub reorder_wait: Duration,
    /// RTP only: when a source of another SSRC takes over, and how much is held of such sources
    /// until then ([`rtp_packet::source`]). An SDP session takes
    /// [`transmux::RtpStreamLimits::source`] instead.
    pub source: rtp_packet::SourceLimits,
}

/// Largest [`UdpConfig::reorder_packets`]: the window must stay well inside the signed half of
/// the 16-bit RTP sequence space so "ahead" and "behind" are never ambiguous.
pub const MAX_REORDER_PACKETS: usize = 8_192;
/// The probation of the [`UdpConfig::source`] presets: RTP packets a new SSRC sends before the
/// session adopts it. Until then they are held and counted [`DatagramStats::late`], so one datagram
/// from a host that guessed a sequence number cannot clear the reorder buffer, reset the playout
/// timeline and queue an [`crate::Event::Discontinuity`]; those delivered when it is adopted are
/// taken off that count again.
pub const SSRC_PROBATION: u8 = 3;

impl UdpConfig {
    /// A configuration for a bind with the caller's socket `options` and `reorder` bounds and no
    /// SDP, for the profile `reorder` was built for.
    #[must_use]
    pub fn new(options: UdpOptions, reorder: crate::bounds::UdpReorderLimits) -> Self {
        Self {
            options,
            sdp: None,
            reorder_packets: reorder.reorder_packets,
            reorder_bytes: reorder.reorder_bytes,
            reorder_wait: reorder.reorder_wait,
            source: reorder.source,
        }
    }

    pub(crate) fn validate(&self) -> Result<(), crate::Error> {
        use crate::error::ConfigField;
        let invalid = |field| Err(crate::Error::InvalidConfig(field));
        if self.reorder_packets == 0 || self.reorder_packets > MAX_REORDER_PACKETS {
            return invalid(ConfigField::UdpReorderPackets);
        }
        if self.reorder_bytes == 0 {
            return invalid(ConfigField::UdpReorderBytes);
        }
        if self.reorder_wait.is_zero() {
            return invalid(ConfigField::UdpReorderWait);
        }
        Ok(())
    }
}

/// What the host does with the datagram socket named by [`crate::Action::UdpBind`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UdpMode {
    /// Bind `host:port` locally and receive datagrams sent to it; join the group when
    /// the bind's [`broadcast_net::net::UdpOptions::join`] is set. The datagram's sender is of no
    /// interest.
    Receive,
    /// Open a socket connected to `host:port` (resolve the name first), so that
    /// [`crate::Action::Send`] writes one datagram to that peer and only that peer's datagrams are
    /// received.
    Connect,
}

impl UdpMode {
    /// Short label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Receive => "receive",
            Self::Connect => "connect",
        }
    }
}

broadcast_core::impl_spec_display!(UdpMode);

/// Datagram counters of a UDP, RTP or SRT session ([`crate::Session::datagram_stats`]). They
/// accumulate over the life of the session, reconnects included.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DatagramStats {
    /// Datagrams handed to the session by `on_data`.
    pub datagrams: u64,
    /// Datagrams dropped whole because they were not TS (a length that is not a multiple of 188,
    /// a missing sync byte), not RTP, or not RTP payload type 33.
    pub malformed: u64,
    /// RTP packets, or SRT packets, given up on as lost.
    pub lost: u64,
    /// RTP packets that arrived out of order and were put back in place.
    pub reordered: u64,
    /// Duplicate packets dropped.
    pub duplicates: u64,
    /// Packets that arrived after their slot had been given up on, behind the delivery point, or
    /// from an SSRC that is not followed, unless it is adopted and they are delivered.
    pub late: u64,
    /// SRT packets dropped because they were encrypted under a key the session does not hold.
    pub undecryptable: u64,
    /// Times the sequence space was restarted by a new SSRC or a backward jump beyond the window.
    pub resyncs: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn the_modes_are_their_names() {
        for (mode, label) in [(UdpMode::Receive, "receive"), (UdpMode::Connect, "connect")] {
            assert_eq!(mode.name(), label);
            assert_eq!(mode.to_string(), label);
        }
    }
}
