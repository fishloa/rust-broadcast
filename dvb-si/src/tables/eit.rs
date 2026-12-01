//! Event Information Table — ETSI EN 300 468 §5.2.4.
//!
//! EIT carries programme event metadata. Four variants distinguished by
//! table_id:
//! - `0x4E` — Present/Following for the actual TS
//! - `0x4F` — Present/Following for another TS
//! - `0x50..=0x5F` — Schedule sub-tables for the actual TS
//! - `0x60..=0x6F` — Schedule sub-tables for another TS

use crate::descriptors::DescriptorLoop;
use crate::error::{Error, Result};
use crate::tables::RunningStatus;
use alloc::vec::Vec;
use broadcast_core::len::{need_in, need_out};
use broadcast_core::{Parse, Serialize};

/// table_id for present/following on the actual TS.
pub const TABLE_ID_PF_ACTUAL: u8 = 0x4E;
/// table_id for present/following on other TSes.
pub const TABLE_ID_PF_OTHER: u8 = 0x4F;
/// First table_id in the schedule range for the actual TS.
pub const TABLE_ID_SCHEDULE_ACTUAL_FIRST: u8 = 0x50;
/// Last table_id in the schedule range for the actual TS (inclusive).
pub const TABLE_ID_SCHEDULE_ACTUAL_LAST: u8 = 0x5F;
/// First table_id in the schedule range for other TSes.
pub const TABLE_ID_SCHEDULE_OTHER_FIRST: u8 = 0x60;
/// Last table_id in the schedule range for other TSes (inclusive).
pub const TABLE_ID_SCHEDULE_OTHER_LAST: u8 = 0x6F;
/// Well-known PID on which EIT is carried.
pub const PID: mpeg_ts::pid::Pid = mpeg_ts::pid::Pid::from_const(0x0012);

const MIN_HEADER_LEN: usize = 3;
const EXTENSION_HEADER_LEN: usize = 5;
/// Bytes after the extension header: transport_stream_id(2) + original_network_id(2) + segment_last_section_number(1)
/// + last_table_id(1) = 6 bytes between the section header and the first event.
const POST_EXTENSION_LEN: usize = 6;
use super::CRC_LEN;
const MIN_SECTION_LEN: usize = MIN_HEADER_LEN + EXTENSION_HEADER_LEN + POST_EXTENSION_LEN + CRC_LEN;
const EVENT_HEADER_LEN: usize = 12;

/// Raw BCD field sizes.
pub const START_TIME_LEN: usize = 5;
/// Width of the BCD `duration` field.
pub const DURATION_LEN: usize = 3;

/// Byte offsets in the EIT section header.
const SEGMENT_LAST_SECTION_NUMBER_OFFSET: usize = 12;
const LAST_TABLE_ID_OFFSET: usize = 13;

/// Byte offsets inside one event record.
const EVENT_ID_LEN: usize = 2;
const EVENT_START_TIME_OFFSET: usize = 2;
const EVENT_DURATION_OFFSET: usize = EVENT_START_TIME_OFFSET + START_TIME_LEN;
const EVENT_STATUS_OFFSET: usize = EVENT_DURATION_OFFSET + DURATION_LEN;
const EVENT_DLL_OFFSET: usize = EVENT_STATUS_OFFSET + 1;

/// Width of `descriptors_loop_length`.
const DESCRIPTORS_LOOP_LEN_BITS: u32 = 12;

/// EIT variant distinguished by table_id range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum EitKind {
    /// Present/Following, actual TS.
    PresentFollowingActual,
    /// Present/Following, other TS.
    PresentFollowingOther,
    /// Schedule, actual TS — table_id `0x50..=0x5F`.
    ScheduleActual,
    /// Schedule, other TS — table_id `0x60..=0x6F`.
    ScheduleOther,
}

impl EitKind {
    /// Classify a table_id byte into a kind, if recognised.
    #[must_use]
    pub fn from_table_id(table_id: u8) -> Option<Self> {
        match table_id {
            TABLE_ID_PF_ACTUAL => Some(Self::PresentFollowingActual),
            TABLE_ID_PF_OTHER => Some(Self::PresentFollowingOther),
            TABLE_ID_SCHEDULE_ACTUAL_FIRST..=TABLE_ID_SCHEDULE_ACTUAL_LAST => {
                Some(Self::ScheduleActual)
            }
            TABLE_ID_SCHEDULE_OTHER_FIRST..=TABLE_ID_SCHEDULE_OTHER_LAST => {
                Some(Self::ScheduleOther)
            }
            _ => None,
        }
    }
}

