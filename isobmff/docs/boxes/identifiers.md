# Identifiers typed as enums

[isobmff on docs.rs](https://docs.rs/isobmff) · [README][crate-readme] · [Index][index] · [Movie, tracks and media information][movie_and_tracks] · [Sample tables and sample groups][sample_tables] · [Movie fragments and event messages][fragments] · [Protection and encryption][encryption] · [Metadata and user data][metadata] · [Metadata tracks and timed events][metadata_tracks] · [Still images and items][still_images] · [QuickTime][quicktime] · [Hint tracks, file delivery and streaming formats][hint_and_delivery] · [Other boxes][other_boxes] · [Sample entries][sample_entries] · [Codec configuration records and sample-entry children][codec_config] · [Sample groups][sample_groups] · [Identifiers typed as enums][identifiers] · [What is held but not typed][not_typed]

Brands, handler types, track references, track groups, track selection attributes, key namespaces, schemes, auxiliary information types, colour types and data references. Generated: see the [index][index].
<!-- BEGIN GENERATED: mp4-boxes-identifiers (tools/gen-mp4-boxes-doc.py) -->
## Brands (183)

Typed as [`Brand`](https://docs.rs/isobmff/latest/isobmff/registered/enum.Brand.html) (`Other` carries any code not listed; it round-trips).

| Code | Meaning | Standard |
|---|---|---|
| `1pic` |  |  |
| `3g2a` | 3GPP2 release 0 file brand | 3GPP2 C.S0050-B, Brand |
| `3ge6` | 3GPP Release 6 extended-presentation brand | ETSI TS 126 244 |
| `3ge7` | 3GPP Release 7 extended-presentation brand | ETSI TS 126 244 |
| `3ge9` | 3GPP Release 9 extended-presentation brand | ETSI TS 126 244 |
| `3gf9` | 3GPP Release 9 file-delivery server brand | ETSI TS 126 244 |
| `3gg6` | 3GPP Release 6 general brand | ETSI TS 126 244 |
| `3gg9` | 3GPP Release 9 general brand | ETSI TS 126 244 |
| `3gh9` | 3GPP Release 9 brand | ETSI TS 126 244 |
| `3gm9` | 3GPP Release 9 media brand | ETSI TS 126 244 |
| `3gmA` | 3GP-DASH media segment brand | 3GPP TS 26.247 clause 9.2.3.4 |
| `3gp4` | 3GPP Release 4 brand | ETSI TS 126 244 |
| `3gp5` | 3GPP Release 5 brand | ETSI TS 126 244 |
| `3gp6` | 3GPP Release 6 brand | ETSI TS 126 244 |
| `3gp7` | 3GPP Release 7 brand | ETSI TS 126 244 |
| `3gp8` | 3GPP Release 8 brand | ETSI TS 126 244 |
| `3gp9` | 3GPP Release 9 brand | ETSI TS 126 244 |
| `3gr6` | 3GPP Release 6 streaming brand | ETSI TS 126 244 |
| `3gr9` | 3GPP Release 9 streaming brand | ETSI TS 126 244 |
| `3gs6` | 3GPP Release 6 brand | ETSI TS 126 244 |
| `3gs9` | 3GPP Release 9 brand | ETSI TS 126 244 |
| `3gt8` | 3GPP Release 8 brand | ETSI TS 126 244 |
| `3gt9` | 3GPP Release 9 brand | ETSI TS 126 244 |
| `3gtv` | 3GP TV file format brand | 3GPP TS 26.116 clause 5.1.2 |
| `3gvr` | 3GPP VR file brand | 3GPP TS 26.118 clause 8.2 |
| `3vra` | 3GPP VR advanced video media profile brand | 3GPP TS 26.118 clause 5.2.4.2 |
| `3vrb` | 3GPP VR basic video media profile brand | 3GPP TS 26.118 clause 5.2.2.2 |
| `3vrm` | 3GPP VR main video media profile brand | 3GPP TS 26.118 clause 5.2.3.2 |
| `J2P0` | JPEG 2000 Profile-0 codestream brand (Rec. ITU-T T.800 (06/2019) I.5.2) |  |
| `J2P1` | JPEG 2000 Profile-1 codestream brand (Rec. ITU-T T.800 (06/2019) I.5.2) |  |
| `MA1A` | AVIF Advanced Profile brand | AVIF v1.2.0 |
| `MA1B` | AVIF Baseline Profile brand | AVIF v1.2.0 |
| `MiAB` | MIAF AVC Basic profile brand | MP4RA, MIAF |
| `MiAC` | MIAF fragmented alpha video brand | MP4RA, MIAF |
| `MiAn` | MIAF animation brand | MP4RA, MIAF |
| `MiBu` | MIAF burst capture brand | MP4RA, MIAF |
| `MiCm` | MIAF CMAF compatibility brand | MP4RA, MIAF |
| `MiHA` | MIAF HEVC Advanced profile brand | MP4RA, MIAF |
| `MiHB` | MIAF HEVC Basic profile brand | MP4RA, MIAF; real files |
| `MiHE` | MIAF HEVC Extended profile brand | MP4RA, MIAF |
| `MiPr` | MIAF progressive brand | MP4RA, MIAF |
| `aid3` | ID3 timed metadata in CMAF brand | AOM ID3-in-CMAF clause 2.3 |
| `av01` | AV1 image brand | AV1 ISOBMFF binding |
| `avc1` | AVC image brand | ISO/IEC 14496-12:2026 |
| `avci` | AVC image brand | ISO/IEC 23008-12:2025 |
| `avcs` | AVC image sequence brand | ISO/IEC 23008-12:2025 |
| `avif` |  |  |
| `avio` |  |  |
| `avis` |  |  |
| `ca3a` | AVS3 audio CMAF track brand | T/AI 109.7 clause 6.1.1 |
| `ca4e` | AC-4 subsample-encrypted CMAF media profile brand | ETSI TS 103 190-2 |
| `ca4m` | AC-4 main CMAF media profile brand | ETSI TS 103 190-2 |
| `ca4s` | AC-4 single-stream CMAF media profile brand | ETSI TS 103 190-2 |
| `caaa` | AAC adaptive CMAF media profile brand | CTA-5001-E Table 2 |
| `caac` | AAC core CMAF media profile brand | CTA-5001-E Table 2 |
| `cafr` | Full Range Constrained Baseline VVC CMAF media profile brand | ATSC A/345 Table 5.1, clause 5.1.2 |
| `cama` | AAC multichannel adaptive CMAF media profile brand | MP4RA |
| `camc` | AAC multichannel CMAF media profile brand | CTA-5001-E Table 2 |
| `casu` | MPEG-D USAC stereo CMAF media profile brand | CTA-5001-E Table 2 |
| `ccea` | CTA-608/708 captions CMAF supplemental data brand | MP4RA; CTA-5001-E 4.2.2 |
| `ccff` | DECE Common File Format brand | DECE CFF 2.2 2.3.1 |
| `cdm1` | WAVE CDM1 HDR10 video CMAF media profile brand | CTA-5001-E Table 1 |
| `cdm4` | WAVE CDM4 HDR10 video CMAF media profile brand | CTA-5001-E Table 1 |
| `ceac` | Enhanced AC-3 CMAF media profile brand | ETSI TS 102 366 |
| `cevb` | EVC Baseline CMAF media profile brand | MP4RA |
| `cevm` | EVC Main CMAF media profile brand | MP4RA |
| `cfhd` | AVC HD CMAF media profile brand | CTA-5001-E Table 1 |
| `cfsd` | AVC SD CMAF media profile brand | MP4RA; CTA-5001-E note 15 |
| `chd1` | HEVC HDR10 CMAF media profile brand | CTA-5001-E Table 1 |
| `chd2` | HEVC HDR10 high frame rate CMAF media profile brand | ISO/IEC 23000-19:2020/Amd 1:2021 Table B.2 |
| `chdf` | AVC HDHF CMAF media profile brand | CTA-5001-E Table 1 |
| `chh1` | HEVC HHD10 CMAF media profile brand | CTA-5001-E Table 1 |
| `chhd` | HEVC HHD8 CMAF media profile brand | MP4RA |
| `cint` | HEVC interlaced INT10 CMAF media profile brand | ISO/IEC 23000-19:2020/Amd 1:2021 B.7 |
| `clg1` | HEVC HLG10 CMAF media profile brand | CTA-5001-E Table 1 |
| `clg2` | HEVC HLG10 high frame rate CMAF media profile brand | ISO/IEC 23000-19:2020/Amd 1:2021 Table B.2 |
| `clv1` | LCEVC Main CMAF media profile brand | MP4RA; ISO/IEC 23000-19:2024/Amd 1:2024 Annex O names the `lvc1` sample entry |
| `cmf2` | CMAF structural brand | MP4RA |
| `cmfc` | CMAF structural brand | MP4RA; CTA-5001-E 4.2.2 names it as the CMAF Track constraints brand |
| `cmff` | CMAF fragment brand | MP4RA |
| `cmfl` | CMAF chunk brand | MP4RA |
| `cmfr` | CMAF random access chunk brand | MP4RA |
| `cmfs` | CMAF segment brand | MP4RA |
| `cmh1` | MPEG-H 3D audio BL single-stream CMAF media profile brand | MP4RA |
| `cmh2` | MPEG-H 3D audio BL multi-stream CMAF media profile brand | MP4RA |
| `cmhm` | MPEG-H 3D audio LC multi-stream CMAF media profile brand | MP4RA |
| `cmhs` | MPEG-H 3D audio LC single-stream CMAF media profile brand | CTA-5001-E Table 2 |
| `comp` | Composition brand | ISO/IEC 14496-12:2026 |
| `csh1` | Scalable HEVC CMAF media profile brand | MP4RA |
| `cud1` | HEVC UHD10 CMAF media profile brand | CTA-5001-E Table 1 |
| `cud2` | HEVC UHD10 high frame rate CMAF media profile brand | ISO/IEC 23000-19:2020/Amd 1:2021 Table B.2 |
| `cud8` | HEVC UHD8 CMAF media profile brand | MP4RA |
| `cud9` | HEVC UHD8 high frame rate CMAF media profile brand | ISO/IEC 23000-19:2020/Amd 1:2021 Table B.2 |
| `cvvc` | Baseline VVC CMAF media profile brand | CTA-5001-E Table 1 |
| `cvvm` | Multilayer VVC CMAF media profile brand | MP4RA |
| `cwvt` | WebVTT CMAF media profile brand | MP4RA |
| `dash` | DASH brand | ISO/IEC 23009-1:2026 |
| `dsms` | DASH self-initialising media segment brand | ISO/IEC 23009-1:2026 |
| `dts1` | DTS-HD CMAF media profile brand | ETSI TS 102 114 Annex H.1.7 |
| `dts2` | DTS-UHD Profile 2 CMAF media profile brand | ETSI TS 103 491 Annex E.2.7 |
| `dts3` | DTS-UHD Profile 3 CMAF media profile brand | ETSI TS 103 491 Annex E.2.7 |
| `dums` | DASH segment sequence indicator brand (not in any MP4RA table) | ISO/IEC 23009-1:2026 |
| `dv09` | Dolby Vision profile 9 brand | Dolby Vision streams in ISOBMFF |
| `dv10` | Dolby Vision profile 10 brand | Dolby Vision streams in ISOBMFF |
| `dv20` | Dolby Vision profile 20 brand | Dolby Vision streams in ISOBMFF |
| `dv58` | Dolby Vision profile 5/8 CMAF media profile brand | Dolby Vision streams in ISOBMFF |
| `dvr1` | DVB RTP brand | ETSI TS 102 833 V1.2.1 4.2.4 |
| `dvt1` | DVB Transport Stream brand | ETSI TS 102 833 V1.2.1 4.2.3 |
| `emsg` | Event message brand | ISO/IEC 23009-1:2026 |
| `evbi` | EVC image brand | ISO/IEC 23008-12:2025 |
| `evbs` | EVC image sequence brand | ISO/IEC 23008-12:2025 |
| `evmi` | EVC image brand | ISO/IEC 23008-12:2025 |
| `evms` | EVC image sequence brand | ISO/IEC 23008-12:2025 |
| `heic` |  |  |
| `heim` |  |  |
| `heis` |  |  |
| `heix` |  |  |
| `hevc` | HEVC image sequence brand | ISO/IEC 23008-12:2025 |
| `hevm` | HEVC image sequence brand | ISO/IEC 23008-12:2025 |
| `hevs` | HEVC image sequence brand | ISO/IEC 23008-12:2025 |
| `hevx` | HEVC image sequence brand | ISO/IEC 23008-12:2025 |
| `hvce` | L-HEVC explicit-reconstruction brand | ISO/IEC 14496-15:2017 |
| `hvci` | L-HEVC implicit-reconstruction brand | ISO/IEC 14496-15:2017 |
| `hvcx` | L-HEVC extended explicit-reconstruction brand | ISO/IEC 14496-15:2017 |
| `hvti` | HEVC tile-track brand | ISO/IEC 14496-15:2017 |
| `iamf` | IAMF ISOBMFF encapsulation brand | IAMF v2.0.0, ISO-BMFF IAMF Encapsulation, General Requirements & Brands |
| `im1i` | TTML IMSC1 image CMAF media profile brand | CTA-5001-E Table 3 |
| `im1t` | TTML IMSC1 text CMAF media profile brand | CTA-5001-E Table 3 |
| `im2i` | TTML IMSC1.1 image CMAF media profile brand | CTA-5001-E Table 3 |
| `im2t` | TTML IMSC1.1 text CMAF media profile brand | CTA-5001-E Table 3 |
| `iso2` | 2004 edition brand | ISO/IEC 14496-12:2026 |
| `iso3` | 2005 edition brand | ISO/IEC 14496-12:2026 |
| `iso4` | 2009 edition brand | ISO/IEC 14496-12:2026 |
| `iso5` | 2012 edition brand | ISO/IEC 14496-12:2026 |
| `iso6` | 2016 edition brand | ISO/IEC 14496-12:2026 |
| `iso7` | 2019 edition brand | ISO/IEC 14496-12:2026 |
| `iso8` |  |  |
| `iso9` | 2022 edition brand | ISO/IEC 14496-12:2026 |
| `isoa` | Amendment brand | ISO/IEC 14496-12:2026 |
| `isob` | Amendment brand | ISO/IEC 14496-12:2026 |
| `isoc` | Amendment brand | ISO/IEC 14496-12:2026 |
| `isod` | Amendment brand | ISO/IEC 14496-12:2026 |
| `isom` | ISO base media file format brand | ISO/IEC 14496-12:2026 |
| `j2is` | JPEG 2000 image sequence brand | ITU-T T.815 7.6 |
| `j2ki` | JPEG 2000 image brand | ITU-T T.815 6.5 |
| `jp2` | JP2 file brand (Rec. ITU-T T.800 (06/2019) I.5.2) |  |
| `jpeg` | JPEG image brand | ISO/IEC 23008-12:2025 |
| `jpgs` | JPEG image sequence brand | ISO/IEC 23008-12:2025 |
| `jxl` | JPEG XL container brand | libjxl and cjxl output; ISO/IEC 18181-2 not held |
| `lhte` | L-HEVC tile-track explicit brand | ISO/IEC 14496-15:2017 |
| `lhti` | L-HEVC tile-track implicit brand | ISO/IEC 14496-15:2017 |
| `lmsg` | DASH last media segment brand | ISO/IEC 23009-1:2026 |
| `miaf` | MIAF brand | MP4RA, MIAF |
| `mif1` |  |  |
| `mif2` |  |  |
| `miss` | DASH missing content segment brand (not in any MP4RA table) | ISO/IEC 23009-1:2026 |
| `mp41` | MP4 version 1 file brand | ISO/IEC 14496-14:2003 Annex A |
| `mp42` | MP4 version 2 file brand | ISO/IEC 14496-14:2003 Annex A |
| `mp71` | MPEG-7 brand | ISO/IEC 14496-12:2026 |
| `msdh` | DASH general media segment brand | ISO/IEC 23009-1:2026 |
| `msf1` |  |  |
| `msix` | DASH indexed media segment brand | ISO/IEC 23009-1:2026 |
| `nras` | No leading picture sync brand | ISO/IEC 14496-15:2017 |
| `odcf` | OMA DRM Content Format brand | OMA-TS-DRM-DCF-V2_0_1 6.2.2 |
| `opf2` | OMA DRM PDCF brand | OMA DRM Content Format V2.1 clause 7.1.1 |
| `piff` | Protected Interoperable File Format brand | PIFF 1.1 5.2.1 |
| `pred` |  |  |
| `qt` | QuickTime brand | QuickTime File Format |
| `relo` | Relocatable brand | ISO/IEC 14496-12:2026 |
| `risx` | DASH indexed subsegment brand | ISO/IEC 23009-1:2026 |
| `saie` | Fragment signature brand | ISO/IEC 14496-12:2026 |
| `sims` | DASH sub-indexed media segment brand | ISO/IEC 23009-1:2026 |
| `sisx` | DASH subsegment index brand | ISO/IEC 23009-1:2026 |
| `slh1` | SL-HDR1 reconstruction metadata brand | ETSI TS 103 433-1 Annex H |
| `slh2` | SL-HDR2 reconstruction metadata brand | ETSI TS 103 433-1 Annex H |
| `slh3` | SL-HDR3 reconstruction metadata brand | ETSI TS 103 433-1 Annex H |
| `ssss` | DASH subsegment index segment brand | ISO/IEC 23009-1:2026 |
| `tmap` |  |  |
| `unif` |  |  |
| `uvvu` | DECE UltraViolet file brand | DECE CFF 2.2 Annex E.1.2.1 |
| `v3nt` | V3C non-timed data brand | MP4RA, V3C-SYS |
| `vvic` | VVC image brand | ISO/IEC 23008-12:2025 |
| `vvis` | VVC image sequence brand | ISO/IEC 23008-12:2025 |

## Handler types (40)

Typed as [`HandlerType`](https://docs.rs/isobmff/latest/isobmff/registered/enum.HandlerType.html) (`Other` carries any code not listed; it round-trips).

| Code | Meaning | Standard |
|---|---|---|
| `3gsd` | 3GPP scene description handler | ETSI TS 126 244 |
| `ID32` | ID3v2 metadata handler | 3GPP TS 26.244 V19.1.0 8.3 |
| `MPEG` | MPEG media handler | QuickTime File Format, MPEG Media |
| `auxv` | Auxiliary video handler | ISO/IEC 14496-12:2026 8.4.3 |
| `clcp` | Closed caption media handler | QuickTime File Format, Closed Caption Media |
| `cpad` | CPCM auxiliary data metadata handler | ETSI TS 102 833 V1.2.1 5.4.1.2.6 |
| `crsm` | MPEG-4 clock-reference stream handler | ISO/IEC 14496-14:2003 5.1.1 |
| `dmbd` | DVB mandatory basic description metadata handler | ETSI TS 102 833 V1.2.1 5.1.2.2 |
| `dtva` | TV-Anytime and BCG metadata handler | ETSI TS 102 833 V1.2.1 5.1.2.2.1 |
| `fdsm` | Font handler | ISO/IEC 14496-12:2026 8.4.3 |
| `hapt` | Haptics handler | ISO/IEC 14496-12:2026 8.4.3 |
| `hint` | Hint handler | ISO/IEC 14496-12:2026 8.4.3 |
| `ipdc` | IPDC ESG metadata handler | ETSI TS 102 833 V1.2.1 5.1.2.2.2 |
| `ipsm` | MPEG-4 IPMP stream handler | ISO/IEC 14496-14:2003 5.1.1 |
| `m7sm` | MPEG-4 MPEG-7 stream handler | ISO/IEC 14496-14:2003 5.1.1 |
| `meta` | Metadata handler | ISO/IEC 14496-12:2026 8.4.3 |
| `mjsm` | MPEG-4 MPEG-J stream handler | ISO/IEC 14496-14:2003 5.1.1 |
| `mp7b` | MPEG-7 binary metadata handler | ISO/IEC 14496-12:2026 8.4.3 |
| `mp7t` | MPEG-7 textual metadata handler | ISO/IEC 14496-12:2026 8.4.3 |
| `mpd` | MPD metadata handler | ETSI TS 126 244 |
| `mpdl` | MPD link metadata handler | ETSI TS 126 244 |
| `musi` | Music media handler | QuickTime File Format, Music Media |
| `null` | No-handling metadata handler | ISO/IEC 14496-12:2026 8.4.3 |
| `ocsm` | MPEG-4 object-content-info stream handler | ISO/IEC 14496-14:2003 5.1.1 |
| `odsm` | MPEG-4 object-descriptor stream handler | ISO/IEC 14496-14:2003 5.1.1 |
| `pict` | Image item and image sequence handler | ISO/IEC 23008-12:2025 |
| `qd3d` | 3D media handler | QuickTime File Format, 3D Media |
| `sbtl` | Subtitle media handler | QuickTime File Format, Subtitle Media |
| `sdsm` | MPEG-4 scene-description stream handler | ISO/IEC 14496-14:2003 5.1.1 |
| `skmm` | Key management message metadata handler | ETSI TS 102 833 V1.2.1 5.4.7.2 |
| `soun` | Audio handler | ISO/IEC 14496-12:2026 8.4.3 |
| `sprt` | Sprite media handler | QuickTime File Format, Sprite Media |
| `strm` | Streaming media handler | QuickTime File Format, Streaming Media |
| `subt` | Subtitle handler | ISO/IEC 14496-12:2026 8.4.3 |
| `text` | Text handler | ETSI TS 126 244 |
| `tmcd` | Timecode media handler | QuickTime File Format, Timecode Media |
| `twen` | Tween media handler | QuickTime File Format, Tween Media |
| `uri` | Proprietary URI-identified metadata handler | ETSI TS 102 833 V1.2.1 5.1.2.2.4 |
| `vide` | Video handler | ISO/IEC 14496-12:2026 8.4.3 |
| `volv` | Volumetric visual media handler | ISO/IEC 14496-12:2026 8.4.3 |

## Track references (45)

Typed as [`TrackReferenceType`](https://docs.rs/isobmff/latest/isobmff/registered/enum.TrackReferenceType.html) (`Other` carries any code not listed; it round-trips).

| Code | Meaning | Standard |
|---|---|---|
| `adda` | Additional audio track reference | ISO/IEC 14496-12:2026 8.3.3.4 |
| `adrc` | DRC metadata track reference | ISO/IEC 14496-12:2026 8.3.3.4 |
| `aest` | Associated external stream track reference | ISO/IEC 14496-12:2026 8.3.3.4.1 |
| `auxl` | Auxiliary track reference | ISO/IEC 14496-12:2026 8.3.3.4 |
| `avcp` | AVC parameter set stream reference | ISO/IEC 14496-15:2017 5.4.3.3 |
| `cdep` | Structural dependency track reference | QuickTime File Format |
| `cdsc` | Describes-the-referenced-track reference | ISO/IEC 14496-12:2026 8.3.3.4 |
| `cdtg` | Collective timed-metadata description track reference | ISO/IEC 14496-12:2026 8.3.3.2 |
| `chap` | Chapter list track reference | QuickTime File Format |
| `deps` | Depth view track reference | ISO/IEC 14496-15:2017 |
| `dpnd` | Track dependency reference | ISO/IEC 14496-14:2003 Annex A |
| `evcr` | EVC slice base track reference | named by the MPEG FileFormatConformance suite; body not typed |
| `font` | Font track reference | ISO/IEC 14496-12:2026 8.3.3.4 |
| `hind` | Hint dependency reference | ISO/IEC 14496-12:2026 8.3.3.4 |
| `hint` | Hint track reference | ISO/IEC 14496-12:2026 8.3.3.4 |
| `ipir` | Item protection reference | ISO/IEC 14496-14:2003 5.1.1 |
| `lyra` | Audio layer track dependency reference | ETSI TS 102 114 |
| `mixn` | VVC mixed NAL unit type combination track reference | named by the MPEG FileFormatConformance suite; body not typed |
| `mpod` | MPEG-4 OD track reference | ISO/IEC 14496-14:2003 5.1.1 |
| `oref` | Operating point sample group track reference | ISO/IEC 14496-15:2017 |
| `recr` | VVC subset extraction track reference | named by the MPEG FileFormatConformance suite; body not typed |
| `rndr` | Rendered-from track reference | QuickTime File Format |
| `sabt` | HEVC tile track reference | ISO/IEC 14496-15:2017 |
| `sbas` | Scalable base track reference | ISO/IEC 14496-15:2017 |
| `scal` | Scalable extraction track reference | ISO/IEC 14496-15:2017 |
| `scpt` | Transcript track reference | QuickTime File Format |
| `shsc` | Shadow sync track reference | ISO/IEC 14496-12:2026 8.3.3.2, 8.6.3.1 |
| `ssrc` | Non-primary source track reference | QuickTime File Format |
| `subp` | VVC subpicture track reference | named by the MPEG FileFormatConformance suite; body not typed |
| `subt` | Subtitle track reference | ISO/IEC 14496-12:2026 8.3.3.4 |
| `swfr` | AVC switch-from track reference | ISO/IEC 14496-15:2017 |
| `swto` | AVC switch-to track reference | ISO/IEC 14496-15:2017 |
| `sync` | Synchronisation track reference | ISO/IEC 14496-14:2003 5.1.1 |
| `tbas` | HEVC tile base track reference | ISO/IEC 14496-15:2017 |
| `thmb` | Thumbnail track reference | ISO/IEC 14496-12:2026 8.3.3.4 |
| `tmcd` | Timecode track reference | QuickTime File Format |
| `v3ct` | V3C atlas tile track reference | MP4RA, V3C-SYS |
| `v3va` | V3C attribute video track reference | MP4RA, V3C-SYS |
| `v3vg` | V3C geometry video track reference | MP4RA, V3C-SYS |
| `v3vo` | V3C occupancy video track reference | MP4RA, V3C-SYS |
| `vdep` | Auxiliary depth video track reference | ISO/IEC 14496-12:2026 8.3.3.4 |
| `vplx` | Auxiliary parallax video track reference | ISO/IEC 14496-12:2026 8.3.3.4 |
| `vref` | VVC operating points sample group track reference | named by the MPEG FileFormatConformance suite; body not typed |
| `vreg` | VVC operating point entity group reference | named by the MPEG FileFormatConformance suite; body not typed |
| `vvcN` | VVC non-VCL track reference | named by the MPEG FileFormatConformance suite; body not typed |

## Track groups (5)

Typed as [`TrackGroupType`](https://docs.rs/isobmff/latest/isobmff/registered/enum.TrackGroupType.html) (`Other` carries any code not listed; it round-trips).

| Code | Meaning | Standard |
|---|---|---|
| `alte` | Alternative extraction source track group | ISO/IEC 14496-15:2019/Amd 1:2020 4.13 |
| `cstg` | Complete subset track group | ISO/IEC 14496-15:2017 9.5.1 |
| `msrc` | Multi-source presentation track group | ISO/IEC 14496-12:2026 8.3.4 |
| `snut` | VVC subpicture same-NAL-unit-type track group | named by the MPEG FileFormatConformance suite; body not typed |
| `ster` | Stereo pair track group | ISO/IEC 14496-12:2026 8.3.4 |

## Track selection attributes (17)

Typed as [`TrackSelectionType`](https://docs.rs/isobmff/latest/isobmff/registered/enum.TrackSelectionType.html) (`Other` carries any code not listed; it round-trips).

| Code | Meaning | Standard |
|---|---|---|
| `bitr` | Bitrate track selection attribute | ISO/IEC 14496-12:2026 8.10.3 |
| `bwas` | Bandwidth track selection attribute | ETSI TS 126 244 |
| `cdec` | Codec-type track selection attribute | ISO/IEC 14496-12:2026 8.10.3 |
| `cgsc` | Coarse-grain-scalable track selection attribute | ISO/IEC 14496-12:2026 8.10.3 |
| `fgsc` | Fine-grain-scalable track selection attribute | ISO/IEC 14496-12:2026 8.10.3 |
| `frar` | Frame-rate track selection attribute | ISO/IEC 14496-12:2026 8.10.3 |
| `lang` | Language track selection attribute | ETSI TS 126 244 |
| `mela` | Language track selection attribute | ISO/IEC 14496-12:2026 8.10.3 |
| `mpsz` | Maximum packet size track selection attribute | ISO/IEC 14496-12:2026 8.10.3 |
| `mtyp` | Media-type track selection attribute | ISO/IEC 14496-12:2026 8.10.3 |
| `nvws` | View-count track selection attribute | ISO/IEC 14496-12:2026 8.10.3 |
| `resc` | Region-of-interest-scalable track selection attribute | ISO/IEC 14496-12:2026 8.10.3 |
| `scsz` | Size track selection attribute | ISO/IEC 14496-12:2026 8.10.3 |
| `spsc` | Spatially-scalable track selection attribute | ISO/IEC 14496-12:2026 8.10.3 |
| `tesc` | Temporally-scalable track selection attribute | ISO/IEC 14496-12:2026 8.10.3 |
| `tile` | Tile track selection attribute | ISO/IEC 14496-15:2017 |
| `vwsc` | View-scalable track selection attribute | ISO/IEC 14496-12:2026 8.10.3 |

## Key namespaces (4)

Typed as [`KeyNamespace`](https://docs.rs/isobmff/latest/isobmff/registered/enum.KeyNamespace.html) (`Other` carries any code not listed; it round-trips).

| Code | Meaning | Standard |
|---|---|---|
| `mdta` | Reverse-DNS key namespace | QuickTime File Format |
| `me4c` | Metadata sample entry four-character key namespace | ISO/IEC 14496-12:2026 |
| `udta` | QuickTime user-data key namespace | QuickTime File Format |
| `uiso` | ISO user-data key namespace | ISO/IEC 14496-12:2026 |

## Schemes (8)

Typed as [`RestrictedSchemeType`](https://docs.rs/isobmff/latest/isobmff/registered/enum.RestrictedSchemeType.html) (`Other` carries any code not listed; it round-trips).

| Code | Meaning | Standard |
|---|---|---|
| `aSEI` | SEI-restricted video scheme | ISO/IEC 14496-15:2017 |
| `cpcm` | CPCM protected content scheme | ETSI TS 102 833 V1.2.1 5.4.1.2.2 |
| `csch` | Compatible scheme type | ISO/IEC 14496-12:2026 13.4.6 |
| `essg` | Essential sample group restricted scheme | ISO/IEC 14496-12:2026 13.4.6 |
| `odkm` | OMA DRM key management scheme | OMA DRM 2.0.1 |
| `spkt` | Sample-packed track restricted scheme | ISO/IEC 14496-12:2026 13.4.6 |
| `stvi` | Stereoscopic video restricted scheme | ISO/IEC 14496-12:2026 13.5.4 |
| `vvvc` | V3C video component restricted scheme | MP4RA, V3C-SYS |

## Auxiliary information types (2)

| Code | Meaning | Standard |
|---|---|---|
| `cbcs` |  |  |
| `cenc` |  |  |

## Colour types (5)

| Code | Meaning | Standard |
|---|---|---|
| `full` |  |  |
| `nclc` |  |  |
| `nclx` |  |  |
| `prof` |  |  |
| `rICC` |  |  |

## Data references (4)

| Code | Meaning | Standard |
|---|---|---|
| `imdt` |  |  |
| `snim` |  |  |
| `url` |  |  |
| `urn` |  |  |
<!-- END GENERATED: mp4-boxes-identifiers -->

[codec_config]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/codec-config.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/README.md
[encryption]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/encryption.md
[fragments]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/fragments.md
[hint_and_delivery]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/hint-and-delivery.md
[identifiers]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/identifiers.md
[index]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md
[metadata]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata.md
[metadata_tracks]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata-tracks.md
[movie_and_tracks]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/movie-and-tracks.md
[not_typed]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/not-typed.md
[other_boxes]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/other-boxes.md
[quicktime]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/quicktime.md
[sample_entries]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-entries.md
[sample_groups]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-groups.md
[sample_tables]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-tables.md
[still_images]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/still-images.md
