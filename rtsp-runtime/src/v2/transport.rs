//! The `Transport` header (RFC 7826 §18.54) for RTP over UDP or interleaved in the RTSP connection
//! (App. C.1.1 to C.1.3, C.2.1).

use core::fmt;
use core::net::{Ipv4Addr, Ipv6Addr};
use core::num::NonZeroU32;

use super::reader::{HeaderFault, Reader, header_value, quote_fault, quoted, set_once, write_list};
use crate::rfc2326_lex::is_token;
use crate::rfc2326_lex::scan;
use crate::rfc2326_lex::{LIST_SEP, PARAM_SEP, RANGE_SEP, SLASH, VALUE_SEP};

const PROTOCOL: &str = "RTP";
const TCP: &str = "TCP";
const UDP: &str = "UDP";
const UNICAST: &str = "unicast";
const MULTICAST: &str = "multicast";
const INTERLEAVED: &str = "interleaved";
const DEST_ADDR: &str = "dest_addr";
const SRC_ADDR: &str = "src_addr";
const TTL: &str = "ttl";
const LAYERS: &str = "layers";
const SSRC: &str = "ssrc";
const MODE: &str = "mode";
const PLAY: &str = "PLAY";
const RTCP_MUX: &str = "RTCP-mux";
const PARAMETER_NAMES: [&str; 10] = [
    UNICAST,
    MULTICAST,
    INTERLEAVED,
    DEST_ADDR,
    SRC_ADDR,
    TTL,
    LAYERS,
    SSRC,
    MODE,
    RTCP_MUX,
];

const PORT_SEP: char = ':';
const IPV6_OPEN: char = '[';
const IPV6_CLOSE: char = ']';
/// `channel = 1*3DIGIT` and `ttl = 1*3DIGIT`, both 0 to 255 (RFC 7826 §20.2.3).
const OCTET_DIGITS: usize = 3;
/// The digits of the largest port, 65535.
const PORT_DIGITS: usize = 5;
/// The digits of the largest layer count this crate holds, `u32::MAX`.
const LAYERS_DIGITS: usize = 10;

/// The RTP profiles this crate implements (RFC 7826 App. C.1.1, C.1.3).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RtpProfile {
    /// RFC 3551.
    Avp,
    /// RFC 4585: RTCP feedback.
    Avpf,
}

impl RtpProfile {
    /// The token on the wire.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Avp => "AVP",
            Self::Avpf => "AVPF",
        }
    }
}

broadcast_core::impl_spec_display!(RtpProfile);

/// Unicast or multicast; every specification names one (RFC 7826 §18.54).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Delivery {
    /// To one receiver.
    Unicast,
    /// To a group.
    Multicast,
}

impl Delivery {
    /// The token on the wire.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Unicast => UNICAST,
            Self::Multicast => MULTICAST,
        }
    }
}

broadcast_core::impl_spec_display!(Delivery);

/// A registered name (RFC 3986 §3.2.2), in lower case because it compares without case.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HostName(String);

impl HostName {
    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The host of an [`Address`] (RFC 3986 §3.2.2).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Host {
    /// An IPv4 address.
    V4(Ipv4Addr),
    /// An IPv6 address, written in brackets.
    V6(Ipv6Addr),
    /// A name, built with `Host::try_from`.
    #[non_exhaustive]
    Name(HostName),
}

impl Host {
    /// A short label for the form.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::V4(_) => "IPv4 address",
            Self::V6(_) => "IPv6 address",
            Self::Name(_) => "registered name",
        }
    }
}

impl TryFrom<&str> for Host {
    type Error = HeaderFault;

    fn try_from(text: &str) -> Result<Self, HeaderFault> {
        const SYNTAX: HeaderFault = HeaderFault::Syntax("host");
        if let Some(literal) = text.strip_prefix(IPV6_OPEN) {
            return literal
                .strip_suffix(IPV6_CLOSE)
                .and_then(|address| address.parse().ok())
                .map(Self::V6)
                .ok_or(SYNTAX);
        }
        if let Ok(address) = text.parse() {
            return Ok(Self::V4(address));
        }
        if !scan::is_reg_name(text) {
            return Err(SYNTAX);
        }
        Ok(Self::Name(HostName(text.to_ascii_lowercase())))
    }
}

