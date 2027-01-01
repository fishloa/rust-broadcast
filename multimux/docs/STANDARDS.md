# multimux: standards

[multimux README][crate-readme] · [docs.rs](https://docs.rs/multimux) · Other pages: [Getting started][getting_started] · [Configuration][configuration] · [Inputs][inputs] · [Outputs][outputs] · [Security][security] · [Admin API][admin_api] · [Recording][recording] · [Production][production] · **Standards**

After this page you know which standard each part of `multimux` follows, what can be used of it,
whether it is read or written, and what is still missing.

`multimux` is an HTTP application: it repackages streams, and the layouts stay in the crates it
builds on. CMAF output is the segments `transmux` writes: accepted by Apple's
`mediastreamvalidator` and read back by GPAC, Bento4 and FFmpeg, with constraints from DASH-IF
IOP v4.3 and CTA-5001-E. ISO/IEC 23000-19 is not held beyond partial previews and no clause of
it is claimed.

## Standards supported

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| IETF `draft-pantos-hls-rfc8216bis` -22 (1 May 2026) | LL-HLS output: parts, preload hint, blocking reload (§6.2.5.2), server control, delta updates (`_HLS_skip=YES`), `EXT-X-RENDITION-REPORT` for the split-audio and I-frame playlists; HLS pull input with `METHOD=AES-128` segment decryption | both | other key methods fail with a typed error |
| IETF RFC 8216 | Classic TS-segment HLS output (`ts_hls`) and catch-up playlists | write | none known (not compared with the text) |
| ISO/IEC 23009-1 (edition not recorded), ETSI TS 103 285 v1.4.1 | `dash` and `ll_dash` output (live MPD, `availabilityStartTime`, `SegmentTemplate`); DASH pull including `SegmentTimeline` | both | low latency in the DASH pull (it plays whole segments) |
| Microsoft MS-SSTR | Smooth output and pull | both | codecs other than H.264 and AAC |
| IETF RFC 2326 (RTSP 1.0) | RTSP pull (`rtsp`, `rtsps://`) and push (ANNOUNCE and RECORD), through `rtsp-runtime` | client | see `rtsp-runtime` |
| Adobe RTMP 1.0 | RTMP publish ingest, RTMP push (`rtmps://` over TLS), through `rtmp-runtime` | server and client | playing (pull) |
| SRT `draft-sharabayko-srt-01` | SRT caller and listener ingest, SRT push as caller, encrypted with a `passphrase` | both | rendezvous; push as listener; bonding |
| IETF RFC 9725 (WHIP), `draft-ietf-wish-whep` -04 | Feature `whip` ingest (H.264 only), feature `whep` egress, session resources, Trickle ICE, ICE restart; transport through `webrtc-runtime` | server | codecs other than H.264 on WHIP |
| DASH-IF Live Media Ingest 1.3 (1 Sep 2026), Interface-1 (CMAF ingest) | Receiver (`dashif_ingest` input) and sender (`dashif_cmaf_push` output): HTTP/1.1 POST and PUT of MPD, CMAF headers and segments or chunks, HTTP chunked and gzip request bodies, Basic, Digest and Bearer auth, the §5.3 status codes | both | TLS on the listener (terminate at a proxy); redundant-source failover |
| DASH-IF Live Media Ingest 1.3, Interface-2 (DASH and HLS ingest) | `dashif_interface2` input: PUT, POST and DELETE of manifests and media objects held and served back as received, the Table 6 extensions and media types, §5.3 status codes, the §7.3.4 order report; `dashif_push` output: fMP4 segments uploaded as an HLS presentation in the §7.3.4 order with the §7.1.3 retry rules | both | TLS on the listener |
| IETF RFC 3550 (RTP), RFC 6184 | Raw RTP/UDP ingest with SDP, low-delay H.264 and one-AAC-AU-per-packet depayload | read | out-of-order packets (in order only) |
| ISO/IEC 13818-1 (08/2023) | TS over UDP, HTTP and SRT in; TS out through `ts_hls` and push | both | codecs a TS cannot carry |
| IETF RFC 7617, 7616, 6750, 7235 (editions not held) | Pull-side client auth and output-side verify, through `broadcast-auth` | client and server | Digest other than MD5 `qop=auth` |

## Checked against other programs

These routes are exercised against programs that share no code with this workspace; each test
says so and is skipped when its program is missing:

- `rtp` input: ffmpeg's RTP muxer (video and AAC, with its own SDP) served as TS-HLS and read
  back by ffprobe.
- `whip` input: ffmpeg's `whip` muxer (FFmpeg 7.1 or later) over ICE and DTLS-SRTP, and a
  headless browser where Playwright is installed.
- `whep` output: mediamtx's WHEP source over ICE and DTLS-SRTP, and a headless browser.
- `rtsp_push` against mediamtx as the server; ffmpeg and mediamtx as RTSP clients of
  `rtsp-runtime`'s server.
- `srt` input and `srt_push` with encryption: libsrt's `srt-live-transmit` as the caller and as
  the listener, on a lossy link, with key refresh, a reconnect and a wrong passphrase.

## What each output plays in

| Output | Tested with |
|---|---|
| `llhls` | Apple's `mediastreamvalidator` (macOS), `ffprobe`, hls.js in a browser |
| `dash` | dash.js 5.2.0 and Shaka Player 4.16.7, with audio and video |
| `ll_dash` | dash.js |
| `smooth` | `ffprobe` on the fragments |
| `ts_hls` | `ffprobe` |

## Input by output

Every input feeds one trunk; every output reads from it, so any input can feed any allowed
output. What limits it is the input's codecs and the output's container.

| Input (`type`) | `llhls` / `dash` / `ll_dash` | `smooth` | `ts_hls` | `catchup` | `srt_push` / `rtsp_push` / `rtmp_push` | `whep` |
|---|---|---|---|---|---|---|
| `rtsp`, `rtp` | yes | H.264 + AAC | yes | with DVR | TS-carriable codecs | H.264 |
| `ts_udp`, `ts_http`, `srt` | yes | H.264 + AAC | yes | with DVR | TS-carriable codecs | H.264 |
| `hls_pull`, `dash_pull`, `smooth_pull` | yes | H.264 + AAC | yes | with DVR | TS-carriable codecs | H.264 |
| `rtmp` (FLV, H.264 + AAC only) | yes | yes | yes | with DVR | yes | H.264 |
| `file` | yes | H.264 + AAC | yes | with DVR | TS-carriable codecs | H.264 |
| `dashif_ingest` | yes | H.264 + AAC | yes | with DVR | TS-carriable codecs | H.264 |
| `dashif_interface2` | no outputs: objects are served as received | | | | | |
| `whip` (H.264 only) | yes | video only | yes | with DVR | yes | H.264 |
| `custom` | per plug-in | per plug-in | per plug-in | with DVR | per plug-in | per plug-in |

`ts_hls` cannot share a route with `llhls`, `dash`, `ll_dash` or `smooth` (one container per
route). `catchup` needs `dvr.enabled: true`. The TS-carriable codec set is that of
`transmux::TsMuxStage`.

[admin_api]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/ADMIN-API.md
[configuration]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/CONFIGURATION.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/README.md
[getting_started]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/GETTING-STARTED.md
[inputs]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md
[outputs]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/OUTPUTS.md
[production]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/PRODUCTION.md
[recording]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/RECORDING.md
[security]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/SECURITY.md
