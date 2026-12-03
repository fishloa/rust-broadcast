//! splice_schedule() — ANSI/SCTE 35 2023r1 §9.7.2, Table 9
//! (splice_command_type 0x04).
//!
//! A schedule of future splice events, each timed by a 32-bit `utc_splice_time`
//! (GPS-epoch seconds, §9.7.2.1). Component Splice Mode
//! (`program_splice_flag == 0`) is deprecated but parsed/serialized losslessly.

use alloc::vec::Vec;
use broadcast_core::len::{need_in, need_out};
use broadcast_core::reserved::ReservedOnes;

use crate::error::{Error, Result};
use crate::time::BreakDuration;
use crate::traits::CommandDef;
use crate::{CANCEL_INDICATOR_MASK, U16_LEN, U32_LEN, be};
use broadcast_core::{Parse, Serialize};

/// Width in bits of the `reserved` run after the compliance flag.
const HEADER_RESERVED_WIDTH: u32 = HEADER_RESERVED_BITS.count_ones();
/// Width in bits of the `reserved` run ending the flags byte.
const FLAGS_RESERVED_WIDTH: u32 = FLAGS_RESERVED_BITS.count_ones();

/// `splice_command_type` for splice_schedule (§9.6.1, Table 7).
pub const COMMAND_TYPE: u8 = 0x04;

const SPLICE_EVENT_ID_LEN: usize = core::mem::size_of::<u32>();
/// `splice_event_id` + cancel/compliance byte.
const EVENT_HEADER_LEN: usize = SPLICE_EVENT_ID_LEN + 1;
const UTC_SPLICE_TIME_LEN: usize = core::mem::size_of::<u32>();
const COMPONENT_TAG_LEN: usize = 1;
const COMPONENT_LEN: usize = COMPONENT_TAG_LEN + UTC_SPLICE_TIME_LEN;
const COMPONENT_UTC_OFFSET: usize = COMPONENT_TAG_LEN;
/// `unique_program_id` (2) + `avail_num` (1) + `avails_expected` (1).
const TRAILER_LEN: usize = U16_LEN + U16_LEN;
const TRAILER_UNIQUE_PROGRAM_ID_OFFSET: usize = 0;
const TRAILER_AVAIL_NUM_OFFSET: usize = U16_LEN;
const TRAILER_AVAILS_EXPECTED_OFFSET: usize = U16_LEN + 1;
const COMPLIANCE_INDICATOR_MASK: u8 = 0x40;
const OUT_OF_NETWORK_MASK: u8 = 0x80;
const PROGRAM_SPLICE_MASK: u8 = 0x40;
/// Mask of the `duration_flag` bit (splice_schedule flags byte).
const DURATION_FLAG_MASK: u8 = 0x20;
const TOP_BIT_SHIFT: u32 = 7;
const COMPLIANCE_SHIFT: u32 = 6;
const PROGRAM_SPLICE_SHIFT: u32 = 6;
/// Bit position of `duration_flag` (splice_schedule flags byte).
const DURATION_FLAG_SHIFT: u32 = 5;
const HEADER_RESERVED_BITS: u8 = 0x3F;
const FLAGS_RESERVED_BITS: u8 = 0x1F;

/// One component entry in a scheduled event's deprecated component loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SpliceScheduleComponent {
    /// 8-bit `component_tag`.
    pub component_tag: u8,
    /// 32-bit `utc_splice_time` (GPS-epoch seconds).
    pub utc_splice_time: u32,
}

/// One scheduled splice event.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SpliceScheduleEvent {
    /// 32-bit unique `splice_event_id` (§9.9.3).
    pub splice_event_id: u32,
    /// When `true`, the named event has been cancelled.
    pub splice_event_cancel_indicator: bool,
    /// `event_id_compliance_flag`: `false` = event id complies with §9.9.3.
    pub event_id_compliance_flag: bool,
    /// `out_of_network_indicator` (present only when not cancelled).
    pub out_of_network_indicator: bool,
    /// `program_splice_flag`: `true` = Program Splice Mode.
    pub program_splice_flag: bool,
    /// Program-mode `utc_splice_time`, present when `program_splice_flag == 1`.
    pub utc_splice_time: Option<u32>,
    /// Component-mode entries, present when `program_splice_flag == 0`
    /// (deprecated).
    pub components: Vec<SpliceScheduleComponent>,
    /// `break_duration()`, present when `duration_flag == 1`.
    pub break_duration: Option<BreakDuration>,
    /// `unique_program_id`.
    pub unique_program_id: u16,
    /// `avail_num`.
    pub avail_num: u8,
    /// `avails_expected`.
    pub avails_expected: u8,
    /// The 6 `reserved` bits after the compliance flag, written back as
    /// parsed.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub header_reserved: ReservedOnes<HEADER_RESERVED_WIDTH>,
    /// The 5 `reserved` bits at the end of the flags byte, written back as
    /// parsed.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub flags_reserved: ReservedOnes<FLAGS_RESERVED_WIDTH>,
}

