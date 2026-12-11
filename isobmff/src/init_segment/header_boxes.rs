use super::support::*;
use super::*;

// ---------------------------------------------------------------------------
// MovieHeaderBox — mvhd (ISO/IEC 14496-12:2026 §8.2.2)
// ---------------------------------------------------------------------------

/// Shortest `mvhd` prefix before its version-dependent fields.
pub(super) const MVHD_MIN_LEN: usize = FULLBOX_BODY_OFFSET;
/// `mvhd` v0 creation_time offset (§8.2.2.2).
pub(super) const MVHD_V0_CREATION_TIME_OFFSET: usize = 12;
/// `mvhd` v0 modification_time offset (§8.2.2.2).
pub(super) const MVHD_V0_MODIFICATION_TIME_OFFSET: usize = 16;
/// `mvhd` v0 timescale offset (§8.2.2.2).
pub(super) const MVHD_V0_TIMESCALE_OFFSET: usize = 20;
/// `mvhd` v0 duration offset (§8.2.2.2).
pub(super) const MVHD_V0_DURATION_OFFSET: usize = 24;
/// `mvhd` v0 rate offset (§8.2.2.2).
pub(super) const MVHD_V0_RATE_OFFSET: usize = 28;
/// `mvhd` v0 volume offset (§8.2.2.2).
pub(super) const MVHD_V0_VOLUME_OFFSET: usize = 32;
/// `mvhd` v0 matrix offset (§8.2.2.2).
pub(super) const MVHD_V0_MATRIX_OFFSET: usize = 44;
/// `mvhd` v0 next_track_ID offset (§8.2.2.2).
pub(super) const MVHD_V0_NEXT_TRACK_ID_OFFSET: usize = 104;
/// `mvhd` v0 box length (§8.2.2.2).
pub(super) const MVHD_V0_LEN: usize = 108;
/// `mvhd` v1 creation_time offset (§8.2.2.2).
pub(super) const MVHD_V1_CREATION_TIME_OFFSET: usize = 12;
/// `mvhd` v1 modification_time offset (§8.2.2.2).
pub(super) const MVHD_V1_MODIFICATION_TIME_OFFSET: usize = 20;
/// `mvhd` v1 timescale offset (§8.2.2.2).
pub(super) const MVHD_V1_TIMESCALE_OFFSET: usize = 28;
/// `mvhd` v1 duration offset (§8.2.2.2).
pub(super) const MVHD_V1_DURATION_OFFSET: usize = 32;
/// `mvhd` v1 rate offset (§8.2.2.2).
pub(super) const MVHD_V1_RATE_OFFSET: usize = 40;
/// `mvhd` v1 volume offset (§8.2.2.2).
pub(super) const MVHD_V1_VOLUME_OFFSET: usize = 44;
/// `mvhd` v1 matrix offset (§8.2.2.2).
pub(super) const MVHD_V1_MATRIX_OFFSET: usize = 56;
/// `mvhd` v1 next_track_ID offset (§8.2.2.2).
pub(super) const MVHD_V1_NEXT_TRACK_ID_OFFSET: usize = 116;
/// `mvhd` v1 box length (§8.2.2.2).
pub(super) const MVHD_V1_LEN: usize = 120;
/// Reserved bytes between `volume` and `matrix` (§8.2.2.2).
pub(super) const MVHD_RESERVED_LEN: usize = 10;
/// `mvhd` v0 reserved-bytes offset, right after `volume` (§8.2.2.2).
pub(super) const MVHD_V0_RESERVED_OFFSET: usize =
    MVHD_V0_VOLUME_OFFSET + core::mem::size_of::<u16>();
/// `mvhd` v0 `pre_defined` offset, right after the matrix (§8.2.2.2).
pub(super) const MVHD_V0_PRE_DEFINED_OFFSET: usize = MVHD_V0_MATRIX_OFFSET + MATRIX_WIRE_LEN;
/// `mvhd` v1 reserved-bytes offset, right after `volume` (§8.2.2.2).
pub(super) const MVHD_V1_RESERVED_OFFSET: usize =
    MVHD_V1_VOLUME_OFFSET + core::mem::size_of::<u16>();
/// `mvhd` v1 `pre_defined` offset, right after the matrix (§8.2.2.2).
pub(super) const MVHD_V1_PRE_DEFINED_OFFSET: usize = MVHD_V1_MATRIX_OFFSET + MATRIX_WIRE_LEN;
/// `pre_defined` bytes at the end of `mvhd` (§8.2.2.2).
pub(super) const MVHD_PRE_DEFINED_LEN: usize = 24;

/// A fixed run of reserved bytes at `offset`, carried verbatim.
pub(super) fn bytes_for<const N: usize>(
    bytes: &[u8],
    offset: usize,
    what: &'static str,
) -> Result<[u8; N]> {
    need_in(bytes, offset + N, what)?;
    let mut out = [0u8; N];
    out.copy_from_slice(&bytes[offset..offset + N]);
    Ok(out)
}

/// Four-CC of the Movie Header Box (`mvhd`, ISO/IEC 14496-12:2026 §8.2.2).
pub const MVHD: [u8; 4] = *b"mvhd";

/// Movie Header Box (`mvhd`) — §8.2.2.
/// v0: 32-bit creation_time, modification_time, duration.
/// v1: 64-bit equivalents.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct MovieHeaderBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields. (ISO/IEC 14496-12:2026 §8.2.2.)
    pub version: u8,
    /// The FullBox flags carried verbatim; the clause assigns no meaning to them. (ISO/IEC 14496-12:2026 §8.2.2.)
    pub flags: u32,
    /// The creation time as seconds since 1904-01-01 UTC; the source clock is not defined by the format. (ISO/IEC 14496-12:2026 §8.2.2.)
    pub creation_time: u64,
    /// The last modification time as seconds since 1904-01-01 UTC; the source clock is not defined by the format. (ISO/IEC 14496-12:2026 §8.2.2.)
    pub modification_time: u64,
    /// `timescale` as read: `None` when the box states 0, which no time in
    /// this timescale can mean (the box layer carries it; its users decide).
    /// [`Self::raw_timescale`] is the wire value.
    #[cfg_attr(feature = "serde", serde(serialize_with = "crate::ser_timescale"))]
    pub timescale: Option<Timescale>,
    /// The duration in the enclosing header's timescale; version 1 holds a 64-bit count. (ISO/IEC 14496-12:2026 §8.2.2.)
    pub duration: u64,
    /// The preferred playback rate as a 16.16 fixed-point value; `0x00010000` is normal speed. (ISO/IEC 14496-12:2026 §8.2.2.)
    pub rate: u32,
    /// The preferred playback volume as an 8.8 fixed-point value; `0x0100` is full volume. (ISO/IEC 14496-12:2026 §8.2.2.)
    pub volume: u16,
    /// The reserved bytes after `volume` (§8.2.2.2), carried verbatim.
    pub reserved: [u8; MVHD_RESERVED_LEN],
    /// The display transformation matrix as nine 16.16 fixed-point entries in row-major order. (ISO/IEC 14496-12:2026 §8.2.2.)
    pub matrix: [i32; MATRIX_VALUES],
    /// `pre_defined[6]` after the matrix (§8.2.2.2), carried verbatim.
    pub pre_defined: [u8; MVHD_PRE_DEFINED_LEN],
    /// The track ID a writer should assign next; unique among the tracks of this movie. (ISO/IEC 14496-12:2026 §8.2.2.)
    pub next_track_id: TrackId,
}

/// The unity rate and volume a real movie header carries (§8.2.2.2), as the
/// 16.16 and 8.8 fixed-point integers the wire states.
pub(super) const MVHD_UNITY_RATE: u32 = 0x0001_0000;
/// See [`MVHD_UNITY_RATE`].
pub(super) const MVHD_UNITY_VOLUME: u16 = 0x0100;
/// The identity transformation matrix (§8.2.2.2).
pub(super) const MVHD_UNITY_MATRIX: [i32; MATRIX_VALUES] =
    [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];
/// The timescale a synthesized movie header uses when the file states none.
/// One is the smallest legal value, so durations in it are the film's track
/// durations counted in ticks.
pub(super) const SYNTHESIZED_MVHD_TIMESCALE: u32 = 1;

impl MovieHeaderBox {
    /// A movie header standing in for one the file does not state: a one-tick
    /// timescale, no duration, unity rate and volume, and an identity matrix.
    #[must_use]
    pub(crate) fn default_header() -> Self {
        Self {
            version: 0,
            flags: 0,
            creation_time: 0,
            modification_time: 0,
            timescale: Some(broadcast_core::timescale!(SYNTHESIZED_MVHD_TIMESCALE)),
            duration: 0,
            rate: MVHD_UNITY_RATE,
            volume: MVHD_UNITY_VOLUME,
            reserved: [0u8; MVHD_RESERVED_LEN],
            matrix: MVHD_UNITY_MATRIX,
            pre_defined: [0u8; MVHD_PRE_DEFINED_LEN],
            next_track_id: broadcast_core::ids::TrackId::new(1),
        }
    }
}

impl MovieHeaderBox {
    /// The wire `timescale`, 0 included.
    #[must_use]
    pub fn raw_timescale(&self) -> u32 {
        self.timescale.map_or(0, Timescale::get)
    }
}

