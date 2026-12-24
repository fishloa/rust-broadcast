//! The Camera Motion Metadata (CAMM) track — Google's CAMM specification,
//! `private/specs-verified/google/isobmff/camm-2025-08-28.md` (a published
//! web page, last updated 2025-08-28; it carries no edition number).
//!
//! [`CameraMotionMetadataSampleEntry`] is the `camm` sample entry, which has no
//! fields of its own. Each sample of the track is one [`CammSample`]: a
//! reserved `u16`, a `u16` packet type and the packet body of that type
//! ([`CammPacket`], types 0 to 7). Every field is little-endian.
//!
//! The page does not state the width of `gps_fix_type`. It is read and
//! written as a signed 32-bit little-endian integer, the width
//! `mapillary_tools` (BSD-2-Clause) uses and the width its type 6 packets of
//! 60 bytes imply (`fixtures/camm/PROVENANCE.md`). That is one project for
//! writer and reader.
//!
//! Types the page does not define, and a defined type whose body is too short,
//! are carried as read in [`CammPacket::Unknown`]; the reserved word and bytes
//! after a typed body are carried too.

use alloc::vec::Vec;

use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};

use crate::box_support::{OpaqueBox, capture_children};
use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_OFFSET, BOX_TYPE_SIZE, box_len};
use crate::error::{Error, Result};
use crate::meta_track::{
    SAMPLE_ENTRY_FIXED_LEN, SAMPLE_ENTRY_RESERVED_LEN, parse_sample_entry_base,
    write_sample_entry_base,
};

/// `camm`, the sample entry.
pub const CAMM: [u8; BOX_TYPE_SIZE] = *b"camm";
/// Packet type 0: angle axis orientation.
pub const TYPE_ANGLE_AXIS: u16 = 0;
/// Packet type 1: exposure time.
pub const TYPE_EXPOSURE_TIME: u16 = 1;
/// Packet type 2: gyroscope.
pub const TYPE_GYRO: u16 = 2;
/// Packet type 3: accelerometer.
pub const TYPE_ACCELERATION: u16 = 3;
/// Packet type 4: position.
pub const TYPE_POSITION: u16 = 4;
/// Packet type 5: minimal GPS.
pub const TYPE_MIN_GPS: u16 = 5;
/// Packet type 6: GPS.
pub const TYPE_GPS: u16 = 6;
/// Packet type 7: magnetic field.
pub const TYPE_MAGNETIC_FIELD: u16 = 7;
/// `gps_fix_type` 0: no fix.
pub const FIX_NONE: i32 = 0;
/// `gps_fix_type` 2: a 2D fix.
pub const FIX_2D: i32 = 2;
/// `gps_fix_type` 3: a 3D fix.
pub const FIX_3D: i32 = 3;

const U16_LEN: usize = core::mem::size_of::<u16>();
const F32_LEN: usize = core::mem::size_of::<f32>();
const F64_LEN: usize = core::mem::size_of::<f64>();
const I32_LEN: usize = core::mem::size_of::<i32>();
const VECTOR_LEN: usize = 3;
const SAMPLE_HEADER_LEN: usize = U16_LEN + U16_LEN;
const VECTOR_BODY_LEN: usize = VECTOR_LEN * F32_LEN;
const EXPOSURE_BODY_LEN: usize = I32_LEN + I32_LEN;
const MIN_GPS_BODY_LEN: usize = VECTOR_LEN * F64_LEN;
const GPS_BODY_LEN: usize = F64_LEN + I32_LEN + F64_LEN + F64_LEN + 7 * F32_LEN;

/// The `camm` sample entry: a `SampleEntry` with no fields of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CameraMotionMetadataSampleEntry {
    reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    data_reference_index: u16,
    children: Vec<OpaqueBox>,
    trailing: Vec<u8>,
}

impl CameraMotionMetadataSampleEntry {
    /// An entry with data reference index 1.
    #[must_use]
    pub fn new() -> Self {
        Self {
            reserved: [0; SAMPLE_ENTRY_RESERVED_LEN],
            data_reference_index: 1,
            children: Vec::new(),
            trailing: Vec::new(),
        }
    }

