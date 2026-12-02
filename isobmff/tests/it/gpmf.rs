//! GoPro GPMF and the GoPro `udta` atoms on the three committed captures, and
//! the stream's structure on hand-built bytes laid out as GoPro's published
//! description lays them out.

use broadcast_core::ParseWith;
use broadcast_core::Serialize;
use broadcast_core::damage::DamageKind;
use isobmff::gpmf::{
    Gpmf, GpmfBody, GpmfEntry, GpmfKey, GpmfLimits, GpmfScalar, GpmfStructure, GpmfType,
};
use isobmff::metadata::{GoProAtom, Udta, UdtaChild};
use isobmff::{Reader, ReaderConfig, SampleOrder, Step};

const CAPTURES: [&str; 3] = [
    "camera/gopro-hero6-ble.mp4",
    "camera/gopro-karma.mp4",
    "camera/gopro-max-heromode.mp4",
];

const LIMITS: GpmfLimits = GpmfLimits {
    max_depth: 16,
    max_entries: 1 << 20,
    max_values: 1 << 24,
};

fn capture(name: &str) -> Option<Vec<u8>> {
    test_fixtures::require_bytes(&format!("mp4/{name}"), "gpmf")
}

fn gpmd_samples(bytes: &[u8]) -> Vec<Vec<u8>> {
    let config = ReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(bytes.len() as u64))
        .with_order(SampleOrder::File);
    let mut reader = Reader::new(config);
    let mut gpmd_tracks = Vec::new();
    let mut samples = Vec::new();
    loop {
        match reader.step().expect("reader step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("range end")).expect("end");
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                    .expect("supply");
            }
            Step::Tracks(tracks) => {
                for track in tracks {
                    if track
                        .entries
                        .first()
                        .is_some_and(|entry| entry.fourcc == *b"gpmd")
                    {
                        gpmd_tracks.push(track.track_id);
                    }
                }
            }
            Step::Sample(sample) if gpmd_tracks.contains(&sample.track) => {
                let start = usize::try_from(sample.offset).expect("offset");
                let end = start + usize::try_from(sample.size).expect("size");
                samples.push(bytes[start..end].to_vec());
            }
            Step::Done => break,
            _ => {}
        }
    }
    samples
}

fn udta_of(bytes: &[u8]) -> Udta {
    for item in isobmff::BoxIter::new(bytes) {
        let item = item.expect("top-level box");
        if item.four_cc() == *b"moov" {
            for child in item.children() {
                let child = child.expect("moov child");
                if child.four_cc() == *b"udta" {
                    return Udta::parse_with(child.bytes, &test_harness::isobmff_limits())
                        .expect("udta parses");
                }
            }
        }
    }
    panic!("no moov/udta");
}

fn walk<'a>(entries: &'a [GpmfEntry], out: &mut Vec<&'a GpmfEntry>) {
    for entry in entries {
        out.push(entry);
        walk(entry.children(), out);
    }
}

#[test]
fn every_gpmd_sample_of_every_capture_parses_cleanly_and_writes_back() {
    let mut seen = 0usize;
    for name in CAPTURES {
        let Some(bytes) = capture(name) else {
            continue;
        };
        let samples = gpmd_samples(&bytes);
        assert!(!samples.is_empty(), "{name}: no gpmd samples");
        for (index, sample) in samples.iter().enumerate() {
            let (gpmf, damage) = Gpmf::parse_report(sample, &LIMITS);
            assert!(damage.is_empty(), "{name} sample {index}: {damage:?}");
            assert!(gpmf.trailing.is_empty(), "{name} sample {index}: tail");
            assert_eq!(
                gpmf.try_to_bytes().expect("writes"),
                *sample,
                "{name} sample {index}"
            );
            let mut all = Vec::new();
            walk(&gpmf.entries, &mut all);
            assert!(
                all.iter()
                    .all(|entry| !matches!(entry.body, GpmfBody::Opaque(_))),
                "{name} sample {index}: an entry stayed opaque"
            );
            seen += 1;
        }
    }
    assert!(seen > 0 || test_fixtures::private("mp4").is_none());
}