impl From<core::net::IpAddr> for Host {
    fn from(address: core::net::IpAddr) -> Self {
        match address {
            core::net::IpAddr::V4(address) => Self::V4(address),
            core::net::IpAddr::V6(address) => Self::V6(address),
        }
    }
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::V4(address) => write!(f, "{address}"),
            Self::V6(address) => write!(f, "{IPV6_OPEN}{address}{IPV6_CLOSE}"),
            Self::Name(name) => f.write_str(&name.0),
        }
    }
}

/// One address of `dest_addr` or `src_addr`: a port, and the host unless it is the peer of the RTSP
/// connection. RTP needs the port (RFC 7826 App. C.1.2), so a host alone cannot be built.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Address {
    host: Option<Host>,
    port: u16,
}

impl Address {
    /// `host:port`.
    #[must_use]
    pub const fn new(host: Host, port: u16) -> Self {
        Self {
            host: Some(host),
            port,
        }
    }

    /// `:port`.
    #[must_use]
    pub const fn port_only(port: u16) -> Self {
        Self { host: None, port }
    }

    /// The host, when it is given.
    #[must_use]
    pub const fn host(&self) -> Option<&Host> {
        self.host.as_ref()
    }

    /// The port.
    #[must_use]
    pub const fn port(&self) -> u16 {
        self.port
    }

    fn read(text: &str) -> Result<Self, HeaderFault> {
        let (host, port) = match text.rsplit_once(PORT_SEP) {
            Some((host, port)) if !port.contains(IPV6_CLOSE) => (host, Some(port)),
            _ => (text, None),
        };
        let host = match host {
            "" => None,
            host => {
                let host = Host::try_from(host);
                Some(host.map_err(|_| HeaderFault::NotUnderstood("address format"))?)
            }
        };
        let port = port.ok_or(HeaderFault::Missing("port"))?;
        let port = scan::number(port, PORT_DIGITS).ok_or(HeaderFault::Syntax("port"))?;
        let port = u16::try_from(port).map_err(|_| HeaderFault::OutOfRange("port"))?;
        Ok(Self { host, port })
    }
}

impl From<core::net::SocketAddr> for Address {
    /// An IPv6 flow label or scope is not part of a host in a URI, and is left out.
    fn from(address: core::net::SocketAddr) -> Self {
        Self::new(address.ip().into(), address.port())
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(host) = &self.host {
            write!(f, "{host}")?;
        }
        write!(f, "{PORT_SEP}{}", self.port)
    }
}

/// The addresses of one direction: RTP first, then RTCP if it has its own (RFC 7826 App. C.1.2).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AddressPair {
    rtp: Address,
    rtcp: Option<Address>,
}

impl AddressPair {
    /// One address, for RTP with RTCP multiplexed or not used.
    #[must_use]
    pub const fn single(rtp: Address) -> Self {
        Self { rtp, rtcp: None }
    }

    /// One address each.
    #[must_use]
    pub const fn new(rtp: Address, rtcp: Address) -> Self {
        Self {
            rtp,
            rtcp: Some(rtcp),
        }
    }

    /// The address for RTP.
    #[must_use]
    pub const fn rtp(&self) -> &Address {
        &self.rtp
    }

    /// The address for RTCP, unless it is multiplexed.
    #[must_use]
    pub const fn rtcp(&self) -> Option<&Address> {
        self.rtcp.as_ref()
    }

    fn read(text: &str, what: &'static str) -> Result<Self, HeaderFault> {
        let mut addresses = scan::split_list(text, SLASH)
            .into_iter()
            .map(|address| Address::read(&quoted(address, what)?));
        let rtp = addresses.next().ok_or(HeaderFault::Syntax(what))??;
        let rtcp = addresses.next().transpose()?;
        match addresses.next() {
            None => Ok(Self { rtp, rtcp }),
            Some(_) => Err(HeaderFault::OutOfRange(what)),
        }
    }
}

impl fmt::Display for AddressPair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\"{}\"", self.rtp)?;
        match &self.rtcp {
            Some(rtcp) => write!(f, "{SLASH}\"{rtcp}\""),
            None => Ok(()),
        }
    }
}

/// The `$` channels of an interleaved stream (RFC 7826 §14).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InterleavedChannels {
    rtp: u8,
    rtcp: Option<u8>,
}