    /// The entry with `children` after its `SampleEntry` fields.
    #[must_use]
    pub fn with_children(mut self, children: Vec<OpaqueBox>) -> Self {
        self.children = children;
        self
    }

    /// The entry with `trailing` bytes after its last child.
    #[must_use]
    pub fn with_trailing(mut self, trailing: Vec<u8>) -> Self {
        self.trailing = trailing;
        self
    }

    /// `data_reference_index`.
    #[must_use]
    pub const fn data_reference_index(&self) -> u16 {
        self.data_reference_index
    }

    /// The reserved bytes of the `SampleEntry`, as read.
    #[must_use]
    pub const fn reserved(&self) -> [u8; SAMPLE_ENTRY_RESERVED_LEN] {
        self.reserved
    }

    /// Child boxes after the `SampleEntry` fields, as read (the page defines
    /// none).
    #[must_use]
    pub fn children(&self) -> &[OpaqueBox] {
        &self.children
    }

    /// Bytes after the last child box, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Parse a whole `camm` box.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        <Self as Parse>::parse(bytes)
    }
}

impl Default for CameraMotionMetadataSampleEntry {
    fn default() -> Self {
        Self::new()
    }
}

impl<'a> Parse<'a> for CameraMotionMetadataSampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, BOX_HEADER_MIN_SIZE, "camm")?;
        if bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] != CAMM {
            return Err(Error::InvalidInput("expected camm"));
        }
        let (reserved, data_reference_index, rest) = parse_sample_entry_base(bytes, "camm")?;
        let (children, trailing) = capture_children(rest).into_parts();
        Ok(Self {
            reserved,
            data_reference_index,
            children,
            trailing,
        })
    }
}

impl Serialize for CameraMotionMetadataSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + SAMPLE_ENTRY_FIXED_LEN
                + self
                    .children
                    .iter()
                    .map(Serialize::serialized_len)
                    .sum::<usize>()
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        let mut cursor =
            write_sample_entry_base(buf, &CAMM, need, &self.reserved, self.data_reference_index)?;
        let last = self.children.len().saturating_sub(1);
        for (i, child) in self.children.iter().enumerate() {
            cursor += child
                .serialize_child_into(&mut buf[cursor..], i == last && self.trailing.is_empty())?;
        }
        crate::box_support::put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

/// The meaning of `gps_fix_type` (type 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum GpsFixType {
    /// 0: no fix.
    None,
    /// 2: a 2D fix.
    Fix2d,
    /// 3: a 3D fix.
    Fix3d,
    /// A value the page does not define, as read.
    Other(i32),
}

impl GpsFixType {
    /// The type a wire value names.
    #[must_use]
    pub const fn from_value(value: i32) -> Self {
        match value {
            FIX_NONE => Self::None,
            FIX_2D => Self::Fix2d,
            FIX_3D => Self::Fix3d,
            other => Self::Other(other),
        }
    }

    /// The wire value.
    #[must_use]
    pub const fn value(self) -> i32 {
        match self {
            Self::None => FIX_NONE,
            Self::Fix2d => FIX_2D,
            Self::Fix3d => FIX_3D,
            Self::Other(value) => value,
        }
    }

    /// The label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::None => "no fix",
            Self::Fix2d => "2D fix",
            Self::Fix3d => "3D fix",
            Self::Other(_) => "unspecified",
        }
    }
}

broadcast_core::impl_spec_display!(GpsFixType, Other);

/// A type 6 packet: a GPS measurement with its accuracy and velocity.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct GpsPacket {
    time_gps_epoch: f64,
    fix_type: GpsFixType,
    latitude: f64,
    longitude: f64,
    altitude: f32,
    horizontal_accuracy: f32,
    vertical_accuracy: f32,
    velocity: [f32; VECTOR_LEN],
    speed_accuracy: f32,
}

impl GpsPacket {
    /// A packet at `time_gps_epoch` seconds with `fix_type`; every other
    /// field is zero until set.
    #[must_use]
    pub const fn new(time_gps_epoch: f64, fix_type: GpsFixType) -> Self {
        Self {
            time_gps_epoch,
            fix_type,
            latitude: 0.0,
            longitude: 0.0,
            altitude: 0.0,
            horizontal_accuracy: 0.0,
            vertical_accuracy: 0.0,
            velocity: [0.0; VECTOR_LEN],
            speed_accuracy: 0.0,
        }
    }