impl<'a> Parse<'a> for MovieHeaderBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, MVHD_MIN_LEN, "mvhd")?;
        let ver = bytes[FULLBOX_VERSION_OFFSET];
        let flags = Reader::at(bytes, FULLBOX_FLAGS_WIRE_OFFSET).u24("flags")?;
        if ver == 0 {
            need_in(bytes, MVHD_V0_LEN, "mvhd v0")?;
            Ok(Self {
                version: ver,
                flags,
                creation_time: u64::from(
                    Reader::at(bytes, MVHD_V0_CREATION_TIME_OFFSET).u32("creation_time")?,
                ),
                modification_time: u64::from(
                    Reader::at(bytes, MVHD_V0_MODIFICATION_TIME_OFFSET).u32("modification_time")?,
                ),
                timescale: Timescale::try_new(
                    Reader::at(bytes, MVHD_V0_TIMESCALE_OFFSET).u32("mvhd_v0_timescale")?,
                )
                .ok(),
                duration: u64::from(Reader::at(bytes, MVHD_V0_DURATION_OFFSET).u32("duration")?),
                rate: Reader::at(bytes, MVHD_V0_RATE_OFFSET).u32("rate")?,
                volume: Reader::at(bytes, MVHD_V0_VOLUME_OFFSET).u16("volume")?,
                reserved: bytes_for::<MVHD_RESERVED_LEN>(
                    bytes,
                    MVHD_V0_RESERVED_OFFSET,
                    "mvhd reserved",
                )?,
                matrix: matrix_from_bytes(
                    &bytes[MVHD_V0_MATRIX_OFFSET..MVHD_V0_MATRIX_OFFSET + MATRIX_WIRE_LEN],
                )?,
                pre_defined: bytes_for::<MVHD_PRE_DEFINED_LEN>(
                    bytes,
                    MVHD_V0_PRE_DEFINED_OFFSET,
                    "mvhd pre_defined",
                )?,
                next_track_id: TrackId::new(
                    Reader::at(bytes, MVHD_V0_NEXT_TRACK_ID_OFFSET).u32("mvhd_v0_next_track_id")?,
                ),
            })
        } else {
            // v1 body (ISO/IEC 14496-12:2026 §8.2.2.2): the 8-byte creation/
            // modification_time + duration widening (+12 bytes over v0) is
            // the ONLY size change — `pre_defined[6]` still ends at byte 116,
            // so `next_track_id` sits at `116..120` and the whole box is
            // **120** bytes, not 124 (issue #1015).
            need_in(bytes, MVHD_V1_LEN, "mvhd v1")?;
            Ok(Self {
                version: ver,
                flags,
                creation_time: broadcast_core::wire::Reader::at(
                    bytes,
                    MVHD_V1_CREATION_TIME_OFFSET,
                )
                .u64("mvhd v1")?,
                modification_time: broadcast_core::wire::Reader::at(
                    bytes,
                    MVHD_V1_MODIFICATION_TIME_OFFSET,
                )
                .u64("mvhd v1")?,
                timescale: Timescale::try_new(
                    Reader::at(bytes, MVHD_V1_TIMESCALE_OFFSET).u32("mvhd_v1_timescale")?,
                )
                .ok(),
                duration: broadcast_core::wire::Reader::at(bytes, MVHD_V1_DURATION_OFFSET)
                    .u64("mvhd v1")?,
                rate: Reader::at(bytes, MVHD_V1_RATE_OFFSET).u32("rate")?,
                volume: Reader::at(bytes, MVHD_V1_VOLUME_OFFSET).u16("volume")?,
                reserved: bytes_for::<MVHD_RESERVED_LEN>(
                    bytes,
                    MVHD_V1_RESERVED_OFFSET,
                    "mvhd reserved",
                )?,
                matrix: matrix_from_bytes(
                    &bytes[MVHD_V1_MATRIX_OFFSET..MVHD_V1_MATRIX_OFFSET + MATRIX_WIRE_LEN],
                )?,
                pre_defined: bytes_for::<MVHD_PRE_DEFINED_LEN>(
                    bytes,
                    MVHD_V1_PRE_DEFINED_OFFSET,
                    "mvhd pre_defined",
                )?,
                next_track_id: TrackId::new(
                    Reader::at(bytes, MVHD_V1_NEXT_TRACK_ID_OFFSET).u32("mvhd_v1_next_track_id")?,
                ),
            })
        }
    }
}

impl Serialize for MovieHeaderBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        // v1 is 120 bytes, not 124 — see the parse-side comment above (#1015).
        if self.version == 0 {
            MVHD_V0_LEN
        } else {
            MVHD_V1_LEN
        }
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "MovieHeaderBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(
            buf,
            b"mvhd",
            need,
            self.version,
            self.flags,
            true,
        )?;
        let u32_len = core::mem::size_of::<u32>();
        let u64_len = core::mem::size_of::<u64>();
        let (ct_sz, mt_sz, dur_sz) = if self.version == 0 {
            (u32_len, u32_len, u32_len)
        } else {
            (u64_len, u64_len, u64_len)
        };
        // Version 0 stores these as 32-bit: an over-range value is an error,
        // never a silent wrap (#1129).
        let write_u64 = |buf: &mut [u8], off: usize, sz: usize, v: u64, field: &'static str| {
            if sz == u32_len {
                let v32 = broadcast_core::len::fit_bits(v, u32::BITS, field)? as u32;
                buf[off..off + sz].copy_from_slice(&v32.to_be_bytes());
            } else {
                buf[off..off + sz].copy_from_slice(&v.to_be_bytes());
            }
            Ok::<(), Error>(())
        };
        write_u64(buf, c, ct_sz, self.creation_time, "mvhd creation_time")?;
        c += ct_sz;
        write_u64(
            buf,
            c,
            mt_sz,
            self.modification_time,
            "mvhd modification_time",
        )?;
        c += mt_sz;
        buf[c..c + u32_len].copy_from_slice(&self.raw_timescale().to_be_bytes());
        c += u32_len;
        write_u64(buf, c, dur_sz, self.duration, "mvhd duration")?;
        c += dur_sz;
        buf[c..c + u32_len].copy_from_slice(&self.rate.to_be_bytes());
        c += u32_len;
        let u16_len = core::mem::size_of::<u16>();
        buf[c..c + u16_len].copy_from_slice(&self.volume.to_be_bytes());
        c += u16_len;
        buf[c..c + MVHD_RESERVED_LEN].copy_from_slice(&self.reserved);
        c += MVHD_RESERVED_LEN;
        for &m in &self.matrix {
            buf[c..c + MATRIX_VALUE_LEN].copy_from_slice(&m.to_be_bytes());
            c += MATRIX_VALUE_LEN;
        }
        buf[c..c + MVHD_PRE_DEFINED_LEN].copy_from_slice(&self.pre_defined);
        c += MVHD_PRE_DEFINED_LEN;
        buf[c..c + u32_len].copy_from_slice(&self.next_track_id.value().to_be_bytes());
        c += u32_len;
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// TrackHeaderBox — tkhd (ISO/IEC 14496-12:2026 §8.3.2)
// ---------------------------------------------------------------------------

/// Shortest `tkhd` prefix before its version-dependent fields.
pub(super) const TKHD_MIN_LEN: usize = FULLBOX_BODY_OFFSET;
/// `tkhd` v0 creation_time offset (§8.3.2.2).
pub(super) const TKHD_V0_CREATION_TIME_OFFSET: usize = 12;
/// `tkhd` v0 modification_time offset (§8.3.2.2).
pub(super) const TKHD_V0_MODIFICATION_TIME_OFFSET: usize = 16;
/// `tkhd` v0 track_ID offset (§8.3.2.2).
pub(super) const TKHD_V0_TRACK_ID_OFFSET: usize = 20;
/// `tkhd` v0 duration offset (§8.3.2.2).
pub(super) const TKHD_V0_DURATION_OFFSET: usize = 28;
/// `tkhd` v0 layer offset (§8.3.2.2).
pub(super) const TKHD_V0_LAYER_OFFSET: usize = 40;
/// `tkhd` v0 alternate_group offset (§8.3.2.2).
pub(super) const TKHD_V0_ALTERNATE_GROUP_OFFSET: usize = 42;
/// `tkhd` v0 volume offset (§8.3.2.2).
pub(super) const TKHD_V0_VOLUME_OFFSET: usize = 44;
/// `tkhd` v0 matrix offset (§8.3.2.2).
pub(super) const TKHD_V0_MATRIX_OFFSET: usize = 48;
/// `tkhd` v0 width offset (§8.3.2.2).
pub(super) const TKHD_V0_WIDTH_OFFSET: usize = 84;
/// `tkhd` v0 height offset (§8.3.2.2).
pub(super) const TKHD_V0_HEIGHT_OFFSET: usize = 88;
/// `tkhd` v0 box length (§8.3.2.2).
pub(super) const TKHD_V0_LEN: usize = 92;
/// `tkhd` v1 creation_time offset (§8.3.2.2).
pub(super) const TKHD_V1_CREATION_TIME_OFFSET: usize = 12;
/// `tkhd` v1 modification_time offset (§8.3.2.2).
pub(super) const TKHD_V1_MODIFICATION_TIME_OFFSET: usize = 20;
/// `tkhd` v1 track_ID offset (§8.3.2.2).
pub(super) const TKHD_V1_TRACK_ID_OFFSET: usize = 28;
/// `tkhd` v1 duration offset (§8.3.2.2).
pub(super) const TKHD_V1_DURATION_OFFSET: usize = 36;
/// `tkhd` v1 layer offset (§8.3.2.2).
pub(super) const TKHD_V1_LAYER_OFFSET: usize = 52;
/// `tkhd` v1 alternate_group offset (§8.3.2.2).
pub(super) const TKHD_V1_ALTERNATE_GROUP_OFFSET: usize = 54;
/// `tkhd` v1 volume offset (§8.3.2.2).
pub(super) const TKHD_V1_VOLUME_OFFSET: usize = 56;
/// `tkhd` v1 matrix offset (§8.3.2.2).
pub(super) const TKHD_V1_MATRIX_OFFSET: usize = 60;
/// `tkhd` v1 width offset (§8.3.2.2).
pub(super) const TKHD_V1_WIDTH_OFFSET: usize = 96;
/// `tkhd` v1 height offset (§8.3.2.2).
pub(super) const TKHD_V1_HEIGHT_OFFSET: usize = 100;
/// `tkhd` v1 box length (§8.3.2.2).
pub(super) const TKHD_V1_LEN: usize = 104;
/// Single reserved word in `tkhd` (§8.3.2.2).
pub(super) const TKHD_RESERVED_LEN: usize = 4;
/// The two reserved words after `duration` in `tkhd` (§8.3.2.2).
pub(super) const TKHD_RESERVED_PAIR_LEN: usize = 8;
/// The reserved field after `volume` in `tkhd` (§8.3.2.2).
pub(super) const TKHD_TRAILING_RESERVED_LEN: usize = 2;
/// `tkhd` v0 reserved-word offset, right after `track_ID` (§8.3.2.2).
pub(super) const TKHD_V0_RESERVED_OFFSET: usize =
    TKHD_V0_TRACK_ID_OFFSET + core::mem::size_of::<u32>();
/// `tkhd` v0 reserved-pair offset, right after `duration` (§8.3.2.2).
pub(super) const TKHD_V0_RESERVED_PAIR_OFFSET: usize =
    TKHD_V0_DURATION_OFFSET + core::mem::size_of::<u32>();