impl InterleavedChannels {
    /// One channel, for RTP with RTCP multiplexed or not used.
    #[must_use]
    pub const fn single(rtp: u8) -> Self {
        Self { rtp, rtcp: None }
    }

    /// One channel each. The header writes them as an interval, so RTCP has the higher one.
    ///
    /// # Errors
    /// [`HeaderFault::OutOfRange`] when `rtcp` is not above `rtp`.
    pub const fn new(rtp: u8, rtcp: u8) -> Result<Self, HeaderFault> {
        if rtcp <= rtp {
            return Err(HeaderFault::OutOfRange(INTERLEAVED));
        }
        Ok(Self {
            rtp,
            rtcp: Some(rtcp),
        })
    }

    /// The channel of RTP.
    #[must_use]
    pub const fn rtp(self) -> u8 {
        self.rtp
    }

    /// The channel of RTCP, unless it is multiplexed.
    #[must_use]
    pub const fn rtcp(self) -> Option<u8> {
        self.rtcp
    }

    fn read(text: &str) -> Result<Self, HeaderFault> {
        match scan::halves(text, RANGE_SEP) {
            Some((rtp, rtcp)) => Self::new(octet(rtp, INTERLEAVED)?, octet(rtcp, INTERLEAVED)?),
            None => octet(text, INTERLEAVED).map(Self::single),
        }
    }
}

impl fmt::Display for InterleavedChannels {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.rtp)?;
        match self.rtcp {
            Some(rtcp) => write!(f, "{RANGE_SEP}{rtcp}"),
            None => Ok(()),
        }
    }
}

fn octet(text: &str, what: &'static str) -> Result<u8, HeaderFault> {
    let value = scan::number(text, OCTET_DIGITS).ok_or(HeaderFault::Syntax(what))?;
    u8::try_from(value).map_err(|_| HeaderFault::OutOfRange(what))
}

/// Where the media goes. Channels and addresses exclude each other (RFC 7826 App. C.1.1).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Route {
    /// Inside the RTSP connection.
    Interleaved(InterleavedChannels),
    /// Over UDP. Without a destination the media goes to the peer of the RTSP connection.
    #[non_exhaustive]
    Udp {
        /// `dest_addr`.
        dest: Option<AddressPair>,
        /// `src_addr`.
        src: Option<AddressPair>,
    },
}

impl Route {
    /// The lower transport on the wire.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Interleaved(_) => TCP,
            Self::Udp { .. } => UDP,
        }
    }
}

broadcast_core::impl_spec_display!(Route);

/// One understood transport specification for RTP playback. `mode` is not a field: `PLAY`, the
/// default, is the only value RFC 7826 defines, so it is checked when read and not written.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TransportSpec {
    profile: RtpProfile,
    delivery: Delivery,
    route: Route,
    ttl: Option<u8>,
    layers: Option<NonZeroU32>,
    ssrc: Vec<u32>,
    rtcp_mux: bool,
}

impl TransportSpec {
    /// Interleaved in the RTSP connection.
    #[must_use]
    pub const fn interleaved(profile: RtpProfile, channels: InterleavedChannels) -> Self {
        Self::bare(profile, Delivery::Unicast, Route::Interleaved(channels))
    }

    /// Unicast over UDP to `dest`, or to the peer of the RTSP connection.
    #[must_use]
    pub const fn unicast(profile: RtpProfile, dest: Option<AddressPair>) -> Self {
        Self::bare(profile, Delivery::Unicast, Route::Udp { dest, src: None })
    }

    /// Multicast over UDP to the group `dest`.
    #[must_use]
    pub const fn multicast(profile: RtpProfile, dest: Option<AddressPair>) -> Self {
        Self::bare(profile, Delivery::Multicast, Route::Udp { dest, src: None })
    }

    const fn bare(profile: RtpProfile, delivery: Delivery, route: Route) -> Self {
        Self {
            profile,
            delivery,
            route,
            ttl: None,
            layers: None,
            ssrc: Vec::new(),
            rtcp_mux: false,
        }
    }

    /// The same specification with the server's own addresses.
    ///
    /// # Errors
    /// [`HeaderFault::Conflict`] when the media is interleaved.
    pub fn with_src(mut self, addresses: AddressPair) -> Result<Self, HeaderFault> {
        match &mut self.route {
            Route::Udp { src, .. } => *src = Some(addresses),
            Route::Interleaved(_) => return Err(HeaderFault::Conflict(SRC_ADDR)),
        }
        Ok(self)
    }