#[test]
fn complex_entries_resolve_through_their_type_declaration() {
    let Some(bytes) = capture("camera/gopro-hero6-ble.mp4") else {
        return;
    };
    let mut structured = 0usize;
    for sample in gpmd_samples(&bytes) {
        let gpmf = Gpmf::parse_with(&sample, &LIMITS).expect("parses");
        let mut all = Vec::new();
        walk(&gpmf.entries, &mut all);
        for entry in all {
            if entry.value_type == GpmfType::Complex {
                let GpmfBody::Structured { structure, rows } = &entry.body else {
                    panic!("{}: complex entry not resolved", entry.key.name());
                };
                assert_eq!(
                    structure.row_len(),
                    Some(usize::from(entry.structure_size)),
                    "{}",
                    entry.key.name()
                );
                assert_eq!(rows.len(), usize::from(entry.repeat));
                structured += 1;
            }
        }
    }
    assert!(structured > 0);
}

#[test]
fn the_hero6_global_settings_read_as_the_camera_reports_them() {
    let Some(bytes) = capture("camera/gopro-hero6-ble.mp4") else {
        return;
    };
    let udta = udta_of(&bytes);
    let gpmf = udta
        .children
        .iter()
        .find_map(|child| match child {
            UdtaChild::Gpmf(gpmf) => Some(gpmf),
            _ => None,
        })
        .expect("a GPMF atom");
    let device = gpmf.entries.first().expect("a device");
    assert_eq!(device.key, GpmfKey::Devc);
    let text = |key| {
        gpmf.find(key)
            .unwrap_or_else(|| panic!("{key:?}"))
            .as_text()
            .expect("text")
    };
    assert_eq!(text(GpmfKey::Dvnm), "Video Global Settings");
    assert_eq!(text(GpmfKey::Fmwr), "HD6.01.02.01.00");
    assert_eq!(text(GpmfKey::Minf), "HERO6 Black");
    assert_eq!(text(GpmfKey::Casn), "C3221324528802");
    let GpmfBody::Values(values) = &gpmf.find(GpmfKey::Dvid).expect("DVID").body else {
        panic!("DVID values");
    };
    assert_eq!(values.as_slice(), [GpmfScalar::Unsigned32(1)]);
}

