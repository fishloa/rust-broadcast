//! The CAMM track: a file `mapillary_tools` 0.15.2 wrote, read through the
//! driver and the typed timed-metadata sample entry, with the expected values
//! from the writer's own inputs and its own parser's read-back (see
//! `fixtures/camm/PROVENANCE.md`). Packet types 0, 1 and 4 have no writer, so
//! those tests use values built by hand from the specification page.

use broadcast_core::{Parse, Serialize};
use isobmff::ReaderConfig;
use isobmff::camm::{
    CameraMotionMetadataSampleEntry, CammPacket, CammSample, GpsFixType, GpsPacket,
};
use isobmff::driver::{DriverStep, FileReader};
use isobmff::reader::TimedMetadataEntry;

fn bytes_of<T: Serialize<Error = isobmff::Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

struct Read {
    entry_body: Vec<u8>,
    handler: [u8; 4],
    timescale: u32,
    samples: Vec<(u64, u32, u64, Vec<u8>)>,
}

fn read_fixture() -> Read {
    let bytes = test_fixtures::read("camm/camm-mapillary.mp4");
    let mut reader = FileReader::new(
        std::io::Cursor::new(bytes),
        ReaderConfig::new(test_harness::isobmff_limits()),
    )
    .expect("open");
    let mut track = None;
    let mut refs = Vec::new();
    loop {
        match reader.step().expect("step") {
            DriverStep::Tracks(tracks) => {
                for t in tracks {
                    if let Some(entry) = t.entries.iter().find(|e| e.fourcc == *b"camm") {
                        assert!(matches!(
                            entry.timed_metadata(),
                            Some(TimedMetadataEntry::Camm(_))
                        ));
                        track =
                            Some((t.track_id, entry.body.clone(), t.handler, t.timescale.get()));
                    }
                }
            }
            DriverStep::Sample(sample) => refs.push(sample),
            DriverStep::Done => break,
            _ => {}
        }
    }
    let (id, entry_body, handler, timescale) = track.expect("a camm track");
    let mut samples = Vec::new();
    let mut buf = Vec::new();
    for sample in refs.iter().filter(|s| s.track == id) {
        reader.read_sample(sample, &mut buf).expect("sample");
        samples.push((sample.offset, sample.size, sample.decode_time, buf.clone()));
    }
    Read {
        entry_body,
        handler,
        timescale,
        samples,
    }
}

#[test]
fn the_sample_entry_is_typed_and_writes_back_to_the_file_bytes() {
    let read = read_fixture();
    assert_eq!(&read.handler, b"camm");
    let entry = CameraMotionMetadataSampleEntry::parse(&read.entry_body).expect("camm");
    assert_eq!(entry.data_reference_index(), 1);
    assert!(entry.children().is_empty() && entry.trailing().is_empty());
    assert_eq!(bytes_of(&entry), read.entry_body);
    assert_eq!(
        bytes_of(&CameraMotionMetadataSampleEntry::new()),
        read.entry_body
    );
}

#[test]
fn samples_sit_where_the_writers_table_says() {
    let read = read_fixture();
    let seen: Vec<(u64, u32)> = read.samples.iter().map(|s| (s.0, s.1)).collect();
    assert_eq!(
        seen,
        [
            (3118, 28),
            (3146, 16),
            (3162, 60),
            (3222, 16),
            (3238, 28),
            (3266, 16),
            (3282, 60)
        ]
    );
    let seconds: Vec<f64> = read
        .samples
        .iter()
        .map(|s| s.2 as f64 / f64::from(read.timescale))
        .collect();
    assert_eq!(seconds, [0.0, 0.125, 0.25, 0.375, 0.5, 0.625, 0.75]);
}

#[test]
fn every_packet_carries_the_values_mapillary_wrote() {
    let read = read_fixture();
    let parsed: Vec<CammSample> = read
        .samples
        .iter()
        .map(|s| CammSample::parse(&s.3).expect("sample"))
        .collect();
    for (sample, raw) in parsed.iter().zip(&read.samples) {
        assert_eq!(sample.reserved(), 0);
        assert!(sample.trailing().is_empty());
        assert_eq!(bytes_of(sample), raw.3);
    }
    let types: Vec<u16> = parsed.iter().map(|s| s.packet().packet_type()).collect();
    assert_eq!(types, [5, 3, 6, 2, 5, 7, 6]);
    assert_eq!(
        parsed[0].packet(),
        &CammPacket::MinGps {
            latitude: 51.5,
            longitude: -0.25,
            altitude: 10.5
        }
    );
    assert_eq!(
        parsed[4].packet(),
        &CammPacket::MinGps {
            latitude: 51.75,
            longitude: -0.5,
            altitude: -1.0
        }
    );
    assert_eq!(
        parsed[1].packet(),
        &CammPacket::Acceleration([0.5, -9.75, 1.25])
    );
    assert_eq!(parsed[3].packet(), &CammPacket::Gyro([0.0625, -0.125, 2.5]));
    assert_eq!(
        parsed[5].packet(),
        &CammPacket::MagneticField([20.5, -30.25, 40.0])
    );
    assert_eq!(
        parsed[2].packet(),
        &CammPacket::Gps(
            GpsPacket::new(1_234_567_890.5, GpsFixType::Fix3d)
                .with_position(48.5, 2.25, 35.5)
                .with_accuracy(1.5, 2.5, 0.75)
                .with_velocity(0.25, -0.5, 0.125)
        )
    );
    assert_eq!(
        parsed[6].packet(),
        &CammPacket::Gps(
            GpsPacket::new(1_234_567_891.5, GpsFixType::Other(-1))
                .with_position(-33.5, 151.25, -2.5)
                .with_accuracy(3.0, 4.0, 0.5)
                .with_velocity(1.0, 2.0, -3.0)
        )
    );
}

