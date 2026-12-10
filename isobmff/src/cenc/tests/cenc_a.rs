use super::*;
use super::support::*;

    /// A `senc` whose entries carry different IV widths, as `seig` groups
    /// with different `Per_Sample_IV_Size` make it (issue #4300): each entry
    /// is read at its own width, no further than the widths given, and the
    /// box writes back byte for byte.
    #[test]
    fn senc_entries_of_different_iv_widths_round_trip() {
        let mut senc = alloc::vec![0, 0, 0, 0];
        senc.extend_from_slice(b"senc");
        senc.extend_from_slice(&[0, 0, 0, 0]);
        senc.extend_from_slice(&2u32.to_be_bytes());
        senc.extend_from_slice(&[1; 8]);
        senc.extend_from_slice(&[2; 16]);
        let len = u32::try_from(senc.len()).expect("len");
        senc[..4].copy_from_slice(&len.to_be_bytes());
        let body = &senc[BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE..];
        let layouts = [SencLayout::Single(8), SencLayout::Single(16)];
        let parsed = read_aux_entries(body, 0, &layouts).expect("sized").entries;
        assert_eq!(parsed[0].initialization_vector, [1; 8]);
        assert_eq!(parsed[1].initialization_vector, [2; 16]);
        let rebuilt = SampleEncryptionBox {
            version: 0,
            flags: 0,
            per_sample_iv_size: 8,
            entries: parsed
                .iter()
                .map(|aux| SampleEncryptionEntry {
                    initialization_vector: aux.initialization_vector.clone(),
                    subsamples: aux.subsamples.clone(),
                })
                .collect(),
        };
        assert_eq!(rebuilt.try_to_bytes().expect("write"), senc);
        let first = read_aux_entries(body, 0, &layouts[..1])
            .expect("one")
            .entries;
        assert_eq!(first.len(), 1, "no further than the widths given");
        let fixed = SampleEncryptionBox::parse_box(&senc, 8).expect("one width");
        assert_ne!(
            fixed.entries[1].initialization_vector, [2; 16],
            "one width misreads the second entry"
        );
    }

    fn round_trip_entry(bytes: &[u8]) -> SampleEncryptionGroupEntry {
        let entry = SampleEncryptionGroupEntry::parse(bytes).expect("parse");
        assert_eq!(entry.try_to_bytes().expect("write"), bytes);
        entry
    }

    /// The multi-key `seig` entry of `video_cenc_mkey_base.mp4`: bit 7 of the
    /// first byte, pattern, `isProtected`, a 16-bit key count, then per key an
    /// IV size and a KID (issue #4318).
    #[test]
    fn multi_key_seig_entry_with_per_sample_ivs_round_trips() {
        let mut bytes = alloc::vec![0x80, 0x00, 0x01, 0x00, 0x02];
        for kid in [KID_A, KID_B] {
            bytes.push(16);
            bytes.extend_from_slice(&kid);
        }
        let entry = round_trip_entry(&bytes);
        assert!(entry.is_multi_key() && entry.single_key().is_none());
        assert_eq!(entry.keys().len(), 2);
        assert_eq!(entry.keys()[1].kid(), &KID_B);
        assert_eq!(entry.keys()[0].per_sample_iv_size(), 16);
    }

    /// The constant-IV form of `video_cbcs_mkey_const_iv_subs.mp4`: each key
    /// with IV size 0 is followed by `constant_IV_size` and the IV.
    #[test]
    fn multi_key_seig_entry_with_constant_ivs_round_trips() {
        let mut bytes = alloc::vec![0x80, 0x19, 0x01, 0x00, 0x02];
        for (kid, iv) in [(KID_A, 0x11), (KID_B, 0x22)] {
            bytes.push(0);
            bytes.extend_from_slice(&kid);
            bytes.push(16);
            bytes.extend_from_slice(&[iv; 16]);
        }
        let entry = round_trip_entry(&bytes);
        assert_eq!((entry.crypt_byte_block(), entry.skip_byte_block()), (1, 9));
        assert_eq!(entry.keys()[1].constant_iv(), Some(&[0x22; 16][..]));
    }

    #[test]
    fn multi_key_seig_entry_builder_matches_the_wire_form() {
        let entry = SampleEncryptionGroupEntry::new_multi_key(
            0,
            0,
            1,
            alloc::vec![SeigKey::new(16, KID_A, None), SeigKey::new(8, KID_B, None)],
        );
        let reparsed = round_trip_entry(&entry.try_to_bytes().expect("write"));
        assert_eq!(reparsed, entry);
    }

    #[test]
    fn a_multi_key_count_beyond_the_entry_is_refused_not_allocated() {
        let mut bytes = alloc::vec![0x80, 0x00, 0x01, 0xFF, 0xFF];
        bytes.push(16);
        bytes.extend_from_slice(&KID_A);
        assert!(SampleEncryptionGroupEntry::parse(&bytes).is_err());
    }

    /// One keyed `senc` entry in the layout of `video_cenc_mkey_base.mp4`
    /// (IV count, key-indexed IVs, 32-bit subsample count, key-indexed
    /// subsamples), at a per-key IV width.
    #[test]
    fn multi_key_sample_entry_round_trips_with_a_width_per_key() {
        let info = MultiKeySampleInfo {
            ivs: alloc::vec![
                KeyIv {
                    key_index: 1,
                    initialization_vector: alloc::vec![1; 16],
                },
                KeyIv {
                    key_index: 2,
                    initialization_vector: alloc::vec![2; 8],
                },
            ],
            subsamples: alloc::vec![
                KeyedSubSample {
                    key_index: 1,
                    bytes_of_clear_data: 185,
                    bytes_of_protected_data: 16,
                },
                KeyedSubSample {
                    key_index: 0,
                    bytes_of_clear_data: 22,
                    bytes_of_protected_data: 0,
                },
            ],
            index_width: KeyIndexWidth::Wide,
            width_guessed: false,
        };
        let mut buf = alloc::vec![0u8; info.encoded_len()];
        assert_eq!(info.write_into(&mut buf, 0).expect("write"), buf.len());
        let (parsed, next) =
            MultiKeySampleInfo::parse_at(&buf, 0, &two_keys(), KeyIndexWidth::Wide).expect("parse");
        assert_eq!((parsed.clone(), next), (info.clone(), buf.len()));
        let mut again = alloc::vec![0u8; parsed.encoded_len()];
        parsed.write_into(&mut again, 0).expect("write");
        assert_eq!(again, buf);
    }

    #[test]
    fn an_entry_read_with_8_bit_key_indices_is_written_with_them() {
        let mut narrow = alloc::vec![0u8, 2, 1];
        narrow.extend_from_slice(&[1; 16]);
        narrow.push(2);
        narrow.extend_from_slice(&[2; 8]);
        narrow.extend_from_slice(&1u32.to_be_bytes());
        narrow.extend_from_slice(&[0, 1, 0, 22, 0, 0, 0, 16]);
        let (parsed, next) =
            MultiKeySampleInfo::parse_at(&narrow, 0, &two_keys(), KeyIndexWidth::Narrow)
                .expect("parse");
        assert_eq!(next, narrow.len());
        assert_eq!(parsed.index_width, KeyIndexWidth::Narrow);
        let mut again = alloc::vec![0u8; parsed.encoded_len()];
        assert_eq!(
            parsed.write_into(&mut again, 0).expect("write"),
            narrow.len()
        );
        assert_eq!(again[..], narrow[..]);
        let mut wide = parsed.clone();
        wide.index_width = KeyIndexWidth::Wide;
        assert_eq!(wide.encoded_len(), narrow.len() + parsed.ivs.len());
    }

    #[test]
    fn multi_key_sample_entry_refuses_a_key_the_entry_lacks_and_an_oversized_count() {
        let mut named_three = alloc::vec![0, 1, 0, 3];
        named_three.extend_from_slice(&[0; 16]);
        assert!(
            MultiKeySampleInfo::parse_at(&named_three, 0, &two_keys(), KeyIndexWidth::Wide)
                .is_err()
        );
        let mut hostile = alloc::vec![0, 0];
        hostile.extend_from_slice(&u32::MAX.to_be_bytes());
        assert!(
            MultiKeySampleInfo::parse_at(&hostile, 0, &two_keys(), KeyIndexWidth::Wide).is_err()
        );
    }

    /// A `seig` entry with a constant IV and trailing bytes writes back byte
    /// for byte (issue #4300).
    #[test]
    fn seig_entry_round_trips_with_constant_iv_and_trailing_bytes() {
        let mut bytes = alloc::vec![0, 0x19, 1, 0];
        bytes.extend_from_slice(&[0x59; 16]);
        bytes.push(16);
        bytes.extend_from_slice(&[0x0A; 16]);
        bytes.extend_from_slice(&[0xEE, 0xFF]);
        let entry = SampleEncryptionGroupEntry::parse(&bytes).expect("seig");
        assert_eq!((entry.crypt_byte_block(), entry.skip_byte_block()), (1, 9));
        assert_eq!(
            entry.single_key().and_then(SeigKey::constant_iv),
            Some(&[0x0A; 16][..])
        );
        assert_eq!(entry.trailing(), [0xEE, 0xFF]);
        assert_eq!(entry.try_to_bytes().expect("write"), bytes);
        assert!(SampleEncryptionGroupEntry::parse(&bytes[..19]).is_err());
    }

    /// `saiz` versions 0, 1 and 2 (ISO/IEC 14496-12:2026 §8.7.8.2): 8-, 16-
    /// and 32-bit `default_sample_info_size` / `sample_info_size[]`.
    fn saiz_variable_box(version: u8, flags_bytes: &[u8], sizes: &[u32]) -> Vec<u8> {
        let width = match version {
            0 => 1,
            1 => 2,
            _ => 4,
        };
        let mut body = alloc::vec![version, 0, 0, flags_bytes.len().min(1) as u8];
        body.extend_from_slice(flags_bytes);
        body.extend(core::iter::repeat_n(0u8, width));
        body.extend_from_slice(&(sizes.len() as u32).to_be_bytes());
        for v in sizes {
            body.extend_from_slice(&v.to_be_bytes()[4 - width..]);
        }
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(b"saiz");
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn saiz_versions_read_their_own_width_and_round_trip() {
        for (version, sizes) in [
            (0u8, alloc::vec![0x28u32, 0x10]),
            (1, alloc::vec![0x0128, 0x0200]),
            (2, alloc::vec![0x0001_0000, 0x0200_0001]),
        ] {
            let bytes = saiz_variable_box(version, &[], &sizes);
            let saiz = SampleAuxInfoSizesBox::parse_box(&bytes).unwrap();
            assert_eq!(saiz.version, version);
            assert_eq!(saiz.sample_count, 2, "v{version} sample_count");
            assert_eq!(saiz.default_sample_info_size, 0);
            assert_eq!(saiz.sample_info_sizes, sizes, "v{version} sizes");
            assert_eq!(saiz.try_to_bytes().unwrap(), bytes, "v{version} round trip");
        }
    }

    #[test]
    fn saiz_wide_default_size_and_aux_info_type_round_trip() {
        for (version, default) in [(1u8, 0x0123u32), (2, 0x0001_0203)] {
            let width = if version == 1 { 2 } else { 4 };
            let mut body = alloc::vec![version, 0, 0, 1];
            body.extend_from_slice(b"cenc");
            body.extend_from_slice(&7u32.to_be_bytes());
            body.extend_from_slice(&default.to_be_bytes()[4 - width..]);
            body.extend_from_slice(&9u32.to_be_bytes());
            let mut bytes = ((body.len() + 8) as u32).to_be_bytes().to_vec();
            bytes.extend_from_slice(b"saiz");
            bytes.extend_from_slice(&body);
            let saiz = SampleAuxInfoSizesBox::parse_box(&bytes).unwrap();
            assert_eq!(saiz.default_sample_info_size, default);
            assert_eq!(saiz.sample_count, 9);
            assert_eq!(saiz.aux_info_type_parameter, Some(7));
            assert!(saiz.sample_info_sizes.is_empty());
            assert_eq!(saiz.try_to_bytes().unwrap(), bytes, "v{version} round trip");
        }
    }

    #[test]
    fn saiz_size_wider_than_its_version_errors_and_unknown_version_is_rejected() {
        let mut saiz =
            SampleAuxInfoSizesBox::parse_box(&saiz_variable_box(1, &[], &[1, 2])).unwrap();
        saiz.sample_info_sizes[1] = 0x1_0000;
        assert!(saiz.try_to_bytes().is_err(), "0x10000 does not fit 16 bits");
        let bad = saiz_variable_box(3, &[], &[1]);
        assert!(SampleAuxInfoSizesBox::parse_box(&bad).is_err());
    }

    #[test]
    fn tenc_body_round_trip() {
        let kid = [
            0xa7, 0xe6, 0x1c, 0x37, 0x3e, 0x21, 0x90, 0x33, 0xc2, 0x10, 0x91, 0xfa, 0x60, 0x7b,
            0xf3, 0xb8,
        ];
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
        let mut buf = vec![0u8; tenc.serialized_len()];
        tenc.serialize_into(&mut buf).unwrap();
        let parsed = TrackEncryptionBox::parse_box(&buf).unwrap();
        assert_eq!(parsed.version, 0);
        assert_eq!(parsed.default_is_protected, 1);
        assert_eq!(parsed.default_per_sample_iv_size, 8);
        assert_eq!(parsed.default_kid, kid);
        assert_eq!(parsed.default_constant_iv, None);
    }

    /// Audit finding #1: a 19-byte `tenc` body (one byte short of the true
    /// minimum — reserved(1) + reserved/crypt-skip(1) + is_protected(1) +
    /// iv_size(1) + default_KID(16) = 20, Common Encryption (de facto)) used to
    /// pass the length guard (which undercounted by one byte) and then panic
    /// slicing `bytes[4..20]` for the KID. Must be rejected with `Err`, not
    /// panic.
    #[test]
    fn tenc_19_byte_body_is_rejected_not_panicking() {
        let body = [0u8; 19];
        let err = TrackEncryptionBox::parse_body(&body, 0)
            .expect_err("a 19-byte tenc body is one byte short of the true minimum");
        assert!(
            matches!(
                err,
                Error::BufferTooShort(BufferTooShort {
                    need: 20,
                    have: 19,
                    ..
                })
            ),
            "expected BufferTooShort {{ need: 20, have: 19, .. }}, got {err:?}"
        );
    }

    /// The corrected minimum (20 bytes) still accepts a well-formed body —
    /// the fix must not have over-tightened the guard.
    #[test]
    fn tenc_20_byte_body_parses() {
        let body = [0u8; 20];
        let parsed = TrackEncryptionBox::parse_body(&body, 0).expect("20-byte tenc body parses");
        assert_eq!(parsed.default_kid, [0u8; 16]);
    }

    /// A `tenc` v1 with the cbcs constant IV (Common Encryption (de facto):
    /// `default_is_protected == 1`, `default_per_sample_iv_size == 0`, then a
    /// `default_constant_IV_size` byte and the IV).
    /// Every proper prefix of a valid box must be rejected with
    /// `BufferTooShort`, never an index panic: each guard sits in front of a
    /// direct `bytes[offset]` read, so only truncated input exercises it.
    fn assert_every_prefix_is_buffer_too_short(full: &[u8], parse: impl Fn(&[u8]) -> Result<()>) {
        for len in 0..full.len() {
            match parse(&full[..len]) {
                Err(Error::BufferTooShort(_)) => {}
                Err(other) => {
                    panic!("{len}-byte prefix: expected BufferTooShort, got {other:?}")
                }
                Ok(()) => panic!("{len}-byte prefix of a {}-byte box parsed", full.len()),
            }
        }
        parse(full).expect("the whole box parses");
    }

    #[test]
    fn tenc_truncations_are_buffer_too_short_with_the_exact_shortfall() {
        let tenc = tenc_v1_with_constant_iv();
        assert_eq!(tenc.serialized_len(), 12 + 20 + 1 + 16);
        let mut buf = alloc::vec![0u8; tenc.serialized_len()];
        assert_eq!(
            tenc.serialize_into(&mut buf).unwrap(),
            tenc.serialized_len()
        );
        assert_every_prefix_is_buffer_too_short(&buf, |b| {
            TrackEncryptionBox::parse_box(b).map(|_| ())
        });

        let b = buffer_too_short(TrackEncryptionBox::parse_box(&buf[..8]).unwrap_err());
        assert_eq!((b.need, b.have, b.what), (12, 8, "tenc header"));
        let b = buffer_too_short(TrackEncryptionBox::parse_box(&buf[..32]).unwrap_err());
        assert_eq!((b.need, b.have, b.what), (21, 20, "tenc constant_IV_size"));
        let b = buffer_too_short(TrackEncryptionBox::parse_box(&buf[..42]).unwrap_err());
        assert_eq!((b.need, b.have, b.what), (37, 30, "tenc constant_IV"));
    }

    /// A `senc` with two 8-byte IVs and one subsample map each
    /// (Common Encryption, de facto), with every field byte distinct.
    fn senc_two_subsample_entries() -> SampleEncryptionBox {
        SampleEncryptionBox {
            version: 0,
            flags: SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION,
            per_sample_iv_size: 8,
            entries: alloc::vec![
                SampleEncryptionEntry {
                    initialization_vector: alloc::vec![
                        0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08
                    ],
                    subsamples: alloc::vec![SubSampleEntry {
                        bytes_of_clear_data: 0x0102,
                        bytes_of_protected_data: 0x0304_0506,
                    }],
                },
                SampleEncryptionEntry {
                    initialization_vector: alloc::vec![
                        0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18
                    ],
                    subsamples: alloc::vec![SubSampleEntry {
                        bytes_of_clear_data: 0x2132,
                        bytes_of_protected_data: 0x3344_5566,
                    }],
                },
            ],
        }
    }

    #[test]
    fn senc_truncations_are_buffer_too_short_with_the_exact_shortfall() {
        let senc = senc_two_subsample_entries();
        let mut buf = alloc::vec![0u8; senc.serialized_len()];
        let n = senc.serialize_into(&mut buf).unwrap();
        let body = &buf[BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE..n];
        assert_eq!(body.len(), 4 + 2 * (8 + 2 + 6));
        assert_eq!(
            senc.serialized_len(),
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + body.len()
        );

        for len in 0..body.len() {
            match SampleEncryptionBox::parse_body(
                &body[..len],
                senc.version,
                senc.flags,
                senc.per_sample_iv_size,
            ) {
                Err(Error::BufferTooShort(_)) => {}
                Err(other) => {
                    panic!("{len}-byte senc body: expected BufferTooShort, got {other:?}")
                }
                Ok(_) => panic!("{len}-byte senc body of {} parsed", body.len()),
            }
        }
        let whole = SampleEncryptionBox::parse_body(
            body,
            senc.version,
            senc.flags,
            senc.per_sample_iv_size,
        )
        .unwrap();
        assert_eq!(whole.entries[0].subsamples[0].bytes_of_clear_data, 0x0102);
        assert_eq!(
            whole.entries[0].subsamples[0].bytes_of_protected_data,
            0x0304_0506
        );
        assert_eq!(
            whole.entries[1].subsamples[0].bytes_of_protected_data,
            0x3344_5566
        );

        let b = buffer_too_short(
            SampleEncryptionBox::parse_body(&body[..29], 0, senc.flags, 8).unwrap_err(),
        );
        assert_eq!((b.need, b.have, b.what), (30, 29, "senc subsample_count"));
        let b = buffer_too_short(
            SampleEncryptionBox::parse_body(&body[..35], 0, senc.flags, 8).unwrap_err(),
        );
        assert_eq!((b.need, b.have, b.what), (36, 35, "senc subsample"));
        let b = buffer_too_short(
            SampleEncryptionBox::parse_body(&body[..8], 0, senc.flags, 8).unwrap_err(),
        );
        assert_eq!(
            (b.need, b.have, b.what),
            (
                24,
                8,
                "senc entries (sample_count exceeds what the box can hold)"
            )
        );
    }

    #[test]
    fn pssh_truncations_are_buffer_too_short() {
        let pssh = ProtectionSystemSpecificHeaderBox {
            version: 1,
            system_id: [0x22; 16],
            kids: alloc::vec![[0x33; 16], [0x44; 16]],
            data: alloc::vec![0xA5; 300],
        };
        let bytes = pssh.try_to_bytes().unwrap();
        assert_every_prefix_is_buffer_too_short(&bytes, |b| {
            ProtectionSystemSpecificHeaderBox::parse_box(b).map(|_| ())
        });
        let b = buffer_too_short(
            ProtectionSystemSpecificHeaderBox::parse_box(&bytes[..11]).unwrap_err(),
        );
        assert_eq!((b.need, b.have, b.what), (12, 11, "pssh header"));

        // A v1 body that ends right after a zero KID_count: the KID table is
        // empty, so the next missing field is the DataSize.
        let mut empty_kid_table = alloc::vec![0x22; 16];
        empty_kid_table.extend_from_slice(&0u32.to_be_bytes());
        let b = buffer_too_short(
            ProtectionSystemSpecificHeaderBox::parse_body(&empty_kid_table, 1).unwrap_err(),
        );
        assert_eq!((b.need, b.have, b.what), (24, 20, "pssh DataSize"));

        // Cut right after the KID table of a two-KID box: the body is then
        // 16 SystemID + 4 KID_count + 32 KIDs = 52 bytes, and DataSize needs
        // four more.
        let b = buffer_too_short(
            ProtectionSystemSpecificHeaderBox::parse_box(&bytes[..64]).unwrap_err(),
        );
        assert_eq!((b.need, b.have, b.what), (56, 52, "pssh DataSize"));

        // DataSize 0x0001_0002 — a value whose second byte differs from its
        // first, so a read from the wrong byte of the field changes the answer.
        let mut wide_data_size = alloc::vec![0x22; 16];
        wide_data_size.extend_from_slice(&0u32.to_be_bytes());
        wide_data_size.extend_from_slice(&0x0001_0002u32.to_be_bytes());
        let b = buffer_too_short(
            ProtectionSystemSpecificHeaderBox::parse_body(&wide_data_size, 1).unwrap_err(),
        );
        assert_eq!((b.need, b.have, b.what), (65_562, 24, "pssh Data"));
    }

    /// A hostile v1 KID count: the KID table's footprint (count x 16) is what
    /// the box must hold, and the shortfall names it exactly (r05-C3).
    #[test]
    fn pssh_v1_hostile_kid_count_reports_the_exact_need() {
        let mut body = alloc::vec![0x22; 16];
        body.extend_from_slice(&0x7FFF_FFFFu32.to_be_bytes());
        let b =
            buffer_too_short(ProtectionSystemSpecificHeaderBox::parse_body(&body, 1).unwrap_err());
        assert_eq!((b.need, b.have, b.what), (34_359_738_372, 20, "pssh KIDs"));
    }

    #[test]
    fn saiz_truncations_are_buffer_too_short_with_the_exact_shortfall() {
        let mut body = alloc::vec![0u8];
        body.extend_from_slice(&4u32.to_be_bytes());
        body.extend_from_slice(&[8, 16, 24]);
        assert_eq!(body.len(), 8);

        let b = buffer_too_short(SampleAuxInfoSizesBox::parse_body(&body, 0, 0).unwrap_err());
        assert_eq!((b.need, b.have, b.what), (9, 8, "saiz sample_info_size"));

        let b = buffer_too_short(SampleAuxInfoSizesBox::parse_box(&[0u8; 8]).unwrap_err());
        assert_eq!((b.need, b.have, b.what), (12, 8, "saiz header"));
    }

    /// A hostile `saiz` `sample_count`: the per-sample table's footprint is
    /// what the box must hold, and its shortfall is reported exactly. The
    /// count's high bytes are non-zero here, so a read from the wrong byte of
    /// the field cannot produce the same answer.
    #[test]
    fn saiz_hostile_sample_count_reports_the_exact_need() {
        let mut body = alloc::vec![0u8];
        body.extend_from_slice(&0x7FFF_FFFFu32.to_be_bytes());
        let b = buffer_too_short(SampleAuxInfoSizesBox::parse_body(&body, 0, 0).unwrap_err());
        assert_eq!(
            (b.need, b.have, b.what),
            (2_147_483_652, 5, "saiz sample_info_size")
        );
    }

    /// `serialize_into` must return the number of bytes it wrote, constant IV
    /// included — every cbcs stream's `tenc` carries one.
    #[test]
    fn tenc_constant_iv_serialize_returns_the_written_length() {
        let tenc = tenc_v1_with_constant_iv();
        let mut buf = alloc::vec![0u8; tenc.serialized_len()];
        let n = tenc.serialize_into(&mut buf).unwrap();
        assert_eq!(n, 49);
        assert_eq!(n, tenc.serialized_len());
        assert_eq!(n, buf.len());
        assert_eq!(TrackEncryptionBox::parse_box(&buf[..n]).unwrap(), tenc);
    }

    /// A per-sample-size `saiz` table of four entries (§8.7.8.2), in each
    /// version's width. With zero or one entry the length guard's arithmetic
    /// is indistinguishable from a wrong bound.
    #[test]
    fn saiz_per_sample_table_of_four_entries_round_trips_in_every_width() {
        for (version, sizes) in [
            (0u8, alloc::vec![8u32, 16, 24, 16]),
            (1, alloc::vec![8, 16, 24, 16]),
            (2, alloc::vec![8, 16, 24, 16]),
        ] {
            let bytes = saiz_variable_box(version, &[], &sizes);
            let saiz = SampleAuxInfoSizesBox::parse_box(&bytes).unwrap();
            assert_eq!(saiz.version, version);
            assert_eq!(saiz.default_sample_info_size, 0, "v{version}");
            assert_eq!(saiz.sample_count, 4, "v{version}");
            assert_eq!(saiz.sample_info_sizes, sizes, "v{version}");
            assert_eq!(saiz.try_to_bytes().unwrap(), bytes, "v{version} bytes");
        }
    }