#[test]
fn the_udta_atoms_repeat_the_global_settings_of_the_gpmf_atom() {
    let mut compared = 0usize;
    for name in CAPTURES {
        let Some(bytes) = capture(name) else {
            continue;
        };
        let udta = udta_of(&bytes);
        let mut firmware = None;
        let mut lens = None;
        let mut camera = None;
        let mut gpmf = None;
        for child in &udta.children {
            match child {
                UdtaChild::GoPro(GoProAtom::Firmware(text)) => firmware = Some(text.clone()),
                UdtaChild::GoPro(GoProAtom::LensInfo {
                    text: serial,
                    field_len,
                }) => {
                    lens = Some((serial.clone(), *field_len));
                }
                UdtaChild::GoPro(GoProAtom::CameraInfo(id)) => camera = Some(*id),
                UdtaChild::Gpmf(stream) => gpmf = Some(stream),
                _ => {}
            }
        }
        let firmware = firmware.unwrap_or_else(|| panic!("{name}: FIRM"));
        let (serial, field_len) = lens.unwrap_or_else(|| panic!("{name}: LENS"));
        assert!(camera.is_some(), "{name}: CAME");
        assert!(!serial.is_empty());
        let Some(gpmf) = gpmf else {
            continue;
        };
        assert_eq!(
            gpmf.find(GpmfKey::Fmwr).and_then(GpmfEntry::as_text),
            Some(firmware)
        );
        let linf = gpmf.find(GpmfKey::Linf).expect("LINF");
        assert_eq!(linf.as_text(), Some(serial));
        assert_eq!(usize::from(linf.repeat), field_len);
        let cinf = gpmf.find(GpmfKey::Cinf).expect("CINF");
        let GpmfBody::Values(values) = &cinf.body else {
            panic!("CINF values");
        };
        let bytes: Vec<u8> = values
            .iter()
            .map(|value| match value {
                GpmfScalar::Unsigned8(byte) => *byte,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            Some(bytes.as_slice()),
            camera.as_ref().map(|id| id.as_slice())
        );
        compared += 1;
    }
    assert!(compared > 0 || test_fixtures::private("mp4").is_none());
}

#[test]
fn the_cameras_other_atoms_stay_opaque_and_every_udta_writes_back() {
    for name in CAPTURES {
        let Some(bytes) = capture(name) else {
            continue;
        };
        let udta = udta_of(&bytes);
        for child in &udta.children {
            if let UdtaChild::Opaque(opaque) = child {
                assert!(
                    matches!(
                        &opaque.box_type,
                        b"SETT" | b"HMMT" | b"BCID" | b"GUMI" | b"AMBA" | b"free"
                    ),
                    "{name}: unexpected opaque {:?}",
                    opaque.box_type
                );
            }
        }
        let rewritten = udta.try_to_bytes().expect("udta writes");
        let original = isobmff::BoxIter::new(&bytes)
            .filter_map(Result::ok)
            .filter(|item| item.four_cc() == *b"moov")
            .flat_map(|moov| moov.children().filter_map(Result::ok).collect::<Vec<_>>())
            .find(|child| child.four_cc() == *b"udta")
            .expect("udta")
            .bytes
            .to_vec();
        assert_eq!(rewritten, original, "{name}");
    }
}

#[test]
fn filler_bytes_a_camera_leaves_after_a_payload_are_kept() {
    let Some(bytes) = capture("camera/gopro-karma.mp4") else {
        return;
    };
    let mut nonzero = 0usize;
    for sample in gpmd_samples(&bytes) {
        let gpmf = Gpmf::parse_with(&sample, &LIMITS).expect("parses");
        let mut all = Vec::new();
        walk(&gpmf.entries, &mut all);
        nonzero += all
            .iter()
            .filter(|entry| entry.padding.iter().any(|byte| *byte != 0))
            .count();
        assert_eq!(gpmf.try_to_bytes().expect("writes"), sample);
    }
    assert!(nonzero > 0, "the capture's non-zero filler is the point");
}

fn entry_bytes(key: &[u8; 4], kind: u8, size: u8, repeat: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = key.to_vec();
    out.push(kind);
    out.push(size);
    out.extend_from_slice(&repeat.to_be_bytes());
    out.extend_from_slice(payload);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
    out
}

#[test]
fn the_published_nesting_example_builds_and_reads_back() {
    let name = entry_bytes(b"DVNM", b'c', 1, 6, b"Camera");
    let id = entry_bytes(b"DVID", b'L', 4, 1, &0x1001u32.to_be_bytes());
    let mut payload = id.clone();
    payload.extend_from_slice(&name);
    let devc = entry_bytes(b"DEVC", 0, 1, payload.len() as u16, &payload);
    let (gpmf, damage) = Gpmf::parse_report(&devc, &LIMITS);
    assert!(damage.is_empty());
    let built = GpmfEntry::nested(
        GpmfKey::Devc,
        vec![
            GpmfEntry::samples(
                GpmfKey::Dvid,
                GpmfType::Unsigned32,
                1,
                vec![GpmfScalar::Unsigned32(0x1001)],
            )
            .expect("dvid"),
            GpmfEntry::text(GpmfKey::Dvnm, "Camera").expect("dvnm"),
        ],
    )
    .expect("devc");
    assert_eq!(gpmf.entries, vec![built]);
    assert_eq!(gpmf.try_to_bytes().expect("writes"), devc);
}

#[test]
fn a_three_axis_sample_keeps_its_axes_and_alignment() {
    let mut payload = Vec::new();
    for value in [4418i16, -628, -571, 1, 2, 3] {
        payload.extend_from_slice(&value.to_be_bytes());
    }
    let wire = entry_bytes(b"ACCL", b's', 6, 2, &payload);
    let gpmf = Gpmf::parse_with(&wire, &LIMITS).expect("parses");
    let entry = &gpmf.entries[0];
    assert_eq!(entry.key, GpmfKey::Accl);
    assert_eq!((entry.structure_size, entry.repeat), (6, 2));
    let GpmfBody::Values(values) = &entry.body else {
        panic!("values");
    };
    assert_eq!(values[1], GpmfScalar::Signed16(-628));
    assert_eq!(gpmf.try_to_bytes().expect("writes"), wire);
}

#[test]
fn a_type_declaration_with_an_array_and_a_trailing_nul_resolves_a_complex_entry() {
    let declared = GpmfStructure::parse(b"f[2]sL\0").expect("structure");
    assert_eq!(declared.row_len(), Some(14));
    assert_eq!(declared.row_values(), Some(4));
    let mut row = Vec::new();
    row.extend_from_slice(&1.5f32.to_be_bytes());
    row.extend_from_slice(&2.5f32.to_be_bytes());
    row.extend_from_slice(&(-3i16).to_be_bytes());
    row.extend_from_slice(&9u32.to_be_bytes());
    let mut wire = entry_bytes(b"TYPE", b'c', 1, 6, b"f[2]sL");
    wire.extend(entry_bytes(b"myDD", b'?', 14, 1, &row));
    let gpmf = Gpmf::parse_with(&wire, &LIMITS).expect("parses");
    assert_eq!(gpmf.entries[1].key, GpmfKey::Other(*b"myDD"));
    let GpmfBody::Structured { rows, .. } = &gpmf.entries[1].body else {
        panic!("structured");
    };
    assert_eq!(rows[0][0], GpmfScalar::from_f32(1.5));
    assert_eq!(rows[0][2], GpmfScalar::Signed16(-3));
    assert_eq!(gpmf.try_to_bytes().expect("writes"), wire);
}

#[test]
fn a_complex_entry_without_a_usable_type_stays_opaque_and_exact() {
    let wire = entry_bytes(b"FACE", b'?', 4, 2, &[1, 2, 3, 4, 5, 6, 7, 8]);
    let (gpmf, damage) = Gpmf::parse_report(&wire, &LIMITS);
    assert!(matches!(gpmf.entries[0].body, GpmfBody::Opaque(_)));
    assert_eq!(damage.len(), 1);
    assert_eq!(damage[0].kind(), DamageKind::MetadataUninterpreted);
    assert_eq!(gpmf.try_to_bytes().expect("writes"), wire);
}

#[test]
fn an_unpublished_type_and_an_indivisible_size_stay_opaque() {
    let mut wire = entry_bytes(b"ABCD", b'z', 4, 1, &[1, 2, 3, 4]);
    wire.extend(entry_bytes(b"EFGH", b'L', 3, 1, &[1, 2, 3]));
    let (gpmf, damage) = Gpmf::parse_report(&wire, &LIMITS);
    assert!(
        gpmf.entries
            .iter()
            .all(|entry| matches!(entry.body, GpmfBody::Opaque(_)))
    );
    assert_eq!(damage.len(), 2);
    assert_eq!(gpmf.entries[0].value_type, GpmfType::Unknown(b'z'));
    assert_eq!(gpmf.try_to_bytes().expect("writes"), wire);
}

#[test]
fn a_truncated_entry_is_reported_and_its_bytes_are_kept() {
    let mut wire = entry_bytes(b"DVID", b'L', 4, 1, &7u32.to_be_bytes());
    let good = wire.len();
    wire.extend_from_slice(b"ACCL");
    wire.extend_from_slice(&[b's', 6, 0, 99, 1, 2]);
    let (gpmf, damage) = Gpmf::parse_report(&wire, &LIMITS);
    assert_eq!(gpmf.entries.len(), 1);
    assert_eq!(gpmf.trailing.len(), wire.len() - good);
    assert_eq!(damage.len(), 1);
    assert_eq!(damage[0].kind(), DamageKind::InputTruncated);
    assert_eq!(damage[0].fourcc(), Some(*b"ACCL"));
    assert_eq!(gpmf.try_to_bytes().expect("writes"), wire);
}

#[test]
fn zeroed_spare_room_is_no_damage_and_other_garbage_is() {
    let mut wire = entry_bytes(b"DVID", b'L', 4, 1, &7u32.to_be_bytes());
    wire.extend_from_slice(&[0; 32]);
    let (gpmf, damage) = Gpmf::parse_report(&wire, &LIMITS);
    assert!(damage.is_empty());
    assert_eq!(gpmf.trailing, vec![0; 32]);
    wire.extend_from_slice(&[0xff; 5]);
    let (_, damage) = Gpmf::parse_report(&wire, &LIMITS);
    assert_eq!(damage.len(), 1);
}

#[test]
fn the_callers_limits_bound_depth_entries_and_values() {
    let leaf = entry_bytes(b"DVID", b'L', 4, 1, &7u32.to_be_bytes());
    let mut wire = leaf.clone();
    for _ in 0..4 {
        wire = entry_bytes(b"STRM", 0, 1, wire.len() as u16, &wire);
    }
    let shallow = GpmfLimits {
        max_depth: 2,
        ..LIMITS
    };
    let (gpmf, damage) = Gpmf::parse_report(&wire, &shallow);
    assert_eq!(damage.len(), 1);
    assert_eq!(damage[0].kind(), DamageKind::LimitReached);
    assert_eq!(gpmf.try_to_bytes().expect("writes"), wire);

    let two = [leaf.clone(), leaf.clone()].concat();
    let one_entry = GpmfLimits {
        max_entries: 1,
        ..LIMITS
    };
    let (gpmf, damage) = Gpmf::parse_report(&two, &one_entry);
    assert_eq!(gpmf.entries.len(), 1);
    assert_eq!(damage[0].kind(), DamageKind::LimitReached);
    assert_eq!(gpmf.try_to_bytes().expect("writes"), two);

    let no_values = GpmfLimits {
        max_values: 0,
        ..LIMITS
    };
    let (gpmf, damage) = Gpmf::parse_report(&leaf, &no_values);
    assert!(matches!(gpmf.entries[0].body, GpmfBody::Opaque(_)));
    assert_eq!(damage[0].kind(), DamageKind::LimitReached);
}

#[test]
fn a_hostile_nest_does_not_recurse_without_bound() {
    let mut wire = entry_bytes(b"DVID", b'L', 4, 1, &7u32.to_be_bytes());
    for _ in 0..200 {
        let len = u16::try_from(wire.len()).unwrap_or(u16::MAX);
        if wire.len() > usize::from(u16::MAX) {
            break;
        }
        wire = entry_bytes(b"STRM", 0, 1, len, &wire);
    }
    let gpmf = Gpmf::parse_with(&wire, &LIMITS).expect("parses");
    assert_eq!(gpmf.try_to_bytes().expect("writes"), wire);
}

#[test]
fn a_mismatched_header_is_refused_on_write_not_silently_rewritten() {
    let mut entry = GpmfEntry::text(GpmfKey::Dvnm, "Camera").expect("entry");
    entry.repeat += 1;
    let gpmf = Gpmf::new(vec![entry]);
    assert!(gpmf.try_to_bytes().is_err());
}

#[test]
fn keys_round_trip_and_unknown_keys_are_kept() {
    for key in GpmfKey::NAMED {
        assert_eq!(GpmfKey::from_fourcc(key.fourcc()), *key);
        assert_eq!(key.name().as_bytes(), key.fourcc());
    }
    assert_eq!(GpmfKey::from_fourcc(*b"myDD"), GpmfKey::Other(*b"myDD"));
}

#[test]
fn every_type_byte_round_trips() {
    for byte in 0..=u8::MAX {
        assert_eq!(GpmfType::from_byte(byte).to_byte(), byte);
    }
}

#[test]
fn the_gopro_atoms_refuse_what_they_cannot_reproduce() {
    let lens = GoProAtom::parse_body(*b"LENS", b"C1\0\0\0\0").expect("lens");
    assert!(matches!(
        &lens,
        GoProAtom::LensInfo { text, field_len: 6 } if text == "C1"
    ));
    assert!(GoProAtom::parse_body(*b"LENS", b"C1\0x").is_err());
    assert!(GoProAtom::parse_body(*b"CAME", &[0; 15]).is_err());
    assert!(GoProAtom::parse_body(*b"MUID", &[0; 31]).is_err());
    assert!(GoProAtom::parse_body(*b"FIRM", &[0xff, 0xfe]).is_err());
    assert!(GoProAtom::parse_body(*b"SETT", &[0; 12]).is_err());
}