/// `tkhd` v0 trailing-reserved offset, right after `volume` (§8.3.2.2).
pub(super) const TKHD_V0_TRAILING_RESERVED_OFFSET: usize =
    TKHD_V0_VOLUME_OFFSET + core::mem::size_of::<i16>();
/// `tkhd` v1 reserved-word offset, right after `track_ID` (§8.3.2.2).
pub(super) const TKHD_V1_RESERVED_OFFSET: usize =
    TKHD_V1_TRACK_ID_OFFSET + core::mem::size_of::<u32>();
/// `tkhd` v1 reserved-pair offset, right after `duration` (§8.3.2.2).
pub(super) const TKHD_V1_RESERVED_PAIR_OFFSET: usize =
    TKHD_V1_DURATION_OFFSET + core::mem::size_of::<u64>();
/// `tkhd` v1 trailing-reserved offset, right after `volume` (§8.3.2.2).
pub(super) const TKHD_V1_TRAILING_RESERVED_OFFSET: usize =
    TKHD_V1_VOLUME_OFFSET + core::mem::size_of::<i16>();

/// Four-CC of the Track Header Box (`tkhd`, ISO/IEC 14496-12:2026 §8.3.2).
pub const TKHD: [u8; 4] = *b"tkhd";

/// Track Header Box (`tkhd`) — §8.3.2.
/// v0: 32-bit creation_time, modification_time, duration.
/// v1: 64-bit equivalents.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct TrackHeaderBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields. (ISO/IEC 14496-12:2026 §8.3.2.)
    pub version: u8,
    /// The `tkhd` flags: bit 0 enabled, bit 1 in movie, bit 2 in preview, bit 3 size is aspect ratio. (ISO/IEC 14496-12:2026 §8.3.2.)
    pub flags: u32,
    /// The creation time as seconds since 1904-01-01 UTC; the source clock is not defined by the format. (ISO/IEC 14496-12:2026 §8.3.2.)
    pub creation_time: u64,
    /// The last modification time as seconds since 1904-01-01 UTC; the source clock is not defined by the format. (ISO/IEC 14496-12:2026 §8.3.2.)
    pub modification_time: u64,
    /// The `track_ID` of the `tkhd` this structure belongs to, unique in the file. (ISO/IEC 14496-12:2026 §8.3.2.)
    pub track_id: TrackId,
    /// The reserved word after `track_ID` (§8.3.2.2), carried verbatim.
    pub reserved: [u8; TKHD_RESERVED_LEN],
    /// The duration in the enclosing header's timescale; version 1 holds a 64-bit count. (ISO/IEC 14496-12:2026 §8.3.2.)
    pub duration: u64,
    /// The two reserved words after `duration` (§8.3.2.2), carried verbatim.
    pub reserved_2: [u8; TKHD_RESERVED_PAIR_LEN],
    /// The compositing layer of this track; lower layers are drawn first. (ISO/IEC 14496-12:2026 §8.3.2.)
    pub layer: i16,
    /// The group of tracks whose alternatives are to be presented exclusively; zero means no group. (ISO/IEC 14496-12:2026 §8.3.2.)
    pub alternate_group: i16,
    /// The preferred playback volume as an 8.8 fixed-point value; `0x0100` is full volume. (ISO/IEC 14496-12:2026 §8.3.2.)
    pub volume: i16,
    /// The reserved field after `volume` (§8.3.2.2), carried verbatim.
    pub reserved_3: [u8; TKHD_TRAILING_RESERVED_LEN],
    /// The display transformation matrix as nine 16.16 fixed-point entries in row-major order. (ISO/IEC 14496-12:2026 §8.3.2.)
    pub matrix: [i32; MATRIX_VALUES],
    /// The visual width in 16.16 fixed-point pixels. (ISO/IEC 14496-12:2026 §8.3.2.)
    pub width: u32,
    /// The visual height in 16.16 fixed-point pixels. (ISO/IEC 14496-12:2026 §8.3.2.)
    pub height: u32,
}

impl<'a> Parse<'a> for TrackHeaderBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, TKHD_MIN_LEN, "tkhd")?;
        let ver = bytes[FULLBOX_VERSION_OFFSET];
        let flags = Reader::at(bytes, FULLBOX_FLAGS_WIRE_OFFSET).u24("flags")?;
        if ver == 0 {
            need_in(bytes, TKHD_V0_LEN, "tkhd v0")?;
            let ct = u64::from(Reader::at(bytes, TKHD_V0_CREATION_TIME_OFFSET).u32("ct")?);
            let mt = u64::from(Reader::at(bytes, TKHD_V0_MODIFICATION_TIME_OFFSET).u32("mt")?);
            let tid = Reader::at(bytes, TKHD_V0_TRACK_ID_OFFSET).u32("tid")?;
            let dur = u64::from(Reader::at(bytes, TKHD_V0_DURATION_OFFSET).u32("dur")?);
            Ok(Self {
                version: ver,
                flags,
                creation_time: ct,
                modification_time: mt,
                track_id: TrackId::new(tid),
                reserved: bytes_for::<TKHD_RESERVED_LEN>(
                    bytes,
                    TKHD_V0_RESERVED_OFFSET,
                    "tkhd reserved",
                )?,
                duration: dur,
                reserved_2: bytes_for::<TKHD_RESERVED_PAIR_LEN>(
                    bytes,
                    TKHD_V0_RESERVED_PAIR_OFFSET,
                    "tkhd reserved_2",
                )?,
                layer: Reader::at(bytes, TKHD_V0_LAYER_OFFSET).i16("layer")?,
                alternate_group: Reader::at(bytes, TKHD_V0_ALTERNATE_GROUP_OFFSET)
                    .i16("alternate_group")?,
                volume: Reader::at(bytes, TKHD_V0_VOLUME_OFFSET).i16("volume")?,
                reserved_3: bytes_for::<TKHD_TRAILING_RESERVED_LEN>(
                    bytes,
                    TKHD_V0_TRAILING_RESERVED_OFFSET,
                    "tkhd reserved_3",
                )?,
                matrix: matrix_from_bytes(
                    &bytes[TKHD_V0_MATRIX_OFFSET..TKHD_V0_MATRIX_OFFSET + MATRIX_WIRE_LEN],
                )?,
                width: Reader::at(bytes, TKHD_V0_WIDTH_OFFSET).u32("width")?,
                height: Reader::at(bytes, TKHD_V0_HEIGHT_OFFSET).u32("height")?,
            })
        } else {
            need_in(bytes, TKHD_V1_LEN, "tkhd v1")?;
            // v1 body (ISO/IEC 14496-12:2026 §8.3.2): track_ID(32) + a single
            // 32-bit `reserved` (not 8) sit between modification_time and
            // duration, so duration starts at byte 36, not 40 — every field
            // from `duration` on was previously read 4 bytes early
            // (issue #1016).
            let ct = broadcast_core::wire::Reader::at(bytes, TKHD_V1_CREATION_TIME_OFFSET)
                .u64("tkhd v1")?;
            let mt = broadcast_core::wire::Reader::at(bytes, TKHD_V1_MODIFICATION_TIME_OFFSET)
                .u64("tkhd v1")?;
            let tid = Reader::at(bytes, TKHD_V1_TRACK_ID_OFFSET).u32("tid")?;
            let dur =
                broadcast_core::wire::Reader::at(bytes, TKHD_V1_DURATION_OFFSET).u64("tkhd v1")?;
            Ok(Self {
                version: ver,
                flags,
                creation_time: ct,
                modification_time: mt,
                track_id: TrackId::new(tid),
                reserved: bytes_for::<TKHD_RESERVED_LEN>(
                    bytes,
                    TKHD_V1_RESERVED_OFFSET,
                    "tkhd reserved",
                )?,
                duration: dur,
                reserved_2: bytes_for::<TKHD_RESERVED_PAIR_LEN>(
                    bytes,
                    TKHD_V1_RESERVED_PAIR_OFFSET,
                    "tkhd reserved_2",
                )?,
                layer: Reader::at(bytes, TKHD_V1_LAYER_OFFSET).i16("layer")?,
                alternate_group: Reader::at(bytes, TKHD_V1_ALTERNATE_GROUP_OFFSET)
                    .i16("alternate_group")?,
                volume: Reader::at(bytes, TKHD_V1_VOLUME_OFFSET).i16("volume")?,
                reserved_3: bytes_for::<TKHD_TRAILING_RESERVED_LEN>(
                    bytes,
                    TKHD_V1_TRAILING_RESERVED_OFFSET,
                    "tkhd reserved_3",
                )?,
                matrix: matrix_from_bytes(
                    &bytes[TKHD_V1_MATRIX_OFFSET..TKHD_V1_MATRIX_OFFSET + MATRIX_WIRE_LEN],
                )?,
                width: Reader::at(bytes, TKHD_V1_WIDTH_OFFSET).u32("width")?,
                height: Reader::at(bytes, TKHD_V1_HEIGHT_OFFSET).u32("height")?,
            })
        }
    }
}

pub(super) fn matrix_from_bytes(b: &[u8]) -> Result<[i32; MATRIX_VALUES]> {
    let mut m = [0i32; MATRIX_VALUES];
    for (i, slot) in m.iter_mut().enumerate() {
        *slot = Reader::at(b, i * MATRIX_VALUE_LEN).i32("matrix")?;
    }
    Ok(m)
}