/// One event in the EIT.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct EitEvent<'a> {
    /// 16-bit event_id.
    pub event_id: u16,
    /// 40-bit start_time: 16-bit MJD followed by 24-bit BCD UTC (HHMMSS).
    /// Private — use [`start_time`](Self::start_time) for decoded access.
    pub(crate) start_time_raw: [u8; START_TIME_LEN],
    /// 24-bit BCD duration HHMMSS.
    /// Private — use [`duration`](Self::duration) for decoded access.
    pub(crate) duration_raw: [u8; DURATION_LEN],
    /// 3-bit running_status (EN 300 468 Table 6).
    pub running_status: RunningStatus,
    /// free_CA_mode flag.
    pub free_ca_mode: bool,
    /// Descriptor loop for this event. Serializes as the typed descriptor
    /// sequence; `.raw()` yields the wire bytes.
    pub descriptors: DescriptorLoop<'a>,
}

/// Event Information Table.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
#[non_exhaustive]
pub struct EitSection<'a> {
    /// Variant based on table_id.
    pub kind: EitKind,
    /// Raw table_id byte as parsed (for schedule sub-tables, identifies the slot).
    pub table_id: u8,
    /// service_id the events belong to (table_id_extension).
    pub service_id: u16,
    /// 5-bit version_number.
    pub version_number: u8,
    /// current_next_indicator bit.
    pub current_next_indicator: bool,
    /// section_number.
    pub section_number: u8,
    /// last_section_number.
    pub last_section_number: u8,
    /// transport_stream_id the events are carried on.
    pub transport_stream_id: u16,
    /// original_network_id.
    pub original_network_id: u16,
    /// segment_last_section_number.
    pub segment_last_section_number: u8,
    /// last_table_id (for schedule sub-table grouping).
    pub last_table_id: u8,
    /// Events in wire order.
    pub events: Vec<EitEvent<'a>>,
    /// Header bit fields (`reserved_future_use`, `reserved(2)` x2; default
    /// [`SectionBits::dvb`](super::SectionBits::dvb)).
    #[cfg_attr(feature = "serde", serde(skip))]
    pub bits: super::SectionBits,
}

impl<'a> EitSection<'a> {
    /// Construct an EIT section with the spec `reserved` fill.
    #[must_use]
    pub fn new(
        kind: EitKind,
        table_id: u8,
        service_id: u16,
        section: crate::tables::SectionVersion,
        transport_stream_id: u16,
        original_network_id: u16,
        segment_last_section_number: u8,
        last_table_id: u8,
        events: Vec<EitEvent<'a>>,
    ) -> Self {
        Self {
            kind,
            table_id,
            service_id,
            version_number: section.version_number,
            current_next_indicator: section.current_next_indicator,
            section_number: section.section_number,
            last_section_number: section.last_section_number,
            transport_stream_id,
            original_network_id,
            segment_last_section_number,
            last_table_id,
            events,
            bits: super::SectionBits::dvb(),
        }
    }
}

