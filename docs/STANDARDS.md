# Standards matrix

Every standard the workspace implements or relies on, which crate implements
it, which edition, how completely, and where the spec transcription lives. For
the per-crate view see [CRATES.md](CRATES.md).

**Transcription locations.** All spec material the rows below name (transcriptions, notes, registries, RFC/IETF/W3C texts, PDFs) lives only in the private companion repo: PDFs and texts under `private/specs/`, transcriptions under `private/specs-verified/<family>/<owner>/`. Citations name the private path directly.

**How this table was built.** Each row comes from the implementing crate's
module docs (the `//!` citation the code carries), its spec transcription
header, or the vendored spec lists (`private/specs-verified/specs-index/README.md`,
`CHINESE-STANDARDS.md`). Nothing is inferred from the
standard's name. Where the edition is not stated in the code or its
transcription, the row says **unverified** rather than guessing. When you
change a crate's coverage, update its row here in the same PR.

**Status vocabulary** (the same one crate READMEs use, see
[DOC-STANDARD.md](DOC-STANDARD.md#status-vocabulary)):

| Status | Meaning |
|---|---|
| **Full** | Every syntax structure in the cited scope parses and serializes, typed, with round-trip tests. This states coverage, not depth of proof: whether real captures or an outside tool back it is in the crate README. |
| **Partial** | Some of the standard's structures are implemented; the Notes column says which. |
| **Typed-opaque** | The framing is typed, but a payload the standard defines is kept as bytes on purpose (for example an encrypted or codec payload). |
| **Label-only** | Only identifiers (tags, type codes, names) are known; there is no parser for the structure. |
| **Reference** | Used for constants, validation or semantics, not implemented as a wire format. |
| **Not implemented** | Transcribed or planned, but no code. |

## ETSI / DVB

| Standard | Title | Edition implemented | Crate(s) | Status | Transcription | Notes |
|---|---|---|---|---|---|---|
| ETSI EN 300 468 | DVB Service Information | V1.20.1 (baseline V1.19.1 plus the delta) | `dvb-si` | Full | `private/specs-verified/dvb/dvb-si/` (tables, descriptors, enums, text), `private/specs-verified/dvb/dvb-si/en300468-v1.20.1-delta.md` | Every allocated `table_id` (Table 2) and `descriptor_tag` (Table 12); Annex A text decoding. |
| ETSI TS 102 006 | System Software Update (SSU) | V1.4.1 (2015-06; the vendored file is named `v01.07.01` but its title page says V1.4.1) | `dvb-si` | Full (UNT + SSU selectors) | `private/specs-verified/dvb/dvb-si/` | UNT (table_id 0x4B), `data_broadcast_id` 0x000A selector, `linkage_type` 0x09 and 0x0A, GroupInfoIndication. |
| ETSI EN 301 192 | DVB data broadcasting | V1.7.1 | `dvb-si` | Full (every allocated code) | `private/specs-verified/dvb/dvb-si/` | MPE, MPE-FEC and INT (0x4C) sections, the time slicing and ECM repetition rate descriptors, the DII carousel descriptors, `linkage_type` 0x0B and 0x0C, the selectors of `data_broadcast_id` 0x0005-0x0007, 0x0009 and 0x000B. |
| ETSI TR 101 202 | Data broadcasting implementation guidelines | V1.2.1 | `dvb-si` | Reference | `private/specs-verified/dvb/dvb-si/text/` | DVB profile semantics for the carousel; byte syntax is ISO/IEC 13818-6. |
| ETSI TS 102 809 | Signalling of interactive applications (HbbTV AIT) | V1.3.1 | `dvb-si` | Full (every allocated code) | `private/specs-verified/dvb/dvb-si/` | AIT (0x74) with its own descriptors, the protection message (0x7B) and its descriptor, the application signalling and service identifier descriptors, the selectors of `data_broadcast_id` 0x00F0-0x00F2. |
| ETSI TS 102 323 | TV-Anytime carriage | V1.4.1 | `dvb-si` | Full (every allocated code) | `private/specs-verified/dvb/dvb-si/` | RCT (0x76), CIT (0x77), RNT (0x79), container (0x75), and the default authority, related content, TVA id and content identifier descriptors. |
| ETSI TS 102 772 | MPE inter-burst FEC | V1.1.1 | `dvb-si` | Full (every allocated code) | `private/specs-verified/dvb/dvb-si/` | MPE-IFEC section (0x7A). |
| ETSI EN 303 560 | TTML subtitling systems | V1.1.1 | `dvb-si` | Full (every allocated code) | `private/specs-verified/dvb/dvb-si/` | TTML subtitling descriptor and the downloadable font info table (0x7C), `linkage_type` 0x20. The subtitle documents themselves: `ttml-subtitle`. |
| ETSI TS 102 727 | MHP 1.2.2 | V1.1.1 | `dvb-si` | Partial | `private/specs-verified/dvb/dvb-si/` | The DVB-J application and location descriptors of the AIT, `XAIT_location` and the XAIT PID descriptor; one allocated descriptor code is untyped. Also the Table B.32 `table_id_extension` of the `table_id` 0x3D stream descriptor sections (B.2.4.3.5) and the stream event / NPT reference semantics (B.2.4.2). |
| ETSI TS 102 825-9 | CPCM (content protection and copy management) system adaptation | V1.2.1 | `dvb-si` | Full (every allocated code) | `private/specs-verified/dvb/dvb-si/` | The CPCM delivery signalling extension descriptor. |
| ETSI TS 101 162 | Allocation of DVB identifiers | registry data from TSDuck, no edition | `dvb-si` | Partial | — | Names for CA system ids and private data specifiers. |
| ETSI TS 102 796 | HbbTV | V1.7.1 | `dvb-si` | Partial | `private/specs-verified/dvb/dvb-si/tables/ts_102_796/` | Only the use of `data_broadcast_id` 0x0123 (§7.2.3.1, §7.2.6). |
| ETSI TS 103 876 | DVB Native IP | V1.1.1 | `dvb-si` | Partial | `private/specs-verified/dvb/dvb-si/descriptors/ts_103_876/` | `linkage_type` 0x21 (Annex A.3.2) only. |
| ETSI TR 101 211 | SI implementation guidelines | V1.9.1 | `dvb-si` | Reference | `private/specs-verified/dvb/dvb-si/text/tr_101_211/` | Running-status semantics, repetition rates. |
| ETSI TS 101 154 | AV coding in broadcast/broadband | V2.6.1 (`cc-data` Table B.9); other crates: edition not recorded per crate (vendored: V2.6.1 (2019-09) and V2.10.1 (2026-05); the MHAS framing and the PAT/PMT 100 ms interval cite V2.10.1) | `cc-data`, `dvb-si`, `transmux`, `mpeg-ts`, `mpeg-pes`, `dvb-conformance`, `caption-convert` | Partial | `private/specs-verified/captions/cc-data/ts_101_154/b9-cc-data.md/` | `cc_data()` carriage; component/stream-type semantics elsewhere. |
| ETSI TS 102 773 | DVB-T2 Modulator Interface (T2-MI) | V1.4.1 | `dvb-t2mi` | Full | `private/specs-verified/dvb/dvb-t2mi/` | All packet types, individual addressing functions. |
| ETSI EN 302 755 | DVB-T2 | V1.4.1 | `dvb-bbframe`, `dvb-t2mi` | Partial | `private/specs-verified/dvb/dvb-bbframe/`, `private/specs-verified/dvb/dvb-t2mi/` | BBHEADER, ISSY (Annex C), L1 signalling fields. Physical layer (modulation, FEC) is out of scope. |
| ETSI EN 302 307-1 / -2 | DVB-S2 / DVB-S2X | V1.4.1 (2014) / -2 V1.4.1 (2024-08), both vendored | `dvb-bbframe` | Partial | `private/specs-verified/dvb/dvb-bbframe/` | BBHEADER, MODCOD tables, CRC-8. Physical layer out of scope. |
| ETSI TR 101 290 | Measurement guidelines for DVB systems | V1.4.1 (2020-06) | `dvb-conformance`, `compliance-probe`, `media-doctor` | Partial | `private/specs-verified/dvb/dvb-conformance/tr_101_290.md` | Priority 1 (1.1-1.6), priority 2 (2.1-2.3b, 2.5-2.6), priority 3 (3.1-3.10). Indicator 2.4 (PCR accuracy) not emitted. |
| ETSI EN 300 743 | DVB subtitling | V1.6.1 | `dvb-subtitle` | Full (segments) | `private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/` | Rendering is out of scope. |
| ETSI EN 301 775 | VBI data carriage in DVB | V1.2.1 §4 | `dvb-vbi` | Full (§4 PES data field) | `private/specs-verified/dvb/dvb-vbi/vbi.md` | |
| ETSI EN 300 472 | Teletext (ITU-R System B) in DVB | V1.4.1 | `dvb-vbi`, `dvb-si` | Partial | — | Carriage only. |
| ETSI EN 300 706 | Enhanced Teletext | V1.2.1 | `timed-metadata` (`teletext`), `caption-convert` | Partial | `private/specs-verified/dvb/timed-metadata/teletext-subtitles.md` | Subtitle-page decode rules only. |
| ETSI EN 300 231 / EN 300 294 | VPS / WSS | edition unverified | `dvb-vbi` | Partial | `private/specs-verified/dvb/dvb-vbi/vbi.md` | Data-unit framing. |
| ETSI EN 50221 | Common Interface for conditional access | 1997 | `dvb-ci`, `dvb-ci-runtime` | Full (APDU/SPDU/TPDU + resources listed in the crate) | `private/specs-verified/dvb/dvb-ci/en_50221/`, `private/specs-verified/dvb/dvb-ci-runtime/` | |
| ETSI TS 101 699 | Extensions to the Common Interface | V1.1.1 | `dvb-ci`, `dvb-ci-runtime` | Partial | `private/specs-verified/dvb/dvb-ci/ci_plus/` | |
| ETSI TS 103 205 | Extensions to CI Plus | V1.4.1 | `dvb-ci` | Partial | `private/specs-verified/dvb/dvb-ci/ts_103_205/` | Multi-stream CA support. The CI Plus core specification is not transcribed. |
| ETSI TS 100 289 | Scrambling control semantics | V1.1.1 (2011-09), vendored | `mpeg-ts`, `dvb-csa` | Reference | `private/specs-verified/mpeg/mpeg-ts/tables/scrambling_control.md` | |
| DVB-CSA (CSA2) | Common Scrambling Algorithm | n/a (no public normative text) | `dvb-csa` | Full (cipher) | — | Validated against libdvbcsa known-answer vectors. |
| ETSI TS 103 197 | DVB SimulCrypt head-end | V1.5.1 | `dvb-simulcrypt` | Partial | `private/specs-verified/dvb/dvb-simulcrypt/` | Generic message, ECMG<->SCS, EMMG/PDG<->MUX, C(P)SIG<->(P)SIG. Other interfaces not implemented; CW/ECM/EMM payloads opaque. |
| ETSI TS 103 769 | DVB multicast ABR | V1.2.1 clause 10 | `dvb-mabr` | Partial | `private/specs-verified/dvb/dvb-mabr/` | Session-configuration XML only; architecture, reporting and transport clauses transcribed but not implemented. |
| ETSI TS 103 752-1 | DVB targeted advertising (binary SCTE 35 profile) | V1.2.1 | `scte35-splice` | Partial | `private/specs-verified/scte/scte35-splice/dvb_ta/` | |
| ETSI TS 103 285 | MPEG-DASH profile for DVB | V1.4.1 | `transmux`, `multimux` | Reference | — | |
| ETSI TS 102 366 | AC-3 / E-AC-3 | V1.4.1 | `transmux`, `dvb-si` | Partial | `private/specs-verified/mpeg/transmux/codec/` | Sync frame, `bsi()`, ISOBMFF Annex F boxes. No audio decoding. |
| ETSI TS 103 190-1 / -2 | AC-4 | V1.4.1 / V1.3.1 | `dvb-si`, `broadcast-bitstream`, `transmux` | Partial | `private/specs-verified/mpeg/transmux/codec/ac4-dac4.md` | Descriptor, `dac4` box, Annex G sync frames and the TS carriage (`stream_type` 0x06 on `private_stream_1`); `ac4_toc()` read and written in full (`bitstream_version` 0 and 1, and the OAMD common data, from the specification alone); the descriptor's `ac4_dsi` run and the `dac4` record typed as `Ac4DsiV1`. |
| ETSI TS 102 114 | DTS Coherent Acoustics | V1.6.1 | `transmux` | Partial | `private/specs-verified/mpeg/transmux/codec/dts-core-frame.md` | Core frame header and ISOBMFF `ddts`. |
| ETSI TS 102 034 | MPEG-2 TS services over IP | V2.1.1 | — | Reference | — | Vendored for `dvb-stream`/`multimux` context; not cited in code. |
| NorDig Unified Requirements | Logical channel descriptors | v3.2.2 (2025-11), vendored (`nordig_unified_requirements_ird_v3_2_2_2025-11`; §12.2.9, Table 12.12, tags 0x83 and 0x87) | `dvb-si`, `dvb-tools` | Full (logical channel descriptors) | — | LCD v1 and v2 private descriptors. |
| EACEM / D-Book | Logical channel descriptor (tag 0x83) | not vendored; edition unverified | `dvb-si` | Full (logical channel descriptor) | — | The shared EACEM/NorDig/D-Book layout of tag 0x83 only. |

## ISO/IEC and ITU-T

| Standard | Title | Edition implemented | Crate(s) | Status | Transcription | Notes |
|---|---|---|---|---|---|---|
| ISO/IEC 13818-1 = ITU-T H.222.0 | MPEG-2 Systems | H.222.0 (08/2023) for `mpeg-ts`; ISO/IEC 13818-1:2021 (06/2021) for `mpeg-pes`/`mpeg-ps` | `mpeg-ts`, `mpeg-pes`, `mpeg-ps`, `dvb-si`, `dvb-conformance`, `ts-fix`, `ts-remux`, `transmux`, `media-doctor` | Full for TS packet, adaptation field, PSI sections, PES, PS; Partial T-STD model | `private/specs-verified/mpeg/mpeg-ts/`, `private/specs-verified/mpeg/mpeg-pes/tables/iso_13818_1/2-21-pes-packet.md/`, `private/specs-verified/mpeg/mpeg-ps/tables/iso_13818_1/`, `private/specs-verified/dvb/dvb-conformance/h222_0-tstd-buffer-model.md` | MPEG-1 PS packs are rejected, not parsed. |
| ISO/IEC 13818-6 | DSM-CC | edition unverified | `dvb-si`, `dvb-ci`, `transmux` | Partial | `private/specs-verified/dvb/dvb-si/text/iso_13818_6/` | Data/object carousel (DSI/DII/DDB, BIOP) and module reassembly. Stream descriptors 0x17 (NPT reference) and 0x1A (stream event) in `table_id` 0x3D sections, from the free ARIB STD-B24 vol. 3 Table 7-2, TS 102 727 and real captures, because the standard itself is not held; 0x16, 0x18 and 0x19 stay untyped. |
| ISO/IEC 14496-12:2026 | ISO Base Media File Format | 2026 (eighth edition), verified | `isobmff` (the boxes); `transmux`, `container-probe`, `media-doctor`, `hls-runtime`, `broadcast-hls` (users) | Full (every registered box type); §8.15.4.1 and §10.2 to §10.13 sample group entries typed | `private/specs-verified/mpeg/isobmff/iso-iec-14496-12-2026.md` | Every box type of the registry is typed in `isobmff`, read and written; see [its coverage](../isobmff/docs/COVERAGE.md). `transmux` uses what reading and writing fragmented and progressive MP4 needs. Paid text, private repo only. |
| ISO/IEC 14496-15:2017 | NAL-unit codecs in ISOBMFF | 2017 text (held, page images) for AVC, SVC, MVC and HEVC: `avcC`, `hvcC`, their sample entries, `lhvC`, tile and operating-point structures. Not held: the 2022 and 2024 editions (only publisher previews of contents and front matter). VVC (`vvcC`, `vvnC`, `vvc1`/`vvi1`, the VVC sample groups, track references and groups) is grounded on evidence, not on that edition: verified against GPAC and FFmpeg output (Bento4 for AVC and HEVC) and MPEG conformance files | `transmux`, `media-doctor` | Partial | `private/specs-verified/mpeg/isobmff/iso-iec-14496-15-2017-avc-hevc-config.md`, `private/specs-verified/mpeg/isobmff/iso-iec-14496-15-2017-sample-format.md`, `private/specs-verified/mpeg/transmux/codec/avcC-hvcC-14496-15.md`, `private/specs-verified/de-facto/isobmff/nal-video-isobmff.md` | `avcC`, `hvcC` typed from the 2017 text; `vvcC`, `vvnC` and the VVC sample entries typed from evidence; the VVC sample groups, track references and entity groups are named but their bodies are carried opaque. |
| ISO/IEC 23008-12:2025 and Amendment 1 | HEIF, still images in ISOBMFF | 2025 | `isobmff` | Partial | `private/specs-verified/mpeg/heif/` | Clauses 6, 7, 8, 10 and 11: items, properties, derived images, groups, brands, regions and image sequences, read and written. |
| AVIF | AV1 Image File Format | v1.2.0 | `isobmff` | Partial | — | The AV1 item properties and brands on top of HEIF. |
| ISO/IEC 23000-22 | Multi-image application format (MIAF) | 2019 (1st ed.) and 2025 (2nd ed.) publisher previews only (contents); text not held | `isobmff` | Label-only | `private/specs-verified/de-facto/isobmff/miaf-v3c-identifiers.md` | MIAF brand codes from the MP4 Registration Authority's table; `miaf`, `MiPr`, `MiHB` also in real Apple files dumped by MP4Box and Bento4. Draft-only codes (`MiHD`, `MiHR`, `MiHH`, `MiHX`) are not typed. No MIAF constraint is checked; the branch/constraint code lives in `isobmff::image_brands`, which follows the held ISO/IEC 23008-12:2025 clause 10. |
| ISO/IEC 23090-10 | V3C carriage | 2022 (1st ed.) publisher preview only (contents); text not held | `isobmff` | Label-only | `private/specs-verified/de-facto/isobmff/miaf-v3c-identifiers.md` | V3C codes (`v3nt`, `v3ct`/`v3va`/`v3vg`/`v3vo`, `vvvc`) from the MP4RA tables only (V3C-SYS); no tool, conformance file or real file in the tree. V3C boxes, entries and properties are untyped. |
| ISO/IEC 23001-17 | Uncompressed video in ISOBMFF | 2024 (1st ed.) clause numbers from publisher preview only; text not held; layout single-source on GPAC 26.07 | `isobmff` | Partial | `private/specs-verified/de-facto/isobmff/uncv.md`, `private/specs/publisher-previews/iso_iec_23001-17_2024_ed1_preview.txt` | `uncv`, `cmpd`, `uncC`, `cpal`, `cpat`, `sbpm`, `cloc`, `fpac` parse and rewrite byte-identical against GPAC 26.07 `uncvg` files and `MP4Box -diso` dumps; no second tool or conformance file exists, so every field is single-source and no clause text is claimed. Other 23001-17 boxes are untyped. |
| ISO/IEC 14496-30 | Timed text in ISOBMFF | 2018 (2nd ed.) clause numbers from publisher previews; text not held; layouts evidence-grounded | `transmux`, `isobmff` | Partial | `private/specs-verified/de-facto/isobmff/stpp-wvtt.md`, `private/specs-verified/mpeg/isobmff/previews/iso_iec_14496-30_2018_preview.md` | `stpp`/`wvtt` with `vttC`, `vttc`, `vtte`, `vtta`, `payl`, `sttg`, `iden` verified against MPEG conformance files (`16_vtt.mp4`, `19_ttml.mp4` with their GPAC dump) and GPAC 26.07 output and `MP4Box -diso`; `vlab` single-source (conformance syntax only), carried opaque. No clause's text is claimed. |
| ISO/IEC 18181-2 | JPEG XL file format (container boxes) | text not held; layouts from libjxl (BSD-3-Clause) and files written by `cjxl` 0.12.0, one project for reader and writer | `isobmff` | Partial | `private/specs-verified/jpeg-xl/isobmff/jxl-container-evidence.md` | `JXL `, `jxll`, `jxlc`, `jxlp` (with codestream reassembly that reports missing, duplicate and out-of-order parts), `jxli` (carried as read, no timing derived), `jbrd`, `brob` and `Exif` typed; the codestream, the Brotli stream and `jbrd` data stay opaque. `jhgm` (one source, no real file), `jumb` and `jxpl` are untyped. |
| Google CAMM (Camera Motion Metadata) | Camera motion track, `camm` sample entry and packet types 0 to 7 | web page last updated 2025-08-28, no edition number | `isobmff` | Full | `private/specs-verified/google/isobmff/camm-2025-08-28.md` | Types 2, 3, 5, 6 and 7 verified against a track written by `mapillary_tools` 0.15.2 (BSD-2-Clause); types 0, 1 and 4 have no installed writer and rest on the page alone. `gps_fix_type` has no stated width on the page and is read as a signed 32-bit integer after that writer (one project for writer and reader). |
| Rec. ITU-T T.815 \| ISO/IEC 15444-16 | JPEG 2000 in HEIF and ISOBMFF: `j2kH`, `j2kL`, `j2kP`, `j2ki`, the `j2k1` item type, brands `j2ki`/`j2is` | T.815 (06/2021), the second edition; the third (03/2025) is in force and not held | `isobmff` | Partial | `private/specs-verified/itu/isobmff/itu-t-t815-2021-06.md` | The 2021 edition only. Read from files libheif 1.23.1 wrote through OpenJPEG 2.5.4 (a `j2k1` item and a `j2ki` sequence); `j2kL`, `j2kP`, `cmap`/`pclr` in `j2kH` and `lsel` rest on hand-built values. The codestream is not decoded and the item data is not typed (libheif writes a bare codestream where 6.2 says a `jp2c` box). |
| ISO/IEC 14496-1 / -3 | MPEG-4 systems ES descriptor / AAC | edition unverified | `transmux` | Partial | `private/specs-verified/mpeg/transmux/codec/es-descriptor-14496-1.md`, `heaac-asc.md` | `esds`, AudioSpecificConfig incl. SBR/PS. |
| ISO/IEC 13818-7 | MPEG-2 AAC (ADTS) | 2004 | `transmux`, `container-probe` | Partial | `private/specs-verified/mpeg/transmux/codec/adts-error-check.md` | ADTS framing. |
| ISO/IEC 23000-19:2024 (3rd ed.) and Amd 1:2024 (LCEVC) | CMAF | text not held; publisher previews only (`private/specs-verified/mpeg/isobmff/previews/`: contents list and clause map, Amd 1:2024 Annex O start, withdrawn 2nd-ed. Amd 1:2021) | `transmux`, `isobmff` | Partial | `private/specs-verified/de-facto/isobmff/cmaf.md` | CMAF mux and structural validator, grounded on evidence: accepted by Apple `mediastreamvalidator`, read back by GPAC, Bento4 and FFmpeg. No clause is claimed; brand codes from MP4RA. |
| CTA-5001-E (WAVE content specification, 2022) | CMAF brand roles, prepended boxes, splice rules | 2022 (final, free from cta.tech) | `isobmff`, `transmux` | Reference | `private/specs-verified/cta/cta-5001-e-wave-content-spec.md` | Names the brand of each CMAF media profile; the held source for those roles. |
| ISO/IEC 23009-1 | MPEG-DASH (MPD, `emsg`) | 2026 (6th ed.) | `broadcast-dash`, `dash-runtime`, `transmux`, `isobmff`, `timed-metadata`, `media-doctor`, `multimux` | Partial | `private/specs-verified/dash/23009-1-2026/`, `private/specs-verified/mpeg/mp4-emsg/emsg.md` | MPD write (and validation in `media-doctor`); `emsg` v0/v1 Full. |
| ISO/IEC 23001-7 | Common Encryption (CENC) | edition unverified; base text not held | `transmux`, `isobmff`, `broadcast-core`, `broadcast-hls` | Partial | `private/specs-verified/de-facto/isobmff/cenc.md` | Followed from held pages: the `seig` entry, multi-IV auxiliary information, version 1 `senc` and `ienc` (ISO/IEC 23001-7:2016/Amd 1:2019, first 11 pages). From published free documents: `pssh` version 1 and the Common SystemID (W3C Note, 2026-06-04); AV1 subsample rules (AV1 ISOBMFF binding 1.3.0 section 4). Verified against MPEG conformance files, Bento4 and GPAC (FFmpeg where it reads the form): `tenc`, `senc` version 0, `saiz`/`saio`, `pssh`, and the cipher rules of `cenc`, `cens`, `cbc1`, `cbcs`. `sve1` and `iaux` untyped. Scheme identity in `broadcast-core`. |
| ISO/IEC 23008-3 | MPEG-H 3D Audio | 2022/2026 clause numbers from previews; text not held; record layout evidence-grounded | `transmux`, `isobmff` | Partial | `private/specs-verified/de-facto/isobmff/mpegh-mhac.md`, `private/specs-verified/mpeg/transmux/codec/mpegh-mhaC.md` | `mhaC` record and `mha1`/`mha2`/`mhm1`/`mhm2` entries verified against the Fraunhofer/DASH-IF fMP4 and GPAC 26.07 `MP4Box -diso`; TS carriage; no audio decoding. `mhaD`/`mhaP`/`maeI`/`maeM` untyped. |
| ITU-T H.264 / H.265 / H.266 / H.262 | AVC / HEVC / VVC / MPEG-2 video | H.264 (08/2024), H.265 (01/2026), H.266 (01/2026), H.262 (1995) | `transmux` | Partial | `private/specs-verified/mpeg/transmux/codec/` | Parameter-set and SEI fields needed for container signalling only. Samples are never decoded. |
| ITU-R BS.1770 | Loudness measurement | BS.1770-5 (11/2023) | `broadcast-loudness` | Full | `private/specs-verified/loudness/broadcast-loudness/bs1770-algorithm.md` | K-weighting at any sample rate, gating, true peak. |

## SCTE, CTA and ATSC

| Standard | Title | Edition implemented | Crate(s) | Status | Transcription | Notes |
|---|---|---|---|---|---|---|
| ANSI/SCTE 35 | Digital Program Insertion cueing | 2023r1 | `scte35-splice` (and consumers `timed-metadata`, `ssai-runtime`, `playout-runtime`, `media-doctor`, `compliance-probe`) | Full | `private/specs-verified/scte/scte35-splice/` | All splice commands and descriptors. |
| ANSI/SCTE 104 | Automation to compression API | 2023 | `scte104` | Full (messages + operations) | `private/specs-verified/scte/scte104/ansi_scte_104/` | |
| ANSI/SCTE 214-1 | SCTE 35 in DASH (`emsg`) | 2024, `private/specs-verified/scte/dash/scte-214-1-2024.md` | `timed-metadata`, `isobmff`, `transmux`, `hls-runtime` | Partial | — | §7.7.1 inband events, §7.7.3 `emsg` carriage, scheme `urn:scte:scte35:2013:bin`; the 214-3 2015 rules moved here. |
| ANSI/CTA-608-E | Line 21 data services | S-2019 | `cc-data` (`decode`), `caption-convert`, `timed-metadata` | Partial | `private/specs-verified/captions/cc-data/decode/cea608-decode.md` | Byte-pair decode model. |
| ANSI/CTA-708-E | DTV closed captioning | S-2023 | `cc-data` (`decode`), `caption-convert`, `timed-metadata` | Partial | `private/specs-verified/captions/cc-data/decode/cea708-decode.md` | Service-block decode model. |
| ATSC A/53 Part 4 | MPEG-2 video system characteristics (caption carriage) | 2009 | `transmux`, `cc-data` | Partial | `private/specs-verified/mpeg/transmux/codec/a53-caption-sei.md` | `GA94` user data / SEI extraction. |
| ATSC A/342-3 | MPEG-H system | A/342-3:2025-10 (17 October 2025), vendored | `transmux` | Reference | `private/specs-verified/mpeg/transmux/codec/mpegh-atsc-a342-3.md` | |
| ATSC A/331 | Signaling, delivery, synchronization and error protection | A/331:2026-04 (14 April 2026) vendored; `atsc3-route` code cites A/331:2025-06 | `atsc3-route` | Partial (archived) | `private/specs-verified/atsc/atsc3/` | LLS envelope and SLT; ROUTE header-extension constants, FEC payload IDs, codepoints. ATSC 3.0 work is abandoned. |
| ATSC A/321 | System discovery and signaling (bootstrap) | 2026-06 | — | Not implemented | `private/specs-verified/atsc/atsc3/a321-bootstrap.md` | Transcription only. |

## SMPTE, AES, EBU, VSF and Dolby

| Standard | Title | Edition implemented | Crate(s) | Status | Transcription | Notes |
|---|---|---|---|---|---|---|
| SMPTE ST 291-1 | Ancillary data packet and space formatting | 2011 | `st291` | Full (packet) | `private/specs-verified/smpte/st291/anc_packet_291.md` | |
| SMPTE ST 2038 | ANC data in MPEG-2 TS | 2021 | `st291` (`ts`) | Full | `private/specs-verified/smpte/st291/st_2038.md` | |
| SMPTE ST 2110-40 / RFC 8331 | ANC data over RTP | ST 2110-40:2023 / RFC 8331 (2018) | `st291` (`rtp`) | Full | `private/specs-verified/smpte/st291/anc_rtp_8331.md` | |
| SMPTE ST 2110-20 / RFC 4175 | Uncompressed active video over RTP | ST 2110-20:2022 / RFC 4175 (2005) | `rtp-packet` (`payload::st2110_20`) | Implemented | `private/specs-verified/smpte/st2110/st2110-20-video.md` | Payload header, pgroups, GPM/BPM, `a=fmtp`. Oracles: ffmpeg's RFC 4175 sender (no permissive capture exists) and tshark's dissector; 4:2:0, interlace/PsF and Key are checked against the spec tables only. |
| SMPTE ST 2110-30 / RFC 3190 | PCM audio over RTP | ST 2110-30:2025 / RFC 3190 (2002) | `rtp-packet` (`payload::st2110_30`) | Implemented | `private/specs-verified/smpte/st2110/st2110-30-audio.md` | L16/L24 framing, conformance levels, `channel-order`. AES67 is not held. |
| SMPTE ST 2110-10 / -21 | System timing; traffic shaping | 2022 | — | Not implemented | `private/specs-verified/smpte/st2110/` | Transcriptions held; no code. |
| SMPTE ST 2110-31 | AES3 transparent transport | 2022 | — | Reference | — | Context for `st337` over RTP. |
| SMPTE ST 12-1 | Time and control code (LTC) | 2014 §9 | `st12-1` | Full (codeword) | `private/specs-verified/smpte/st12-1/st12-1.md` | ST 12-2 / 12-3 vendored for context only. |
| SMPTE ST 337 | Non-PCM audio and data in AES3 | 2015 | `st337` | Full (burst framing; payload opaque) | `private/specs-verified/smpte/st337/st337.md` | |
| SMPTE ST 377-1 | MXF file format | 2019 | `st377-1`, `container-probe` | Partial | `private/specs-verified/smpte/st377-1/st377-1.md` | Backbone (KLV, partitions, primer, structural metadata, RIP). Essence mappings and DM plug-ins out of scope. |
| SMPTE ST 336 | KLV data encoding | 2017 | `st377-1`, `broadcast-common`, `transmux` | Partial | — | KLV framing (`broadcast_common::klv`); RFC 6597 carriage over RTP in `transmux`. |
| SMPTE ST 378 | MXF Operational Pattern 1a | 378M-2004 | `st377-1` | Partial | `private/specs-verified/smpte/st377-1/st378-op1a.md` | |
| SMPTE ST 2022-6 | HBRMT (SDI over IP) | 2012 | `st2022` | Full (payload header) | `private/specs-verified/smpte/st2022/st2022-6-framing.md` | |
| SMPTE ST 2022-7 | Seamless protection switching | ST 2022-7:2019 (revision of ST 2022-7:2013), vendored | `st2022` (`seamless`), `media-plane` (`MergePolicy::Hitless2022_7`) | Full for reception (§4, §6, §7 Table 1, Annex A) | `private/specs-verified/smpte/st2022/st2022-7-hitless.md` | No public capture; tested on two paths derived from a real RTP stream |
| SMPTE RDD 29 | Dolby Atmos bitstream | 2019 | `rdd29` | Partial | `private/specs-verified/smpte/rdd29/rdd29.md` | Frame/element framing, bed and object definitions, audio data DLC. |
| EBU R 128 | Loudness normalisation | November 2023 | `broadcast-loudness` | Full | `private/specs-verified/loudness/broadcast-loudness/r128-targets.md` | |
| EBU Tech 3341 | Loudness metering (EBU Mode) | November 2023 | `broadcast-loudness` | Full | `private/specs-verified/loudness/broadcast-loudness/r128-metering.md` | Compliance signals are the test gate. |
| EBU Tech 3342 | Loudness range | November 2023 | `broadcast-loudness` | Full | `private/specs-verified/loudness/broadcast-loudness/tech3342-lra.md` | |
| VSF TR-06-1 | RIST Simple Profile | 2020 | `rist-runtime` | Partial | `private/specs-verified/vsf/rist-runtime/tr-06-1-simple-profile.md` | RTCP messages and ARQ engine; no socket layer. |
| VSF TR-06-2 | RIST Main Profile | 2024 | `rist-runtime` (`tunnel`) | Partial | `private/specs-verified/vsf/rist-runtime/tr-06-2-main-profile-full.md`, `private/specs-verified/vsf/rist-runtime/tr-06-2-main-profile-timing.md` | GRE header (§5.1), VSF EtherType and packets (§5.2), Reduced Overhead and full-datagram modes (§5.3), keep-alive, timeout and disconnect (§5.6.2 to §5.6.5), Pre-Shared Key AES-CTR with PBKDF2 (§7.1 to §7.4, §7.6, feature `psk`) and a sans-IO tunnel endpoint. Not implemented: DTLS (§6), EAP-SRP (§7.5, Annex D), the JSON negotiation and Reconnect of the keep-alive (§5.6.4, §5.6.6), GRE-level reordering (§5.5) and null-packet deletion (§8). Checked against librist 0.2.18 captures. |
| MISB ST 0601 | UAS datalink local set | 0601.19 (02 March 2023) | `transmux` (`motion-imagery-metadata` feature) | Partial | `private/specs-verified/misc/misb/st0601-tag-table.md` | Typed reads through the optional `motion-imagery-metadata` crate: `Sample::misb()` and `media-doctor`'s payload plug-in. No encoder. |

## IETF

| Standard | Title | Edition implemented | Crate(s) | Status | Transcription | Notes |
|---|---|---|---|---|---|---|
| RFC 3550 | RTP / RTCP | RFC | `rtp-packet` (§5, and §6 in its `rtcp` module), `transmux`, `dvb-stream`, `webrtc-runtime`, `multimux` | Full | `private/specs-verified/rtp/rtp-packet/rtp-header.md`, `private/specs-verified/rtp/rtcp-packet/rtcp.md` | |
| RFC 8285 | RTP header-extension multiplexing | RFC | `rtp-packet` (`rfc8285`) | Full | `private/specs-verified/rtp/rtp-packet/rfc8285_header_ext.md` | |
| RFC 4585 | RTCP feedback (Generic NACK) | RFC, §6.2.1 | `rist-runtime` | Partial | — | Generic NACK only. |
| RFC 6184 / RFC 3640 | RTP payload for H.264 / MPEG-4 AAC | RFC | `transmux`, `multimux` | Partial | `private/specs-verified/mpeg/transmux/rtp/rtp-payload-formats.md` | |
| RFC 7798 | RTP payload for H.265/HEVC | RFC | `rtp-packet`, `transmux`, `broadcast-client`, `multimux` | Partial | `private/specs-verified/rtp/hevc-rtp/rfc7798-extract.md` | Single, AP, FU and PACI packets, `a=fmtp` sprop-vps/sps/pps → `hvcC`, or in-band parameter sets. Not supported: decoding order numbers (`sprop-max-don-diff` > 0) and `tx-mode` MRST/MRMT, which the client refuses by name; the TSCI extension is not interpreted. |
| RFC 4566 / RFC 8866 | SDP | RFC | `transmux`, `webrtc-runtime`, `multimux` | Reference | — | Built and parsed through the `sdp-types` crate, not hand-rolled. |
| RFC 2326 | RTSP 1.0 | RFC | `rtsp-runtime` | Partial | `private/specs-verified/rtp/rtsp-runtime/` | Client and server state machines (Appendix A), Transport/Session headers, interleaving, auth. Message codec via `rtsp-types`. |
| RFC 7826 | RTSP 2.0 | RFC | `rtsp-runtime` (feature `rtsp2`) | Partial | `private/specs-verified/rtp/rtsp2/` | Client and server engines and typed header values (§4, §10, §12, §13, §17, §18, §20, App. B); requests of a server to its client are neither sent nor served, and the server does not expire sessions yet. SRTP profiles and MIKEY (App. C.1.4) are out of scope. |
| RFC 7235 / RFC 7616 / RFC 2617 / RFC 6750 | HTTP auth: framework, Digest, Basic/Digest (legacy), Bearer | RFC | `broadcast-auth` | Partial | `private/specs-verified/rtp/rtsp-runtime/auth.md` | Basic and Digest via `http-auth`; Bearer; a reverse-proxy `forwarded` scheme. |
| RFC 8216 / draft-pantos-hls-rfc8216bis | HTTP Live Streaming | RFC 8216 and draft -22 | `broadcast-hls`, `hls-runtime`, `transmux`, `timed-metadata`, `ssai-runtime`, `media-doctor` | Partial | `private/specs-verified/hls/` | Playlist syntax incl. LL-HLS, I-frames, interstitials (Appendix D). Known gaps are listed in the `broadcast-hls` crate docs. |
| RFC 9725 | WHIP | RFC | `webrtc-runtime`, `multimux` | Full (signalling) | `private/specs-verified/ietf/webrtc-runtime/whip-rfc9725.md` | |
| draft-ietf-wish-whep | WHEP | draft -04 | `webrtc-runtime`, `multimux` | Full (signalling, per the draft) | `private/specs-verified/ietf/webrtc-runtime/whep-draft-04.md` | |
| RFC 8445 / 8489 / 5764 / 3711 / 5761 | ICE, STUN, DTLS-SRTP, SRTP, RTCP mux | RFC | `webrtc-runtime` (`media`) | Reference | `private/specs-verified/ietf/webrtc-runtime/` | Implemented by the external `rtc-*` crates; transcribed for review. |
| draft-sharabayko-srt | Secure Reliable Transport | draft -01 | `srt-runtime` | Partial | `private/specs-verified/ietf/specs/ietf_draft_sharabayko_srt_01.txt`, `private/specs-verified/rules/srt-*.md` | Packets, HSv5 handshake, ARQ, TSBPD, LiveCC/FileCC, encryption. |
| RFC 4326 / RFC 5163 | ULE and its extension headers | RFC | `ule` | Full | `private/specs-verified/dvb/ule/` | |
| RFC 5651 / 5775 / 6726 / 5740 | LCT / ALC / FLUTE / NORM | RFC | `rmt-flute`, `atsc3-route` | Partial | `private/specs-verified/ietf/rmt-flute/` | Header and packet formats; FDT XML is not parsed. |
| RFC 5052 / RFC 6330 | FEC building block / RaptorQ | RFC | `rmt-flute`, `atsc3-route` | Partial | `private/specs-verified/ietf/rmt-flute/fec.md` | FEC payload IDs and OTI only; no FEC encoding or decoding. |
| RFC 8794 / RFC 9559 | EBML / Matroska | RFC | `broadcast-matroska`, `transmux`, `container-probe` | Partial | `private/specs-verified/mpeg/transmux/webm/ebml-matroska.md` | WebM demux/mux. |

## W3C, Adobe, Microsoft, DASH-IF and Apple

| Standard | Title | Edition implemented | Crate(s) | Status | Transcription | Notes |
|---|---|---|---|---|---|---|
| W3C TTML2 | Timed Text Markup Language 2 | REC 2018-11-08 | `ttml-subtitle` | Partial | `private/specs-verified/w3c/ttml-subtitle/ttml2-syntax.md` | Element tree, style properties, time expressions. |
| W3C IMSC 1.1 | TTML profiles for subtitles and captions | REC 2018-11-08 (edited 2020-04-27) | `ttml-subtitle`, `caption-convert` | Full (profile validation) | `private/specs-verified/w3c/ttml-subtitle/imsc11-profiles.md` | |
| W3C WebVTT | Web Video Text Tracks | edition unverified | `caption-convert`, `transmux` | Partial | — | Writer and WebVTT<->SRT. |
| Adobe RTMP 1.0 + AMF0 | Real-Time Messaging Protocol | Dec 2012 | `rtmp-runtime`, `transmux` | Partial | `private/specs-verified/rtmp/rtmp-runtime/rtmp.md`, `private/specs-verified/mpeg/transmux/rtmp/rtmp.md` | Publish/ingest only. |
| Adobe FLV | Flash Video file format | v10.1 Annex E | `transmux`, `container-probe` | Partial | `private/specs-verified/mpeg/transmux/codec/flv.md` | |
| Microsoft MS-SSTR | Smooth Streaming protocol | revision 11.0 (19 Nov 2024) per the vendored copy's revision summary | `transmux`, `multimux` | Partial | `private/specs-verified/mpeg/transmux/smooth/ms-sstr.md` | Manifest and fragments; PlayReady header via `private/specs-verified/mpeg/transmux/drm/public-notes/pssh.md`. |
| DASH-IF IOP Part 10 | Events and timed metadata | V5.0.0 (2023-01) | `isobmff` | Reference | `private/specs-verified/mpeg/mp4-emsg/emsg.md` | |
| DASH-IF CPIX / ETSI TS 103 799 | Content protection information exchange | 2.3 (DASH-IF); ETSI TS 103 799 V1.1.1 | `broadcast-cpix` | Partial | `private/specs-verified/dash/cpix/cpix-2.3-dashif.md`, `private/specs-verified/dash/cpix/cpix-2.3-key-data-structure.md` | The six CPIX lists, a bounded reader, a canonical writer and AES-256-CBC/HMAC-SHA512 content-key decryption. `ds:Signature` is recorded and never verified or emitted. |
| Apple HLS SAMPLE-AES | MPEG-2 stream encryption for HLS | version unverified | `transmux`, `broadcast-hls` | Partial | `private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` | |
| AOMedia AV1-ISOBMFF, VP Codec ISO Media File Format Binding (VP8, VP9), Opus/FLAC-in-ISOBMFF | Codec bindings in ISOBMFF | as published (free) | `transmux` | Partial | `private/specs-verified/mpeg/transmux/codec/` | Sample entries and config records only. |

## Chinese broadcast and AVS standards

The PDFs, their Markdown and the notes on editions and on discrepancies between
sources are in the private repository.

| Standard | Title | Edition implemented | Crate(s) | Status | Transcription | Notes |
|---|---|---|---|---|---|---|
| T/AI 109.6 | AVS3 intelligent media format (video system layer) | 2022 | `dvb-si`, `mpeg-pes`, `transmux` | Partial | private | `AVS3_video_descriptor` (tag 0xD1), `stream_type` 0xD4, PES `stream_id` 0xFD / extension 0x41-0x42. |
| T/AI 109.7 | AVS3 audio encapsulation and transport | 2024 | `dvb-si`, `mpeg-pes`, `rtp-packet` (`av3a`), `transmux` | Partial | private | `AVS3_audio_descriptor` (0xD2), `AVS2_audio_descriptor` (0xD3), `stream_type` 0xD5, AV3A-AATF RTP payload (§10.1). |
| T/AI 109.3 | AVS3 immersive audio (Audio Vivid) | 2023 | `rtp-packet` (`av3a`), `transmux` | Partial | private | AATF frame header (Annex A) only; no audio decoding. |
| T/AI 109.2 / GY/T 368 | AVS3 video coding | 2021 / 2023 | `transmux`, `dvb-si` | Partial | private | Sequence-header fields used for signalling. |
| GY/T 420 | UHD A/V stream encapsulation and network transmission | 2025 | `dvb-si`, `transmux` | Partial | private | AVS2/AVS3 video descriptors; AVS2, AVS3 and Audio Vivid in ISOBMFF (Annex A.2-A.4). |
| GY/T 299.1 | AVS2 video | 2016 | `dvb-si` | Reference | private | Field semantics for `AVS2_video_descriptor`. |
| T/UWA 012.2 | UHD system layer (TS encapsulation) | 2023 | `dvb-si` | Full (AVS3 video descriptor) | private | The older AVS3 video descriptor (tag 0x3E). |
| T/UWA 005.1 / 005.2-1 (HDR Vivid) | HDR Vivid metadata | 2022 / 2026 | `dvb-si` | Label-only | private | Component-type labels only; the metadata itself is not parsed. |
| GY/T 270 | DTV closed caption system | 2013 | `dvb-si` | Full (caption service descriptor) | private | China `caption_service_descriptor` (tag 0x86). |
| GY/T 422 | TV multi-audio transmission | 2025 | `dvb-si` | Full (audio preselection descriptor) | private | The Chinese subset of the audio preselection descriptor. |
| GY/T 282 / GY/T 377 / GY/T 379 | Loudness requirements | 2014 / 2023 / 2023 | `broadcast-loudness` | Partial | private | Target profiles and monitoring helpers on top of BS.1770. |