impl Serialize for TrackHeaderBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        if self.version == 0 {
            TKHD_V0_LEN
        } else {
            TKHD_V1_LEN
        }
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "TrackHeaderBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(
            buf,
            b"tkhd",
            need,
            self.version,
            self.flags,
            true,
        )?;
        let u32_len = core::mem::size_of::<u32>();
        let u64_len = core::mem::size_of::<u64>();
        let i16_len = core::mem::size_of::<i16>();
        if self.version == 0 {
            buf[c..c + u32_len].copy_from_slice(
                &(broadcast_core::len::fit_bits(
                    self.creation_time,
                    u32::BITS,
                    "tkhd creation_time",
                )? as u32)
                    .to_be_bytes(),
            );
            c += u32_len;
            buf[c..c + u32_len].copy_from_slice(
                &(broadcast_core::len::fit_bits(
                    self.modification_time,
                    u32::BITS,
                    "tkhd modification_time",
                )? as u32)
                    .to_be_bytes(),
            );
            c += u32_len;
            buf[c..c + u32_len].copy_from_slice(&self.track_id.value().to_be_bytes());
            c += u32_len;
            buf[c..c + TKHD_RESERVED_LEN].copy_from_slice(&self.reserved);
            c += TKHD_RESERVED_LEN;
            buf[c..c + u32_len].copy_from_slice(
                &(broadcast_core::len::fit_bits(self.duration, u32::BITS, "tkhd duration")? as u32)
                    .to_be_bytes(),
            );
            c += u32_len;
            buf[c..c + TKHD_RESERVED_PAIR_LEN].copy_from_slice(&self.reserved_2);
            c += TKHD_RESERVED_PAIR_LEN;
            buf[c..c + i16_len].copy_from_slice(&self.layer.to_be_bytes());
            c += i16_len;
            buf[c..c + i16_len].copy_from_slice(&self.alternate_group.to_be_bytes());
            c += i16_len;
            buf[c..c + i16_len].copy_from_slice(&self.volume.to_be_bytes());
            c += i16_len;
            buf[c..c + TKHD_TRAILING_RESERVED_LEN].copy_from_slice(&self.reserved_3);
            c += TKHD_TRAILING_RESERVED_LEN;
        } else {
            buf[c..c + u64_len].copy_from_slice(&self.creation_time.to_be_bytes());
            c += u64_len;
            buf[c..c + u64_len].copy_from_slice(&self.modification_time.to_be_bytes());
            c += u64_len;
            buf[c..c + u32_len].copy_from_slice(&self.track_id.value().to_be_bytes());
            c += u32_len;
            buf[c..c + TKHD_RESERVED_LEN].copy_from_slice(&self.reserved);
            c += TKHD_RESERVED_LEN;
            buf[c..c + u64_len].copy_from_slice(&self.duration.to_be_bytes());
            c += u64_len;
            buf[c..c + TKHD_RESERVED_PAIR_LEN].copy_from_slice(&self.reserved_2);
            c += TKHD_RESERVED_PAIR_LEN;
            buf[c..c + i16_len].copy_from_slice(&self.layer.to_be_bytes());
            c += i16_len;
            buf[c..c + i16_len].copy_from_slice(&self.alternate_group.to_be_bytes());
            c += i16_len;
            buf[c..c + i16_len].copy_from_slice(&self.volume.to_be_bytes());
            c += i16_len;
            buf[c..c + TKHD_TRAILING_RESERVED_LEN].copy_from_slice(&self.reserved_3);
            c += TKHD_TRAILING_RESERVED_LEN;
        }
        for &m in &self.matrix {
            buf[c..c + MATRIX_VALUE_LEN].copy_from_slice(&m.to_be_bytes());
            c += MATRIX_VALUE_LEN;
        }
        buf[c..c + u32_len].copy_from_slice(&self.width.to_be_bytes());
        c += u32_len;
        buf[c..c + u32_len].copy_from_slice(&self.height.to_be_bytes());
        c += u32_len;
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// MediaHeaderBox — mdhd (ISO/IEC 14496-12:2026 §8.4.2)
// ---------------------------------------------------------------------------

/// Shortest `mdhd` prefix before its version-dependent fields.
pub(super) const MDHD_MIN_LEN: usize = FULLBOX_BODY_OFFSET;
/// `mdhd` v0 creation_time offset (§8.4.2.2).
pub(super) const MDHD_V0_CREATION_TIME_OFFSET: usize = 12;
/// `mdhd` v0 modification_time offset (§8.4.2.2).
pub(super) const MDHD_V0_MODIFICATION_TIME_OFFSET: usize = 16;
/// `mdhd` v0 timescale offset (§8.4.2.2).
pub(super) const MDHD_V0_TIMESCALE_OFFSET: usize = 20;
/// `mdhd` v0 duration offset (§8.4.2.2).
pub(super) const MDHD_V0_DURATION_OFFSET: usize = 24;
/// `mdhd` v0 language offset (§8.4.2.2).
pub(super) const MDHD_V0_LANGUAGE_OFFSET: usize = 28;
/// `mdhd` v0 box length (§8.4.2.2).
pub(super) const MDHD_V0_LEN: usize = 32;
/// `mdhd` v0 `quality` offset, right after `language` (§8.4.2.2).
pub(super) const MDHD_V0_QUALITY_OFFSET: usize =
    MDHD_V0_LANGUAGE_OFFSET + core::mem::size_of::<u16>();
/// `mdhd` v1 creation_time offset (§8.4.2.2).
pub(super) const MDHD_V1_CREATION_TIME_OFFSET: usize = 12;
/// `mdhd` v1 modification_time offset (§8.4.2.2).
pub(super) const MDHD_V1_MODIFICATION_TIME_OFFSET: usize = 20;
/// `mdhd` v1 timescale offset (§8.4.2.2).
pub(super) const MDHD_V1_TIMESCALE_OFFSET: usize = 28;
/// `mdhd` v1 duration offset (§8.4.2.2).
pub(super) const MDHD_V1_DURATION_OFFSET: usize = 32;
/// `mdhd` v1 language offset (§8.4.2.2).
pub(super) const MDHD_V1_LANGUAGE_OFFSET: usize = 40;
/// `mdhd` v1 box length (§8.4.2.2).
pub(super) const MDHD_V1_LEN: usize = 44;
/// `mdhd` v1 `quality` offset, right after `language` (§8.4.2.2).
pub(super) const MDHD_V1_QUALITY_OFFSET: usize =
    MDHD_V1_LANGUAGE_OFFSET + core::mem::size_of::<u16>();
/// `quality` and reserved fields after `language` (§8.4.2.2).
pub(super) const MDHD_QUALITY_RESERVED_LEN: usize = 2;

/// Four-CC of the Media Header Box (§8.4.2).
pub const MDHD: [u8; 4] = *b"mdhd";

/// Media Header Box (`mdhd`) — §8.4.2.
/// v0: 32-bit creation/modification/duration; v1: 64-bit.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct MediaHeaderBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields. (ISO/IEC 14496-12:2026 §8.4.2.)
    pub version: u8,
    /// The FullBox flags carried verbatim; the clause assigns no meaning to them. (ISO/IEC 14496-12:2026 §8.4.2.)
    pub flags: u32,
    /// The creation time as seconds since 1904-01-01 UTC; the source clock is not defined by the format. (ISO/IEC 14496-12:2026 §8.4.2.)
    pub creation_time: u64,
    /// The last modification time as seconds since 1904-01-01 UTC; the source clock is not defined by the format. (ISO/IEC 14496-12:2026 §8.4.2.)
    pub modification_time: u64,
    /// `timescale` as read: `None` when the box states 0, which no time in
    /// this timescale can mean (the box layer carries it; its users decide).
    /// [`Self::raw_timescale`] is the wire value.
    #[cfg_attr(feature = "serde", serde(serialize_with = "crate::ser_timescale"))]
    pub timescale: Option<Timescale>,
    /// The duration in the enclosing header's timescale; version 1 holds a 64-bit count. (ISO/IEC 14496-12:2026 §8.4.2.)
    pub duration: u64,
    /// The packed three-letter ISO-639-2/T language code: three 5-bit letters offset by 0x60. (ISO/IEC 14496-12:2026 §8.4.2.)
    pub language: u16,
    /// The trailing `quality`/`pre_defined` field (§8.4.2.2), carried
    /// verbatim.
    pub quality: u16,
}

impl MediaHeaderBox {
    /// The wire `timescale`, 0 included.
    #[must_use]
    pub fn raw_timescale(&self) -> u32 {
        self.timescale.map_or(0, Timescale::get)
    }
}

impl<'a> Parse<'a> for MediaHeaderBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, MDHD_MIN_LEN, "mdhd")?;
        let ver = bytes[FULLBOX_VERSION_OFFSET];
        let flags = Reader::at(bytes, FULLBOX_FLAGS_WIRE_OFFSET).u24("flags")?;
        if ver == 0 {
            need_in(bytes, MDHD_V0_LEN, "mdhd v0")?;
            Ok(Self {
                version: ver,
                flags,
                creation_time: u64::from(
                    Reader::at(bytes, MDHD_V0_CREATION_TIME_OFFSET).u32("creation_time")?,
                ),
                modification_time: u64::from(
                    Reader::at(bytes, MDHD_V0_MODIFICATION_TIME_OFFSET).u32("modification_time")?,
                ),
                timescale: Timescale::try_new(
                    Reader::at(bytes, MDHD_V0_TIMESCALE_OFFSET).u32("mdhd_v0_timescale")?,
                )
                .ok(),
                duration: u64::from(Reader::at(bytes, MDHD_V0_DURATION_OFFSET).u32("duration")?),
                language: Reader::at(bytes, MDHD_V0_LANGUAGE_OFFSET).u16("language")?,
                quality: Reader::at(bytes, MDHD_V0_QUALITY_OFFSET).u16("quality")?,
            })
        } else {
            need_in(bytes, MDHD_V1_LEN, "mdhd v1")?;
            Ok(Self {
                version: ver,
                flags,
                creation_time: broadcast_core::wire::Reader::at(
                    bytes,
                    MDHD_V1_CREATION_TIME_OFFSET,
                )
                .u64("mdhd v1")?,
                modification_time: broadcast_core::wire::Reader::at(
                    bytes,
                    MDHD_V1_MODIFICATION_TIME_OFFSET,
                )
                .u64("mdhd v1")?,
                timescale: Timescale::try_new(
                    Reader::at(bytes, MDHD_V1_TIMESCALE_OFFSET).u32("mdhd_v1_timescale")?,
                )
                .ok(),
                duration: broadcast_core::wire::Reader::at(bytes, MDHD_V1_DURATION_OFFSET)
                    .u64("mdhd v1")?,
                language: Reader::at(bytes, MDHD_V1_LANGUAGE_OFFSET).u16("language")?,
                quality: Reader::at(bytes, MDHD_V1_QUALITY_OFFSET).u16("quality")?,
            })
        }
    }
}