impl<'a> Parse<'a> for EitSection<'a> {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let min_len = MIN_HEADER_LEN + EXTENSION_HEADER_LEN + POST_EXTENSION_LEN + CRC_LEN;
        need_in(bytes, min_len, "EitSection")?;

        let table_id = bytes[0];
        let kind = EitKind::from_table_id(table_id).ok_or(Error::UnexpectedTableId {
            table_id,
            what: "EitSection",
            expected: &[
                TABLE_ID_PF_ACTUAL,
                TABLE_ID_PF_OTHER,
                TABLE_ID_SCHEDULE_ACTUAL_FIRST,
                TABLE_ID_SCHEDULE_OTHER_FIRST,
            ],
        })?;

        let section_length = super::section_length_of(bytes);
        let total = super::check_section_length(
            bytes.len(),
            MIN_HEADER_LEN,
            section_length,
            MIN_SECTION_LEN,
        )?;

        let service_id = crate::wire::be_u16(bytes, super::TABLE_ID_EXTENSION_OFFSET, "eit")?;
        let version_number = super::version_number_of(bytes[super::VERSION_FLAGS_OFFSET]);
        let current_next_indicator = super::current_next_of(bytes[super::VERSION_FLAGS_OFFSET]);
        let section_number = bytes[super::SECTION_NUMBER_OFFSET];
        let last_section_number = bytes[super::LAST_SECTION_NUMBER_OFFSET];

        let transport_stream_id =
            crate::wire::be_u16(bytes, super::TRANSPORT_STREAM_ID_OFFSET, "eit")?;
        let original_network_id =
            crate::wire::be_u16(bytes, super::ORIGINAL_NETWORK_ID_OFFSET, "eit")?;
        let segment_last_section_number = bytes[SEGMENT_LAST_SECTION_NUMBER_OFFSET];
        let last_table_id = bytes[LAST_TABLE_ID_OFFSET];

        let events_start = MIN_HEADER_LEN + EXTENSION_HEADER_LEN + POST_EXTENSION_LEN;
        let events_end = total - CRC_LEN;
        let mut events = Vec::new();
        let mut pos = events_start;
        while pos + EVENT_HEADER_LEN <= events_end {
            let (b2, _) = bytes
                .get(pos..)
                .and_then(|s| s.split_first_chunk::<EVENT_ID_LEN>())
                .ok_or(Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort {
                        need: pos + EVENT_ID_LEN,
                        have: events_end,
                        what: "EitSection event_id",
                    },
                ))?;
            let event_id = u16::from_be_bytes(*b2);
            let mut start_time_raw = [0u8; START_TIME_LEN];
            start_time_raw.copy_from_slice(
                &bytes[pos + EVENT_START_TIME_OFFSET..pos + EVENT_DURATION_OFFSET],
            );
            let mut duration_raw = [0u8; DURATION_LEN];
            duration_raw
                .copy_from_slice(&bytes[pos + EVENT_DURATION_OFFSET..pos + EVENT_STATUS_OFFSET]);
            let status_and_len_hi = bytes[pos + EVENT_STATUS_OFFSET];
            let running_status =
                RunningStatus::from_u8(super::running_status_of(status_and_len_hi));
            let free_ca_mode = super::free_ca_mode_of(status_and_len_hi);
            let descriptors_loop_length =
                super::dll_from_status(status_and_len_hi, bytes[pos + EVENT_DLL_OFFSET]);
            let desc_start = pos + EVENT_HEADER_LEN;
            let desc_end = desc_start + descriptors_loop_length;
            if desc_end > events_end {
                return Err(Error::SectionLengthOverflow {
                    declared: descriptors_loop_length,
                    available: events_end.saturating_sub(desc_start),
                });
            }
            events.push(EitEvent {
                event_id,
                start_time_raw,
                duration_raw,
                running_status,
                free_ca_mode,
                descriptors: DescriptorLoop::new(&bytes[desc_start..desc_end]),
            });
            pos = desc_end;
        }

        if pos != events_end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: events_end - pos,
                    have: 0,
                    what: "EitSection trailing event bytes",
                },
            ));
        }

        Ok(EitSection {
            kind,
            table_id,
            service_id,
            version_number,
            current_next_indicator,
            section_number,
            last_section_number,
            transport_stream_id,
            original_network_id,
            segment_last_section_number,
            last_table_id,
            events,
            bits: super::SectionBits::parse(bytes[1], Some(bytes[super::VERSION_FLAGS_OFFSET])),
        })
    }
}

