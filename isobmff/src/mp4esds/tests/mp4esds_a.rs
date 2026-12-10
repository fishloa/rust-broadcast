use super::*;
use super::support::*;

    #[test]
    fn for_stream_builds_the_audio_esds_every_demuxer_needs() {
        let asc = alloc::vec![0x12, 0x08];
        let esds = EsdsBox::for_stream(
            AUDIO_ES_ID,
            OTI_MPEG4_AUDIO,
            STREAM_TYPE_AUDIO,
            0,
            0,
            Some(asc.clone()),
        );
        let bytes = esds.try_to_bytes().expect("serialise");
        let parsed = EsdsBox::parse_box(&bytes).expect("parse back");
        assert_eq!(parsed, esds);
        assert_eq!(parsed.es_descriptor.es_id, AUDIO_ES_ID);
        assert_eq!(parsed.decoder_specific_info_data(), Some(&asc[..]));
        assert_eq!(
            parsed.es_descriptor.sl_config,
            Some(SLConfigDescriptor::predefined_two())
        );
        let bare = EsdsBox::for_stream(
            AUDIO_ES_ID,
            OTI_MPEG1_AUDIO,
            STREAM_TYPE_AUDIO,
            128_000,
            128_000,
            None,
        );
        assert_eq!(bare.decoder_specific_info_data(), None);
    }

    const IODS_BOX_GPAC: &[u8] = &[
        0x00, 0x00, 0x00, 0x15, b'i', b'o', b'd', b's', 0x00, 0x00, 0x00, 0x00, 0x10, 0x07, 0x00,
        0x4f, 0xff, 0xff, 0x28, 0x01, 0xff,
    ];

    #[test]
    fn gpac_initial_object_descriptor_round_trips_byte_exact() {
        let iods = ObjectDescriptorBox::parse(IODS_BOX_GPAC).expect("parse GPAC iods");
        assert_eq!(iods.version(), 0);
        let Descriptor::InitialObject(iod) = iods.descriptor() else {
            panic!("iods must carry an initial object descriptor");
        };
        assert_eq!(iod.tag(), DescriptorTag::Mp4InitialObjectDescriptor);
        assert_eq!(iod.object_descriptor_id(), 1, "{iod:?} {IODS_BOX_GPAC:?}");
        assert!(!iod.inline_profile_level());
        let profile = iod.profile_level().expect("profile indications");
        assert_eq!(profile.od(), 0xff);
        assert_eq!(profile.scene(), 0xff);
        assert_eq!(profile.audio(), 0x28);
        assert_eq!(profile.visual(), 0x01);
        assert_eq!(profile.graphics(), 0xff);
        assert!(iod.members().is_empty());

        let mut buf = alloc::vec![0u8; iods.serialized_len()];
        let n = iods.serialize_into(&mut buf).expect("serialize");
        assert_eq!(&buf[..n], IODS_BOX_GPAC);
    }

    fn es_id_inc_bytes(track: u32) -> alloc::vec::Vec<u8> {
        alloc::vec![0x0e, 0x80, 0x80, 0x80, 0x04]
            .into_iter()
            .chain(track.to_be_bytes())
            .collect()
    }

    #[test]
    fn object_descriptor_carries_track_references() {
        let member = ObjectDescriptorMember::EsIdInc(EsIdInc::new(2));
        let object = ObjectDescriptor::new(1).with_member(member);
        let descriptor = Descriptor::Object(object);
        let iods = ObjectDescriptorBox::new(descriptor);
        let mut buf = alloc::vec![0u8; iods.serialized_len()];
        let n = iods.serialize_into(&mut buf).expect("serialize");
        let bytes = &buf[..n];

        let parsed = ObjectDescriptorBox::parse(bytes).expect("parse");
        let Descriptor::Object(object) = parsed.descriptor() else {
            panic!("expected an object descriptor");
        };
        assert_eq!(object.object_descriptor_id(), 1);
        assert_eq!(object.members().len(), 1);
        let ObjectDescriptorMember::EsIdInc(inc) = &object.members()[0] else {
            panic!("expected an ES_ID_Inc member");
        };
        assert_eq!(inc.track_id(), 2);
        assert_eq!(bytes.last().copied(), Some(2), "{bytes:?}");

        let mut again = alloc::vec![0u8; parsed.serialized_len()];
        let m = parsed.serialize_into(&mut again).expect("serialize");
        assert_eq!(&again[..m], bytes);
    }

    #[test]
    fn descriptor_tags_label_the_table() {
        let expected = [
            (0x01, DescriptorTag::ObjectDescriptor, "ObjectDescrTag"),
            (
                0x02,
                DescriptorTag::InitialObjectDescriptor,
                "InitialObjectDescrTag",
            ),
            (0x03, DescriptorTag::ESDescriptor, "ES_DescrTag"),
            (0x04, DescriptorTag::DecoderConfig, "DecoderConfigDescrTag"),
            (
                0x05,
                DescriptorTag::DecoderSpecificInfo,
                "DecSpecificInfoTag",
            ),
            (0x06, DescriptorTag::SLConfig, "SLConfigDescrTag"),
            (0x0e, DescriptorTag::EsIdInc, "ES_ID_IncTag"),
            (
                0x10,
                DescriptorTag::Mp4InitialObjectDescriptor,
                "MP4_IOD_Tag",
            ),
            (0x11, DescriptorTag::Mp4ObjectDescriptor, "MP4_OD_Tag"),
            (0x69, DescriptorTag::M4MuxChannel, "M4MuxChannelDescrTag"),
        ];
        for (byte, tag, label) in expected {
            assert_eq!(DescriptorTag::from_byte(byte), tag);
            assert_eq!(tag.to_byte(), byte);
            assert_eq!(tag.name(), label);
        }
        assert_eq!(DescriptorTag::from_byte(0x15), DescriptorTag::Other(0x15));
        assert_eq!(DescriptorTag::Other(0x15).name(), "other");
    }

    #[test]
    fn an_unmodelled_descriptor_is_carried_verbatim() {
        let mut body = alloc::vec![0x12, 0x03, 1, 2, 3];
        body.extend_from_slice(&es_id_inc_bytes(7));
        let member_region = &body[..];
        let member = ObjectDescriptorMember::parse(member_region).expect("first member");
        assert_eq!(member.tag(), DescriptorTag::IplPointerRef);
        assert_eq!(member.serialized_len(), 5);
    }

    #[test]
    fn m4ae_entry_round_trips() {
        let entry = Mp4AudioEnhancementSampleEntry::new(48000);
        let mut buf = alloc::vec![0u8; entry.serialized_len()];
        let n = entry.serialize_into(&mut buf).expect("serialize");
        assert_eq!(&buf[4..8], b"m4ae");
        let parsed = Mp4AudioEnhancementSampleEntry::parse(&buf[..n]).expect("parse");
        assert_eq!(parsed, entry);
        assert_eq!(parsed.channelcount(), 1);
        assert!(parsed.esds().is_none());
    }

    #[test]
    fn mp4s_entry_round_trips() {
        let entry = Mp4sSampleEntry::new();
        let mut buf = alloc::vec![0u8; entry.serialized_len()];
        let n = entry.serialize_into(&mut buf).expect("serialize");
        assert_eq!(&buf[4..8], b"mp4s");
        let parsed = Mp4sSampleEntry::parse(&buf[..n]).expect("parse");
        assert_eq!(parsed, entry);
        assert_eq!(parsed.data_reference_index(), 1);
    }

    use broadcast_core::error::InvalidValue;
    use alloc::vec;

    /// #1129: `bufferSizeDB` is 24 bits; a wider value must error, not lose its
    /// top byte.
    #[test]
    fn buffer_size_db_over_24_bits_is_rejected() {
        let mut d = DecoderConfigDescriptor::new(0x40, 5, false, 0x0100_0000, 0, 0, None);
        let mut buf = vec![0u8; d.serialized_len()];
        assert!(matches!(
            d.serialize_into(&mut buf),
            Err(crate::error::Error::FieldOverflow(..))
        ));
        d.buffer_size_db = 0x00FF_FFFF;
        assert!(d.serialize_into(&mut buf).is_ok());
        assert_eq!(&buf[7..10], &[0xFF, 0xFF, 0xFF][..], "full 24 bits kept");
    }

    #[test]
    fn test_parse_varint_accepts_1_to_4_byte_forms() {
        // parse_varint must accept any 1–4 byte width (minimal or expanded).
        let cases: &[(&[u8], usize, usize)] = &[
            (&[0x00], 0, 1),
            (&[0x7F], 0x7F, 1),
            (&[0x81, 0x00], 0x80, 2),
            (&[0xFF, 0x7F], 0x3FFF, 2),
            (&[0x81, 0x80, 0x00], 0x4000, 3),
            // expanded 4-byte forms as written by ffmpeg/real muxers:
            (&[0x80, 0x80, 0x80, 0x25], 0x25, 4),
            (&[0x80, 0x80, 0x80, 0x01], 0x01, 4),
            (&[0xFF, 0xFF, 0xFF, 0x7F], 0x0FFF_FFFF, 4),
        ];
        for &(bytes, val, consumed) in cases {
            let mut c = Reader::new(bytes);
            let (decoded, n) = parse_varint(&mut c).unwrap();
            assert_eq!(decoded, val, "parse {bytes:02x?}");
            assert_eq!(c.position(), consumed, "cursor for {bytes:02x?}");
            assert_eq!(n, consumed, "consumed for {bytes:02x?}");
        }
    }

    #[test]
    fn test_write_varint_width_is_4_byte_expanded_and_round_trips() {
        // Width 4 always emits the 4-byte expanded form (matches ffmpeg).
        for &val in &[0usize, 1, 0x25, 0x17, 5, 0x4000, 0x0FFF_FFFF] {
            let mut buf = [0u8; 4];
            let mut c = 0usize;
            write_varint_width(&mut buf, &mut c, val, 4).unwrap();
            assert_eq!(c, 4, "width-4 varint is always 4 bytes for {val}");
            // high bit set on first three bytes, clear on last
            assert_eq!(buf[0] & 0x80, 0x80);
            assert_eq!(buf[3] & 0x80, 0x00);
            let mut rc = Reader::new(&buf);
            let (decoded, _) = parse_varint(&mut rc).unwrap();
            assert_eq!(decoded, val, "round-trip {val}");
        }
    }

    /// r04-W24: the minimal 1-byte form GPAC/Apple/Bento4 emit must be
    /// reproduced at the same width, not grown to 4.
    #[test]
    fn test_write_varint_width_preserves_minimal_width() {
        for &(val, width) in &[
            (0usize, 1usize),
            (0x25, 1),
            (0x80, 2),
            (0x3FFF, 2),
            (0x4000, 3),
        ] {
            let mut buf = [0u8; 4];
            let mut c = 0usize;
            write_varint_width(&mut buf, &mut c, val, width).unwrap();
            assert_eq!(c, width, "value {val} written in {width} byte(s)");
            let mut rc = Reader::new(&buf[..c]);
            let (decoded, used) = parse_varint(&mut rc).unwrap();
            assert_eq!(decoded, val);
            assert_eq!(used, width, "parsed width matches written width");
        }
        // A value too large for the recorded width is an error, never a wrap.
        let mut buf = [0u8; 4];
        let mut c = 0usize;
        let err = write_varint_width(&mut buf, &mut c, 0x80, 1).unwrap_err();
        assert!(
            matches!(
                err,
                Error::InvalidValue(InvalidValue {
                    field: "descriptor size varint width",
                    ..
                })
            ),
            "{err:?}"
        );
        let err = write_varint_width(&mut buf, &mut c, 0, 0).unwrap_err();
        assert!(matches!(err, Error::InvalidValue(..)), "{err:?}");
        let err = write_varint_width(&mut buf, &mut c, MAX_DESCRIPTOR_SIZE + 1, 4).unwrap_err();
        assert!(matches!(err, Error::FieldOverflow(_)), "{err:?}");
    }

    /// A real `esds` box, extracted by muxing the audio of
    /// `fixtures/ts/h264-aac.ts` (AAC-LC, 44.1 kHz, mono) to MP4 with ffmpeg.
    /// It carries the 4-byte-expanded (`80 80 80 xx`) descriptor size form and
    /// real max/avg bitrates — value-verifying the parser against 14496-1 §7.2.6
    /// on data this crate did not author.

    #[test]
    fn real_esds_box_round_trips_byte_exact() {
        let esds = EsdsBox::parse_box(REAL_ESDS_BOX_AAC).expect("parse real esds");
        assert_eq!(esds.es_descriptor.es_id, 1);
        let dc = esds
            .es_descriptor
            .decoder_config
            .as_ref()
            .expect("decoder config");
        assert_eq!(dc.object_type_indication.0, 0x40, "AAC OTI");
        assert_eq!(dc.stream_type.0, 5, "AudioStream");
        assert_eq!(dc.max_bitrate, 0x0001_807d);
        assert_eq!(dc.avg_bitrate, 0x0001_770d);
        assert_eq!(
            dc.decoder_specific_info.as_ref().expect("dsi").data,
            &[0x12, 0x08],
            "AudioSpecificConfig"
        );

        // Byte-exact round-trip on real ffmpeg-authored bytes.
        let mut buf = vec![0u8; esds.serialized_len()];
        let n = esds.serialize_into(&mut buf).expect("serialize");
        assert_eq!(&buf[..n], REAL_ESDS_BOX_AAC, "real esds must round-trip");
    }

    #[test]
    fn a_clear_decoder_config_reserved_bit_round_trips() {
        let mut wire = REAL_ESDS_BOX_AAC.to_vec();
        let stream_type_byte = wire
            .windows(2)
            .position(|pair| pair == [0x40, 0x15])
            .expect("objectTypeIndication then the AudioStream byte")
            + 1;
        wire[stream_type_byte] &= !0x01;
        let esds = EsdsBox::parse_box(&wire).expect("parse");
        let dc = esds.es_descriptor.decoder_config.as_ref().expect("dc");
        assert_eq!(dc.reserved.get(), 0);
        assert_eq!(esds.try_to_bytes().expect("serialise"), wire);
    }

    /// r04-W24: an `esds` authored with *minimal* 1-byte descriptor sizes
    /// (GPAC/Apple/Bento4 output) must re-serialize at the same width. Unfixed,
    /// `write_varint_fixed` always emitted the 4-byte expanded form, so the box
    /// grew on every round trip.
    #[test]
    fn minimal_width_esds_round_trips_byte_exact() {
        // Same content as REAL_ESDS_BOX_AAC but with 1-byte size varints.
        // DecoderConfigDescr body = 13 fixed + (tag 0x05 + size + 2) = 17;
        // ES_Descr body = 3 + 19 + 3 = 25; box = 8 + 4 + 27 = 39.
        #[rustfmt::skip]
        let minimal: &[u8] = &[
            0x00, 0x00, 0x00, 0x27, 0x65, 0x73, 0x64, 0x73, // box size 39 + 'esds'
            0x00, 0x00, 0x00, 0x00,                         // FullBox version/flags
            0x03, 0x19,                                     // ES_DescrTag, size 25
            0x00, 0x01,                                     // ES_ID = 1
            0x00,                                           // flags = 0
            0x04, 0x11,                                     // DecoderConfigDescrTag, size 17
            0x40,                                           // objectTypeIndication = MPEG-4 Audio
            0x15,                                           // streamType(5=Audio)<<2 | upStream | rsvd
            0x00, 0x00, 0x00,                               // bufferSizeDB
            0x00, 0x01, 0x80, 0x7d,                         // maxBitrate
            0x00, 0x01, 0x77, 0x0d,                         // avgBitrate
            0x05, 0x02,                                     // DecSpecificInfoTag, size 2
            0x12, 0x08,                                     // AudioSpecificConfig
            0x06, 0x01,                                     // SLConfigDescrTag, size 1
            0x02,                                           // predefined = 2 (MP4)
        ];
        let esds = EsdsBox::parse_box(minimal).expect("parse minimal-width esds");
        assert_eq!(esds.serialized_len(), minimal.len());
        let mut out = vec![0u8; esds.serialized_len()];
        let n = esds.serialize_into(&mut out).expect("serialize");
        assert_eq!(n, minimal.len());
        assert_eq!(
            &out[..n],
            minimal,
            "minimal-width esds must round-trip exactly"
        );
        // The recorded widths are 1, not the default 4.
        let dc = esds.es_descriptor.decoder_config.as_ref().unwrap();
        assert_eq!(esds.es_descriptor.size_width, 1);
        assert_eq!(dc.size_width, 1);
        assert_eq!(dc.decoder_specific_info.as_ref().unwrap().size_width, 1);
        assert_eq!(esds.es_descriptor.sl_config.as_ref().unwrap().size_width, 1);
    }

    /// r04-W24: an `ES_Descriptor` sub-descriptor the crate does not model
    /// (here the `ProfileLevelIndicationIndexDescriptor` 0x14) must be kept
    /// verbatim. Unfixed, it was dropped and the descriptor chain shrank.
    #[test]
    fn unknown_sub_descriptors_are_preserved() {
        const TAG_PROFILE_LEVEL_INDEX: u8 = 0x14;
        // DecoderConfigDescr body = 13 + (5+2) + (2+2) = 24;
        // ES_Descr body = 3 + 28 + 7 = 38; box = 8 + 4 + 43 = 55.
        #[rustfmt::skip]
        let bytes: &[u8] = &[
            0x00, 0x00, 0x00, 0x37, 0x65, 0x73, 0x64, 0x73, // box size 55 + 'esds'
            0x00, 0x00, 0x00, 0x00,                         // FullBox version/flags
            0x03, 0x80, 0x80, 0x80, 0x26,                   // ES_DescrTag, size 38
            0x00, 0x01,                                     // ES_ID = 1
            0x00,                                           // flags = 0
            0x04, 0x80, 0x80, 0x80, 0x18,                   // DecoderConfigDescrTag, size 24
            0x40,                                           // objectTypeIndication
            0x15,                                           // streamType
            0x00, 0x00, 0x00,                               // bufferSizeDB
            0x00, 0x01, 0x80, 0x7d,                         // maxBitrate
            0x00, 0x01, 0x77, 0x0d,                         // avgBitrate
            0x05, 0x80, 0x80, 0x80, 0x02,                   // DecSpecificInfoTag, size 2
            0x12, 0x08,                                     // AudioSpecificConfig
            0x14, 0x02,                                     // ProfileLevelIndicationIndexDescriptor
            0x01, 0x02,                                     //   (unmodelled) body
            0x06, 0x80, 0x80, 0x80, 0x01,                   // SLConfigDescrTag, size 1
            0x02,                                           // predefined = 2
        ];
        let esds = EsdsBox::parse_box(bytes).expect("parse esds with unknown descriptor");
        let dc = esds.es_descriptor.decoder_config.as_ref().unwrap();
        assert_eq!(dc.unknown_descriptors.len(), 1);
        assert_eq!(dc.unknown_descriptors[0].tag, TAG_PROFILE_LEVEL_INDEX);
        assert_eq!(dc.unknown_descriptors[0].data, vec![0x01, 0x02]);
        assert_eq!(esds.serialized_len(), bytes.len());
        let mut out = vec![0u8; esds.serialized_len()];
        esds.serialize_into(&mut out).unwrap();
        assert_eq!(out, bytes, "unknown descriptor must survive the round trip");
    }

    /// r04-W24: an unmodelled descriptor *interleaved* between the modelled
    /// ones keeps its position, not just its bytes. Here an unknown descriptor
    /// sits between the decoder config and the SL config, so serialization must
    /// emit it there rather than collecting it after both.
    #[test]
    fn unknown_sub_descriptors_keep_their_position() {
        const TAG_LANGUAGE: u8 = 0x0E;
        // dc body = 13 + DSI(1 tag + 4 size + 2 data) + unknown(1 tag + 2 size
        // + 2 data) = 24; dc = 29. ES_Descr body = 3 + 29 + language(1 + 2 + 2 =
        // 4) + sl(6) = 42; box = 8 + 4 (FullBox) + 1 (tag) + 4 (size) + 42 = 59.
        #[rustfmt::skip]
        let bytes: &[u8] = &[
            0x00, 0x00, 0x00, 0x3B, 0x65, 0x73, 0x64, 0x73, // box size 59 + 'esds'
            0x00, 0x00, 0x00, 0x00,                         // FullBox version/flags
            0x03, 0x80, 0x80, 0x80, 0x2A,                   // ES_DescrTag, size 42
            0x00, 0x01,                                     // ES_ID = 1
            0x00,                                           // flags = 0
            0x04, 0x80, 0x80, 0x80, 0x18,                   // DecoderConfigDescrTag, size 24
            0x40,                                           // objectTypeIndication
            0x15,                                           // streamType
            0x00, 0x00, 0x00,                               // bufferSizeDB
            0x00, 0x01, 0x80, 0x7d,                         // maxBitrate
            0x00, 0x01, 0x77, 0x0d,                         // avgBitrate
            0x05, 0x80, 0x80, 0x80, 0x02,                   // DecSpecificInfoTag, size 2
            0x12, 0x08,                                     // AudioSpecificConfig
            0x14, 0x02,                                     // unmodelled, inside dc
            0x01, 0x02,
            0x0E, 0x02,                                     // unmodelled LanguageDescriptor
            0x65, 0x6E,                                     //   between dc and sl
            0x06, 0x80, 0x80, 0x80, 0x01,                   // SLConfigDescrTag, size 1
            0x02,                                           // predefined = 2
        ];
        let esds = EsdsBox::parse_box(bytes).expect("parse interleaved esds");
        let es = &esds.es_descriptor;
        assert_eq!(es.unknown_descriptors.len(), 1);
        assert_eq!(es.unknown_descriptors[0].tag, TAG_LANGUAGE);
        assert_eq!(es.unknown_descriptors[0].position, 1, "after dc, before sl");
        assert_eq!(
            es.decoder_config.as_ref().unwrap().unknown_descriptors[0].position,
            1
        );
        assert_eq!(esds.serialized_len(), bytes.len());
        let mut out = vec![0u8; esds.serialized_len()];
        esds.serialize_into(&mut out).unwrap();
        assert_eq!(
            out, bytes,
            "an interleaved unknown descriptor must stay between dc and sl"
        );
    }

    /// r04-W24: a flag that disagrees with its field makes the declared body
    /// size count bytes that are never written. Unfixed, the serializer emitted
    /// a misframed descriptor and returned `Ok`.
    #[test]
    fn flag_and_field_disagreement_errors() {
        let base = ESDescriptor::new(
            1,
            0,
            Some(DecoderConfigDescriptor::new(0x40, 5, false, 0, 0, 0, None)),
            Some(SLConfigDescriptor::predefined_two()),
        );

        // streamDependenceFlag set, no depends_on_es_id.
        let mut sdf = base.clone();
        sdf.stream_dependence_flag = true;
        let err = EsdsBox::new(sdf).try_to_bytes().unwrap_err();
        assert!(
            matches!(
                err,
                Error::InvalidValue(InvalidValue {
                    field: "ES_Descriptor.streamDependenceFlag",
                    ..
                })
            ),
            "got {err:?}"
        );

        // url_flag set, no url.
        let mut url = base.clone();
        url.url_flag = true;
        let err = EsdsBox::new(url).try_to_bytes().unwrap_err();
        assert!(
            matches!(
                err,
                Error::InvalidValue(InvalidValue {
                    field: "ES_Descriptor.URL_Flag",
                    ..
                })
            ),
            "got {err:?}"
        );

        // ocr_stream_flag set, no ocr_es_id.
        let mut ocr = base.clone();
        ocr.ocr_stream_flag = true;
        let err = EsdsBox::new(ocr).try_to_bytes().unwrap_err();
        assert!(
            matches!(
                err,
                Error::InvalidValue(InvalidValue {
                    field: "ES_Descriptor.OCRstreamFlag",
                    ..
                })
            ),
            "got {err:?}"
        );

        // The reverse (field present, flag clear) is rejected too.
        let mut reverse = base.clone();
        reverse.depends_on_es_id = Some(7);
        let err = EsdsBox::new(reverse).try_to_bytes().unwrap_err();
        assert!(matches!(err, Error::InvalidValue(..)), "got {err:?}");

        // With the flag and field in agreement, serialization succeeds and the
        // declared body size matches what is written.
        let mut ok = base.clone();
        ok.url_flag = true;
        ok.url = Some(alloc::string::String::from("x"));
        let bytes = EsdsBox::new(ok).try_to_bytes().unwrap();
        assert_eq!(
            EsdsBox::parse_box(&bytes)
                .unwrap()
                .es_descriptor
                .url
                .as_deref(),
            Some("x")
        );
    }

    #[test]
    fn test_skip_unknown_descriptor() {
        // Build raw bytes: tag=0x07 (unknown) size=4 body=[1,2,3,4],
        // then tag=0x06 (SLConfig) size=1 body=[2].
        let bytes = [0x07, 0x04, 1, 2, 3, 4, TAG_SL_CONFIG, 0x01, 0x02];
        let mut cursor = 0usize;
        // First descriptor (unknown)
        let tag1 = bytes[cursor];
        cursor += 1;
        let mut reader = Reader::at(&bytes, cursor);
        let (size1, _) = parse_varint(&mut reader).unwrap();
        cursor = reader.position();
        assert_eq!(tag1, 0x07);
        assert_eq!(size1, 4);
        cursor += size1; // skip

        // Second descriptor (SLConfig)
        let tag2 = bytes[cursor];
        cursor += 1;
        assert_eq!(tag2, TAG_SL_CONFIG);
        let mut reader = Reader::at(&bytes, cursor);
        let (size2, _) = parse_varint(&mut reader).unwrap();
        cursor = reader.position();
        assert_eq!(size2, 1);
        let body2 = &bytes[cursor..cursor + size2];
        assert_eq!(body2, &[0x02]);
    }