impl Default for SpliceScheduleEvent {
    fn default() -> Self {
        Self {
            splice_event_id: 0,
            splice_event_cancel_indicator: false,
            event_id_compliance_flag: true,
            out_of_network_indicator: false,
            program_splice_flag: true,
            utc_splice_time: None,
            components: Vec::new(),
            break_duration: None,
            unique_program_id: 0,
            avail_num: 0,
            avails_expected: 0,
            header_reserved: ReservedOnes::FILL,
            flags_reserved: ReservedOnes::FILL,
        }
    }
}

impl SpliceScheduleEvent {
    fn serialized_len(&self) -> usize {
        // splice_event_id (4) + flags byte (1).
        let mut len = EVENT_HEADER_LEN;
        if self.splice_event_cancel_indicator {
            return len;
        }
        len += 1; // out_of_network/program/duration/reserved byte
        if self.program_splice_flag {
            len += UTC_SPLICE_TIME_LEN; // utc_splice_time
        } else {
            len += 1; // component_count
            len += self.components.len() * COMPONENT_LEN; // tag (1) + utc_splice_time (4)
        }
        if self.break_duration.is_some() {
            len += BreakDuration::LEN;
        }
        len += TRAILER_LEN; // unique_program_id (2) + avail_num (1) + avails_expected (1)
        len
    }

