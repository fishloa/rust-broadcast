use super::*;

#[cfg(test)]
mod compact_size_and_dependency_tests {
    use super::*;
    use broadcast_core::Serialize;

    fn stz2_box(field_size: u8, sample_count: u32, payload: &[u8]) -> Vec<u8> {
        let len = STZ2_PREFIX_LEN + payload.len();
        let mut out = Vec::with_capacity(len);
        out.extend_from_slice(&(len as u32).to_be_bytes());
        out.extend_from_slice(b"stz2");
        out.extend_from_slice(&[0u8; FULLBOX_EXTRA_SIZE]);
        out.extend_from_slice(&[0u8; STZ2_RESERVED_LEN]);
        out.push(field_size);
        out.extend_from_slice(&sample_count.to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn assert_stz2_round_trip(field_size: u8, entries: &[u32], payload: &[u8]) {
        let bytes = stz2_box(field_size, entries.len() as u32, payload);
        let parsed = CompactSampleSizeBox::parse(&bytes).expect("a well-formed stz2");
        assert_eq!(parsed.field_size, field_size);
        assert_eq!(parsed.sample_count, entries.len() as u32);
        assert_eq!(parsed.entries, entries);
        let mut out = alloc::vec![0u8; parsed.serialized_len()];
        let written = parsed.serialize_into(&mut out).expect("serialize");
        assert_eq!(written, out.len());
        assert_eq!(out, bytes);
    }

    #[test]
    fn stz2_round_trips_at_each_field_size() {
        // Two 4-bit entries share one byte, the first in the high nibble; an
        // odd count pads the last byte with zeros (§8.7.3.3.2).
        assert_stz2_round_trip(4, &[1, 15, 7], &[0x1F, 0x70]);
        assert_stz2_round_trip(8, &[200, 3], &[200, 3]);
        assert_stz2_round_trip(16, &[1000, 65535], &[0x03, 0xE8, 0xFF, 0xFF]);
    }

    #[test]
    fn stz2_rejects_an_unsupported_field_size() {
        let bytes = stz2_box(5, 1, &[0]);
        assert!(matches!(
            CompactSampleSizeBox::parse(&bytes),
            Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
                field: "stz2.field_size",
                ..
            }))
        ));
    }

    #[test]
    fn stz2_rejects_a_truncated_size_table() {
        let bytes = stz2_box(16, 2, &[0, 1]);
        assert!(matches!(
            CompactSampleSizeBox::parse(&bytes),
            Err(Error::BufferTooShort(_))
        ));
    }

    fn sdtp_box(entries: &[u8]) -> Vec<u8> {
        let len = FULLBOX_BODY_OFFSET + entries.len();
        let mut out = Vec::with_capacity(len);
        out.extend_from_slice(&(len as u32).to_be_bytes());
        out.extend_from_slice(b"sdtp");
        out.extend_from_slice(&[0u8; FULLBOX_EXTRA_SIZE]);
        out.extend_from_slice(entries);
        out
    }

    fn find_sdtp_box(file: &[u8]) -> Option<&[u8]> {
        let needle = b"sdtp";
        let mut i = core::mem::size_of::<u32>();
        while i + needle.len() <= file.len() {
            if &file[i..i + needle.len()] == needle {
                let size = u32::from_be_bytes([file[i - 4], file[i - 3], file[i - 2], file[i - 1]])
                    as usize;
                if size >= FULLBOX_BODY_OFFSET && i - 4 + size <= file.len() {
                    return Some(&file[i - 4..i - 4 + size]);
                }
            }
            i += 1;
        }
        None
    }

    /// The first `size|type` box with `fourcc`, and its length, inside `bytes`.
    fn locate(bytes: &[u8], fourcc: &[u8; BOX_TYPE_SIZE]) -> Option<(usize, usize)> {
        let mut at = 0usize;
        while at + BOX_HEADER_MIN_SIZE <= bytes.len() {
            if &bytes[at + BOX_TYPE_OFFSET..at + BOX_HEADER_MIN_SIZE] == fourcc {
                let size =
                    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
                        as usize;
                if size >= BOX_HEADER_MIN_SIZE && at + size <= bytes.len() {
                    return Some((at, size));
                }
            }
            at += 1;
        }
        None
    }

    /// A `moov` whose one non-structural box is unrepresentable still re-emits
    /// byte-exact: the box is carried opaque in its own position, one note
    /// says which one, and the strict parse (what `origin/main` does) refuses
    /// it.
    #[test]
    fn a_degraded_movie_box_tree_re_emits_byte_exact() {
        // (fixture, box to break, byte offset in its body, written value)
        let cases: [(&str, [u8; BOX_TYPE_SIZE], usize, u8); 3] = [
            ("mp4/boxes/track-group-ster.mp4", *b"trgr", 4, 0x0C),
            ("mp4/progressive/av-prog.mp4", *b"elst", 4, 0xFF),
            ("mp4/boxes/loudness.m4a", *b"ludt", 0, 0x7F),
        ];
        for (fixture, fourcc, body_at, value) in cases {
            let file = test_fixtures::read(fixture);
            let Some((moov_at, moov_len)) = locate(&file, b"moov") else {
                panic!("{fixture}: no moov");
            };
            let mut moov = file[moov_at..moov_at + moov_len].to_vec();
            let (target_at, target_len) =
                locate(&moov, &fourcc).unwrap_or_else(|| panic!("{fixture}: no target"));
            if fourcc == *b"trgr" {
                // Cut the group's declared size below its own fixed fields.
                moov[target_at + BOX_HEADER_MIN_SIZE..target_at + BOX_HEADER_MIN_SIZE + 4]
                    .copy_from_slice(&12u32.to_be_bytes());
            } else if fourcc == *b"elst" {
                moov[target_at + BOX_HEADER_MIN_SIZE + body_at
                    ..target_at + BOX_HEADER_MIN_SIZE + body_at + 2]
                    .copy_from_slice(&[0xFF, 0xFF]);
            } else {
                moov[target_at + BOX_HEADER_MIN_SIZE + body_at] = value;
            }
            assert!(target_len >= BOX_HEADER_MIN_SIZE);
            let mut notes = alloc::vec::Vec::new();
            let movie = {
                let mut sink = crate::box_support::Notes::new(&moov, 0, true, &mut notes);
                MovieBox::parse_notes(&moov, Some(&mut sink), &crate::limits::TEST_LIMITS)
            }
            .unwrap_or_else(|e| panic!("{fixture}: degraded parse: {e}"));
            assert_eq!(
                movie.try_to_bytes().expect("re-emit"),
                moov,
                "{fixture}: the degraded tree re-emits byte-exact"
            );
            let unrepresentable = notes
                .iter()
                .filter(|note| matches!(note, crate::box_support::Note::Unrepresentable { .. }))
                .count();
            assert_eq!(unrepresentable, 1, "{fixture}: one note, got {notes:?}");
            if fourcc == *b"ludt" {
                // A track-level metadata atom is opaque to the box tree, so the
                // strict refusal is the metadata view the reader asks for.
                let track = &movie.tracks[0];
                assert!(
                    track.metadata(&crate::limits::TEST_LIMITS).is_err(),
                    "{fixture}: the strict metadata view still refuses it"
                );
            } else {
                assert!(
                    MovieBox::parse_with(&moov, &crate::limits::TEST_LIMITS).is_err(),
                    "{fixture}: the strict parse still refuses it"
                );
            }
        }
    }

    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e, "mp4" | "m4a" | "mov"))
            {
                out.push(path);
            }
        }
    }

    #[test]
    fn sdtp_round_trips_a_real_box() {
        let mut files = Vec::new();
        walk(&test_fixtures::root().join("mp4"), &mut files);
        if let Some(private) = test_fixtures::private("mp4") {
            walk(&private, &mut files);
        }
        let mut checked = 0usize;
        for path in files {
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let Some(box_bytes) = find_sdtp_box(&bytes) else {
                continue;
            };
            let parsed = SampleDependencyTypeBox::parse(box_bytes)
                .unwrap_or_else(|e| panic!("{}: sdtp parse: {e}", path.display()));
            let mut out = alloc::vec![0u8; parsed.serialized_len()];
            let written = parsed.serialize_into(&mut out).expect("serialize");
            assert_eq!(written, out.len());
            assert_eq!(
                out,
                box_bytes,
                "{}: sdtp must serialize byte-identically",
                path.display()
            );
            checked += 1;
        }
        if checked == 0 {
            eprintln!(
                "SKIPPED: no fixture under fixtures/mp4 or private/fixtures/mp4 has an sdtp box"
            );
        }
    }

    #[test]
    fn sdtp_exposes_the_four_two_bit_fields() {
        // is_leading=1, depends_on=2, is_depended_on=0, has_redundancy=3.
        let raw = (1u8 << SDTP_IS_LEADING_SHIFT)
            | (2u8 << SDTP_SAMPLE_DEPENDS_ON_SHIFT)
            | (0u8 << SDTP_SAMPLE_IS_DEPENDED_ON_SHIFT)
            | (3u8 << SDTP_SAMPLE_HAS_REDUNDANCY_SHIFT);
        let parsed = SampleDependencyTypeBox::parse(&sdtp_box(&[raw])).expect("parse");
        assert_eq!(parsed.is_leading(0), Some(1));
        assert_eq!(parsed.sample_depends_on(0), Some(2));
        assert_eq!(parsed.sample_is_depended_on(0), Some(0));
        assert_eq!(parsed.sample_has_redundancy(0), Some(3));
        assert_eq!(parsed.is_leading(1), None);
    }

    #[test]
    fn stz2_and_sdtp_round_trip_through_an_stbl() {
        let stz2 = stz2_box(8, 2, &[4, 5]);
        let sdtp = sdtp_box(&[0x24, 0x18]);
        let mut body = Vec::new();
        body.extend_from_slice(&stz2);
        body.extend_from_slice(&sdtp);
        let mut whole = Vec::with_capacity(BOX_HEADER_MIN_SIZE + body.len());
        whole.extend_from_slice(&((BOX_HEADER_MIN_SIZE + body.len()) as u32).to_be_bytes());
        whole.extend_from_slice(b"stbl");
        whole.extend_from_slice(&body);
        let parsed = SampleTableBox::parse(&whole).expect("stbl");
        assert!(matches!(parsed.children[0], StblChild::Stz2(_)));
        assert!(matches!(parsed.children[1], StblChild::Sdtp(_)));
        let mut out = alloc::vec![0u8; parsed.serialized_len()];
        parsed.serialize_into(&mut out).expect("serialize");
        assert_eq!(out, whole);
    }
}

