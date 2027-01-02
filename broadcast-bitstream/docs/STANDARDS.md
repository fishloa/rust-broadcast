# broadcast-bitstream: standards

[broadcast-bitstream README][crate-readme] · [docs.rs](https://docs.rs/broadcast-bitstream) · Other pages: [examples][examples] · [facts only][facts_only] · [modules][modules]

What you can use of each standard, whether you can read or write it, and what is still missing. "nothing" means every field of the part named in the row has a type. The types are in [MODULES.md][modules].

By design, for every row: no decoding of pictures or sound. The crate reads headers, parameter sets and metadata.

## Video

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| ITU-T H.264 (08/2024), H.265 (01/2026), H.266 (01/2026) | Byte streams: Annex B and length-prefixed forms, emulation prevention bytes, Exp-Golomb numbers | both | none known (not compared with the text) |
| ITU-T H.264 (08/2024), H.265 (01/2026), H.266 (01/2026) | NAL units: the type, whether it is a key frame or a random access point | read | names for the H.266 types; the layer and temporal identifiers of the H.265 and H.266 header |
| ITU-T H.264 (08/2024), H.265 (01/2026), H.266 (01/2026) | Access units: cut a byte stream into pictures as it arrives | read | parameter sets or SEI between pictures |
| ITU-T H.264 (08/2024) | Sequence parameter set: every syntax element, including scaling lists and the full VUI (`AvcSequenceParameterSet`, `avc_params`) | both | none known (not compared with the text) |
| ITU-T H.264 (08/2024) | Video usability information: every field, including aspect ratio, overscan, colour, frame rate, reorder and buffer depth, HRD (`AvcVui`) | both | none known (not compared with the text) |
| ITU-T H.264 (08/2024) | Picture parameter set: every syntax element, including the 8x8 transform and scaling lists (`AvcPictureParameterSet`, `avc_params`) | both | none known (not compared with the text) |
| ITU-T H.264 (08/2024) | Slice header: every field from the first macroblock to the redundant picture count | read | the fields after it (reference lists, weights, QP) are not reported; the length of the whole header is |
| ITU-T H.265 (01/2026) | Video parameter set: every syntax element and the multilayer, 3D and screen-content extensions refused (`HevcVideoParameterSet`, `hevc_params`) | both | none known (not compared with the text) |
| ITU-T H.265 (01/2026) | Sequence parameter set: every syntax element, including `st_ref_pic_set`, `scaling_list_data`, the full VUI and the range extension (`HevcSequenceParameterSet`, `hevc_params`) | both | the multilayer, 3D and screen-content extensions (refused) |
| ITU-T H.265 (01/2026) | Video usability information: every field, including aspect ratio, overscan, colour, default display window, frame rate, field flags, HRD (`HevcVui`) | both | none known (not compared with the text) |
| ITU-T H.265 (01/2026) | Picture parameter set: every syntax element, including tiles, scaling lists and the range extension (`HevcPictureParameterSet`, `hevc_params`) | both | multilayer, 3D and screen-content extensions (refused) |
| ITU-T H.265 (01/2026) | Slice segment header: its length and its picture parameter set | read | slice type, picture order count |
| ITU-T H.266 (01/2026) | Profile, tier and level, sub-layer levels and sub-profiles, constraint flags as one bit string | read | a name for each constraint flag |
| ITU-T H.266 (01/2026) | Sequence parameter set: every syntax element (`VvcSequenceParameterSet`), the VUI payload kept as bytes (H.274 text not held) | both | the H.274 VUI payload contents |
| ITU-T H.266 (01/2026) | Picture parameter set, picture header and slice header (`VvcPps`, `VvcPictureHeader`, `VvcSliceHeader`), the slice-header length through `byte_alignment()` | read, PPS written | slice-header extension data as bytes |
| ITU-T H.266 (01/2026) | Video parameter set: every syntax element (`VvcVideoParameterSet`) | both | none known (not compared with the text) |
| ITU-T H.264 (08/2024) | SEI messages: picture structure and the clock timestamps of picture timing, recovery point | read | buffering period |
| ITU-T H.264 (08/2024) | SEI messages: mastering display and content light level (HDR10), preferred transfer characteristics (HLG) (`isobmff`) | read | writing them into an H.264 SEI unit |
| ITU-T H.265 (01/2026) | SEI messages: picture structure and scan type (picture timing) | read | recovery point, buffering period, active parameter sets |
| ITU-T H.265 (01/2026) | SEI messages: time code, every clock timestamp of the message | read | writing it |
| ITU-T H.265 (01/2026) | SEI messages: mastering display colour volume and content light level (HDR10), preferred transfer characteristics (HLG) (`isobmff`) | both | none known (not compared with the text) |
| ITU-T H.264 (08/2024), H.265 (01/2026) | Any other SEI message: its type and its payload as bytes | read | typed fields of those messages |
| SMPTE ST 2094-40:2020, HDR10+ (Application 4) | Dynamic metadata from an H.265 SEI message or an AV1 metadata OBU, written as an H.265 SEI message | both | writing it into AV1 |
| ETSI TS 101 154 V2.10.1 Annex B, SMPTE ST 2016-1:2009 | Active format description and bar data, from H.264 and H.265 SEI messages and MPEG-2 user data | read | writing them, pan-scan |
| ATSC A/53 Part 4:2009 | CEA-608/708 caption data, as bytes, from H.264 and H.265 SEI messages and MPEG-2 user data (crate `cc-data` reads the captions) | read | none known (not compared with the text) |
| ITU-T H.262 (07/1995), MPEG-2 video | Sequence header and extensions: size, aspect ratio, frame rate with its extension, profile and level, progressive flag, chroma format, display size, colour | read | bit rate, buffer size, low delay flag |
| ITU-T H.262 (07/1995), MPEG-2 video | Picture header and coding extension: temporal reference, picture type, frame or field, top field first, repeat first field, progressive frame; user data of a picture | read | motion vector ranges, precision and the other coding flags |
| ITU-T H.262 (07/1995), MPEG-2 video | Group of pictures header: time code, closed and broken link flags | read | writing it |
| AV1 bitstream specification 1.0.0 with Errata 1 | OBU headers and `leb128` numbers | both | none known (not compared with the text) |
| AV1 1.0.0 with Errata 1 | Cutting low-overhead and Annex B streams into OBUs | read | writing an Annex B stream |
| AV1 1.0.0 with Errata 1 | Sequence header: profile, levels and tiers, size, colour, bit depth, timing, decoder model lengths, most tool flags | read | decoder buffer delays per operating point, three tool flags (filter intra, dual filter, joint compound) |
| AV1 1.0.0 with Errata 1 | Frame header: type, visibility, size, references, order hint, tiles, base QP, global motion, tool flags | read | film grain, loop filter, CDEF, restoration and segmentation values (not reported) |
| AV1 1.0.0 with Errata 1 | Tiles: number of columns and rows, and the bytes of each tile in a tile group | read | tile widths and heights when they are not uniform |
| AV1 1.0.0 with Errata 1 | Metadata OBUs: content light level, mastering display, T.35 (country code and payload as bytes); the name of the other kinds | read | scalability and time code |
| VP9 bitstream specification v0.6 (no final edition exists) | Frame header (uncompressed header) | read | writing it; by design: the compressed header, which is decoder data |
| VP9 v0.6 Annex B | Superframe index | both | none known (not compared with the text) |

Not there at all: H.266 slice-header writing (the picture header structure and slice header are read).

HDR10+: the text of CTA-861-H Annex S, which defines the bit layout, is not held; the layout follows FFmpeg, hdr10plus_tool and a real stream.

## Audio

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| ISO/IEC 14496-3:2001 (the 2009 edition is held, not compared field by field), AAC | `AudioSpecificConfig`: object type, sampling rate, channel configuration, HE-AAC (SBR, PS) signalling, frame length; the rest of the record as bytes | both | channel layouts in a program config element, names of object types above 31 |
| ISO/IEC 13818-7:2004, AAC in ADTS | Frame header: profile, rate, channels, frame length, buffer fullness, number of blocks, CRC present | both | checking the CRC, writing a header with CRC, MPEG version, private and copyright bits |
| ETSI TS 102 366 V1.4.1, AC-3 | Frame header: rate, frame size, stream identification and mode, channel mode, LFE, dialogue level, compression, downmix levels, Dolby Surround mode; frame CRC; cutting into frames | read | time codes, language and room type, second programme of dual mono |
| ETSI TS 102 366 V1.4.1 Annex E, E-AC-3 | Frame header: substream type and number, rate, blocks, channel mode, LFE, channel map, stream mode, dialogue level, compression, downmix levels, Dolby Surround mode; frame CRC; cutting into frames and access units | read | Atmos (JOC) extension, programme mixing metadata, second programme of dual mono |
| ETSI TS 103 190-1 V1.4.1 Annex G, AC-4 | Sync frame and its CRC | both | writing the CRC |
| ETSI TS 103 190-2 V1.3.1, AC-4 | Table of contents (`ac4_toc`) of bitstream versions 0, 1 and 2: presentations, substream groups, channel and object layouts, languages, bit rates; versions 0 and 1 are not checked against a real stream | both | none known (not compared with the text) |
| ETSI TS 103 190-2 V1.3.1 Annex E, AC-4 | Decoder specific information (`dac4`), version 1 presentations | both | presentations of version 0 (kept as bytes) |
| ETSI TS 102 114 V1.6.1, DTS | Core frame header: blocks, frame size, channel layout, rate, bit rate, LFE; cutting into frames | read | user-defined channel layouts, the other flags of the header |
| ETSI TS 102 114 V1.6.1 §7.5.2, §7.5.3, DTS-HD | Extension substream header and audio asset descriptors (`dts_hd`): channel count, sample rate, bit depth, lossless flag, frame duration, stream construction; the `ddts` box from it | read | writing them; mixing metadata tables; checked against the text only, no real DTS-HD file was available |
| ISO/IEC 23008-3, MPEG-H (text not held; packet framing from ETSI TS 101 154 V2.10.1 and real streams) | MHAS packets: type, and payload as bytes; finding the configuration packet | read | the fields of the configuration, packet labels |
| ISO/IEC 11172-3:1993, ISO/IEC 13818-3:1997, MPEG-1/2/2.5 audio | Frame header: version, layer, rate, bit rate, channel count, frame length | read | joint stereo mode, CRC, copyright and emphasis flags |
| LAME tag (de facto) | Encoder name, encoder delay and padding, for gapless playback | read | frame count and seek table of the Xing header |

## Codec strings and configuration boxes

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| RFC 6381, ISO/IEC 14496-15:2017 Annex E | Codec strings `avc1`, `hvc1`, `mp4a.40` | write | reading a string; by design: `av01`, `vp09` and `ac-4` strings, which crate `isobmff` writes |
| ISO/IEC 14496-15:2022 (text not held; from FFmpeg and GPAC files) | Codec string `vvc1` | write | none known (not compared with the text) |
| ISO/IEC 14496-15:2017 | Configuration records from parameter sets (`isobmff`): `avcC`, `hvcC`, `vvcC` | write | the profile record of `vvcC`; by design: the boxes themselves, crate `isobmff` |

[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/README.md
[examples]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/EXAMPLES.md
[facts_only]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/FACTS-ONLY.md
[modules]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/MODULES.md
