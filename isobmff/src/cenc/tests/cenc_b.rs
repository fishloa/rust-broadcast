use super::*;
use super::support::*;

    #[test]
    fn pssh_v0_round_trip() {
        let system_id = [
            0x10, 0x77, 0xef, 0xec, 0xc0, 0xb2, 0x4d, 0x02, 0xac, 0xe3, 0x3c, 0x1e, 0x52, 0xe2,
            0xfb, 0x4b,
        ];
        let data = vec![0x08, 0x01, 0x12, 0x10];
        let pssh = ProtectionSystemSpecificHeaderBox {
            version: 0,
            system_id,
            kids: Vec::new(),
            data,
        };
        let mut buf = vec![0u8; pssh.serialized_len()];
        pssh.serialize_into(&mut buf).unwrap();
        let parsed = ProtectionSystemSpecificHeaderBox::parse_body(
            &buf[BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE..],
            0,
        )
        .unwrap();
        assert_eq!(parsed.system_id, system_id);
        assert_eq!(parsed.data, pssh.data);
        assert!(parsed.kids.is_empty());
    }

    /// A `pssh` v1 carrying three KIDs and a 300-byte Data blob — the
    /// Widevine/PlayReady form (Common Encryption (de facto), §8.1.2). Every length
    /// and KID offset on both sides is pinned, and DataSize is above 255 so a
    /// single mis-read byte cannot pass for it.
    #[test]
    fn pssh_v1_three_kids_and_long_data_round_trip() {
        let system_id = [
            0xED, 0xEF, 0x8B, 0xA9, 0x79, 0xD6, 0x4A, 0xCE, 0xA3, 0xC8, 0x27, 0xDC, 0xD5, 0x1D,
            0x21, 0xED,
        ];
        let kids: [[u8; 16]; 3] = [
            [
                0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C, 0x1D,
                0x1E, 0x1F,
            ],
            [
                0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x2B, 0x2C, 0x2D,
                0x2E, 0x2F,
            ],
            [
                0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x3B, 0x3C, 0x3D,
                0x3E, 0x3F,
            ],
        ];
        let pssh = ProtectionSystemSpecificHeaderBox {
            version: 1,
            system_id,
            kids: kids.to_vec(),
            data: (0..300u32).map(|i| (i % 251) as u8).collect(),
        };

        assert_eq!(pssh.serialized_len(), 8 + 4 + 16 + 4 + 3 * 16 + 4 + 300);
        let mut buf = vec![0u8; pssh.serialized_len()];
        let n = pssh.serialize_into(&mut buf).unwrap();
        assert_eq!(n, 384, "serialize_into must return every byte it wrote");
        assert_eq!(&buf[28..32], &3u32.to_be_bytes(), "KID_count");
        for (i, kid) in kids.iter().enumerate() {
            assert_eq!(&buf[32 + 16 * i..48 + 16 * i], kid, "KID {i}");
        }
        assert_eq!(&buf[80..84], &300u32.to_be_bytes(), "DataSize");
        assert_eq!(&buf[84..], pssh.data, "Data");

        let parsed = ProtectionSystemSpecificHeaderBox::parse_box(&buf).unwrap();
        assert_eq!(parsed.version, 1);
        assert_eq!(parsed.system_id, system_id);
        assert_eq!(parsed.kids, kids.to_vec());
        assert_eq!(parsed.data.len(), 300);
        assert_eq!(parsed, pssh);
        assert_eq!(parsed.try_to_bytes().unwrap(), buf);
    }

    #[test]
    fn mutating_tenc_kid_changes_bytes() {
        let kid = [0u8; 16];
        let tenc = TrackEncryptionBox {
            wire: Default::default(),
            version: 0,
            default_crypt_byte_block: 0,
            default_skip_byte_block: 0,
            default_is_protected: 1,
            default_per_sample_iv_size: 8,
            default_kid: kid,
            default_constant_iv: None,
        };
        let original = {
            let mut buf = vec![0u8; tenc.serialized_len()];
            tenc.serialize_into(&mut buf).unwrap();
            buf
        };
        let mut mutated = tenc.clone();
        mutated.default_kid[0] = 0xFF;
        let mutated_bytes = {
            let mut buf = vec![0u8; mutated.serialized_len()];
            mutated.serialize_into(&mut buf).unwrap();
            buf
        };
        assert_ne!(original, mutated_bytes);
    }

    /// **The alloc-DoS regression test (behaviour half).** A tiny `senc`
    /// declaring `sample_count == 0xFFFFFFFF` must be rejected from the box's
    /// own length. The old code sized `Vec::with_capacity(sample_count)` from
    /// this untrusted field first — ~4.3 billion entries, hundreds of GB — on a
    /// 20-byte input read straight off the network.
    ///
    /// This test pins the *error*; `tests/cenc_senc_alloc_bound.rs` pins the
    /// *allocation* (the part that actually matters, and the part this test
    /// cannot see: a hostile `with_capacity` still ends in `BufferTooShort`
    /// from the per-entry checks, just after asking the allocator for 206 GB).
    #[test]
    fn senc_hostile_sample_count_is_rejected() {
        // body = sample_count(4) + 16 bytes of would-be entry data = 20 bytes.
        let mut body = alloc::vec![0xFFu8; 4];
        body.extend_from_slice(&[0u8; 16]);
        assert_eq!(body.len(), 20);

        for (iv_size, flags) in [
            (8u8, 0u32),
            (8, SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION),
            (16, SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION),
            (0, SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION),
        ] {
            let err = SampleEncryptionBox::parse_body(&body, 0, flags, iv_size)
                .expect_err("a hostile sample_count must be rejected");
            assert!(
                matches!(err, Error::BufferTooShort(..)),
                "iv_size={iv_size} flags={flags:#x}: expected BufferTooShort, got {err:?}"
            );
        }

        // The degenerate shape that carries no per-sample bytes at all: the
        // count is unverifiable against any body length, so it is rejected
        // rather than trusted.
        let err = SampleEncryptionBox::parse_body(&body, 0, 0, 0)
            .expect_err("an unverifiable sample_count must be rejected");
        assert!(matches!(err, Error::InvalidInput(_)), "{err:?}");
    }

    /// The bound must not reject *well-formed* boxes: a body exactly sized for
    /// its declared entries still parses.
    #[test]
    fn senc_exact_length_body_parses() {
        const SAMPLES: usize = 3;
        let mut body = (SAMPLES as u32).to_be_bytes().to_vec();
        for i in 0..SAMPLES {
            body.extend_from_slice(&[i as u8; 8]); // 8-byte IV
        }
        let parsed = SampleEncryptionBox::parse_body(&body, 0, 0, 8).expect("well-formed senc");
        assert_eq!(parsed.entries.len(), SAMPLES);
        assert_eq!(parsed.entries[2].initialization_vector, alloc::vec![2u8; 8]);
    }

    /// A `saio` `entry_count` that would overflow `entry_count * 8` on a 32-bit
    /// `usize` must be rejected rather than wrap past the length check.
    #[test]
    fn saio_hostile_entry_count_is_rejected() {
        // version 1 → 8-byte offsets; entry_count = 0xFFFFFFFF.
        let body = alloc::vec![0xFFu8; 4];
        let err = SampleAuxInfoOffsetsBox::parse_body(&body, 1, 0)
            .expect_err("a hostile entry_count must be rejected");
        assert!(
            matches!(err, Error::BufferTooShort(..) | Error::InvalidInput(_)),
            "{err:?}"
        );
    }

    // r05-C2: a `frma` child claiming size 0x1000 inside a 40-byte `sinf` used
    // to slice `&body[0..0x1000]`; the unframeable bytes must be kept verbatim.
    #[test]
    fn keeps_hostile_frma_size_as_trailing() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&40u32.to_be_bytes());
        bytes.extend_from_slice(b"sinf");
        bytes.extend_from_slice(&0x1000u32.to_be_bytes());
        bytes.extend_from_slice(b"frma");
        while bytes.len() < 40 {
            bytes.push(0);
        }
        let parsed = ProtectionSchemeInfoBox::parse(&bytes).expect("sinf parses");
        assert_eq!(parsed.trailing(), &bytes[8..]);
        let mut out = alloc::vec![0u8; parsed.serialized_len()];
        assert_eq!(parsed.serialize_into(&mut out).unwrap(), bytes.len());
        assert_eq!(out, bytes);
    }

    // r05-C2: a header-only (8-byte) `schm` at the end of `sinf` has no
    // version/flags bytes; must be Err, not panic.
    #[test]
    fn rejects_header_only_schm() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&28u32.to_be_bytes());
        bytes.extend_from_slice(b"sinf");
        bytes.extend_from_slice(&12u32.to_be_bytes());
        bytes.extend_from_slice(b"frma");
        bytes.extend_from_slice(b"encv");
        bytes.extend_from_slice(&8u32.to_be_bytes());
        bytes.extend_from_slice(b"schm");
        let err = ProtectionSchemeInfoBox::parse(&bytes)
            .expect_err("a schm without FullBox header must be rejected");
        assert!(
            matches!(err, Error::BufferTooShort(..)),
            "expected BufferTooShort, got {err:?}"
        );
    }

    // r05-C3: a 20-byte v1 `pssh` body (SystemID + KID_count = 0) carries no
    // DataSize field; must be Err, not panic.
    #[test]
    fn rejects_pssh_v1_missing_data_size() {
        let mut body = vec![0u8; 16]; // SystemID
        body.extend_from_slice(&0u32.to_be_bytes()); // KID_count = 0
        let err = ProtectionSystemSpecificHeaderBox::parse_body(&body, 1)
            .expect_err("a v1 pssh without DataSize must be rejected");
        assert!(
            matches!(err, Error::BufferTooShort(..)),
            "expected BufferTooShort, got {err:?}"
        );
    }

    // r05-C3: KID_count = 0xFFFFFFFF must be Err from the length check before
    // any allocation (kid_count * 16 is checked arithmetic).
    #[test]
    fn rejects_pssh_v1_hostile_kid_count() {
        let mut body = vec![0u8; 16]; // SystemID
        body.extend_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
        body.extend_from_slice(b"xxxx");
        let err = ProtectionSystemSpecificHeaderBox::parse_body(&body, 1)
            .expect_err("a hostile KID_count must be rejected");
        assert!(
            matches!(err, Error::BufferTooShort(..) | Error::InvalidInput(_)),
            "expected BufferTooShort/InvalidInput, got {err:?}"
        );
    }

    /// Audit r05-W9: `senc` flag `0x000001` (override TrackEncryptionBox
    /// parameters, PIFF 1.1 / ISO/IEC 23001-7:2012 v0) puts a 20-byte
    /// `AlgorithmID(24) IV_size(8) KID(128)` triple before `sample_count`.
    /// Reading such a box as if the flag were clear takes those bytes as the
    /// count and the first entries. It must be rejected with a clear error.
    #[test]
    fn senc_override_flag_is_rejected() {
        // A v0 PIFF `senc`: flags 0x1, a 20-byte override triple, then
        // sample_count = 1 and one 8-byte IV.
        let mut body = alloc::vec![0u8; SENC_OVERRIDE_FIELDS_LEN];
        // AlgorithmID 0x000001 (AES-CTR), IV_size 8, then a 16-byte KID.
        body[2] = 0x01;
        body[3] = 0x08;
        for (i, b) in body[4..20].iter_mut().enumerate() {
            *b = i as u8;
        }
        body.extend_from_slice(&1u32.to_be_bytes());
        body.extend_from_slice(&[0xAAu8; 8]);

        let err = SampleEncryptionBox::parse_body(&body, 0, SENC_FLAG_OVERRIDE_TRACK_ENCRYPTION, 8)
            .expect_err("senc override flag must be rejected");
        assert!(
            matches!(err, Error::UnsupportedFeature(_)),
            "expected UnsupportedFeature, got {err:?}"
        );
    }

    /// Control: the *same* body with the override flag clear is a valid
    /// `senc` — the rejection is keyed on the flag, not the bytes.
    #[test]
    fn senc_without_override_flag_parses() {
        let mut body = 1u32.to_be_bytes().to_vec();
        body.extend_from_slice(&[0xAAu8; 8]);
        let senc = SampleEncryptionBox::parse_body(&body, 0, 0, 8).expect("parse");
        assert_eq!(senc.entries.len(), 1);
        assert_eq!(
            senc.entries[0].initialization_vector,
            alloc::vec![0xAAu8; 8]
        );
    }

    /// A truncated PIFF `senc` (flag set, fewer than 20 override bytes before
    /// the end) must still be a clean `Err`, never a panic — the flag is
    /// rejected before any length arithmetic, so this holds by construction.
    #[test]
    fn senc_override_flag_truncated_body_is_err() {
        for len in 0..SENC_OVERRIDE_FIELDS_LEN {
            let body = alloc::vec![0u8; len];
            let err =
                SampleEncryptionBox::parse_body(&body, 0, SENC_FLAG_OVERRIDE_TRACK_ENCRYPTION, 8)
                    .expect_err("truncated override senc must be rejected");
            assert!(matches!(err, Error::UnsupportedFeature(_)), "got {err:?}");
        }
    }

    /// A `senc` entry with more than 65 535 subsamples cannot fit the 16-bit
    /// `subsample_count` field (#1129): unfixed, `.len() as u16` wraps 65536
    /// down to 0 while all 65536 subsample pairs are still written.
    #[test]
    fn senc_oversized_subsample_count_errors() {
        let senc = SampleEncryptionBox {
            version: 0,
            flags: SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION,
            per_sample_iv_size: 8,
            entries: alloc::vec![SampleEncryptionEntry {
                initialization_vector: alloc::vec![0u8; 8],
                subsamples: (0..65536)
                    .map(|_| SubSampleEntry {
                        bytes_of_clear_data: 1,
                        bytes_of_protected_data: 1,
                    })
                    .collect(),
            }],
        };
        let err = senc.try_to_bytes().unwrap_err();
        assert!(
            matches!(
                err,
                Error::FieldOverflow(broadcast_core::error::FieldOverflow {
                    field: "subsample_count",
                    ..
                })
            ),
            "expected FieldOverflow for subsample_count, got {err:?}"
        );
    }

    /// The boundary: exactly 65 535 subsamples still round-trips.
    #[test]
    fn senc_max_subsample_count_round_trips() {
        let senc = SampleEncryptionBox {
            version: 0,
            flags: SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION,
            per_sample_iv_size: 8,
            entries: alloc::vec![SampleEncryptionEntry {
                initialization_vector: alloc::vec![0u8; 8],
                subsamples: (0..65535)
                    .map(|_| SubSampleEntry {
                        bytes_of_clear_data: 1,
                        bytes_of_protected_data: 1,
                    })
                    .collect(),
            }],
        };
        let bytes = senc.try_to_bytes().unwrap();
        let parsed = SampleEncryptionBox::parse_body(
            &bytes[BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE..],
            senc.version,
            senc.flags,
            senc.per_sample_iv_size,
        )
        .unwrap();
        assert_eq!(parsed.entries[0].subsamples.len(), 65535);
    }

    /// A `saio` version-0 offset past `u32::MAX` cannot fit the 32-bit
    /// wire field (#1129): unfixed, `(off as u32)` silently truncated it.
    #[test]
    fn saio_v0_oversized_offset_errors() {
        let saio = SampleAuxInfoOffsetsBox {
            version: 0,
            flags: 0,
            aux_info_type: None,
            aux_info_type_parameter: None,
            offsets: alloc::vec![u64::from(u32::MAX) + 1],
        };
        let err = saio.try_to_bytes().unwrap_err();
        assert!(
            matches!(
                err,
                Error::FieldOverflow(broadcast_core::error::FieldOverflow {
                    field: "offset",
                    ..
                })
            ),
            "expected FieldOverflow for offset, got {err:?}"
        );
    }

    /// The boundary: exactly `u32::MAX` still round-trips in version 0.
    #[test]
    fn saio_v0_max_offset_round_trips() {
        let saio = SampleAuxInfoOffsetsBox {
            version: 0,
            flags: 0,
            aux_info_type: None,
            aux_info_type_parameter: None,
            offsets: alloc::vec![u64::from(u32::MAX)],
        };
        let bytes = saio.try_to_bytes().unwrap();
        let parsed = SampleAuxInfoOffsetsBox::parse_box(&bytes).unwrap();
        assert_eq!(parsed.offsets, alloc::vec![u64::from(u32::MAX)]);
    }

    // -----------------------------------------------------------------------
    // Audit 23 findings 24-29 — saio/schm/schi/sinf boundaries and labels
    // -----------------------------------------------------------------------

    fn full_box(fourcc: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> alloc::vec::Vec<u8> {
        let mut out = ((body.len() + BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE) as u32)
            .to_be_bytes()
            .to_vec();
        out.extend_from_slice(fourcc);
        out.push(version);
        out.extend_from_slice(&flags.to_be_bytes()[1..]);
        out.extend_from_slice(body);
        out
    }

    fn container_box(fourcc: &[u8; 4], body: &[u8]) -> alloc::vec::Vec<u8> {
        let mut out = ((body.len() + BOX_HEADER_MIN_SIZE) as u32)
            .to_be_bytes()
            .to_vec();
        out.extend_from_slice(fourcc);
        out.extend_from_slice(body);
        out
    }

    fn saio_box_bytes(
        version: u8,
        flags: u32,
        aux: Option<(u32, u32)>,
        offsets: &[u64],
    ) -> alloc::vec::Vec<u8> {
        let mut body = alloc::vec::Vec::new();
        if let Some((ty, param)) = aux {
            body.extend_from_slice(&ty.to_be_bytes());
            body.extend_from_slice(&param.to_be_bytes());
        }
        body.extend_from_slice(&(offsets.len() as u32).to_be_bytes());
        for &off in offsets {
            if version == 0 {
                body.extend_from_slice(&(off as u32).to_be_bytes());
            } else {
                body.extend_from_slice(&off.to_be_bytes());
            }
        }
        full_box(b"saio", version, flags, &body)
    }

    fn assert_box_round_trips(parsed: &SampleAuxInfoOffsetsBox, bytes: &[u8]) {
        assert_eq!(parsed.serialized_len(), bytes.len());
        let mut out = alloc::vec![0u8; parsed.serialized_len()];
        let n = parsed.serialize_into(&mut out).unwrap();
        assert_eq!(n, bytes.len());
        assert_eq!(out, bytes);
    }

    /// `saio` version 0 with three 32-bit offsets. With zero or one offset the
    /// `i * 4` byte indices are indistinguishable from a wrong stride.
    #[test]
    fn saio_v0_three_offsets_round_trip() {
        let bytes = saio_box_bytes(0, 0, None, &[0x0102_0304, 0x0506_0708, 0x090A_0B0C]);
        let saio = SampleAuxInfoOffsetsBox::parse_box(&bytes).unwrap();
        assert_eq!(saio.version, 0);
        assert_eq!(saio.flags, 0);
        assert_eq!(saio.aux_info_type, None);
        assert_eq!(
            saio.offsets,
            alloc::vec![0x0102_0304u64, 0x0506_0708, 0x090A_0B0C]
        );
        assert_box_round_trips(&saio, &bytes);
    }

    /// `saio` version 1 with two 64-bit offsets, each byte distinct.
    #[test]
    fn saio_v1_two_offsets_round_trip() {
        let bytes = saio_box_bytes(1, 0, None, &[0x0102_0304_0506_0708, 0x1112_1314_1516_1718]);
        let saio = SampleAuxInfoOffsetsBox::parse_box(&bytes).unwrap();
        assert_eq!(saio.version, 1);
        assert_eq!(
            saio.offsets,
            alloc::vec![0x0102_0304_0506_0708u64, 0x1112_1314_1516_1718]
        );
        assert_box_round_trips(&saio, &bytes);
    }

    /// `saio` version 1 with the `aux_info_type`/`aux_info_type_parameter`
    /// pair before the table (flags bit 0).
    #[test]
    fn saio_v1_aux_info_type_and_parameter_round_trip() {
        let bytes = saio_box_bytes(
            1,
            1,
            Some((0x7365_6e63, 9)),
            &[0x0102_0304_0506_0708, 0x1112_1314_1516_1718],
        );
        let saio = SampleAuxInfoOffsetsBox::parse_box(&bytes).unwrap();
        assert_eq!(saio.flags, 1);
        assert_eq!(saio.aux_info_type, Some(0x7365_6e63));
        assert_eq!(saio.aux_info_type_parameter, Some(9));
        assert_eq!(
            saio.offsets,
            alloc::vec![0x0102_0304_0506_0708u64, 0x1112_1314_1516_1718]
        );
        assert_box_round_trips(&saio, &bytes);
    }

    /// A truncated `saio` header, body and a truncated `frma` must be Err, not
    /// index panics: each guard sits directly in front of a fixed-offset read.
    #[test]
    fn saio_and_frma_truncations_are_rejected() {
        let mut header = 18u32.to_be_bytes().to_vec();
        header.extend_from_slice(b"saio");
        header.extend_from_slice(&[0, 0]);
        assert_eq!(header.len(), 10);
        let err = SampleAuxInfoOffsetsBox::parse_box(&header)
            .expect_err("a 10-byte saio header must be rejected");
        assert!(matches!(err, Error::BufferTooShort(_)), "{err:?}");

        let err = SampleAuxInfoOffsetsBox::parse_body(&[0, 0, 0], 0, 0)
            .expect_err("a 3-byte saio body lacks entry_count");
        assert!(matches!(err, Error::BufferTooShort(_)), "{err:?}");

        let mut frma = 18u32.to_be_bytes().to_vec();
        frma.extend_from_slice(b"frma");
        frma.extend_from_slice(b"av");
        assert_eq!(frma.len(), 10);
        let err = OriginalFormatBox::parse(&frma).expect_err("a 10-byte frma lacks its four-CC");
        assert!(matches!(err, Error::BufferTooShort(_)), "{err:?}");
    }

    /// A `schm` with `flags` bit 0 set carries its `scheme_uri`; the serializer
    /// writes it at the right offset and reports the right length.
    #[test]
    fn schm_with_a_scheme_uri_round_trips() {
        let mut body = b"cenc".to_vec();
        body.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        body.extend_from_slice(b"urn:x\0");
        let schm = SchemeTypeBox::parse_body(&body, 0, 0x000001).unwrap();
        assert_eq!(&schm.scheme_type, b"cenc");
        assert_eq!(schm.scheme_version, 0x0001_0000);
        assert_eq!(schm.scheme_uri, Some(b"urn:x\0".to_vec()));

        let expected = full_box(b"schm", 0, 0x000001, &body);
        assert_eq!(schm.serialized_len(), expected.len());
        let mut out = alloc::vec![0u8; schm.serialized_len()];
        let n = schm.serialize_into(&mut out).unwrap();
        assert_eq!(n, expected.len());
        assert_eq!(out, expected);
    }

    fn schi_with_extra_boxes() -> alloc::vec::Vec<u8> {
        let tenc = tenc_v1_with_constant_iv();
        let mut tenc_bytes = alloc::vec![0u8; tenc.serialized_len()];
        tenc.serialize_into(&mut tenc_bytes).unwrap();
        let mut body = tenc_bytes;
        body.extend_from_slice(&container_box(b"free", &[]));
        body.extend_from_slice(&container_box(b"zzzz", &[0x7E; 292]));
        // 0x0001_0010 bytes: the size field's first two bytes are 0 and 1, so
        // a read of the wrong size byte changes the parse.
        body.extend_from_slice(&container_box(b"big!", &[0x55; 65_544]));
        container_box(b"schi", &body)
    }

    /// A `schi` carrying `tenc` plus three vendor boxes keeps them all, sizes
    /// the box and round-trips. The 300-byte `zzzz` pins the third size byte,
    /// and the 65 552-byte `big!` pins the second.
    #[test]
    fn schi_preserves_extra_boxes() {
        let bytes = schi_with_extra_boxes();
        let schi = SchemeInformationBox::parse(&bytes).unwrap();
        assert!(schi.tenc.is_some(), "tenc still parsed");
        assert_eq!(schi.extra_boxes.len(), 3);
        assert_eq!(&schi.extra_boxes[0].box_type, b"free");
        assert!(schi.extra_boxes[0].data.is_empty());
        assert_eq!(&schi.extra_boxes[1].box_type, b"zzzz");
        assert_eq!(schi.extra_boxes[1].data.len(), 292);
        assert_eq!(&schi.extra_boxes[2].box_type, b"big!");
        assert_eq!(schi.extra_boxes[2].data.len(), 65_544);

        assert_eq!(schi.serialized_len(), bytes.len());
        let mut out = alloc::vec![0u8; schi.serialized_len()];
        let n = schi.serialize_into(&mut out).unwrap();
        assert_eq!(n, bytes.len());
        assert_eq!(out, bytes);
    }

    fn sinf_with_extra_boxes() -> alloc::vec::Vec<u8> {
        let mut body = container_box(b"frma", b"avc1");
        let schm = SchemeTypeBox {
            version: 0,
            flags: 0,
            scheme_type: *b"cenc",
            scheme_version: 0x0001_0000,
            scheme_uri: None,
            trailing: alloc::vec::Vec::new(),
        };
        let mut schm_bytes = alloc::vec![0u8; schm.serialized_len()];
        schm.serialize_into(&mut schm_bytes).unwrap();
        body.extend_from_slice(&schm_bytes);
        body.extend_from_slice(&schi_with_extra_boxes());
        body.extend_from_slice(&container_box(b"free", &[]));
        body.extend_from_slice(&container_box(b"zzzz", &[0x7E; 292]));
        body.extend_from_slice(&container_box(b"big!", &[0x55; 65_544]));
        container_box(b"sinf", &body)
    }

    /// A `sinf` with `frma`/`schm`/`schi` plus three vendor boxes keeps them
    /// all and round-trips byte-exactly.
    #[test]
    fn sinf_preserves_extra_boxes() {
        let bytes = sinf_with_extra_boxes();
        let sinf = ProtectionSchemeInfoBox::parse(&bytes).unwrap();
        assert_eq!(
            &sinf.original_format.as_ref().expect("frma").data_format,
            b"avc1"
        );
        assert_eq!(
            sinf.scheme_type.as_ref().map(|s| s.scheme_type),
            Some(*b"cenc")
        );
        assert!(sinf.scheme_info.is_some(), "schi still parsed");
        assert_eq!(sinf.extra_boxes.len(), 3);
        assert_eq!(&sinf.extra_boxes[1].box_type, b"zzzz");
        assert_eq!(sinf.extra_boxes[1].data.len(), 292);
        assert_eq!(&sinf.extra_boxes[2].box_type, b"big!");
        assert_eq!(sinf.extra_boxes[2].data.len(), 65_544);

        assert_eq!(sinf.serialized_len(), bytes.len());
        let mut out = alloc::vec![0u8; sinf.serialized_len()];
        let n = sinf.serialize_into(&mut out).unwrap();
        assert_eq!(n, bytes.len());
        assert_eq!(out, bytes);
    }

    /// A `sinf` whose only child is the 12-byte `frma` is valid: `schm` and
    /// `schi` are optional.
    #[test]
    fn sinf_with_only_a_frma_child_parses() {
        let bytes = container_box(b"sinf", &container_box(b"frma", b"avc1"));
        let sinf = ProtectionSchemeInfoBox::parse(&bytes).unwrap();
        assert_eq!(
            &sinf.original_format.as_ref().expect("frma").data_format,
            b"avc1"
        );
        assert!(sinf.scheme_type.is_none());
        assert!(sinf.scheme_info.is_none());
        assert!(sinf.extra_boxes.is_empty());
        assert_eq!(sinf.serialized_len(), bytes.len());
        let mut out = alloc::vec![0u8; sinf.serialized_len()];
        let n = sinf.serialize_into(&mut out).unwrap();
        assert_eq!(n, bytes.len());
        assert_eq!(out, bytes);
    }

    /// A `frma` declaring 12 bytes inside a `sinf` body of 8 is kept as
    /// trailing bytes, with no invented payload.
    #[test]
    fn sinf_with_a_short_body_keeps_the_bytes() {
        let mut body = 12u32.to_be_bytes().to_vec();
        body.extend_from_slice(b"frma");
        let bytes = container_box(b"sinf", &body);
        assert_eq!(bytes.len(), 16);
        let parsed = ProtectionSchemeInfoBox::parse(&bytes).unwrap();
        assert!(parsed.original_format.is_none() && parsed.extra_boxes.is_empty());
        assert_eq!(parsed.trailing(), &bytes[8..]);
    }

    /// A `schm` declaring 20 bytes but ending after 10 is kept as trailing
    /// bytes, not sliced past the end.
    #[test]
    fn sinf_with_a_truncated_schm_is_kept() {
        let mut body = container_box(b"frma", b"avc1");
        body.extend_from_slice(&20u32.to_be_bytes());
        body.extend_from_slice(b"schm");
        body.extend_from_slice(&[0, 0]);
        let bytes = container_box(b"sinf", &body);
        let parsed = ProtectionSchemeInfoBox::parse(&bytes).expect("sinf parses");
        assert_eq!(parsed.trailing(), &bytes[8 + 12..]);
    }

    /// A `schm` of exactly 12 bytes carries its FullBox fields but no
    /// `scheme_type`/`scheme_version`; the shortfall comes from the `schm`
    /// body reader, not the `sinf` container guard.
    #[test]
    fn sinf_with_a_four_byte_schm_body_reports_the_schm_shortfall() {
        let mut body = container_box(b"frma", b"avc1");
        body.extend_from_slice(&container_box(b"schm", &[0, 0, 0, 0]));
        let bytes = container_box(b"sinf", &body);
        let b = buffer_too_short(ProtectionSchemeInfoBox::parse(&bytes).unwrap_err());
        assert_eq!((b.need, b.have, b.what), (8, 0, "schm body"));
    }
    /// Amd 1 clause 6 states the constant IV on `Per_Sample_IV_Size == 0`
    /// alone, without the `isProtected` condition of `tenc`: an unprotected
    /// single-key entry that ends in a constant IV reads it, and one that
    /// ends at the KID still reads as before.
    #[test]
    fn single_key_seig_reads_a_constant_iv_the_published_text_states_for_an_unprotected_entry() {
        let mut with_iv = alloc::vec![0, 0, 0, 0];
        with_iv.extend_from_slice(&[0x31; 16]);
        with_iv.push(8);
        with_iv.extend_from_slice(&[0x77; 8]);
        let entry = SampleEncryptionGroupEntry::parse(&with_iv).expect("seig");
        assert_eq!(
            entry.single_key().and_then(SeigKey::constant_iv),
            Some(&[0x77; 8][..])
        );
        assert!(entry.trailing().is_empty());
        assert_eq!(entry.try_to_bytes().expect("write"), with_iv);

        let bare = &with_iv[..20];
        let entry = SampleEncryptionGroupEntry::parse(bare).expect("seig");
        assert_eq!(entry.single_key().and_then(SeigKey::constant_iv), None);
        assert_eq!(entry.try_to_bytes().expect("write"), bare);
    }

    /// Hand-built from Amd 1 7.2.2 (version 1): the subsample count is always
    /// present, whatever the FullBox flags say.
    #[test]
    fn multi_key_senc_entry_always_carries_its_subsample_count() {
        let keys = [SeigKey::new(4, [1; 16], None)];
        let mut bytes = alloc::vec![0, 1, 0, 1, 9, 9, 9, 9];
        bytes.extend_from_slice(&1u32.to_be_bytes());
        bytes.extend_from_slice(&[0, 1, 0, 5, 0, 0, 0, 7]);
        let (info, next) =
            MultiKeySampleInfo::parse_at(&bytes, 0, &keys, KeyIndexWidth::Wide).expect("parse");
        assert_eq!(next, bytes.len());
        assert_eq!(info.ivs[0].initialization_vector, [9, 9, 9, 9]);
        assert_eq!(
            info.subsamples,
            [KeyedSubSample {
                key_index: 1,
                bytes_of_clear_data: 5,
                bytes_of_protected_data: 7,
            }]
        );
    }

    fn narrow_body(samples: u32) -> Vec<u8> {
        let mut body = samples.to_be_bytes().to_vec();
        for _ in 0..samples {
            body.extend_from_slice(&[0, 2]);
            body.extend_from_slice(&[1]);
            body.extend_from_slice(&[7; 16]);
            body.extend_from_slice(&[2]);
            body.extend_from_slice(&[8; 8]);
            body.extend_from_slice(&1u32.to_be_bytes());
            body.extend_from_slice(&[0, 1, 0, 5, 0, 0, 0, 16]);
        }
        body
    }

    fn wide_body(samples: u32) -> Vec<u8> {
        let mut body = samples.to_be_bytes().to_vec();
        for _ in 0..samples {
            body.extend_from_slice(&[0, 2]);
            body.extend_from_slice(&[0, 1]);
            body.extend_from_slice(&[7; 16]);
            body.extend_from_slice(&[0, 2]);
            body.extend_from_slice(&[8; 8]);
            body.extend_from_slice(&1u32.to_be_bytes());
            body.extend_from_slice(&[0, 1, 0, 5, 0, 0, 0, 16]);
        }
        body
    }

    fn two_key_layouts(count: usize) -> Vec<SencLayout<'static>> {
        let keys: &'static [SeigKey] = alloc::boxed::Box::leak(two_keys().into_boxed_slice());
        alloc::vec![SencLayout::Multi(keys, KeyIndexWidth::Wide); count]
    }

    /// Amd 1 7.2.2 prints the key index before each IV as 8 bits; MPEG's
    /// conformance files carry 16. The box's own size says which.
    #[test]
    fn the_key_index_width_is_the_one_that_adds_up_to_the_box_size() {
        for (body, want) in [
            (wide_body(3), KeyIndexWidth::Wide),
            (narrow_body(3), KeyIndexWidth::Narrow),
        ] {
            let layouts = two_key_layouts(3);
            let aux = read_aux_entries(&body, SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION, &layouts)
                .expect("read");
            assert!(aux.width_settled, "{want}");
            assert_eq!(aux.entries.len(), 3);
            let info = aux.entries[0].multi_key.as_ref().expect("keyed");
            assert_eq!(info.ivs[0].key_index, 1);
            assert_eq!(info.ivs[1].key_index, 2);
            assert_eq!(info.ivs[0].initialization_vector, [7; 16]);
            assert_eq!(info.ivs[1].initialization_vector, [8; 8]);
            let (width, settled) = detect_key_index_width(body.len(), |width| {
                let mut offset = SENC_SAMPLE_COUNT_LEN;
                for layout in two_key_layouts(3) {
                    let SencLayout::Multi(keys, _) = layout else {
                        unreachable!("two_key_layouts builds multi-key layouts only")
                    };
                    offset = MultiKeySampleInfo::parse_at(&body, offset, keys, width)?.1;
                }
                Ok(offset)
            })
            .expect("detect");
            assert_eq!((width, settled), (want, true));
        }
    }

    /// A box that fits neither width is read as 16-bit and reported.
    #[test]
    fn a_box_that_fits_neither_key_index_width_is_read_wide_and_reported() {
        let mut body = wide_body(2);
        body.push(0);
        let aux = read_aux_entries(
            &body,
            SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION,
            &two_key_layouts(2),
        )
        .expect("read");
        assert!(!aux.width_settled);
        assert_eq!(aux.entries.len(), 2);
        assert_eq!(
            aux.entries[1].multi_key.as_ref().expect("keyed").ivs[0].key_index,
            1
        );
    }

    /// A key-less box never consults the key index width.
    #[test]
    fn a_box_without_multi_key_entries_needs_no_width() {
        let mut body = 1u32.to_be_bytes().to_vec();
        body.extend_from_slice(&[9; 8]);
        let aux = read_aux_entries(&body, 0, &[SencLayout::Single(8)]).expect("read");
        assert!(aux.width_settled);
    }

    /// A version 1 `senc` is written with its version and the keyed entries.
    #[test]
    fn keyed_senc_writes_version_one() {
        let info = MultiKeySampleInfo {
            ivs: alloc::vec![KeyIv {
                key_index: 1,
                initialization_vector: alloc::vec![9; 4],
            }],
            subsamples: Vec::new(),
            index_width: KeyIndexWidth::Wide,
            width_guessed: false,
        };
        let senc =
            KeyedSampleEncryptionBox::new(SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION, alloc::vec![info]);
        let bytes = senc.try_to_bytes().expect("write");
        assert_eq!(&bytes[4..8], b"senc");
        assert_eq!(bytes[8], SENC_VERSION_MULTI_KEY);
        assert_eq!(&bytes[9..12], [0, 0, 2]);
        assert_eq!(&bytes[12..16], 1u32.to_be_bytes());
        assert_eq!(&bytes[16..], [0, 1, 0, 1, 9, 9, 9, 9, 0, 0, 0, 0]);
    }
