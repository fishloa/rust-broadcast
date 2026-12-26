# Crate map

Every crate in the `rust-broadcast` workspace: what it does, which standards it
implements, whether it is `no_std`, whether it is on crates.io, and what it
depends on. To find the crate for a task, start with
[WHAT-TO-USE.md](WHAT-TO-USE.md); for network protocols see
[PROTOCOLS.md](PROTOCOLS.md). For the per-standard view (which crate implements ETSI EN 300 468,
RFC 3550, SMPTE ST 337, ...) see [STANDARDS.md](STANDARDS.md). For the rules
each crate's own README follows, see [DOC-STANDARD.md](DOC-STANDARD.md).

The part of this page between the `GENERATED` markers is produced by
[`tools/gen-crate-index.py`](../tools/gen-crate-index.py) from each crate's
`Cargo.toml`, the `no_std` build list in `.github/workflows/ci.yml`, and the
editorial fields in [`crates-index.toml`](crates-index.toml). CI runs
`python3 tools/gen-crate-index.py --check`, so the tables cannot drift from the
code. To change a description, edit `crates-index.toml` (or the crate's
`Cargo.toml`) and re-run the generator; do not edit the generated block by hand.
Whether a crate is on crates.io cannot be read from the repository: it is the
`crates_io` field of `crates-index.toml`, which
`python3 tools/gen-crate-index.py --verify-live` compares with crates.io before
every release ([RELEASE-AUDIT.md](RELEASE-AUDIT.md)).

## Outside the workspace

### Python bindings

The binding lives under [`bindings/`](../bindings/), is **not** a workspace
member (it has its own MSRV and `Cargo.lock`) and depends on the *published*
crates by version, not by path.