    fn parse_at(bytes: &[u8], pos: &mut usize) -> Result<Self> {
        let (hdr, _) = bytes[*pos..]
            .split_first_chunk::<EVENT_HEADER_LEN>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    *pos + EVENT_HEADER_LEN,
                    bytes.len(),
                    "splice_schedule event header",
                ),
            ))?;
        let splice_event_id = u32::from_be_bytes(be::<U32_LEN>(hdr, 0)?);
        let b = hdr[SPLICE_EVENT_ID_LEN];
        *pos += EVENT_HEADER_LEN;
        let cancel = b & CANCEL_INDICATOR_MASK != 0;
        let compliance = b & COMPLIANCE_INDICATOR_MASK != 0;

        let mut ev = Self {
            splice_event_id,
            splice_event_cancel_indicator: cancel,
            event_id_compliance_flag: compliance,
            header_reserved: ReservedOnes::from_bits(u64::from(b & HEADER_RESERVED_BITS)),
            ..Self::default()
        };
        if cancel {
            return Ok(ev);
        }

        need_in(bytes, *pos + 1, "splice_schedule event flags")?;
        let flags = bytes[*pos];
        *pos += 1;
        ev.out_of_network_indicator = flags & OUT_OF_NETWORK_MASK != 0;
        ev.program_splice_flag = flags & PROGRAM_SPLICE_MASK != 0;
        let duration_flag = flags & DURATION_FLAG_MASK != 0;
        ev.flags_reserved = ReservedOnes::from_bits(u64::from(flags & FLAGS_RESERVED_BITS));

        if ev.program_splice_flag {
            let (t, _) = bytes[*pos..]
                .split_first_chunk::<UTC_SPLICE_TIME_LEN>()
                .ok_or(Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort::new(
                        *pos + UTC_SPLICE_TIME_LEN,
                        bytes.len(),
                        "splice_schedule utc_splice_time",
                    ),
                ))?;
            ev.utc_splice_time = Some(u32::from_be_bytes(*t));
            *pos += UTC_SPLICE_TIME_LEN;
        } else {
            need_in(bytes, *pos + 1, "splice_schedule component_count")?;
            let count = bytes[*pos] as usize;
            *pos += 1;
            for _ in 0..count {
                let (comp, _) = bytes[*pos..].split_first_chunk::<COMPONENT_LEN>().ok_or(
                    Error::BufferTooShort(broadcast_core::error::BufferTooShort::new(
                        *pos + COMPONENT_LEN,
                        bytes.len(),
                        "splice_schedule component",
                    )),
                )?;
                let component_tag = comp[0];
                let utc_splice_time =
                    u32::from_be_bytes(be::<U32_LEN>(comp, COMPONENT_UTC_OFFSET)?);
                *pos += COMPONENT_LEN;
                ev.components.push(SpliceScheduleComponent {
                    component_tag,
                    utc_splice_time,
                });
            }
        }

        if duration_flag {
            ev.break_duration = Some(BreakDuration::parse(&bytes[*pos..])?);
            *pos += BreakDuration::LEN;
        }

        let (trailer, _) =
            bytes[*pos..]
                .split_first_chunk::<TRAILER_LEN>()
                .ok_or(Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort::new(
                        *pos + TRAILER_LEN,
                        bytes.len(),
                        "splice_schedule event trailer",
                    ),
                ))?;
        ev.unique_program_id =
            u16::from_be_bytes(be::<U16_LEN>(trailer, TRAILER_UNIQUE_PROGRAM_ID_OFFSET)?);
        ev.avail_num = trailer[TRAILER_AVAIL_NUM_OFFSET];
        ev.avails_expected = trailer[TRAILER_AVAILS_EXPECTED_OFFSET];
        *pos += TRAILER_LEN;
        Ok(ev)
    }

    fn serialize_at(&self, buf: &mut [u8], pos: &mut usize) -> Result<()> {
        buf[*pos..*pos + SPLICE_EVENT_ID_LEN].copy_from_slice(&self.splice_event_id.to_be_bytes());
        // cancel (1) + compliance (1) + 6 reserved bits = 1.
        buf[*pos + SPLICE_EVENT_ID_LEN] = (u8::from(self.splice_event_cancel_indicator)
            << TOP_BIT_SHIFT)
            | (u8::from(self.event_id_compliance_flag) << COMPLIANCE_SHIFT)
            | self.header_reserved.get() as u8;
        *pos += EVENT_HEADER_LEN;
        if self.splice_event_cancel_indicator {
            return Ok(());
        }

        let duration_flag = self.break_duration.is_some();
        // out_of_network (1) + program_splice (1) + duration (1) + 5 reserved.
        buf[*pos] = (u8::from(self.out_of_network_indicator) << TOP_BIT_SHIFT)
            | (u8::from(self.program_splice_flag) << PROGRAM_SPLICE_SHIFT)
            | (u8::from(duration_flag) << DURATION_FLAG_SHIFT)
            | self.flags_reserved.get() as u8;
        *pos += 1;

        if self.program_splice_flag {
            buf[*pos..*pos + UTC_SPLICE_TIME_LEN]
                .copy_from_slice(&self.utc_splice_time.unwrap_or(0).to_be_bytes());
            *pos += UTC_SPLICE_TIME_LEN;
        } else {
            buf[*pos] = broadcast_core::len::fit_u8(
                self.components.len(),
                "splice_schedule.component_count",
            )?;
            *pos += 1;
            for c in &self.components {
                buf[*pos] = c.component_tag;
                buf[*pos + COMPONENT_UTC_OFFSET..*pos + COMPONENT_LEN]
                    .copy_from_slice(&c.utc_splice_time.to_be_bytes());
                *pos += COMPONENT_LEN;
            }
        }

        if let Some(bd) = self.break_duration {
            *pos += bd.serialize_into(&mut buf[*pos..])?;
        }

        buf[*pos..*pos + U16_LEN].copy_from_slice(&self.unique_program_id.to_be_bytes());
        buf[*pos + TRAILER_AVAIL_NUM_OFFSET] = self.avail_num;
        buf[*pos + TRAILER_AVAILS_EXPECTED_OFFSET] = self.avails_expected;
        *pos += TRAILER_LEN;
        Ok(())
    }
}

/// splice_schedule() — §9.7.2, Table 9.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SpliceSchedule {
    /// The scheduled events (the `splice_count` loop).
    pub events: Vec<SpliceScheduleEvent>,
}

impl<'a> Parse<'a> for SpliceSchedule {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, 1, "splice_schedule splice_count")?;
        let count = bytes[0] as usize;
        let mut pos = 1;
        let mut events = Vec::with_capacity(count);
        for _ in 0..count {
            events.push(SpliceScheduleEvent::parse_at(bytes, &mut pos)?);
        }
        Ok(Self { events })
    }
}

