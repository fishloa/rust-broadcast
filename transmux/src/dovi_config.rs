//! Conversion between the Dolby Vision `DOVI_video_stream_descriptor` of a PMT
//! ES_info loop and the ISOBMFF `dvcC`/`dvvC` configuration record.
//!
//! Sources:
//! `private/specs-verified/dolby/vision/dolby-vision-streams-in-mpeg2-ts-v1.2.md`
//! (Table 3-2) and
//! `private/specs-verified/dolby/vision/dolby-vision-streams-in-isobmff-v2.0-2017-12.md`
//! (the `DOVIDecoderConfigurationRecord`).
//!
//! The descriptor carries `dependency_pid` and a few reserved bits the record
//! has no field for, and the record carries 156 reserved bits the descriptor
//! has none for; a record converted back from a descriptor has the spec's zero
//! reserved bits.

use dvb_si::descriptors::dovi_video_stream::DoviVideoStreamDescriptor;
use isobmff::dovi::{
    DOVI_RESERVED_ZERO, DoviBlSignalCompatibilityId, DoviDecoderConfigurationRecord,
};

/// The configuration record of a `DOVI_video_stream_descriptor`.
#[must_use]
pub fn record_from_descriptor(d: &DoviVideoStreamDescriptor) -> DoviDecoderConfigurationRecord {
    DoviDecoderConfigurationRecord {
        version_major: d.version_major,
        version_minor: d.version_minor,
        profile: d.profile,
        level: d.level,
        rpu_present: d.rpu_present,
        el_present: d.el_present,
        bl_present: d.bl_present,
        bl_signal_compatibility_id: DoviBlSignalCompatibilityId::from_code(
            d.bl_signal_compatibility_id,
        ),
        reserved: DOVI_RESERVED_ZERO,
    }
}

/// The `DOVI_video_stream_descriptor` announcing `record`. `dependency_pid`
/// is the PID of the base layer a record without one (`bl_present` false)
/// depends on; the descriptor's serializer refuses a pid that does not match
/// the flag.
#[must_use]
pub fn descriptor_from_record(
    record: &DoviDecoderConfigurationRecord,
    dependency_pid: Option<u16>,
) -> DoviVideoStreamDescriptor {
    DoviVideoStreamDescriptor {
        version_major: record.version_major,
        version_minor: record.version_minor,
        profile: record.profile,
        level: record.level,
        rpu_present: record.rpu_present,
        el_present: record.el_present,
        bl_present: record.bl_present,
        dependency_pid,
        dependency_reserved: 0,
        bl_signal_compatibility_id: record.bl_signal_compatibility_id.code(),
        reserved: 0,
        extension: alloc::vec::Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::{Parse, Serialize};

    const P81: [u8; 5] = [0x01, 0x00, 0x10, 0x1D, 0x10];
    const P7_WITH_PID: [u8; 7] = [0x01, 0x00, 0x0E, 0x1A, 0x12, 0x30, 0x60];

    fn descriptor(body: &[u8]) -> DoviVideoStreamDescriptor {
        let mut framed = alloc::vec![
            dvb_si::descriptors::dovi_video_stream::TAG,
            body.len() as u8
        ];
        framed.extend_from_slice(body);
        DoviVideoStreamDescriptor::parse(&framed).unwrap()
    }

    #[test]
    fn descriptor_to_record_and_back_round_trips() {
        for body in [&P81[..], &P7_WITH_PID[..]] {
            let d = descriptor(body);
            let record = record_from_descriptor(&d);
            assert_eq!(record.profile, d.profile);
            assert_eq!(record.try_to_bytes().unwrap().len(), 24);
            let back = descriptor_from_record(&record, d.dependency_pid);
            assert_eq!(back.try_to_bytes().unwrap()[2..], *body);
            assert_eq!(record_from_descriptor(&back), record);
        }
    }

    #[test]
    fn record_to_descriptor_and_back_round_trips() {
        let record = record_from_descriptor(&descriptor(&P81));
        let bytes = record.try_to_bytes().unwrap();
        let reparsed = DoviDecoderConfigurationRecord::parse(&bytes).unwrap();
        assert_eq!(
            record_from_descriptor(&descriptor_from_record(&reparsed, None)),
            record
        );
    }

    #[test]
    fn the_record_carries_the_fields_the_descriptor_states() {
        let record = record_from_descriptor(&descriptor(&P7_WITH_PID));
        assert_eq!((record.profile, record.level), (7, 3));
        assert!(!record.rpu_present && record.el_present && !record.bl_present);
        assert_eq!(record.bl_signal_compatibility_id.code(), 6);
    }
}
