use super::*;

// hinf — Hint Statistics Box (§9.1.5)
// ---------------------------------------------------------------------------

macro_rules! stat_u64_box {
    ($( $ty:ident , $fourcc:expr , $accessor:ident , $doc:literal ),* $(,)?) => {
        $(
            #[doc = $doc]
            #[derive(Debug, Clone, PartialEq, Eq, Default)]
            #[cfg_attr(feature = "serde", derive(serde::Serialize))]
            #[non_exhaustive]
            pub struct $ty {
                value: u64,
                #[cfg_attr(feature = "serde", serde(skip))]
                trailing: Box<[u8]>,
            }

            impl $ty {
                /// Build one with the given 64-bit value.
                #[must_use]
                pub fn new(value: u64) -> Self {
                    Self { value, trailing: Box::default() }
                }

                /// The 64-bit counter.
                #[must_use]
                pub const fn $accessor(&self) -> u64 {
                    self.value
                }

                /// The bytes after the field, kept for rewrite.
                #[must_use]
                pub fn trailing(&self) -> &[u8] {
                    &self.trailing
                }

                /// Parse the payload after the 8-byte box header.
                pub fn parse_body(body: &[u8]) -> Result<Self> {
                    need_in(body, U64_LEN, stringify!($ty))?;
                    Ok(Self {
                        trailing: body[U64_LEN..].into(),
                        value: Reader::at(body, 0).u64(stringify!($ty))?,
                    })
                }
            }

            impl<'a> Parse<'a> for $ty {
                type Error = Error;

                fn parse(bytes: &'a [u8]) -> Result<Self> {
                    Self::parse_body(typed_box(bytes, &$fourcc, concat!("expected ", stringify!($ty)))?.payload())
                }
            }

            impl Serialize for $ty {
                type Error = Error;

                fn serialized_len(&self) -> usize {
                    box_len(BOX_HEADER_MIN_SIZE + U64_LEN + self.trailing.len())
                }

                fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
                    let need = self.serialized_len();
                    need_out(buf, need, stringify!($ty))?;
                    let mut cursor = write_box_header(buf, &$fourcc, need)?;
                    buf[cursor..cursor + U64_LEN].copy_from_slice(&self.value.to_be_bytes());
                    cursor += U64_LEN;
                    buf[cursor..cursor + self.trailing.len()].copy_from_slice(&self.trailing);
                    cursor += self.trailing.len();
                    Ok(cursor)
                }
            }
        )*
    };
}

stat_u64_box! {
    TrpyBox, *b"trpy", bytes_sent, "Total bytes sent including the 12-byte RTP headers (`trpy`, §9.1.5).",
    NumpBox, *b"nump", packets_sent, "Total packets sent (`nump`, §9.1.5).",
    TpylBox, *b"tpyl", bytes_sent, "Total bytes sent excluding the RTP headers (`tpyl`, §9.1.5).",
    DmedBox, *b"dmed", bytes_sent, "Total bytes sent from media tracks (`dmed`, §9.1.5).",
    DimmBox, *b"dimm", bytes_sent, "Total bytes sent in immediate mode (`dimm`, §9.1.5).",
    DrepBox, *b"drep", bytes_sent, "Total bytes in repeated packets (`drep`, §9.1.5).",
}