impl Serialize for MediaHeaderBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        if self.version == 0 {
            MDHD_V0_LEN
        } else {
            MDHD_V1_LEN
        }
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "MediaHeaderBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(
            buf,
            b"mdhd",
            need,
            self.version,
            self.flags,
            true,
        )?;
        let u32_len = core::mem::size_of::<u32>();
        let u64_len = core::mem::size_of::<u64>();
        let u16_len = core::mem::size_of::<u16>();
        if self.version == 0 {
            buf[c..c + u32_len].copy_from_slice(
                &(broadcast_core::len::fit_bits(
                    self.creation_time,
                    u32::BITS,
                    "mdhd creation_time",
                )? as u32)
                    .to_be_bytes(),
            );
            c += u32_len;
            buf[c..c + u32_len].copy_from_slice(
                &(broadcast_core::len::fit_bits(
                    self.modification_time,
                    u32::BITS,
                    "mdhd modification_time",
                )? as u32)
                    .to_be_bytes(),
            );
            c += u32_len;
            buf[c..c + u32_len].copy_from_slice(&self.raw_timescale().to_be_bytes());
            c += u32_len;
            buf[c..c + u32_len].copy_from_slice(
                &(broadcast_core::len::fit_bits(self.duration, u32::BITS, "mdhd duration")? as u32)
                    .to_be_bytes(),
            );
            c += u32_len;
            buf[c..c + u16_len].copy_from_slice(&self.language.to_be_bytes());
            c += u16_len;
        } else {
            buf[c..c + u64_len].copy_from_slice(&self.creation_time.to_be_bytes());
            c += u64_len;
            buf[c..c + u64_len].copy_from_slice(&self.modification_time.to_be_bytes());
            c += u64_len;
            buf[c..c + u32_len].copy_from_slice(&self.raw_timescale().to_be_bytes());
            c += u32_len;
            buf[c..c + u64_len].copy_from_slice(&self.duration.to_be_bytes());
            c += u64_len;
            buf[c..c + u16_len].copy_from_slice(&self.language.to_be_bytes());
            c += u16_len;
        }
        buf[c..c + MDHD_QUALITY_RESERVED_LEN].copy_from_slice(&self.quality.to_be_bytes());
        Ok(c + MDHD_QUALITY_RESERVED_LEN)
    }
}

// ---------------------------------------------------------------------------
// HandlerBox — hdlr (ISO/IEC 14496-12:2026 §8.4.3)
// ---------------------------------------------------------------------------

/// Shortest `hdlr` prefix ending at `handler_type` (§8.4.3.2).
pub(super) const HDLR_MIN_LEN: usize = 24;
/// Byte offset of `handler_type` (§8.4.3.2).
pub(super) const HDLR_HANDLER_TYPE_OFFSET: usize = 16;
/// Byte offset of the handler `name` string (§8.4.3.2).
pub(super) const HDLR_NAME_OFFSET: usize = 32;
/// Fixed `hdlr` body after the FullBox fields (§8.4.3.2).
pub(super) const HDLR_FIXED_BODY_LEN: usize = 20;
/// Width of the `pre_defined` field (§8.4.3.2).
pub(super) const HDLR_PRE_DEFINED_LEN: usize = 4;
/// Byte offset of `pre_defined` (§8.4.3.2).
pub(super) const HDLR_PRE_DEFINED_OFFSET: usize = 12;
/// Reserved bytes after `handler_type` (§8.4.3.2).
pub const HDLR_RESERVED_LEN: usize = 12;

/// Four-CC of the Handler Box (§8.4.3).
pub const HDLR: [u8; 4] = *b"hdlr";

/// Handler Box (`hdlr`) — §8.4.3.
/// Declares the media handler type (`vide`, `soun`, etc.) and an optional name.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct HandlerBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields. (ISO/IEC 14496-12:2026 §8.4.3.)
    pub version: u8,
    /// The FullBox flags carried verbatim for an exact rewrite. (ISO/IEC 14496-12:2026 §8.4.3.)
    pub flags: u32,
    /// The `pre_defined` field (§8.4.3.2). ISO files write 0; a QuickTime
    /// file's own convention puts the component type there (`mhlr`/`dhlr`),
    /// which is carried verbatim so a `.mov` round-trips.
    pub pre_defined: u32,
    /// The four-character handler type, such as `vide` or `soun`, naming the media handler. (ISO/IEC 14496-12:2026 §8.4.3.)
    pub handler_type: [u8; BOX_TYPE_SIZE],
    /// The 12 reserved bytes after `handler_type` (§8.4.3.2), carried verbatim:
    /// Apple writes its manufacturer code and flags there.
    pub reserved: [u8; HDLR_RESERVED_LEN],
    /// The null-terminated handler name as raw bytes, carried verbatim for a byte-exact rewrite. (ISO/IEC 14496-12:2026 §8.4.3.)
    pub name: Vec<u8>,
}

impl HandlerBox {
    /// The registered handler type this box declares.
    #[must_use]
    pub fn handler(&self) -> crate::registered::HandlerType {
        crate::registered::HandlerType::from_fourcc(self.handler_type)
    }
}

impl<'a> Parse<'a> for HandlerBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let box_bytes = crate::box_types::parse_box(bytes)?.0.bytes;
        let compact = crate::box_types::compact_form(box_bytes)?;
        let bytes: &[u8] = &compact;
        need_in(bytes, HDLR_MIN_LEN, "hdlr")?;
        let ver = bytes[FULLBOX_VERSION_OFFSET];
        let flags = Reader::at(bytes, FULLBOX_FLAGS_WIRE_OFFSET).u24("flags")?;
        let pre_defined = Reader::at(bytes, HDLR_PRE_DEFINED_OFFSET).u32("pre_defined")?;
        let handler_type = Reader::at(bytes, HDLR_HANDLER_TYPE_OFFSET).fourcc("handler_type")?;
        let mut reserved = [0u8; HDLR_RESERVED_LEN];
        reserved.copy_from_slice(
            bytes
                .get(HDLR_HANDLER_TYPE_OFFSET + BOX_TYPE_SIZE..HDLR_NAME_OFFSET)
                .ok_or(Error::BufferTooShort(BufferTooShort::new(
                    HDLR_NAME_OFFSET,
                    bytes.len(),
                    "hdlr reserved",
                )))?,
        );
        let name = if bytes.len() > HDLR_NAME_OFFSET {
            bytes[HDLR_NAME_OFFSET..].to_vec()
        } else {
            Vec::new()
        };
        Ok(Self {
            version: ver,
            flags,
            pre_defined,
            handler_type,
            reserved,
            name,
        })
    }
}

impl Serialize for HandlerBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        crate::box_types::box_len(
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + HDLR_FIXED_BODY_LEN + self.name.len(),
        )
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "HandlerBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(
            buf,
            b"hdlr",
            need,
            self.version,
            self.flags,
            false,
        )?;
        // pre_defined(32), carried from the source rather than skipped
        // (r04-W45): a QuickTime file keeps its component type here.
        buf[c..c + HDLR_PRE_DEFINED_LEN].copy_from_slice(&self.pre_defined.to_be_bytes());
        c += HDLR_PRE_DEFINED_LEN;
        buf[c..c + BOX_TYPE_SIZE].copy_from_slice(&self.handler_type);
        c += BOX_TYPE_SIZE;
        // reserved[3] (12 bytes), carried from the source rather than skipped
        // (r04-W45): Apple writes its manufacturer code here.
        buf[c..c + HDLR_RESERVED_LEN].copy_from_slice(&self.reserved);
        c += HDLR_RESERVED_LEN;
        if !self.name.is_empty() {
            buf[c..c + self.name.len()].copy_from_slice(&self.name);
        }
        Ok(c + self.name.len())
    }
}

// ---------------------------------------------------------------------------
// VideoMediaHeaderBox — vmhd (ISO/IEC 14496-12:2026 §12.1.2)
// ---------------------------------------------------------------------------

/// Shortest `vmhd` body (§12.1.2).
pub(super) const VMHD_MIN_LEN: usize = 20;
/// Byte offset of `graphicsmode` (§12.1.2).
pub(super) const VMHD_GRAPHICSMODE_OFFSET: usize = 12;
/// Byte offset of `opcolor` (§12.1.2).
pub(super) const VMHD_OPCOLOR_OFFSET: usize = 14;
/// Number of `opcolor` components (§12.1.2).
pub const OPCOLOR_VALUES: usize = 3;
/// `vmhd` body length after the FullBox fields (§12.1.2).
pub(super) const VMHD_BODY_LEN: usize = 8;

/// Video Media Header Box (`vmhd`) — §12.1.2.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct VideoMediaHeaderBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields. (ISO/IEC 14496-12:2026 §12.1.2.)
    pub version: u8,
    /// The FullBox flags carried verbatim for an exact rewrite. (ISO/IEC 14496-12:2026 §12.1.2.)
    pub flags: u32,
    /// The graphics compositing mode of the video media header; 0 is the normal copy mode. (ISO/IEC 14496-12:2026 §12.1.2.)
    pub graphicsmode: u16,
    /// The three red, green and blue graphics-mode colour components of `vmhd`. (ISO/IEC 14496-12:2026 §12.1.2.)
    pub opcolor: [u16; OPCOLOR_VALUES],
}

impl<'a> Parse<'a> for VideoMediaHeaderBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, VMHD_MIN_LEN, "vmhd")?;
        let ver = bytes[FULLBOX_VERSION_OFFSET];
        let flags = Reader::at(bytes, FULLBOX_FLAGS_WIRE_OFFSET).u24("flags")?;
        let mut opcolor = [0u16; OPCOLOR_VALUES];
        for (i, slot) in opcolor.iter_mut().enumerate() {
            *slot = Reader::at(bytes, VMHD_OPCOLOR_OFFSET + i * core::mem::size_of::<u16>())
                .u16("vmhd_opcolor")?;
        }
        Ok(Self {
            version: ver,
            flags,
            graphicsmode: Reader::at(bytes, VMHD_GRAPHICSMODE_OFFSET).u16("graphicsmode")?,
            opcolor,
        })
    }
}

impl Serialize for VideoMediaHeaderBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + VMHD_BODY_LEN
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "VideoMediaHeaderBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(
            buf,
            b"vmhd",
            need,
            self.version,
            self.flags,
            true,
        )?;
        let u16_len = core::mem::size_of::<u16>();
        buf[c..c + u16_len].copy_from_slice(&self.graphicsmode.to_be_bytes());
        c += u16_len;
        for color in &self.opcolor {
            buf[c..c + u16_len].copy_from_slice(&color.to_be_bytes());
            c += u16_len;
        }
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// SoundMediaHeaderBox — smhd (ISO/IEC 14496-12:2026 §12.2.2)
// ---------------------------------------------------------------------------