impl Serialize for EitSection<'_> {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        let ev_bytes: usize = self
            .events
            .iter()
            .map(|e| EVENT_HEADER_LEN + e.descriptors.len())
            .sum();
        MIN_HEADER_LEN + EXTENSION_HEADER_LEN + POST_EXTENSION_LEN + ev_bytes + CRC_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "EitSection")?;
        buf[0] = self.table_id;
        buf[1] = self.bits.b1()?;
        super::write_section_length(buf, len - MIN_HEADER_LEN)?;
        buf[super::TABLE_ID_EXTENSION_OFFSET..super::VERSION_FLAGS_OFFSET]
            .copy_from_slice(&self.service_id.to_be_bytes());
        buf[super::VERSION_FLAGS_OFFSET] = self
            .bits
            .b5(self.version_number, self.current_next_indicator)?;
        buf[super::SECTION_NUMBER_OFFSET] = self.section_number;
        buf[super::LAST_SECTION_NUMBER_OFFSET] = self.last_section_number;
        buf[super::TRANSPORT_STREAM_ID_OFFSET..super::ORIGINAL_NETWORK_ID_OFFSET]
            .copy_from_slice(&self.transport_stream_id.to_be_bytes());
        buf[super::ORIGINAL_NETWORK_ID_OFFSET..SEGMENT_LAST_SECTION_NUMBER_OFFSET]
            .copy_from_slice(&self.original_network_id.to_be_bytes());
        buf[SEGMENT_LAST_SECTION_NUMBER_OFFSET] = self.segment_last_section_number;
        buf[LAST_TABLE_ID_OFFSET] = self.last_table_id;

        let mut pos = MIN_HEADER_LEN + EXTENSION_HEADER_LEN + POST_EXTENSION_LEN;
        for ev in &self.events {
            buf[pos..pos + EVENT_ID_LEN].copy_from_slice(&ev.event_id.to_be_bytes());
            buf[pos + EVENT_START_TIME_OFFSET..pos + EVENT_DURATION_OFFSET]
                .copy_from_slice(&ev.start_time_raw);
            buf[pos + EVENT_DURATION_OFFSET..pos + EVENT_STATUS_OFFSET]
                .copy_from_slice(&ev.duration_raw);
            let dll = broadcast_core::len::fit_bits(
                ev.descriptors.len() as u64,
                DESCRIPTORS_LOOP_LEN_BITS,
                "descriptors_loop_length",
            )?;
            buf[pos + EVENT_STATUS_OFFSET] = super::status_byte(
                ev.running_status.to_u8(),
                ev.free_ca_mode,
                (dll >> u8::BITS) as u8,
            );
            buf[pos + EVENT_DLL_OFFSET] = dll as u8;
            let desc_start = pos + EVENT_HEADER_LEN;
            buf[desc_start..desc_start + ev.descriptors.len()]
                .copy_from_slice(ev.descriptors.raw());
            pos = desc_start + ev.descriptors.len();
        }

        let crc_pos = len - CRC_LEN;
        broadcast_common::crc32_mpeg2::seal(buf, crc_pos)?;
        Ok(len)
    }
}
impl<'a> crate::traits::TableDef<'a> for EitSection<'a> {
    const TABLE_ID_RANGES: &'static [(u8, u8)] =
        &[(TABLE_ID_PF_ACTUAL, TABLE_ID_SCHEDULE_OTHER_LAST)];
    const NAME: &'static str = "EVENT_INFORMATION";
}

impl<'a> EitEvent<'a> {
    /// Decode the 40-bit `start_time` (16-bit MJD + 24-bit BCD UTC) to a plain
    /// date-time struct.
    ///
    /// Returns `None` if the date/time fields are out of range. MJD→calendar
    /// conversion per ETSI EN 300 468 Annex C. Available without the `jiff`
    /// feature.
    #[must_use]
    pub fn start_time(&self) -> Option<broadcast_common::time::MjdBcdDateTime> {
        broadcast_common::time::decode_mjd_bcd(self.start_time_raw)
    }

    /// Set the event start time, encoding it into the 40-bit `start_time` field.
    ///
    /// # Errors
    /// [`ValueOutOfRange`](crate::Error::ValueOutOfRange) if the date is
    /// outside the representable 16-bit MJD range.
    pub fn set_start_time_decoded(
        &mut self,
        dt: broadcast_common::time::MjdBcdDateTime,
    ) -> crate::Result<()> {
        self.start_time_raw =
            broadcast_common::time::encode_mjd_bcd(dt).ok_or(crate::Error::ValueOutOfRange {
                field: "EitEvent::start_time",
                reason: "date not representable in 16-bit MJD",
            })?;
        Ok(())
    }

    /// Decode the 24-bit BCD `duration` (HHMMSS) to a [`core::time::Duration`].
    ///
    /// Returns `None` if the BCD nibbles are out of range. Available without the
    /// `jiff` feature — a duration is a plain elapsed-seconds value.
    #[must_use]
    pub fn duration(&self) -> Option<core::time::Duration> {
        broadcast_common::time::decode_bcd_duration(self.duration_raw)
    }

    /// Set the event duration, encoding it into the 24-bit BCD `duration` field.
    ///
    /// # Errors
    /// [`ValueOutOfRange`](crate::Error::ValueOutOfRange) if the duration
    /// is 100 hours or longer (the `HH` field holds only two BCD digits).
    pub fn set_duration(&mut self, duration: core::time::Duration) -> crate::Result<()> {
        self.duration_raw = broadcast_common::time::encode_bcd_duration(duration).ok_or(
            crate::Error::ValueOutOfRange {
                field: "EitEvent::duration",
                reason: "duration must be < 100 hours",
            },
        )?;
        Ok(())
    }

    /// Raw 5-byte start_time field (for serialization and round-trip).
    #[must_use]
    pub fn start_time_raw(&self) -> [u8; START_TIME_LEN] {
        self.start_time_raw
    }

    /// Raw 3-byte duration field (for serialization and round-trip).
    #[must_use]
    pub fn duration_raw(&self) -> [u8; DURATION_LEN] {
        self.duration_raw
    }

