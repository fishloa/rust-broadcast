# Standards matrix

What you can use of each standard, in which crate, whether you can read it, write
it or both, and what is still missing. "nothing" in the last column means every
field or rule of the part named in the row is there. Each crate's own page says
more; [CRATES.md](CRATES.md) lists the crates. The columns are explained in the
[documentation standard](DOC-STANDARD.md#standards-tables).

By design, everywhere: no decoding or encoding of pictures and sound, no radio
modulation, no licence servers. When you change what a crate covers, change its row
here in the same pull request.

## ETSI / DVB

| Standard and edition | Crate(s) | What you can use | Read / write | Still missing |
|---|---|---|---|---|
| ETSI EN 300 468 V1.20.1, DVB Service Information | `dvb-si` | All SI tables, all DVB descriptors and extension descriptors with the contents of linkage and data broadcast, text (Annex A) | both | none known (not compared with the text) |
| ETSI EN 300 743 V1.6.1 | `dvb-subtitle`, `broadcast-subtitle` | PES data field and every segment (page, region, CLUT, object data, display definition, disparity, alternative CLUT, end of display set, stuffing); the decoder to RGBA regions and timed events | both (decoder: read; `broadcast-subtitle`: convert) | compressed progressive pixel data stays bytes in the segment; disparity not applied; character-coded objects are damage in `broadcast-subtitle` |
| ETSI EN 300 706 V1.2.1 | `dvb-vbi`, `caption-convert` | Level 1 subtitle pages: packet structure, Hamming 8/4, parity, page header, spacing attributes, national options | read (convert in `caption-convert`) | X/26 enhancement packets, level 1.5 and above; English national option only in `caption-convert` |
| ETSI TS 102 006 V1.4.1, System Software Update | `dvb-si` | UNT section with its descriptors, the update selector of the data broadcast id descriptor, linkage types 0x09 and 0x0A | both | none known (not compared with the text) |
| ETSI TS 102 809 V1.3.1, interactive applications (HbbTV) | `dvb-si` | AIT and its descriptors, protection message, application signalling and service identifier descriptors, the selectors of `data_broadcast_id` 0x00F0 to 0x00F2 | both | none known (not compared with the text) |
| ETSI TS 102 796 V1.7.1, HbbTV | `dvb-si` | The selector of `data_broadcast_id` 0x0123 | both | the rest of the standard is for receivers |
| ETSI TS 102 323 V1.4.1, TV-Anytime carriage | `dvb-si` | RCT, CIT, RNT and container sections, default authority, related content, TVA id and content identifier descriptors | both | none known (not compared with the text) |
| ETSI TS 102 772 V1.1.1, MPE inter-burst FEC | `dvb-si` | MPE-IFEC section | both | none known (not compared with the text) |
| ETSI TS 102 727 V1.1.1, MHP | `dvb-si` | DVB-J application and location descriptors, XAIT location and PID descriptors | both | the DVB-HTML application descriptor, kept as bytes |
| ETSI TS 102 825-9 V1.2.1, content protection (CPCM) | `dvb-si` | The CPCM delivery signalling descriptor | both | none known (not compared with the text) |
| ETSI TS 102 366 V1.4.1, AC-3 and E-AC-3 | `broadcast-bitstream`, `dvb-si`, `transmux`, `isobmff` | Frame headers with dialogue level and downmix levels, cutting into frames | read | Atmos extension, programme mixing metadata |
| ETSI TS 102 366 V1.4.1, AC-3 and E-AC-3 | `broadcast-bitstream`, `dvb-si`, `transmux`, `isobmff` | The descriptors, the `dac3` and `dec3` boxes, carriage in TS and MP4 | both | none known (not compared with the text) |
| ETSI TS 102 114 V1.6.1, DTS | `broadcast-bitstream`, `transmux`, `isobmff` | Core frame header and cutting into frames | read | DTS-HD extension substreams |
| ETSI TS 102 773 V1.4.1 (T2-MI) | `dvb-t2mi` | Packet header and CRC-32, all 12 packet types, finding T2-MI in a Transport Stream, inner stream recovery | both (TS finding and recovery read) | the data they carry (baseband frames, I/Q, cells, FEF data) stays bytes |
| ETSI EN 301 192 V1.7.1, data broadcasting | `dvb-si` | MPE, MPE-FEC and INT sections, time slicing and ECM repetition rate descriptors, data carousel descriptors, linkage types 0x0B and 0x0C, the selectors for encapsulation, carousels and IP/MAC notification | both | none known (not compared with the text) |
| ETSI EN 301 775 V1.2.1 | `dvb-vbi` | §4 PES data field with teletext, inverted teletext, VPS, WSS, closed captioning and monochrome sample data units | both | fields inside the VPS and WSS blocks; the closed captioning block is not decoded |
| ETSI TR 101 202 V1.2.1, data broadcasting guidelines | `dvb-si` | The DVB profile of the data and object carousel | both | none known (not compared with the text) |
| ETSI TS 101 162, DVB identifiers (registry data from TSDuck, no edition) | `dvb-si` | The names of CA system ids and private data specifiers | read | names of the other identifiers |
| ETSI TR 101 211 V1.9.1, SI guidelines | `dvb-si`, `dvb-conformance` | The repetition rates of the tables, the meaning of the running status | check | none known (not compared with the text) |
| ETSI TS 101 191 V1.4.1 | `dvb-t2mi` | The individual addressing functions (Tables 7 to 13); by design without the MIP and the rest of SFN synchronisation | both | none known (not compared with the text) |
| ETSI TR 101 290 V1.4.1 (2020-06) | `dvb-conformance`, `compliance-probe`, `media-doctor` | Priority 1 (1.1 to 1.6), priority 2 (2.1, 2.2, 2.3a, 2.3b, 2.5, 2.6), priority 3 tables (3.1, 3.2, 3.4 to 3.8); 3.1.b and 3.5.b proved on hand-built streams only | check (`compliance-probe`: measure) | none known (not compared with the text) |
| ETSI TR 101 290 V1.4.1 | `dvb-conformance` | Buffer indicators 3.3, 3.9, 3.10 from a transport stream buffer model | check | by default overflow of the system buffer only; main buffers of one program only on request; 3.9 never fires through the monitor; 3.10 uses the H.222.0 limit for H.264 and later; level tables are the caller's |
| ETSI TR 101 290 V1.4.1 | `dvb-conformance` | PCR accuracy error 2.4 | check | not emitted (needs wire timing to +/-500 ns) |
| ETSI TR 101 211 V1.9.1 §4.4 | `dvb-conformance` | Minimum section gap and maximum repetition intervals | check | none known (not compared with the text) |
| ETSI TS 101 699 V1.1.1 | `dvb-ci` | All its resource objects, dispatched by resource identifier | both | CA-specific data and DSM-CC download messages stay bytes; the runtime serves none |
| ETSI TS 101 154 V2.6.1 (`cc-data`) and V2.10.1, audio and video coding in DVB | `cc-data` | `cc_data()` (Table B.9): caption triplets and the 608 and 708 split | both | none known (not compared with the text) |
| ETSI TS 101 154 V2.10.1, audio and video coding in DVB | `broadcast-bitstream`, `dvb-si`, `mpeg-pes`, `ts-remux`, `transmux` | AFD and bar data; stream type names; PCR and PSI repetition limits; MHAS packets | read | writing AFD and bar data |
| ETSI EN 303 560 V1.1.1, TTML subtitling | `dvb-si` | TTML subtitling descriptor, downloadable font table, linkage type 0x20 (the documents themselves: `ttml-subtitle`) | both | none known (not compared with the text) |
| ETSI TS 103 876 V1.1.1, DVB Native IP | `dvb-si` | Linkage type 0x21 with its bootstrap data | both | the rest of the standard |
| ETSI EN 302 307-1 V1.4.1 (DVB-S2), ETSI EN 302 755 V1.4.1 (DVB-T2) | `dvb-bbframe` | The 10-byte BBHEADER and its CRC-8; ISSY (short and long); Transport Stream user packets of Normal and High Efficiency Mode | both (ISSY read only; user packets read only) | writing ISSY; High Efficiency Mode frames with null-packet deletion yield no packets |
| ETSI EN 302 307-2 V1.4.1 (DVB-S2X) | `dvb-bbframe` | The shared BBHEADER | both | S2X-specific content (MODCOD tables, constellations, very low SNR frames); header semantics not checked against the text |
| ETSI EN 302 755 V1.4.1 §7.2 | `dvb-t2mi` | L1-pre and L1-post signalling in the L1-current and L1-future packets | both | L1-post extension block contents, kept as bytes |
| CENELEC EN 50221 (February 1997) | `dvb-ci`, `dvb-ci-runtime` | Transport, session and all application layer APDUs (`dvb-ci`); host side transport, sessions and the Resource Manager, Application Information, CA Support, Date-Time and MMI resources (`dvb-ci-runtime`) | both (`dvb-ci`); client and server (`dvb-ci-runtime`) | Host Control is reported, not acted on; Low-Speed Communications not served by the runtime |
| ETSI TS 103 190-1 V1.4.1 and -2 V1.3.1, AC-4 | `broadcast-bitstream`, `dvb-si`, `transmux`, `isobmff` | Sync frames, table of contents, `dac4` record, descriptor, carriage in TS and MP4 | both | the CRC of a written sync frame |
| ETSI TS 103 205 V1.4.1 | `dvb-ci` | Multi-stream, Content Control, Host Control tune, Sample Decryption, CICAM Player, Auxiliary File System, extended `ca_pmt`, LSC v4, URI v3 | both | bodies defined only in CI Plus V1.3; DRM, licence, PIN, key, IV, PMT and service location payloads stay bytes |
| ETSI TS 103 197 V1.5.1 | `dvb-simulcrypt` | The generic message with its TLV parameters; names of the ECMG-SCS, EMMG/PDG-MUX and C(P)SIG-(P)SIG message types, parameter types and error values | both | parameter values are bytes; other interfaces, XML protocols, annex N not there |
| ETSI TS 103 769 V1.2.1 | `dvb-mabr` | Clause 10.2 configuration documents (server and gateway), sessions, transport sessions, component identifiers, reporting destinations | both | the object carousel type rule of 10.2.5 not enforced; Annex A.1 extension points skipped; clause 11 reporting JSON and Annex F not there |
| ETSI TS 103 752-1 V1.2.1, DVB targeted advertising (binary SCTE 35 profile) | `scte35-splice` | `DVB_DAS_descriptor`, compact commands, stream event payload, PPO and DPO profile check | both; check | the reserved bits of the stream event payload are written as ones; the profile rules for `splice_insert` and advertisements; nibble order ambiguity open |
| ETSI TS 103 285 V1.4.1, MPEG-DASH profile for DVB | `transmux`, `dash-runtime`, `multimux` | Packager: the subtitle `AdaptationSet` and timeline resolution; client: `BaseURL@dvb:priority` with rotation after failures | write; client | the rest of the DVB-DASH profile in the packager; `@dvb:weight` and the list of failed service locations in the client |
| ETSI TS 100 289 V1.1.1 (2011-09), scrambling control semantics | `mpeg-ts`, `dvb-csa` | The scrambling control values of the packet header | read | nothing |
| DVB-CSA (CSA2), no public text | `dvb-csa` | Block cipher, stream cipher, chained mode, short payload pass-through; agrees with libdvbcsa 1.1.0 on 18 vectors | both | none known (not compared with the text) |
| NorDig Unified Requirements v3.2.2, logical channels | `dvb-si`, `dvb-tools` | Logical channel descriptors, versions 1 and 2 | both | none known (not compared with the text) |
| EACEM / D-Book, logical channels (text not held, from real captures) | `dvb-si` | Logical channel descriptor (0x83) | both | none known (not compared with the text) |

Not there at all: ETSI TS 102 034 (TS over IP discovery), the CI Plus core
specification (not held). EN 300 472, EN 300 231 (VPS) and EN 300 294 (WSS) are
carried by `dvb-vbi`, their data not taken apart.

## ISO/IEC and ITU-T

| Standard and edition | Crate(s) | What you can use | Read / write | Still missing |
|---|---|---|---|---|
| ISO/IEC 13818-6, DSM-CC (text not held; from ETSI TR 101 202, ARIB STD-B24 and captures) | `dvb-si`, `dvb-ci`, `transmux` | Data and object carousel with module reassembly, NPT reference and stream event descriptors | both | descriptors 0x16, 0x18 and 0x19, kept as bytes |
| ISO/IEC 13818-1 = ITU-T H.222.0 (08/2023), MPEG-2 Systems | `dvb-si`, `mpeg-ts`, `ts-remux`, `transmux` | PSI sections and tables (PAT, PMT, CAT, TSDT) with section framing and reassembly, and the descriptors, MuxCode and MPEG-4 audio configuration included | both | inner fields of the MPEG-4 object descriptor, MPEG-4 text and MPEG-H descriptors and of the metadata, green access unit and MPEG-4 systems sections; three rare sections; all kept as bytes |
| ISO/IEC 13818-1 = ITU-T H.222.0 (08/2023), MPEG-2 Systems | `mpeg-ts`, `ts-fix`, `ts-remux` | TS packet header, adaptation field, PCR, legal duplicates | both | the `af_descriptor()` loop stays bytes; `transport_priority` is read and written beside the header type, not as a field of it |
| ISO/IEC 13818-1 = ITU-T H.222.0 (08/2023), MPEG-2 Systems | `mpeg-pes`, `mpeg-ps`, `transmux` | PES packets with every header field; Program Stream pack, system header and stream map | both | Program Stream directory; the pack header inside a PES extension stays bytes; MPEG-1 streams are refused |
| ISO/IEC 13818-1 = ITU-T H.222.0 (08/2023), MPEG-2 Systems | `dvb-conformance` | Continuity rules, and the buffer model (T-STD) of the system buffer, on request of one program | check | several programs at once, buffer sizes from the stream itself |
| ITU-T H.264 (08/2024), H.265 (01/2026) | `broadcast-bitstream`, `transmux` | NAL units, access units, the main fields of the parameter sets with rates and buffer sizes, slice header facts, picture timing, time code (H.265), HDR10 and HLG messages | read | writing parameter sets; clock timestamps of H.264; slice type of H.265 |
| ITU-T H.266 (01/2026) | `broadcast-bitstream`, `transmux` | NAL units, access units, the main fields of the sequence parameter set with picture rate and colour | read | picture parameter set, slice header, buffer sizes |
| ISO/IEC 14496-12:2026, ISO base media file format | `isobmff`, `transmux`, `container-probe`, `media-doctor`, `hls-runtime`, `broadcast-hls` | Every box type of the registry typed, a streaming reader, progressive and fragmented writers | both | none known (not compared with the text) |
| ISO/IEC 14496-12:2026, sample group descriptions | `isobmff` | `roll`, `prol`, `rash`, `alst`, `rap `, `tele`, `sap `, `stmi`, `drap`, `pasr`, `casg`, `edrp`, `esgh` and `it35` field by field; the `prsl` preselection entity group | both | none known (not compared with the text) |
| ISO/IEC 23009-1:2026 (6th ed.), MPEG-DASH | `broadcast-dash`, `dash-runtime`, `transmux`, `isobmff`, `multimux` | MPD model, write and parse; segment planning, live edge and UTC clock (`dash-runtime`); MPD rendering by the packagers; `emsg` versions 0 and 1 | both; client | The model drops elements it does not know (other namespaces, `Viewpoint`, `Rating`, `SubRepresentation`, `ProgramInformation` and more, listed in `broadcast-dash`'s README); nested segment sequence patterns, `data:` addresses and open-ended ranges are not played; MPD patches |
| ISO/IEC 14496-15:2017, NAL-unit codecs in ISOBMFF | `isobmff`, `transmux`, `media-doctor` | `avcC`, `hvcC`, `vvcC` and their sample entries, `lhvC`, tile and operating-point structures; the sample group entries `avss`, `avll`, `sync`, `tscl`, `tsas`, `stsa`, `lbli`, `linf`, `nalm`, `trif`, `scif`, `mvif`, `scnm`, `dtrt`, `vipr` | both | the 2022 and 2024 editions (not held); `vvcC` and related VVC structures rest on GPAC and FFmpeg output and MPEG conformance files; `aud `, `eob `, `eos `, `pase` are not in the 2017 edition |
| ISO/IEC 23008-12:2025 with Amd 1, HEIF | `isobmff` | Items, properties, derived images, groups, brands, regions, image sequences; an item reader and writer | both | only clauses 6, 7, 8, 10 and 11 |
| AVIF v1.2.0 | `isobmff` | The AV1 item properties and brands on top of HEIF | both | none known (not compared with the text) |
| ISO/IEC 23000-22, MIAF (text not held) | `isobmff` | The names of: The MIAF brand codes | read | MIAF constraints are not checked; draft-only codes (`MiHD`, `MiHR`, `MiHH`, `MiHX`) |
| ISO/IEC 23090-10, V3C carriage (text not held) | `isobmff` | The names of: The V3C codes from the MP4RA tables | read | V3C boxes, entries and properties |
| ISO/IEC 23001-17:2024, uncompressed video (text not held; single source, GPAC 26.07) | `isobmff` | `uncv`, `cmpd`, `uncC`, `cpal`, `cpat`, `sbpm`, `cloc`, `fpac` | both | the other 23001-17 boxes |
| ISO/IEC 14496-30:2018, timed text in ISOBMFF (text not held) | `transmux`, `isobmff` | `stpp` and `wvtt` with `vttC`, `vttc`, `vtte`, `vtta`, `payl`, `sttg`, `iden` | both | `vlab` (kept as bytes, one source) |
| ISO/IEC 18181-2, JPEG XL container (text not held; libjxl and `cjxl` 0.12.0) | `isobmff` | `JXL `, `jxll`, `jxlc`, `jxlp` with reassembly, `jxli`, `jbrd`, `brob`, `Exif` | both | `jhgm`, `jumb`, `jxpl`; the codestream stays bytes |
| Google CAMM, page of 2025-08-28 | `isobmff` | The `camm` entry and packet types 0 to 7 | both | types 0, 1 and 4 rest on the page alone |
| ITU-T T.815 (06/2021), JPEG 2000 in HEIF and ISOBMFF | `isobmff` | `j2kH`, `j2kL`, `j2kP`, `j2ki`, the `j2k1` item, brands `j2ki` and `j2is` | both | the 03/2025 edition (not held); some boxes rest on hand-built values |
| ISO/IEC 14496-1:2010, MPEG-4 Systems | `isobmff`, `transmux` | The elementary stream descriptor in `esds` | both | the object descriptor of a TS, kept as bytes by `dvb-si` |
| ISO/IEC 13818-7:2004, AAC in ADTS | `broadcast-bitstream`, `transmux`, `container-probe` | ADTS header and cutting into frames | both | checking and writing the CRC |
| ISO/IEC 23000-19, CMAF (text not held, previews only) | `transmux`, `isobmff` | CMAF fMP4 muxing and the structural validator, accepted by Apple `mediastreamvalidator` | both | no clause is claimed |
| ISO/IEC 23001-7, Common Encryption (base text not held) | `transmux`, `isobmff`, `broadcast-core`, `broadcast-hls` | Box syntax (`senc`, `saiz`, `saio`, `tenc`, `pssh`, `seig`, `ienc`); the four schemes `cenc`, `cens`, `cbc1`, `cbcs`, single key, and multi-key `cenc` and `cbcs` | both; decrypt and encrypt | multi-key `cens` and `cbc1`, `cbc1` with an 8-byte IV, `sve1`, an OBU-aware AV1 subsample map |
| ISO/IEC 23008-3, MPEG-H 3D Audio (text not held) | `transmux`, `isobmff` | The `mhaC` record, `mha1`, `mha2`, `mhm1`, `mhm2` entries, TS carriage | both | `mhaD`, `mhaP`, `maeI`, `maeM` |
| ITU-T H.262 (07/1995), MPEG-2 video | `broadcast-bitstream`, `transmux` | Size, aspect ratio, frame rate, profile and level, colour, field order, time code, user data | read | bit rate and buffer size, writing headers |
| ITU-R BS.1770-5 (11/2023), loudness measurement | `broadcast-loudness` | K-weighting at any rate, gating, true peak | measure | channel weights beyond 5.1 are the caller's |
| AV1 bitstream specification 1.0.0 with Errata 1 | `broadcast-bitstream`, `transmux` | OBU headers | both | none known (not compared with the text) |
| AV1 bitstream specification 1.0.0 with Errata 1 | `broadcast-bitstream`, `transmux` | Sequence and frame header facts, tile positions, HDR10 and T.35 metadata | read | film grain and filter values, scalability and time code metadata |
| VP9 bitstream specification v0.6 | `broadcast-bitstream`, `transmux` | Frame header | read | writing it |
| VP9 bitstream specification v0.6 | `broadcast-bitstream`, `transmux` | Superframe index | both | none known (not compared with the text) |
| ISO/IEC 14496-3:2001, AAC | `broadcast-bitstream`, `transmux` | `AudioSpecificConfig` with HE-AAC signalling | both | program config element (kept as bytes) |
| ISO/IEC 11172-3:1993 and 13818-3:1997, MPEG audio | `broadcast-bitstream`, `transmux`, `container-probe` | Frame header and cutting into frames | read | stereo mode and the flag bits |
| DVD-Video `private_stream_1` substream header (de facto) | `mpeg-ps` | Substream kind, frame header count, access unit pointer, LPCM parameters | both | none known (not compared with the text) |
| ISO/IEC 14496-14:2003 | `isobmff` | `iods` | both | the rest of the standard |

## SCTE, CTA and ATSC

| Standard and edition | Crate(s) | What you can use | Read / write | Still missing |
|---|---|---|---|---|
| ANSI/SCTE 214-1:2024, SCTE 35 in DASH (`emsg`) | `timed-metadata`, `isobmff`, `transmux`, `hls-runtime` | SCTE 35 in an inband `emsg`, binary scheme | both | MPD `EventStream` |
| ANSI/SCTE 242-1:2022, audio provisioning | `scte104` | `channel_mode` as one byte | both | names of its values |
| CTA-5001-E, WAVE content specification (2022) | `isobmff`, `transmux` | The names of: The brand of each CMAF media profile | read | the other rules of the specification |
| ANSI/SCTE 104:2023, automation to compression API | `scte104` | Single and multiple operation messages with all 15 basic, 20 normal and 2 control operations | both | opaque payloads (descriptor, proprietary data, SCTE 35 section, UPID) as bytes |
| ANSI/CTA-608-E | `cc-data`, `caption-convert` | Line-21 caption decoding to a screen model and to cues | read; convert | background and foreground attribute codes; XDS content; text not held, decoder not checked field by field |
| ANSI/CTA-708-E | `cc-data`, `caption-convert` | DTVCC packet, service blocks, C0, C1, G0 to G3, windows and pens, services 1 to 6 | read; convert | delay commands are counted, not acted on; C3 commands; unmapped G2 characters; text not held, decoder not checked field by field |
| ATSC A/53 Part 4:2009 | `transmux`, `cc-data` | As bytes: Caption data in `GA94` user data and SEI | read | the captions themselves are `cc-data`'s |
| ATSC A/342-3:2025-10 | `transmux` | The names of: The MPEG-H system constants it cites | read | everything else of A/342-3 |
| ATSC A/331 Annex A (code cites A/331:2025-06, held text A/331:2026-04), ROUTE | `atsc3-route` | The LCT header fields ROUTE fixes, source and repair FEC Payload IDs, the Codepoint table, the HET numbers of the two ROUTE extensions | both | the bodies of `EXT_ROUTE_PRESENTATION_TIME` and `EXT_TOL`; the signalling documents (S-TSID, USBD, MPD). ATSC 3.0 work is archived |
| ANSI/SCTE 35:2023r1, digital program insertion cueing | `scte35-splice`, `timed-metadata`, `ssai-runtime`, `playout-runtime`, `media-doctor`, `compliance-probe` | The splice info section, all six commands, five descriptors, MPU and MID UPIDs | both | encrypted section is bytes; other UPID payloads as bytes |

Not there at all: ATSC A/321 (bootstrap). ATSC 3.0 work is archived.

## SMPTE, AES, EBU, VSF and Dolby

| Standard and edition | Crate(s) | What you can use | Read / write | Still missing |
|---|---|---|---|---|
| SMPTE ST 336:2017, KLV data encoding | `broadcast-common`, `st377-1`, `rtp-packet`, `transmux` | Key, length and value items as MXF uses them, and their carriage over RTP | both | the short key forms |
| SMPTE ST 2110-30:2025 / RFC 3190, PCM audio over RTP | `rtp-packet` (`payload::st2110_30`) | L16 and L24 framing, conformance levels, `channel-order` | both | 12-bit and 20-bit samples of RFC 3190; its DV channel orders and `emphasis` stay text; rules only AES67 states (not held) |
| VSF TR-06-2:2024, RIST Main Profile | `rist-runtime` (`tunnel`) | GRE header, VSF EtherType and packets, Reduced Overhead, full datagrams, keep-alive, tunnel endpoint, pre-shared key (feature `psk`); checked against librist 0.2.18 | both; client and server | sending full datagrams from the endpoint; JSON negotiation and Reconnect (§5.6.4, §5.6.6); GRE-level reordering (§5.5); null-packet deletion (§8); DTLS (§6) and EAP-SRP (§7.5, Annex D) not there at all |
| SMPTE ST 2022-7:2019, seamless protection switching (also `media-plane` `MergePolicy::Hitless2022_7`) | `st2022` (`seamless`), `media-plane` | Merge of RTP stream copies for every Table 1 class | merge | Annex A timestamp correlation (informative) |
| SMPTE ST 2110-20:2022 / RFC 4175, video over RTP | `rtp-packet` (`payload::st2110_20`) | Payload header, pixel groups, General and Block Packing Modes, `a=fmtp`; 4:2:0, interlace, Key and 12/16-bit only against the spec tables | both | the samples inside a pixel group; the RFC 4175 samplings that ST 2110-20 does not have; writing more than three headers per packet (they are read) |
| SMPTE ST 291-1:2011, ancillary data packet and space formatting | `st291` | ANC packet core with opt-in parity and checksum checks | both; check | ANC space formatting in SDI |
| SMPTE ST 2038:2021, ANC data in MPEG-2 TS (`st291` `ts`) | `st291` | ANC data descriptor and ANC data PES packet | both | none known (not compared with the text) |
| SMPTE ST 2110-40:2023 / RFC 8331 (2018), ANC data over RTP (`st291` `rtp`) | `st291` | The RTP payload with every ANC packet | both | SDP and session layer; not compared line by line with ST 2110-40:2023 |
| SMPTE ST 12-1:2014, time and control code (LTC) | `st12-1` | The 80-bit LTC codeword (§8, §9.2); waveform, VITC not there | both | none known (not compared with the text) |
| SMPTE ST 337:2015, non-PCM audio and data in AES3 | `st337` | The burst preamble and extended preamble; payload as bytes | both | 20-bit and 24-bit data modes; names of ST 338 data types |
| SMPTE ST 377-1:2019, MXF file format | `st377-1` | KLV, partition packs, primer pack, random index pack, 13 structural sets | both | typed fields of descriptors and descriptive metadata; essence mappings |
| SMPTE ST 378:2004 (378M), MXF Operational Pattern 1a | `st377-1` | The OP1a label and qualifier bits | both | the OP1a minimum file check |
| SMPTE ST 2022-6:2012, HBRMT (SDI over IP) | `st2022` | The payload header with its extension chain; payload opaque | both | none known (not compared with the text) |
| SMPTE RDD 29:2019, Dolby Atmos bitstream | `rdd29` | Frame header, element list, bed and object definitions, DLC audio data framing | both | audio description text and DLC coded audio as bytes; amplitude gain coding |
| EBU R 128 v5 (November 2023), loudness normalisation | `broadcast-loudness` | Momentary, short-term, integrated loudness, range and true peak; the programme and live targets | measure; check | the targets of the supplements s1 and s2 (texts not held) |
| EBU Tech 3341 v4 (November 2023), loudness metering | `broadcast-loudness` | Minimum-requirement test cases 1 to 6, 9 to 12, 15 to 23 pass | measure | cases 7, 8, 13, 14 not exercised |
| EBU Tech 3342 v4 (November 2023), loudness range | `broadcast-loudness` | Loudness range; test cases 1 to 4 pass | measure | cases 5 and 6 not exercised |
| VSF TR-06-1:2020, RIST Simple Profile | `rist-runtime` | RTT Echo, bitmask and range NACK, compound packets; retransmission engine; bonding into one receive buffer | both; client and server | report rules and send interval (§5.2) are not checked; the RTP header of a resent packet and sending on every connection are the caller's |
| MISB ST 0601.19 | `transmux` | Typed reads of a KLV sample through the optional `motion-imagery-metadata` crate (`Sample::misb()`) | read | writing |
| SMPTE ST 2094-40:2020, HDR10+ | `broadcast-bitstream` | Dynamic metadata from H.265 and AV1, written for H.265 | both | writing it into AV1 |
| SMPTE ST 2086, Dolby Vision | `transmux`, `isobmff` | HDR10 static metadata boxes; `dvcC`, `dvvC` and the TS `DOVI_video_stream_descriptor`, `dvh1` and `dvhe` strings | both | Dolby Vision RPU payloads stay bytes |

Not there at all: SMPTE ST 2110-10, -21 and -31, ST 2022-5, ST 12-2 and ST 12-3.

## IETF

| Standard and edition | Crate(s) | What you can use | Read / write | Still missing |
|---|---|---|---|---|
| RFC 7798, H.265 over RTP | `rtp-packet` (`payload::h265`) | Single, AP, FU and PACI packets, reassembly, `a=fmtp` | both | decoding order numbers, `tx-mode` MRST/MRMT, TSCI extension; `a=fmtp` is written only, with the parameter sets |
| RFC 3550, RTP and RTCP | `rtp-packet` | Fixed header, CSRC, extension, sequence validity, source choice; SR, RR, BYE, APP, SDES, compound packets | both | SSRC collision and loop detection, jitter and loss statistics, report timing; the compound packet rules beyond the first packet are not checked; SDES PRIV prefix and value are one text |
| RFC 8285, RTP header extensions | `rtp-packet` (`rfc8285`) | One-byte and two-byte elements | both | `appbits` of the two-byte form (the caller's); `a=extmap` lines |
| RFC 4585 / RFC 5506, RTCP feedback | `rtp-packet` (`rtcp`), `rist-runtime` | Generic NACK (§6.2.1); compounds that do not start with a report | both | payload-specific feedback (RFC 4585 §6.3), RFC 5104, REMB and XR are kept as bytes; RFC 5506 not compared with the text |
| RFC 6184 / RFC 3640 / RFC 6597 / RFC 2250 | `rtp-packet` (`payload`) | H.264 single, STAP-A, FU-A; AAC-hbr; KLV; MPEG-2 TS in RTP | both | STAP-B, MTAP, FU-B (RFC 6184), its `a=fmtp` is written only; other AAC modes; MPEG ES payloads (RFC 2250 §3); RFC 3640, RFC 6597 and RFC 2250 not compared with the text |
| RFC 4566 and RFC 8866, SDP | `transmux`, `webrtc-runtime`, `multimux` | Media sections built and parsed through the `sdp-types` crate | both | session building is `rtsp-runtime`'s |
| RFC 2326, RTSP 1.0 | `rtsp-runtime` | Client and server state machines, `Transport` and `Session` headers, interleaving | client and server | `Range`, `Scale` and `Speed` on PLAY; answers to requests from the server, such as REDIRECT; SET_PARAMETER builder; server timeout and authentication |
| RFC 7826, RTSP 2.0 | `rtsp-runtime` (feature `rtsp2`) | Client and server engines, typed headers, App. B states, `text/parameters`; the server sends PLAY_NOTIFY, REDIRECT and TEARDOWN | client and server | SRTP and MIKEY; RTP over its own TCP connections; TLS through proxies; untyped headers |
| RFC 7617 / RFC 7616 / RFC 6750 / RFC 7235, HTTP auth | `broadcast-auth` | Basic, Digest (client: MD5, SHA-256, SHA-512-256; server: MD5, `qop=auth`), Bearer, a reverse-proxy scheme, signed URLs | client and server | server-side SHA-256 and `auth-int`; `-sess` and `userhash` |
| IETF draft-pantos-hls-rfc8216bis-22 Appendix D (HLS Interstitials) | `ssai-runtime` (also `broadcast-hls`) | The interstitial `EXT-X-DATERANGE` with the asset, resume, limit, snap and restrict attributes | both | D.3 skip control; asset list JSON; other D.2 attributes |
| RFC 8216 and `draft-pantos-hls-rfc8216bis` -22, HLS | `broadcast-hls`, `hls-runtime`, `transmux`, `timed-metadata`, `ssai-runtime`, `media-doctor`, `dvr-runtime`, `multimux` | Playlist syntax with Low-Latency HLS (30 of 32 tags typed), client and origin engines, segmenters | both; client and server | `EXT-X-KEY` and `EXT-X-DATERANGE` stay tag lines in a parsed playlist; variables are not replaced; cross-file rules; the client does not switch variants by itself; `SAMPLE-AES` in the client; `EXT-X-ENDLIST` and encryption in the origin; the smaller gaps in the READMEs of `broadcast-hls` and `hls-runtime` |
| RFC 9725 WHIP, draft-ietf-wish-whep -04 | `webrtc-runtime` | Offer, Trickle ICE and restart PATCH, DELETE, `Link` ICE servers, Bearer | client and server | following a 307 redirect; answers to GET, HEAD and OPTIONS; the content type of the offer POST is not checked; BUNDLE and `rtcp-mux-only` in the SDP answer; anything after WHEP revision -04 |
| RFC 8445 / 8489 / 5764 / 3711 / 5761 | `webrtc-runtime` (`media`) | ICE with host and server-reflexive candidates, STUN, DTLS-SRTP, SRTP, RTP/RTCP demultiplexing, on the external `rtc-*` crates | client and server | TURN relay, TCP candidates, ICE lite; SRTP profiles other than `SRTP_AES128_CM_HMAC_SHA1_80`, MKI; a rekey started by the passive side |
| draft-sharabayko-srt -01 | `srt-runtime` | Packets, HSv5 handshake (Caller, Listener, Rendezvous), delivery timing, loss recovery, encryption | both; client and server | messages of several packets and buffer mode; dropping too-late packets on the sending side; Stream ID in Rendezvous; file congestion control is not connected to the link; version 4 Rendezvous; CUBIC, BBR |
| RFC 4326 / RFC 5163, ULE | `ule` | SNDU, extension header chain, TS receiver | both; read for the receiver | A sender into TS; bodies of Test-SNDU, Bridged-Frame, TS-Concat, PDU-Concat, TimeStamp |
| RFC 5651 / 5775 / 6726 / 5740, LCT, ALC, FLUTE, NORM | `rmt-flute` | LCT, ALC, EXT_FDT, EXT_CENC, EXT_FTI, NORM messages | both | CCI and FEC Payload ID as bytes; FDT Instance XML; NORM_REPORT |
| RFC 5052 / RFC 6330, FEC | `rmt-flute`, `atsc3-route` | Block partitioning (§9.1); the SBN and ESI field widths | convert; both | FEC encoding and decoding; the scheme layouts |
| RFC 8794 (EBML) and RFC 9559 (Matroska) | `broadcast-matroska`, `transmux`, `container-probe` | Every element typed, a sans-IO reader and writer, WebM and Matroska demux and mux | both | writing `Chapters`, `Tags` and `Attachments` |
| RFC 6381, codec strings | `broadcast-bitstream`, `isobmff` | `avc1`, `hvc1`, `vvc1`, `av01`, `vp08`, `vp09`, `mp4a`, `ac-3`, `ec-3`, `ac-4` | write | reading a string |
| RFC 9110, HTTP ranges and dates | `broadcast-net` | Range header, range selection, Content-Range, HTTP dates; RFC 3986 §5 references | both; read; convert | several ranges in one request; `If-Range` matching; writing a date |
| RFC 4648, base64; RFC 5646, language tags; RFC 1982, serial numbers | `broadcast-common` | Base64 coding; ISO 639-2 to BCP 47; wrap-safe counters | both; convert; measure | Region, script and other subtags of RFC 5646 |

## W3C, Adobe, Microsoft, DASH-IF and Apple

| Standard and edition | Crate(s) | What you can use | Read / write | Still missing |
|---|---|---|---|---|
| DASH-IF CPIX 2.3, ETSI TS 103 799 V1.1.1 | `broadcast-cpix` | The six lists, reader, canonical writer, content-key decryption | both; decrypt | signature check and signing; PSKC elements beyond the secret |
| DASH-IF Live Media Ingest 1.3 (1 Sep 2026) | `multimux` | Interface 1 (CMAF ingest) and Interface 2 (DASH and HLS ingest), receiver and sender | both | TLS on the listener; redundant-source failover |
| Microsoft MS-SSTR (revision 11.0, 19 Nov 2024) | `broadcast-smooth`, `smooth-runtime`, `transmux`, `multimux` | Client manifest, fragment URL pattern and timeline, a pull client and live origin, Smooth packager | both; client and server | the `HTTPLiveStreamingMedia` element; text streams in the client; protected content |
| W3C TTML2 (REC 2018-11-08) | `ttml-subtitle` | Typed element tree, `tts:*` style attributes, time expressions, resolved timing, content profile attributes | both (resolver read) | animation and metadata vocabulary not interpreted; style inheritance and computed values |
| W3C IMSC 1.1 (REC 2018-11-08, edited 2020-04-27), IMSC 1.0.1 | `ttml-subtitle`, `caption-convert` | Seven checks of the Text and Image Profiles (profile claim, region count, aspect ratio, frame rate, text shadow, image `div`, time syntax); IMSC Text output in `caption-convert` | check; convert | region overlap and extent, `<region>`, image checks, `<span>` timing, the 159-row feature table, IMSC 1.2 |
| W3C WebVTT, SRT | `caption-convert` | Parse and write cues; WebVTT, SRT and IMSC Text conversions | both | cue settings are not written |
| Adobe RTMP 1.0 + AMF0 + FLV 10.1 Annex E | `rtmp-runtime` | Simple handshake, chunk stream, protocol control, publish and play flows, AMF0 values and commands, FLV header, tags and AVC/AAC tag headers | client and server | complex handshake; shared objects; Data-AMF3; AMF0 markers for typed objects, XML, recordsets |
| Veovera Enhanced RTMP v2 (2026-11-22 r2) | `rtmp-runtime` | Extended video and audio tag headers, FourCC codecs, ModEx, multitrack, colorInfo, capabilities, reconnect | both | AMF3 beyond decoding commands |
| Adobe FLV v10.1 | `transmux`, `container-probe` | FLV demux and mux | both | codecs other than H.264 and AAC |
| Apple HLS SAMPLE-AES (version not recorded) | `transmux`, `broadcast-hls` | Segment encryption with `sample-aes`, the `EXT-X-KEY` line | write | decrypting in the HLS client |
| AOMedia AV1-ISOBMFF, VP Codec ISO Media File Format Binding, Opus and FLAC in ISOBMFF | `transmux`, `isobmff` | Sample entries and configuration records (`av1C`, `vpcC`, `dOps`, `dfLa`) | both | no bitstream parsing |

## Chinese broadcast and AVS standards

| Standard and edition | Crate(s) | What you can use | Read / write | Still missing |
|---|---|---|---|---|
| T/UWA 005.1-2022 and 005.2-1-2026, HDR Vivid | `dvb-si` | The names of the component types | read | the metadata |
| T/AI 109.7-2024, AVS3 audio encapsulation | `dvb-si`, `mpeg-pes`, `rtp-packet`, `transmux` | AVS3 and AVS2 audio descriptors (0xD2, 0xD3), RTP payload format | both | the ancillary data block of the AVS2 descriptor, kept as bytes |
| T/AI 109.7-2024 clause 10.1, AV3A-AATF RTP | `rtp-packet` (`av3a`) | Frame start, fragmentation, reassembly, SDP `fmtp` | both | `config` stays bytes; CRC check (polynomial not stated); audio codec ids 3 to 15 |
| T/AI 109.6-2022, AVS3 media format | `dvb-si`, `mpeg-pes`, `transmux` | AVS3 video descriptor (0xD1), stream types and PES stream ids | both | none known (not compared with the text) |
| T/AI 109.3-2023 Annex A, AATF frame header | `rtp-packet` (`av3a`) | Headers 0, 1 and 2 | both | what the index values mean (Tables A.8 to A.20); the lossless header after the error check field (text ambiguity) |
| T/AI 109.2 and GY/T 368, AVS3 video coding | `transmux`, `dvb-si` | `av3c` and the sequence header fields used for signalling | both | the rest of the sequence header |
| GY/T 299.1-2016, AVS2 video | `dvb-si` | The meaning of the fields of the AVS2 video descriptor | read | sequence headers |
| T/UWA 012.2-2023, UHD system layer | `dvb-si` | The older AVS3 video descriptor (0x3E) | both | none known (not compared with the text) |
| GY/T 420-2025, UHD encapsulation | `dvb-si`, `isobmff`, `transmux` | AVS2 and AVS3 video descriptors | both | none known (not compared with the text) |
| GY/T 270-2013, closed captions | `dvb-si`, `transmux` | Caption service descriptor (0x86) | both | none known (not compared with the text) |
| GY/T 422-2025, multi-audio | `dvb-si` | Audio preselection descriptor in its Chinese form | both | none known (not compared with the text) |
| GY/T 282-2014, GY/T 377-2023, GY/T 379-2023, loudness | `broadcast-loudness` | Target profiles and monitoring verdicts on top of BS.1770 | check | none known (not compared with the text) |
| GY/T 420-2025 Annex A, AVS and Audio Vivid in MP4 | `isobmff`, `transmux` | `av3c`, `lavc`, `la2c`, `av2c`, `dca3` and the sample groups | both | `lidx`, `av3l`, writing an `av3a` init segment |

## Where the texts are

For maintainers: the private companion repository holds the standards (PDFs and
texts under `private/specs/`) and our checked transcriptions, listed here. No
standards text is in the public tree.

| Standard | Transcription |
|---|---|
| ETSI EN 300 468 | `private/specs-verified/dvb/dvb-si/` (tables, descriptors, enums, text), `private/specs-verified/dvb/dvb-si/en300468-v1.20.1-delta.md` |
| ETSI TS 102 006 | `private/specs-verified/dvb/dvb-si/` |
| ETSI EN 301 192 | `private/specs-verified/dvb/dvb-si/` |
| ETSI TR 101 202 | `private/specs-verified/dvb/dvb-si/text/` |
| ETSI TS 102 809 | `private/specs-verified/dvb/dvb-si/` |
| ETSI TS 102 796 | `private/specs-verified/dvb/dvb-si/tables/ts_102_796/` |
| ETSI TS 103 876 | `private/specs-verified/dvb/dvb-si/descriptors/ts_103_876/` |
| ETSI TS 102 323 | `private/specs-verified/dvb/dvb-si/` |
| ETSI TS 102 772 | `private/specs-verified/dvb/dvb-si/` |
| ETSI EN 303 560 | `private/specs-verified/dvb/dvb-si/` |
| ETSI TS 102 727 | `private/specs-verified/dvb/dvb-si/` |
| ETSI TS 102 825-9 | `private/specs-verified/dvb/dvb-si/` |
| ETSI TR 101 211 | `private/specs-verified/dvb/dvb-si/text/tr_101_211/` |
| ETSI TS 101 154 | `private/specs-verified/captions/cc-data/ts_101_154/b9-cc-data.md/` |
| ETSI TS 102 773 | `private/specs-verified/dvb/dvb-t2mi/` |
| ETSI EN 302 755 | `private/specs-verified/dvb/dvb-bbframe/`, `private/specs-verified/dvb/dvb-t2mi/` |
| ETSI EN 302 307-1 / -2 | `private/specs-verified/dvb/dvb-bbframe/` |
| ETSI TR 101 290 | `private/specs-verified/dvb/dvb-conformance/tr_101_290.md` |
| ETSI EN 300 743 | `private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/` |
| ETSI EN 301 775 | `private/specs-verified/dvb/dvb-vbi/vbi.md` |
| ETSI EN 300 706 | `private/specs-verified/dvb/timed-metadata/teletext-subtitles.md` |
| ETSI EN 300 231 / EN 300 294 | `private/specs-verified/dvb/dvb-vbi/vbi.md` |
| ETSI EN 50221 | `private/specs-verified/dvb/dvb-ci/en_50221/`, `private/specs-verified/dvb/dvb-ci-runtime/` |
| ETSI TS 101 699 | `private/specs-verified/dvb/dvb-ci/ci_plus/` |
| ETSI TS 103 205 | `private/specs-verified/dvb/dvb-ci/ts_103_205/` |
| ETSI TS 100 289 | `private/specs-verified/mpeg/mpeg-ts/tables/scrambling_control.md` |
| ETSI TS 103 197 | `private/specs-verified/dvb/dvb-simulcrypt/` |
| ETSI TS 103 769 | `private/specs-verified/dvb/dvb-mabr/` |
| ETSI TS 103 752-1 | `private/specs-verified/scte/scte35-splice/dvb_ta/` |
| ETSI TS 102 366 | `private/specs-verified/mpeg/transmux/codec/` |
| ETSI TS 103 190-1 / -2 | `private/specs-verified/mpeg/transmux/codec/ac4-dac4.md` |
| ETSI TS 102 114 | `private/specs-verified/mpeg/transmux/codec/dts-core-frame.md` |
| ISO/IEC 13818-1 = ITU-T H.222.0 | `private/specs-verified/mpeg/mpeg-ts/`, `private/specs-verified/mpeg/mpeg-pes/tables/iso_13818_1/2-21-pes-packet.md/`, `private/specs-verified/mpeg/mpeg-ps/tables/iso_13818_1/`, `private/specs-verified/dvb/dvb-conformance/h222_0-tstd-buffer-model.md` |
| ISO/IEC 13818-6 | `private/specs-verified/dvb/dvb-si/text/iso_13818_6/` |
| ISO/IEC 14496-12:2026 | `private/specs-verified/mpeg/isobmff/iso-iec-14496-12-2026.md` |
| ISO/IEC 14496-15:2017 | `private/specs-verified/mpeg/isobmff/iso-iec-14496-15-2017-avc-hevc-config.md`, `private/specs-verified/mpeg/isobmff/iso-iec-14496-15-2017-sample-format.md`, `private/specs-verified/mpeg/isobmff/iso-iec-14496-15-2017-tiles-lhevc.md`, `private/specs/iso_iec_14496-15_nal_file_format_2017.pdf` (sample group entries: pages 32-34, 83-87, 98, 102-106, 133-138), `private/specs-verified/mpeg/transmux/codec/avcC-hvcC-14496-15.md`, `private/specs-verified/de-facto/isobmff/nal-video-isobmff.md` |
| ISO/IEC 23008-12:2025 and Amendment 1 | `private/specs-verified/mpeg/heif/` |
| ISO/IEC 23000-22 | `private/specs-verified/de-facto/isobmff/miaf-v3c-identifiers.md` |
| ISO/IEC 23090-10 | `private/specs-verified/de-facto/isobmff/miaf-v3c-identifiers.md` |
| ISO/IEC 23001-17 | `private/specs-verified/de-facto/isobmff/uncv.md`, `private/specs/publisher-previews/iso_iec_23001-17_2024_ed1_preview.txt` |
| ISO/IEC 14496-30 | `private/specs-verified/de-facto/isobmff/stpp-wvtt.md`, `private/specs-verified/mpeg/isobmff/previews/iso_iec_14496-30_2018_preview.md` |
| ISO/IEC 18181-2 | `private/specs-verified/jpeg-xl/isobmff/jxl-container-evidence.md` |
| Google CAMM (Camera Motion Metadata) | `private/specs-verified/google/isobmff/camm-2025-08-28.md` |
| Rec. ITU-T T.815 \| ISO/IEC 15444-16 | `private/specs-verified/itu/isobmff/itu-t-t815-2021-06.md` |
| ISO/IEC 14496-1 / -3 | `private/specs-verified/mpeg/transmux/codec/es-descriptor-14496-1.md`, `heaac-asc.md` |
| ISO/IEC 13818-7 | `private/specs-verified/mpeg/transmux/codec/adts-error-check.md` |
| ISO/IEC 23000-19:2024 (3rd ed.) and Amd 1:2024 (LCEVC) | `private/specs-verified/de-facto/isobmff/cmaf.md` |
| CTA-5001-E (WAVE content specification, 2022) | `private/specs-verified/cta/cta-5001-e-wave-content-spec.md` |
| ISO/IEC 23009-1 | `private/specs-verified/dash/23009-1-2026/`, `private/specs-verified/mpeg/mp4-emsg/emsg.md` |
| ISO/IEC 23001-7 | `private/specs-verified/de-facto/isobmff/cenc.md` |
| ISO/IEC 23008-3 | `private/specs-verified/de-facto/isobmff/mpegh-mhac.md`, `private/specs-verified/mpeg/transmux/codec/mpegh-mhaC.md` |
| ITU-T H.264 / H.265 / H.266 / H.262 | `private/specs-verified/mpeg/transmux/codec/` |
| ITU-R BS.1770 | `private/specs-verified/loudness/broadcast-loudness/bs1770-algorithm.md` |
| ANSI/SCTE 35 | `private/specs-verified/scte/scte35-splice/` |
| ANSI/SCTE 104 | `private/specs-verified/scte/scte104/ansi_scte_104/` |
| ANSI/CTA-608-E | `private/specs-verified/captions/cc-data/decode/cea608-decode.md` |
| ANSI/CTA-708-E | `private/specs-verified/captions/cc-data/decode/cea708-decode.md` |
| ATSC A/53 Part 4 | `private/specs-verified/mpeg/transmux/codec/a53-caption-sei.md` |
| ATSC A/342-3 | `private/specs-verified/mpeg/transmux/codec/mpegh-atsc-a342-3.md` |
| ATSC A/331 | `private/specs-verified/atsc/atsc3/` |
| ATSC A/321 | `private/specs-verified/atsc/atsc3/a321-bootstrap.md` |
| SMPTE ST 291-1 | `private/specs-verified/smpte/st291/anc_packet_291.md` |
| SMPTE ST 2038 | `private/specs-verified/smpte/st291/st_2038.md` |
| SMPTE ST 2110-40 / RFC 8331 | `private/specs-verified/smpte/st291/anc_rtp_8331.md` |
| SMPTE ST 2110-20 / RFC 4175 | `private/specs-verified/smpte/st2110/st2110-20-video.md` |
| SMPTE ST 2110-30 / RFC 3190 | `private/specs-verified/smpte/st2110/st2110-30-audio.md` |
| SMPTE ST 2110-10 / -21 | `private/specs-verified/smpte/st2110/` |
| SMPTE ST 12-1 | `private/specs-verified/smpte/st12-1/st12-1.md` |
| SMPTE ST 337 | `private/specs-verified/smpte/st337/st337.md` |
| SMPTE ST 377-1 | `private/specs-verified/smpte/st377-1/st377-1.md` |
| SMPTE ST 378 | `private/specs-verified/smpte/st377-1/st378-op1a.md` |
| SMPTE ST 2022-6 | `private/specs-verified/smpte/st2022/st2022-6-framing.md` |
| SMPTE ST 2022-7 | `private/specs-verified/smpte/st2022/st2022-7-hitless.md` |
| SMPTE RDD 29 | `private/specs-verified/smpte/rdd29/rdd29.md` |
| EBU R 128 | `private/specs-verified/loudness/broadcast-loudness/r128-targets.md` |
| EBU Tech 3341 | `private/specs-verified/loudness/broadcast-loudness/r128-metering.md` |
| EBU Tech 3342 | `private/specs-verified/loudness/broadcast-loudness/tech3342-lra.md` |
| VSF TR-06-1 | `private/specs-verified/vsf/rist-runtime/tr-06-1-simple-profile.md` |
| VSF TR-06-2 | `private/specs-verified/vsf/rist-runtime/tr-06-2-main-profile-full.md`, `private/specs-verified/vsf/rist-runtime/tr-06-2-main-profile-timing.md` |
| MISB ST 0601 | `private/specs-verified/misc/misb/st0601-tag-table.md` |
| RFC 3550 | `private/specs-verified/rtp/rtp-packet/rtp-header.md`, `private/specs-verified/rtp/rtcp-packet/rtcp.md` |
| RFC 8285 | `private/specs-verified/rtp/rtp-packet/rfc8285_header_ext.md` |
| RFC 6184 / RFC 3640 | `private/specs-verified/mpeg/transmux/rtp/rtp-payload-formats.md` |
| RFC 7798 | `private/specs-verified/rtp/hevc-rtp/rfc7798-extract.md` |
| RFC 2326 | `private/specs-verified/rtp/rtsp-runtime/` |
| RFC 7826 | `private/specs-verified/rtp/rtsp2/` |
| RFC 7235 / RFC 7616 / RFC 2617 / RFC 6750 | `private/specs-verified/rtp/rtsp-runtime/auth.md` |
| RFC 8216 / draft-pantos-hls-rfc8216bis | `private/specs-verified/hls/` |
| RFC 9725 | `private/specs-verified/ietf/webrtc-runtime/whip-rfc9725.md` |
| draft-ietf-wish-whep | `private/specs-verified/ietf/webrtc-runtime/whep-draft-04.md` |
| RFC 8445 / 8489 / 5764 / 3711 / 5761 | `private/specs-verified/ietf/webrtc-runtime/` |
| draft-sharabayko-srt | `private/specs-verified/ietf/specs/ietf_draft_sharabayko_srt_01.txt`, `private/specs-verified/rules/srt-*.md` |
| RFC 4326 / RFC 5163 | `private/specs-verified/dvb/ule/` |
| RFC 5651 / 5775 / 6726 / 5740 | `private/specs-verified/ietf/rmt-flute/` |
| RFC 5052 / RFC 6330 | `private/specs-verified/ietf/rmt-flute/fec.md` |
| RFC 8794 / RFC 9559 | `private/specs-verified/mpeg/transmux/webm/ebml-matroska.md` |
| W3C TTML2 | `private/specs-verified/w3c/ttml-subtitle/ttml2-syntax.md` |
| W3C IMSC 1.1 | `private/specs-verified/w3c/ttml-subtitle/imsc11-profiles.md` |
| Adobe RTMP 1.0 + AMF0 | `private/specs-verified/rtmp/rtmp-runtime/rtmp.md`, `private/specs-verified/mpeg/transmux/rtmp/rtmp.md` |
| Adobe FLV | `private/specs-verified/mpeg/transmux/codec/flv.md` |
| Microsoft MS-SSTR | `private/specs-verified/mpeg/transmux/smooth/ms-sstr.md` |
| DASH-IF IOP Part 10 | `private/specs-verified/mpeg/mp4-emsg/emsg.md` |
| DASH-IF CPIX / ETSI TS 103 799 | `private/specs-verified/dash/cpix/cpix-2.3-dashif.md`, `private/specs-verified/dash/cpix/cpix-2.3-key-data-structure.md` |
| Apple HLS SAMPLE-AES | `private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` |
| AOMedia AV1-ISOBMFF, VP Codec ISO Media File Format Binding (VP8, VP9), Opus/FLAC-in-ISOBMFF | `private/specs-verified/mpeg/transmux/codec/` |

The Chinese standards, their Markdown and the notes on editions and on
discrepancies between sources are there too.