    /// The same specification with the time-to-live of an IPv4 group.
    ///
    /// # Errors
    /// [`HeaderFault::Conflict`] for unicast.
    pub fn with_ttl(mut self, ttl: u8) -> Result<Self, HeaderFault> {
        self.ttl = Some(self.only_multicast(ttl, TTL)?);
        Ok(self)
    }

    /// The same specification with the number of multicast layers.
    ///
    /// # Errors
    /// [`HeaderFault::Conflict`] for unicast.
    pub fn with_layers(mut self, layers: NonZeroU32) -> Result<Self, HeaderFault> {
        self.layers = Some(self.only_multicast(layers, LAYERS)?);
        Ok(self)
    }

    fn only_multicast<T>(&self, value: T, what: &'static str) -> Result<T, HeaderFault> {
        match self.delivery {
            Delivery::Multicast => Ok(value),
            Delivery::Unicast => Err(HeaderFault::Conflict(what)),
        }
    }

    /// The same specification with the SSRCs the server uses. Only a response may have them.
    #[must_use]
    pub fn with_ssrc(mut self, ssrc: impl IntoIterator<Item = u32>) -> Self {
        self.ssrc = ssrc.into_iter().collect();
        self
    }

    /// The same specification with RTP and RTCP on one flow (App. C.1.6.4).
    #[must_use]
    pub fn with_rtcp_mux(mut self) -> Self {
        self.rtcp_mux = true;
        self
    }

    /// The RTP profile.
    #[must_use]
    pub const fn profile(&self) -> RtpProfile {
        self.profile
    }

    /// Unicast or multicast.
    #[must_use]
    pub const fn delivery(&self) -> Delivery {
        self.delivery
    }

    /// Where the media goes.
    #[must_use]
    pub const fn route(&self) -> &Route {
        &self.route
    }

    /// The time-to-live of a multicast group.
    #[must_use]
    pub const fn ttl(&self) -> Option<u8> {
        self.ttl
    }

    /// The number of multicast layers; one when it is not given.
    #[must_use]
    pub const fn layers(&self) -> Option<NonZeroU32> {
        self.layers
    }

    /// The SSRCs the server uses, if it says.
    #[must_use]
    pub fn ssrc(&self) -> &[u32] {
        &self.ssrc
    }

    /// Whether RTP and RTCP share one flow.
    #[must_use]
    pub const fn rtcp_mux(&self) -> bool {
        self.rtcp_mux
    }
}

impl fmt::Display for TransportSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            profile,
            delivery,
            route,
            ttl,
            layers,
            ssrc,
            rtcp_mux,
        } = self;
        write!(
            f,
            "{PROTOCOL}{SLASH}{profile}{SLASH}{route}{PARAM_SEP}{delivery}"
        )?;
        match route {
            Route::Interleaved(channels) => {
                write!(f, "{PARAM_SEP}{INTERLEAVED}{VALUE_SEP}{channels}")?;
            }
            Route::Udp { dest, src } => {
                if let Some(dest) = dest {
                    write!(f, "{PARAM_SEP}{DEST_ADDR}{VALUE_SEP}{dest}")?;
                }
                if let Some(src) = src {
                    write!(f, "{PARAM_SEP}{SRC_ADDR}{VALUE_SEP}{src}")?;
                }
            }
        }
        if let Some(ttl) = ttl {
            write!(f, "{PARAM_SEP}{TTL}{VALUE_SEP}{ttl}")?;
        }
        if let Some(layers) = layers {
            write!(f, "{PARAM_SEP}{LAYERS}{VALUE_SEP}{layers}")?;
        }
        for (index, ssrc) in ssrc.iter().enumerate() {
            if index == 0 {
                write!(f, "{PARAM_SEP}{SSRC}{VALUE_SEP}{ssrc:08X}")?;
            } else {
                write!(f, "{SLASH}{ssrc:08X}")?;
            }
        }
        if *rtcp_mux {
            write!(f, "{PARAM_SEP}{RTCP_MUX}")?;
        }
        Ok(())
    }
}

/// What a reader does with a broken or unknown parameter: a request's specification is dropped
/// whole, because the client offers others; a response has only the one, so it keeps the rest.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Offer,
    Answer,
}