macro_rules! stat_u32_box {
    ($( $ty:ident , $fourcc:expr , $accessor:ident , $doc:literal ),* $(,)?) => {
        $(
            #[doc = $doc]
            #[derive(Debug, Clone, PartialEq, Eq, Default)]
            #[cfg_attr(feature = "serde", derive(serde::Serialize))]
            #[non_exhaustive]
            pub struct $ty {
                value: u32,
                #[cfg_attr(feature = "serde", serde(skip))]
                trailing: Box<[u8]>,
            }

            impl $ty {
                /// Build one with the given 32-bit value.
                #[must_use]
                pub fn new(value: u32) -> Self {
                    Self { value, trailing: Box::default() }
                }

                /// The 32-bit value.
                #[must_use]
                pub const fn $accessor(&self) -> u32 {
                    self.value
                }

                /// The bytes after the field, kept for rewrite.
                #[must_use]
                pub fn trailing(&self) -> &[u8] {
                    &self.trailing
                }

                /// Parse the payload after the 8-byte box header.
                pub fn parse_body(body: &[u8]) -> Result<Self> {
                    need_in(body, U32_LEN, stringify!($ty))?;
                    Ok(Self {
                        trailing: body[U32_LEN..].into(),
                        value: Reader::at(body, 0).u32(stringify!($ty))?,
                    })
                }
            }

            impl<'a> Parse<'a> for $ty {
                type Error = Error;

                fn parse(bytes: &'a [u8]) -> Result<Self> {
                    Self::parse_body(typed_box(bytes, &$fourcc, concat!("expected ", stringify!($ty)))?.payload())
                }
            }

            impl Serialize for $ty {
                type Error = Error;

                fn serialized_len(&self) -> usize {
                    box_len(BOX_HEADER_MIN_SIZE + U32_LEN + self.trailing.len())
                }

                fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
                    let need = self.serialized_len();
                    need_out(buf, need, stringify!($ty))?;
                    let mut cursor = write_box_header(buf, &$fourcc, need)?;
                    buf[cursor..cursor + U32_LEN].copy_from_slice(&self.value.to_be_bytes());
                    cursor += U32_LEN;
                    buf[cursor..cursor + self.trailing.len()].copy_from_slice(&self.trailing);
                    cursor += self.trailing.len();
                    Ok(cursor)
                }
            }
        )*
    };
}

stat_u32_box! {
    TotlBox, *b"totl", bytes_sent, "Total bytes sent including the RTP headers as a 32-bit count (`totl`, §9.1.5).",
    NpckBox, *b"npck", packets_sent, "Total packets sent as a 32-bit count (`npck`, §9.1.5).",
    TpayBox, *b"tpay", bytes_sent, "Total bytes sent excluding the RTP headers as a 32-bit count (`tpay`, §9.1.5).",
    PmaxBox, *b"pmax", bytes, "Largest packet sent including the RTP header (`pmax`, §9.1.5).",
    DmaxBox, *b"dmax", time, "Longest packet duration in milliseconds (`dmax`, §9.1.5).",
}

macro_rules! stat_i32_box {
    ($( $ty:ident , $fourcc:expr , $accessor:ident , $doc:literal ),* $(,)?) => {
        $(
            #[doc = $doc]
            #[derive(Debug, Clone, PartialEq, Eq, Default)]
            #[cfg_attr(feature = "serde", derive(serde::Serialize))]
            #[non_exhaustive]
            pub struct $ty {
                value: i32,
                #[cfg_attr(feature = "serde", serde(skip))]
                trailing: Box<[u8]>,
            }

            impl $ty {
                /// Build one with the given signed value.
                #[must_use]
                pub fn new(value: i32) -> Self {
                    Self { value, trailing: Box::default() }
                }

                /// The signed value.
                #[must_use]
                pub const fn $accessor(&self) -> i32 {
                    self.value
                }

                /// The bytes after the field, kept for rewrite.
                #[must_use]
                pub fn trailing(&self) -> &[u8] {
                    &self.trailing
                }

                /// Parse the payload after the 8-byte box header.
                pub fn parse_body(body: &[u8]) -> Result<Self> {
                    need_in(body, U32_LEN, stringify!($ty))?;
                    Ok(Self {
                        trailing: body[U32_LEN..].into(),
                        value: Reader::at(body, 0).u32(stringify!($ty))? as i32,
                    })
                }
            }

            impl<'a> Parse<'a> for $ty {
                type Error = Error;

                fn parse(bytes: &'a [u8]) -> Result<Self> {
                    Self::parse_body(typed_box(bytes, &$fourcc, concat!("expected ", stringify!($ty)))?.payload())
                }
            }

            impl Serialize for $ty {
                type Error = Error;

                fn serialized_len(&self) -> usize {
                    box_len(BOX_HEADER_MIN_SIZE + U32_LEN + self.trailing.len())
                }

                fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
                    let need = self.serialized_len();
                    need_out(buf, need, stringify!($ty))?;
                    let mut cursor = write_box_header(buf, &$fourcc, need)?;
                    buf[cursor..cursor + U32_LEN].copy_from_slice(&self.value.to_be_bytes());
                    cursor += U32_LEN;
                    buf[cursor..cursor + self.trailing.len()].copy_from_slice(&self.trailing);
                    cursor += self.trailing.len();
                    Ok(cursor)
                }
            }
        )*
    };
}

