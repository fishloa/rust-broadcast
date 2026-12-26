# broadcast-bitstream: standards

[broadcast-bitstream README](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/README.md) · [docs.rs](https://docs.rs/broadcast-bitstream) · Other pages: [examples](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/EXAMPLES.md) · [facts only](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/FACTS-ONLY.md) · [modules](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/MODULES.md)

Editions are read from the module documentation of each parser. A row says which clauses the module cites, not that the whole standard is covered; each module parses the structures listed in [MODULES.md](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/MODULES.md) and no more. Status words are those of the [documentation standard](https://github.com/fishloa/rust-broadcast/blob/main/docs/DOC-STANDARD.md).

| Module | Standard | Edition as cited | Clauses cited | Status |
|---|---|---|---|---|
| `aac_asc` | ISO/IEC 14496-3 | 2001, subpart 1 | §1.5.1.1, §1.6.2.1 Table 1.8, §1.6.3.3-4 | Partial: the decoder-config record and ADTS header |
| `ac3_syncframe` | ETSI TS 102 366 | as cited in module (version not stated) | §4.3, Annex E | Partial: syncframe information, splitters, CRC |
| `ac4_syncframe`, `ac4_toc`, `ac4_dsi` | ETSI TS 103 190-1; TS 103 190-2 | V1.4.1; V1.3.1 | Annex G, §4.2.3 (`ac4_toc()`), Annex E (Table E.1, E.4); §6.2.1 (`ac4_toc()`), Annex E.6-E.11 | Partial: sync frame, table of contents, timing and DSI fields; no substream content |
| `dts_core` | ETSI TS 102 114 | as cited in module | §5.3, §5.4, Tables 5-1 to 5-7 | Partial: core frame header |
| `mhas` | ISO/IEC 23008-3; ETSI TS 101 154 | Clause 14; V2.10.1 §6.8.3 | MHAS packet framing | Partial: packet walk and `mpegh3daConfig()` location |
| `mpeg_audio` | ISO/IEC 11172-3; ISO/IEC 13818-3 | as cited in module | §2.4.1.3, §2.4.2.3, §2.4.3.1 | Partial: frame header |
| `h262`, `mpeg2` | ITU-T H.262 / ISO/IEC 13818-2 | as cited in module | §6.2.2.1, §6.2.2.3, §6.3.3 | Partial: sequence header, extensions, user-data walk |
| `nal`, `rbsp`, `bitreader`, `au`, `annexb` | ITU-T H.264, H.265, H.266 | as cited in module | NAL unit syntax §7.3.1, RBSP §7.4.1 / §7.4.2, access units §7.4.1.2 / §7.4.2.4.4 / §7.4.2.4.3, Exp-Golomb §9.1 / §9.2.2 | Partial |
| `sps` | ITU-T H.264, H.265, H.266 | as cited in module | SPS §7.3.2.1.1, VUI Annex E | Partial: the SPS fields listed in MODULES.md |
| `slice_header` | ITU-T H.264 | V15 (08/2024) | §7.3.3, §7.3.2.2, §7.4.1.2.4 | Partial |
| `hevc_slice_header` | ITU-T H.265 | V11 (01/2026) | §7.3.6.1-3, §7.3.2.3.1 | Partial: one layer, no screen-content coding |
| `interlace` | ITU-T H.264, H.265 | as cited in module | H.264 §7.3.2.1.1, §D.1.3, Annex E; H.265 §D.2.3, Annex E | Partial |
| `timecode` | ITU-T H.264, H.265 | as cited in module | H.264 §D.1.3, §D.2.3, Tables D-1 to D-3, §E.2.2; H.265 §D.2.27, §D.3.27, Table D.11 | Partial: the clock timestamp sets of the H.265 time code and H.264 picture timing messages |
| `hdr` | ITU-T H.265 | as cited in module | D.2.28, D.2.35 | Partial: mastering display and content light level SEI |
| `hdr10plus` | SMPTE ST 2094-40; CTA-861-H Annex S | 2020; not vendored (paywalled) | Application #4 | Partial: wire syntax follows the T.35 carriage notes |
| `user_data` | ETSI TS 101 154; SMPTE ST 2016-1 | as cited in module | Annex B | Partial: AFD and bar data |
| `rfc6381` | RFC 6381; ISO/IEC 14496-15:2017 | Annex E.3 | codec strings | Partial; the VVC string is evidence-grounded |
| `av1` | AOMedia AV1 Bitstream & Decoding Process | 1.0.0 with Errata 1 | §3 onward, OBU, sequence and frame headers | Partial |
| `vp9` | VP9 Bitstream & Decoding Process | v0.6 (de facto) | §6.2, Annex B | Partial |