    /// Set latitude and longitude in degrees and the height above the WGS-84
    /// ellipsoid in metres.
    #[must_use]
    pub const fn with_position(mut self, latitude: f64, longitude: f64, altitude: f32) -> Self {
        self.latitude = latitude;
        self.longitude = longitude;
        self.altitude = altitude;
        self
    }

    /// Set the horizontal, vertical and speed accuracies.
    #[must_use]
    pub const fn with_accuracy(mut self, horizontal: f32, vertical: f32, speed: f32) -> Self {
        self.horizontal_accuracy = horizontal;
        self.vertical_accuracy = vertical;
        self.speed_accuracy = speed;
        self
    }

    /// Set the east, north and up velocities in metres per second.
    #[must_use]
    pub const fn with_velocity(mut self, east: f32, north: f32, up: f32) -> Self {
        self.velocity = [east, north, up];
        self
    }

    /// `time_gps_epoch`.
    #[must_use]
    pub const fn time_gps_epoch(&self) -> f64 {
        self.time_gps_epoch
    }

    /// `gps_fix_type`.
    #[must_use]
    pub const fn fix_type(&self) -> GpsFixType {
        self.fix_type
    }

    /// `latitude`, degrees.
    #[must_use]
    pub const fn latitude(&self) -> f64 {
        self.latitude
    }

    /// `longitude`, degrees.
    #[must_use]
    pub const fn longitude(&self) -> f64 {
        self.longitude
    }

    /// `altitude`, metres.
    #[must_use]
    pub const fn altitude(&self) -> f32 {
        self.altitude
    }

    /// `horizontal_accuracy`.
    #[must_use]
    pub const fn horizontal_accuracy(&self) -> f32 {
        self.horizontal_accuracy
    }

    /// `vertical_accuracy`.
    #[must_use]
    pub const fn vertical_accuracy(&self) -> f32 {
        self.vertical_accuracy
    }

    /// `velocity_east`, `velocity_north` and `velocity_up`.
    #[must_use]
    pub const fn velocity(&self) -> [f32; VECTOR_LEN] {
        self.velocity
    }

    /// `speed_accuracy`.
    #[must_use]
    pub const fn speed_accuracy(&self) -> f32 {
        self.speed_accuracy
    }
}

/// The body of one CAMM packet, by `type`.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum CammPacket {
    /// Type 0: the angle-axis rotation vector, radians.
    AngleAxis([f32; VECTOR_LEN]),
    /// Type 1: per-frame exposure, in nanoseconds.
    ExposureTime {
        /// `pixel_exposure_time`.
        pixel_exposure_time: i32,
        /// `rolling_shutter_skew_time`.
        rolling_shutter_skew_time: i32,
    },
    /// Type 2: gyroscope, radians per second.
    Gyro([f32; VECTOR_LEN]),
    /// Type 3: accelerometer, metres per second squared.
    Acceleration([f32; VECTOR_LEN]),
    /// Type 4: position of the camera.
    Position([f32; VECTOR_LEN]),
    /// Type 5: latitude, longitude and altitude, degrees.
    MinGps {
        /// `latitude`.
        latitude: f64,
        /// `longitude`.
        longitude: f64,
        /// `altitude`.
        altitude: f64,
    },
    /// Type 6: a full GPS measurement.
    Gps(GpsPacket),
    /// Type 7: ambient magnetic field, microtesla.
    MagneticField([f32; VECTOR_LEN]),
    /// A type the page does not define, or a defined type whose body is too
    /// short to hold its fields, with the body as read.
    Unknown {
        /// The `type` field.
        packet_type: u16,
        /// The bytes after the four-byte header.
        data: Vec<u8>,
    },
}