| Package | What it does | Depends on (crates.io) | PyPI |
|---|---|---|---|
| [`dvb-si-py`](../bindings/python/) | PyO3/maturin bindings: `parse_section(bytes) -> dict`, plus `Demux` and `T2miDemux` classes. Read-only: parse, then serde JSON, then Python objects. | `dvb-si` 15, `dvb-t2mi` 15 | [`dvb-si-py`](https://pypi.org/project/dvb-si-py/) |

It follows new versions of its Rust dependencies later than the workspace does:
compare the table above with the in-tree versions below.

## The crates

<!-- BEGIN GENERATED: crate-index (tools/gen-crate-index.py) -->
**77 workspace members.** 72 are on crates.io; 50 are proven `no_std` by CI (built with `--no-default-features` for `thumbv7em-none-eabi`). Versions below are the **in-tree** versions on this branch; the badge shows what crates.io currently serves.

### Overview

| Crate | What it does | In-tree version | crates.io | `no_std` (CI) | Layer | Status |
|---|---|---|---|---|---|---|
| [`broadcast-core`](#broadcast-core) | Frozen contract: Parse/Serialize, the Stage contract, checked field widths, bit I/O, shared errors, the checked wire cursor, damage report, timescale and the CENC scheme identity. | 0.1.2 | [![crates.io](https://img.shields.io/crates/v/broadcast-core.svg)](https://crates.io/crates/broadcast-core) | no | 0 | on crates.io |
| [`broadcast-codec`](#broadcast-codec) | Codec seam: raw frame types, object-safe sans-IO Decoder/Encoder traits, and the registry that chooses among providers; holds no codec. | 0.1.1 | [![crates.io](https://img.shields.io/crates/v/broadcast-codec.svg)](https://crates.io/crates/broadcast-codec) | no | 1 | on crates.io |
| [`broadcast-common`](#broadcast-common) | CRC-32/MPEG-2, BCD/time/hex/base64 codecs, modular and 33-bit clock arithmetic, KLV/BER, bounded reads and the bounded XML reader. | 15.3.0 | [![crates.io](https://img.shields.io/crates/v/broadcast-common.svg)](https://crates.io/crates/broadcast-common) | yes | 1 | on crates.io |
| [`broadcast-bitstream`](#broadcast-bitstream) | Codec bitstream parsers: exp-Golomb/RBSP reader, NAL classification, Annex B conversion, access units, parameter sets, slice headers, interlace and HDR facts below the muxing hub. | 0.2.2 | [![crates.io](https://img.shields.io/crates/v/broadcast-bitstream.svg)](https://crates.io/crates/broadcast-bitstream) | no | 2 | on crates.io |
| [`broadcast-net`](#broadcast-net) | Runtime foundation: retry/reconnect schedules, timeouts, ABR choice, UDP options, byte spans and HTTP range/Date/URL helpers. | 0.2.1 | [![crates.io](https://img.shields.io/crates/v/broadcast-net.svg)](https://crates.io/crates/broadcast-net) | yes | 3 | on crates.io |
| [`broadcast-auth`](#broadcast-auth) | Shared HTTP/RTSP auth: Basic/Digest/Bearer client credentials and a server-side challenge+verify Verifier. | 0.11.0 | [![crates.io](https://img.shields.io/crates/v/broadcast-auth.svg)](https://crates.io/crates/broadcast-auth) | no | 4 | on crates.io |
| [`mpeg-ts`](#mpeg-ts) | MPEG-2 TS packets, adaptation field, PCR, PSI section reassembly + packetisation, resync. | 0.12.2 | [![crates.io](https://img.shields.io/crates/v/mpeg-ts.svg)](https://crates.io/crates/mpeg-ts) | yes | 2 | on crates.io |
| [`mpeg-pes`](#mpeg-pes) | PES depacketization and 33-bit PTS/DTS, with a per-PID PES assembler. | 0.11.1 | [![crates.io](https://img.shields.io/crates/v/mpeg-pes.svg)](https://crates.io/crates/mpeg-pes) | yes | 3 | on crates.io |
| [`dvb-stream`](#dvb-stream) | Async/tokio stream adapters: SI sections and T2-MI events from files, TCP or UDP multicast. | 0.13.1 | [![crates.io](https://img.shields.io/crates/v/dvb-stream.svg)](https://crates.io/crates/dvb-stream) | no | 4 | on crates.io |
| [`mpeg-ps`](#mpeg-ps) | MPEG-2 Program Stream: pack header (42-bit SCR), system header, program stream map. | 0.12.2 | [![crates.io](https://img.shields.io/crates/v/mpeg-ps.svg)](https://crates.io/crates/mpeg-ps) | yes | 4 | on crates.io |
| [`dvb-bbframe`](#dvb-bbframe) | DVB-S2 / S2X / T2 BBFRAME headers and user-packet extraction (NM and HEM). | 17.5.0 | [![crates.io](https://img.shields.io/crates/v/dvb-bbframe.svg)](https://crates.io/crates/dvb-bbframe) | yes | 2 | on crates.io |
| [`dvb-si`](#dvb-si) | DVB Service Information + MPEG-2 PSI: every table and descriptor, DSM-CC carousel, Annex A text, SiDemux. | 17.5.0 | [![crates.io](https://img.shields.io/crates/v/dvb-si.svg)](https://crates.io/crates/dvb-si) | yes | 3 | on crates.io |
| [`dvb-t2mi`](#dvb-t2mi) | DVB-T2 Modulator Interface (T2-MI): all packet types and a feed-and-iterate pump. | 17.5.0 | [![crates.io](https://img.shields.io/crates/v/dvb-t2mi.svg)](https://crates.io/crates/dvb-t2mi) | yes | 3 | on crates.io |
| [`dvb-conformance`](#dvb-conformance) | ETSI TR 101 290 transport-stream conformance monitor (priority 1, 2 and 3 indicators). | 17.5.0 | [![crates.io](https://img.shields.io/crates/v/dvb-conformance.svg)](https://crates.io/crates/dvb-conformance) | yes | 4 | on crates.io |
| [`dvb-simulcrypt`](#dvb-simulcrypt) | DVB SimulCrypt head-end message framing: generic TLV message plus ECMG<->SCS and EMMG/PDG<->MUX registries. | 0.12.0 | [![crates.io](https://img.shields.io/crates/v/dvb-simulcrypt.svg)](https://crates.io/crates/dvb-simulcrypt) | yes | 1 | on crates.io |
| [`dvb-csa`](#dvb-csa) | DVB Common Scrambling Algorithm (CSA2) block + stream cipher, with a bitsliced batch path. | 0.11.0 | [![crates.io](https://img.shields.io/crates/v/dvb-csa.svg)](https://crates.io/crates/dvb-csa) | yes | 3 | on crates.io |
| [`dvb-ci`](#dvb-ci) | DVB Common Interface (EN 50221) APDUs, session/transport PDUs, CI Plus extensions, CA_PMT builder. | 0.16.0 | [![crates.io](https://img.shields.io/crates/v/dvb-ci.svg)](https://crates.io/crates/dvb-ci) | yes | 4 | on crates.io |
| [`dvb-ci-runtime`](#dvb-ci-runtime) | EN 50221 driver runtime: device I/O, TPDU/SPDU poll loop, resource state machines, CAM hot-plug. | 0.29.0 | [![crates.io](https://img.shields.io/crates/v/dvb-ci-runtime.svg)](https://crates.io/crates/dvb-ci-runtime) | no | 5 | on crates.io |
| [`cc-data`](#cc-data) | Closed-caption cc_data() carriage: typed CEA-608/708 triplets, 608/708 split, optional decode. | 0.12.1 | [![crates.io](https://img.shields.io/crates/v/cc-data.svg)](https://crates.io/crates/cc-data) | yes | 1 | on crates.io |
| [`dvb-subtitle`](#dvb-subtitle) | DVB bitmap subtitling segments (page/region/CLUT/object/DDS/disparity) and pixel-data sub-blocks. | 0.11.1 | [![crates.io](https://img.shields.io/crates/v/dvb-subtitle.svg)](https://crates.io/crates/dvb-subtitle) | yes | 2 | on crates.io |
| [`dvb-vbi`](#dvb-vbi) | VBI data in DVB PES (VPS, WSS, closed captioning, teletext, monochrome samples) plus the EN 300 706 teletext page decode. | 0.10.1 | [![crates.io](https://img.shields.io/crates/v/dvb-vbi.svg)](https://crates.io/crates/dvb-vbi) | yes | 2 | on crates.io |
| [`ttml-subtitle`](#ttml-subtitle) | W3C TTML2 / IMSC 1.1 timed-text parser, serializer and profile validator. | 0.11.1 | [![crates.io](https://img.shields.io/crates/v/ttml-subtitle.svg)](https://crates.io/crates/ttml-subtitle) | yes | 2 | on crates.io |
| [`broadcast-subtitle`](#broadcast-subtitle) | Timed subtitle events for a player: DVB bitmap and teletext subtitles as Show/Clear events. | 0.1.0 | [![crates.io](https://img.shields.io/crates/v/broadcast-subtitle.svg)](https://crates.io/crates/broadcast-subtitle) | yes | 4 | on crates.io |
| [`st291`](#st291) | SMPTE ST 291-1 ancillary (ANC) data packets over ST 2038 (TS/PES) and RFC 8331 / ST 2110-40 (RTP). | 0.11.1 | [![crates.io](https://img.shields.io/crates/v/st291.svg)](https://crates.io/crates/st291) | yes | 4 | on crates.io |
| [`caption-convert`](#caption-convert) | Caption conversion: CEA-608/708 and EBU Teletext to WebVTT/SRT, WebVTT<->SRT. | 0.11.1 | [![crates.io](https://img.shields.io/crates/v/caption-convert.svg)](https://crates.io/crates/caption-convert) | yes | 5 | on crates.io |
| [`scte104`](#scte104) | SCTE 104 automation-to-compression messages: single/multiple operation messages and the DPI operations. | 0.11.0 | [![crates.io](https://img.shields.io/crates/v/scte104.svg)](https://crates.io/crates/scte104) | yes | 1 | on crates.io |
| [`scte35-splice`](#scte35-splice) | SCTE 35 splice_info_section: every splice command and descriptor, segmentation tables, builders. | 9.2.0 | [![crates.io](https://img.shields.io/crates/v/scte35-splice.svg)](https://crates.io/crates/scte35-splice) | yes | 3 | on crates.io |
| [`timed-metadata`](#timed-metadata) | Convert SCTE 35 to/from DASH emsg and to HLS EXT-X-DATERANGE; 33-bit PTS wrap unrolling. | 0.14.0 | [![crates.io](https://img.shields.io/crates/v/timed-metadata.svg)](https://crates.io/crates/timed-metadata) | yes | 4 | on crates.io |
| [`broadcast-matroska`](#broadcast-matroska) | EBML (RFC 8794) and Matroska/WebM (RFC 9559) element syntax: the typed element tree, blocks and all lacing forms, no_std. | 0.2.1 | [![crates.io](https://img.shields.io/crates/v/broadcast-matroska.svg)](https://crates.io/crates/broadcast-matroska) | yes | 1 | on crates.io |
| [`isobmff`](#isobmff) | ISO/IEC 14496-12:2026 (ISO BMFF) box syntax plus the sans-IO MP4 reader and writers: sample tables, fragments, CENC boxes, emsg, typed metadata, private-box registry. | 0.2.3 | [![crates.io](https://img.shields.io/crates/v/isobmff.svg)](https://crates.io/crates/isobmff) | yes | 1 | on crates.io |
| [`broadcast-hls`](#broadcast-hls) | HLS (M3U8) playlist syntax: media/master playlists, LL-HLS tags, I-frame variants, CENC/CBCS EXT-X-KEY. | 0.11.1 | [![crates.io](https://img.shields.io/crates/v/broadcast-hls.svg)](https://crates.io/crates/broadcast-hls) | yes | 2 | on crates.io |
| [`broadcast-smooth`](#broadcast-smooth) | Microsoft Smooth Streaming (MS-SSTR) client Manifest: typed model with parse and serialize. | 0.5.1 | [![crates.io](https://img.shields.io/crates/v/broadcast-smooth.svg)](https://crates.io/crates/broadcast-smooth) | no | 2 | on crates.io |
| [`isobmff-private-format`](#isobmff-private-format) | Worked example: one private ISO BMFF box and one private sample entry registered with `isobmff` from outside the crate. | 0.1.0 | — | no | 2 | internal, `publish = false` |
| [`isobmff-tokio`](#isobmff-tokio) | Async (tokio) driver over the isobmff sans-IO MP4 reader. | 0.2.0 | [![crates.io](https://img.shields.io/crates/v/isobmff-tokio.svg)](https://crates.io/crates/isobmff-tokio) | no | 2 | on crates.io |
| [`container-probe`](#container-probe) | Container-format detection over a byte prefix, with scored evidence and an explicit Ambiguous verdict. | 0.8.2 | [![crates.io](https://img.shields.io/crates/v/container-probe.svg)](https://crates.io/crates/container-probe) | yes | 3 | on crates.io |
| [`transmux`](#transmux) | Any-to-any container remux hub: TS/fMP4/PS/WebM/FLV/RTMP in, CMAF/MP4/TS/HLS/DASH/LL-*/Smooth out. | 0.35.4 | [![crates.io](https://img.shields.io/crates/v/transmux.svg)](https://crates.io/crates/transmux) | yes | 5 | on crates.io |
| [`broadcast-cpix`](#broadcast-cpix) | DASH-IF CPIX 2.3 content-key document model, bounded reader, canonical writer and key decryptor. | 0.1.1 | [![crates.io](https://img.shields.io/crates/v/broadcast-cpix.svg)](https://crates.io/crates/broadcast-cpix) | no | 2 | on crates.io |
| [`broadcast-dash`](#broadcast-dash) | MPEG-DASH (ISO/IEC 23009-1) manifest syntax: the MPD model, its bounded parser, the SegmentTemplate grammar and the xs:duration reader. | 0.5.1 | [![crates.io](https://img.shields.io/crates/v/broadcast-dash.svg)](https://crates.io/crates/broadcast-dash) | no | 2 | on crates.io |
| [`buffering-runtime`](#buffering-runtime) | Sans-IO live-TS playout buffer controller: jitter measurement, stall memory, start/pause/resume decisions. | 0.7.1 | [![crates.io](https://img.shields.io/crates/v/buffering-runtime.svg)](https://crates.io/crates/buffering-runtime) | yes | 2 | on crates.io |
| [`rtp-packet`](#rtp-packet) | RTP fixed header, CSRC list, generic header extension, RTCP SR/RR/SDES/BYE/APP, Generic NACK and compound packets, RTP payload formats (H.264, AAC-hbr, KLV, MP2T) and a reorder buffer; optional RFC 8285 extensions and AV3A payload. | 0.11.1 | [![crates.io](https://img.shields.io/crates/v/rtp-packet.svg)](https://crates.io/crates/rtp-packet) | yes | 3 | on crates.io |
| [`rist-runtime`](#rist-runtime) | RIST Simple Profile RTCP messages and retransmission engine, and the Main Profile tunnel with pre-shared-key encryption. | 0.11.1 | [![crates.io](https://img.shields.io/crates/v/rist-runtime.svg)](https://crates.io/crates/rist-runtime) | yes | 4 | on crates.io |
| [`rtmp-runtime`](#rtmp-runtime) | Sans-IO RTMP 1.0 publish and play engine, both server and client: handshake, chunk stream, AMF0 commands. | 0.14.2 | [![crates.io](https://img.shields.io/crates/v/rtmp-runtime.svg)](https://crates.io/crates/rtmp-runtime) | yes | 4 | on crates.io |
| [`srt-runtime`](#srt-runtime) | SRT packet codecs, HSv5 handshake (caller/listener/rendezvous), ARQ, TSBPD, LiveCC/FileCC, optional crypto. | 0.14.1 | [![crates.io](https://img.shields.io/crates/v/srt-runtime.svg)](https://crates.io/crates/srt-runtime) | yes | 4 | on crates.io |
| [`st2022`](#st2022) | SMPTE ST 2022-6 HBRMT (SDI over IP) RTP payload header and the ST 2022-7 seamless switching merger. | 0.7.1 | [![crates.io](https://img.shields.io/crates/v/st2022.svg)](https://crates.io/crates/st2022) | yes | 4 | on crates.io |
| [`rtsp-runtime`](#rtsp-runtime) | Sans-IO RTSP 1.0 and 2.0 client and server engines, interleaved RTP/RTCP, Basic/Digest/Bearer client auth. | 0.16.1 | [![crates.io](https://img.shields.io/crates/v/rtsp-runtime.svg)](https://crates.io/crates/rtsp-runtime) | no | 5 | on crates.io |
| [`webrtc-runtime`](#webrtc-runtime) | Sans-IO WHIP + WHEP HTTP signalling: SDP offer/answer, Trickle ICE, ICE restart, session lifecycle. | 0.12.1 | [![crates.io](https://img.shields.io/crates/v/webrtc-runtime.svg)](https://crates.io/crates/webrtc-runtime) | no | 5 | on crates.io |
| [`dash-runtime`](#dash-runtime) | Sans-IO MPEG-DASH player over broadcast-dash's MPD model and parser: segment addressing, UTC clock, live-edge arithmetic and a client for static and dynamic presentations. | 0.9.2 | [![crates.io](https://img.shields.io/crates/v/dash-runtime.svg)](https://crates.io/crates/dash-runtime) | no | 7 | on crates.io |
| [`dvr-runtime`](#dvr-runtime) | Sans-IO DVR archive: one append-only HLS playlist per period over one media file, a plan-based roll/retention writer, catch-up read planning and an optional blocking std::fs adapter. | 0.3.2 | [![crates.io](https://img.shields.io/crates/v/dvr-runtime.svg)](https://crates.io/crates/dvr-runtime) | no | 7 | on crates.io |
| [`hls-runtime`](#hls-runtime) | Sans-IO HLS and Low-Latency HLS client and origin engines; the caller makes every request. | 0.18.2 | [![crates.io](https://img.shields.io/crates/v/hls-runtime.svg)](https://crates.io/crates/hls-runtime) | yes | 7 | on crates.io |
| [`smooth-runtime`](#smooth-runtime) | Sans-IO Smooth Streaming client engine: manifest refresh, stream selection, chunk plans, track discovery, retry, live join and discontinuity. | 0.6.2 | [![crates.io](https://img.shields.io/crates/v/smooth-runtime.svg)](https://crates.io/crates/smooth-runtime) | no | 7 | on crates.io |
| [`broadcast-client`](#broadcast-client) | One sans-IO client session that plays HLS, DASH, Smooth, RTSP, RTMP, SRT, and MPEG-TS over HTTP, UDP or RTP. | 0.11.0 | [![crates.io](https://img.shields.io/crates/v/broadcast-client.svg)](https://crates.io/crates/broadcast-client) | no | 8 | on crates.io |
| [`ssai-runtime`](#ssai-runtime) | Sans-IO SCTE 35 server-side ad insertion core with HLS Interstitials rendering. | 0.10.0 | [![crates.io](https://img.shields.io/crates/v/ssai-runtime.svg)](https://crates.io/crates/ssai-runtime) | yes | 3 | on crates.io |
| [`dvb-tools`](#dvb-tools) | DVB stream analyzer CLI: dump / services / epg / pids / t2mi. | 17.5.0 | [![crates.io](https://img.shields.io/crates/v/dvb-tools.svg)](https://crates.io/crates/dvb-tools) | no | 4 | on crates.io |
| [`playout-runtime`](#playout-runtime) | Sans-IO linear channel playout: schedule model, transition planning, SCTE 35 splice_insert emission points. | 0.10.0 | [![crates.io](https://img.shields.io/crates/v/playout-runtime.svg)](https://crates.io/crates/playout-runtime) | yes | 4 | on crates.io |
| [`ts-remux`](#ts-remux) | MPEG-2 TS remultiplexer: N inputs (SPTS or MPTS) to one constant-bitrate MPTS with PID remap, regenerated PAT/PMT/CAT/SDT and PCR recomputed from the output slot. | 0.2.2 | [![crates.io](https://img.shields.io/crates/v/ts-remux.svg)](https://crates.io/crates/ts-remux) | yes | 4 | on crates.io |
| [`ts-fix`](#ts-fix) | MPEG-2 TS repair/remux engine and CLI: continuity, PID filter, PAT/PMT regen, stuffing, PCR restamp. | 0.13.2 | [![crates.io](https://img.shields.io/crates/v/ts-fix.svg)](https://crates.io/crates/ts-fix) | yes | 5 | on crates.io |
| [`media-doctor`](#media-doctor) | Media diagnostics: lint-style TS checks, HLS/DASH/fMP4/CMAF validation, optional Prometheus endpoint and CLI. | 0.20.2 | [![crates.io](https://img.shields.io/crates/v/media-doctor.svg)](https://crates.io/crates/media-doctor) | yes | 6 | on crates.io |
| [`media-plane`](#media-plane) | The live-origin spine: dialers/listeners, byte stages, ingest sessions and the Trunk ring hub with DVR retention. | 0.16.2 | [![crates.io](https://img.shields.io/crates/v/media-plane.svg)](https://crates.io/crates/media-plane) | yes | 6 | on crates.io |
| [`compliance-probe`](#compliance-probe) | Live TR 101 290 + PCR-drift + SCTE 35 cue-sanity probe over a media-plane Trunk, exported as metrics. | 0.13.2 | [![crates.io](https://img.shields.io/crates/v/compliance-probe.svg)](https://crates.io/crates/compliance-probe) | yes | 7 | on crates.io |
| [`multimux`](#multimux) | Multi-input, multi-output just-in-time repackaging HTTP origin (tokio + axum). | 0.25.0 | [![crates.io](https://img.shields.io/crates/v/multimux.svg)](https://crates.io/crates/multimux) | no | 9 | on crates.io |
| [`multimux-cli`](#multimux-cli) | The multimux command-line binary: JSON multi-route config or a single-route RTSP quick start. | 0.23.0 | [![crates.io](https://img.shields.io/crates/v/multimux-cli.svg)](https://crates.io/crates/multimux-cli) | no | 10 | on crates.io |
| [`rdd29`](#rdd29) | SMPTE RDD 29 Dolby Atmos bitstream: frame/element framing plus bed/object metadata. | 0.10.0 | [![crates.io](https://img.shields.io/crates/v/rdd29.svg)](https://crates.io/crates/rdd29) | yes | 1 | on crates.io |
| [`st337`](#st337) | SMPTE ST 337 non-PCM audio/data burst framing over AES3. | 0.9.0 | [![crates.io](https://img.shields.io/crates/v/st337.svg)](https://crates.io/crates/st337) | yes | 1 | on crates.io |
| [`st12-1`](#st12-1) | SMPTE ST 12-1 Linear Timecode: the 80-bit LTC codeword. | 0.9.0 | [![crates.io](https://img.shields.io/crates/v/st12-1.svg)](https://crates.io/crates/st12-1) | yes | 2 | on crates.io |
| [`st377-1`](#st377-1) | SMPTE ST 377-1 MXF: KLV, partition/primer packs, structural metadata, OP1a packages, random index pack. | 0.10.0 | [![crates.io](https://img.shields.io/crates/v/st377-1.svg)](https://crates.io/crates/st377-1) | yes | 2 | on crates.io |
| [`rmt-flute`](#rmt-flute) | ALC/LCT/FLUTE/NORM multicast object-delivery wire formats. | 0.12.0 | [![crates.io](https://img.shields.io/crates/v/rmt-flute.svg)](https://crates.io/crates/rmt-flute) | yes | 1 | on crates.io |
| [`atsc3-route`](#atsc3-route) | ARCHIVED (maintenance only): ATSC 3.0 ROUTE header-extension constants, FEC payload IDs, codepoint table. | 0.8.0 | [![crates.io](https://img.shields.io/crates/v/atsc3-route.svg)](https://crates.io/crates/atsc3-route) | yes | 2 | archived, on crates.io |
| [`dvb-mabr`](#dvb-mabr) | DVB multicast ABR session-configuration XML parser/serializer. | 0.9.0 | [![crates.io](https://img.shields.io/crates/v/dvb-mabr.svg)](https://crates.io/crates/dvb-mabr) | yes | 2 | on crates.io |
| [`ule`](#ule) | ULE: IP over MPEG-2 TS (SNDU framing, extension headers, TS de-fragmentation). | 0.11.0 | [![crates.io](https://img.shields.io/crates/v/ule.svg)](https://crates.io/crates/ule) | yes | 3 | on crates.io |
| [`broadcast-loudness`](#broadcast-loudness) | EBU R 128 / ITU-R BS.1770-5 loudness: integrated, momentary, short-term, LRA, true peak. | 0.11.0 | [![crates.io](https://img.shields.io/crates/v/broadcast-loudness.svg)](https://crates.io/crates/broadcast-loudness) | yes | 1 | on crates.io |
| [`mp4-emsg`](#mp4-emsg) | Deprecated tombstone: the emsg box moved to isobmff::emsg. | 0.10.0 | [![crates.io](https://img.shields.io/crates/v/mp4-emsg.svg)](https://crates.io/crates/mp4-emsg) | no | 0 | archived, on crates.io |
| [`rtcp-packet`](#rtcp-packet) | Deprecated tombstone: RTCP packets moved to rtp_packet::rtcp. | 0.7.0 | [![crates.io](https://img.shields.io/crates/v/rtcp-packet.svg)](https://crates.io/crates/rtcp-packet) | no | 0 | archived, on crates.io |
| [`test-alloc`](#test-alloc) | Counting/capping GlobalAlloc wrappers for allocation-bound tests. | 0.1.0 | — | no | 0 | internal, `publish = false` |
| [`tshttp-runtime`](#tshttp-runtime) | Deprecated tombstone: TS-over-HTTP moved to broadcast_client::Session. | 0.3.0 | [![crates.io](https://img.shields.io/crates/v/tshttp-runtime.svg)](https://crates.io/crates/tshttp-runtime) | no | 0 | archived, on crates.io |
| [`workspace-guards`](#workspace-guards) | Workspace-wide lexical source guards with per-crate data tables. | 0.1.0 | — | no | 0 | internal, `publish = false` |
| [`test-fixtures`](#test-fixtures) | Shared loader for the workspace fixtures/ directory, plus deadline-bounded external-tool process helpers. | 0.1.0 | — | no | 1 | internal, `publish = false` |
| [`test-harness`](#test-harness) | Shared test harnesses for workspace integration tests (DASH loopback simulator, RTMP play peer, fmp4_split). | 0.1.0 | — | no | 9 | internal, `publish = false` |

### Foundation

Shared traits and helpers every other crate builds on.

#### broadcast-core

The stable floor every wire crate builds on: the symmetric `Parse<'a>` / `ParsePrefix<'a>` / `Serialize` traits, the streaming `Stage` contract and its `Instant`, the decimal `units`, the checked field-width helpers (`len`), MSB-first bit I/O (`bits`), the shared error kinds (`error`), typed reserved-bit fields (`reserved`), the media `timescale` codec, the container-independent CENC scheme identity, the damage report (`damage`) and the checked wire cursor (`wire`: `Reader`, `Writer`, `field`), plus the `impl_spec_display!` macro. `#![no_std]` + `alloc`, no non-optional dependency; the public API is meant to be frozen (pinned by the `core_api_pin` guard). Versioned independently.

- **Standards:** ISO/IEC 23001-7 scheme identity (`cenc`); no format of its own
- **Cargo description:** Frozen wire-format contract for the rust-broadcast crates: symmetric Parse/Serialize traits, checked field-width helpers, MSB-first bit I/O, reserved-bit fields, media timescales, the shared error kinds and the CENC scheme identity. no_std + alloc.
- **Version (in-tree):** 0.1.2 · **Status:** on crates.io · **`no_std` proven in CI:** no · **Layer:** 0
- **Depends on (workspace):** none
- **Used by (workspace):** 68 workspace crates
- **Links:** [README](../broadcast-core/README.md) · [CHANGELOG](../broadcast-core/CHANGELOG.md) · [docs + spec pointer](../broadcast-core/docs/) · [crates.io](https://crates.io/crates/broadcast-core) · [docs.rs](https://docs.rs/broadcast-core)

#### broadcast-codec

The vocabulary an outside codec library exchanges with the workspace: `CodecId`/`CodecParameters`, `Packet`, `AudioFrame`/`VideoFrame` with private fields and checked constructors, the object-safe sans-IO `Decoder`/`Encoder` traits driven by one send/receive/finish contract, and the provider registry the application builds (`CodecProvider`, `CodecDescriptor`, `EncoderConfig`, `Registry`, `Preference`, `Fallback`) so several adapters can be linked and chosen between per codec, with no static registry and no link-time registration. A run-time inventory (`ProviderInfo`, profiles, `Availability`/`Probe`, `Registry::inventory`, `render_inventory`) says where each implementation comes from, under what terms and whether it opens here without probing unless asked; a format `CodecId` does not name is preferred and listed through `other:<8 hex digits>`. It holds no codec; the API is 0.x and expected to change.

- **Standards:** none (codec seam; no wire format of its own)
- **Cargo description:** Codec seam for rust-broadcast: raw audio/video frame types, the sans-IO Decoder/Encoder traits an outside codec plugs into, and the registry that chooses among providers. Holds no codec itself. no_std + alloc.
- **Version (in-tree):** 0.1.1 · **Status:** on crates.io · **`no_std` proven in CI:** no · **Layer:** 1
- **Depends on (workspace):** [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** [`transmux`](#transmux)
- **Links:** [README](../broadcast-codec/README.md) · [CHANGELOG](../broadcast-codec/CHANGELOG.md) · [docs + spec pointer](../broadcast-codec/docs/) · [crates.io](https://crates.io/crates/broadcast-codec) · [docs.rs](https://docs.rs/broadcast-codec)

#### broadcast-common

Shared foundations above the frozen `broadcast-core` contract: the MPEG-2 CRC-32, BCD/MJD time and hex codecs, `modular` wrap-safe counter arithmetic, `clock33` wrapping 33-bit PTS/DTS arithmetic and the 27 MHz PCR clock, KLV and BER lengths, bounded whole-document reads, the type-erased registry face, and the bounded quick-xml tree reader. The `Stage` contract and the decimal units live in `broadcast-core`; the runtime and HTTP modules in `broadcast-net`. It re-exports nothing from `broadcast-core` and implements no protocol on its own. Versioned independently of the DVB lockstep.

- **Standards:** ISO/IEC 13818-1 CRC-32 (Annex A)
- **Cargo description:** Foundation for the rust-broadcast crates: CRC-32/MPEG-2, BCD + MJD time codecs, hex and base64 codecs, 33-bit/PCR clock arithmetic, wrap-safe modular counters, SDP media sections and the bounded XML reader. no_std + alloc.
- **Version (in-tree):** 15.3.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 1
- **Depends on (workspace):** [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** 50 workspace crates
- **Links:** [README](../broadcast-common/README.md) · [CHANGELOG](../broadcast-common/CHANGELOG.md) · [crates.io](https://crates.io/crates/broadcast-common) · [docs.rs](https://docs.rs/broadcast-common)

#### broadcast-bitstream

The codec-bitstream layer, so a project that only splits, classifies or describes video does not take the muxing hub: the owning exp-Golomb/RBSP reader over `broadcast_core::bits`, NAL classification with its own `NalCodec`/`AvcNalUnitType`/`HevcNalUnitType`, key-frame/IRAP/random-access detection, the SEI walk and ATSC A/53 caption extraction, Annex B and length-prefixed NAL iteration/conversion, and the incremental `AccessUnitSplitter` whose open-NAL bound is the caller's. The SPS/VUI decoders and coded picture facts, the H.264 slice-header/PPS parsers and the field-pair classifier, the per-access-unit interlace facts, the HDR10+ ST 2094-40 model with its serializer and the HDR10 static metadata SEI codec all live here too, plus the ISOBMFF codec-configuration glue (`avcC` construction, RFC 6381 strings) behind the optional `isobmff` feature. Facts-only in this version (recorded exception in `docs/CRATE-ACCEPTANCE.md`); the audio parsers follow. `no_std`+`alloc`, depends only on `broadcast-core`, `thiserror` and `memchr` (plus optional `serde`/`isobmff`).

- **Standards:** ITU-T H.264 §7.3/§7.4/§9.1 (incl. §7.3.2.2 PPS and §7.3.3 slice header), ITU-T H.265 §7.3/§7.4/§9.2.2, H.264/H.265 Annex D/E (pic_timing, VUI); ISO/IEC 14496-15:2017 §4.3.3 and §5.3.3.1.2 (length-prefix conversion, avcC); SMPTE ST 2094-40 (HDR10+); ITU-T H.265 D.2.28/D.2.35 (mdcv/clli); ATSC A/53 Part 4 (caption SEI)
- **Cargo description:** Codec bitstream parsers for rust-broadcast: the exp-Golomb/RBSP bit reader, NAL classification, SPS/slice/interlace facts, HDR metadata, AAC AudioSpecificConfig and ADTS, AC-3/E-AC-3, AC-4, DTS core, MHAS framing, the MPEG-2 video sequence header and the MPEG-1/2/2.5 audio frame header, plus the AFD and bar data the video codecs carry, AV1 OBU and frame headers and VP9 frame headers and superframes. Parses facts only; holds no decoder. no_std + alloc.
- **Version (in-tree):** 0.2.2 · **Status:** on crates.io · **`no_std` proven in CI:** no · **Layer:** 2
- **Depends on (workspace):** [`broadcast-core`](#broadcast-core), [`isobmff`](#isobmff)
- **Used by (workspace):** [`broadcast-client`](#broadcast-client), [`container-probe`](#container-probe), [`dvb-conformance`](#dvb-conformance), [`dvb-si`](#dvb-si), [`dvb-tools`](#dvb-tools), [`media-doctor`](#media-doctor), [`media-plane`](#media-plane), [`smooth-runtime`](#smooth-runtime), [`test-harness`](#test-harness), [`transmux`](#transmux)
- **Links:** [README](../broadcast-bitstream/README.md) · [CHANGELOG](../broadcast-bitstream/CHANGELOG.md) · [docs + spec pointer](../broadcast-bitstream/docs/) · [crates.io](https://crates.io/crates/broadcast-bitstream) · [docs.rs](https://docs.rs/broadcast-bitstream)

#### broadcast-net

The policy and network vocabulary that the sans-IO runtimes, clients and the origin share and no wire format needs: `backoff` (the one retry and give-up owner), `failures`, `timeouts`, `abr`, `net` (UDP socket options as data), `range`/`range_request`/`content_range`, `http_date`, `url_ref`, `mono_utc` and `weighted_queue`. It reads no clock, opens no socket and carries no default number; a workspace guard keeps every wire and syntax crate from depending on it. Moved out of `broadcast-common` so a policy change no longer forces a major release on the parsers.

- **Standards:** RFC 9110 (Range, Content-Range, HTTP-date), RFC 3986 reference resolution; policy vocabulary otherwise
- **Cargo description:** Runtime foundation for the rust-broadcast network crates: retry and reconnect schedules, connection timeouts, ABR variant choice, UDP socket options, the HTTP Range header, HTTP range, Date and URL helpers. No wire format.
- **Version (in-tree):** 0.2.1 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 3
- **Depends on (workspace):** [`broadcast-core`](#broadcast-core), [`broadcast-dash`](#broadcast-dash)
- **Used by (workspace):** [`broadcast-auth`](#broadcast-auth), [`broadcast-client`](#broadcast-client), [`dash-runtime`](#dash-runtime), [`dvb-stream`](#dvb-stream), [`dvr-runtime`](#dvr-runtime), [`hls-runtime`](#hls-runtime), [`media-doctor`](#media-doctor), [`media-plane`](#media-plane), [`multimux`](#multimux), [`rtmp-runtime`](#rtmp-runtime), [`rtsp-runtime`](#rtsp-runtime), [`smooth-runtime`](#smooth-runtime), [`srt-runtime`](#srt-runtime), [`test-harness`](#test-harness), [`webrtc-runtime`](#webrtc-runtime)
- **Links:** [README](../broadcast-net/README.md) · [CHANGELOG](../broadcast-net/CHANGELOG.md) · [docs + spec pointer](../broadcast-net/docs/) · [crates.io](https://crates.io/crates/broadcast-net) · [docs.rs](https://docs.rs/broadcast-net)

#### broadcast-auth

One credentials model and one challenge-response helper for clients, plus one server-side `Verifier` (including a reverse-proxy `forwarded` scheme), used by `rtsp-runtime`, `hls-runtime` and `multimux`. Basic/Digest challenge parsing is delegated to the `http-auth` crate.

- **Standards:** RFC 7235, RFC 7616 / RFC 2617 (Digest), RFC 6750 (Bearer), RFC 2326 §14
- **Cargo description:** Shared multi-scheme HTTP/RTSP auth: Basic/Digest (RFC 7235, RFC 2326 §14) via http-auth, Bearer (RFC 6750); one Credentials model + challenge->response helper for rtsp-runtime and multimux's HTTP clients.
- **Version (in-tree):** 0.11.0 · **Status:** on crates.io · **`no_std` proven in CI:** no · **Layer:** 4
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`broadcast-net`](#broadcast-net)
- **Used by (workspace):** [`broadcast-client`](#broadcast-client), [`dash-runtime`](#dash-runtime), [`multimux`](#multimux), [`rtsp-runtime`](#rtsp-runtime), [`test-harness`](#test-harness), [`webrtc-runtime`](#webrtc-runtime)
- **Links:** [README](../broadcast-auth/README.md) · [CHANGELOG](../broadcast-auth/CHANGELOG.md) · [crates.io](https://crates.io/crates/broadcast-auth) · [docs.rs](https://docs.rs/broadcast-auth)

### MPEG-2 TS / PES / PS framing

The MPEG-2 systems layer (ISO/IEC 13818-1 / ITU-T H.222.0) and async adapters over it.

#### mpeg-ts

Generic MPEG-2 Transport Stream framing: zero-copy and owned 188-byte packets, the adaptation field and PCR, PSI section reassembly and packetisation, byte-stream resynchronisation, and a scheduler-mux for SI tables. `dvb-si` and most TS-handling crates use it for the packet layer. It does not parse table bodies (that is `dvb-si`) or PES (that is `mpeg-pes`).

- **Standards:** ITU-T H.222.0 (08/2023) = ISO/IEC 13818-1 §2.4.3, §2.4.4
- **Cargo description:** MPEG-2 Transport Stream framing (ITU-T H.222.0 / ISO/IEC 13818-1): TS packet, adaptation field, PCR, PSI section reassembly + packetisation, resync. no_std.
- **Version (in-tree):** 0.12.2 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 2
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** 22 workspace crates
- **Links:** [README](../mpeg-ts/README.md) · [CHANGELOG](../mpeg-ts/CHANGELOG.md) · [crates.io](https://crates.io/crates/mpeg-ts) · [docs.rs](https://docs.rs/mpeg-ts)

#### mpeg-pes

The layer between TS packets and elementary streams: PES packet header parse/serialize, the `stream_id` registry (including the AVS3 extended stream ids from T/AI 109.6 / 109.7), 33-bit 90 kHz `Pts`/`Dts`, and a per-PID assembler. Elementary-stream payloads stay opaque.

- **Standards:** ISO/IEC 13818-1:2021 (ITU-T H.222.0 06/2021) §2.4.3.6-§2.4.3.7
- **Cargo description:** PES (Packetized Elementary Stream) depacketization + PTS/DTS — ISO/IEC 13818-1 §2.4.3.
- **Version (in-tree):** 0.11.1 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 3
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`mpeg-ts`](#mpeg-ts)
- **Used by (workspace):** [`dvb-conformance`](#dvb-conformance), [`media-doctor`](#media-doctor), [`mpeg-ps`](#mpeg-ps), [`st291`](#st291), [`test-harness`](#test-harness), [`transmux`](#transmux)
- **Links:** [README](../mpeg-pes/README.md) · [CHANGELOG](../mpeg-pes/CHANGELOG.md) · [crates.io](https://crates.io/crates/mpeg-pes) · [docs.rs](https://docs.rs/mpeg-pes)

#### dvb-stream

Wraps the synchronous `SiDemux` and `T2miPump` as `futures::Stream`s over any `AsyncRead`, and provides TS framing as a `tokio_util` codec plus UDP/multicast receive (socket options through `socket2`). Keeps tokio out of the parser crates. Requires `std`.

- **Standards:** none of its own (adapters over dvb-si / dvb-t2mi); RFC 3550 RTP unwrapping via rtp-packet
- **Cargo description:** Async/tokio stream adapters over dvb-si SiDemux and dvb-t2mi T2miPump.
- **Version (in-tree):** 0.13.1 · **Status:** on crates.io · **`no_std` proven in CI:** no · **Layer:** 4
- **Depends on (workspace):** [`broadcast-net`](#broadcast-net), [`dvb-si`](#dvb-si), [`dvb-t2mi`](#dvb-t2mi), [`mpeg-ts`](#mpeg-ts), [`rtp-packet`](#rtp-packet)
- **Used by (workspace):** none
- **Links:** [README](../dvb-stream/README.md) · [CHANGELOG](../dvb-stream/CHANGELOG.md) · [crates.io](https://crates.io/crates/dvb-stream) · [docs.rs](https://docs.rs/dvb-stream)

#### mpeg-ps

Program Stream (`.mpg` / `.vob`) framing around PES packets. Only the MPEG-2 pack layout is implemented; an MPEG-1 (ISO/IEC 11172-1) pack is recognised and rejected with `Error::Mpeg1NotSupported` rather than misparsed.

- **Standards:** ISO/IEC 13818-1:2021 §2.5
- **Cargo description:** MPEG-2 Program Stream parser — pack header, system header, program stream map (ISO/IEC 13818-1 §2.5).
- **Version (in-tree):** 0.12.2 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 4
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`mpeg-pes`](#mpeg-pes), [`mpeg-ts`](#mpeg-ts)
- **Used by (workspace):** [`multimux`](#multimux), [`test-harness`](#test-harness), [`transmux`](#transmux)
- **Links:** [README](../mpeg-ps/README.md) · [CHANGELOG](../mpeg-ps/CHANGELOG.md) · [crates.io](https://crates.io/crates/mpeg-ps) · [docs.rs](https://docs.rs/mpeg-ps)

### DVB service information, physical-layer framing and conformance

ETSI DVB tables and descriptors, DVB-T2/S2 modulator and baseband framing, and TR 101 290 monitoring.

#### dvb-bbframe

The 10-byte BBHEADER (MATYPE/UPL/DFL/SYNC/SYNCD) with CRC-8, user-packet extraction in Normal and High Efficiency Mode, ISSY, and a per-PLP pump that turns BBFrames back into an inner transport stream.

- **Standards:** ETSI EN 302 307-1 / -2 (DVB-S2 / S2X); EN 302 755 V1.4.1 (DVB-T2, Annex C ISSY)
- **Cargo description:** ETSI DVB-S2 / S2X / T2 BBFrame parser + builder.
- **Version (in-tree):** 17.5.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 2
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** [`dvb-t2mi`](#dvb-t2mi)
- **Links:** [README](../dvb-bbframe/README.md) · [CHANGELOG](../dvb-bbframe/CHANGELOG.md) · [crates.io](https://crates.io/crates/dvb-bbframe) · [docs.rs](https://docs.rs/dvb-bbframe)

#### dvb-si

The largest crate: parse and build every allocated EN 300 468 table and descriptor plus MPEG-2 PSI (PAT/PMT/CAT/TSDT), the DSM-CC data/object carousel with module reassembly, Annex A text decoding, the SSU (UNT) chain, and a PID-filtered, version-gated `SiDemux` that emits only changed sections. Private-tag descriptors from NorDig, D-Book and the Chinese GY/T / T/AI standards are typed too. TS packet framing comes from `mpeg-ts`.

- **Standards:** ETSI EN 300 468 V1.20.1 (baseline V1.19.1); ISO/IEC 13818-1 PSI; ISO/IEC 13818-6 + TR 101 202 (carousel); TS 102 006 (SSU); TS 102 809 (AIT); TS 102 323; EN 301 192; NorDig LCN; Chinese AVS2/AVS3/caption descriptors
- **Cargo description:** ETSI EN 300 468 DVB Service Information parser + builder. MPEG-2 PSI included.
- **Version (in-tree):** 17.5.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 3
- **Depends on (workspace):** [`broadcast-bitstream`](#broadcast-bitstream), [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`mpeg-ts`](#mpeg-ts)
- **Used by (workspace):** [`broadcast-client`](#broadcast-client), [`broadcast-subtitle`](#broadcast-subtitle), [`dvb-ci`](#dvb-ci), [`dvb-ci-runtime`](#dvb-ci-runtime), [`dvb-conformance`](#dvb-conformance), [`dvb-stream`](#dvb-stream), [`dvb-tools`](#dvb-tools), [`dvr-runtime`](#dvr-runtime), [`media-doctor`](#media-doctor), [`media-plane`](#media-plane), [`multimux`](#multimux), [`test-harness`](#test-harness), [`transmux`](#transmux), [`ts-fix`](#ts-fix), [`ts-remux`](#ts-remux)
- **Links:** [README](../dvb-si/README.md) · [CHANGELOG](../dvb-si/CHANGELOG.md) · [docs + spec pointer](../dvb-si/docs/) · [crates.io](https://crates.io/crates/dvb-si) · [docs.rs](https://docs.rs/dvb-si)

#### dvb-t2mi

Parses and builds T2-MI packets (BBFrame, L1-current/future, FEF, timestamp, individual addressing, ...) with a registry for private packet types, and a pump that extracts T2-MI from a TS PID. Hand the BBFrames to `dvb-bbframe` to get the inner TS back.

- **Standards:** ETSI TS 102 773 V1.4.1; EN 302 755 V1.4.1 (L1 signalling)
- **Cargo description:** ETSI TS 102 773 DVB-T2 Modulator Interface parser + builder.
- **Version (in-tree):** 17.5.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 3
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`dvb-bbframe`](#dvb-bbframe), [`mpeg-ts`](#mpeg-ts)
- **Used by (workspace):** [`dvb-stream`](#dvb-stream), [`dvb-tools`](#dvb-tools)
- **Links:** [README](../dvb-t2mi/README.md) · [CHANGELOG](../dvb-t2mi/CHANGELOG.md) · [crates.io](https://crates.io/crates/dvb-t2mi) · [docs.rs](https://docs.rs/dvb-t2mi)

#### dvb-conformance

Feeds TS packets through the TR 101 290 indicator set on a caller-supplied clock: priority 1 (1.1-1.6), priority 2 (2.1-2.3b, 2.5-2.6) and priority 3 (3.1-3.10, with a one-program T-STD buffer model for 3.3/3.9/3.10). Indicator 2.4 (PCR accuracy) is not emitted.

- **Standards:** ETSI TR 101 290 V1.4.1 (2020-06) Tables 5.0a/b/c; ISO/IEC 13818-1 T-STD buffer model of one program
- **Cargo description:** ETSI TR 101 290 transport-stream conformance monitor (DVB measurement guidelines), with an H.222.0 T-STD buffer model.
- **Version (in-tree):** 17.5.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 4
- **Depends on (workspace):** [`broadcast-bitstream`](#broadcast-bitstream), [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`dvb-si`](#dvb-si), [`mpeg-pes`](#mpeg-pes), [`mpeg-ts`](#mpeg-ts)
- **Used by (workspace):** [`compliance-probe`](#compliance-probe), [`media-doctor`](#media-doctor), [`ts-fix`](#ts-fix)
- **Links:** [README](../dvb-conformance/README.md) · [CHANGELOG](../dvb-conformance/CHANGELOG.md) · [crates.io](https://crates.io/crates/dvb-conformance) · [docs.rs](https://docs.rs/dvb-conformance)

### Common Interface, conditional access, scrambling, SimulCrypt

The host-to-CAM interface, the scrambling cipher and the head-end CA message protocol.

#### dvb-simulcrypt

A codec for the head-end CA control messages (no sockets): the generic message header and TLV parameter list with recomputed lengths, and the message/parameter registries of the ECMG<->SCS and EMMG/PDG<->MUX interfaces. Control words, ECM/EMM and datagram payloads stay opaque.

- **Standards:** ETSI TS 103 197 V1.5.1
- **Cargo description:** DVB SimulCrypt head-end CA message framing (ETSI TS 103 197): the generic TLV message structure plus the ECMG⇔SCS, EMMG/PDG⇔MUX and C(P)SIG⇔(P)SIG message_type / parameter_type registries. Signalling only — CW/ECM/EMM/datagram payloads are opaque.
- **Version (in-tree):** 0.12.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 1
- **Depends on (workspace):** [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** none
- **Links:** [README](../dvb-simulcrypt/README.md) · [CHANGELOG](../dvb-simulcrypt/CHANGELOG.md) · [crates.io](https://crates.io/crates/dvb-simulcrypt) · [docs.rs](https://docs.rs/dvb-simulcrypt)

#### dvb-csa

Scrambles and descrambles TS packet payloads with an 8-byte control word. There is no public spec to cite, so correctness rests on agreement with independent implementations (libdvbcsa vectors). The optional `bitsliced` feature processes 64 payloads per batch.

- **Standards:** DVB-CSA2 (no public normative specification; validated against libdvbcsa known-answer vectors)
- **Cargo description:** DVB Common Scrambling Algorithm (CSA2) — pure-Rust, with an optional bitsliced 64-payload batch fast path, validated against libdvbcsa known-answer vectors.
- **Version (in-tree):** 0.11.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 3
- **Depends on (workspace):** [`mpeg-ts`](#mpeg-ts)
- **Used by (workspace):** none
- **Links:** [README](../dvb-csa/README.md) · [CHANGELOG](../dvb-csa/CHANGELOG.md) · [crates.io](https://crates.io/crates/dvb-csa) · [docs.rs](https://docs.rs/dvb-csa)

#### dvb-ci

The host-to-CICAM wire protocol: resource APDUs (resource manager, application info, CA support incl. `ca_pmt`/`ca_pmt_reply`, date-time, host control, the MMI set, low-speed communications), SPDUs and TPDUs, and a builder that turns a `dvb-si` PMT into a CA_PMT. Codec only; the driver loop is `dvb-ci-runtime`.

- **Standards:** ETSI EN 50221:1997; TS 101 699 V1.1.1; TS 103 205 V1.4.1 (CI Plus extensions)
- **Cargo description:** DVB Common Interface (EN 50221) — APDU/resource objects, session/transport PDUs, and a CA_PMT builder from a dvb-si PMT.
- **Version (in-tree):** 0.16.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 4
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`dvb-si`](#dvb-si), [`mpeg-ts`](#mpeg-ts)
- **Used by (workspace):** [`dvb-ci-runtime`](#dvb-ci-runtime)
- **Links:** [README](../dvb-ci/README.md) · [CHANGELOG](../dvb-ci/CHANGELOG.md) · [crates.io](https://crates.io/crates/dvb-ci) · [docs.rs](https://docs.rs/dvb-ci)

#### dvb-ci-runtime

Drives a physical CAM over the `dvb-ci` codecs: a `CaDevice` abstraction (with a Linux CA-device implementation behind the `linux` feature), the transport poll loop, session management, per-resource state machines, hot-plug notifications and a managed descrambling layer (`CaDescrambler`). Requires `std`.

- **Standards:** ETSI EN 50221:1997 §7-§8; TS 101 699
- **Cargo description:** Pure-Rust EN 50221 DVB Common Interface driver runtime — device I/O, TPDU/SPDU poll loop, resource state machines, and CAM/card hot-plug notifications over the dvb-ci codecs.
- **Version (in-tree):** 0.29.0 · **Status:** on crates.io · **`no_std` proven in CI:** no · **Layer:** 5
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`dvb-ci`](#dvb-ci), [`dvb-si`](#dvb-si), [`mpeg-ts`](#mpeg-ts)
- **Used by (workspace):** none
- **Links:** [README](../dvb-ci-runtime/README.md) · [CHANGELOG](../dvb-ci-runtime/CHANGELOG.md) · [crates.io](https://crates.io/crates/dvb-ci-runtime) · [docs.rs](https://docs.rs/dvb-ci-runtime)

### Subtitles, captions, teletext, VBI and ancillary data

Every caption/subtitle carriage in the workspace, plus conversion between them.

#### cc-data

Parses the `cc_data()` structure carried in MPEG-2/AVC/HEVC picture user data into typed triplets and splits CEA-608 from CEA-708. The `decode` feature adds the 608 byte-pair and 708 service-block decode model. The caller extracts `cc_data()` from the picture (transmux does this for A/53 `GA94`).

- **Standards:** ETSI TS 101 154 V2.6.1 Table B.9; ANSI/CTA-608-E; ANSI/CTA-708-E S-2023 (decode feature)
- **Cargo description:** Closed-caption cc_data() carriage (CEA-608/708), per ETSI TS 101 154 Table B.9.
- **Version (in-tree):** 0.12.1 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 1
- **Depends on (workspace):** [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** [`caption-convert`](#caption-convert), [`transmux`](#transmux)
- **Links:** [README](../cc-data/README.md) · [CHANGELOG](../cc-data/CHANGELOG.md) · [crates.io](https://crates.io/crates/cc-data) · [docs.rs](https://docs.rs/cc-data)

#### dvb-subtitle

Parses and builds the subtitling segments of a DVB subtitle PES data field, including 2/4/8-bit pixel-data run-length sub-blocks. It does not render bitmaps.

- **Standards:** ETSI EN 300 743 V1.6.1
- **Cargo description:** DVB subtitling (bitmap) segment parser — ETSI EN 300 743, the segments carried in subtitle PES.
- **Version (in-tree):** 0.11.1 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 2
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** [`broadcast-subtitle`](#broadcast-subtitle)
- **Links:** [README](../dvb-subtitle/README.md) · [CHANGELOG](../dvb-subtitle/CHANGELOG.md) · [crates.io](https://crates.io/crates/dvb-subtitle) · [docs.rs](https://docs.rs/dvb-subtitle)

#### dvb-vbi

Decodes the VBI PES data field: the data identifier and the data-unit loop for VPS (EN 300 231), WSS (EN 300 294), line-21 closed captioning, EBU and inverted teletext, and monochrome 4:2:2 luminance samples, and decodes a carried Teletext page (EN 300 706) into display text. `caption-convert` turns that text into WebVTT/SRT cues.

- **Standards:** ETSI EN 301 775 V1.2.1 §4; EN 300 472 (teletext carriage); EN 300 706 V1.2.1 (teletext page decode, `teletext`)
- **Cargo description:** VBI data carriage in DVB (ETSI EN 301 775) — the PES data field: VPS, WSS, Closed Captioning, EBU/Inverted Teletext, and monochrome 4:2:2 luminance sample data units.
- **Version (in-tree):** 0.10.1 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 2
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** [`broadcast-subtitle`](#broadcast-subtitle), [`caption-convert`](#caption-convert)
- **Links:** [README](../dvb-vbi/README.md) · [CHANGELOG](../dvb-vbi/CHANGELOG.md) · [crates.io](https://crates.io/crates/dvb-vbi) · [docs.rs](https://docs.rs/dvb-vbi)

#### ttml-subtitle

Parses TTML2 documents into typed structures and validates them, as a separate pass, against the IMSC 1.1 Text and Image profiles. XML parsing and serialization use `quick-xml` and need the `std` feature; the time-expression parser stays `no_std`.

- **Standards:** W3C TTML2 (REC 2018-11-08); W3C IMSC 1.1 (REC 2018-11-08)
- **Cargo description:** TTML2 / IMSC 1.1 timed-text subtitle parser — W3C TTML2 + IMSC 1.1 profile validation.
- **Version (in-tree):** 0.11.1 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 2
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** [`caption-convert`](#caption-convert)
- **Links:** [README](../ttml-subtitle/README.md) · [CHANGELOG](../ttml-subtitle/CHANGELOG.md) · [crates.io](https://crates.io/crates/ttml-subtitle) · [docs.rs](https://docs.rs/ttml-subtitle)

#### broadcast-subtitle

One event API over the format decoders: `SubtitleSource` picks one subtitle service from a PMT subtitling or teletext descriptor entry, the decoder is fed each PES data field with its 90 kHz PTS, and `poll` returns `Show` (straight-alpha DVB regions premultiplied to RGBA8, or teletext styled rows) or `Clear`. No I/O, no clock read, no rendering; caller-supplied limits with back-pressure.

- **Standards:** ETSI EN 300 743 V1.6.1 (DVB subtitles, through dvb-subtitle); ETSI EN 300 706 V1.2.1 via ETSI EN 301 775 V1.2.1 (teletext, through dvb-vbi); ETSI EN 300 468 V1.20.1 Tables 26 and 102 (descriptor selection)
- **Cargo description:** Timed subtitle events for a player: DVB bitmap (ETSI EN 300 743) and teletext (ETSI EN 300 706 / EN 301 775) subtitles as Show/Clear display events.
- **Version (in-tree):** 0.1.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 4
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`dvb-si`](#dvb-si), [`dvb-subtitle`](#dvb-subtitle), [`dvb-vbi`](#dvb-vbi)
- **Used by (workspace):** none
- **Links:** [README](../broadcast-subtitle/README.md) · [CHANGELOG](../broadcast-subtitle/CHANGELOG.md) · [crates.io](https://crates.io/crates/broadcast-subtitle) · [docs.rs](https://docs.rs/broadcast-subtitle)

#### st291

Parses and builds ANC data packets (DID/SDID, user data words, parity and checksum) and their two carriages: the ST 2038 `anc_data_descriptor` + ANC PES packet in MPEG-2 TS, and the RFC 8331 RTP payload.

- **Standards:** SMPTE ST 291-1:2011; ST 2038:2021 (`ts` feature); RFC 8331 / ST 2110-40:2023 (`rtp` feature)
- **Cargo description:** SMPTE ST 291-1 ancillary (ANC) data content — typed parse/serialize for its transports: ST 2038:2021 MPEG-2 TS carriage (anc_data_descriptor + ANC data PES packet) and RFC 8331 / ST 2110-40 RTP carriage.
- **Version (in-tree):** 0.11.1 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 4
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`mpeg-pes`](#mpeg-pes), [`rtp-packet`](#rtp-packet)
- **Used by (workspace):** [`transmux`](#transmux)
- **Links:** [README](../st291/README.md) · [CHANGELOG](../st291/CHANGELOG.md) · [crates.io](https://crates.io/crates/st291) · [docs.rs](https://docs.rs/st291)

#### caption-convert

Converts between caption formats using the decoders already in the workspace rather than reimplementing them, and owns the cue side: the CEA-608/708/Teletext cue extractors, the WebVTT writer and the shared WebVTT/SRT timestamp grammar. DVB bitmap subtitles and TTML/IMSC to WebVTT/SRT are modelled but not implemented; `matrix::check` is the authoritative statement of which pairs convert.

- **Standards:** W3C WebVTT (writer and parser); SRT (de facto); CTA-608-E; CTA-708-E; EN 300 706 V1.2.1 Teletext page composition (`teletext`); IMSC
- **Cargo description:** Convert CEA-608/708, EBU Teletext and TTML/IMSC 1.1 Text captions to WebVTT and SRT, CEA-608/708, Teletext, WebVTT and SRT to IMSC 1.1 Text, and WebVTT <-> SRT. DVB bitmap subtitles and IMSC Image are documented gaps (see crate docs), never silently degraded.
- **Version (in-tree):** 0.11.1 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 5
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`cc-data`](#cc-data), [`dvb-vbi`](#dvb-vbi), [`timed-metadata`](#timed-metadata), [`ttml-subtitle`](#ttml-subtitle)
- **Used by (workspace):** [`media-plane`](#media-plane)
- **Links:** [README](../caption-convert/README.md) · [CHANGELOG](../caption-convert/CHANGELOG.md) · [crates.io](https://crates.io/crates/caption-convert) · [docs.rs](https://docs.rs/caption-convert)

### Metadata and ad-insertion signalling

SCTE 35 / SCTE 104 cueing, DASH emsg, and conversion between the OTT carriages.

#### scte104

Parses and builds `single_operation_message` and `multiple_operation_message` and the operations they carry (splice request, time signal, insert descriptor, segmentation, ...) that an automation system uses to make an encoder insert SCTE 35.

- **Standards:** ANSI/SCTE 104 2023
- **Cargo description:** ANSI/SCTE 104 2023 — Automation System to Compression System Communications API (single/multiple operation messages + DPI operations).
- **Version (in-tree):** 0.11.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 1
- **Depends on (workspace):** [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** none
- **Links:** [README](../scte104/README.md) · [CHANGELOG](../scte104/CHANGELOG.md) · [crates.io](https://crates.io/crates/scte104) · [docs.rs](https://docs.rs/scte104)

#### scte35-splice

Parser and builder for the SCTE 35 cueing message (table_id 0xFC): all splice commands, splice descriptors and the segmentation type/UPID tables, byte-exact round trip. Versioned independently (left the DVB lockstep at 1.0.0).

- **Standards:** ANSI/SCTE 35 2023r1; ETSI TS 103 752-1 V1.2.1 (DVB targeted advertising profile)
- **Cargo description:** ANSI/SCTE 35 splice information (DPI cueing) — parser + serializer, no_std.
- **Version (in-tree):** 9.2.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 3
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`mpeg-ts`](#mpeg-ts)
- **Used by (workspace):** [`compliance-probe`](#compliance-probe), [`media-doctor`](#media-doctor), [`playout-runtime`](#playout-runtime), [`timed-metadata`](#timed-metadata)
- **Links:** [README](../scte35-splice/README.md) · [CHANGELOG](../scte35-splice/CHANGELOG.md) · [crates.io](https://crates.io/crates/scte35-splice) · [docs.rs](https://docs.rs/scte35-splice)

#### timed-metadata

Lossless conversion of SCTE 35 cues between in-band TS, DASH `emsg` (both directions) and HLS `EXT-X-DATERANGE` (SCTE 35 to DATERANGE only), keeping the original section bytes, with a `Timeline` that unrolls 33-bit PTS wraps (its `PtsUnroller` is shared with `caption-convert`). Caption conversion lives in `caption-convert`.

- **Standards:** ANSI/SCTE 214-1:2024 §7.7.3 (inband emsg carriage; `private/specs-verified/scte/dash/scte-214-1-2024.md`); RFC 8216 / rfc8216bis §4.4.5.1 (DATERANGE)
- **Cargo description:** Convert DPI / timed-metadata signalling between SCTE-35, HLS EXT-X-DATERANGE and DASH emsg. no_std.
- **Version (in-tree):** 0.14.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 4
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`broadcast-hls`](#broadcast-hls), [`isobmff`](#isobmff), [`scte35-splice`](#scte35-splice)
- **Used by (workspace):** [`caption-convert`](#caption-convert), [`compliance-probe`](#compliance-probe), [`hls-runtime`](#hls-runtime), [`media-plane`](#media-plane), [`multimux`](#multimux)
- **Links:** [README](../timed-metadata/README.md) · [CHANGELOG](../timed-metadata/CHANGELOG.md) · [crates.io](https://crates.io/crates/timed-metadata) · [docs.rs](https://docs.rs/timed-metadata)

### Containers and adaptive streaming

Container detection, any-to-any remuxing (fMP4/CMAF/TS/PS/WebM/FLV), HLS/DASH/Smooth packaging.

#### broadcast-matroska

Parses and serializes the EBML element framing (Element IDs, Element Data Sizes including the unknown size, the EBML header, `Void` and `CRC-32`), the scalar payload types, and every Matroska master and leaf element, including the `SimpleBlock`/`Block` header with none, Xiph, EBML and fixed-size lacing, plus typed field accessors. The encoded width of every size and integer and the file's field order are preserved, so a file read and rewritten through it comes back byte for byte. It knows element syntax only, never the media IR or a codec bitstream, so it depends only on `broadcast-core`.

- **Standards:** RFC 8794 (EBML); RFC 9559 (Matroska)
- **Cargo description:** EBML (RFC 8794) and Matroska/WebM (RFC 9559) element syntax with a sans-IO reader and writer, no_std.
- **Version (in-tree):** 0.2.1 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 1
- **Depends on (workspace):** [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** [`multimux`](#multimux), [`test-harness`](#test-harness), [`transmux`](#transmux)
- **Links:** [README](../broadcast-matroska/README.md) · [CHANGELOG](../broadcast-matroska/CHANGELOG.md) · [docs + spec pointer](../broadcast-matroska/docs/) · [crates.io](https://crates.io/crates/broadcast-matroska) · [docs.rs](https://docs.rs/broadcast-matroska)

#### isobmff

Parses and serializes the ISO BMFF box layer below `transmux`: `size`/`type` headers (64-bit `largesize`, `uuid` usertype), the size-driven `BoxIter` walker, `ftyp`/`styp`/`mdat`, the sample-table/timing boxes, the visual-extension and sample-group boxes, the movie-fragment boxes, the CENC boxes, the §8.8.7/§8.8.8 fragment sample-offset resolver, the DASH Event Message Box (`emsg`), typed `udta`/`meta` metadata and the QuickTime atoms a `.mov` carries. On top of it: a sans-IO `Reader` that asks for structure byte ranges and yields every track and one sample descriptor at a time (fragmented files included, seeking through `stss`/`sidx`/`mfra`), a sample plan that is the file's index, fragmented and progressive writers, blocking drivers, and a `BoxRegistry` a third party registers its own private box or sample entry with. A file read and rewritten through it comes back byte for byte. It knows box syntax only, never the media IR or a codec bitstream, so it depends only on `broadcast-core`.

- **Standards:** ISO/IEC 14496-12:2026, ISO/IEC 23001-7 (CENC boxes), ISO/IEC 23009-1 §5.10.3.3 (emsg), QuickTime File Format, 3GPP TS 26.244 (3GPP metadata atoms); DASH-IF IOP Part 10 V5.0.0
- **Cargo description:** ISO/IEC 14496-12:2026 (ISO BMFF) box syntax — box/FullBox headers, sample tables, movie fragments, CENC, DASH emsg, still-image items, plus a sans-IO reader and writers. no_std.
- **Version (in-tree):** 0.2.3 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 1
- **Depends on (workspace):** [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** [`broadcast-bitstream`](#broadcast-bitstream), [`broadcast-client`](#broadcast-client), [`dash-runtime`](#dash-runtime), [`dvr-runtime`](#dvr-runtime), [`hls-runtime`](#hls-runtime), [`isobmff-private-format`](#isobmff-private-format), [`isobmff-tokio`](#isobmff-tokio), [`media-doctor`](#media-doctor), [`media-plane`](#media-plane), [`multimux`](#multimux), [`smooth-runtime`](#smooth-runtime), [`test-harness`](#test-harness), [`timed-metadata`](#timed-metadata), [`transmux`](#transmux)
- **Links:** [README](../isobmff/README.md) · [CHANGELOG](../isobmff/CHANGELOG.md) · [docs + spec pointer](../isobmff/docs/) · [crates.io](https://crates.io/crates/isobmff) · [docs.rs](https://docs.rs/isobmff)

#### broadcast-hls

Parses and serializes HLS playlists, including Low-Latency HLS (parts, preload hints, rendition reports, skip), I-frame trick-play variants, discontinuity signalling and `#EXT-X-KEY` for CENC/CBCS. Extracted from `transmux` so a playlist-only consumer does not pull in the muxing hub; the segmenters that produce container bytes stay in `transmux`.

- **Standards:** RFC 8216; draft-pantos-hls-rfc8216bis-22 (incl. Appendix D interstitials)
- **Cargo description:** HLS (M3U8) playlist syntax (RFC 8216 / RFC 8216bis) — Media/Master Playlist parse + serialize, no_std.
- **Version (in-tree):** 0.11.1 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 2
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** [`broadcast-client`](#broadcast-client), [`dash-runtime`](#dash-runtime), [`dvr-runtime`](#dvr-runtime), [`hls-runtime`](#hls-runtime), [`media-doctor`](#media-doctor), [`media-plane`](#media-plane), [`multimux`](#multimux), [`ssai-runtime`](#ssai-runtime), [`test-harness`](#test-harness), [`timed-metadata`](#timed-metadata), [`transmux`](#transmux)
- **Links:** [README](../broadcast-hls/README.md) · [CHANGELOG](../broadcast-hls/CHANGELOG.md) · [crates.io](https://crates.io/crates/broadcast-hls) · [docs.rs](https://docs.rs/broadcast-hls)

#### broadcast-smooth

Parses and serializes the Smooth `SmoothStreamingMedia` client Manifest: streams, quality levels, the `c` fragment timeline, the live/DVR attributes and the `Protection` header; the serializer writes exactly the model. Extracted from `transmux` so a manifest-only consumer does not pull in the muxing hub; the fragment responses and the codec-config glue that synthesises an init segment stay in `transmux`.

- **Standards:** MS-SSTR (Microsoft Open Specifications), client Manifest (transcription in the private repo)
- **Cargo description:** Microsoft Smooth Streaming (MS-SSTR) client Manifest: typed model with parse and serialize.
- **Version (in-tree):** 0.5.1 · **Status:** on crates.io · **`no_std` proven in CI:** no · **Layer:** 2
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** [`multimux`](#multimux), [`smooth-runtime`](#smooth-runtime), [`test-harness`](#test-harness), [`transmux`](#transmux)
- **Links:** [README](../broadcast-smooth/README.md) · [CHANGELOG](../broadcast-smooth/CHANGELOG.md) · [crates.io](https://crates.io/crates/broadcast-smooth) · [docs.rs](https://docs.rs/broadcast-smooth)

#### isobmff-private-format

A publish-disabled workspace member that extends `isobmff` without editing it: a private FullBox (`acal`) inside `moov/udta` and a private `meta` sample entry (`actm`), each implementing `BoxDef`, plus a test that writes a progressive and a fragmented file carrying both, reads them back typed through a `BoxRegistry`, and proves the bytes are unchanged with and without the registry. Its README is the guide a third party copies.

- **Standards:** ISO/IEC 14496-12:2026 (the box and sample-entry envelopes; the payload formats are this crate's own)
- **Cargo description:** A worked example: one private ISO BMFF box and one private sample entry registered with `isobmff` from outside the crate.
- **Version (in-tree):** 0.1.0 · **Status:** internal, `publish = false` · **`no_std` proven in CI:** no · **Layer:** 2
- **Depends on (workspace):** [`broadcast-core`](#broadcast-core), [`isobmff`](#isobmff)
- **Used by (workspace):** none
- **Links:** [README](../examples/isobmff-private-format/README.md) · [CHANGELOG](../examples/isobmff-private-format/CHANGELOG.md)

#### isobmff-tokio

Wraps an `AsyncRead + AsyncSeek` source, answers the `isobmff` reader's structure demands itself, and yields `DriverStep::{Tracks, Fragment, Sample, Done}`; `read_sample` fetches one sample's bytes. It reuses the blocking driver's buffer-sizing helpers and error type, so the two cannot drift, and holds one `moov`/`moof` at a time, never a whole file.

- **Standards:** ISO/IEC 14496-12:2026 (via `isobmff`)
- **Cargo description:** Async (tokio) driver over the isobmff sans-IO MP4 reader.
- **Version (in-tree):** 0.2.0 · **Status:** on crates.io · **`no_std` proven in CI:** no · **Layer:** 2
- **Depends on (workspace):** [`broadcast-core`](#broadcast-core), [`isobmff`](#isobmff)
- **Used by (workspace):** [`multimux`](#multimux)
- **Links:** [README](../isobmff-tokio/README.md) · [CHANGELOG](../isobmff-tokio/CHANGELOG.md) · [crates.io](https://crates.io/crates/isobmff-tokio) · [docs.rs](https://docs.rs/isobmff-tokio)

#### container-probe

Identifies MPEG-2 TS (any of 188/192/204/208-byte strides at any phase), ISOBMFF, Matroska/WebM, MPEG-PS, FLV, MXF, WAV, Ogg, ASF and ADTS/MP3/Annex B elementary streams. Every prober runs and scores structural evidence; a near-tie reports `Ambiguous`, and `Insufficient` (read more) is distinct from `Unknown` (stop).

- **Standards:** Uses layouts from ISO/IEC 13818-1, ISO/IEC 14496-12:2026, RFC 8794/9559 (EBML/Matroska), SMPTE ST 377-1 and others; implements no standard of its own
- **Cargo description:** Robust media container-format detection — MPEG-2 TS (188/192/204/208 stride + phase), ISOBMFF, Matroska/WebM, MPEG-PS, FLV, MXF, WAV, Ogg, ASF, and elementary streams.
- **Version (in-tree):** 0.8.2 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 3
- **Depends on (workspace):** [`broadcast-bitstream`](#broadcast-bitstream), [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** [`dash-runtime`](#dash-runtime), [`hls-runtime`](#hls-runtime), [`media-doctor`](#media-doctor), [`media-plane`](#media-plane), [`multimux`](#multimux), [`test-harness`](#test-harness), [`transmux`](#transmux)
- **Links:** [README](../container-probe/README.md) · [CHANGELOG](../container-probe/CHANGELOG.md) · [crates.io](https://crates.io/crates/container-probe) · [docs.rs](https://docs.rs/container-probe)

#### transmux

Demuxes any supported container into one neutral IR (`Media` / `Track`) and muxes it to any supported output, so every input-output pair composes (WebM VP8/Vorbis tracks are the documented exception). Also: CENC/CBCS encrypt and decrypt, HLS SAMPLE-AES, RTP/RTCP, IR transforms (rebase, splice/SSAI, trick-play), an fMP4/CMAF conformance validator and a `transmux` CLI (feature `cli`). It parses codec configuration headers only and never decodes or encodes samples. XML manifest paths (DASH, Smooth, PlayReady) need `std`.

- **Standards:** ISO/IEC 14496-12:2026 / -15 / -30, CMAF (checked against Apple `mediastreamvalidator`, GPAC, Bento4 and FFmpeg; DASH-IF IOP v4.3 and CTA-5001-E; ISO/IEC 23000-19 text not held), ISO/IEC 23009-1 (DASH), ISO/IEC 23001-7 (CENC), ISO/IEC 13818-1, RFC 8216, RFC 3550, MS-SSTR, GY/T 420-2025 (AVS2/AVS3/Audio Vivid in ISOBMFF); editions mostly unverified (several ISO texts are paid and not vendored)
- **Cargo description:** Any-to-any media container muxing hub: demux TS, fMP4/CMAF, progressive MP4, MPEG-PS, Matroska/WebM, FLV, or RTMP into one neutral IR and mux to CMAF/fMP4, progressive MP4, TS, Matroska, FLV, DASH, low-latency DASH, HLS, low-latency HLS, Smooth Streaming, or RTMP. CENC/CBCS encrypt+decrypt, SSAI splice, RTP/RTCP, and an fMP4/CMAF conformance validator; parses codec config headers only, samples stay opaque. no_std + alloc, except the XML manifest paths (DASH/Smooth/PlayReady), which need the std feature.
- **Version (in-tree):** 0.35.4 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 5
- **Depends on (workspace):** [`broadcast-bitstream`](#broadcast-bitstream), [`broadcast-codec`](#broadcast-codec), [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`broadcast-cpix`](#broadcast-cpix), [`broadcast-dash`](#broadcast-dash), [`broadcast-hls`](#broadcast-hls), [`broadcast-matroska`](#broadcast-matroska), [`broadcast-smooth`](#broadcast-smooth), [`cc-data`](#cc-data), [`container-probe`](#container-probe), [`dvb-si`](#dvb-si), [`isobmff`](#isobmff), [`mpeg-pes`](#mpeg-pes), [`mpeg-ps`](#mpeg-ps), [`mpeg-ts`](#mpeg-ts), [`rtmp-runtime`](#rtmp-runtime), [`rtp-packet`](#rtp-packet), [`st291`](#st291)
- **Used by (workspace):** [`broadcast-client`](#broadcast-client), [`dash-runtime`](#dash-runtime), [`hls-runtime`](#hls-runtime), [`media-doctor`](#media-doctor), [`media-plane`](#media-plane), [`multimux`](#multimux), [`smooth-runtime`](#smooth-runtime), [`test-harness`](#test-harness)
- **Links:** [README](../transmux/README.md) · [CHANGELOG](../transmux/CHANGELOG.md) · [docs + spec pointer](../transmux/docs/) · [crates.io](https://crates.io/crates/transmux) · [docs.rs](https://docs.rs/transmux)

### Live transport protocols

Sans-IO session engines and packet codecs for RTSP, RTP/RTCP, RTMP, SRT, RIST, WebRTC (WHIP/WHEP), LL-HLS and ST 2022-6.

#### broadcast-cpix

The one CPIX document crate: a typed model of the `CPIX` root and its six lists (delivery data, content keys, DRM systems, key periods, usage rules, update history), a bounded namespace-aware read through `broadcast_common::xml` (UTF-8/UTF-16, caller-supplied limits, no `Limits::default()`), a canonical typed writer whose output is the exact inverse of the read for every field it models, and AES-256-CBC/HMAC-SHA512 document-key decryption. XML signatures are recorded but never verified or emitted; no key is derived or generated, and nothing here fetches a licence or plays media. `std` only.

- **Standards:** DASH-IF CPIX 2.3 (5.2, 6.1); ETSI TS 103 799 V1.1.1 (edition as verified in the crate's private spec transcription); XML Schema 1.0 (xs:dateTime)
- **Cargo description:** DASH-IF CPIX 2.3 (ETSI TS 103 799) content protection key exchange: typed document model, bounded XML reader, canonical writer and AES-256-CBC/HMAC-SHA512 content-key decryption.
- **Version (in-tree):** 0.1.1 · **Status:** on crates.io · **`no_std` proven in CI:** no · **Layer:** 2
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** [`transmux`](#transmux)
- **Links:** [README](../broadcast-cpix/README.md) · [CHANGELOG](../broadcast-cpix/CHANGELOG.md) · [docs + spec pointer](../broadcast-cpix/docs/) · [crates.io](https://crates.io/crates/broadcast-cpix) · [docs.rs](https://docs.rs/broadcast-cpix)

#### broadcast-dash

The read side of DASH, kept below the container hub: a bounded, namespace-aware MPD parser over the shared `broadcast_common::xml` reader with a typed consume-only model (`Mpd`/`Period`/`AdaptationSet`/`Representation` and the three Segment addressing layers), the descriptor scheme vocabulary, attribute inheritance, the `$Identifier$`/`%0Nd` SegmentTemplate grammar, the `UTCTiming` schemes and the `xs:duration`/`xs:dateTime`/NTP readers. It plans, addresses and fetches nothing; that is `dash-runtime`.

- **Standards:** ISO/IEC 23009-1:2026 (5.3, 5.7, 5.8, Annex B, Annex I); ETSI TS 103 285 (DVB DASH extensions); W3C XML Schema 1.1 Part 2 (xs:duration, xs:dateTime)
- **Cargo description:** MPEG-DASH (ISO/IEC 23009-1) manifest syntax: the MPD model, its bounded parser, the SegmentTemplate substitution grammar and the xs:duration reader. Parsing only, no client.
- **Version (in-tree):** 0.5.1 · **Status:** on crates.io · **`no_std` proven in CI:** no · **Layer:** 2
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** [`broadcast-client`](#broadcast-client), [`broadcast-net`](#broadcast-net), [`dash-runtime`](#dash-runtime), [`media-doctor`](#media-doctor), [`multimux`](#multimux), [`test-harness`](#test-harness), [`transmux`](#transmux)
- **Links:** [README](../broadcast-dash/README.md) · [CHANGELOG](../broadcast-dash/CHANGELOG.md) · [crates.io](https://crates.io/crates/broadcast-dash) · [docs.rs](https://docs.rs/broadcast-dash)

#### buffering-runtime

Turns chunk arrivals, PCR and the PTS-domain media position into a target buffer depth and explicit StartPlaying / Pause / Resume events for a player that cannot change playback rate. Integer-only, no I/O or clock, `max_us` is a hard cap. The policy half is implementation-defined (owner-approved spec-posture departure).

- **Standards:** RFC 3550 s6.4.1/A.8 and RFC 5481 (measurement); the sizing policy is implementation-defined
- **Cargo description:** Sans-IO live-TS playout buffer controller: measures delivery jitter (RFC 5481 PDV), keeps a stall memory, and decides when a player should start, pause and resume and how deep its buffer must be. Integer-only, no_std + alloc.
- **Version (in-tree):** 0.7.1 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 2
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** [`broadcast-client`](#broadcast-client), [`multimux`](#multimux), [`rtsp-runtime`](#rtsp-runtime), [`test-harness`](#test-harness)
- **Links:** [README](../buffering-runtime/README.md) · [CHANGELOG](../buffering-runtime/CHANGELOG.md) · [crates.io](https://crates.io/crates/buffering-runtime) · [docs.rs](https://docs.rs/buffering-runtime)

#### rtp-packet

Spec-complete parse and serialize of the RTP packet header and its extension and (module `rtcp`) every RFC 3550 RTCP packet type and the compound packet, with optional one-byte/two-byte extension multiplexing and the AVS3 audio (Audio Vivid) RTP payload.

- **Standards:** RFC 3550 §5.1 / §5.3.1 and §6 (RTCP, `rtcp`); RFC 4585 §6.2.1 (`rtcp::GenericNack`); RFC 6184, RFC 3640, RFC 6597, RFC 2250 (`payload`); RFC 8285 (`rfc8285`); T/AI 109.7-2024 §10.1 AV3A-AATF payload (`payload::av3a`)
- **Cargo description:** RTP fixed header + CSRC list + generic header extension (RFC 3550 §5.1/§5.3.1) and RTCP control packets (§6), plus RTP payload formats (H.264, AAC, KLV, MPEG-2 TS, SMPTE ST 2110-20 video and ST 2110-30 audio) — spec-complete parse/serialize, no_std.
- **Version (in-tree):** 0.11.1 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 3
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`mpeg-ts`](#mpeg-ts)
- **Used by (workspace):** [`broadcast-client`](#broadcast-client), [`dvb-stream`](#dvb-stream), [`multimux`](#multimux), [`rist-runtime`](#rist-runtime), [`st2022`](#st2022), [`st291`](#st291), [`transmux`](#transmux), [`webrtc-runtime`](#webrtc-runtime)
- **Links:** [README](../rtp-packet/README.md) · [CHANGELOG](../rtp-packet/CHANGELOG.md) · [crates.io](https://crates.io/crates/rtp-packet) · [docs.rs](https://docs.rs/rtp-packet)

#### rist-runtime

Wire codecs for the RIST Simple Profile RTCP messages on top of `rtp-packet`'s `rtcp` module, compound-packet builders that enforce the §5.2.1 structure, and a sans-IO sender/receiver ARQ engine (§5.3). TR-06-1 leaves most ARQ timing to the implementer, so several of the engine's numbers are this crate's own design choice, documented in the `arq` module. The `tunnel` module is the Main Profile GRE tunnel endpoint, with pre-shared-key encryption behind the `psk` feature; DTLS and EAP-SRP are not implemented. No socket adapter.

- **Standards:** VSF TR-06-1:2020 (RIST Simple Profile); VSF TR-06-2:2024 (Main Profile tunnel, §5 and §7); RFC 4585 §6.2.1
- **Cargo description:** RIST Simple Profile (VSF TR-06-1:2020) RTCP codecs and sans-IO NACK/ARQ engine, plus the Main Profile (VSF TR-06-2:2024) GRE tunnel, PSK encryption and bonding; no_std.
- **Version (in-tree):** 0.11.1 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 4
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`rtp-packet`](#rtp-packet)
- **Used by (workspace):** none
- **Links:** [README](../rist-runtime/README.md) · [CHANGELOG](../rist-runtime/CHANGELOG.md) · [crates.io](https://crates.io/crates/rist-runtime) · [docs.rs](https://docs.rs/rist-runtime)

#### rtmp-runtime

Server-side publish session engine (`connect` -> `createStream` -> `publish`) and a client that plays from a server (`ClientMode::Play`) over the handshake, chunk-stream and message layers, with an optional tokio adapter. The core is `no_std` + `alloc` with default features off.

- **Standards:** Adobe RTMP 1.0 (Dec 2012); AMF0
- **Cargo description:** Sans-IO RTMP 1.0 (Adobe Real-Time Messaging Protocol) publish and play engine: a driveable ingest server state machine and a publish/play client over the handshake, chunk stream, AMF0, FLV and Enhanced RTMP v2 (E-RTMP) message layers; optional tokio socket adapter.
- **Version (in-tree):** 0.14.2 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 4
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`broadcast-net`](#broadcast-net)
- **Used by (workspace):** [`broadcast-client`](#broadcast-client), [`media-plane`](#media-plane), [`multimux`](#multimux), [`test-harness`](#test-harness), [`transmux`](#transmux)
- **Links:** [README](../rtmp-runtime/README.md) · [CHANGELOG](../rtmp-runtime/CHANGELOG.md) · [crates.io](https://crates.io/crates/rtmp-runtime) · [docs.rs](https://docs.rs/rtmp-runtime)

#### srt-runtime

Sans-IO SRT: packet codecs, the HSv5 handshake state machines, an ARQ reliability engine, a TSBPD delivery scheduler, LiveCC pacing and FileCC congestion control, optional payload encryption (`crypto`) and an optional tokio UDP adapter (`tokio`). The core is `no_std`.

- **Standards:** draft-sharabayko-srt-01
- **Cargo description:** SRT (Secure Reliable Transport, draft-sharabayko-srt-01) packet codecs, sans-IO HSv5 handshakes, a one-connection link engine, ARQ, TSBPD, LiveCC/FileCC congestion control, optional payload crypto and an optional tokio UDP adapter; no_std core.
- **Version (in-tree):** 0.14.1 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 4
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`broadcast-net`](#broadcast-net)
- **Used by (workspace):** [`broadcast-client`](#broadcast-client), [`multimux`](#multimux), [`test-harness`](#test-harness)
- **Links:** [README](../srt-runtime/README.md) · [CHANGELOG](../srt-runtime/CHANGELOG.md) · [crates.io](https://crates.io/crates/srt-runtime) · [docs.rs](https://docs.rs/srt-runtime)

#### st2022

Parses and serializes the HBRMT payload header that carries uncompressed SDI over RTP, and merges redundant ST 2022-7 RTP paths into one stream without a switch-over gap, reporting every packet no path delivered.

- **Standards:** SMPTE ST 2022-6:2012, SMPTE ST 2022-7:2019
- **Cargo description:** SMPTE ST 2022-6 HBRMT (SDI-over-IP) RTP payload header parser and ST 2022-7 seamless protection switching merger
- **Version (in-tree):** 0.7.1 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 4
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`rtp-packet`](#rtp-packet)
- **Used by (workspace):** [`media-plane`](#media-plane)
- **Links:** [README](../st2022/README.md) · [CHANGELOG](../st2022/CHANGELOG.md) · [crates.io](https://crates.io/crates/st2022) · [docs.rs](https://docs.rs/st2022)

#### rtsp-runtime

Driveable client and server state machines with CSeq correlation, Transport negotiation and interleaved framing over the `rtsp-types` codec, with auth through `broadcast-auth`. The optional `tokio` (+ `tls`) feature adds a socket adapter. The optional `rtsp2` feature adds sans-IO RTSP 2.0 (RFC 7826) client and server engines and its typed headers; they have no socket adapter. Requires `std`.

- **Standards:** RFC 7826 (RTSP 2.0, feature `rtsp2`); RFC 2326 (RTSP 1.0) incl. Appendix A state machines, §10.12 interleaving, §12.39 Transport, §14 auth
- **Cargo description:** Sans-IO RTSP 1.0 (RFC 2326) session engine — driveable client + server state machines, interleaved RTP/RTCP framing, Basic/Digest/Bearer auth (via broadcast-auth), over the rtsp-types codec; optional tokio (+ rustls) socket adapter.
- **Version (in-tree):** 0.16.1 · **Status:** on crates.io · **`no_std` proven in CI:** no · **Layer:** 5
- **Depends on (workspace):** [`broadcast-auth`](#broadcast-auth), [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`broadcast-net`](#broadcast-net), [`buffering-runtime`](#buffering-runtime)
- **Used by (workspace):** [`broadcast-client`](#broadcast-client), [`multimux`](#multimux), [`test-harness`](#test-harness)
- **Links:** [README](../rtsp-runtime/README.md) · [CHANGELOG](../rtsp-runtime/CHANGELOG.md) · [crates.io](https://crates.io/crates/rtsp-runtime) · [docs.rs](https://docs.rs/rtsp-runtime)

#### webrtc-runtime

WHIP ingest and WHEP egress session establishment as state machines over `http` crate types; the caller drives HTTP. The optional `media` feature adds ICE + DTLS-SRTP transport (via the `rtc-*` crates), which `multimux`'s `whip`/`whep` features build on. Requires `std`.

- **Standards:** RFC 9725 (WHIP); draft-ietf-wish-whep-04; optional ICE/DTLS-SRTP transport (`media`)
- **Cargo description:** Sans-IO WHIP (RFC 9725) + WHEP (draft-ietf-wish-whep) HTTP signalling engine — SDP offer/answer, Trickle ICE, ICE restart, session lifecycle. No IO adapter; caller drives HTTP.
- **Version (in-tree):** 0.12.1 · **Status:** on crates.io · **`no_std` proven in CI:** no · **Layer:** 5
- **Depends on (workspace):** [`broadcast-auth`](#broadcast-auth), [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`broadcast-net`](#broadcast-net), [`rtp-packet`](#rtp-packet)
- **Used by (workspace):** [`multimux`](#multimux)
- **Links:** [README](../webrtc-runtime/README.md) · [CHANGELOG](../webrtc-runtime/CHANGELOG.md) · [crates.io](https://crates.io/crates/webrtc-runtime) · [docs.rs](https://docs.rs/webrtc-runtime)

#### dash-runtime

The player on top of `broadcast-dash` (the MPD model and parser live there): a lazy Segment plan (SegmentTemplate, SegmentTimeline, SegmentList, SegmentBase + sidx) with availability windows, a UTC clock fed by UTCTiming measurements, PeriodStart and live-edge arithmetic, and Representation selection. `DashClient` plays static and dynamic MPDs (SegmentTemplate/Timeline/List, on-demand `sidx`, multiple Periods with continuity) to ordered `Mp4Demux` samples, with typed failure classes and an origin pin; live adds a clock ladder (UTCTiming, host clock, response Date), join at the presentation delay, availability gating, MPD refresh and reset, and early/expired/missing classification. No I/O and no clock reads: every instant is an argument.

- **Standards:** ISO/IEC 23009-1:2026 (5.3, 5.6, 5.8.5.7, Annex A, Annex I); DASH-IF IOP v4.3 (live timing); ETSI TS 103 285 (BaseURL priority)
- **Cargo description:** Sans-IO MPEG-DASH (ISO/IEC 23009-1): MPD model and parser, segment addressing, UTC clock and live-edge arithmetic, a client for static and dynamic presentations (Alternative MPD events, CMCD, MPD lists), and DASH-IF Live Media Ingest. No I/O, no clock reads.
- **Version (in-tree):** 0.9.2 · **Status:** on crates.io · **`no_std` proven in CI:** no · **Layer:** 7
- **Depends on (workspace):** [`broadcast-auth`](#broadcast-auth), [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`broadcast-dash`](#broadcast-dash), [`broadcast-hls`](#broadcast-hls), [`broadcast-net`](#broadcast-net), [`container-probe`](#container-probe), [`isobmff`](#isobmff), [`media-plane`](#media-plane), [`transmux`](#transmux)
- **Used by (workspace):** [`broadcast-client`](#broadcast-client), [`multimux`](#multimux), [`test-harness`](#test-harness)
- **Links:** [README](../dash-runtime/README.md) · [CHANGELOG](../dash-runtime/CHANGELOG.md) · [docs + spec pointer](../dash-runtime/docs/) · [crates.io](https://crates.io/crates/dash-runtime) · [docs.rs](https://docs.rs/dash-runtime)

#### dvr-runtime

The one owner of the DVR on-disk format. A period is a media file (`pN.m4s`/`pN.ts`, fMP4 init at its head) plus an HLS Media Playlist (`pN.m3u8`, `EVENT`, one append per segment, closed with `ENDLIST`), with a playlist-level archive marker and a per-segment timing tag; every line is rendered and parsed by `broadcast-hls`. `ArchiveWriter` is sans-IO: it returns a plan of storage operations and commits only when the host reports success, so a failed roll changes nothing. The `read` module parses one period (torn-line rule, sequence/uri/range/map validation) and plans catch-up over the archive plus the live tail. `recover` rescans an fMP4 period's init and fragments. Feature `fs` adds the blocking `FsRecorder` and `FsArchive` (with its own bounded parsed-playlist cache). No clock reads, no serde, no JSON.

- **Standards:** RFC 8216 / RFC 8216bis (HLS Media Playlist, DATERANGE, vendor tags); ETSI EN 300 468 (EIT present/following, via dvb-si)
- **Cargo description:** Sans-IO DVR archive: the on-disk period format (an append-only HLS media playlist per period plus one media file), the writer's roll and retention state machine that returns a plan of storage operations, catch-up read planning, and typeless recovery. No I/O unless the `fs` feature is on, no clock reads.
- **Version (in-tree):** 0.3.2 · **Status:** on crates.io · **`no_std` proven in CI:** no · **Layer:** 7
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`broadcast-hls`](#broadcast-hls), [`broadcast-net`](#broadcast-net), [`dvb-si`](#dvb-si), [`isobmff`](#isobmff), [`media-plane`](#media-plane), [`mpeg-ts`](#mpeg-ts)
- **Used by (workspace):** [`multimux`](#multimux)
- **Links:** [README](../dvr-runtime/README.md) · [CHANGELOG](../dvr-runtime/CHANGELOG.md) · [docs + spec pointer](../dvr-runtime/docs/) · [crates.io](https://crates.io/crates/dvr-runtime) · [docs.rs](https://docs.rs/dvr-runtime)

#### hls-runtime

A caller-driven LL-HLS playback client (blocking reload, part prefetch, fMP4 demux output) and a sans-IO origin (`server`, feature `std`) that renders playlists and serves init/segment/part bytes straight from a `media-plane` `Trunk`.

- **Standards:** RFC 8216; draft-pantos-hls-rfc8216bis (LL-HLS)
- **Cargo description:** Sans-IO Low-Latency HLS (RFC 8216bis) client + server engines in one crate (blocking reload, part prefetch, rolling-window origin).
- **Version (in-tree):** 0.18.2 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 7
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`broadcast-hls`](#broadcast-hls), [`broadcast-net`](#broadcast-net), [`container-probe`](#container-probe), [`isobmff`](#isobmff), [`media-plane`](#media-plane), [`mpeg-ts`](#mpeg-ts), [`timed-metadata`](#timed-metadata), [`transmux`](#transmux)
- **Used by (workspace):** [`broadcast-client`](#broadcast-client), [`multimux`](#multimux), [`test-harness`](#test-harness)
- **Links:** [README](../hls-runtime/README.md) · [CHANGELOG](../hls-runtime/CHANGELOG.md) · [crates.io](https://crates.io/crates/hls-runtime) · [docs.rs](https://docs.rs/hls-runtime)

#### smooth-runtime

The one Smooth pull client that `broadcast-client` and `multimux` both adapt: `SmoothClient` is driven with `poll`, `on_manifest`, `on_fragment` and `on_failure` and drained with `next_output`. It owns manifest fetch and live refresh, `<Protection>` refusal, `StreamIndex` identity across a refresh, stream and quality selection, chunk enumeration, fragment URL resolution, first-fragment track-id discovery, the synthetic init segment, the `tfxd` timestamp base, the encrypted-fragment probe, retry with backoff, live join look-ahead inside the DVR window and discontinuity handling. Manifest syntax is `broadcast-smooth`'s and the codec glue is `transmux`'s. No I/O and no clock reads: every instant is an argument.

- **Standards:** MS-SSTR (Microsoft Open Specifications), client Manifest and fragment responses (transcription in the private repo)
- **Cargo description:** Sans-IO Smooth Streaming (MS-SSTR) engine: a pull client (manifest fetch/refresh, stream/quality selection, chunk enumeration, fragment URLs, init/tfxd handling, retry/backoff, live join) and a live origin that renders the client Manifest and serves fragments from a media-plane Trunk. No I/O, no clock reads.
- **Version (in-tree):** 0.6.2 · **Status:** on crates.io · **`no_std` proven in CI:** no · **Layer:** 7
- **Depends on (workspace):** [`broadcast-bitstream`](#broadcast-bitstream), [`broadcast-core`](#broadcast-core), [`broadcast-net`](#broadcast-net), [`broadcast-smooth`](#broadcast-smooth), [`isobmff`](#isobmff), [`media-plane`](#media-plane), [`transmux`](#transmux)
- **Used by (workspace):** [`broadcast-client`](#broadcast-client), [`multimux`](#multimux), [`test-harness`](#test-harness)
- **Links:** [README](../smooth-runtime/README.md) · [CHANGELOG](../smooth-runtime/CHANGELOG.md) · [docs + spec pointer](../smooth-runtime/docs/) · [crates.io](https://crates.io/crates/smooth-runtime) · [docs.rs](https://docs.rs/smooth-runtime)

#### broadcast-client

Bytes-in/actions-out client session: auth layer, redirects, and TS-over-HTTP (`tshttp` module: reconnect/backoff, start and stall timers, 404/410 events), HLS (hls-runtime), DASH (dash-runtime), Smooth (smooth-runtime), RTSP (rtsp-runtime, RTP interleaved over TCP), RTMP play (rtmp-runtime), SRT caller (srt-runtime) and MPEG-TS over UDP or RTP sources. Caller-supplied monotonic time plus an optional host UTC anchor (`set_wall_clock`) for live DASH, no I/O, std.

- **Standards:** none (implementation-defined policy; requirements from zenith-tv player)
- **Cargo description:** Generic sans-IO client session: auth, redirects, and TS-over-HTTP, HLS, DASH, Smooth, RTMP, RTSP, UDP/RTP and SRT sources.
- **Version (in-tree):** 0.11.0 · **Status:** on crates.io · **`no_std` proven in CI:** no · **Layer:** 8
- **Depends on (workspace):** [`broadcast-auth`](#broadcast-auth), [`broadcast-bitstream`](#broadcast-bitstream), [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`broadcast-dash`](#broadcast-dash), [`broadcast-hls`](#broadcast-hls), [`broadcast-net`](#broadcast-net), [`buffering-runtime`](#buffering-runtime), [`dash-runtime`](#dash-runtime), [`dvb-si`](#dvb-si), [`hls-runtime`](#hls-runtime), [`isobmff`](#isobmff), [`mpeg-ts`](#mpeg-ts), [`rtmp-runtime`](#rtmp-runtime), [`rtp-packet`](#rtp-packet), [`rtsp-runtime`](#rtsp-runtime), [`smooth-runtime`](#smooth-runtime), [`srt-runtime`](#srt-runtime), [`transmux`](#transmux)
- **Used by (workspace):** [`multimux`](#multimux), [`test-harness`](#test-harness)
- **Links:** [README](../broadcast-client/README.md) · [CHANGELOG](../broadcast-client/CHANGELOG.md) · [docs + spec pointer](../broadcast-client/docs/) · [crates.io](https://crates.io/crates/broadcast-client) · [docs.rs](https://docs.rs/broadcast-client)

### Servers, runtimes and tools

The live origin stack, diagnostics, repair and CLI tools, and the sans-IO SSAI/playout cores.

#### ssai-runtime

Per-session ad-break state, a pluggable `AdDecisionProvider`, splice-point conditioning against real segment/keyframe boundaries, and per-session HLS Interstitial playlist rendering. No HTTP client and no VAST/VMAP.

- **Standards:** SCTE 35; draft-pantos-hls-rfc8216bis Appendix D (interstitials)
- **Cargo description:** Sans-IO SCTE-35 SSAI session core: per-session ad-break state, a pluggable ad-decision trait, splice-point conditioning, and per-session HLS Interstitial playlist rendering. No HTTP, no ad-decision client. no_std.
- **Version (in-tree):** 0.10.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 3
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`broadcast-hls`](#broadcast-hls)
- **Used by (workspace):** [`playout-runtime`](#playout-runtime)
- **Links:** [README](../ssai-runtime/README.md) · [CHANGELOG](../ssai-runtime/CHANGELOG.md) · [crates.io](https://crates.io/crates/ssai-runtime) · [docs.rs](https://docs.rs/ssai-runtime)

#### dvb-tools

Command-line analyzer over the DVB crates: dump changed SI sections (optionally as JSON), list services, print the EPG, show PID usage, and walk T2-MI down to the inner TS.

- **Standards:** see dvb-si, dvb-t2mi
- **Cargo description:** Command-line DVB stream analyzer (dump / services / epg / pids / t2mi) over the rust-broadcast crates.
- **Version (in-tree):** 17.5.0 · **Status:** on crates.io · **`no_std` proven in CI:** no · **Layer:** 4
- **Depends on (workspace):** [`broadcast-bitstream`](#broadcast-bitstream), [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`dvb-si`](#dvb-si), [`dvb-t2mi`](#dvb-t2mi), [`mpeg-ts`](#mpeg-ts)
- **Used by (workspace):** none
- **Links:** [README](../dvb-tools/README.md) · [CHANGELOG](../dvb-tools/CHANGELOG.md) · [crates.io](https://crates.io/crates/dvb-tools)

#### playout-runtime

Assembles a linear channel from an ordered programme/ad/slate schedule, plans each join (PTS rebase offset and discontinuity detection) and emits the SCTE 35 `splice_insert()` points a transition implies. No HTTP, no tokio, no transcoding.

- **Standards:** SCTE 35 (via scte35-splice)
- **Cargo description:** Sans-IO linear channel playout: a schedule model (programme/ad/slate), transition planning across a join (PTS-rebase offset + discontinuity detection), and SCTE-35 splice_insert() emission points built with scte35-splice. No HTTP, no tokio, no transcoding.
- **Version (in-tree):** 0.10.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 4
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`scte35-splice`](#scte35-splice), [`ssai-runtime`](#ssai-runtime)
- **Used by (workspace):** none
- **Links:** [README](../playout-runtime/README.md) · [CHANGELOG](../playout-runtime/CHANGELOG.md) · [crates.io](https://crates.io/crates/playout-runtime) · [docs.rs](https://docs.rs/playout-runtime)

#### ts-remux

A sans-IO `Stage` that takes 188-byte packets from several inputs and emits one constant-bitrate multiplex: programme selection, an injective PID and programme-number map (keep if free, allocate otherwise, caller overrides), PAT/PMT/CAT/SDT regenerated through `dvb-si`, EIT actual forwarded with its identity fields rewritten, ECM/EMM PIDs remapped with the payload untouched, null padding to the stated rate and PCR recomputed from the output slot. Every bound and overload policy is the caller's. No input clock recovery, statistical multiplexing, seamless switching or T-STD verification. The `cli` feature builds the `ts-remux` binary.

- **Standards:** ISO/IEC 13818-1 (H.222.0); ETSI EN 300 468; ETSI TS 101 154
- **Cargo description:** MPEG-2 TS remultiplexer: N inputs (SPTS or MPTS) to one constant-bitrate MPTS with PID remap, regenerated PSI/SI and PCR recomputed from the output slot (ISO/IEC 13818-1, ETSI EN 300 468).
- **Version (in-tree):** 0.2.2 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 4
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`dvb-si`](#dvb-si), [`mpeg-ts`](#mpeg-ts)
- **Used by (workspace):** none
- **Links:** [README](../ts-remux/README.md) · [CHANGELOG](../ts-remux/CHANGELOG.md) · [docs + spec pointer](../ts-remux/docs/) · [crates.io](https://crates.io/crates/ts-remux) · [docs.rs](https://docs.rs/ts-remux)

#### ts-fix

A builder-driven streaming engine that takes 188-byte packets in and emits repaired packets out; each operation is opt-in and the engine fixes their order. Container layer only, no codec parsing. The `cli` feature builds the binary.

- **Standards:** ISO/IEC 13818-1
- **Cargo description:** MPEG-2 TS repair / remux — continuity, PID filter, PAT/PMT regen, stuffing, PCR restamp (ISO/IEC 13818-1).
- **Version (in-tree):** 0.13.2 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 5
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`dvb-conformance`](#dvb-conformance), [`dvb-si`](#dvb-si), [`mpeg-ts`](#mpeg-ts)
- **Used by (workspace):** none
- **Links:** [README](../ts-fix/README.md) · [CHANGELOG](../ts-fix/CHANGELOG.md) · [crates.io](https://crates.io/crates/ts-fix) · [docs.rs](https://docs.rs/ts-fix)

#### media-doctor

A pluggable diagnostics harness: each `Diagnostic` checks one rule (sync, PAT/PMT versioning, continuity, PCR, PTS/DTS monotonicity, SCTE 35 splice consistency) and produces findings, plus HLS playlist, DASH MPD and fMP4/CMAF structural validation. Features `net`/`metrics` serve Prometheus; `cli` builds the `media-doctor` binary.

- **Standards:** Checks against ISO/IEC 13818-1, RFC 8216, ISO/IEC 23009-1, SCTE 35
- **Cargo description:** Streaming DVB/MPEG-TS, fMP4/CMAF, HLS and DASH diagnostics harness with pluggable checks, a CLI and a live UDP watch mode exporting Prometheus metrics.
- **Version (in-tree):** 0.20.2 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 6
- **Depends on (workspace):** [`broadcast-bitstream`](#broadcast-bitstream), [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`broadcast-dash`](#broadcast-dash), [`broadcast-hls`](#broadcast-hls), [`broadcast-net`](#broadcast-net), [`container-probe`](#container-probe), [`dvb-conformance`](#dvb-conformance), [`dvb-si`](#dvb-si), [`isobmff`](#isobmff), [`mpeg-pes`](#mpeg-pes), [`mpeg-ts`](#mpeg-ts), [`scte35-splice`](#scte35-splice), [`transmux`](#transmux)
- **Used by (workspace):** [`compliance-probe`](#compliance-probe)
- **Links:** [README](../media-doctor/README.md) · [CHANGELOG](../media-doctor/CHANGELOG.md) · [crates.io](https://crates.io/crates/media-doctor) · [docs.rs](https://docs.rs/media-doctor)

#### media-plane

Four layers (`Dialer`/`Listener` -> byte stages -> `IngestSession` -> IR transforms -> `Trunk`). A `Trunk` holds bounded sample/segment/event/part rings with cursor subscribers that report lag in-band, and supports served, push and segment egress with tiered retention and DVR pinning. Byte layer is `no_std` + `alloc`; `Trunk` and above need `std`.

- **Standards:** none of its own (architecture layer)
- **Cargo description:** The ingress/egress spine for a live media origin: Dialer/Listener -> byte stages -> IngestSession -> Trunk (bounded sample/segment/event/part rings with cursor subscribers), three egress shapes (served/push/segment), and tiered retention with DVR pinning. Built on broadcast_core::stage::Stage. no_std + alloc byte layer; Trunk and above require std.
- **Version (in-tree):** 0.16.2 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 6
- **Depends on (workspace):** [`broadcast-bitstream`](#broadcast-bitstream), [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`broadcast-hls`](#broadcast-hls), [`broadcast-net`](#broadcast-net), [`caption-convert`](#caption-convert), [`container-probe`](#container-probe), [`dvb-si`](#dvb-si), [`isobmff`](#isobmff), [`rtmp-runtime`](#rtmp-runtime), [`st2022`](#st2022), [`timed-metadata`](#timed-metadata), [`transmux`](#transmux)
- **Used by (workspace):** [`compliance-probe`](#compliance-probe), [`dash-runtime`](#dash-runtime), [`dvr-runtime`](#dvr-runtime), [`hls-runtime`](#hls-runtime), [`multimux`](#multimux), [`smooth-runtime`](#smooth-runtime), [`test-harness`](#test-harness)
- **Links:** [README](../media-plane/README.md) · [CHANGELOG](../media-plane/CHANGELOG.md) · [docs + spec pointer](../media-plane/docs/) · [crates.io](https://crates.io/crates/media-plane) · [docs.rs](https://docs.rs/media-plane)

#### compliance-probe

Runs beside a live stream and exports `dvb-conformance` indicators, a PCR drift/jitter estimate (distinct from TR 101 290 indicator 2.4, which is not emitted) and `splice_insert` sanity checks through the `metrics` facade for a host to render as Prometheus.

- **Standards:** ETSI TR 101 290 (via dvb-conformance); SCTE 35
- **Cargo description:** Live TR 101 290 conformance + PCR-drift + SCTE-35 cue-sanity probe over a media-plane Trunk/ByteTap, exported through the `metrics` facade for a host process to render as Prometheus.
- **Version (in-tree):** 0.13.2 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 7
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`dvb-conformance`](#dvb-conformance), [`media-doctor`](#media-doctor), [`media-plane`](#media-plane), [`mpeg-ts`](#mpeg-ts), [`scte35-splice`](#scte35-splice), [`timed-metadata`](#timed-metadata)
- **Used by (workspace):** none
- **Links:** [README](../compliance-probe/README.md) · [CHANGELOG](../compliance-probe/CHANGELOG.md) · [crates.io](https://crates.io/crates/compliance-probe) · [docs.rs](https://docs.rs/compliance-probe)

#### multimux

Ingest RTSP, RTP/UDP, TS over UDP or HTTP, SRT, HLS/DASH/Smooth pull, RTMP push WHIP (feature `whip`), DASH-IF Live Media Ingest or a local file, and serve each stream as LL-HLS, DASH, LL-DASH, Smooth, TS-HLS, WHEP (feature `whep`) or catch-up, or push it out over SRT, RTMP, RTSP, UDP, RTP or DASH-IF Live Media Ingest. Muxing only, never transcoding. Includes shared output auth, a scheme plugin registry, Prometheus metrics and supervised reconnect. Requires `std`.

- **Standards:** Composes the live and container crates (RTSP, RTP, SRT, RTMP, HLS, DASH, Smooth, WHIP/WHEP)
- **Cargo description:** Multi-input (RTSP/RTP/TS-UDP/TS-HTTP/SRT/HLS-pull/DASH-pull/Smooth-pull/RTMP/file), multi-output (LL-HLS/DASH/LL-DASH/Smooth/TS-HLS/catch-up + SRT/RTMP/RTSP push) just-in-time repackaging HTTP origin (library: tokio + axum), with shared output auth and an external scheme plugin registry.
- **Version (in-tree):** 0.25.0 · **Status:** on crates.io · **`no_std` proven in CI:** no · **Layer:** 9
- **Depends on (workspace):** [`broadcast-auth`](#broadcast-auth), [`broadcast-client`](#broadcast-client), [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`broadcast-dash`](#broadcast-dash), [`broadcast-hls`](#broadcast-hls), [`broadcast-matroska`](#broadcast-matroska), [`broadcast-net`](#broadcast-net), [`broadcast-smooth`](#broadcast-smooth), [`buffering-runtime`](#buffering-runtime), [`container-probe`](#container-probe), [`dash-runtime`](#dash-runtime), [`dvb-si`](#dvb-si), [`dvr-runtime`](#dvr-runtime), [`hls-runtime`](#hls-runtime), [`isobmff`](#isobmff), [`isobmff-tokio`](#isobmff-tokio), [`media-plane`](#media-plane), [`mpeg-ps`](#mpeg-ps), [`mpeg-ts`](#mpeg-ts), [`rtmp-runtime`](#rtmp-runtime), [`rtp-packet`](#rtp-packet), [`rtsp-runtime`](#rtsp-runtime), [`smooth-runtime`](#smooth-runtime), [`srt-runtime`](#srt-runtime), [`timed-metadata`](#timed-metadata), [`transmux`](#transmux), [`webrtc-runtime`](#webrtc-runtime)
- **Used by (workspace):** [`multimux-cli`](#multimux-cli)
- **Links:** [README](../multimux/README.md) · [CHANGELOG](../multimux/CHANGELOG.md) · [docs + spec pointer](../multimux/docs/) · [crates.io](https://crates.io/crates/multimux) · [docs.rs](https://docs.rs/multimux)

#### multimux-cli

Runs a `multimux` origin. The quick-start flags accept RTSP input and LL-HLS/DASH output (plus shorthands for the push outputs); every other input and output kind is reachable through `--config`.

- **Standards:** see multimux
- **Cargo description:** CLI for multimux — a config-driven, multi-input/multi-output (RTSP/RTP/TS-UDP/TS-HTTP/SRT/HLS-pull/DASH-pull/Smooth-pull/RTMP/file -> LL-HLS/DASH/LL-DASH/Smooth/TS-HLS/catch-up + SRT/RTMP/RTSP push) just-in-time repackaging HTTP origin.
- **Version (in-tree):** 0.23.0 · **Status:** on crates.io · **`no_std` proven in CI:** no · **Layer:** 10
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`multimux`](#multimux)
- **Used by (workspace):** none
- **Links:** [README](../multimux-cli/README.md) · [CHANGELOG](../multimux-cli/CHANGELOG.md) · [crates.io](https://crates.io/crates/multimux-cli)

### Professional media (SMPTE / AES / Dolby)

Studio and file-based interchange formats.

#### rdd29

Parses and builds Atmos frames and their elements, including bed definitions, object definitions and audio data DLC elements.

- **Standards:** SMPTE RDD 29:2019
- **Cargo description:** SMPTE RDD 29:2019 Dolby Atmos bitstream — frame/element framing + bed/object metadata, no_std.
- **Version (in-tree):** 0.10.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 1
- **Depends on (workspace):** [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** none
- **Links:** [README](../rdd29/README.md) · [CHANGELOG](../rdd29/CHANGELOG.md) · [crates.io](https://crates.io/crates/rdd29) · [docs.rs](https://docs.rs/rdd29)

#### st337

Parses and builds the burst preamble (Pa..Pd, or the extended Pa..Pf form) with an opaque burst payload, cross-checked against a real E-AC-3 burst and ffmpeg's spdif muxer.

- **Standards:** SMPTE ST 337:2015
- **Cargo description:** SMPTE ST 337-2015 non-PCM audio/data burst-preamble framing over AES3 (16-bit mode) — typed parse/serialize of Pa/Pb/Pc/Pd(/Pe/Pf) + opaque payload, no_std.
- **Version (in-tree):** 0.9.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 1
- **Depends on (workspace):** [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** none
- **Links:** [README](../st337/README.md) · [CHANGELOG](../st337/CHANGELOG.md) · [crates.io](https://crates.io/crates/st337) · [docs.rs](https://docs.rs/st337)

#### st12-1

Parses and builds the LTC codeword: BCD time address, drop-frame and colour-frame flags, rate-dependent flag bits, eight binary groups and the sync word. Does not modulate or demodulate the audio signal.

- **Standards:** SMPTE ST 12-1:2014 §9
- **Cargo description:** SMPTE ST 12-1:2014 Linear Timecode (LTC) — the 80-bit logical LTC codeword: BCD time address, drop/color frame flags, binary groups, sync word. no_std.
- **Version (in-tree):** 0.9.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 2
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** none
- **Links:** [README](../st12-1/README.md) · [CHANGELOG](../st12-1/CHANGELOG.md) · [crates.io](https://crates.io/crates/st12-1) · [docs.rs](https://docs.rs/st12-1)

#### st377-1

Types the MXF backbone: KLV framing, partition packs, the primer pack, local-set structural metadata (Preface, Identification, ContentStorage, EssenceContainerData), OP1a packages/tracks/components and the random index pack. Essence-container mappings and descriptive metadata plug-ins are out of scope.

- **Standards:** SMPTE ST 377-1:2019; ST 336:2017 (KLV); ST 378M-2004 (OP1a)
- **Cargo description:** SMPTE ST 377-1:2019 Material Exchange Format (MXF) file format — KLV framing, Partition Pack, Primer Pack, local-set structural metadata (Preface/Identification/ContentStorage/EssenceContainerData), OP1a structural metadata (Material/Source Package, Tracks, Sequence, SourceClip, TimecodeComponent, FillerComponent), Random Index Pack. no_std.
- **Version (in-tree):** 0.10.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 2
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** none
- **Links:** [README](../st377-1/README.md) · [CHANGELOG](../st377-1/CHANGELOG.md) · [crates.io](https://crates.io/crates/st377-1) · [docs.rs](https://docs.rs/st377-1)

### IP and multicast delivery over broadcast

IP-over-TS encapsulation, multicast object delivery, DVB-MABR and the (archived) ATSC 3.0 crates.

#### rmt-flute

LCT headers with flag-driven field sizing, header-extension chains, ALC and FEC payload IDs, FLUTE EXT_FDT/EXT_CENC and NORM messages. Pure IETF RMT; DVB, 3GPP and ATSC profiles sit on top of it.

- **Standards:** RFC 5651 (LCT); RFC 5775 (ALC); RFC 6726 (FLUTE); RFC 5740 (NORM); RFC 5052 (FEC building block)
- **Cargo description:** ALC/LCT/FLUTE/NORM multicast object-delivery wire formats (RFC 5651/5775/6726/5740): LCT headers with flag-driven CCI/TSI/TOI sizing, header-extension chains, ALC + FEC Payload IDs, FLUTE EXT_FDT/EXT_CENC, and NORM messages.
- **Version (in-tree):** 0.12.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 1
- **Depends on (workspace):** [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** [`atsc3-route`](#atsc3-route)
- **Links:** [README](../rmt-flute/README.md) · [CHANGELOG](../rmt-flute/CHANGELOG.md) · [crates.io](https://crates.io/crates/rmt-flute) · [docs.rs](https://docs.rs/rmt-flute)

#### atsc3-route

ROUTE binary framing on top of `rmt-flute`: header-extension type constants, source/repair FEC Payload ID layouts and the codepoint semantics table. The typed extension decoders were removed because no real capture carries them. No XML, S-TSID or SLS.

- **Standards:** ATSC A/331 Annex A; RFC 6330 (RaptorQ payload ID)
- **Cargo description:** ATSC A/331 Annex A ROUTE binary framing: EXT_ROUTE_PRESENTATION_TIME / EXT_TOL header-extension type (HET) constants, source/repair FEC Payload ID layouts, and the Codepoint (CP) delivery-object semantics table. Built on rmt-flute's LCT/ALC/FLUTE; no XML/S-TSID/SLS.
- **Version (in-tree):** 0.8.0 · **Status:** archived, on crates.io · **`no_std` proven in CI:** yes · **Layer:** 2
- **Depends on (workspace):** [`broadcast-core`](#broadcast-core), [`rmt-flute`](#rmt-flute)
- **Used by (workspace):** none
- **Links:** [README](../atsc3-route/README.md) · [CHANGELOG](../atsc3-route/CHANGELOG.md) · [crates.io](https://crates.io/crates/atsc3-route) · [docs.rs](https://docs.rs/atsc3-route)

#### dvb-mabr

Reads and writes the `MulticastServerConfiguration` and `MulticastGatewayConfiguration` documents that coordinate a DVB-MABR system. XML through `quick-xml`; requires `std` for anything but the error type.

- **Standards:** ETSI TS 103 769 V1.2.1 clause 10
- **Cargo description:** DVB multicast ABR (ETSI TS 103 769) session configuration XML parser/serializer
- **Version (in-tree):** 0.9.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 2
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** none
- **Links:** [README](../dvb-mabr/README.md) · [CHANGELOG](../dvb-mabr/CHANGELOG.md) · [crates.io](https://crates.io/crates/dvb-mabr) · [docs.rs](https://docs.rs/dvb-mabr)

#### ule

Encapsulates and decapsulates network-layer PDUs as SNDUs (with optional destination NPA address and CRC-32), walks extension-header chains, and reassembles SNDUs from TS packets on one PID. For GSE use the external `dvb-gse` crate.

- **Standards:** RFC 4326; RFC 5163
- **Cargo description:** ULE (Unidirectional Lightweight Encapsulation, RFC 4326 + RFC 5163) — IP over MPEG-2 TS: SNDU encapsulation, extension-header chains, and TS-packet de-fragmentation.
- **Version (in-tree):** 0.11.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 3
- **Depends on (workspace):** [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`mpeg-ts`](#mpeg-ts)
- **Used by (workspace):** none
- **Links:** [README](../ule/README.md) · [CHANGELOG](../ule/CHANGELOG.md) · [crates.io](https://crates.io/crates/ule) · [docs.rs](https://docs.rs/ule)

### Measurement

Signal measurement with no wire format.

#### broadcast-loudness

K-weighting at any non-zero sample rate (coefficients derived by bilinear transform, matching the BS.1770 48 kHz tables), gated integrated loudness, momentary and short-term loudness, loudness range and true peak, verified against the EBU Tech 3341 compliance signals. Chinese NRTA target profiles are included.

- **Standards:** ITU-R BS.1770-5 (11/2023); EBU R 128, Tech 3341, Tech 3342 (all November 2023); GY/T 282-2014, GY/T 377-2023, GY/T 379-2023 target profiles
- **Cargo description:** EBU R 128 / ITU-R BS.1770-5 loudness measurement: K-weighting, integrated/short-term/momentary loudness (LUFS), loudness range (LRA), and true-peak (dBTP). no_std + alloc.
- **Version (in-tree):** 0.11.0 · **Status:** on crates.io · **`no_std` proven in CI:** yes · **Layer:** 1
- **Depends on (workspace):** [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** none
- **Links:** [README](../broadcast-loudness/README.md) · [CHANGELOG](../broadcast-loudness/CHANGELOG.md) · [crates.io](https://crates.io/crates/broadcast-loudness) · [docs.rs](https://docs.rs/broadcast-loudness)

### Internal test helpers and retired crates

The archived crates here are empty: each keeps its crates.io page as a pointer to the crate that replaced it. The rest are `publish = false` dev-dependencies shared by the workspace's test suites.

#### mp4-emsg

No code and no dependencies. This crate exists only to give the crates.io page a final migration notice; its former history is in the tombstone CHANGELOG.

- **Standards:** n/a
- **Cargo description:** Deprecated: moved to isobmff (isobmff::emsg). This crate now carries migration documentation only.
- **Version (in-tree):** 0.10.0 · **Status:** archived, on crates.io · **`no_std` proven in CI:** no · **Layer:** 0
- **Depends on (workspace):** none
- **Used by (workspace):** none
- **Links:** [README](../tombstones/mp4-emsg/README.md) · [CHANGELOG](../tombstones/mp4-emsg/CHANGELOG.md) · [crates.io](https://crates.io/crates/mp4-emsg) · [docs.rs](https://docs.rs/mp4-emsg)

#### rtcp-packet

No code and no dependencies. This crate exists only to give the crates.io page a final migration notice; its former history is in the tombstone CHANGELOG.

- **Standards:** n/a
- **Cargo description:** Deprecated: moved to rtp-packet (rtp_packet::rtcp). This crate now carries migration documentation only.
- **Version (in-tree):** 0.7.0 · **Status:** archived, on crates.io · **`no_std` proven in CI:** no · **Layer:** 0
- **Depends on (workspace):** none
- **Used by (workspace):** none
- **Links:** [README](../tombstones/rtcp-packet/README.md) · [CHANGELOG](../tombstones/rtcp-packet/CHANGELOG.md) · [crates.io](https://crates.io/crates/rtcp-packet) · [docs.rs](https://docs.rs/rtcp-packet)

#### test-alloc

The single audited copy of the counting and capping allocators used by allocation-bound tests in several crates. Every impl delegates unchanged to `System`.

- **Standards:** n/a
- **Cargo description:** Counting/capping global allocators shared by workspace allocation-bound tests (unpublished).
- **Version (in-tree):** 0.1.0 · **Status:** internal, `publish = false` · **`no_std` proven in CI:** no · **Layer:** 0
- **Depends on (workspace):** none
- **Used by (workspace):** none
- **Links:** [CHANGELOG](../test-alloc/CHANGELOG.md)

#### tshttp-runtime

No code and no dependencies. This crate exists only to give the crates.io page a final migration notice; its former history is in the tombstone CHANGELOG.

- **Standards:** n/a
- **Cargo description:** Deprecated: moved to broadcast-client (broadcast_client::session::Session). This crate now carries migration documentation only.
- **Version (in-tree):** 0.3.0 · **Status:** archived, on crates.io · **`no_std` proven in CI:** no · **Layer:** 0
- **Depends on (workspace):** none
- **Used by (workspace):** none
- **Links:** [README](../tombstones/tshttp-runtime/README.md) · [CHANGELOG](../tombstones/tshttp-runtime/CHANGELOG.md) · [crates.io](https://crates.io/crates/tshttp-runtime) · [docs.rs](https://docs.rs/tshttp-runtime)

#### workspace-guards

One test binary that walks every crate named in each guard's data table (`non_exhaustive`, `label`, `truncation`, `clock33`, the de-hand-roll tripwires, `secret_debug`), with each crate's SKIP list or allowlist and its reasons carried verbatim; a new crate adds a table line instead of copying a test file.

- **Standards:** n/a
- **Cargo description:** Workspace-wide lexical guard tests with per-crate data tables (unpublished).
- **Version (in-tree):** 0.1.0 · **Status:** internal, `publish = false` · **`no_std` proven in CI:** no · **Layer:** 0
- **Depends on (workspace):** none
- **Used by (workspace):** none
- **Links:** [CHANGELOG](../workspace-guards/CHANGELOG.md)

#### test-fixtures

Resolves `<workspace>/fixtures` once, in one place, so test suites cannot get the relative path wrong. Module `process` holds `output_bounded` (run an external tool with stdout/stderr redirected to files and a hard deadline, so a grandchild holding a pipe cannot hang the test), `spawn_group` (own process group plus a parent-death watchdog), `KillOnDrop`, `tool_available`, free-port helpers and the `mediastreamvalidator` runner.

- **Standards:** n/a
- **Cargo description:** Workspace fixture loader shared by test suites (unpublished).
- **Version (in-tree):** 0.1.0 · **Status:** internal, `publish = false` · **`no_std` proven in CI:** no · **Layer:** 1
- **Depends on (workspace):** [`broadcast-core`](#broadcast-core)
- **Used by (workspace):** [`test-harness`](#test-harness)
- **Links:** [CHANGELOG](../test-fixtures/CHANGELOG.md)

#### test-harness

One copy of the DASH loopback simulator (world/synth/capture/loopback), the RTMP play peer, and fmp4_split, exposed as pub modules for dev-dependency use by dash-runtime, broadcast-client, transmux and hls-runtime.

- **Standards:** n/a
- **Cargo description:** Shared test harnesses for workspace integration tests (unpublished).
- **Version (in-tree):** 0.1.0 · **Status:** internal, `publish = false` · **`no_std` proven in CI:** no · **Layer:** 9
- **Depends on (workspace):** [`broadcast-auth`](#broadcast-auth), [`broadcast-bitstream`](#broadcast-bitstream), [`broadcast-client`](#broadcast-client), [`broadcast-common`](#broadcast-common), [`broadcast-core`](#broadcast-core), [`broadcast-dash`](#broadcast-dash), [`broadcast-hls`](#broadcast-hls), [`broadcast-matroska`](#broadcast-matroska), [`broadcast-net`](#broadcast-net), [`broadcast-smooth`](#broadcast-smooth), [`buffering-runtime`](#buffering-runtime), [`container-probe`](#container-probe), [`dash-runtime`](#dash-runtime), [`dvb-si`](#dvb-si), [`hls-runtime`](#hls-runtime), [`isobmff`](#isobmff), [`media-plane`](#media-plane), [`mpeg-pes`](#mpeg-pes), [`mpeg-ps`](#mpeg-ps), [`rtmp-runtime`](#rtmp-runtime), [`rtsp-runtime`](#rtsp-runtime), [`smooth-runtime`](#smooth-runtime), [`srt-runtime`](#srt-runtime), [`test-fixtures`](#test-fixtures), [`transmux`](#transmux)
- **Used by (workspace):** none
- **Links:** [CHANGELOG](../test-harness/CHANGELOG.md)

### Dependency layers

Layer 0 has no workspace dependencies; every other crate sits one layer above its deepest workspace dependency. Normal dependencies only (dev-dependencies are excluded, so the test helpers appear at layer 0 with no edges).

```text
layer 0: broadcast-core, mp4-emsg, rtcp-packet, test-alloc, tshttp-runtime, workspace-guards
layer 1: broadcast-codec, broadcast-common, broadcast-loudness, broadcast-matroska, cc-data, dvb-simulcrypt, isobmff, rdd29, rmt-flute, scte104, st337, test-fixtures
layer 2: atsc3-route, broadcast-bitstream, broadcast-cpix, broadcast-dash, broadcast-hls, broadcast-smooth, buffering-runtime, dvb-bbframe, dvb-mabr, dvb-subtitle, dvb-vbi, isobmff-private-format, isobmff-tokio, mpeg-ts, st12-1, st377-1, ttml-subtitle
layer 3: broadcast-net, container-probe, dvb-csa, dvb-si, dvb-t2mi, mpeg-pes, rtp-packet, scte35-splice, ssai-runtime, ule
layer 4: broadcast-auth, broadcast-subtitle, dvb-ci, dvb-conformance, dvb-stream, dvb-tools, mpeg-ps, playout-runtime, rist-runtime, rtmp-runtime, srt-runtime, st2022, st291, timed-metadata, ts-remux
layer 5: caption-convert, dvb-ci-runtime, rtsp-runtime, transmux, ts-fix, webrtc-runtime
layer 6: media-doctor, media-plane
layer 7: compliance-probe, dash-runtime, dvr-runtime, hls-runtime, smooth-runtime
layer 8: broadcast-client
layer 9: multimux, test-harness
layer 10: multimux-cli
```

The same graph as a diagram (transitive edges removed, so an arrow means "depends on directly, and not already through another arrow"; the internal test helpers are omitted):

```mermaid
flowchart BT
  subgraph L0["layer 0"]
    broadcast_core["broadcast-core"]
    mp4_emsg["mp4-emsg"]
    rtcp_packet["rtcp-packet"]
    tshttp_runtime["tshttp-runtime"]
  end
  subgraph L1["layer 1"]
    broadcast_codec["broadcast-codec"]
    broadcast_common["broadcast-common"]
    broadcast_loudness["broadcast-loudness"]
    broadcast_matroska["broadcast-matroska"]
    cc_data["cc-data"]
    dvb_simulcrypt["dvb-simulcrypt"]
    isobmff["isobmff"]
    rdd29["rdd29"]
    rmt_flute["rmt-flute"]
    scte104["scte104"]
    st337["st337"]
  end
  subgraph L2["layer 2"]
    atsc3_route["atsc3-route"]
    broadcast_bitstream["broadcast-bitstream"]
    broadcast_cpix["broadcast-cpix"]
    broadcast_dash["broadcast-dash"]
    broadcast_hls["broadcast-hls"]
    broadcast_smooth["broadcast-smooth"]
    buffering_runtime["buffering-runtime"]
    dvb_bbframe["dvb-bbframe"]
    dvb_mabr["dvb-mabr"]
    dvb_subtitle["dvb-subtitle"]
    dvb_vbi["dvb-vbi"]
    isobmff_tokio["isobmff-tokio"]
    mpeg_ts["mpeg-ts"]
    st12_1["st12-1"]
    st377_1["st377-1"]
    ttml_subtitle["ttml-subtitle"]
  end
  subgraph L3["layer 3"]
    broadcast_net["broadcast-net"]
    container_probe["container-probe"]
    dvb_csa["dvb-csa"]
    dvb_si["dvb-si"]
    dvb_t2mi["dvb-t2mi"]
    mpeg_pes["mpeg-pes"]
    rtp_packet["rtp-packet"]
    scte35_splice["scte35-splice"]
    ssai_runtime["ssai-runtime"]
    ule["ule"]
  end
  subgraph L4["layer 4"]
    broadcast_auth["broadcast-auth"]
    broadcast_subtitle["broadcast-subtitle"]
    dvb_ci["dvb-ci"]
    dvb_conformance["dvb-conformance"]
    dvb_stream["dvb-stream"]
    dvb_tools["dvb-tools"]
    mpeg_ps["mpeg-ps"]
    playout_runtime["playout-runtime"]
    rist_runtime["rist-runtime"]
    rtmp_runtime["rtmp-runtime"]
    srt_runtime["srt-runtime"]
    st2022["st2022"]
    st291["st291"]
    timed_metadata["timed-metadata"]
    ts_remux["ts-remux"]
  end
  subgraph L5["layer 5"]
    caption_convert["caption-convert"]
    dvb_ci_runtime["dvb-ci-runtime"]
    rtsp_runtime["rtsp-runtime"]
    transmux["transmux"]
    ts_fix["ts-fix"]
    webrtc_runtime["webrtc-runtime"]
  end
  subgraph L6["layer 6"]
    media_doctor["media-doctor"]
    media_plane["media-plane"]
  end
  subgraph L7["layer 7"]
    compliance_probe["compliance-probe"]
    dash_runtime["dash-runtime"]
    dvr_runtime["dvr-runtime"]
    hls_runtime["hls-runtime"]
    smooth_runtime["smooth-runtime"]
  end
  subgraph L8["layer 8"]
    broadcast_client["broadcast-client"]
  end
  subgraph L9["layer 9"]
    multimux["multimux"]
  end
  subgraph L10["layer 10"]
    multimux_cli["multimux-cli"]
  end
  atsc3_route --> rmt_flute
  broadcast_auth --> broadcast_net
  broadcast_bitstream --> isobmff
  broadcast_client --> dash_runtime
  broadcast_client --> hls_runtime
  broadcast_client --> rtsp_runtime
  broadcast_client --> smooth_runtime
  broadcast_client --> srt_runtime
  broadcast_codec --> broadcast_core
  broadcast_common --> broadcast_core
  broadcast_cpix --> broadcast_common
  broadcast_dash --> broadcast_common
  broadcast_hls --> broadcast_common
  broadcast_loudness --> broadcast_core
  broadcast_matroska --> broadcast_core
  broadcast_net --> broadcast_dash
  broadcast_smooth --> broadcast_common
  broadcast_subtitle --> dvb_si
  broadcast_subtitle --> dvb_subtitle
  broadcast_subtitle --> dvb_vbi
  buffering_runtime --> broadcast_common
  caption_convert --> cc_data
  caption_convert --> dvb_vbi
  caption_convert --> timed_metadata
  caption_convert --> ttml_subtitle
  cc_data --> broadcast_core
  compliance_probe --> media_doctor
  compliance_probe --> media_plane
  container_probe --> broadcast_bitstream
  dash_runtime --> broadcast_auth
  dash_runtime --> media_plane
  dvb_bbframe --> broadcast_common
  dvb_ci --> dvb_si
  dvb_ci_runtime --> dvb_ci
  dvb_conformance --> dvb_si
  dvb_conformance --> mpeg_pes
  dvb_csa --> mpeg_ts
  dvb_mabr --> broadcast_common
  dvb_si --> broadcast_bitstream
  dvb_si --> mpeg_ts
  dvb_simulcrypt --> broadcast_core
  dvb_stream --> broadcast_net
  dvb_stream --> dvb_si
  dvb_stream --> dvb_t2mi
  dvb_stream --> rtp_packet
  dvb_subtitle --> broadcast_common
  dvb_t2mi --> dvb_bbframe
  dvb_t2mi --> mpeg_ts
  dvb_tools --> dvb_si
  dvb_tools --> dvb_t2mi
  dvb_vbi --> broadcast_common
  dvr_runtime --> media_plane
  hls_runtime --> media_plane
  isobmff --> broadcast_core
  isobmff_private_format --> isobmff
  isobmff_tokio --> isobmff
  media_doctor --> dvb_conformance
  media_doctor --> scte35_splice
  media_doctor --> transmux
  media_plane --> caption_convert
  media_plane --> st2022
  media_plane --> transmux
  mpeg_pes --> mpeg_ts
  mpeg_ps --> mpeg_pes
  mpeg_ts --> broadcast_common
  multimux --> broadcast_client
  multimux --> dvr_runtime
  multimux --> isobmff_tokio
  multimux --> webrtc_runtime
  multimux_cli --> multimux
  playout_runtime --> scte35_splice
  playout_runtime --> ssai_runtime
  rdd29 --> broadcast_core
  rist_runtime --> rtp_packet
  rmt_flute --> broadcast_core
  rtmp_runtime --> broadcast_net
  rtp_packet --> mpeg_ts
  rtsp_runtime --> broadcast_auth
  rtsp_runtime --> buffering_runtime
  scte104 --> broadcast_core
  scte35_splice --> mpeg_ts
  smooth_runtime --> media_plane
  srt_runtime --> broadcast_net
  ssai_runtime --> broadcast_hls
  st12_1 --> broadcast_common
  st2022 --> rtp_packet
  st291 --> mpeg_pes
  st291 --> rtp_packet
  st337 --> broadcast_core
  st377_1 --> broadcast_common
  test_fixtures --> broadcast_core
  test_harness --> broadcast_client
  test_harness --> test_fixtures
  timed_metadata --> broadcast_hls
  timed_metadata --> isobmff
  timed_metadata --> scte35_splice
  transmux --> broadcast_codec
  transmux --> broadcast_cpix
  transmux --> broadcast_hls
  transmux --> broadcast_matroska
  transmux --> broadcast_smooth
  transmux --> cc_data
  transmux --> container_probe
  transmux --> dvb_si
  transmux --> mpeg_ps
  transmux --> rtmp_runtime
  transmux --> st291
  ts_fix --> dvb_conformance
  ts_remux --> dvb_si
  ttml_subtitle --> broadcast_common
  ule --> mpeg_ts
  webrtc_runtime --> broadcast_auth
  webrtc_runtime --> rtp_packet
```
<!-- END GENERATED: crate-index -->