/// Types 0, 1 and 4: no installed tool writes them, so these bytes are built
/// by hand from the page's table.
#[test]
fn types_without_a_writer_follow_the_pages_table() {
    let mut angle = vec![0, 0, 0, 0];
    for v in [1.0f32, -2.0, 0.5] {
        angle.extend_from_slice(&v.to_le_bytes());
    }
    let sample = CammSample::parse(&angle).expect("type 0");
    assert_eq!(sample.packet(), &CammPacket::AngleAxis([1.0, -2.0, 0.5]));
    assert_eq!(bytes_of(&sample), angle);

    let mut exposure = vec![0, 0, 1, 0];
    exposure.extend_from_slice(&(-5i32).to_le_bytes());
    exposure.extend_from_slice(&7_000_000i32.to_le_bytes());
    let sample = CammSample::parse(&exposure).expect("type 1");
    assert_eq!(
        sample.packet(),
        &CammPacket::ExposureTime {
            pixel_exposure_time: -5,
            rolling_shutter_skew_time: 7_000_000
        }
    );
    assert_eq!(bytes_of(&sample), exposure);

    let mut position = vec![0, 0, 4, 0];
    for v in [3.0f32, 4.0, 5.0] {
        position.extend_from_slice(&v.to_le_bytes());
    }
    let sample = CammSample::parse(&position).expect("type 4");
    assert_eq!(sample.packet(), &CammPacket::Position([3.0, 4.0, 5.0]));
    assert_eq!(bytes_of(&sample), position);
}

#[test]
fn unknown_types_short_bodies_reserved_bits_and_trailing_bytes_are_carried() {
    let unknown = [0, 0, 9, 0, 1, 2, 3];
    let sample = CammSample::parse(&unknown).expect("unknown type");
    assert_eq!(
        sample.packet(),
        &CammPacket::Unknown {
            packet_type: 9,
            data: vec![1, 2, 3]
        }
    );
    assert_eq!(bytes_of(&sample), unknown);

    let short = [0, 0, 2, 0, 1, 2, 3];
    let sample = CammSample::parse(&short).expect("short gyro");
    assert!(matches!(
        sample.packet(),
        CammPacket::Unknown { packet_type: 2, .. }
    ));
    assert_eq!(bytes_of(&sample), short);

    let mut odd = vec![0x34, 0x12, 3, 0];
    for v in [1.0f32, 2.0, 3.0] {
        odd.extend_from_slice(&v.to_le_bytes());
    }
    odd.extend_from_slice(&[0xAA, 0xBB]);
    let sample = CammSample::parse(&odd).expect("padded");
    assert_eq!(sample.reserved(), 0x1234);
    assert_eq!(sample.trailing(), &[0xAA, 0xBB]);
    assert_eq!(bytes_of(&sample), odd);

    assert!(CammSample::parse(&[0, 0, 3]).is_err());
}

#[test]
fn a_changed_field_changes_the_bytes_and_a_nan_survives() {
    let read = read_fixture();
    let raw = &read.samples[1].3;
    let sample = CammSample::parse(raw).expect("accl");
    let changed = CammSample::new(CammPacket::Acceleration([0.5, -9.5, 1.25]));
    let a = bytes_of(&sample);
    let b = bytes_of(&changed);
    assert_eq!(a.len(), b.len());
    assert_eq!(a.iter().zip(&b).filter(|(x, y)| x != y).count(), 1);

    let mut nan = vec![0, 0, 7, 0];
    for bits in [0x7FC0_0001u32, 0xFFC0_0002, 0x7F80_0000] {
        nan.extend_from_slice(&bits.to_le_bytes());
    }
    assert_eq!(bytes_of(&CammSample::parse(&nan).expect("nan")), nan);
}

#[test]
fn a_camm_entry_keeps_children_and_trailing_bytes() {
    let mut bytes = vec![
        0, 0, 0, 0x1C, b'c', b'a', b'm', b'm', 1, 2, 3, 4, 5, 6, 0, 2,
    ];
    bytes.extend_from_slice(&[0, 0, 0, 8, b'f', b'r', b'e', b'e', 9, 9, 9, 9]);
    let entry = CameraMotionMetadataSampleEntry::parse(&bytes).expect("camm");
    assert_eq!(entry.data_reference_index(), 2);
    assert_eq!(entry.reserved(), [1, 2, 3, 4, 5, 6]);
    assert_eq!(entry.children().len(), 1);
    assert_eq!(entry.trailing(), &[9, 9, 9, 9]);
    assert_eq!(bytes_of(&entry), bytes);
}