impl CammPacket {
    /// The `type` field this packet writes.
    #[must_use]
    pub const fn packet_type(&self) -> u16 {
        match self {
            Self::AngleAxis(_) => TYPE_ANGLE_AXIS,
            Self::ExposureTime { .. } => TYPE_EXPOSURE_TIME,
            Self::Gyro(_) => TYPE_GYRO,
            Self::Acceleration(_) => TYPE_ACCELERATION,
            Self::Position(_) => TYPE_POSITION,
            Self::MinGps { .. } => TYPE_MIN_GPS,
            Self::Gps(_) => TYPE_GPS,
            Self::MagneticField(_) => TYPE_MAGNETIC_FIELD,
            Self::Unknown { packet_type, .. } => *packet_type,
        }
    }

    /// The label of the packet.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::AngleAxis(_) => "angle axis",
            Self::ExposureTime { .. } => "exposure time",
            Self::Gyro(_) => "gyro",
            Self::Acceleration(_) => "acceleration",
            Self::Position(_) => "position",
            Self::MinGps { .. } => "minimal GPS",
            Self::Gps(_) => "GPS",
            Self::MagneticField(_) => "magnetic field",
            Self::Unknown { .. } => "unknown",
        }
    }

    fn body_len(&self) -> usize {
        match self {
            Self::AngleAxis(_)
            | Self::Gyro(_)
            | Self::Acceleration(_)
            | Self::Position(_)
            | Self::MagneticField(_) => VECTOR_BODY_LEN,
            Self::ExposureTime { .. } => EXPOSURE_BODY_LEN,
            Self::MinGps { .. } => MIN_GPS_BODY_LEN,
            Self::Gps(_) => GPS_BODY_LEN,
            Self::Unknown { data, .. } => data.len(),
        }
    }
}

impl core::fmt::Display for CammPacket {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Unknown { packet_type, .. } => {
                write!(f, "{}(0x{packet_type:04X})", self.name())
            }
            other => f.write_str(other.name()),
        }
    }
}

fn vector(reader: &mut Reader<'_>) -> Result<[f32; VECTOR_LEN]> {
    let mut out = [0.0f32; VECTOR_LEN];
    for slot in &mut out {
        *slot = f32::from_bits(reader.u32_le("CAMM vector")?);
    }
    Ok(out)
}

fn put_vector(writer: &mut Writer<'_>, value: &[f32; VECTOR_LEN]) -> Result<()> {
    for item in value {
        writer.u32_le(item.to_bits(), "CAMM vector")?;
    }
    Ok(())
}

fn read_f64(reader: &mut Reader<'_>) -> Result<f64> {
    Ok(f64::from_bits(reader.u64_le("CAMM double")?))
}

fn read_f32(reader: &mut Reader<'_>) -> Result<f32> {
    Ok(f32::from_bits(reader.u32_le("CAMM float")?))
}

fn typed_body(packet_type: u16, body: &[u8]) -> Result<(CammPacket, &[u8])> {
    let mut reader = Reader::new(body);
    let packet = match packet_type {
        TYPE_ANGLE_AXIS => CammPacket::AngleAxis(vector(&mut reader)?),
        TYPE_EXPOSURE_TIME => CammPacket::ExposureTime {
            pixel_exposure_time: reader.i32_le("CAMM pixel_exposure_time")?,
            rolling_shutter_skew_time: reader.i32_le("CAMM rolling_shutter_skew_time")?,
        },
        TYPE_GYRO => CammPacket::Gyro(vector(&mut reader)?),
        TYPE_ACCELERATION => CammPacket::Acceleration(vector(&mut reader)?),
        TYPE_POSITION => CammPacket::Position(vector(&mut reader)?),
        TYPE_MIN_GPS => CammPacket::MinGps {
            latitude: read_f64(&mut reader)?,
            longitude: read_f64(&mut reader)?,
            altitude: read_f64(&mut reader)?,
        },
        TYPE_GPS => {
            let time_gps_epoch = read_f64(&mut reader)?;
            let fix_type = GpsFixType::from_value(reader.i32_le("CAMM gps_fix_type")?);
            let latitude = read_f64(&mut reader)?;
            let longitude = read_f64(&mut reader)?;
            let altitude = read_f32(&mut reader)?;
            let horizontal_accuracy = read_f32(&mut reader)?;
            let vertical_accuracy = read_f32(&mut reader)?;
            let east = read_f32(&mut reader)?;
            let north = read_f32(&mut reader)?;
            let up = read_f32(&mut reader)?;
            let speed_accuracy = read_f32(&mut reader)?;
            CammPacket::Gps(
                GpsPacket::new(time_gps_epoch, fix_type)
                    .with_position(latitude, longitude, altitude)
                    .with_accuracy(horizontal_accuracy, vertical_accuracy, speed_accuracy)
                    .with_velocity(east, north, up),
            )
        }
        TYPE_MAGNETIC_FIELD => CammPacket::MagneticField(vector(&mut reader)?),
        _ => return Err(Error::InvalidInput("CAMM packet type")),
    };
    Ok((packet, reader.rest()))
}