/// Shortest `smhd` body (§12.2.2).
pub(super) const SMHD_MIN_LEN: usize = 16;
/// Byte offset of `balance` (§12.2.2).
pub(super) const SMHD_BALANCE_OFFSET: usize = 12;
/// `smhd` body length after the FullBox fields (§12.2.2).
pub(super) const SMHD_BODY_LEN: usize = 4;
/// Reserved field after `balance` (§12.2.2).
pub(super) const SMHD_RESERVED_LEN: usize = 2;
/// `smhd` reserved-field offset, right after `balance` (§12.2.2).
pub(super) const SMHD_RESERVED_OFFSET: usize = SMHD_BALANCE_OFFSET + core::mem::size_of::<i16>();

/// Sound Media Header Box (`smhd`) — §12.2.2.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SoundMediaHeaderBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields. (ISO/IEC 14496-12:2026 §12.2.2.)
    pub version: u8,
    /// The FullBox flags carried verbatim for an exact rewrite. (ISO/IEC 14496-12:2026 §12.2.2.)
    pub flags: u32,
    /// The stereo balance as an 8.8 fixed-point value: -1.0 left, 0.0 centre, 1.0 right. (ISO/IEC 14496-12:2026 §12.2.2.)
    pub balance: i16,
    /// The reserved field after `balance` (§12.2.2), carried verbatim.
    pub reserved: [u8; SMHD_RESERVED_LEN],
}

impl<'a> Parse<'a> for SoundMediaHeaderBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, SMHD_MIN_LEN, "smhd")?;
        let ver = bytes[FULLBOX_VERSION_OFFSET];
        let flags = Reader::at(bytes, FULLBOX_FLAGS_WIRE_OFFSET).u24("flags")?;
        Ok(Self {
            version: ver,
            flags,
            balance: Reader::at(bytes, SMHD_BALANCE_OFFSET).i16("balance")?,
            reserved: bytes_for::<SMHD_RESERVED_LEN>(bytes, SMHD_RESERVED_OFFSET, "smhd reserved")?,
        })
    }
}

impl Serialize for SoundMediaHeaderBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + SMHD_BODY_LEN
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SoundMediaHeaderBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(
            buf,
            b"smhd",
            need,
            self.version,
            self.flags,
            true,
        )?;
        let i16_len = core::mem::size_of::<i16>();
        buf[c..c + i16_len].copy_from_slice(&self.balance.to_be_bytes());
        c += i16_len;
        buf[c..c + SMHD_RESERVED_LEN].copy_from_slice(&self.reserved);
        c += SMHD_RESERVED_LEN;
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// NullMediaHeaderBox — nmhd (ISO/IEC 14496-12:2026 §8.4.5.2)
// HintMediaHeaderBox — hmhd (§12.4.3.1)
// VolumetricVisualMediaHeaderBox — vvhd (§12.9.2)
// ---------------------------------------------------------------------------

/// Four-CC of the Null Media Header Box (`nmhd`, §8.4.5.2).
pub const NMHD: [u8; BOX_TYPE_SIZE] = *b"nmhd";
/// Four-CC of the Hint Media Header Box (`hmhd`, §12.4.3.1).
pub const HMHD: [u8; BOX_TYPE_SIZE] = *b"hmhd";
/// Four-CC of the Volumetric Visual Media Header Box (`vvhd`, §12.9.2).
pub const VVHD: [u8; BOX_TYPE_SIZE] = *b"vvhd";
/// Four-CC of the Subtitle Media Header Box (`sthd`, §12.6.2).
pub const STHD: [u8; BOX_TYPE_SIZE] = *b"sthd";
/// `hmhd` body length after the FullBox fields (§12.4.3.1).
pub(super) const HMHD_BODY_LEN: usize = 16;
/// Body offset of `maxbitrate`, after the two 16-bit PDU sizes (§12.4.3.1).
pub(super) const HMHD_MAX_BITRATE_OFFSET: usize = 2 * core::mem::size_of::<u16>();
/// Body offset of `avgbitrate` (§12.4.3.1).
pub(super) const HMHD_AVG_BITRATE_OFFSET: usize =
    HMHD_MAX_BITRATE_OFFSET + core::mem::size_of::<u32>();
/// Body offset of the trailing reserved word (§12.4.3.1).
pub(super) const HMHD_RESERVED_OFFSET: usize =
    HMHD_AVG_BITRATE_OFFSET + core::mem::size_of::<u32>();

/// Null Media Header Box (`nmhd`) — ISO/IEC 14496-12:2026 §8.4.5.2.
///
/// The header a stream with no media-specific header of its own uses: only
/// the FullBox fields, whose flags the clause reserves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct NullMediaHeaderBox {
    version: u8,
    flags: u32,
}

impl NullMediaHeaderBox {
    /// A version-0 header with every flag clear.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The FullBox version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, FULLBOX_EXTRA_SIZE, "nmhd")?;
        Ok(Self {
            version: body[0],
            flags: Reader::at(body, 1).u24("flags")? & FULLBOX_FLAGS_MASK,
        })
    }
}

impl<'a> Parse<'a> for NullMediaHeaderBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE, "nmhd")?;
        if bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] != NMHD {
            return Err(Error::UnexpectedBox { expected: "nmhd" });
        }
        Self::parse_body(crate::box_types::box_body(
            bytes,
            FULLBOX_EXTRA_SIZE,
            "nmhd",
        )?)
    }
}

impl Serialize for NullMediaHeaderBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "NullMediaHeaderBox")?;
        write_full_box_header(buf, &NMHD, need, self.version, self.flags, false)
    }
}

/// Subtitle Media Header Box (`sthd`) — ISO/IEC 14496-12:2026 §12.6.2.
///
/// The header every subtitle track carries in its `minf`: only the FullBox
/// fields, and the clause fixes both to zero.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SubtitleMediaHeaderBox {
    version: u8,
    flags: u32,
}

impl SubtitleMediaHeaderBox {
    /// A version-0 header with every flag clear.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The FullBox version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, FULLBOX_EXTRA_SIZE, "sthd")?;
        Ok(Self {
            version: body[0],
            flags: Reader::at(body, 1).u24("flags")? & FULLBOX_FLAGS_MASK,
        })
    }
}

impl<'a> Parse<'a> for SubtitleMediaHeaderBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE, "sthd")?;
        if bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] != STHD {
            return Err(Error::UnexpectedBox { expected: "sthd" });
        }
        Self::parse_body(crate::box_types::box_body(
            bytes,
            FULLBOX_EXTRA_SIZE,
            "sthd",
        )?)
    }
}

impl Serialize for SubtitleMediaHeaderBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        crate::box_types::box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SubtitleMediaHeaderBox")?;
        write_full_box_header(buf, &STHD, need, self.version, self.flags, false)
    }
}

/// Hint Media Header Box (`hmhd`) — ISO/IEC 14496-12:2026 §12.4.3.1.
///
/// The protocol-independent information every hint track declares: PDU sizes
/// and bitrates.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct HintMediaHeaderBox {
    version: u8,
    flags: u32,
    max_pdu_size: u16,
    avg_pdu_size: u16,
    max_bitrate: u32,
    avg_bitrate: u32,
    reserved: u32,
}

impl HintMediaHeaderBox {
    /// A version-0 header with the given PDU sizes and bitrates.
    #[must_use]
    pub fn new(max_pdu_size: u16, avg_pdu_size: u16, max_bitrate: u32, avg_bitrate: u32) -> Self {
        Self {
            version: 0,
            flags: 0,
            max_pdu_size,
            avg_pdu_size,
            max_bitrate,
            avg_bitrate,
            reserved: 0,
        }
    }

    /// The FullBox version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `maxPDUsize`, in bytes.
    #[must_use]
    pub const fn max_pdu_size(&self) -> u16 {
        self.max_pdu_size
    }

    /// `avgPDUsize`, in bytes.
    #[must_use]
    pub const fn avg_pdu_size(&self) -> u16 {
        self.avg_pdu_size
    }

    /// `maxbitrate`, in bits per second.
    #[must_use]
    pub const fn max_bitrate(&self) -> u32 {
        self.max_bitrate
    }

    /// `avgbitrate`, in bits per second.
    #[must_use]
    pub const fn avg_bitrate(&self) -> u32 {
        self.avg_bitrate
    }

    /// The syntax's trailing reserved word (§12.4.3.1).
    #[must_use]
    pub const fn reserved(&self) -> u32 {
        self.reserved
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, FULLBOX_EXTRA_SIZE + HMHD_BODY_LEN, "hmhd")?;
        let cursor = FULLBOX_EXTRA_SIZE;
        Ok(Self {
            version: body[0],
            flags: Reader::at(body, 1).u24("flags")? & FULLBOX_FLAGS_MASK,
            max_pdu_size: Reader::at(body, cursor).u16("max_pdu_size")?,
            avg_pdu_size: Reader::at(body, cursor + core::mem::size_of::<u16>())
                .u16("avg_pdu_size")?,
            max_bitrate: Reader::at(body, cursor + HMHD_MAX_BITRATE_OFFSET).u32("max_bitrate")?,
            avg_bitrate: Reader::at(body, cursor + HMHD_AVG_BITRATE_OFFSET).u32("avg_bitrate")?,
            reserved: Reader::at(body, cursor + HMHD_RESERVED_OFFSET).u32("reserved")?,
        })
    }
}

impl<'a> Parse<'a> for HintMediaHeaderBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(
            bytes,
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + HMHD_BODY_LEN,
            "hmhd",
        )?;
        if bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] != HMHD {
            return Err(Error::UnexpectedBox { expected: "hmhd" });
        }
        Self::parse_body(crate::box_types::box_body(
            bytes,
            FULLBOX_EXTRA_SIZE + HMHD_BODY_LEN,
            "hmhd",
        )?)
    }
}

impl Serialize for HintMediaHeaderBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + HMHD_BODY_LEN
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "HintMediaHeaderBox")?;
        let mut cursor = write_full_box_header(buf, &HMHD, need, self.version, self.flags, false)?;
        let u16_len = core::mem::size_of::<u16>();
        let u32_len = core::mem::size_of::<u32>();
        for value in [self.max_pdu_size, self.avg_pdu_size] {
            buf[cursor..cursor + u16_len].copy_from_slice(&value.to_be_bytes());
            cursor += u16_len;
        }
        for value in [self.max_bitrate, self.avg_bitrate, self.reserved] {
            buf[cursor..cursor + u32_len].copy_from_slice(&value.to_be_bytes());
            cursor += u32_len;
        }
        Ok(cursor)
    }
}

/// Volumetric Visual Media Header Box (`vvhd`) — ISO/IEC 14496-12:2026
/// §12.9.2.
///
/// The header every volumetric visual track carries: only the FullBox fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct VolumetricVisualMediaHeaderBox {
    version: u8,
    flags: u32,
}