stat_i32_box! {
    TminBox, *b"tmin", time, "Smallest relative transmission time in milliseconds (`tmin`, §9.1.5).",
    TmaxBox, *b"tmax", time, "Largest relative transmission time in milliseconds (`tmax`, §9.1.5).",
}

/// Maximum data rate over a period (`maxr`, §9.1.5).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MaxrBox {
    period: u32,
    bytes: u32,
    #[cfg_attr(feature = "serde", serde(skip))]
    trailing: Box<[u8]>,
}

impl MaxrBox {
    /// Build one from a period and its byte count.
    #[must_use]
    pub fn new(period: u32, bytes: u32) -> Self {
        Self {
            period,
            bytes,
            trailing: Box::default(),
        }
    }

    /// The period in milliseconds.
    #[must_use]
    pub const fn period(&self) -> u32 {
        self.period
    }

    /// The maximum bytes sent in any period.
    #[must_use]
    pub const fn bytes(&self) -> u32 {
        self.bytes
    }

    /// The bytes after the fields, kept for rewrite.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, U32_LEN + U32_LEN, "maxr")?;
        Ok(Self {
            period: Reader::at(body, 0).u32("maxr period")?,
            bytes: Reader::at(body, U32_LEN).u32("maxr bytes")?,
            trailing: body[U32_LEN + U32_LEN..].into(),
        })
    }
}

impl<'a> Parse<'a> for MaxrBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_body(typed_box(bytes, &MAXR, "expected maxr")?.payload())
    }
}

impl Serialize for MaxrBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + U32_LEN + U32_LEN + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "MaxrBox")?;
        let mut cursor = write_box_header(buf, &MAXR, need)?;
        buf[cursor..cursor + U32_LEN].copy_from_slice(&self.period.to_be_bytes());
        cursor += U32_LEN;
        buf[cursor..cursor + U32_LEN].copy_from_slice(&self.bytes.to_be_bytes());
        cursor += U32_LEN;
        buf[cursor..cursor + self.trailing.len()].copy_from_slice(&self.trailing);
        cursor += self.trailing.len();
        Ok(cursor)
    }
}

/// The payload type used in RTP packets (`payt`, §9.1.5).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PaytBox {
    payload_id: u32,
    rtpmap_string: Vec<u8>,
    #[cfg_attr(feature = "serde", serde(skip))]
    trailing: Box<[u8]>,
}

impl PaytBox {
    /// Build one from a payload identifier and its `rtpmap` string.
    #[must_use]
    pub fn new(payload_id: u32, rtpmap_string: &[u8]) -> Self {
        Self {
            payload_id,
            rtpmap_string: rtpmap_string.to_vec(),
            trailing: Box::default(),
        }
    }

    /// The payload identifier.
    #[must_use]
    pub const fn payload_id(&self) -> u32 {
        self.payload_id
    }

    /// The `rtpmap_string` bytes.
    #[must_use]
    pub fn rtpmap_string(&self) -> &[u8] {
        &self.rtpmap_string
    }

    /// The bytes after the string, kept for rewrite.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, U32_LEN + U8_LEN, "payt")?;
        let count = usize::from(body[U32_LEN]);
        let start = U32_LEN + U8_LEN;
        need_in(body, start + count, "payt rtpmap_string")?;
        Ok(Self {
            payload_id: Reader::at(body, 0).u32("payt payloadID")?,
            rtpmap_string: body[start..start + count].to_vec(),
            trailing: body[start + count..].into(),
        })
    }
}

