use super::*;

// ProducerReferenceTimeBox — prft (ISO/IEC 14496-12:2026 §8.14.5)
// ---------------------------------------------------------------------------

/// Producer Reference Time Box (`prft`) — ISO/IEC 14496-12:2026 §8.14.5.2.
///
/// Provides a UTC wall-clock anchor for the reference track.
///
/// Wire layout (FullBox header omitted):
///
/// ```text
/// reference_track_ID   u(32)
/// ntp_timestamp        u(64)  — UTC time in NTP format
/// media_time           u(32) if version == 0
///                      u(64) if version == 1
/// ```
///
/// `reference_track_ID` identifies the track whose decoding timeline is anchored.
/// `ntp_timestamp` is the wall-clock time in NTP format corresponding to
/// `media_time`. `media_time` is in the timescale of the reference track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ProducerReferenceTimeBox {
    /// FullBox version: 0 = `media_time` is u32; 1 = `media_time` is u64.
    pub version: u8,
    /// FullBox flags `[23:0]`.
    pub flags: u32,
    /// Track ID of the reference track (§8.14.5.3).
    pub reference_track_id: TrackId,
    /// UTC time in NTP format (§8.14.5.3).
    pub ntp_timestamp: u64,
    /// Media time in the reference track's timescale.
    ///
    /// Stored as u64; for version 0 the upper 32 bits are zero on the wire.
    pub media_time: u64,
}

impl ProducerReferenceTimeBox {
    /// Parse the body of a `prft` box (after the 8-byte BoxHeader).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        // version(1) + flags(3) + ref_track_id(4) + ntp(8) = 16 minimum
        let min = FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>() + core::mem::size_of::<u64>();
        need_in(body, min, "prft body")?;
        let version = body[0];
        let flags = Reader::at(body, 0).u32("full box header")? & FULLBOX_FLAGS_MASK;
        let mut c = FULLBOX_EXTRA_SIZE;
        let reference_track_id = TrackId::new(Reader::at(body, c).u32("prft reference_track_id")?);
        c += core::mem::size_of::<u32>();
        let ntp_timestamp = Reader::at(body, c).u64("prft ntp_timestamp")?;
        c += core::mem::size_of::<u64>();
        let media_time = if version == 0 {
            need_in(body, c + core::mem::size_of::<u32>(), "prft media_time v0")?;
            u64::from(Reader::at(body, c).u32("prft media_time v0")?)
        } else {
            need_in(body, c + core::mem::size_of::<u64>(), "prft media_time v1")?;
            Reader::at(body, c).u64("prft media_time v1")?
        };
        Ok(Self {
            version,
            flags,
            reference_track_id,
            ntp_timestamp,
            media_time,
        })
    }
}

impl<'a> Parse<'a> for ProducerReferenceTimeBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(
            bytes,
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + core::mem::size_of::<u32>()
                + core::mem::size_of::<u64>()
                + core::mem::size_of::<u32>(),
            "prft box",
        )?;
        let ty = Reader::at(bytes, BOX_TYPE_OFFSET).u32("box header")?;
        if ty != PRFT_TYPE {
            return Err(Error::InvalidValue(InvalidValue::new(
                "box_type",
                ty as u64,
                "expected prft",
            )));
        }
        Self::parse_body(crate::box_types::parse_box(bytes)?.0.body)
    }
}

impl Serialize for ProducerReferenceTimeBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let mt_size = if self.version == 0 {
            core::mem::size_of::<u32>()
        } else {
            core::mem::size_of::<u64>()
        };
        BOX_HEADER_MIN_SIZE
            + FULLBOX_EXTRA_SIZE
            + core::mem::size_of::<u32>()
            + core::mem::size_of::<u64>()
            + mt_size
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ProducerReferenceTimeBox")?;
        let mut c = 0;
        c += crate::box_types::write_full_box_header(
            buf,
            b"prft",
            need,
            self.version,
            self.flags,
            true,
        )?;
        buf[c..c + core::mem::size_of::<u32>()]
            .copy_from_slice(&self.reference_track_id.value().to_be_bytes());
        c += core::mem::size_of::<u32>();
        buf[c..c + core::mem::size_of::<u64>()].copy_from_slice(&self.ntp_timestamp.to_be_bytes());
        c += core::mem::size_of::<u64>();
        if self.version == 0 {
            buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(
                &(broadcast_core::len::fit_bits(self.media_time, u32::BITS, "prft media_time")?
                    as u32)
                    .to_be_bytes(),
            );
            c += core::mem::size_of::<u32>();
        } else {
            buf[c..c + core::mem::size_of::<u64>()].copy_from_slice(&self.media_time.to_be_bytes());
            c += core::mem::size_of::<u64>();
        }
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
