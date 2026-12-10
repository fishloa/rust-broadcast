use super::*;
use super::support::*;

    #[test]
    fn test_esds_mutation_changes_bytes() {
        // Build a minimal ES_Descriptor from known values
        let es = EsdsBox::new(ESDescriptor::new(
            2,
            0,
            Some(DecoderConfigDescriptor::new(
                0x40,
                5,
                false,
                0,
                24576000,
                24576005,
                Some(DecoderSpecificInfo::new(vec![0x12, 0x08, 0x56, 0xe5, 0x00])),
            )),
            Some(SLConfigDescriptor::predefined_two()),
        ));

        let original = es.try_to_bytes().unwrap();

        // Mutate objectTypeIndication
        let mut es2 = es.clone();
        let dc = es2.es_descriptor.decoder_config.as_mut().unwrap();
        dc.object_type_indication = ObjectTypeIndication(0x21); // AVC
        let mutated = es2.try_to_bytes().unwrap();
        assert_ne!(mutated, original, "mutating OTI must change bytes");
    }

    fn es_descriptor_with_url(url: alloc::string::String) -> ESDescriptor {
        ESDescriptor {
            url_flag: true,
            url: Some(url),
            ..ESDescriptor::new(
                2,
                0,
                Some(DecoderConfigDescriptor::new(
                    0x40,
                    5,
                    false,
                    0,
                    24576000,
                    24576005,
                    Some(DecoderSpecificInfo::new(vec![0x12, 0x08, 0x56, 0xe5, 0x00])),
                )),
                Some(SLConfigDescriptor::predefined_two()),
            )
        }
    }

    /// A `URLstring` of 256 bytes cannot fit the 8-bit `URLlength` field
    /// (#1129): unfixed, `(u.len() as u8)` wraps 256 to 0 while the full
    /// URL bytes are still written, misframing the descriptor.
    #[test]
    fn oversized_url_length_errors() {
        let es = es_descriptor_with_url("x".repeat(256));
        let err = es.try_to_bytes().unwrap_err();
        assert!(
            matches!(
                err,
                Error::FieldOverflow(broadcast_core::error::FieldOverflow {
                    field: "URLstring length",
                    ..
                })
            ),
            "expected FieldOverflow for URLstring length, got {err:?}"
        );
    }

    /// The boundary: exactly 255 bytes (u8::MAX) still round-trips.
    #[test]
    fn max_url_length_round_trips() {
        // Checks the written `URLlength` byte directly (the #1129 concern);
        // full parse/serialize symmetry for every length is covered by
        // `es_descriptor_url_lengths_round_trip` and
        // `es_descriptor_parse_is_symmetric_with_serialize` (#1148).
        let url = "x".repeat(255);
        let es = es_descriptor_with_url(url.clone());
        let bytes = es.try_to_bytes().unwrap();
        let url_bytes = url.as_bytes();
        let pos = bytes
            .windows(url_bytes.len())
            .position(|w| w == url_bytes)
            .expect("URL bytes present in output");
        assert_eq!(bytes[pos - 1], 255, "URLlength byte must be exactly 255");
    }

    /// Regression guard (NOT the #1148 bite): an `esds` carrying a `URLstring` at every legal `URLlength`
    /// (8 bits per ISO/IEC 14496-1 §7.2.6.5, so 0..=255) must survive
    /// parse -> serialize -> parse with equal values and byte-identical
    /// output — including across the 127/128 boundary where the descriptor's
    /// own expandable-size varint may widen. Goes through `EsdsBox`, whose
    /// body-parsing path was already correct before #1148; the test that
    /// fails on the old source is
    /// `es_descriptor_parse_is_symmetric_with_serialize` (public `Parse`).
    #[test]
    fn es_descriptor_url_lengths_round_trip() {
        for &len in &[0usize, 1, 100, 127, 128, 200, 255] {
            let url: alloc::string::String = "x".repeat(len);
            let es = es_descriptor_with_url(url.clone());
            let bytes = EsdsBox::new(es)
                .try_to_bytes()
                .unwrap_or_else(|e| panic!("serialize URL length {len} failed: {e:?}"));
            let parsed = EsdsBox::parse_box(&bytes)
                .unwrap_or_else(|e| panic!("parse URL length {len} failed: {e:?}"));
            assert_eq!(
                parsed.es_descriptor.url.as_deref(),
                Some(url.as_str()),
                "URL length {len} did not survive parse"
            );
            let mut out = vec![0u8; parsed.serialized_len()];
            let n = parsed.serialize_into(&mut out).unwrap();
            assert_eq!(&out[..n], &bytes[..], "URL length {len} not byte-identical");
            assert_eq!(parsed, EsdsBox::parse_box(&out[..n]).unwrap());
        }
    }

    /// #1148 THE BITE: `ESDescriptor::parse` must accept exactly the bytes
    /// `ESDescriptor::serialize_into` produces — the `ES_DescrTag` byte, the
    /// expandable-size varint, then the body — so `parse(serialize(x)) == x`
    /// (the crate's parse/serialize symmetry invariant, §7.2.6.5).
    ///
    /// This goes through the *public* `Parse` impl directly and fails on the
    /// pre-#1148 source, which misread the tag+varint prefix as ES_ID/flags/
    /// `URLlength`. The box-path tests are regression guards, not this.
    #[test]
    fn es_descriptor_parse_is_symmetric_with_serialize() {
        for &len in &[0usize, 1, 100, 101, 127, 128, 200, 255] {
            let url: alloc::string::String = "x".repeat(len);
            let es = es_descriptor_with_url(url);
            let bytes = es.try_to_bytes().unwrap();
            let parsed = ESDescriptor::parse(&bytes)
                .unwrap_or_else(|e| panic!("parse URL length {len} failed: {e:?}"));
            assert_eq!(parsed, es, "URL length {len} did not survive parse");
            let mut out = vec![0u8; parsed.serialized_len()];
            let n = parsed.serialize_into(&mut out).unwrap();
            assert_eq!(&out[..n], &bytes[..], "URL length {len} not byte-identical");
        }
    }

    /// The minimal expandable-size varint width that fits `size`
    /// (ISO/IEC 14496-1 §8.3.3: 1..=4 bytes, 7 bits each).
    fn minimal_varint_width(size: usize) -> usize {
        const W1_MAX: usize = 0x7F;
        const W2_MAX: usize = 0x3FFF;
        const W3_MAX: usize = 0x1F_FFFF;
        if size <= W1_MAX {
            1
        } else if size <= W2_MAX {
            2
        } else if size <= W3_MAX {
            3
        } else {
            4
        }
    }

    /// Build an `ES_Descriptor` for the flag matrix: all three optional ES
    /// fields as asked for, an unmodelled sub-descriptor chained directly
    /// after the `URLstring` (wire: URL, unknown tag, decoder config, SL
    /// config), and `pad` bytes of unmodelled payload to steer the total
    /// body size. Authored with `size_width` = `minimal`, so the body size
    /// itself decides the varint width.
    fn matrix_descriptor(
        stream_dependence_flag: bool,
        url_flag: bool,
        ocr_stream_flag: bool,
        url_len: usize,
        pad: usize,
    ) -> ESDescriptor {
        const TAG_PROFILE_LEVEL_INDEX: u8 = 0x14;
        let mut es = ESDescriptor::new(
            0x0102,
            7,
            Some(DecoderConfigDescriptor::new(
                0x40,
                5,
                false,
                0x0001_0000,
                0x0001_807d,
                0x0001_770d,
                Some(DecoderSpecificInfo::new(vec![0x12, 0x08])),
            )),
            Some(SLConfigDescriptor::predefined_two()),
        );
        es.stream_dependence_flag = stream_dependence_flag;
        es.depends_on_es_id = stream_dependence_flag.then_some(0x0AAA);
        es.url_flag = url_flag;
        es.url = url_flag.then(|| "u".repeat(url_len));
        es.ocr_stream_flag = ocr_stream_flag;
        es.ocr_es_id = ocr_stream_flag.then_some(0x0BBB);
        es.unknown_descriptors.push(UnknownDescriptor {
            tag: TAG_PROFILE_LEVEL_INDEX,
            size_width: minimal_varint_width(pad),
            data: vec![0x55; pad],
            position: 0,
        });
        // Pick the minimal width once the body size is known (serialize with
        // the default 4-byte width first, then trim).
        es.size_width = VARINT_WIDTH_FIXED;
        let wide_len = es.try_to_bytes().expect("matrix es serializes");
        let body_size = wide_len.len() - 1 - VARINT_WIDTH_FIXED;
        es.size_width = minimal_varint_width(body_size);
        es
    }

    /// #1148/B coverage: all 8 combinations of streamDependenceFlag x
    /// URL_Flag x OCRstreamFlag, each with a `URLstring` at
    /// {0, 1, 100, 200, 255} bytes (only when `URL_Flag`), chained directly
    /// by an unmodelled sub-descriptor *after* the URL. Each case:
    /// parse -> serialize -> byte-identical -> parse equal, and the body
    /// size forces the minimal 1/2-byte varint, plus two padded rows forcing
    /// 3- and 4-byte widths (all four widths observed).
    #[test]
    fn es_descriptor_flag_matrix_round_trips() {
        // Body padding large enough to cross the 2-byte (16384) and
        // 3-byte (2097152) expandable-size widths.
        const PAD_3BYTE: usize = 16_500;
        const PAD_4BYTE: usize = 2_100_000;

        let mut seen_width = [false; 5];
        let mut cases = Vec::new();
        for combo in 0..8u8 {
            let sdf = combo & 0b100 != 0;
            let url_flag = combo & 0b010 != 0;
            let ocr = combo & 0b001 != 0;
            let url_lens: &[usize] = if url_flag {
                &[0, 1, 100, 200, 255]
            } else {
                &[0]
            };
            for &url_len in url_lens {
                cases.push((sdf, url_flag, ocr, url_len, 3usize, "matrix"));
            }
        }
        cases.push((true, true, true, 100, PAD_3BYTE, "3-byte varint"));
        cases.push((false, true, false, 100, PAD_4BYTE, "4-byte varint"));

        for (sdf, url_flag, ocr, url_len, pad, what) in cases {
            let es = matrix_descriptor(sdf, url_flag, ocr, url_len, pad);
            let bytes = es
                .try_to_bytes()
                .unwrap_or_else(|e| panic!("serialize {what} failed: {e:?}"));
            let parsed = ESDescriptor::parse(&bytes)
                .unwrap_or_else(|e| panic!("parse {what} failed: {e:?}"));
            assert_eq!(
                parsed, es,
                "{what} (url {url_len}, pad {pad}) must round-trip"
            );
            assert_eq!(parsed.size_width, es.size_width);
            seen_width[es.size_width] = true;
            // The unmodelled sub-descriptor sits directly after the URL,
            // before the modelled ones.
            assert_eq!(parsed.unknown_descriptors.len(), 1, "{what}");
            assert_eq!(parsed.unknown_descriptors[0].position, 0, "{what}");
            // Actually exercise field values, not just struct equality.
            assert_eq!(parsed.stream_dependence_flag, sdf);
            assert_eq!(parsed.url_flag, url_flag);
            assert_eq!(
                parsed.url.as_deref(),
                url_flag.then(|| "u".repeat(url_len)).as_deref()
            );
            assert_eq!(parsed.ocr_stream_flag, ocr);
            // serialize -> byte-identical -> parse equal.
            let mut out = vec![0u8; parsed.serialized_len()];
            let n = parsed.serialize_into(&mut out).unwrap();
            assert_eq!(&out[..n], &bytes[..], "{what} not byte-identical");
            assert_eq!(ESDescriptor::parse(&out[..n]).unwrap(), parsed, "{what}");
        }
        for (width, produced) in seen_width.iter().enumerate().skip(1) {
            assert!(*produced, "matrix never produced a {width}-byte varint");
        }
    }

    /// #1148/B: over-range inputs are structured errors, never a wrap and
    /// never a panic — both on serialize (URL over `URLlength`'s 8 bits) and
    /// on parse (a hostile expandable-size varint larger than the buffer).
    #[test]
    fn es_descriptor_over_range_is_error_not_panic() {
        // Serialize: URL longer than 255 bytes overflows URLlength (checked
        // fit_u8, not `as u8` which would wrap 256 -> 0).
        for &len in &[256usize, 300, 1000] {
            let err = es_descriptor_with_url("x".repeat(len))
                .try_to_bytes()
                .unwrap_err();
            assert!(
                matches!(
                    err,
                    Error::FieldOverflow(broadcast_core::error::FieldOverflow {
                        field: "URLstring length",
                        ..
                    })
                ),
                "len {len}: expected FieldOverflow, got {err:?}"
            );
        }

        // Parse: tag + a 4-byte expandable size of 0x0FFF_FFFF with only a
        // handful of body bytes — must be BufferTooShort (bounded before
        // slicing), not a slice-out-of-range panic.
        #[rustfmt::skip]
        let hostile: &[u8] = &[
            TAG_ES_DESCRIPTOR, 0xFF, 0xFF, 0xFF, 0x7F,
            0x00, 0x01, 0x00,
        ];
        let err =
            ESDescriptor::parse(hostile).expect_err("hostile size varint must fail, not panic");
        assert!(matches!(err, Error::BufferTooShort(..)), "got {err:?}");
    }

    /// #1148/E: ISO/IEC 14496-1 §7.2.6.5 defines `URLstring` as UTF-8, so
    /// non-UTF-8 bytes are a structured `InvalidValue` — a lossy decode would
    /// rewrite 0xFF into U+FFFD, and the re-serialized form would differ
    /// (wrong bytes, and `URLlength` would overflow when it reaches 255).
    #[test]
    fn es_descriptor_non_utf8_url_is_rejected() {
        // Hand-built framed payload: tag + 1-byte size 5 + ES_ID + flags
        // (URL_Flag) + URLlength 1 + URL byte 0xFF (invalid UTF-8). Positions
        // are fixed by construction, so nothing can be mistaken for the URL.
        #[rustfmt::skip]
        let payload: &[u8] = &[
            TAG_ES_DESCRIPTOR, 0x05,
            0x00, 0x01,             // ES_ID = 1
            0x40,                   // URL_Flag
            0x01, 0xFF,             // URLlength 1, invalid UTF-8 byte
        ];
        let err = ESDescriptor::parse(payload)
            .expect_err("non-UTF-8 URLstring must fail, not decode lossily");
        assert!(
            matches!(
                err,
                Error::InvalidValue(InvalidValue {
                    field: "URLstring",
                    ..
                })
            ),
            "expected InvalidValue for URLstring, got {err:?}"
        );

        // Same rejection through the box path (FullBox header in front).
        #[rustfmt::skip]
        let mut boxed = Vec::new();
        boxed.extend_from_slice(&((8 + 4 + payload.len()) as u32).to_be_bytes());
        boxed.extend_from_slice(b"esds");
        boxed.extend_from_slice(&[0, 0, 0, 0]);
        boxed.extend_from_slice(payload);
        let e = EsdsBox::parse_box(&boxed).expect_err("box path must reject too");
        assert!(matches!(e, Error::InvalidValue(..)), "got {e:?}");

        // A valid UTF-8 URL (multi-byte code point included) parses and
        // re-serializes to the same bytes.
        let ok = alloc::string::String::from("http://ex.test/\u{1F512}");
        let framed = es_descriptor_with_url(ok.clone())
            .try_to_bytes()
            .expect("serialize valid utf-8 URL");
        let desc = ESDescriptor::parse(&framed).expect("valid UTF-8 parses");
        assert_eq!(desc.url.as_deref(), Some(ok.as_str()));
        assert_eq!(desc.try_to_bytes().expect("re-serialize"), framed);
    }

    /// Regression guard (NOT the #1148 bite): a wire `esds` whose `ES_Descriptor` size varint is *minimal*
    /// width (2 bytes, as GPAC/Apple/Bento4 emit) and whose body exceeds the
    /// 127-byte single-byte varint range because of a >100-byte URL must
    /// parse and re-serialize byte-exactly. This exercises `EsdsBox` over
    /// hand-built wire bytes; the test that fails on the pre-#1148 public
    /// `Parse` is `es_descriptor_parse_is_symmetric_with_serialize`.
    #[test]
    fn minimal_width_esds_with_long_url_round_trips() {
        for &url_len in &[100usize, 127, 128, 200, 255] {
            let url = vec![b'x'; url_len];
            let dsi = [0x12, 0x08, 0x56, 0xe5, 0x00];
            let dc_body = 13 + 1 + 1 + dsi.len();
            let sl_body = 1usize;
            let es_body = 2 + 1 + 1 + url_len + (1 + 1 + dc_body) + (1 + 1 + sl_body);
            assert!(es_body <= 0x3FFF, "minimal ES size must fit 2 bytes");
            let mut wire = Vec::new();
            let es_total = 1 + 2 + es_body;
            let box_total = 8 + 4 + es_total;
            wire.extend_from_slice(&(box_total as u32).to_be_bytes());
            wire.extend_from_slice(b"esds");
            wire.extend_from_slice(&[0, 0, 0, 0]);
            wire.extend_from_slice(&[
                TAG_ES_DESCRIPTOR,
                0x80 | ((es_body >> 7) as u8),
                (es_body & 0x7F) as u8,
            ]);
            wire.extend_from_slice(&[0x00, 0x02]);
            wire.push(0x40);
            wire.push(url_len as u8);
            wire.extend_from_slice(&url);
            wire.extend_from_slice(&[TAG_DECODER_CONFIG, dc_body as u8]);
            wire.extend_from_slice(&[0x40, 0x15, 0, 0, 0, 0, 1, 0x77, 0, 0, 1, 0x77, 0]);
            wire.extend_from_slice(&[TAG_DECODER_SPECIFIC_INFO, dsi.len() as u8]);
            wire.extend_from_slice(&dsi);
            wire.extend_from_slice(&[TAG_SL_CONFIG, sl_body as u8, 0x02]);

            let esds = EsdsBox::parse_box(&wire).unwrap_or_else(|e| {
                panic!("parse minimal-width URL {url_len} failed: {e:?}");
            });
            assert_eq!(
                esds.es_descriptor.url.as_deref().map(str::len),
                Some(url_len)
            );
            assert_eq!(esds.serialized_len(), wire.len());
            let mut out = vec![0u8; esds.serialized_len()];
            let n = esds.serialize_into(&mut out).unwrap();
            assert_eq!(&out[..n], &wire[..], "URL {url_len} not byte-identical");
        }
    }

    // r04-C4: an ES_Descriptor whose varint size exceeds the remaining payload
    // used to slice past the end; must be Err, not panic.
    #[test]
    fn rejects_oversized_es_descriptor_size() {
        // FullBox version/flags + tag 0x03 + 4-byte expanded varint 0x0FFF_FFFF,
        // with no body bytes following.
        #[rustfmt::skip]
        let body: Vec<u8> = [
            0x00, 0x00, 0x00, 0x00, // FullBox version/flags
            TAG_ES_DESCRIPTOR, 0xFF, 0xFF, 0xFF, 0x7F,
        ]
        .to_vec();
        let err = EsdsBox::parse_body(&body).expect_err("oversized ES_Descriptor size must fail");
        assert!(
            matches!(err, Error::BufferTooShort(..)),
            "expected BufferTooShort, got {err:?}"
        );
    }

    // r04-C4: ISO/IEC 14496-12:2026 §4.2 — size == 0 means the box extends to the
    // end of the enclosing data; a well-formed size-0 esds must parse the same
    // as its explicit-size twin (used to slice [8..0] and panic).
    #[test]
    fn parses_size_zero_box_as_rest_of_buffer() {
        let explicit = EsdsBox::parse_box(REAL_ESDS_BOX_AAC).expect("explicit-size twin parses");
        let mut zeroed = REAL_ESDS_BOX_AAC.to_vec();
        zeroed[..4].copy_from_slice(&0u32.to_be_bytes());
        let to_eof = EsdsBox::parse_box(&zeroed).expect("size-0 esds parses as rest-of-buffer");
        assert_eq!(to_eof, explicit);
    }

    /// #3791: `upStream` is a real field. Every other `esds` in the suite
    /// carries 0x15 (streamType 5, upStream 0), so a parser or serializer that
    /// ignores the bit still round-trips. A streamType byte of 0x17 (type 5,
    /// upStream 1, reserved 1) must parse to `up_stream == true` and
    /// re-serialize byte-identically.
    #[test]
    fn up_stream_flag_round_trips() {
        const STREAM_TYPE_AT: usize = 26;
        let mut bytes = REAL_ESDS_BOX_AAC.to_vec();
        assert_eq!(bytes[STREAM_TYPE_AT], 0x15, "AudioStream, no upStream");
        bytes[STREAM_TYPE_AT] = 0x17;
        let esds = EsdsBox::parse_box(&bytes).expect("parse esds with upStream");
        let dc = esds
            .es_descriptor
            .decoder_config
            .as_ref()
            .expect("decoder config");
        assert!(dc.up_stream, "upStream bit [1] must be set");
        assert_eq!(dc.stream_type.0, 5, "still AudioStream");
        let mut out = vec![0u8; esds.serialized_len()];
        let n = esds.serialize_into(&mut out).expect("serialize");
        assert_eq!(&out[..n], &bytes[..], "upStream=1 must round-trip");

        let dc = DecoderConfigDescriptor::new(0x40, 5, true, 0, 0, 0, None);
        let mut buf = vec![0u8; dc.serialized_len()];
        dc.serialize_into(&mut buf).expect("serialize dc");
        assert_eq!(buf[0], TAG_DECODER_CONFIG);
        assert_eq!(
            buf[1 + VARINT_WIDTH_FIXED + 1],
            0x17,
            "body byte 1 = streamType(5)<<2 | upStream(1)<<1 | reserved(1)"
        );
    }

    /// #3792: an unmodelled descriptor BEFORE the DSI inside a
    /// `DecoderConfigDescriptor` is position 0 and must stay there; written
    /// after the DSI it would change the bytes.
    #[test]
    fn unknown_descriptor_before_the_dsi_keeps_position_zero() {
        #[rustfmt::skip]
        let bytes: &[u8] = &[
            0x00, 0x00, 0x00, 0x34, 0x65, 0x73, 0x64, 0x73, // box size 52 + 'esds'
            0x00, 0x00, 0x00, 0x00,                         // FullBox version/flags
            0x03, 0x80, 0x80, 0x80, 0x23,                   // ES_DescrTag, size 35
            0x00, 0x01,                                     // ES_ID = 1
            0x00,                                           // flags = 0
            0x04, 0x80, 0x80, 0x80, 0x15,                   // DecoderConfigDescrTag, size 21
            0x40,                                           // objectTypeIndication
            0x15,                                           // streamType
            0x00, 0x00, 0x00,                               // bufferSizeDB
            0x00, 0x01, 0x80, 0x7d,                         // maxBitrate
            0x00, 0x01, 0x77, 0x0d,                         // avgBitrate
            0x14, 0x02,                                     // unmodelled, BEFORE the DSI
            0x01, 0x02,
            0x05, 0x02,                                     // DecSpecificInfoTag, size 2
            0x12, 0x08,
            0x06, 0x80, 0x80, 0x80, 0x01,                   // SLConfigDescrTag, size 1
            0x02,
        ];
        let esds = EsdsBox::parse_box(bytes).expect("parse esds with leading unknown");
        let dc = esds.es_descriptor.decoder_config.as_ref().unwrap();
        assert_eq!(dc.unknown_descriptors.len(), 1);
        assert_eq!(dc.unknown_descriptors[0].position, 0, "before the DSI");
        assert_eq!(dc.unknown_descriptors[0].data, vec![0x01, 0x02]);
        assert_eq!(esds.serialized_len(), bytes.len());
        let mut out = vec![0u8; esds.serialized_len()];
        let n = esds.serialize_into(&mut out).unwrap();
        assert_eq!(n, bytes.len(), "serialize_into reports every byte written");
        assert_eq!(out, bytes, "a position-0 unknown must stay before the DSI");
    }

    /// #3792: an unmodelled descriptor AFTER the `SLConfigDescriptor` in an
    /// `ES_Descriptor` is position 2, distinct from position 1; read as 0 it
    /// would be written before the decoder config.
    #[test]
    fn unknown_es_descriptor_after_the_sl_config_keeps_position_two() {
        #[rustfmt::skip]
        let bytes: &[u8] = &[
            0x00, 0x00, 0x00, 0x34, 0x65, 0x73, 0x64, 0x73, // box size 52 + 'esds'
            0x00, 0x00, 0x00, 0x00,                         // FullBox version/flags
            0x03, 0x80, 0x80, 0x80, 0x23,                   // ES_DescrTag, size 35
            0x00, 0x01,                                     // ES_ID = 1
            0x00,                                           // flags = 0
            0x04, 0x80, 0x80, 0x80, 0x11,                   // DecoderConfigDescrTag, size 17
            0x40, 0x15, 0x00, 0x00, 0x00,                   // OTI, streamType, bufferSizeDB
            0x00, 0x01, 0x80, 0x7d,                         // maxBitrate
            0x00, 0x01, 0x77, 0x0d,                         // avgBitrate
            0x05, 0x02, 0x12, 0x08,                         // DSI, size 2
            0x06, 0x80, 0x80, 0x80, 0x01, 0x02,             // SLConfigDescrTag, size 1
            0x0E, 0x02, 0x65, 0x6E,                         // unmodelled, AFTER the SL config
        ];
        let esds = EsdsBox::parse_box(bytes).expect("parse esds with trailing unknown");
        let es = &esds.es_descriptor;
        assert_eq!(es.unknown_descriptors.len(), 1);
        assert_eq!(es.unknown_descriptors[0].tag, 0x0E);
        assert_eq!(es.unknown_descriptors[0].position, 2, "after dc and sl");
        assert_eq!(esds.serialized_len(), bytes.len());
        let mut out = vec![0u8; esds.serialized_len()];
        let n = esds.serialize_into(&mut out).unwrap();
        assert_eq!(n, bytes.len(), "serialize_into reports every byte written");
        assert_eq!(
            out, bytes,
            "a position-2 unknown must stay after the SL config"
        );
    }

    /// #3793: every truncation of a `DecoderConfigDescriptor` body is a
    /// `BufferTooShort` with the exact need/have/what, never a slice panic.
    #[test]
    fn decoder_config_truncation_reports_the_field() {
        #[rustfmt::skip]
        const BODY: &[u8] = &[
            0x40,                   // objectTypeIndication
            0x15,                   // streamType/upStream/reserved
            0x00, 0x00, 0x00,       // bufferSizeDB
            0x00, 0x01, 0x80, 0x7d, // maxBitrate
            0x00, 0x01, 0x77, 0x0d, // avgBitrate
            0x05, 0x02, 0x12, 0x08, // DecoderSpecificInfo
        ];
        let cases: &[(usize, usize, &str)] = &[
            (0, 1, "objectTypeIndication"),
            (1, 2, "streamType/upStream"),
            (2, 5, "bufferSizeDB"),
            (3, 5, "bufferSizeDB"),
            (4, 5, "bufferSizeDB"),
            (5, 9, "maxBitrate"),
            (6, 9, "maxBitrate"),
            (7, 9, "maxBitrate"),
            (8, 9, "maxBitrate"),
            (9, 13, "avgBitrate"),
            (10, 13, "avgBitrate"),
            (11, 13, "avgBitrate"),
            (12, 13, "avgBitrate"),
        ];
        for &(n, need, what) in cases {
            match DecoderConfigDescriptor::parse(&BODY[..n]) {
                Err(Error::BufferTooShort(BufferTooShort {
                    need: got_need,
                    have,
                    what: got_what,
                    ..
                })) => {
                    assert_eq!(
                        (got_need, have, got_what),
                        (need, n, what),
                        "truncated at {n}"
                    )
                }
                other => panic!("truncated at {n}: expected BufferTooShort, got {other:?}"),
            }
        }
        assert!(
            DecoderConfigDescriptor::parse(&BODY[..13]).is_ok(),
            "the 13 fixed bytes alone are a valid descriptor"
        );
    }

    /// #3793: a `DecoderConfigDescriptor` sub-descriptor whose declared size
    /// runs past the body reports the exact `need`, never underflows.
    #[test]
    fn decoder_config_overlong_sub_descriptor_size_errors() {
        #[rustfmt::skip]
        let body: &[u8] = &[
            0x40, 0x15, 0x00, 0x00, 0x00, 0x00, 0x01, 0x80, 0x7d, 0x00, 0x01, 0x77, 0x0d,
            0x14, 0x7F, 0xAA, 0xBB, // tag, size 127, only 2 body bytes
        ];
        let err = DecoderConfigDescriptor::parse(body).expect_err("overlong sub-descriptor");
        assert!(
            matches!(
                err,
                Error::BufferTooShort(BufferTooShort {
                    need: 142,
                    have: 17,
                    what: "DecoderConfigDescriptor sub_descriptor body",
                    ..
                })
            ),
            "{err:?}"
        );
    }

    /// #3793: an `ES_Descriptor` truncated at each optional field (all three
    /// flags set) reports the exact need/have/what, never a slice panic.
    #[test]
    fn es_descriptor_truncation_reports_the_field() {
        #[rustfmt::skip]
        const BODY: &[u8] = &[
            0x00, 0x01,             // ES_ID
            0xE0,                   // streamDependence + URL + OCR flags
            0x00, 0x02,             // dependsOn_ES_ID
            0x01,                   // URLLength
            b'u',                   // URLstring
            0x00, 0x03,             // OCR_ES_Id
            0x04, 0x0F,             // DecoderConfigDescrTag, size 15
            0x40, 0x15, 0x00, 0x00, 0x00, 0x00, 0x01, 0x80, 0x7d, 0x00, 0x01, 0x77, 0x0d,
            0x05, 0x00,             // DecoderSpecificInfo, empty
        ];
        let cases: &[(usize, usize, &str)] = &[
            (0, 2, "ES_ID"),
            (1, 2, "ES_ID"),
            (2, 3, "ES flags byte"),
            (3, 5, "dependsOn_ES_ID"),
            (4, 5, "dependsOn_ES_ID"),
            (5, 6, "URLLength"),
            (6, 7, "URLstring"),
            (7, 9, "OCR_ES_Id"),
            (8, 9, "OCR_ES_Id"),
            (10, 11, "descriptor size varint"),
            (11, 26, "ES_Descriptor sub-descriptor body"),
            (12, 26, "ES_Descriptor sub-descriptor body"),
        ];
        for &(n, need, what) in cases {
            let mut framed = vec![TAG_ES_DESCRIPTOR, n as u8];
            framed.extend_from_slice(&BODY[..n]);
            match ESDescriptor::parse(&framed) {
                Err(Error::BufferTooShort(BufferTooShort {
                    need: got_need,
                    have,
                    what: got_what,
                    ..
                })) => {
                    assert_eq!(
                        (got_need, have, got_what),
                        (need, n, what),
                        "truncated at {n}"
                    )
                }
                other => panic!("truncated at {n}: expected BufferTooShort, got {other:?}"),
            }
        }
        let mut framed = vec![TAG_ES_DESCRIPTOR, 9];
        framed.extend_from_slice(&BODY[..9]);
        assert!(
            ESDescriptor::parse(&framed).is_ok(),
            "all optional fields, no sub-descriptors, is valid"
        );
    }

    /// #3793: a `URLstring` with a valid prefix before the bad byte reports
    /// that byte, not the `URLlength` byte before it.
    #[test]
    fn non_utf8_url_reports_the_offending_byte() {
        #[rustfmt::skip]
        let framed: &[u8] = &[
            TAG_ES_DESCRIPTOR, 0x06,
            0x00, 0x01,             // ES_ID
            0x40,                   // URL_Flag
            0x02,                   // URLlength
            b'A', 0xFF,             // valid prefix, then invalid UTF-8
        ];
        let err = ESDescriptor::parse(framed).expect_err("non-UTF-8 URL rejected");
        assert!(
            matches!(
                err,
                Error::InvalidValue(InvalidValue {
                    field: "URLstring",
                    value: 0xFF,
                    ..
                })
            ),
            "{err:?}"
        );
    }

    /// #3793: an undersized output buffer is `OutputBufferTooSmall`, never a
    /// slice panic, and a refused write leaves the cursor alone.
    #[test]
    fn varint_write_into_an_undersized_buffer_errors() {
        let mut buf = [0u8; 3];
        let mut cursor = 0usize;
        let err = write_varint_width(&mut buf, &mut cursor, 0, 4).unwrap_err();
        assert!(matches!(err, Error::OutputBufferTooSmall(_)), "{err:?}");

        let mut buf = [0u8; 2];
        let mut cursor = 1usize;
        let err = write_varint_width(&mut buf, &mut cursor, 0, 2).unwrap_err();
        assert!(matches!(err, Error::OutputBufferTooSmall(_)), "{err:?}");
        assert_eq!(cursor, 1, "a refused write leaves the cursor alone");
    }

    /// #3793: a varint that runs off the buffer reports the byte it needs.
    #[test]
    fn varint_continuation_run_reports_the_next_byte() {
        let mut cursor = Reader::new(&[0x80]);
        let err = parse_varint(&mut cursor).expect_err("continuation without a byte");
        assert!(
            matches!(
                err,
                Error::BufferTooShort(BufferTooShort {
                    need: 2,
                    have: 1,
                    what: "descriptor size varint",
                    ..
                })
            ),
            "{err:?}"
        );
    }

    /// #3794: every `ObjectTypeIndication`/`StreamType` label is pinned, so a
    /// blanked, swapped or missing arm cannot ship; `Display` appends the
    /// exact wire byte.
    #[test]
    fn object_type_and_stream_type_labels_are_pinned() {
        let otis: &[(u8, &str)] = &[
            (0x20, "MPEG-4 Visual"),
            (0x21, "AVC / H.264"),
            (0x22, "AVC parameter sets"),
            (0x40, "MPEG-4 Audio / AAC"),
            (0x60, "MPEG-2 Video Simple"),
            (0x61, "MPEG-2 Video Main"),
            (0x62, "MPEG-2 Video SNR"),
            (0x63, "MPEG-2 Video Spatial"),
            (0x64, "MPEG-2 Video High"),
            (0x65, "MPEG-2 Video 422"),
            (0x66, "MPEG-2 AAC LC"),
            (0x67, "MPEG-2 AAC Main"),
            (0x68, "MPEG-2 AAC SSR"),
            (0x69, "MPEG-2 Audio (13818-3)"),
            (0x6A, "MPEG-1 Visual (11172-2)"),
            (0x6B, "MPEG-1 Audio (11172-3)"),
            (0x6C, "JPEG"),
            (0x6E, "JPEG 2000"),
            (0xFF, "no object type"),
            (0x99, "user-private"),
        ];
        for &(wire, label) in otis {
            let oti = ObjectTypeIndication(wire);
            assert_eq!(oti.name(), label, "OTI 0x{wire:02X}");
            assert_eq!(oti.to_string(), alloc::format!("{label} (0x{wire:02X})"));
        }

        let stream_types: &[(u8, &str)] = &[
            (0x01, "ObjectDescriptorStream"),
            (0x02, "ClockReferenceStream"),
            (0x03, "SceneDescriptionStream"),
            (0x04, "VisualStream"),
            (0x05, "AudioStream"),
            (0x06, "MPEG7Stream"),
            (0x07, "IPMPStream"),
            (0x08, "ObjectContentInfoStream"),
            (0x09, "MPEGJStream"),
            (0x0A, "reserved"),
            (0x1F, "reserved"),
            (0x20, "user-private"),
            (0x3F, "user-private"),
            (0x00, "forbidden"),
            (0x40, "forbidden"),
        ];
        for &(wire, label) in stream_types {
            let st = StreamType::new(wire);
            assert_eq!(st.name(), label, "StreamType 0x{wire:02X}");
            assert_eq!(st.to_string(), alloc::format!("{label} (0x{wire:02X})"));
        }
    }