impl VolumetricVisualMediaHeaderBox {
    /// A version-0 header with every flag clear.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The FullBox version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, FULLBOX_EXTRA_SIZE, "vvhd")?;
        Ok(Self {
            version: body[0],
            flags: Reader::at(body, 1).u24("flags")? & FULLBOX_FLAGS_MASK,
        })
    }
}

impl<'a> Parse<'a> for VolumetricVisualMediaHeaderBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE, "vvhd")?;
        if bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] != VVHD {
            return Err(Error::UnexpectedBox { expected: "vvhd" });
        }
        Self::parse_body(crate::box_types::box_body(
            bytes,
            FULLBOX_EXTRA_SIZE,
            "vvhd",
        )?)
    }
}

impl Serialize for VolumetricVisualMediaHeaderBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "VolumetricVisualMediaHeaderBox")?;
        write_full_box_header(buf, &VVHD, need, self.version, self.flags, false)
    }
}

/// The media information header one `minf` carries — ISO/IEC 14496-12:2026
/// §8.4.5.
///
/// Exactly one specific media header belongs in a `minf`; this is the crate's
/// typed view of the ones it models.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum MediaInformationHeader {
    /// `vmhd` — [`VideoMediaHeaderBox`] (§12.1.2).
    Video(VideoMediaHeaderBox),
    /// `smhd` — [`SoundMediaHeaderBox`] (§12.2.2).
    Sound(SoundMediaHeaderBox),
    /// `nmhd` — [`NullMediaHeaderBox`] (§8.4.5.2).
    Null(NullMediaHeaderBox),
    /// `hmhd` — [`HintMediaHeaderBox`] (§12.4.3.1).
    Hint(HintMediaHeaderBox),
    /// `vvhd` — [`VolumetricVisualMediaHeaderBox`] (§12.9.2).
    Volumetric(VolumetricVisualMediaHeaderBox),
    /// `sthd` — [`SubtitleMediaHeaderBox`] (§12.6.2).
    Subtitle(SubtitleMediaHeaderBox),
}

impl MediaInformationHeader {
    /// The header's four-CC.
    #[must_use]
    pub const fn fourcc(&self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Video(_) => *b"vmhd",
            Self::Sound(_) => *b"smhd",
            Self::Null(_) => NMHD,
            Self::Hint(_) => HMHD,
            Self::Volumetric(_) => VVHD,
            Self::Subtitle(_) => STHD,
        }
    }
}

// ---------------------------------------------------------------------------
// DataReferenceBox — dref (ISO/IEC 14496-12:2026 §8.7.2)
// ---------------------------------------------------------------------------

pub(super) const URL_ENTRY_TYPE: [u8; BOX_TYPE_SIZE] = *b"url ";
pub(super) const URN_ENTRY_TYPE: [u8; BOX_TYPE_SIZE] = *b"urn ";
pub(super) const IMDA_ENTRY_TYPE: [u8; BOX_TYPE_SIZE] = *b"imdt";
pub(super) const SEQ_NUM_IMDA_ENTRY_TYPE: [u8; BOX_TYPE_SIZE] = *b"snim";
/// Four-CC of the QuickTime alias data reference entry.
pub const ALIS_ENTRY_TYPE: [u8; BOX_TYPE_SIZE] = *b"alis";
/// The data reference flag meaning the media data is in the same file.
pub(crate) const DATA_ENTRY_SELF_CONTAINED: u32 = 0x0000_0001;
/// Length of the NUL terminator after a `urn ` entry name (§8.7.2.2).
pub(super) const URN_NAME_TERMINATOR_LEN: usize = 1;

/// Data Reference Box (`dref`) — §8.7.2.
/// Contains a list of data entry boxes ([`DataEntry`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DataReferenceBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields. (ISO/IEC 14496-12:2026 §8.7.2.)
    pub version: u8,
    /// The FullBox 24-bit `flags`; interpreted per the clause for this box. (ISO/IEC 14496-12:2026 §8.7.2.)
    pub flags: u32,
    /// The table entries in wire order, one per described run, sample, chunk or reference. (ISO/IEC 14496-12:2026 §8.7.2.)
    pub entries: Vec<DataEntry>,
    /// Bytes after the last entry the count declares (§8.7.2.1), carried
    /// verbatim so a rewrite is exact. Not a field of the box.
    pub(super) trailing: Vec<u8>,
}

impl DataReferenceBox {
    /// A `dref` of `entries` with no bytes past the declared table.
    #[must_use]
    pub fn new(version: u8, flags: u32, entries: Vec<DataEntry>) -> Self {
        Self {
            version,
            flags,
            entries,
            trailing: Vec::new(),
        }
    }

    /// The bytes after the last declared entry, in wire order.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Keep bytes the declared entry table does not account for.
    #[must_use]
    pub fn with_trailing(mut self, trailing: Vec<u8>) -> Self {
        self.trailing = trailing;
        self
    }
}

/// One entry of a `dref` (§8.7.2.2): the entry four-CC is preserved, so a
/// `urn `, `imdt` or `snim` entry round-trips as itself.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum DataEntry {
    /// `url ` — [`DataEntryUrlBox`].
    Url(DataEntryUrlBox),
    /// `urn ` — [`DataEntryUrnBox`].
    Urn(DataEntryUrnBox),
    /// `imdt` (2026) — [`DataEntryImdaBox`].
    Imda(DataEntryImdaBox),
    /// `snim` (2026) — [`DataEntrySeqNumImdaBox`].
    SeqNumImda(DataEntrySeqNumImdaBox),
    /// `alis` in its self-reference form — [`DataEntryAliasBox`].
    Alias(DataEntryAliasBox),
    /// An entry type this crate does not model (for example a QuickTime
    /// `alis` carrying a Mac OS alias record), kept with its body.
    Other(OpaqueBox),
}

impl From<DataEntryUrlBox> for DataEntry {
    fn from(b: DataEntryUrlBox) -> Self {
        Self::Url(b)
    }
}

impl DataEntry {
    fn parse(bytes: &[u8]) -> Result<Self> {
        need_in(bytes, BOX_HEADER_MIN_SIZE, "dref entry")?;
        let ty = Reader::at(bytes, BOX_TYPE_OFFSET).fourcc("ty")?;
        match ty {
            URL_ENTRY_TYPE => Ok(Self::Url(DataEntryUrlBox::parse(bytes)?)),
            URN_ENTRY_TYPE => Ok(Self::Urn(DataEntryUrnBox::parse(bytes)?)),
            IMDA_ENTRY_TYPE => Ok(Self::Imda(DataEntryImdaBox::parse(bytes)?)),
            SEQ_NUM_IMDA_ENTRY_TYPE => Ok(Self::SeqNumImda(DataEntrySeqNumImdaBox::parse(bytes)?)),
            ALIS_ENTRY_TYPE if DataEntryAliasBox::is_self_reference(bytes)? => {
                Ok(Self::Alias(DataEntryAliasBox::parse(bytes)?))
            }
            _ => {
                let item = crate::box_types::parse_box(bytes)?.0;
                let mut opaque = OpaqueBox::new(ty, item.payload().to_vec());
                opaque.to_end = item.to_end();
                opaque.largesize = item.has_largesize();
                Ok(Self::Other(opaque))
            }
        }
    }
}

impl Serialize for DataEntry {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        match self {
            Self::Url(b) => b.serialized_len(),
            Self::Urn(b) => b.serialized_len(),
            Self::Imda(b) => b.serialized_len(),
            Self::SeqNumImda(b) => b.serialized_len(),
            Self::Alias(b) => b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Url(b) => b.serialize_into(buf),
            Self::Urn(b) => b.serialize_into(buf),
            Self::Imda(b) => b.serialize_into(buf),
            Self::SeqNumImda(b) => b.serialize_into(buf),
            Self::Alias(b) => b.serialize_into(buf),
            Self::Other(b) => Ok(b.serialize_into(buf)?),
        }
    }
}

impl<'a> Parse<'a> for DataReferenceBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let box_bytes = crate::box_types::parse_box(bytes)?.0.bytes;
        let compact = crate::box_types::compact_form(box_bytes)?;
        let bytes: &[u8] = &compact;
        need_in(bytes, FLAT_TABLE_HEADER_LEN, "dref")?;
        let ver = bytes[FLAT_TABLE_VERSION_OFFSET];
        let flags = Reader::at(bytes, FLAT_TABLE_FLAGS_OFFSET).u24("flags")?;
        let count = Reader::at(bytes, FLAT_TABLE_COUNT_OFFSET).u32("count")? as usize;
        check_entry_count(
            bytes.len().saturating_sub(FLAT_TABLE_HEADER_LEN),
            BOX_HEADER_MIN_SIZE,
            count,
            "dref.entry_count",
        )?;
        let mut entries = Vec::with_capacity(bounded_entry_count(
            bytes.len().saturating_sub(FLAT_TABLE_HEADER_LEN),
            BOX_HEADER_MIN_SIZE,
            count,
        ));
        let mut rest = &bytes[FLAT_TABLE_HEADER_LEN..];
        let mut trailing = Vec::new();
        for _ in 0..count {
            let (item, used) = crate::box_types::parse_box(rest)?;
            entries.push(DataEntry::parse(item.bytes)?);
            rest = &rest[used..];
        }
        if !rest.is_empty() {
            // The declared table does not account for these bytes, but the box
            // is one the readers need: carry them so the rewrite is exact
            // rather than refusing a table that is still complete.
            trailing = rest.to_vec();
        }
        Ok(Self {
            version: ver,
            flags,
            entries,
            trailing,
        })
    }
}

impl Serialize for DataReferenceBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>();
        for e in &self.entries {
            n += e.serialized_len();
        }
        crate::box_types::box_len(n + self.trailing.len())
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "DataReferenceBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(
            buf,
            b"dref",
            need,
            self.version,
            self.flags,
            false,
        )?;
        let entry_count = broadcast_core::len::fit_u32(self.entries.len(), "entry_count")?;
        let u32_len = core::mem::size_of::<u32>();
        buf[c..c + u32_len].copy_from_slice(&entry_count.to_be_bytes());
        c += u32_len;
        for entry in &self.entries {
            c += entry.serialize_into(&mut buf[c..])?;
        }
        buf[c..c + self.trailing.len()].copy_from_slice(&self.trailing);
        Ok(c + self.trailing.len())
    }
}