impl Serialize for SpliceSchedule {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        1 + self
            .events
            .iter()
            .map(SpliceScheduleEvent::serialized_len)
            .sum::<usize>()
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SpliceSchedule")?;
        buf[0] = broadcast_core::len::fit_u8(self.events.len(), "splice_schedule.splice_count")?;
        let mut pos = 1;
        for ev in &self.events {
            ev.serialize_at(buf, &mut pos)?;
        }
        Ok(need)
    }
}

impl crate::traits::sealed::Sealed for SpliceSchedule {}

impl CommandDef<'_> for SpliceSchedule {
    const COMMAND_TYPE: u8 = COMMAND_TYPE;
    const NAME: &'static str = "SPLICE_SCHEDULE";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn rt(cmd: &SpliceSchedule) {
        let bytes = cmd.try_to_bytes().unwrap();
        assert_eq!(bytes.len(), cmd.serialized_len());
        let back = SpliceSchedule::parse(&bytes).unwrap();
        assert_eq!(*cmd, back);
        assert_eq!(back.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn round_trip_empty_schedule() {
        rt(&SpliceSchedule::default());
    }

    /// SC-W3 (#1129): `splice_count` is an 8-bit field but used to be written
    /// with `self.events.len() as u8`, wrapping to 0 for 256 events while all
    /// 256 were still serialized — a receiver would see an empty schedule
    /// followed by trailing garbage. Confirmed pre-fix: returned `Ok` with
    /// `buf[0] == 0`.
    #[test]
    fn over_255_events_rejected_not_wrapped() {
        let events = (0..256)
            .map(|i| SpliceScheduleEvent {
                splice_event_id: i,
                splice_event_cancel_indicator: true,
                ..Default::default()
            })
            .collect();
        let sched = SpliceSchedule { events };
        assert!(matches!(
            sched.try_to_bytes(),
            Err(Error::FieldOverflow(..))
        ));
    }

    /// The boundary: exactly 255 events still serializes and round-trips.
    #[test]
    fn exactly_255_events_round_trips() {
        let events = (0..255)
            .map(|i| SpliceScheduleEvent {
                splice_event_id: i,
                splice_event_cancel_indicator: true,
                ..Default::default()
            })
            .collect();
        rt(&SpliceSchedule { events });
    }

    #[test]
    fn round_trip_program_events() {
        rt(&SpliceSchedule {
            events: vec![
                SpliceScheduleEvent {
                    splice_event_id: 1,
                    out_of_network_indicator: true,
                    utc_splice_time: Some(0x1234_5678),
                    break_duration: Some(BreakDuration::new(false, 100)),
                    unique_program_id: 5,
                    avail_num: 1,
                    avails_expected: 2,
                    ..Default::default()
                },
                SpliceScheduleEvent {
                    splice_event_id: 2,
                    splice_event_cancel_indicator: true,
                    ..Default::default()
                },
            ],
        });
    }

    #[test]
    fn round_trip_component_event() {
        rt(&SpliceSchedule {
            events: vec![SpliceScheduleEvent {
                splice_event_id: 3,
                program_splice_flag: false,
                components: vec![
                    SpliceScheduleComponent {
                        component_tag: 1,
                        utc_splice_time: 0xAABBCCDD,
                    },
                    SpliceScheduleComponent {
                        component_tag: 2,
                        utc_splice_time: 0x11223344,
                    },
                ],
                unique_program_id: 9,
                ..Default::default()
            }],
        });
    }

    /// R12-10: reserved bits written as zero survive a round trip.
    #[test]
    fn zero_reserved_bits_round_trip() {
        let cmd = SpliceSchedule {
            events: vec![SpliceScheduleEvent::default()],
        };
        let mut bytes = cmd.try_to_bytes().unwrap();
        let header = 1 + SPLICE_EVENT_ID_LEN;
        bytes[header] &= !HEADER_RESERVED_BITS;
        bytes[header + 1] &= !FLAGS_RESERVED_BITS;
        let parsed = SpliceSchedule::parse(&bytes).unwrap();
        assert_eq!(parsed.events[0].header_reserved.get(), 0);
        assert_eq!(parsed.events[0].flags_reserved.get(), 0);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }
}