impl<'a> Parse<'a> for PaytBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_body(typed_box(bytes, &PAYT, "expected payt")?.payload())
    }
}

impl Serialize for PaytBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE + U32_LEN + U8_LEN + self.rtpmap_string.len() + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "PaytBox")?;
        let mut cursor = write_box_header(buf, &PAYT, need)?;
        buf[cursor..cursor + U32_LEN].copy_from_slice(&self.payload_id.to_be_bytes());
        cursor += U32_LEN;
        let count = broadcast_core::len::fit_u8(self.rtpmap_string.len(), "payt rtpmap_string")?;
        buf[cursor] = count;
        cursor += U8_LEN;
        buf[cursor..cursor + self.rtpmap_string.len()].copy_from_slice(&self.rtpmap_string);
        cursor += self.rtpmap_string.len();
        buf[cursor..cursor + self.trailing.len()].copy_from_slice(&self.trailing);
        cursor += self.trailing.len();
        Ok(cursor)
    }
}

/// One child of the hint statistics box, in wire order (§9.1.5).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum HintStatisticsChild {
    /// Total bytes sent, including RTP headers (`trpy`).
    Trpy(TrpyBox),
    /// Total packets sent (`nump`).
    Nump(NumpBox),
    /// Total bytes sent, excluding RTP headers (`tpyl`).
    Tpyl(TpylBox),
    /// 32-bit total bytes sent, including RTP headers (`totl`).
    Totl(TotlBox),
    /// 32-bit total packets sent (`npck`).
    Npck(NpckBox),
    /// 32-bit total bytes sent, excluding RTP headers (`tpay`).
    Tpay(TpayBox),
    /// Maximum data rate over a period (`maxr`).
    Maxr(MaxrBox),
    /// Total bytes sent from media tracks (`dmed`).
    Dmed(DmedBox),
    /// Total bytes sent in immediate mode (`dimm`).
    Dimm(DimmBox),
    /// Total bytes in repeated packets (`drep`).
    Drep(DrepBox),
    /// Smallest relative transmission time (`tmin`).
    Tmin(TminBox),
    /// Largest relative transmission time (`tmax`).
    Tmax(TmaxBox),
    /// Largest packet sent (`pmax`).
    Pmax(PmaxBox),
    /// Longest packet duration (`dmax`).
    Dmax(DmaxBox),
    /// The RTP payload type (`payt`).
    Payt(PaytBox),
    /// Any other child, verbatim.
    Opaque(OpaqueBox),
}

impl Serialize for HintStatisticsChild {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Trpy(b) => b.serialized_len(),
            Self::Nump(b) => b.serialized_len(),
            Self::Tpyl(b) => b.serialized_len(),
            Self::Totl(b) => b.serialized_len(),
            Self::Npck(b) => b.serialized_len(),
            Self::Tpay(b) => b.serialized_len(),
            Self::Maxr(b) => b.serialized_len(),
            Self::Dmed(b) => b.serialized_len(),
            Self::Dimm(b) => b.serialized_len(),
            Self::Drep(b) => b.serialized_len(),
            Self::Tmin(b) => b.serialized_len(),
            Self::Tmax(b) => b.serialized_len(),
            Self::Pmax(b) => b.serialized_len(),
            Self::Dmax(b) => b.serialized_len(),
            Self::Payt(b) => b.serialized_len(),
            Self::Opaque(o) => o.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Trpy(b) => b.serialize_into(buf),
            Self::Nump(b) => b.serialize_into(buf),
            Self::Tpyl(b) => b.serialize_into(buf),
            Self::Totl(b) => b.serialize_into(buf),
            Self::Npck(b) => b.serialize_into(buf),
            Self::Tpay(b) => b.serialize_into(buf),
            Self::Maxr(b) => b.serialize_into(buf),
            Self::Dmed(b) => b.serialize_into(buf),
            Self::Dimm(b) => b.serialize_into(buf),
            Self::Drep(b) => b.serialize_into(buf),
            Self::Tmin(b) => b.serialize_into(buf),
            Self::Tmax(b) => b.serialize_into(buf),
            Self::Pmax(b) => b.serialize_into(buf),
            Self::Dmax(b) => b.serialize_into(buf),
            Self::Payt(b) => b.serialize_into(buf),
            Self::Opaque(o) => o.serialize_into(buf),
        }
    }
}