#[test]
fn hostile_samples_never_panic_and_round_trip_when_they_parse() {
    let read = read_fixture();
    for (_, _, _, raw) in &read.samples {
        for cut in 0..raw.len() {
            if let Ok(s) = CammSample::parse(&raw[..cut]) {
                assert_eq!(bytes_of(&s), raw[..cut]);
            }
        }
        for at in 0..raw.len() {
            let mut flipped = raw.clone();
            flipped[at] ^= 0xFF;
            let s = CammSample::parse(&flipped).expect("a four-byte header parses");
            assert_eq!(bytes_of(&s), flipped);
        }
    }
}

#[test]
fn every_gps_field_is_read_from_its_own_place() {
    let mut body = vec![0, 0, 6, 0];
    body.extend_from_slice(&1234.5f64.to_le_bytes());
    body.extend_from_slice(&2i32.to_le_bytes());
    body.extend_from_slice(&51.25f64.to_le_bytes());
    body.extend_from_slice(&(-0.125f64).to_le_bytes());
    for v in [10.0f32, 1.5, 2.5, 3.0, 4.0, 5.0, 0.75] {
        body.extend_from_slice(&v.to_le_bytes());
    }
    let sample = CammSample::parse(&body).expect("gps");
    let CammPacket::Gps(gps) = sample.packet() else {
        panic!("not a gps packet");
    };
    assert_eq!(gps.time_gps_epoch(), 1234.5);
    assert_eq!(gps.fix_type(), GpsFixType::Fix2d);
    assert_eq!(gps.latitude(), 51.25);
    assert_eq!(gps.longitude(), -0.125);
    assert_eq!(gps.altitude(), 10.0);
    assert_eq!(gps.horizontal_accuracy(), 1.5);
    assert_eq!(gps.vertical_accuracy(), 2.5);
    assert_eq!(gps.velocity(), [3.0, 4.0, 5.0]);
    assert_eq!(gps.speed_accuracy(), 0.75);
    assert_eq!(bytes_of(&sample), body);
}

#[test]
fn fix_values_map_to_their_wire_numbers() {
    assert_eq!(GpsFixType::from_value(0), GpsFixType::None);
    assert_eq!(GpsFixType::from_value(1), GpsFixType::Other(1));
    assert_eq!(GpsFixType::from_value(2), GpsFixType::Fix2d);
    assert_eq!(GpsFixType::from_value(3), GpsFixType::Fix3d);
    assert_eq!(GpsFixType::Fix2d.value(), 2);
}

#[test]
fn display_of_an_unnamed_value_keeps_the_value() {
    assert_eq!(GpsFixType::Other(7).to_string(), "unspecified(0x07)");
    assert_ne!(
        GpsFixType::Other(7).to_string(),
        GpsFixType::Other(8).to_string()
    );
    let a = CammPacket::Unknown {
        packet_type: 0x1234,
        data: vec![],
    };
    let b = CammPacket::Unknown {
        packet_type: 0x1235,
        data: vec![],
    };
    assert_eq!(a.to_string(), "unknown(0x1234)");
    assert_ne!(a.to_string(), b.to_string());
    assert_eq!(GpsFixType::Fix3d.to_string(), "3D fix");
}

#[test]
fn a_size_zero_last_child_stays_size_zero_and_one_before_another_does_not() {
    let mut bytes = vec![
        0, 0, 0, 0x18, b'c', b'a', b'm', b'm', 0, 0, 0, 0, 0, 0, 0, 1,
    ];
    bytes.extend_from_slice(&[0, 0, 0, 0, b'z', b'z', b'z', b'z']);
    let entry = CameraMotionMetadataSampleEntry::parse(&bytes).expect("camm");
    assert_eq!(entry.children().len(), 1);
    assert_eq!(bytes_of(&entry), bytes);

    let mut first = isobmff::box_support::OpaqueBox::new(*b"zzzz", vec![1]);
    first.to_end = true;
    let second = isobmff::box_support::OpaqueBox::new(*b"yyyy", vec![2]);
    let built = CameraMotionMetadataSampleEntry::new().with_children(vec![first, second]);
    let again = CameraMotionMetadataSampleEntry::parse(&bytes_of(&built)).expect("reparse");
    assert_eq!(again.children().len(), 2);
}

#[test]
fn a_size_zero_child_followed_by_trailing_bytes_is_written_compact() {
    let mut child = isobmff::box_support::OpaqueBox::new(*b"zzzz", vec![1]);
    child.to_end = true;
    let built = CameraMotionMetadataSampleEntry::new()
        .with_children(vec![child])
        .with_trailing(vec![5, 6]);
    let again = CameraMotionMetadataSampleEntry::parse(&bytes_of(&built)).expect("reparse");
    assert_eq!(again.children().len(), 1);
    assert_eq!(again.children()[0].data, vec![1]);
    assert_eq!(again.trailing(), &[5, 6]);
}
