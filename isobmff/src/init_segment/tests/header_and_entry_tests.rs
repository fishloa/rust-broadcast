use super::*;

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::Serialize;
    use test_harness::values::timescale;

    /// Build a small mvhd v0 for unit testing.
    /// Issue #4302: a zero `mdhd`/`mvhd` timescale is syntax the box layer
    /// carries as read (`None`, raw 0) and writes back byte for byte, in both
    /// versions; its meaning is checked by the box's users.
    #[test]
    fn a_zero_header_timescale_is_carried_and_written_back() {
        for version in [0u8, 1] {
            let wide = version == 1;
            let mut mdhd = alloc::vec![0u8; if wide { MDHD_V1_LEN } else { MDHD_V0_LEN }];
            let len = u32::try_from(mdhd.len()).expect("len");
            mdhd[..4].copy_from_slice(&len.to_be_bytes());
            mdhd[4..8].copy_from_slice(b"mdhd");
            mdhd[8] = version;
            let parsed = MediaHeaderBox::parse(&mdhd).expect("a zero mdhd timescale parses");
            assert_eq!((parsed.timescale, parsed.raw_timescale()), (None, 0));
            assert_eq!(parsed.try_to_bytes().expect("write"), mdhd);

            let mut mvhd = sample_mvhd_v0();
            mvhd.version = version;
            mvhd.timescale = None;
            let bytes = mvhd.try_to_bytes().expect("write");
            let parsed = MovieHeaderBox::parse(&bytes).expect("a zero mvhd timescale parses");
            assert_eq!((parsed.timescale, parsed.raw_timescale()), (None, 0));
            assert_eq!(parsed.try_to_bytes().expect("rewrite"), bytes);
        }
    }

    fn sample_mvhd_v0() -> MovieHeaderBox {
        MovieHeaderBox {
            version: 0,
            flags: 0,
            creation_time: 0,
            modification_time: 0,
            timescale: Some(timescale(1000)),
            duration: 2000,
            rate: 0x00010000,
            volume: 0x0100,
            reserved: Default::default(),
            matrix: [0x00010000, 0, 0, 0, 0x00010000, 0, 0, 0, 0x40000000],
            pre_defined: Default::default(),
            next_track_id: TrackId::new(3),
        }
    }

    #[test]
    fn mvhd_v0_round_trip() {
        let m = sample_mvhd_v0();
        let bytes = m.try_to_bytes().unwrap();
        let parsed = MovieHeaderBox::parse(&bytes).unwrap();
        assert_eq!(parsed, m);
    }

    #[test]
    fn mvhd_v0_mutation_changes_bytes() {
        let m = sample_mvhd_v0();
        let orig = m.try_to_bytes().unwrap();
        let mut m2 = m.clone();
        m2.timescale = Some(broadcast_core::timescale!(30000));
        let mutated = m2.try_to_bytes().unwrap();
        assert_ne!(orig, mutated);
        // Verify the right field changed
        assert_ne!(orig[20..24], mutated[20..24]);
    }

    #[test]
    fn tkhd_v0_round_trip() {
        let t = TrackHeaderBox {
            version: 0,
            flags: 0x000003, // track_enabled | track_in_movie
            creation_time: 0,
            modification_time: 0,
            track_id: TrackId::new(1),
            reserved: Default::default(),
            duration: 2000,
            reserved_2: Default::default(),
            layer: 0,
            alternate_group: 0,
            volume: 0,
            reserved_3: Default::default(),
            matrix: [0x00010000, 0, 0, 0, 0x00010000, 0, 0, 0, 0x40000000],
            width: 0,
            height: 0,
        };
        let bytes = t.try_to_bytes().unwrap();
        let parsed = TrackHeaderBox::parse(&bytes).unwrap();
        assert_eq!(parsed, t);
    }

    /// A §8.2.2/§8.3.2 transformation matrix whose nine 16.16/2.30 entries all
    /// have their low bytes non-zero: the identity matrix's low 16 bits are
    /// always zero, so a read from the wrong byte index inside the 36-byte
    /// matrix (audit 23) still picked up a zero and parsed "correctly".
    #[test]
    fn mvhd_and_tkhd_matrix_keep_every_non_zero_byte() {
        let matrix: [i32; 9] = [
            0x0001_8000,
            0x0000_00FF,
            0x1234_5678,
            0x9ABC_DEF0u32 as i32,
            0x0001_0001,
            0x0102_0304,
            0x7FFF_FFFF,
            0x0000_0001,
            0x4000_00AB,
        ];

        let mvhd = MovieHeaderBox {
            matrix,
            ..sample_mvhd_v0()
        };
        let bytes = mvhd.try_to_bytes().unwrap();
        let parsed = MovieHeaderBox::parse(&bytes).unwrap();
        assert_eq!(parsed.matrix, matrix, "mvhd matrix entries");
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);

        let tkhd = TrackHeaderBox {
            version: 0,
            flags: 0,
            creation_time: 0,
            modification_time: 0,
            track_id: TrackId::new(1),
            reserved: Default::default(),
            duration: 0,
            reserved_2: Default::default(),
            layer: 0,
            alternate_group: 0,
            volume: 0,
            reserved_3: Default::default(),
            matrix,
            width: 0,
            height: 0,
        };
        let bytes = tkhd.try_to_bytes().unwrap();
        let parsed = TrackHeaderBox::parse(&bytes).unwrap();
        assert_eq!(parsed.matrix, matrix, "tkhd matrix entries");
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    /// The trailing-byte shortfall the child walker reports must name the
    /// bytes actually missing: a caller feeding buffer length back from `need`
    /// reads the wrong amount otherwise (ISO/IEC 14496-12:2026 §4.2 box
    /// framing).
    #[test]
    fn child_walker_reports_the_trailing_child_header_shortfall() {
        let after_one_child = b"\x00\x00\x00\x08free\xAA\xBB\xCC";
        let b = match BoxIter::new(after_one_child).find_map(|r| r.err()) {
            Some(Error::BufferTooShort(b)) => b,
            other => panic!("expected BufferTooShort, got {other:?}"),
        };
        assert_eq!(b.need, 16);
        assert_eq!(b.have, 11);
        assert_eq!(b.what, "container child header");

        let at_start = b"\xAA\xBB\xCC";
        let b = match BoxIter::new(at_start).find_map(|r| r.err()) {
            Some(Error::BufferTooShort(b)) => b,
            other => panic!("expected BufferTooShort, got {other:?}"),
        };
        assert_eq!(b.need, 8);
        assert_eq!(b.have, 3);
        assert_eq!(b.what, "container child header");
    }

    /// `ChildOrder::is_empty` is the public way to ask whether a container
    /// recorded a wire order (hand-built) or came off the wire (parsed).
    #[test]
    fn child_order_is_empty_only_before_a_child_is_recorded() {
        let mut order = ChildOrder::default();
        assert!(order.is_empty());
        order.append_opaque(*b"free");
        assert!(!order.is_empty());

        let hand_built = MovieBox::new(sample_mvhd_v0(), alloc::vec![], None, alloc::vec![]);
        assert!(hand_built.order.is_empty(), "hand-built moov has no order");
        let bytes = hand_built.try_to_bytes().unwrap();
        let parsed = MovieBox::parse_with(&bytes, &crate::limits::TEST_LIMITS).unwrap();
        assert!(
            !parsed.order.is_empty(),
            "a parsed moov must record the wire order it read"
        );
    }

    /// A `url ` data entry's `location` is an external reference
    /// (ISO/IEC 14496-12:2026 §8.7.2.2); dropping it rewrites the file as
    /// self-contained and loses the data reference.
    #[test]
    fn url_data_entry_keeps_its_external_location() {
        let url = DataEntryUrlBox {
            version: 0,
            flags: 0,
            location: b"http://example.com/a.mp4\0".to_vec(),
        };
        assert_eq!(url.serialized_len(), 12 + 25);
        let mut buf = alloc::vec![0u8; url.serialized_len()];
        let n = url.serialize_into(&mut buf).unwrap();
        assert_eq!(n, 37);
        assert_eq!(&buf[4..8], b"url ");
        assert_eq!(&buf[12..], b"http://example.com/a.mp4\0");
        assert_eq!(DataEntryUrlBox::parse(&buf).unwrap(), url);

        let dref = DataReferenceBox {
            version: 0,
            flags: 0,
            entries: alloc::vec![DataEntry::Url(url)],
            trailing: Vec::new(),
        };
        let bytes = dref.try_to_bytes().unwrap();
        let parsed = DataReferenceBox::parse(&bytes).unwrap();
        assert_eq!(parsed.entries.len(), 1);
        let DataEntry::Url(entry) = &parsed.entries[0] else {
            panic!("expected a `url ` entry, got {:?}", parsed.entries[0]);
        };
        assert_eq!(entry.location, b"http://example.com/a.mp4\0");
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    /// `co64` is the chunk-offset table used past 4 GiB (§8.7.5.2): every
    /// entry is 8 bytes wide and the box length must follow them.
    #[test]
    fn co64_entries_are_eight_bytes_wide() {
        let co64 = ChunkLargeOffsetBox {
            version: 0,
            flags: 0,
            entries: alloc::vec![0x1_0000_0000, 0x1122_3344_5566_7788],
        };
        assert_eq!(co64.serialized_len(), 8 + 4 + 4 + 16);
        let mut buf = alloc::vec![0u8; co64.serialized_len()];
        let n = co64.serialize_into(&mut buf).unwrap();
        assert_eq!(n, 32);
        let mut expected = alloc::vec![0, 0, 0, 32, b'c', b'o', b'6', b'4', 0, 0, 0, 0];
        expected.extend_from_slice(&2u32.to_be_bytes());
        expected.extend_from_slice(&0x1_0000_0000u64.to_be_bytes());
        expected.extend_from_slice(&0x1122_3344_5566_7788u64.to_be_bytes());
        assert_eq!(buf, expected);
        assert_eq!(ChunkLargeOffsetBox::parse(&buf).unwrap(), co64);
    }

    /// `AudioSampleEntryV1`'s `samplerate` field is the placeholder `1 << 16`
    /// (ISO/IEC 14496-12:2026 §12.2.3.2), with the real rate in `srat`.
    #[test]
    fn audio_sample_entry_v1_writes_the_samplerate_placeholder() {
        assert_eq!(AudioSampleEntryV1::SAMPLERATE_PLACEHOLDER, 0x0001_0000);
        let entry = FlacSampleEntry {
            reserved: [0; 6],
            entry_version: AudioSampleEntryV1::ENTRY_VERSION,
            reserved_1: [0; 6],
            data_reference_index: 1,
            channelcount: 2,
            samplesize: 24,
            compression_id_and_packet_size: [0; 4],
            samplerate: AudioSampleEntryV1::SAMPLERATE_PLACEHOLDER,
            quicktime: None,
            config_boxes: alloc::vec![],
            trailing: alloc::vec![],
        };
        assert_eq!(entry.entry_version, 1);
        let mut buf = alloc::vec![0u8; entry.serialized_len()];
        let _ = entry.serialize_into(&mut buf).unwrap();
        assert_eq!(&buf[16..18], &[0x00, 0x01], "entry_version");
        assert_eq!(&buf[32..36], &[0x00, 0x01, 0x00, 0x00], "samplerate");
    }

    /// `stsc` entries are 12 bytes (§8.7.4.2) and every field must come from its
    /// own offset; the four-CCs of a declared-but-absent entry are a shortfall,
    /// not a silently shorter table.
    #[test]
    fn stsc_entries_read_their_own_fields_and_a_short_table_errors() {
        let mut body = alloc::vec![0u8, 0, 0, 0];
        body.extend_from_slice(&3u32.to_be_bytes());
        for chunk in 1..=3u32 {
            body.extend_from_slice(&(0x1100_0000 + chunk).to_be_bytes());
            body.extend_from_slice(&(0x2200_0000 + chunk).to_be_bytes());
            body.extend_from_slice(&(0x3300_0000 + chunk).to_be_bytes());
        }
        let mut bytes = alloc::vec![0u8; 8];
        bytes[0..4].copy_from_slice(&((8 + body.len()) as u32).to_be_bytes());
        bytes[4..8].copy_from_slice(b"stsc");
        bytes.extend_from_slice(&body);
        let parsed = SampleToChunkBox::parse(&bytes).unwrap();
        assert_eq!(parsed.entries.len(), 3);
        for (i, entry) in parsed.entries.iter().enumerate() {
            let chunk = i as u32 + 1;
            assert_eq!(entry.first_chunk, 0x1100_0000 + chunk);
            assert_eq!(entry.samples_per_chunk, 0x2200_0000 + chunk);
            assert_eq!(entry.sample_description_index, 0x3300_0000 + chunk);
        }
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);

        let mut short = bytes.clone();
        short.truncate(16 + 24);
        short[0..4].copy_from_slice(&((16 + 24) as u32).to_be_bytes());
        match SampleToChunkBox::parse(&short) {
            Err(Error::BufferTooShort(b)) => {
                assert_eq!(
                    (b.need, b.have, b.what),
                    (60, 24, "SampleToChunkBox.entry_count")
                );
            }
            other => panic!("expected BufferTooShort, got {other:?}"),
        }
    }

    /// `stsz` with `sample_size == 0` carries a 4-byte per-sample table
    /// (§8.7.3.2); a table one entry short of `sample_count` is a malformed
    /// box, and the last entry that does fit must be read.
    #[test]
    fn stsz_per_sample_sizes_are_read_to_the_last_entry() {
        let mut body = alloc::vec![0u8, 0, 0, 0];
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(&3u32.to_be_bytes());
        for size in [0x1102_0304u32, 0x2132_4354, 0x3162_7384] {
            body.extend_from_slice(&size.to_be_bytes());
        }
        let mut bytes = alloc::vec![0u8; 8];
        bytes[0..4].copy_from_slice(&((8 + body.len()) as u32).to_be_bytes());
        bytes[4..8].copy_from_slice(b"stsz");
        bytes.extend_from_slice(&body);
        let parsed = SampleSizeBox::parse(&bytes).unwrap();
        assert_eq!(parsed.sample_size, 0);
        assert_eq!(parsed.sample_count, 3);
        assert_eq!(
            parsed.entries,
            alloc::vec![0x1102_0304, 0x2132_4354, 0x3162_7384]
        );
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);

        let mut short = bytes.clone();
        short.truncate(20 + 10);
        short[0..4].copy_from_slice(&(20 + 10u32).to_be_bytes());
        match SampleSizeBox::parse(&short) {
            Err(Error::BufferTooShort(b)) => {
                assert_eq!(
                    (b.need, b.have, b.what),
                    (22, 10, "SampleSizeBox sample_count")
                );
            }
            other => panic!("expected BufferTooShort, got {other:?}"),
        }
    }

    /// A `dref` whose last child is a truncated 8-byte box is an error, not a
    /// table that silently stops one entry early (§8.7.2.1).
    #[test]
    fn dref_last_child_shorter_than_its_own_body_errors() {
        let mut body = alloc::vec![0u8, 0, 0, 0, 0, 0, 0, 2];
        body.extend_from_slice(&12u32.to_be_bytes());
        body.extend_from_slice(b"url ");
        body.extend_from_slice(&[0, 0, 0, 1]);
        body.extend_from_slice(&8u32.to_be_bytes());
        body.extend_from_slice(b"urn ");
        let mut bytes = alloc::vec![0u8; 8];
        bytes[0..4].copy_from_slice(&((8 + body.len()) as u32).to_be_bytes());
        bytes[4..8].copy_from_slice(b"dref");
        bytes.extend_from_slice(&body);
        match DataReferenceBox::parse(&bytes) {
            Err(Error::BufferTooShort(b)) => {
                assert_eq!((b.need, b.have, b.what), (12, 8, "expected urn "));
            }
            other => panic!("expected BufferTooShort, got {other:?}"),
        }

        for short_len in 8..12usize {
            match DataEntryUrnBox::parse(&[0u8; 12][..short_len]) {
                Err(Error::BufferTooShort(b)) => {
                    assert_eq!(b.need, 12, "urn at {short_len} bytes");
                    assert_eq!(b.have, short_len);
                    assert_eq!(b.what, "expected urn ");
                }
                other => panic!("urn at {short_len} bytes: expected BufferTooShort, got {other:?}"),
            }
        }
    }

    #[test]
    fn stsc_round_trip() {
        let s = SampleToChunkBox {
            version: 0,
            flags: 0,
            entries: alloc::vec![StscEntry {
                first_chunk: 1,
                samples_per_chunk: 10,
                sample_description_index: 1
            },],
        };
        let bytes = s.try_to_bytes().unwrap();
        let parsed = SampleToChunkBox::parse(&bytes).unwrap();
        assert_eq!(parsed, s);
    }

    #[test]
    fn stsz_uniform_round_trip() {
        // Uniform sample_size (constant-size samples): the wire still
        // carries a real sample_count even though `entries` stays empty
        // (issue #1018) — a real MP4Box/ffmpeg-produced fixture asserting
        // this against an independent oracle lives in
        // `tests/it/cenc_saiz_stsz_v1_boxes.rs`.
        let s = SampleSizeBox {
            version: 0,
            flags: 0,
            sample_size: 512,
            sample_count: 88,
            entries: alloc::vec![],
            trailing: Vec::new(),
        };
        let bytes = s.try_to_bytes().unwrap();
        let parsed = SampleSizeBox::parse(&bytes).unwrap();
        assert_eq!(parsed, s);
        assert_eq!(
            parsed.sample_count, 88,
            "uniform stsz must keep its real sample_count"
        );
    }

    #[test]
    fn stco_round_trip() {
        let s = ChunkOffsetBox {
            version: 0,
            flags: 0,
            entries: alloc::vec![0, 1024, 2048, 4096],
        };
        let bytes = s.try_to_bytes().unwrap();
        let parsed = ChunkOffsetBox::parse(&bytes).unwrap();
        assert_eq!(parsed, s);
    }

    /// A `dref` of `urn `, `imdt` and `snim` entries (ISO/IEC 14496-12:2026
    /// §8.7.2.2): re-serializing must keep each entry's four-CC and body.
    fn dref_with_urn_imdt_snim() -> Vec<u8> {
        let mut body = alloc::vec![0, 0, 0, 0, 0, 0, 0, 3];
        body.extend_from_slice(&[0, 0, 0, 18, b'u', b'r', b'n', b' ', 0, 0, 0, 0]);
        body.extend_from_slice(b"nm\0lc\0");
        body.extend_from_slice(&[0, 0, 0, 16, b'i', b'm', b'd', b't', 0, 0, 0, 0, 0, 0, 0, 7]);
        body.extend_from_slice(&[0, 0, 0, 12, b's', b'n', b'i', b'm', 0, 0, 0, 0]);
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(b"dref");
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn dref_keeps_urn_imdt_snim_entry_types() {
        let bytes = dref_with_urn_imdt_snim();
        let parsed = DataReferenceBox::parse(&bytes).unwrap();
        assert_eq!(
            parsed.entries,
            alloc::vec![
                DataEntry::Urn(DataEntryUrnBox {
                    version: 0,
                    flags: 0,
                    name: b"nm".to_vec(),
                    location: b"lc\0".to_vec(),
                }),
                DataEntry::Imda(DataEntryImdaBox {
                    version: 0,
                    flags: 0,
                    imda_ref_identifier: 7,
                }),
                DataEntry::SeqNumImda(DataEntrySeqNumImdaBox {
                    version: 0,
                    flags: 0
                }),
            ]
        );
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn dref_unmodelled_entry_type_round_trips_and_urn_without_name_terminator_errors() {
        let mut body = alloc::vec![0, 0, 0, 0, 0, 0, 0, 1];
        body.extend_from_slice(&[0, 0, 0, 14, b'a', b'l', b'i', b's', 0, 0, 0, 1, 0xAB, 0xCD]);
        let mut bytes = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(b"dref");
        bytes.extend_from_slice(&body);
        let parsed = DataReferenceBox::parse(&bytes).unwrap();
        assert!(matches!(parsed.entries[0], DataEntry::Other(_)));
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);

        let urn = [0, 0, 0, 14, b'u', b'r', b'n', b' ', 0, 0, 0, 0, b'a', b'b'];
        assert!(DataEntryUrnBox::parse(&urn).is_err());
    }

    #[test]
    fn dref_url_round_trip() {
        let url = DataEntryUrlBox {
            version: 0,
            flags: 1,
            location: alloc::vec![],
        };
        let dref = DataReferenceBox {
            version: 0,
            flags: 0,
            entries: alloc::vec![DataEntry::Url(url)],
            trailing: Vec::new(),
        };
        let bytes = dref.try_to_bytes().unwrap();
        let parsed = DataReferenceBox::parse(&bytes).unwrap();
        assert_eq!(parsed, dref);
    }

    /// Audit finding #3: a `stbl` child that fails to parse must survive as
    /// [`StblChild::Opaque`] (its real bytes, so the real error is
    /// recoverable at the point of use — see
    /// `progressive_demux::find_stbl_child`), never as a defaulted-empty
    /// typed box that falsely claims the table has zero entries.
    ///
    /// One self-contained `stbl` body: a bare 8-byte `stsc` header (well
    /// below `SampleToChunkBox::parse`'s own 16-byte minimum, so it is
    /// guaranteed to fail to parse) followed by nothing else — no sibling
    /// boxes to keep aligned, so this pins the `parse_stbl_children` behaviour
    /// in isolation from any other box's layout.
    #[test]
    fn parse_stbl_children_keeps_malformed_box_as_opaque_not_defaulted_empty() {
        let mut body = alloc::vec![0u8; 8];
        body[0..4].copy_from_slice(&8u32.to_be_bytes());
        body[4..8].copy_from_slice(b"stsc");

        let children = parse_stbl_children_notes(&body, None).unwrap();
        assert_eq!(children.len(), 1);
        match &children[0] {
            StblChild::Opaque(raw) => assert_eq!(raw.as_slice(), body.as_slice()),
            StblChild::Stsc(b) => panic!(
                "a malformed stsc must survive as Opaque, not a defaulted-empty typed box \
                 (got StblChild::Stsc with {} entries)",
                b.entries.len()
            ),
            other => panic!("expected StblChild::Opaque or StblChild::Stsc, got {other:?}"),
        }
    }

    /// The same walk over a well-formed `stsc` (entry_count = 0, the smallest
    /// box that still meets the 16-byte minimum) must still produce the typed
    /// variant — the fix must not have over-tightened parsing of genuinely
    /// valid boxes.
    #[test]
    fn parse_stbl_children_well_formed_stsc_stays_typed() {
        let mut body = alloc::vec![0u8; 16];
        body[0..4].copy_from_slice(&16u32.to_be_bytes());
        body[4..8].copy_from_slice(b"stsc");
        // version/flags already zero; entry_count (bytes 12..16) already zero.

        let children = parse_stbl_children_notes(&body, None).unwrap();
        assert_eq!(children.len(), 1);
        match &children[0] {
            StblChild::Stsc(b) => assert!(b.entries.is_empty()),
            other => panic!("expected a well-formed empty StblChild::Stsc, got {other:?}"),
        }
    }

    // -----------------------------------------------------------------------
    // bounded_entry_count / Vec::with_capacity DoS (audit finding #4)
    // -----------------------------------------------------------------------

    /// The audit's own scenario: a 16-byte `co64` (`BOX_HDR` + `FULL_HDR` +
    /// the 4-byte count field — no room left for even one 8-byte entry)
    /// declaring `count = 0xFFFFFFFF`. The *naive* `Vec::with_capacity(count)`
    /// would ask the allocator for ~32 GB; the bound must refuse that
    /// request outright, not merely complete it.
    #[test]
    fn bounded_entry_count_refuses_the_audits_co64_scenario() {
        let hostile_count = 0xFFFF_FFFFusize;
        let remaining = 0usize; // nothing left in a 16-byte co64 body
        let entry_len = 8usize; // co64 entries are 8-byte u64 offsets

        let bounded = bounded_entry_count(remaining, entry_len, hostile_count);

        let naive_bytes = hostile_count as u64 * entry_len as u64;
        assert!(
            naive_bytes > 30_000_000_000,
            "sanity check on the scenario itself: the naive request really is ~32 GB \
             ({naive_bytes} bytes)"
        );
        assert_eq!(bounded, 0, "no bytes remain for even one entry");
        assert!(
            (bounded as u64) * (entry_len as u64) < 1024,
            "the fix must request a bounded, sane allocation instead of {naive_bytes} bytes"
        );
    }

    /// The bound must not be so aggressive that it under-serves a
    /// legitimately-sized body: exactly as many entries fit as the remaining
    /// bytes can hold, and a genuinely smaller count is passed through
    /// untouched.
    #[test]
    fn bounded_entry_count_never_preallocates_a_zero_width_count() {
        assert_eq!(
            bounded_entry_count(0, 0, 0xFFFF_FFFF),
            crate::box_support::ZERO_WIDTH_PREALLOC
        );
        assert_eq!(bounded_entry_count(0, 0, 7), 7);
    }

    #[test]
    fn bounded_entry_count_allows_exactly_what_fits() {
        assert_eq!(bounded_entry_count(40, 8, 0xFFFF_FFFF), 5);
        assert_eq!(
            bounded_entry_count(40, 8, 3),
            3,
            "a smaller, wire-verifiable count must pass through untouched"
        );
    }

    /// End-to-end: `ChunkLargeOffsetBox::parse` on the audit's exact `co64`
    /// scenario must reject the box rather than attempt to preallocate ~32 GB
    /// — `entry_count = 0xFFFFFFFF` cannot fit a 16-byte body (audit
    /// r05-W13: the old loop `break`ed and returned `Ok` with no entries).
    #[test]
    fn co64_hostile_count_is_rejected() {
        let mut body = alloc::vec![0u8; 16];
        body[0..4].copy_from_slice(&16u32.to_be_bytes());
        body[4..8].copy_from_slice(b"co64");
        body[12..16].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());

        let err = ChunkLargeOffsetBox::parse(&body)
            .expect_err("a count the body cannot hold is malformed");
        assert!(
            matches!(err, Error::BufferTooShort(..)),
            "expected BufferTooShort, got {err:?}"
        );
    }

    /// `stsz` with a nonzero uniform `sample_size` never populates `entries`
    /// at all (§8.7.3) — a hostile `count` in that branch must drive *no*
    /// allocation whatsoever, not merely a bounded one.
    #[test]
    fn stsz_uniform_sample_size_ignores_hostile_count() {
        let mut body = alloc::vec![0u8; 20];
        body[0..4].copy_from_slice(&20u32.to_be_bytes());
        body[4..8].copy_from_slice(b"stsz");
        body[12..16].copy_from_slice(&64u32.to_be_bytes()); // uniform sample_size
        body[16..20].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes()); // hostile count

        let parsed = SampleSizeBox::parse(&body).expect("a well-formed-enough header parses");
        assert_eq!(parsed.sample_size, 64);
        assert!(parsed.entries.is_empty());
    }

    /// r04-W45: every serializer must write its reserved/`pre_defined` bytes as
    /// zeros rather than skipping them, because `Serialize` accepts any
    /// `&mut [u8]` — a reused or dirty caller buffer would otherwise emit
    /// garbage that a conformance validator rejects. Serializing into a
    /// 0xFF-filled buffer must be byte-identical to `to_bytes()` (which
    /// zero-fills). Unfixed, the hdlr `pre_defined`/`reserved`, the smhd
    /// `reserved`, and the `mdhd` quality field all differed.
    #[test]
    fn reserved_bytes_written_as_zeros_into_a_dirty_buffer() {
        fn dirty_matches<T: Serialize>(value: &T, what: &str)
        where
            <T as Serialize>::Error: core::fmt::Debug,
        {
            let clean = value.try_to_bytes().unwrap();
            let mut dirty = alloc::vec![0xFFu8; clean.len()];
            let written = value
                .serialize_into(&mut dirty)
                .expect("serialize into a correctly-sized buffer");
            assert_eq!(written, clean.len(), "{what}: serializer length");
            assert_eq!(
                dirty, clean,
                "{what}: reserializing into a 0xFF-filled buffer must equal to_bytes()"
            );
        }

        dirty_matches(&sample_mvhd_v0(), "mvhd");
        // mvhd v1 (the 64-bit form, issue #1015's 120-byte layout) has its own
        // reserved(10) + pre_defined(24) regions.
        let mut mvhd_v1 = sample_mvhd_v0();
        mvhd_v1.version = 1;
        dirty_matches(&mvhd_v1, "mvhd v1");
        dirty_matches(
            &MediaHeaderBox {
                version: 0,
                flags: 0,
                creation_time: 1,
                modification_time: 2,
                timescale: Some(timescale(90_000)),
                duration: 180_000,
                language: 0x55C4,
                quality: Default::default(),
            },
            "mdhd",
        );
        dirty_matches(
            &HandlerBox {
                version: 0,
                flags: 0,
                pre_defined: 0,
                reserved: [0u8; 12],
                handler_type: *b"vide",
                name: alloc::vec![b'v', b'i', b'd', 0],
            },
            "hdlr",
        );
        dirty_matches(
            &SoundMediaHeaderBox {
                version: 0,
                flags: 0,
                balance: 0,
                reserved: Default::default(),
            },
            "smhd",
        );
        dirty_matches(
            &VideoMediaHeaderBox {
                version: 0,
                flags: 0,
                graphicsmode: 0,
                opcolor: [0, 0, 0],
            },
            "vmhd",
        );
        // tkhd v0 and v1 both carry reserved(4)+reserved[2](8)+reserved(2).
        for version in [0u8, 1] {
            dirty_matches(
                &TrackHeaderBox {
                    version,
                    flags: 0x000007,
                    creation_time: 1,
                    modification_time: 2,
                    track_id: TrackId::new(1),
                    reserved: Default::default(),
                    duration: 1000,
                    reserved_2: Default::default(),
                    layer: 0,
                    alternate_group: 0,
                    volume: 0x0100,
                    reserved_3: Default::default(),
                    matrix: [0x00010000, 0, 0, 0, 0x00010000, 0, 0, 0, 0x40000000],
                    width: 640 << 16,
                    height: 360 << 16,
                },
                "tkhd",
            );
        }
    }

    /// The shared audio-sample-entry writer (`mp4a`/`ac-3`/`ec-3`/`Opus`/`fLaC`)
    /// skips 6 + 8 + 4 reserved/`pre_defined` bytes; each must be written as
    /// zeros (r04-W45). Serializing into a 0xFF-filled buffer must equal
    /// serializing into a fresh zeroed one.
    #[test]
    fn audio_sample_entry_reserved_bytes_written_as_zeros_into_a_dirty_buffer() {
        const NEED: usize = 36;
        let config_boxes: [OpaqueBox; 0] = [];
        for fourcc in [b"mp4a", b"ac-3", b"ec-3", b"Opus", b"fLaC"] {
            let mut clean = alloc::vec![0u8; NEED];
            let clean_len = serialize_audio_sample_entry(
                &mut clean,
                AudioSampleEntryFields {
                    fourcc,
                    reserved: [0u8; 6],
                    entry_version: 0,
                    reserved_1: [0u8; 6],
                    data_reference_index: 1,
                    channelcount: 2,
                    samplesize: 16,
                    compression_id_and_packet_size: [0u8; 4],
                    samplerate: 48_000 << 16,
                    quicktime: &None,
                    config_boxes: &config_boxes,
                    trailing: &[],
                },
            )
            .expect("serialize audio sample entry");
            assert_eq!(clean_len, NEED);

            let mut dirty = alloc::vec![0xFFu8; NEED];
            let dirty_len = serialize_audio_sample_entry(
                &mut dirty,
                AudioSampleEntryFields {
                    fourcc,
                    reserved: [0u8; 6],
                    entry_version: 0,
                    reserved_1: [0u8; 6],
                    data_reference_index: 1,
                    channelcount: 2,
                    samplesize: 16,
                    compression_id_and_packet_size: [0u8; 4],
                    samplerate: 48_000 << 16,
                    quicktime: &None,
                    config_boxes: &config_boxes,
                    trailing: &[],
                },
            )
            .expect("serialize into a dirty buffer");
            assert_eq!(dirty_len, NEED);
            assert_eq!(
                dirty, clean,
                "{fourcc:?}: a 0xFF-filled buffer must yield the same bytes"
            );
            // The reserved ranges are literally zero in the output.
            assert_eq!(&clean[8..14], &[0u8; 6], "{fourcc:?}: 6 reserved bytes");
            assert_eq!(
                &clean[16..24],
                &[0u8; 8],
                "{fourcc:?}: AudioSampleEntry reserved[2]"
            );
            assert_eq!(&clean[28..32], &[0u8; 4], "{fourcc:?}: predefined+reserved");
        }
    }
}