/// The Hint Statistics Box (`hinf`, §9.1.5) — a container of counters.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct HintStatisticsBox {
    children: Vec<HintStatisticsChild>,
}

impl HintStatisticsBox {
    /// An empty container.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Every child, in wire order.
    #[must_use]
    pub fn children(&self) -> &[HintStatisticsChild] {
        &self.children
    }

    /// Append a child.
    pub fn push(&mut self, child: HintStatisticsChild) {
        self.children.push(child);
    }

    /// The 64-bit total bytes sent, when present.
    #[must_use]
    pub fn bytes_sent(&self) -> Option<u64> {
        self.children.iter().find_map(|child| match child {
            HintStatisticsChild::Trpy(b) => Some(b.bytes_sent()),
            _ => None,
        })
    }

    /// The 64-bit total packets sent, when present.
    #[must_use]
    pub fn packets_sent(&self) -> Option<u64> {
        self.children.iter().find_map(|child| match child {
            HintStatisticsChild::Nump(b) => Some(b.packets_sent()),
            _ => None,
        })
    }

    /// The largest packet sent, when present.
    #[must_use]
    pub fn largest_packet(&self) -> Option<u32> {
        self.children.iter().find_map(|child| match child {
            HintStatisticsChild::Pmax(b) => Some(b.bytes()),
            _ => None,
        })
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        let mut children = Vec::new();
        for child in crate::box_types::BoxIter::new(body) {
            let child = child?;
            let payload = child.payload();
            children.push(match &child.four_cc() {
                b"trpy" => HintStatisticsChild::Trpy(TrpyBox::parse_body(payload)?),
                b"nump" => HintStatisticsChild::Nump(NumpBox::parse_body(payload)?),
                b"tpyl" => HintStatisticsChild::Tpyl(TpylBox::parse_body(payload)?),
                b"totl" => HintStatisticsChild::Totl(TotlBox::parse_body(payload)?),
                b"npck" => HintStatisticsChild::Npck(NpckBox::parse_body(payload)?),
                b"tpay" => HintStatisticsChild::Tpay(TpayBox::parse_body(payload)?),
                b"maxr" => HintStatisticsChild::Maxr(MaxrBox::parse_body(payload)?),
                b"dmed" => HintStatisticsChild::Dmed(DmedBox::parse_body(payload)?),
                b"dimm" => HintStatisticsChild::Dimm(DimmBox::parse_body(payload)?),
                b"drep" => HintStatisticsChild::Drep(DrepBox::parse_body(payload)?),
                b"tmin" => HintStatisticsChild::Tmin(TminBox::parse_body(payload)?),
                b"tmax" => HintStatisticsChild::Tmax(TmaxBox::parse_body(payload)?),
                b"pmax" => HintStatisticsChild::Pmax(PmaxBox::parse_body(payload)?),
                b"dmax" => HintStatisticsChild::Dmax(DmaxBox::parse_body(payload)?),
                b"payt" => HintStatisticsChild::Payt(PaytBox::parse_body(payload)?),
                _ => HintStatisticsChild::Opaque(opaque_from_child(&child)),
            });
        }
        Ok(Self { children })
    }
}

impl<'a> Parse<'a> for HintStatisticsBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_body(typed_box(bytes, &HINF, "expected hinf")?.payload())
    }
}

impl Serialize for HintStatisticsBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + self
                    .children
                    .iter()
                    .map(Serialize::serialized_len)
                    .sum::<usize>(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "HintStatisticsBox")?;
        let mut cursor = write_box_header(buf, &HINF, need)?;
        for child in &self.children {
            cursor += child.serialize_into(&mut buf[cursor..])?;
        }
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// §9.1.2 / §9.4.1 entry children
// ---------------------------------------------------------------------------