    /// Construct an `EitEvent` from raw wire fields.
    ///
    /// This is the stable public constructor — the `start_time_raw` and
    /// `duration_raw` fields are `pub(crate)` for in-crate parse/serialize
    /// only.
    #[must_use]
    pub fn new(
        event_id: u16,
        start_time_raw: [u8; START_TIME_LEN],
        duration_raw: [u8; DURATION_LEN],
        running_status: RunningStatus,
        free_ca_mode: bool,
        descriptors: DescriptorLoop<'a>,
    ) -> Self {
        Self {
            event_id,
            start_time_raw,
            duration_raw,
            running_status,
            free_ca_mode,
            descriptors,
        }
    }
}

#[cfg(feature = "jiff")]
impl EitEvent<'_> {
    /// Decode `start_time_raw` (16-bit MJD + 24-bit BCD UTC) to a UTC datetime.
    ///
    /// Returns `None` if the date/time fields are out of range. MJD→calendar
    /// conversion per ETSI EN 300 468 Annex C.
    #[must_use]
    pub fn start_time_utc(&self) -> Option<jiff::Timestamp> {
        broadcast_common::time::decode_mjd_bcd_utc(self.start_time_raw)
    }

    /// Set the event start time, encoding it into the 40-bit `start_time` field.
    ///
    /// # Errors
    /// [`ValueOutOfRange`](crate::Error::ValueOutOfRange) if the date is
    /// outside the representable 16-bit MJD range.
    pub fn set_start_time(&mut self, start_time: jiff::Timestamp) -> crate::Result<()> {
        self.start_time_raw = broadcast_common::time::encode_mjd_bcd_utc(start_time).ok_or(
            crate::Error::ValueOutOfRange {
                field: "EitEvent::start_time",
                reason: "date not representable in 16-bit MJD",
            },
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    type TestEvent = (u16, [u8; 5], [u8; 3], u8, bool, Vec<u8>);

    fn build_eit(
        table_id: u8,
        service_id: u16,
        version: u8,
        tsid: u16,
        onid: u16,
        events: &[TestEvent],
    ) -> Vec<u8> {
        let ev_bytes: usize = events
            .iter()
            .map(|(_, _, _, _, _, d)| EVENT_HEADER_LEN + d.len())
            .sum();
        let section_length: u16 =
            (EXTENSION_HEADER_LEN + POST_EXTENSION_LEN + ev_bytes + CRC_LEN) as u16;
        let mut v = Vec::new();
        v.push(table_id);
        crate::tables::push_section_header(
            &mut v,
            crate::tables::SECTION_B1_FLAGS_DVB,
            section_length as usize,
        );
        v.extend_from_slice(&service_id.to_be_bytes());
        v.push(crate::tables::version_byte(version, true));
        v.push(0);
        v.push(0);
        v.extend_from_slice(&tsid.to_be_bytes());
        v.extend_from_slice(&onid.to_be_bytes());
        v.push(0);
        v.push(table_id);
        for (eid, start, dur, rs, fca, desc) in events {
            v.extend_from_slice(&eid.to_be_bytes());
            v.extend_from_slice(start);
            v.extend_from_slice(dur);
            crate::tables::push_status_and_len(&mut v, *rs, *fca, desc.len());
            v.extend_from_slice(desc);
        }
        v.extend_from_slice(&[0, 0, 0, 0]);
        v
    }

    #[test]
    fn parse_pf_actual_and_other_map_to_correct_kind() {
        for (tid, expected) in [
            (TABLE_ID_PF_ACTUAL, EitKind::PresentFollowingActual),
            (TABLE_ID_PF_OTHER, EitKind::PresentFollowingOther),
        ] {
            let bytes = build_eit(tid, 1, 0, 0x20, 0x30, &[]);
            assert_eq!(EitSection::parse(&bytes).unwrap().kind, expected);
        }
    }

    #[test]
    fn schedule_tables_0x50_through_0x5f_all_decode_as_schedule_actual() {
        for tid in TABLE_ID_SCHEDULE_ACTUAL_FIRST..=TABLE_ID_SCHEDULE_ACTUAL_LAST {
            let bytes = build_eit(tid, 1, 0, 0x20, 0x30, &[]);
            assert_eq!(
                EitSection::parse(&bytes).unwrap().kind,
                EitKind::ScheduleActual
            );
        }
    }

    #[test]
    fn schedule_tables_0x60_through_0x6f_all_decode_as_schedule_other() {
        for tid in TABLE_ID_SCHEDULE_OTHER_FIRST..=TABLE_ID_SCHEDULE_OTHER_LAST {
            let bytes = build_eit(tid, 1, 0, 0x20, 0x30, &[]);
            assert_eq!(
                EitSection::parse(&bytes).unwrap().kind,
                EitKind::ScheduleOther
            );
        }
    }

    #[test]
    fn event_loop_with_descriptor_bytes_preserved() {
        let desc = vec![0x4D, 0x05, 0x01, 0x02, 0x03, 0x04, 0x05];
        let bytes = build_eit(
            TABLE_ID_PF_ACTUAL,
            1,
            0,
            0x20,
            0x30,
            &[(
                42,
                [0xDF, 0xA1, 0x12, 0x34, 0x56],
                [0x00, 0x30, 0x00],
                4,
                false,
                desc.clone(),
            )],
        );
        let eit = EitSection::parse(&bytes).unwrap();
        assert_eq!(eit.events.len(), 1);
        assert_eq!(eit.events[0].event_id, 42);
        assert_eq!(eit.events[0].descriptors.raw(), &desc[..]);
    }

    #[test]
    fn running_status_extracted() {
        let bytes = build_eit(
            TABLE_ID_PF_ACTUAL,
            1,
            0,
            0x20,
            0x30,
            &[(1, [0; 5], [0; 3], 2, false, vec![])],
        );
        assert_eq!(
            EitSection::parse(&bytes).unwrap().events[0].running_status,
            RunningStatus::StartsInAFewSeconds
        );
    }

    #[test]
    fn free_ca_mode_flag_extracted() {
        let bytes = build_eit(
            TABLE_ID_PF_ACTUAL,
            1,
            0,
            0x20,
            0x30,
            &[(1, [0; 5], [0; 3], 0, true, vec![])],
        );
        assert!(EitSection::parse(&bytes).unwrap().events[0].free_ca_mode);
    }

    #[test]
    fn serialize_round_trip_preserves_all_events() {
        let desc1: [u8; 2] = [0x54, 0x00];
        let eit = EitSection::new(
            EitKind::PresentFollowingActual,
            TABLE_ID_PF_ACTUAL,
            0x0100,
            crate::tables::SectionVersion::new(3, true, 0, 0),
            0x1234,
            0x0020,
            0,
            TABLE_ID_PF_ACTUAL,
            vec![
                EitEvent::new(
                    1,
                    [0xDF, 0xA1, 0x12, 0x34, 0x56],
                    [0x00, 0x30, 0x00],
                    RunningStatus::Running,
                    false,
                    DescriptorLoop::new(&desc1),
                ),
                EitEvent::new(
                    2,
                    [0xDF, 0xA1, 0x13, 0x00, 0x00],
                    [0x01, 0x00, 0x00],
                    RunningStatus::NotRunning,
                    true,
                    DescriptorLoop::new(&[]),
                ),
            ],
        );
        let mut buf = vec![0u8; eit.serialized_len()];
        eit.serialize_into(&mut buf).unwrap();
        let re = EitSection::parse(&buf).unwrap();
        assert_eq!(eit, re);
    }

    #[test]
    fn zero_events_is_valid() {
        let bytes = build_eit(TABLE_ID_PF_ACTUAL, 1, 0, 0x20, 0x30, &[]);
        let eit = EitSection::parse(&bytes).unwrap();
        assert_eq!(eit.events.len(), 0);
    }

    #[test]
    #[cfg(feature = "jiff")]
    fn event_start_time_decodes_to_utc_datetime() {
        // MJD 59945 is 2023-01-01 per ETSI EN 300 468 Annex C; BCD time 12:34:56.
        let mjd: u16 = 59945;
        let ev = EitEvent::new(
            1,
            [(mjd >> 8) as u8, (mjd & 0xFF) as u8, 0x12, 0x34, 0x56],
            [0, 0, 0],
            RunningStatus::Undefined,
            false,
            DescriptorLoop::new(&[]),
        );
        let dt = jiff::tz::TimeZone::UTC.to_datetime(ev.start_time_utc().unwrap());
        assert_eq!(dt.year(), 2023);
        assert_eq!(dt.month(), 1);
        assert_eq!(dt.day(), 1);
        assert_eq!(dt.hour(), 12);
        assert_eq!(dt.minute(), 34);
        assert_eq!(dt.second(), 56);
    }

    #[test]
    fn event_start_time_decodes_without_jiff() {
        let mjd: u16 = 59945;
        let ev = EitEvent::new(
            1,
            [(mjd >> 8) as u8, (mjd & 0xFF) as u8, 0x12, 0x34, 0x56],
            [0, 0, 0],
            RunningStatus::Undefined,
            false,
            DescriptorLoop::new(&[]),
        );
        let dt = ev.start_time().unwrap();
        // MJD 59945 = 2023-01-01 per Annex C
        assert_eq!(dt.year, 2023);
        assert_eq!(dt.month, 1);
        assert_eq!(dt.day, 1);
        assert_eq!(dt.hour, 12);
        assert_eq!(dt.minute, 34);
        assert_eq!(dt.second, 56);
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        let bytes = build_eit(0x00, 1, 0, 0x20, 0x30, &[]);
        let err = EitSection::parse(&bytes).unwrap_err();
        assert!(matches!(
            err,
            Error::UnexpectedTableId { table_id: 0x00, .. }
        ));
    }

    #[test]
    fn parse_rejects_truncated_header() {
        let bytes = [0x4Eu8, 0xF0, 0x00];
        let err = EitSection::parse(&bytes).unwrap_err();
        assert!(matches!(
            err,
            Error::BufferTooShort(broadcast_core::error::BufferTooShort {
                need: 18,
                have: 3,
                ..
            })
        ));
    }

    #[test]
    fn parse_rejects_event_descriptor_loop_overflow() {
        let section_length: u16 =
            (EXTENSION_HEADER_LEN + POST_EXTENSION_LEN + EVENT_HEADER_LEN + CRC_LEN) as u16;
        let mut v = Vec::new();
        v.push(TABLE_ID_PF_ACTUAL);
        crate::tables::push_section_header(
            &mut v,
            crate::tables::SECTION_B1_FLAGS_DVB,
            section_length as usize,
        );
        v.extend_from_slice(&1u16.to_be_bytes());
        v.push(0xC1);
        v.push(0);
        v.push(0);
        v.extend_from_slice(&0x0020u16.to_be_bytes());
        v.extend_from_slice(&0x0030u16.to_be_bytes());
        v.push(0);
        v.push(TABLE_ID_PF_ACTUAL);
        v.extend_from_slice(&1u16.to_be_bytes());
        v.extend_from_slice(&[0u8; 5]);
        v.extend_from_slice(&[0u8; 3]);
        v.push(0x00);
        v.push(0x0A);
        v.extend_from_slice(&[0u8; 4]);
        // descriptor_loop_length=10 but events_end is at the CRC start:
        // the declared 10 bytes overflow past the CRC boundary.
        let err = EitSection::parse(&v).unwrap_err();
        assert!(matches!(
            err,
            Error::SectionLengthOverflow { declared: 10, .. }
        ));
    }

    #[test]
    fn structured_fields_segment_and_last_table_id_preserved() {
        let desc: [u8; 2] = [0x54, 0x00];
        let bytes = build_eit(
            TABLE_ID_SCHEDULE_ACTUAL_FIRST,
            0x0100,
            7,
            0x0020,
            0x0030,
            &[(
                42,
                [0xDF, 0xA1, 0x12, 0x34, 0x56],
                [0x00, 0x30, 0x00],
                4,
                false,
                desc.to_vec(),
            )],
        );
        let eit = EitSection::parse(&bytes).unwrap();
        assert_eq!(eit.kind, EitKind::ScheduleActual);
        assert_eq!(eit.table_id, TABLE_ID_SCHEDULE_ACTUAL_FIRST);
        assert_eq!(eit.service_id, 0x0100);
        assert_eq!(eit.version_number, 7);
        assert!(eit.current_next_indicator);
        assert_eq!(eit.section_number, 0);
        assert_eq!(eit.last_section_number, 0);
        assert_eq!(eit.transport_stream_id, 0x0020);
        assert_eq!(eit.original_network_id, 0x0030);
        assert_eq!(eit.segment_last_section_number, 0);
        assert_eq!(eit.last_table_id, TABLE_ID_SCHEDULE_ACTUAL_FIRST);
        assert_eq!(eit.events.len(), 1);
        assert_eq!(eit.events[0].event_id, 42);
        assert_eq!(eit.events[0].running_status, RunningStatus::Running);
        assert!(!eit.events[0].free_ca_mode);
        // 12-bit descriptor loop length decoded correctly: 2 bytes of desc.
        assert_eq!(eit.events[0].descriptors.raw(), &desc[..]);
    }

    #[test]
    fn parse_rejects_zero_section_length() {
        let mut buf = vec![0u8; 64];
        buf[0] = TABLE_ID_PF_ACTUAL;
        buf[1] = 0xF0;
        buf[2] = 0x00;
        for b in &mut buf[3..] {
            *b = 0xFF;
        }
        assert!(matches!(
            EitSection::parse(&buf).unwrap_err(),
            Error::SectionLengthOverflow { .. }
        ));
    }

    /// section_length is 12 bits (max 4095 = EXTENSION_HEADER_LEN(5) +
    /// POST_EXTENSION_LEN(6) + EVENT_HEADER_LEN(12) + descriptors +
    /// CRC_LEN(4), so 4068 is the largest single-event descriptor loop that
    /// fits).
    #[test]
    fn serialize_rejects_event_descriptors_exceeding_section_length() {
        let desc = vec![0xAAu8; 4069];
        let eit = EitSection::new(
            EitKind::PresentFollowingActual,
            TABLE_ID_PF_ACTUAL,
            1,
            crate::tables::SectionVersion::new(0, true, 0, 0),
            1,
            1,
            0,
            TABLE_ID_PF_ACTUAL,
            vec![EitEvent {
                event_id: 1,
                start_time_raw: [0; 5],
                duration_raw: [0; 3],
                running_status: RunningStatus::Undefined,
                free_ca_mode: false,
                descriptors: DescriptorLoop::new(&desc),
            }],
        );
        let mut buf = vec![0u8; eit.serialized_len()];
        assert!(matches!(
            eit.serialize_into(&mut buf).unwrap_err(),
            Error::FieldOverflow(_)
        ));
    }

    #[test]
    fn serialize_accepts_event_descriptors_at_section_length_boundary() {
        let desc = vec![0xAAu8; 4068];
        let eit = EitSection::new(
            EitKind::PresentFollowingActual,
            TABLE_ID_PF_ACTUAL,
            1,
            crate::tables::SectionVersion::new(0, true, 0, 0),
            1,
            1,
            0,
            TABLE_ID_PF_ACTUAL,
            vec![EitEvent {
                event_id: 1,
                start_time_raw: [0; 5],
                duration_raw: [0; 3],
                running_status: RunningStatus::Undefined,
                free_ca_mode: false,
                descriptors: DescriptorLoop::new(&desc),
            }],
        );
        let mut buf = vec![0u8; eit.serialized_len()];
        eit.serialize_into(&mut buf).expect("boundary fits");
        let reparsed = EitSection::parse(&buf).expect("reparse");
        assert_eq!(eit, reparsed);
    }

    #[test]
    fn parse_rejects_trailing_slack_bytes() {
        let section_length: u16 =
            (EXTENSION_HEADER_LEN + POST_EXTENSION_LEN + EVENT_HEADER_LEN + 1 + CRC_LEN) as u16;
        let mut v = Vec::new();
        v.push(TABLE_ID_PF_ACTUAL);
        crate::tables::push_section_header(
            &mut v,
            crate::tables::SECTION_B1_FLAGS_DVB,
            section_length as usize,
        );
        v.extend_from_slice(&1u16.to_be_bytes());
        v.push(0xC1);
        v.push(0);
        v.push(0);
        v.extend_from_slice(&0x0020u16.to_be_bytes());
        v.extend_from_slice(&0x0030u16.to_be_bytes());
        v.push(0);
        v.push(TABLE_ID_PF_ACTUAL);
        v.extend_from_slice(&1u16.to_be_bytes());
        v.extend_from_slice(&[0u8; 5]);
        v.extend_from_slice(&[0u8; 3]);
        v.push(0x00);
        v.push(0x00);
        v.push(0xFF);
        v.extend_from_slice(&[0u8; 4]);
        let err = EitSection::parse(&v).unwrap_err();
        assert!(matches!(
            err,
            Error::BufferTooShort(broadcast_core::error::BufferTooShort {
                what: "EitSection trailing event bytes",
                ..
            })
        ));
    }

    #[test]
    fn set_start_time_decoded_writes_the_mjd_and_bcd_fields() {
        let mut ev = EitEvent::new(
            1,
            [0; 5],
            [0, 0, 0],
            RunningStatus::Undefined,
            false,
            DescriptorLoop::new(&[]),
        );
        let dt = broadcast_common::time::MjdBcdDateTime {
            year: 2023,
            month: 1,
            day: 1,
            hour: 12,
            minute: 34,
            second: 56,
        };
        ev.set_start_time_decoded(dt).unwrap();
        assert_eq!(ev.start_time_raw(), [0xEA, 0x29, 0x12, 0x34, 0x56]);
        assert_eq!(ev.start_time(), Some(dt));
        let before = ev.start_time_raw();
        let out_of_range = broadcast_common::time::MjdBcdDateTime { year: 1800, ..dt };
        assert!(matches!(
            ev.set_start_time_decoded(out_of_range),
            Err(crate::Error::ValueOutOfRange { .. })
        ));
        assert_eq!(ev.start_time_raw(), before);
    }
}