/// One sample of a CAMM track: the reserved word, one packet and any bytes
/// after the packet's body.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CammSample {
    reserved: u16,
    packet: CammPacket,
    trailing: Vec<u8>,
}

impl CammSample {
    /// A sample carrying `packet`, with the reserved word 0.
    #[must_use]
    pub fn new(packet: CammPacket) -> Self {
        Self {
            reserved: 0,
            packet,
            trailing: Vec::new(),
        }
    }

    /// The reserved word, as read (the page says it should be 0).
    #[must_use]
    pub const fn reserved(&self) -> u16 {
        self.reserved
    }

    /// The packet.
    #[must_use]
    pub const fn packet(&self) -> &CammPacket {
        &self.packet
    }

    /// Bytes after the packet body, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for CammSample {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut reader = Reader::new(bytes);
        let reserved = reader.u16_le("CAMM reserved")?;
        let packet_type = reader.u16_le("CAMM type")?;
        let body = reader.rest();
        let (packet, trailing) = match typed_body(packet_type, body) {
            Ok((packet, rest)) => (packet, rest.to_vec()),
            Err(_) => (
                CammPacket::Unknown {
                    packet_type,
                    data: body.to_vec(),
                },
                Vec::new(),
            ),
        };
        Ok(Self {
            reserved,
            packet,
            trailing,
        })
    }
}

impl Serialize for CammSample {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        SAMPLE_HEADER_LEN + self.packet.body_len() + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "CammSample")?;
        let mut writer = Writer::new(buf);
        writer.u16_le(self.reserved, "CAMM reserved")?;
        writer.u16_le(self.packet.packet_type(), "CAMM type")?;
        match &self.packet {
            CammPacket::AngleAxis(v)
            | CammPacket::Gyro(v)
            | CammPacket::Acceleration(v)
            | CammPacket::Position(v)
            | CammPacket::MagneticField(v) => put_vector(&mut writer, v)?,
            CammPacket::ExposureTime {
                pixel_exposure_time,
                rolling_shutter_skew_time,
            } => {
                writer.i32_le(*pixel_exposure_time, "CAMM pixel_exposure_time")?;
                writer.i32_le(*rolling_shutter_skew_time, "CAMM rolling_shutter_skew_time")?;
            }
            CammPacket::MinGps {
                latitude,
                longitude,
                altitude,
            } => {
                for value in [latitude, longitude, altitude] {
                    writer.u64_le(value.to_bits(), "CAMM double")?;
                }
            }
            CammPacket::Gps(gps) => {
                let [east, north, up] = gps.velocity;
                writer.u64_le(gps.time_gps_epoch.to_bits(), "CAMM time_gps_epoch")?;
                writer.i32_le(gps.fix_type.value(), "CAMM gps_fix_type")?;
                writer.u64_le(gps.latitude.to_bits(), "CAMM latitude")?;
                writer.u64_le(gps.longitude.to_bits(), "CAMM longitude")?;
                for value in [
                    gps.altitude,
                    gps.horizontal_accuracy,
                    gps.vertical_accuracy,
                    east,
                    north,
                    up,
                    gps.speed_accuracy,
                ] {
                    writer.u32_le(value.to_bits(), "CAMM float")?;
                }
            }
            CammPacket::Unknown { data, .. } => writer.bytes(data, "CAMM body")?,
        }
        writer.bytes(&self.trailing, "CAMM trailing")?;
        Ok(writer.position())
    }
}