/// The parameters of one specification as they are met.
#[derive(Default)]
struct Draft {
    delivery: Option<Delivery>,
    channels: Option<InterleavedChannels>,
    dest: Option<AddressPair>,
    src: Option<AddressPair>,
    ttl: Option<u8>,
    layers: Option<NonZeroU32>,
    ssrc: Option<Vec<u32>>,
    mode: Option<()>,
    rtcp_mux: Option<()>,
}

impl Draft {
    fn set(&mut self, parameter: &str, cx: &mut Reader<'_>) -> Result<(), HeaderFault> {
        let (name, value) = split_parameter(parameter)?;
        let Some(name) = PARAMETER_NAMES
            .into_iter()
            .find(|known| known.eq_ignore_ascii_case(name))
        else {
            return Err(HeaderFault::NotUnderstood("transport parameter"));
        };
        let syntax = HeaderFault::Syntax(name);
        if matches!(name, UNICAST | MULTICAST | RTCP_MUX) != value.is_none() {
            return Err(syntax);
        }
        let value = value.unwrap_or_default();
        match name {
            UNICAST => set_once(&mut self.delivery, Delivery::Unicast, "delivery"),
            MULTICAST => set_once(&mut self.delivery, Delivery::Multicast, "delivery"),
            RTCP_MUX => set_once(&mut self.rtcp_mux, (), name),
            INTERLEAVED => set_once(&mut self.channels, InterleavedChannels::read(value)?, name),
            DEST_ADDR => set_once(&mut self.dest, AddressPair::read(value, name)?, name),
            SRC_ADDR => set_once(&mut self.src, AddressPair::read(value, name)?, name),
            TTL => set_once(&mut self.ttl, octet(value, name)?, name),
            LAYERS => {
                let layers = scan::number(value, LAYERS_DIGITS).ok_or(syntax)?;
                let layers = u32::try_from(layers).ok().and_then(NonZeroU32::new);
                let layers = layers.ok_or(HeaderFault::OutOfRange(name))?;
                set_once(&mut self.layers, layers, name)
            }
            SSRC => {
                let sources = cx.parameters(value, SLASH)?;
                let sources = sources
                    .into_iter()
                    .map(|source| scan::ssrc(source).ok_or(syntax));
                let sources = sources.collect::<Result<Vec<_>, _>>()?;
                if sources.is_empty() {
                    return Err(syntax);
                }
                set_once(&mut self.ssrc, sources, name)
            }
            _ => {
                read_mode(value)?;
                set_once(&mut self.mode, (), name)
            }
        }
    }
}

/// The name and value of one parameter whose quoted-strings are complete, whatever it means.
fn split_parameter(parameter: &str) -> Result<(&str, Option<&str>), HeaderFault> {
    const WHAT: &str = "transport parameter";
    let (name, value) = scan::name_value(parameter).ok_or(HeaderFault::Syntax(WHAT))?;
    for part in value
        .map(|value| scan::split_list(value, SLASH))
        .iter()
        .flatten()
    {
        scan::check_quotes(part).map_err(|fault| quote_fault(fault, WHAT))?;
    }
    Ok((name, value))
}

