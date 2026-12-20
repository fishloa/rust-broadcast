# isobmff coverage and evidence

Long-form registry, evidence and MP4RA tables from the crate README. For the crate guide see `src/lib.rs` / docs.rs.

## Coverage

Typed 176 of 167 registry box types (the 176 count `iods` and eight codes defined by other specifications): all 167 ISO/IEC 14496-12:2026 types plus
`iods` (ISO/IEC 14496-14:2003 §5.1) and the eight spec-only boxes below. The `tests/it/coverage.rs` test loads
`private/specs-verified/mpeg/isobmff/box-registry-14496-12-2026.tsv` and pins
every remaining type under its issue tier, so these counts cannot drift; the
types themselves are the one table in `src/coverage.rs`.

| Module | Boxes (four-CC) |
|---|---|
| `box_types` | `size`/`type` header, `largesize`, `uuid` usertype, the `BoxIter` walker |
| `box_support` | shared opaque-child and container building helpers |
| `segments` | `ftyp`, `styp`, `mdat`, `imda`, `tyco`, `etyp`, `otyp` |
| `init_segment` | `moov`, `mvhd`, `trak`, `tkhd`, `mdia`, `mdhd`, `hdlr`, `minf`, `vmhd`/`smhd`/`nmhd`/`hmhd`/`vvhd`, `dinf`/`dref`, `stbl` (`stts`/`ctts`/`stsc`/`stsz`/`stz2`/`sdtp`/`stco`/`co64`/`stss`), `stsd`, `edts`/`elst`, `mvex`/`trex`/`mehd`, the audio sample entries |
| `sample_entries` | `avc1`/`avc3`, `hvc1`/`hev1`, `vvc1`/`vvi1`, `mp4v`, `btrt`, `VisualSampleEntry` |
| `subtitle_entries` | `stpp`, `wvtt`, `vttc`/`vtte`/`vtta`/`payl`/`sttg`/`iden` |
| `avc_parameter_set` | `avcp` sample entry and parameter set sample |
| `track_reference` | `tref` |
| `track_ID` (§8.3.2) | `broadcast_core::ids::TrackId`, the one track identity this crate and its damage reports share |
| `avc_config` | `avcC` |
| `hevc_config` | `hvcC` |
| `vvc_config` | `vvcC` |
| `nalu_types` | `AvcSps`/`AvcPps`/`HevcNalUnit` newtypes over parameter-set NAL units |
| `mp4esds` | `esds` (ES/DecoderConfig/DecoderSpecificInfo/SLConfig descriptors) |
| `ac3` | `dac3`, `dec3` |
| `ac4` | `dac4` (`ac-4` entry) |
| `av1` | `av1C`, `av01` |
| `vp9` | `vpcC`, `vp09` (de facto (VP9 spec v0.6, pinned by libvpx test vectors)) |
| `vp_codec` | `vp08`, `SmDm`, `CoLL` |
| `spherical` | `st3d`, `sv3d`, `svhd`, `proj`, `prhd`, `equi`, `cbmp`, `mshp` (Spherical Video V2) |
| `ffv1` | `FFV1` entry and `glbl` (de facto; RFC 9043 Configuration Record, CRC reported) |
| `iamf` | `iacb`, `iamf` |
| `dts_uhd` | `udts`, `dtsx`/`dtsy` |
| `vc1` | `dvc1`, `vc-1` |
| `truehd` | `dmlp`, `mlpa` |
| `pcm` | `pcmC`, `ipcm`/`fpcm` |
| `event_track` | `evte`, `silb`, `emib`, `emeb` (ISO/IEC 23001-18) |
| `opus` | `dOps`, `Opus` |
| `flac` | `dfLa`, `fLaC` |
| `alac` | `alac` entry and its magic cookie (`ALACSpecificConfig`, `ALACChannelLayoutInfo`), boxed in the entry or in a QuickTime `wave` |
| `dts` | `ddts`, `dtsc`/`dtsh`/`dtsl`/`dtse` |
| `timed_text` | 3GPP timed text: `tx3g`, `ftab`, the `styl`/`hlit`/`hclr`/`krok`/`dlay`/`href`/`tbox`/`blnk`/`twrp`/`disp` modifier boxes and a `TextSample` view |
| `dims` | 3GPP DIMS: `dims`, `dimC` (FullBox form and GPAC's form without version and flags), `diST` |
| `threegpp2` | 3GPP2 speech: `sevc`/`secb`/`secw`/`sqcp`/`ssmv`/`svmr` and `devc`/`decb`/`decw`/`dqcp`/`dsmv`/`dvmr` |
| `mpegh` | `mhaC`, `mha1`/`mha2`/`mhm1`/`mhm2` |
| `dovi` | `dvcC`, `dvvC` |
| `avs2` | `av2c`, `la2c`, `avst`, `lav2` |
| `avs3` | `av3c`, `lavc`, `avs3`, `lav3`, plus its sample-group entries |
| `avs3_audio` | `dca3`, `av3a` |
| `hdr_boxes` | `mdcv`, `clli` |
| `timing` | `stts`, `ctts`, `cslg`, `elst`, `sidx` |
| `visual_ext` | `pasp`, `clap`, `colr`, `amve`, `cclv` |
| `audio_boxes` | `chnl`, `dmix`, `ludt`/`tlou`/`alou`, `labl` |
| `audio_elements` | `ardi`, `aelm`/`aedb`/`aepp`/`aepr`, `aesb`/`aesd` |
| `track_desc` | `elng`, `kind`, `trgr` (`msrc`/`ster`), `tsel`, `stvi`, `strk` (`stri`/`strd`) |
| `index_boxes` | `ssix`, `leva`, `pdin`, `trep`, `assp` |
| `sample_tables_extra` | `stdp`, `padb`, `stsg`, `stsh` |
| `cenc` | `tenc`, `senc`, `pssh`, `saiz`, `saio`, `sinf`, `frma`, `schm`, `schi` (with `spki`) |
| `scheme` | `rinf`, `csch`, `spki`, `scrb`, `cinf` |
| `sample_groups` | `prft`, `sgpd`, `sbgp`, `csgp`, `subs`, `ssrt` |
| `movie_fragment` | `moof`, `mfhd`, `traf`, `tfhd`, `tfdt`, `trun`, `rsot` |
| `limits` | hostile-input caps (`Limits`) for the Phase 2 reader |
| `writer` | sans-IO fragmented writer (init segment, `moof`+`mdat`, CENC media-segment protection, recorded/compact fragment layouts, regenerated `sidx`/`mfra`; `FileType::fragmented()` is the `iso6` brand set it states) and progressive writer (`Writer::progressive`: whole-file layout from a plan, `stco`/`co64`, seekable or append-only sink) |
| `sample_table` | lazy per-track sample cursor (`TrackCursor`/`CursorState`) and the run-length table builders |
| `reader` | sans-IO progressive-file `Reader`: asks for structure byte ranges, yields every track and one sample descriptor at a time, `seek_to` over `stss` |
| `plan` | `SamplePlan`, the progressive index a `Reader` hands out without reading media; `OwnedPlan` and `PlanBuilder`, its owned form; `MovieShell`/`TopLevelBox`, the boxes a plan carries back to a writer |
| `frag_offsets` | ISO/IEC 14496-12:2026 §8.8.7/§8.8.8 sample-data addressing rules |
| `frag_layout` | `FragmentLayout`: the `tfhd`/`trun` field choices, run splits and child order a fragment states, plus the `sidx`/`mfra` forms around it — `reader::FragmentInfo` reports one and `FragmentedWriter::set_fragment_layout` reproduces it byte for byte |
| `reader` (fragmented) | the same `Reader` reads a fragmented file one `moof` at a time and seeks through `sidx` (one index per fragment or nested ones, in the index's own timescale) or the trailing `tfra` |
| `reader` (best effort) | Best effort is the default: a fault that still leaves media addressable is carried and published as a `broadcast_core::damage::Damage` through `Step::Damage`, with a caller `DamagePolicy` deciding whether that report also stops the read. `Mode::Strict` is the opt-in a validator asks for |
| `quicktime` | QuickTime atoms, read and written: sound description versions 1/2, `wave` (with its terminator), `chan` (layout tag, channel bitmap and every channel description: `ChannelLayoutTag`, `ChannelBitmap`, `ChannelLabel`, `ChannelFlags`, coordinates), `gmhd` (`gmin`, `tcmi`, the `text` matrix), `tmcd`, `tapt`, `stps`, the Apple TN2162 uncompressed Y'CbCr entries (`2vuy`, `yuv2`, `v308`, `v408`, `v216`, `v410`, `v210`) with `colr` `nclc`, `gama`, `sgbt` and `chrm`, the self-reference `alis` data entry, Apple stereo video (Apple Stereo Video ISOBMFF Extensions 1.0) `vexu`/`must`/`eyes`/`stri`/`hero`/`cams`/`blin`/`cmfy`/`dadj`/`proj`/`prji`/`rect`/`hfov`, chapter titles, `qt  `/brandless files |
| `driver` | blocking drivers over the reader: `FileReader` (`Read + Seek`) and `ForwardReader` (`Read` only), with a bounded reusable buffer |
| `timing` (random access) | `tfra`, `mfra`, `mfro` |
| `emsg` | `emsg` (versions 0 and 1, ISO/IEC 23009-1:2026 §5.10.3.3.4) |
| `metadata` | `udta` (with `cprt`/`strk`/`hnti`/`hinf`), `meta` (with `xml `/`bxml`/`fiin`), `hdlr`, `keys`, `ilst`, `data`, `mean`, `name`, `chpl`, `loci`; QuickTime user-data text and `©xyz` ISO 6709; GoPro's `GPMF`, `FIRM`, `LENS`, `CAME` and `MUID` `udta` atoms |
| `gpmf` | GoPro GPMF key-length-value telemetry (a `gpmd` sample, the `udta` `GPMF` atom): typed entries, GoPro's published keys, `TYPE`-resolved complex rows, lossless filler and unknown content, best-effort `parse_report` with `Damage` |
| `meta_track` | `urim` (`uri `/`uriI`), `metx`, `mett`/`stxt` (`txtC`), `mebx` (`keys`/`keyd`/`loca`/`setu`), `mime`, `xml `/`bxml`, `cprt` |
| `item` | ISO/IEC 14496-12:2026 §8.11/§8.15 item boxes: `iloc`, `iinf`/`infe`, `pitm`, `iref` and its typed reference boxes, `iprp`/`ipco`/`ipma`, `idat`, `ipro`, `grpl` with `EntityToGroupBox`, and the `brnd`/`hdlp` properties |
| `image` | ISO/IEC 23008-12:2025 clause 6 image properties (`ispe`, `pixi`, `rloc`, `auxC`, `irot`, `lsel`, `imir`), the derived bodies `grid`/`iovl`/`iden`, the AVIF `a1op`/`a1lx` properties and brands; `pasp`/`colr`/`clap`/`hvcC`/`avcC`/`av1C`/`mdcv`/`clli` are the crate's existing types |
| `image_props` | the clause 6.5 properties the 2025 edition and Amendment 1 add (`iscl`, `rref`, `crtt`, `mdft`, `udes`, `altt`, the capture-information set, `tols`, the transitions and their timings, `prdi`, `sstr`, `cmex`, `cmin`, `cexg`, `dadj`, `stag`, `reve`, `ndwt`, `mskC`) |
| `image_derived` | the `tmap` (tone map, ISO 21496-1 metadata typed on the open-implementation layout) and `cfen` (colour format enhancement) derived bodies |
| `image_groups` | typed entity-group bodies: `pymd` tile sizes and `rgpa` area rectangles |
| `image_brands` | clause 10 brands, reader-property tables and structurally checkable findings |
| `image_sequence` | clause 7 boxes: `ccst`, `auxi`, the `refs` sample group |
| `region` | clause 11 regions: `RegionGeometry`, `RegionItem`, mask configuration, region-track config/sample, `regm` and `udes` sample groups |
| `integrity` | clause 8.4 `md5i` and the `mint` item body |
| `item_reader` | sans-IO still-image reader: asks for the top-level headers, the file-level `meta` and the tiny derived-item bodies, then yields `StillImage` (brands, primary item, every item with properties/references/data ranges, entity groups) plus a re-emit plan |
| `item_writer` | builds one still-image file from typed parts (brands, items, properties, references, primary item, entity groups); it chooses the `iloc` field widths and every offset |
| `hint` | `hnti`/`rtp `/`sdp `, `hinf` counters, `tims`/`tsro`/`snro`/`tssy`/`rssr`/`srpp`/`rtpx`/`rcsr`, `tPAT`/`tPMT`/`tsti`/`istm`, the RTP/MPEG-2 TS hint sample entries and the RTP sample format |
| `file_delivery` | `fiin`/`paen`/`fpar`/`fecr`/`fire`/`segr`/`gitn`, `fdsa`/`fdpa`/`extr`/`feci`, the FD hint sample entry and the FD sample format; the `fdel` item information extension lives in `item` |
| `cmaf_ari` | the CMAF Addressable Resource Index of ISO/IEC 23009-1:2026 Annex M.2: the `cari` metadata sample entry, its `carc` configuration box and `CmafAriSample` (spec-only: no ARI file exists publicly) |
| `registry` | runtime registration of private boxes and sample entries (`BoxDef`, `BoxRegistry`, `RegisteredEntry`) |

Every type implements the workspace `Parse` / `Serialize` pair, so a parse →
serialize round-trip is byte-identical.

## Tier 1 box evidence

The tier 1 boxes (issue #4167) are proven one of two ways: against bytes an
independent tool wrote, or against bytes assembled from the clause. A
fixture-backed box is asserted field by field against that tool's own dump and
re-serialized byte-exact from the file's bytes; a clause-assembled box says so
in its test. `fixtures/mp4/boxes/PROVENANCE.md` records the exact command, the
tool version and the dump for every file, and lists what was tried for each box
that no installed tool writes.

| Box | Clause | Evidence | File |
|---|---|---|---|
| `chnl` | §12.2.4 | real: written by ffmpeg 8.1.2, dumped by GPAC 26.07 | `mp4/boxes/chnl-ipcm.mp4` |
| `dmix` | §12.2.5 | clause-assembled | — |
| `ludt` | §12.2.7 | real: Apple `afconvert --soundcheck-generate` | `mp4/boxes/loudness.m4a` |
| `tlou` | §12.2.7 | real: same file | `mp4/boxes/loudness.m4a` |
| `alou` | §12.2.7 | clause-assembled | — |
| `labl` | §8.10.5 | clause-assembled | — |
| `elng` | §8.4.6 | real: GPAC 26.07 | `mp4/boxes/track-description.mp4` |
| `kind` | §8.10.4 | real: GPAC 26.07 | `mp4/boxes/track-description.mp4` |
| `trgr` | §8.3.4 | real: GPAC 26.07 | `mp4/boxes/track-description.mp4`, `mp4/boxes/track-group-ster.mp4` |
| `tsel` | §8.10.3 | real: GPAC 26.07, dumped by `MP4Box -disox` | `mp4/boxes/tsel.mp4` |
| `stvi` | §13.5.4.2 | clause-assembled | — |
| `ssix` | §8.14.4 | real: GPAC 26.07 `-dash -ssix` | `mp4/boxes/ssix-sidx.mp4` |
| `leva` | §8.8.13 | clause-assembled | — |
| `pdin` | §8.1.3 | clause-assembled | — |
| `trep` | §8.8.15 | clause-assembled | — |
| `csgp` | §8.9.5 | clause-assembled | — |
| `stdp` | §8.5.3 | clause-assembled | — |
| `padb` | §8.7.6 | clause-assembled | — |
| `stsg` | §8.13.6 | clause-assembled | — |

## Tier 5 box evidence

The last tier of issue #4167 closes the hint-track and file-delivery families.
`tests/it/tier5_fixtures.rs` asserts the boxes a real tool wrote against that
tool's dump and re-serializes each byte-exact; `tests/it/tier5_boxes.rs` holds
the clause-assembled ones. `fixtures/mp4/boxes/PROVENANCE.md` records the
commands and dumps, and the walk of all 252 committed MP4-family files.

| Box | Clause | Evidence | File |
|---|---|---|---|
| `btrt` | §8.5.2 | real: libavformat 8.1.2 (91 fixtures carry it) | `mp4/h264-aac-prog.mp4` |
| `hnti`, `rtp `, `sdp ` | §9.1.4 | real: MP4Box 26.07 and ffmpeg 8.1.2 `-movflags rtphint` | `mp4/boxes/hint-*.mp4` |
| `tims`, `tsro`, `snro` | §9.1.2 | real: MP4Box 26.07 `-hint -static -no-offset` | `mp4/boxes/hint-offsets.mp4` |
| `hinf` and its 15 counters | §9.1.5 | clause-assembled | — |
| `tPAT`, `tPMT`, `tsti`, `istm` | §9.3.3.2 | clause-assembled | — |
| `tssy`, `rssr`, `srpp`, `rtpx`, `rcsr` | §9.4.1, §9.1.2.2 | clause-assembled | — |
| `rtp ` sample entry, RTP sample format | §9.1.2, §9.1.3 | real entry + clause sample | `mp4/boxes/hint-*.mp4` |
| `srtp`, `rrtp`, `rsrp`, `rtcp`, `stcp`, `prtp` entries | §9.1.2, §9.4 | clause-assembled | — |
| `rm2t`, `sm2t`, `pm2t` entries | §9.3.3, §9.3.5 | clause-assembled | — |
| `fiin`, `paen`, `fpar`, `fecr`, `fire`, `segr`, `gitn` | §8.12 | clause-assembled | — |
| `fdp ` entry, `fdsa`, `fdpa`, `extr`, `feci`, FD sample format | §9.2 | clause-assembled | — |
| `fdel` item extension | §8.11.6.1 | clause-assembled | — |
| `stsh` | §8.6.3.2 | clause-assembled | — |
| `rsot` | §8.8.18 | clause-assembled | — |

No registry type is outside a box, so there is no `NOT_A_BOX` list: all 167
registry entries are boxes and all 167 are typed.

## Subtitle boxes (ISO/IEC 14496-30:2018, evidence-grounded)

The text of ISO/IEC 14496-30 is not held (publisher previews only: clause numbers 5.5, 6.5, 6.6 and the
Amd 1:2022 `WVTTTSampleEntry` class). The layouts are verified against the MPEG conformance suite's own files and
syntax (`16_vtt.mp4`, `19_ttml.mp4`, `data/standard_features/14496-30/boxes.json`) and GPAC 26.07 output and
`MP4Box -diso`; field table and verdicts in `private/specs-verified/de-facto/isobmff/stpp-wvtt.md`.

| Box / entry | Evidence | Files |
|---|---|---|
| `stpp` (`namespace`, `schema_location`, `auxiliary_mime_types`) | conformance `19_ttml.mp4` + GPAC 26.07 `-diso` + Bento4 `mp4dump` | `mp4/stpp.mp4`, `subtitles/mp4box/stpp_progressive.mp4`, `subtitles/gpac/stpp_progressive.mp4` |
| `wvtt` + `vttC` | conformance `16_vtt.mp4` + GPAC 26.07 `-diso` | `subtitles/mp4box/wvtt_progressive.mp4`, `subtitles/gpac/wvtt_progressive.mp4` |
| `vttc`, `vtte`, `vtta`, `payl`, `sttg`, `iden` | conformance `16_vtt.mp4` samples + GPAC 26.07 + `MP4Box -raw` VTT export | same, `subtitles/oracle/` |
| `vlab` | single source (conformance syntax only); no installed tool writes or reads it; carried opaque | — |

## Registered codes (MP4RA)

The MP4 Registration Authority lists every registered four-character code with the
specification that defines it. `tests/it/mp4ra.rs` loads all 30 tables from
`private/specs-verified/mpeg/isobmff/mp4ra/` and partitions every code into four
lists: **typed** (the crate parses it to a typed value, proven in `src/coverage/mp4ra.rs`),
**held, untyped** (work to do: the defining document is under `private/specs/` or
transcribed under `private/specs-verified/`), **not held** (the defining document is not
held, so implementing it would be guessing), and **not applicable** (not an ISOBMFF
structure this crate parses). A code in no list, or in two, fails the test.

| Table | Codes | Typed | Held, untyped | Not held | Not applicable |
|---|---:|---:|---:|---:|---:|
| `aux-info-types.csv` | 7 | 2 | 0 | 5 | 0 |
| `boxes.csv` | 281 | 195 | 0 | 62 | 24 |
| `boxes-qt.csv` | 16 | 7 | 0 | 2 | 7 |
| `boxes-udta.csv` | 42 | 24 | 0 | 18 | 0 |
| `brands.csv` | 291 | 178 | 0 | 113 | 0 |
| `checksum-types.csv` | 2 | 0 | 0 | 0 | 2 |
| `color-types.csv` | 5 | 5 | 0 | 0 | 0 |
| `data-references.csv` | 4 | 4 | 0 | 0 | 0 |
| `entity-groups.csv` | 29 | 24 | 0 | 5 | 0 |
| `handlers.csv` | 49 | 40 | 0 | 9 | 0 |
| `item-properties.csv` | 85 | 57 | 0 | 28 | 0 |
| `item-references.csv` | 19 | 18 | 0 | 1 | 0 |
| `item-types.csv` | 27 | 22 | 0 | 5 | 0 |
| `key-namespaces.csv` | 4 | 4 | 0 | 0 | 0 |
| `knownduplicates.csv` | 0 | 0 | 0 | 0 | 0 |
| `multiview-attributes.csv` | 14 | 11 | 0 | 0 | 3 |
| `oti.csv` | 55 | 0 | 0 | 0 | 55 |
| `sample-entries.csv` | 191 | 138 | 0 | 53 | 0 |
| `sample-entries-boxes.csv` | 100 | 64 | 0 | 36 | 0 |
| `sample-entries-qt.csv` | 59 | 45 | 0 | 14 | 0 |
| `sample-groups.csv` | 67 | 58 | 0 | 9 | 0 |
| `schemes.csv` | 24 | 8 | 0 | 16 | 0 |
| `stream-types.csv` | 15 | 0 | 0 | 0 | 15 |
| `textualcontent.csv` | 25 | 0 | 0 | 0 | 25 |
| `track-groups.csv` | 10 | 5 | 0 | 5 | 0 |
| `track-references.csv` | 44 | 41 | 0 | 3 | 0 |
| `track-references-qt.csv` | 5 | 5 | 0 | 0 | 0 |
| `track-selection.csv` | 18 | 17 | 0 | 1 | 0 |
| `uncv-profiles.csv` | 17 | 0 | 0 | 0 | 17 |
| `unlisted.csv` | 61 | 46 | 0 | 8 | 7 |
| **Total** | 1566 | 1018 | 0 | 393 | 155 |

Trailing spaces are trimmed in these tables: a four-CC such as `rap ` is shown as
`rap` and space-padded back to four bytes for its proof. Duplicate CSV rows (one code
listed twice, e.g. `xml ` under ISO and JPEG 2000) count once.

### Spec-only

These typed codes were implemented from the final specification alone; no real file
containing any of them was available to verify against. `SPEC_ONLY` in
`src/coverage/mp4ra.rs` is generated from `tools/gen-mp4ra-coverage.py`, and
`tests/it/mp4ra.rs` checks that each is typed and appears in no real-file test.

| Code | Specification |
|---|---|
| `ID32`, handler `ID32` | 3GPP TS 26.244 V19.1.0 clause 8.3, Table 8.13 |
| `ccid`, `cvru`, `lrcu` | OMA DRM DCF V2.1 clauses 5.2.4.3.1, 6.3.2.3.4, 6.3.2.3.5 |
| `ccid` (SRTP reception hint) | ISO/IEC 14496-12:2026 clause 9.4.3.2.2 |
| `suep`, `cstb` | ONVIF Export File Format v26.06 clauses 5.2, 5.3 |
| `evti` | ATSC A/337:2026-04 Tables 4.2 and 4.5 |
| `wmpi` | ETSI TS 104 002 V1.1.1 clause 5.5.3.4 |
| `g719`, `d719` | ITU-T G.719 (06/2008) Annex A.3, Tables A.4 and A.5 |
| `av3a` | T/AI 109.7-2024 clause 5.1.3.2 |
| `avst` | GY/T 420-2025 Annex A.2.3.1 |
| `cuvv` | T/UWA 005.2-1-2026 clause 7.2, Table 7 |
| `v3cC` (sample entry box only) | ISO/IEC 23090-10:2022/Cor 1:2023 clauses 7.2.1.2, 7.2.2.2 (free preview; layout never checked against a file or a second implementation) |

Grounding of the NAL-unit video boxes: `avcC`, `hvcC`, their sample entries and the L-HEVC, tile and
operating-point structures follow the held 14496-15:2017 text; the SVC and MVC boxes follow the held 2010 text.
`vvcC`, `vvnC` and the VVC sample entries are verified against what GPAC and FFmpeg write and read and MPEG's
conformance files (AVC and HEVC also against Bento4); no text of a later edition is read, and the VVC sample groups,
track references and entity groups are named with their bodies carried opaque.

A `NALu Video` code added after the held ISO/IEC 14496-15:2017 edition (VVC, EVC and
the neural-network codes) is counted as not held even though the family name matches.

### Specifications not held

Ordered by how many registered codes each would unlock (codes this crate does not
type). Buying or finding one of these documents is what turns a pinned code into work.
A specification whose free copy this crate now implements is held, and its codes
appear above as "held, untyped" until they are typed.

What stays unheld is recorded here rather than as a substitution: a document
being findable free is not the same as that document defining the code.

- **Not obtainable at any free source** (`private/specs/mp4-registered/REPORT.md`
  section 4): OMAF, DMB-MAF, JPEG XS Part 3, the Partial File Format, the IFE
  specification, MPEG-D Dynamic Range Control, Sony XAVC, and CENC's bit layouts.
- **Vendor-absent**: the legacy QuickTime/Pro Apps four-CCs and the other vendor
  registrations whose document is not published at any price.
- **A held document that does not define the code**: where the free copy names a
  code in a table but carries no layout for it, it is not counted as held, so
  the code stays pinned as not held.
  Pinned this way after being looked for in the held documents: `mvdC` and
  `a3dC` (their `MVDDecoderConfigurationRecord` is not defined anywhere held),
  `mhaD`, `mhaP`, `maeI` and `maeM` (ISO/IEC 23008-3 clause 20 is paid; the held
  ATSC A/342-3 only names `mhaP`), `apac` (Apple's APAC document gives no
  sample entry layout), `ahap`, `tc64`, `almo`, the `ifrm`, `jpm `, `jpx `,
  `jpsi` and `jpxb` brands, `jumb`, and the V3C draft's `v3mt` brand and `v3cs`
  track reference (the draft uses both without defining them).
- **Draft only, no confirming file** (held, untyped; ISO/IEC 23001-17:2024 and 23090-10:2022 are published but only their publisher previews are held): the ISO/IEC 23001-17 DIS
  boxes `clev`, `splz`, `snuc`, `disi`, `ilcp`, the `ilce` sample group and the
  `scvg`/`stvg` track groups, and every ISO/IEC 23090-10 draft structure (the
  V3C boxes, entries, properties, `vaps`, `potg`, `vtcg`).

| Specification | Codes |
|---|---:|
| V3C-SYS | 25 |
| Apple | 15 |
| UNCV | 12 |

## Typed but not registered

Codes the crate types that no MP4RA table lists, each explained:

| Kind | Code | Why |
|---|---|---|
| SampleEntry | `dims` | 3GPP TS 26.142 7.2.5 DIMS scene sample entry; no MP4RA table registers it |
| SampleEntry | `NONE` | QuickTime uncompressed sound entry; no MP4RA table registers it |
| SampleEntry | `lav3` | AVS3 library sample entry the crate types; MP4RA registers the avs3 entry only |
| SampleEntry | `secb` | 3GPP2 C.S0050-B 8.4.4 EVRC-B sample entry; MP4RA registers the EVRC, 13K and SMV entries but not this one |
| SampleEntry | `secw` | 3GPP2 C.S0050-B 8.4.5 EVRC-WB sample entry; MP4RA registers the EVRC, 13K and SMV entries but not this one |
| SampleEntry | `sowt` | QuickTime little-endian PCM entry; common in .mov files but no MP4RA table registers it |
| SampleEntry | `svmr` | 3GPP2 C.S0050-B 8.4.8 VMR-WB sample entry; MP4RA registers the EVRC, 13K and SMV entries but not this one |
| SampleEntryBox | `av2c` | AVS2 configuration box the crate types; no MP4RA table registers it |
| SampleEntryBox | `av3c` | AVS3 configuration box the crate types; no MP4RA table registers it |
| SampleEntryBox | `decb` | 3GPP2 C.S0050-B 8.4.4.2 EVRC-B decoder-specific box; no MP4RA table registers it |
| SampleEntryBox | `decw` | 3GPP2 C.S0050-B 8.4.5.2 EVRC-WB decoder-specific box; no MP4RA table registers it |
| SampleEntryBox | `devc` | 3GPP2 C.S0050-B 8.4.3.2 EVRC decoder-specific box; MP4RA registers the entry but not this box |
| SampleEntryBox | `diST` | 3GPP TS 26.142 7.2.5 DIMS script types box; no MP4RA table registers it |
| SampleEntryBox | `dimC` | 3GPP TS 26.142 7.2.5 DIMS scene configuration box; no MP4RA table registers it |
| SampleEntryBox | `dOps` | Opus decoder configuration box (RFC 7845); no MP4RA table registers it |
| SampleEntryBox | `ddts` | DTS decoder configuration box; MP4RA registers the DTS sample entries but not this box |
| SampleEntryBox | `dqcp` | 3GPP2 C.S0050-B 8.4.6.2 13K decoder-specific box; MP4RA registers the entry but not this box |
| SampleEntryBox | `dsmv` | 3GPP2 C.S0050-B 8.4.7.2 SMV decoder-specific box; MP4RA registers the entry but not this box |
| SampleEntryBox | `dvmr` | 3GPP2 C.S0050-B 8.4.8.2 VMR-WB decoder-specific box; no MP4RA table registers it |
| SampleEntryBox | `ftab` | 3GPP TS 26.245 5.16 font table box of the tx3g entry; MP4RA registers the entry but not this box |
| SampleEntryBox | `la2c` | AVS2 library configuration box the crate types; no MP4RA table registers it |
| SampleEntryBox | `lavc` | AVS3 library configuration box the crate types; no MP4RA table registers it |
| ItemProperty | `a1lx` | AVIF layered-image-indexing property the crate types; no MP4RA table registers it |
| ItemProperty | `a1op` | AVIF operating-point selector property the crate types; no MP4RA table registers it |
| ItemProperty | `cmex` | ISO/IEC 23008-12:2025 camera extrinsic matrix property; not yet in MP4RA |
| ItemProperty | `cmin` | ISO/IEC 23008-12:2025 camera intrinsic matrix property; not yet in MP4RA |
| ItemProperty | `prdi` | ISO/IEC 23008-12:2025 progressive derived item information property; not yet in MP4RA |
| ItemProperty | `sstr` | ISO/IEC 23008-12:2025 single-stream property; not yet in MP4RA |
| Reference | `anot` | ISO/IEC 23008-12:2025 region annotation reference; not yet in MP4RA |
| Reference | `drgn` | ISO/IEC 23008-12:2025 derived-region reference; not yet in MP4RA |
| EntityGroup | `prgr` | progressive rendering entity group; MP4RA registers the slideshow and pyramid groups but not this one |
| SampleGroup | `regm` | ISO/IEC 23008-12:2025 region annotation sample group; not yet in MP4RA |

Outside every MP4RA table sit the de-facto QuickTime/iTunes atoms the metadata
layer types: `ilst`, `data`, `mean`, `name`, `----`, `trkn`, `disk`, `covr`,
`chpl`, `gmhd`, `gmin`, `tcmi`, `tapt`, `clef`, `prof`, `enof`, `chan`, `stps`,
`gama`, `sgbt`, `chrm`, `alis` (self-reference form), the TN2162 raw-video
entries, and every
`©`-prefixed international-text atom (the parser types the whole `©` family
generically). MP4RA registers none of them, and the `mdir`/`mdta` metadata
handlers are likewise typed without a registration.

The protection and streaming boxes outside the registry (#4258) are typed too,
each proved on a real file: the PIFF 1.1 `uuid` boxes (`piff`: PSSH, sample
encryption, TENC, told apart by their extended type), the MS-SSTR `tfxd` and
`tfrf` `uuid` boxes (`smooth`), the Adobe F4V 10.1 DRM boxes `adkm`, `ahdr`,
`aprm`, `aeib`, `akey`, `flxs`, `adaf` and HTTP streaming boxes `abst`,
`asrt`, `afrt`, `afra` (`adobe`), and the ISMACryp `iKMS`, `iSFM`, `iSLT`
(`isma`). `SchemeInformationBox::{piff_track_encryption, adobe_kms, isma_kms,
isma_sample_format, isma_salt}`, `MovieBox::piff_protection_headers`,
`TrackFragmentBox::{tfxd, tfrf, piff_sample_encryption}` and
`Reader::{bootstrap_info, fragment_random_access}` reach them; a box that does
not parse stays opaque. `afra`, `iSLT`, a version-0 `tfxd`/`tfrf`, a version-1
`iKMS` and the PIFF sample-encryption override flag have no writer among the
installed tools and are proved on bytes built from the transcriptions.

OPEN (§9.2.4.5): the `FDitemconstructorLarge` (constructor type 5) syntax sums
to 20 bytes (1 + 4 + 4 + 8 + 3) while the same clause states every constructor
is 16 bytes, so the two statements cannot both hold. That one constructor is
left untyped and an FD packet carrying it is a typed parse error, rather than
inventing a field layout the clause does not fix.