// ---------------------------------------------------------------------------
// DataEntryUrlBox — url  (ISO/IEC 14496-12:2026 §8.7.2)
// ---------------------------------------------------------------------------

/// Data Entry URL Box (`url `) — §8.7.2.
/// When `flags & 1` is set, the media data is in this file (self-contained).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DataEntryUrlBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields. (ISO/IEC 14496-12:2026 §8.7.2.)
    pub version: u8,
    /// The FullBox 24-bit `flags`; interpreted per the clause for this box. (ISO/IEC 14496-12:2026 §8.7.2.)
    pub flags: u32,
    /// The null-terminated media location as raw bytes, kept with its terminator for an exact rewrite. (ISO/IEC 14496-12:2026 §8.7.2.)
    pub location: Vec<u8>,
}

impl<'a> Parse<'a> for DataEntryUrlBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let box_bytes = crate::box_types::parse_box(bytes)?.0.bytes;
        let compact = crate::box_types::compact_form(box_bytes)?;
        let bytes: &[u8] = &compact;
        need_in(bytes, FULLBOX_BODY_OFFSET, "url")?;
        let ver = bytes[FULLBOX_VERSION_OFFSET];
        let flags = Reader::at(bytes, FULLBOX_FLAGS_WIRE_OFFSET).u24("flags")?;
        let location = if bytes.len() > FULLBOX_BODY_OFFSET {
            bytes[FULLBOX_BODY_OFFSET..].to_vec()
        } else {
            Vec::new()
        };
        Ok(Self {
            version: ver,
            flags,
            location,
        })
    }
}

impl Serialize for DataEntryUrlBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        crate::box_types::box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + self.location.len())
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "DataEntryUrlBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(
            buf,
            b"url ",
            need,
            self.version,
            self.flags,
            false,
        )?;
        if !self.location.is_empty() {
            buf[c..c + self.location.len()].copy_from_slice(&self.location);
            c += self.location.len();
        }
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// DataEntryUrnBox / DataEntryImdaBox / DataEntrySeqNumImdaBox — urn , imdt, snim
// (ISO/IEC 14496-12:2026 §8.7.2.2)
// ---------------------------------------------------------------------------

pub(super) fn parse_data_entry_header(
    bytes: &[u8],
    expected: [u8; BOX_TYPE_SIZE],
    what: &'static str,
) -> Result<(u8, u32, Vec<u8>)> {
    let compact = crate::box_types::compact_form(bytes)?;
    need_in(&compact, FULLBOX_BODY_OFFSET, what)?;
    if compact[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] != expected {
        return Err(Error::InvalidValue(
            broadcast_core::error::InvalidValue::new(
                "box_type",
                u64::from(Reader::at(&compact, BOX_TYPE_OFFSET).u32("value")?),
                what,
            ),
        ));
    }
    let flags = Reader::at(&compact, FULLBOX_FLAGS_WIRE_OFFSET).u24("flags")?;
    Ok((
        compact[FULLBOX_VERSION_OFFSET],
        flags,
        compact[FULLBOX_BODY_OFFSET..].to_vec(),
    ))
}

pub(super) fn write_data_entry_header(
    buf: &mut [u8],
    ty: &[u8; BOX_TYPE_SIZE],
    need: usize,
    version: u8,
    flags: u32,
) -> Result<usize> {
    crate::box_types::write_full_box_header(buf, ty, need, version, flags, false)
}

/// Data Entry URN Box (`urn `) — §8.7.2.2: `utf8string name; utf8string
/// location`. `name` is required; `location` is optional and kept with its
/// terminator exactly as on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DataEntryUrnBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields. (ISO/IEC 14496-12:2026 §8.7.2.2)
    pub version: u8,
    /// The FullBox 24-bit `flags`; interpreted per the clause for this box. (ISO/IEC 14496-12:2026 §8.7.2.2)
    pub flags: u32,
    /// `name` without its NUL terminator.
    pub name: Vec<u8>,
    /// Everything after the `name` terminator (`location`, usually with its
    /// own terminator).
    pub location: Vec<u8>,
}

impl<'a> Parse<'a> for DataEntryUrnBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, flags, rest) =
            parse_data_entry_header(bytes, URN_ENTRY_TYPE, "expected urn ")?;
        let nul = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or(Error::InvalidInput(
                "urn entry: name is not NUL-terminated (ISO/IEC 14496-12:2026 §8.7.2.2)",
            ))?;
        Ok(Self {
            version,
            flags,
            name: rest[..nul].to_vec(),
            location: rest[nul + URN_NAME_TERMINATOR_LEN..].to_vec(),
        })
    }
}

impl Serialize for DataEntryUrnBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        crate::box_types::box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + self.name.len()
                + URN_NAME_TERMINATOR_LEN
                + self.location.len(),
        )
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        if self.name.contains(&0) {
            return Err(Error::InvalidInput("urn entry: name contains a NUL byte"));
        }
        let need = self.serialized_len();
        need_out(buf, need, "DataEntryUrnBox")?;
        let mut c = write_data_entry_header(buf, &URN_ENTRY_TYPE, need, self.version, self.flags)?;
        buf[c..c + self.name.len()].copy_from_slice(&self.name);
        c += self.name.len();
        buf[c] = 0;
        c += URN_NAME_TERMINATOR_LEN;
        buf[c..c + self.location.len()].copy_from_slice(&self.location);
        c += self.location.len();
        Ok(c)
    }
}

/// Data Entry IMDA Box (`imdt`, 2026) — §8.7.2.2: references the
/// IdentifiedMediaDataBox whose `imda_identifier` equals `imda_ref_identifier`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DataEntryImdaBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields. (ISO/IEC 14496-12:2026 §8.7.2.2)
    pub version: u8,
    /// The FullBox 24-bit `flags`; interpreted per the clause for this box. (ISO/IEC 14496-12:2026 §8.7.2.2)
    pub flags: u32,
    /// The identifier matching the `imda_identifier` of the referenced `imda` box. (ISO/IEC 14496-12:2026 §8.7.2.2)
    pub imda_ref_identifier: u32,
}

impl<'a> Parse<'a> for DataEntryImdaBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, flags, rest) =
            parse_data_entry_header(bytes, IMDA_ENTRY_TYPE, "expected imdt")?;
        need_in(
            &rest,
            core::mem::size_of::<u32>(),
            "imdt imda_ref_identifier",
        )?;
        Ok(Self {
            version,
            flags,
            imda_ref_identifier: Reader::at(&rest, 0).u32("imda_ref_identifier")?,
        })
    }
}

impl Serialize for DataEntryImdaBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        crate::box_types::box_len(
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>(),
        )
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "DataEntryImdaBox")?;
        let mut c = write_data_entry_header(buf, &IMDA_ENTRY_TYPE, need, self.version, self.flags)?;
        let u32_len = core::mem::size_of::<u32>();
        buf[c..c + u32_len].copy_from_slice(&self.imda_ref_identifier.to_be_bytes());
        c += u32_len;
        Ok(c)
    }
}

/// Data Entry Sequence-Number IMDA Box (`snim`, 2026) — §8.7.2.2: no fields;
/// the IdentifiedMediaDataBox is the one whose `imda_identifier` equals the
/// enclosing movie fragment's `sequence_number`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DataEntrySeqNumImdaBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields. (ISO/IEC 14496-12:2026 §8.7.2.2)
    pub version: u8,
    /// The FullBox 24-bit `flags`; interpreted per the clause for this box. (ISO/IEC 14496-12:2026 §8.7.2.2)
    pub flags: u32,
}

impl<'a> Parse<'a> for DataEntrySeqNumImdaBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, flags, _) =
            parse_data_entry_header(bytes, SEQ_NUM_IMDA_ENTRY_TYPE, "expected snim")?;
        Ok(Self { version, flags })
    }
}

impl Serialize for DataEntrySeqNumImdaBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        crate::box_types::box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "DataEntrySeqNumImdaBox")?;
        write_data_entry_header(
            buf,
            &SEQ_NUM_IMDA_ENTRY_TYPE,
            need,
            self.version,
            self.flags,
        )
    }
}

/// QuickTime alias data reference entry (`alis`) in its self-reference form.
///
/// De facto; no published definition gives this form's layout. The QuickTime
/// File Format names `alis` as a data reference type whose data is a Mac OS
/// alias record; checked against real files (Apple-authored movies on macOS,
/// read by `MP4Box -diso` and `mp4dump`), as recorded in
/// `private/specs-verified/de-facto/isobmff/undocumented-boxes-4258.md`
/// section 11, the entry is a full box with flags 1 ("media data is in the
/// same file") and nothing after the flags. Only that form is typed; an
/// `alis` carrying an alias record stays [`DataEntry::Other`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DataEntryAliasBox {
    version: u8,
    flags: u32,
}

impl DataEntryAliasBox {
    /// The self-reference form as Apple's writers emit it: version 0, flags 1.
    #[must_use]
    pub const fn self_reference() -> Self {
        Self {
            version: 0,
            flags: DATA_ENTRY_SELF_CONTAINED,
        }
    }

    /// The entry version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The entry flags; bit 0 set means the media data is in this file.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// Whether `bytes` (a whole `alis` box) is the self-reference form: a
    /// compact header, the self-contained flag and no data after the flags.
    fn is_self_reference(bytes: &[u8]) -> Result<bool> {
        let Ok((item, used)) = crate::box_types::parse_box(bytes) else {
            return Ok(false);
        };
        if used != bytes.len()
            || item.has_largesize()
            || item.to_end()
            || item.body.len() != FULLBOX_EXTRA_SIZE
        {
            return Ok(false);
        }
        let flags = Reader::at(item.body, FULLBOX_VERSION_LEN).u24("alis flags")?;
        Ok(flags & DATA_ENTRY_SELF_CONTAINED != 0)
    }
}

impl<'a> Parse<'a> for DataEntryAliasBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, flags, rest) =
            parse_data_entry_header(bytes, ALIS_ENTRY_TYPE, "expected alis")?;
        if !rest.is_empty() {
            return Err(Error::InvalidInput(
                "an alis entry carrying an alias record is not the self-reference form",
            ));
        }
        Ok(Self { version, flags })
    }
}

impl Serialize for DataEntryAliasBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        crate::box_types::box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "DataEntryAliasBox")?;
        write_data_entry_header(buf, &ALIS_ENTRY_TYPE, need, self.version, self.flags)
    }
}

// ---------------------------------------------------------------------------