fn read_mode(value: &str) -> Result<(), HeaderFault> {
    let modes = quoted(value, MODE)?;
    let modes = scan::split_list(&modes, LIST_SEP);
    if !modes.iter().all(|mode| is_token(mode)) {
        return Err(HeaderFault::Syntax(MODE));
    }
    if !modes.iter().all(|mode| mode.eq_ignore_ascii_case(PLAY)) {
        return Err(HeaderFault::NotUnderstood(MODE));
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LowerTransport {
    Tcp,
    Udp,
}

/// `transport-id`, in which no white space is allowed (RFC 7826 §20.2.3).
fn read_id(id: &str) -> Result<(RtpProfile, LowerTransport), HeaderFault> {
    let parts: Vec<_> = id.split(SLASH).collect();
    if !parts.iter().all(|part| is_token(part)) {
        return Err(HeaderFault::Syntax("transport-id"));
    }
    let (protocol, profile, lower) = match parts.as_slice() {
        [protocol, profile] => (protocol, profile, UDP),
        [protocol, profile, lower] => (protocol, profile, *lower),
        _ => return Err(HeaderFault::NotUnderstood("transport protocol")),
    };
    if !protocol.eq_ignore_ascii_case(PROTOCOL) {
        return Err(HeaderFault::NotUnderstood("transport protocol"));
    }
    let profile = [RtpProfile::Avp, RtpProfile::Avpf]
        .into_iter()
        .find(|known| known.name().eq_ignore_ascii_case(profile))
        .ok_or(HeaderFault::NotUnderstood("RTP profile"))?;
    if lower.eq_ignore_ascii_case(TCP) {
        Ok((profile, LowerTransport::Tcp))
    } else if lower.eq_ignore_ascii_case(UDP) {
        Ok((profile, LowerTransport::Udp))
    } else {
        Err(HeaderFault::NotUnderstood("lower transport"))
    }
}

impl TransportSpec {
    /// A specification that is broken is an error before one that is only not understood: the
    /// RFC has a receiver ignore the second and says nothing for the first.
    fn read_spec(text: &str, role: Role, cx: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        let mut parameters = cx.parameters(text, PARAM_SEP)?.into_iter();
        let id = read_id(parameters.next().ok_or(HeaderFault::Empty)?);
        if let Err(fault @ HeaderFault::Syntax(_)) = id {
            return Err(fault);
        }
        let mut draft = Draft::default();
        let mut not_understood = None;
        for parameter in parameters {
            let fault = match id {
                Ok(_) => draft.set(parameter, cx).err(),
                Err(_) => split_parameter(parameter).err(),
            };
            match fault {
                None => {}
                Some(fault) if role == Role::Answer => cx.leave_out(fault)?,
                Some(fault @ HeaderFault::NotUnderstood(_)) => {
                    not_understood = not_understood.or(Some(fault));
                }
                Some(fault) => return Err(fault),
            }
        }
        let (profile, lower) = id?;
        let spec = Self::assemble(profile, lower, draft, role, cx)?;
        match not_understood {
            Some(fault) => Err(fault),
            None => Ok(spec),
        }
    }

    fn assemble(
        profile: RtpProfile,
        lower: LowerTransport,
        draft: Draft,
        role: Role,
        cx: &mut Reader<'_>,
    ) -> Result<Self, HeaderFault> {
        let mut drop_part = |fault| match role {
            Role::Offer => Err(fault),
            Role::Answer => cx.leave_out(fault),
        };
        let mut spec = match draft.channels {
            Some(channels) => {
                if lower == LowerTransport::Udp {
                    drop_part(HeaderFault::Conflict("lower transport"))?;
                }
                match draft.delivery {
                    Some(Delivery::Unicast) => {}
                    Some(Delivery::Multicast) => return Err(HeaderFault::Conflict(MULTICAST)),
                    None => drop_part(HeaderFault::Missing("delivery"))?,
                }
                if draft.dest.is_some() {
                    drop_part(HeaderFault::Conflict(DEST_ADDR))?;
                }
                if draft.src.is_some() {
                    drop_part(HeaderFault::Conflict(SRC_ADDR))?;
                }
                Self::interleaved(profile, channels)
            }
            None if lower == LowerTransport::Tcp => {
                return Err(HeaderFault::NotUnderstood(
                    "RTP over its own TCP connection",
                ));
            }
            None => {
                let delivery = draft.delivery.ok_or(HeaderFault::Missing("delivery"))?;
                let route = Route::Udp {
                    dest: draft.dest,
                    src: draft.src,
                };
                Self::bare(profile, delivery, route)
            }
        };
        if draft.ttl.is_some() || draft.layers.is_some() {
            if spec.delivery == Delivery::Multicast {
                spec.ttl = draft.ttl;
                spec.layers = draft.layers;
            } else {
                drop_part(HeaderFault::Conflict(MULTICAST))?;
            }
        }
        spec.ssrc = draft.ssrc.unwrap_or_default();
        spec.rtcp_mux = draft.rtcp_mux.is_some();
        if role == Role::Offer && !spec.ssrc.is_empty() {
            cx.ignore(HeaderFault::NotUnderstood(SSRC));
            spec.ssrc.clear();
        }
        Ok(spec)
    }
}

/// A specification of an offer that is not used, as received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoredSpec {
    raw: String,
    reason: HeaderFault,
}

impl IgnoredSpec {
    /// The text as received, with continuation lines joined.
    #[must_use]
    pub fn raw(&self) -> &str {
        &self.raw
    }

    /// Why it is not used: [`HeaderFault::NotUnderstood`] for what RFC 7826 allows and this crate
    /// does not implement, anything else for a broken specification.
    #[must_use]
    pub const fn reason(&self) -> HeaderFault {
        self.reason
    }
}

/// One specification of a [`TransportOffer`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfferEntry {
    /// One that can be answered.
    Understood(TransportSpec),
    /// One that §18.54 has the receiver ignore.
    Ignored(IgnoredSpec),
}

impl OfferEntry {
    /// A short label for the form.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Understood(_) => "understood",
            Self::Ignored(_) => "ignored",
        }
    }
}

impl fmt::Display for OfferEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Understood(spec) => write!(f, "{spec}"),
            Self::Ignored(ignored) => f.write_str(&ignored.raw),
        }
    }
}

/// The `Transport` header of a SETUP request (RFC 7826 §18.54): what the client can use, the
/// preferred one first. A received `ssrc` is dropped with a report, since a request must not have
/// one and the server ignores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportOffer(Vec<OfferEntry>);

impl TransportOffer {
    /// An offer of `specs`, the preferred one first.
    ///
    /// # Errors
    /// [`HeaderFault::Empty`] for no specification, [`HeaderFault::Conflict`] for one that names an
    /// SSRC.
    pub fn new(specs: impl IntoIterator<Item = TransportSpec>) -> Result<Self, HeaderFault> {
        let entries: Vec<_> = specs.into_iter().map(OfferEntry::Understood).collect();
        if entries.is_empty() {
            return Err(HeaderFault::Empty);
        }
        let offer = Self(entries);
        if offer.understood().any(|spec| !spec.ssrc.is_empty()) {
            return Err(HeaderFault::Conflict(SSRC));
        }
        Ok(offer)
    }

    /// Every specification, in order.
    #[must_use]
    pub fn entries(&self) -> &[OfferEntry] {
        &self.0
    }

    /// The specifications that can be answered, in order. A server with none answers 461.
    pub fn understood(&self) -> impl Iterator<Item = &TransportSpec> {
        self.0.iter().filter_map(|entry| match entry {
            OfferEntry::Understood(spec) => Some(spec),
            OfferEntry::Ignored(_) => None,
        })
    }

    fn read(text: &str, cx: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        let mut entries = Vec::new();
        for spec in cx.elements(text)? {
            entries.push(match TransportSpec::read_spec(spec, Role::Offer, cx) {
                Ok(spec) => OfferEntry::Understood(spec),
                Err(reason) => {
                    if !matches!(reason, HeaderFault::NotUnderstood(_)) {
                        cx.leave_out(reason)?;
                    }
                    OfferEntry::Ignored(IgnoredSpec {
                        raw: spec.to_owned(),
                        reason,
                    })
                }
            });
        }
        if entries.is_empty() {
            return Err(HeaderFault::Empty);
        }
        Ok(Self(entries))
    }
}

header_value!(TransportOffer, Transport);

impl fmt::Display for TransportOffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_list(f, &self.0)
    }
}

/// The `Transport` header of a SETUP response (RFC 7826 §18.54): the one specification in use.
///
/// Best-effort reading keeps the specification without a parameter it cannot use, and reports it.
/// §18.54 has a receiver ignore a specification with an unknown parameter; a client that wants that
/// refuses an answer with a [`HeaderFault::NotUnderstood`] report.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TransportAnswer(TransportSpec);

impl TransportAnswer {
    /// An answer with `spec`.
    #[must_use]
    pub const fn new(spec: TransportSpec) -> Self {
        Self(spec)
    }

    /// The specification in use.
    #[must_use]
    pub const fn spec(&self) -> &TransportSpec {
        &self.0
    }

    fn read(text: &str, cx: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        let mut specs = cx.elements(text)?.into_iter();
        let spec = specs.next().ok_or(HeaderFault::Empty)?;
        let spec = TransportSpec::read_spec(spec, Role::Answer, cx)?;
        if specs.next().is_some() {
            cx.leave_out(HeaderFault::Duplicate("transport-spec"))?;
        }
        Ok(Self(spec))
    }
}

header_value!(TransportAnswer, Transport);

impl fmt::Display for TransportAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}
