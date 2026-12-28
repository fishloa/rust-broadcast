# Protocols

Which network protocols this workspace speaks, on which side, and with which
crate. Each name leads to its details. The last two columns are for the ready-made
server, [`multimux`](../multimux/): what it takes in and what it sends out. How to
set up each input and output: [multimux inputs](../multimux/docs/INPUTS.md) and
[multimux outputs](../multimux/docs/OUTPUTS.md); the rest of its documentation is
listed on its [README](../multimux/README.md).

**part**: some of the work is left to you. **messages only**: no client and no
server, only reading and writing the messages. **your TLS**: runs over a TLS
connection that your program makes. **–**: no.
"Encrypted" is about the libraries; what `multimux` leaves out is under
[limits](#limits-that-surprise-people).

| Protocol | Client | Server | Encrypted | `multimux` in | `multimux` out |
|---|---|---|---|---|---|
| **Live contribution** | | | | | |
| [RTSP 1.0](#rtsp-1) | yes | yes | yes | yes | yes |
| [RTSP 2.0](#rtsp-2) | yes | yes | your TLS | – | – |
| [RTP and RTCP](#rtp) | part | part | – | yes | yes |
| [SRT, caller and listener](#srt) | yes | yes | yes | yes | yes |
| [SRT, rendezvous](#srt-rendezvous) | yes | yes | yes | – | – |
| [RIST Simple Profile](#rist-simple) | part | part | – | – | – |
| [RIST Main Profile](#rist-main) | yes | yes | yes | – | – |
| [RTMP, publishing](#rtmp-publish) | yes | yes | your TLS | yes | yes |
| [RTMP, playing](#rtmp-play) | yes | – | your TLS | – | – |
| [WHIP (WebRTC in)](#whip) | yes | yes | yes | yes | – |
| [WHEP (WebRTC out)](#whep) | yes | yes | yes | – | yes |
| **Delivery over HTTP** | | | | | |
| [HLS](#hls) | yes | yes | your TLS | yes | yes |
| [Low-Latency HLS](#ll-hls) | yes | yes | your TLS | yes | yes |
| [DASH](#dash) | yes | part | your TLS | yes | yes |
| [Low-latency DASH](#ll-dash) | part | part | your TLS | part | yes |
| [Smooth Streaming](#smooth) | yes | yes | your TLS | yes | yes |
| [DASH-IF Ingest, Interface 1](#dashif-1) | yes | yes | your TLS | yes | yes |
| [DASH-IF Ingest, Interface 2](#dashif-2) | yes | yes | your TLS | yes | yes |
| [MPEG-TS over HTTP](#ts-http) | yes | – | your TLS | yes | – |
| **Broadcast networks and head-ends** | | | | | |
| [MPEG-TS over UDP](#ts-udp) | yes | part | – | yes | yes |
| [ST 2022-7](#st-2022-7) | yes | – | – | – | – |
| [Common Interface](#common-interface) | yes | – | – | – | – |
| **Messages only** | | | | | |
| [ST 2022-6](#st-2022-6) | messages only | messages only | – | – | – |
| [DVB SimulCrypt](#simulcrypt) | messages only | messages only | – | – | – |
| [SCTE 104](#scte-104) | messages only | messages only | – | – | – |
| [FLUTE, ALC, NORM](#flute) | messages only | messages only | – | – | – |
| [DVB-MABR](#dvb-mabr) | messages only | messages only | – | – | – |

## Details

### How to read the tables

- **engine**: runs the whole conversation. It does the handshake, keeps the
  state, answers, retries where the protocol says so.
- **part**: does one stated piece of the work; you write the rest.
- **syntax**: reads and writes the messages only. There is no client and no
  server; you would write them.
- **no**: nothing.
- **Encryption.** "Yes": the crate does it. "Your TLS": the protocol runs over a
  connection that your program secures.
- **Sockets.** The engines open no sockets themselves. "Your
  program" means that your code moves the bytes between the engine and the
  network, with any runtime you like. "Yes" means that the crate also has a ready adapter for
  the [tokio](https://tokio.rs) async runtime, behind the feature named.
- **`multimux` in / out**: the `type` of an input or the name of an output in
  its configuration file.

The tables describe the `main` branch. Links on type names lead to docs.rs, which
shows the last release; RTSP 2.0 is not in a release yet.

### Live contribution

| Protocol | Client side | Server side | Crate | Sockets | Encryption and login | `multimux` in | `multimux` out |
|---|---|---|---|---|---|---|---|
| <a id="rtsp-1"></a>**RTSP 1.0**, Real Time Streaming Protocol (cameras, media servers) | engine: `v1::Client` on the engine contract (docs/ENGINES.md), plays and publishes; also there: [`ClientSession`](https://docs.rs/rtsp-runtime/latest/rtsp_runtime/client/struct.ClientSession.html) | engine: `v1::Server` on the engine contract; also there: [`ServerSession`](https://docs.rs/rtsp-runtime/latest/rtsp_runtime/server/struct.ServerSession.html) | [`rtsp-runtime`](../rtsp-runtime/) | yes (`tokio`): [`AsyncRtspClient`](https://docs.rs/rtsp-runtime/latest/rtsp_runtime/io/struct.AsyncRtspClient.html), [`AsyncRtspServer`](https://docs.rs/rtsp-runtime/latest/rtsp_runtime/io/struct.AsyncRtspServer.html) | yes: TLS (`rtsps://`, feature `tls`). Client: Basic, Digest, Bearer. Server: you add the check | `rtsp` | `rtsp_push` |
| <a id="rtsp-2"></a>**RTSP 2.0** (not in a release yet) | engine: `v2::Client` on the engine contract (docs/ENGINES.md); [`v2::Client`](../rtsp-runtime/README.md#rtsp-20) | engine: [`v2::Server`](../rtsp-runtime/README.md#rtsp-20) | [`rtsp-runtime`](../rtsp-runtime/), feature `rtsp2` | your program | your TLS. Client: Basic, Digest, Bearer. Server: any `broadcast-auth` scheme | no | no |
| <a id="rtp"></a>**RTP** and RTCP, Real-time Transport Protocol | parts: [`RtpPacket`](https://docs.rs/rtp-packet/latest/rtp_packet/struct.RtpPacket.html), payload formats, [`ReorderBuffer`](https://docs.rs/rtp-packet/latest/rtp_packet/reorder/struct.ReorderBuffer.html) | parts: the same | [`rtp-packet`](../rtp-packet/) | your program | no: encrypted RTP (SRTP) only inside WHIP and WHEP | `rtp` | `udp_push` with an `rtp://` URL |
| <a id="srt"></a>**SRT**, Secure Reliable Transport: caller and listener | engine (caller): [`CallerHandshake`](https://docs.rs/srt-runtime/latest/srt_runtime/caller/struct.CallerHandshake.html), [`CallerLink`](https://docs.rs/srt-runtime/latest/srt_runtime/link/struct.CallerLink.html) | engine (listener): [`ListenerHandshake`](https://docs.rs/srt-runtime/latest/srt_runtime/listener/struct.ListenerHandshake.html) | [`srt-runtime`](../srt-runtime/) | yes (`tokio`): [`SrtSocket`](https://docs.rs/srt-runtime/latest/srt_runtime/io/struct.SrtSocket.html), [`SrtListener`](https://docs.rs/srt-runtime/latest/srt_runtime/io/struct.SrtListener.html) | yes: passphrase, AES-128, -192 or -256 (feature `crypto`) | `srt`, as caller or listener; encrypted with a `passphrase` | `srt_push`, as caller; encrypted with a `passphrase` |
| <a id="srt-rendezvous"></a>**SRT rendezvous** (both ends dial each other) | engine: [`RendezvousHandshake`](https://docs.rs/srt-runtime/latest/srt_runtime/rendezvous/struct.RendezvousHandshake.html) | engine: the same | [`srt-runtime`](../srt-runtime/) | yes (`tokio`): `SrtSocket::rendezvous` | yes: as above | no | no |
| <a id="rist-simple"></a>**RIST Simple Profile**, Reliable Internet Stream Transport | part: retransmission, receiving end: [`Receiver`](https://docs.rs/rist-runtime/latest/rist_runtime/arq/struct.Receiver.html) | part: retransmission, sending end: [`Sender`](https://docs.rs/rist-runtime/latest/rist_runtime/arq/struct.Sender.html) | [`rist-runtime`](../rist-runtime/) | your program | no | no | no |
| <a id="rist-main"></a>**RIST Main Profile** (the tunnel around it) | engine: [`Tunnel`](https://docs.rs/rist-runtime/latest/rist_runtime/tunnel/endpoint/struct.Tunnel.html) as `Role::Client` | engine: `Tunnel` as `Role::Server` | [`rist-runtime`](../rist-runtime/) | your program | yes: pre-shared key, AES-128 or -256 (feature `psk`); no DTLS, no EAP-SRP | no | no |
| <a id="rtmp-publish"></a>**RTMP publish**, Real-Time Messaging Protocol | engine: `engine::Client` on the engine contract (docs/ENGINES.md); also there: [`ClientSession`](https://docs.rs/rtmp-runtime/latest/rtmp_runtime/client/struct.ClientSession.html) | engine: `engine::Server` on the engine contract; also there: [`ServerSession`](https://docs.rs/rtmp-runtime/latest/rtmp_runtime/server/struct.ServerSession.html) | [`rtmp-runtime`](../rtmp-runtime/) | yes (`tokio`): [`AsyncRtmpClient`](https://docs.rs/rtmp-runtime/latest/rtmp_runtime/io/struct.AsyncRtmpClient.html), [`AsyncRtmpServer`](https://docs.rs/rtmp-runtime/latest/rtmp_runtime/io/struct.AsyncRtmpServer.html) | your TLS. Login: the stream key | `rtmp` | `rtmp_push`; `rtmp://` or `rtmps://` |
| <a id="rtmp-play"></a>**RTMP play** | engine: `engine::Client` with `ClientMode::Play` on the engine contract; also there: [`ClientMode::Play`](https://docs.rs/rtmp-runtime/latest/rtmp_runtime/client/enum.ClientMode.html) | no | [`rtmp-runtime`](../rtmp-runtime/) | your program | your TLS | no | no |
| <a id="whip"></a>**WHIP**, WebRTC-HTTP Ingestion Protocol (a browser or encoder publishes) | engine: [`WhipClient`](https://docs.rs/webrtc-runtime/latest/webrtc_runtime/session/client/type.WhipClient.html) | engine: [`WhipSession`](https://docs.rs/webrtc-runtime/latest/webrtc_runtime/session/server/type.WhipSession.html) | [`webrtc-runtime`](../webrtc-runtime/) | your program, for HTTP and for UDP | yes: media always (DTLS-SRTP, feature `media`: [`MediaTransport`](https://docs.rs/webrtc-runtime/latest/webrtc_runtime/media/struct.MediaTransport.html)). Client: Basic, Digest, Bearer | `whip` (feature `whip`); no login check | no |
| <a id="whep"></a>**WHEP**, WebRTC-HTTP Egress Protocol (a browser plays) | engine: [`WhepPlayer`](https://docs.rs/webrtc-runtime/latest/webrtc_runtime/session/client/type.WhepPlayer.html) | engine: [`WhepSession`](https://docs.rs/webrtc-runtime/latest/webrtc_runtime/session/server/type.WhepSession.html) | [`webrtc-runtime`](../webrtc-runtime/) | your program, for HTTP and for UDP | yes: as for WHIP | no | `whep` (feature `whep`) |

### Delivery over HTTP

| Protocol | Client side | Server side | Crate | Sockets | Encryption and login | `multimux` in | `multimux` out |
|---|---|---|---|---|---|---|---|
| <a id="hls"></a>**HLS**, HTTP Live Streaming | engine: [`HlsClient`](https://docs.rs/hls-runtime/latest/hls_runtime/client/struct.HlsClient.html) | engine: [`HlsOrigin`](https://docs.rs/hls-runtime/latest/hls_runtime/server/struct.HlsOrigin.html) (feature `server`) | [`hls-runtime`](../hls-runtime/); playlists: [`broadcast-hls`](../broadcast-hls/) | your program | your TLS and HTTP login. The client decrypts AES-128 segments | `hls_pull` | `ts_hls`, `catchup` |
| <a id="ll-hls"></a>**LL-HLS**, Low-Latency HLS | engine: the same | engine: the same | [`hls-runtime`](../hls-runtime/) | your program | your TLS and HTTP login, as for HLS | `hls_pull` | `llhls` |
| <a id="dash"></a>**DASH**, Dynamic Adaptive Streaming over HTTP | engine: [`DashClient`](https://docs.rs/dash-runtime/latest/dash_runtime/client/struct.DashClient.html) | part: [`DashState`](https://docs.rs/dash-runtime/latest/dash_runtime/server/struct.DashState.html) writes the live manifest (feature `server`) | [`dash-runtime`](../dash-runtime/); manifests: [`broadcast-dash`](../broadcast-dash/) | your program | your TLS and HTTP login. Protected content is not decrypted | `dash_pull` | `dash` |
| <a id="ll-dash"></a>**LL-DASH**, low-latency DASH | part: plays it in whole segments, without the low latency | part: as for DASH | [`dash-runtime`](../dash-runtime/) | your program | your TLS and HTTP login, as for DASH | part: `dash_pull`, without the low latency | `ll_dash` |
| <a id="smooth"></a>**Smooth Streaming** (Microsoft) | engine: [`SmoothClient`](https://docs.rs/smooth-runtime/latest/smooth_runtime/client/struct.SmoothClient.html) | engine: [`SmoothOrigin`](https://docs.rs/smooth-runtime/latest/smooth_runtime/server/struct.SmoothOrigin.html) (feature `server`) | [`smooth-runtime`](../smooth-runtime/); manifests: [`broadcast-smooth`](../broadcast-smooth/) | your program | your TLS and HTTP login. Protected content is not decrypted | `smooth_pull` | `smooth` |
| <a id="dashif-1"></a>**DASH-IF Live Media Ingest, Interface 1** (an encoder uploads media segments) | engine (sender): [`CmafSender`](https://docs.rs/dash-runtime/latest/dash_runtime/ingest/cmaf_sender/struct.CmafSender.html) | engine (receiver): [`DashifIngestSession`](https://docs.rs/dash-runtime/latest/dash_runtime/ingest/session/struct.DashifIngestSession.html) (feature `server`) | [`dash-runtime`](../dash-runtime/) | your program | your TLS and HTTP login | `dashif_ingest`; Basic, Digest or Bearer; no TLS | `dashif_cmaf_push` |
| <a id="dashif-2"></a>**DASH-IF Live Media Ingest, Interface 2** (a packager uploads a finished presentation) | engine (sender): [`Sender`](https://docs.rs/dash-runtime/latest/dash_runtime/ingest/interface2/sender/struct.Sender.html) | engine (receiver): [`Receiver`](https://docs.rs/dash-runtime/latest/dash_runtime/ingest/interface2/receiver/struct.Receiver.html) | [`dash-runtime`](../dash-runtime/) | your program | your TLS and HTTP login | `dashif_interface2`; stores and serves, feeds no output; no TLS | `dashif_push` |
| <a id="ts-http"></a>**MPEG-TS over HTTP** (one endless response) | engine: [`Session`](https://docs.rs/broadcast-client/latest/broadcast_client/session/struct.Session.html) | no | [`broadcast-client`](../broadcast-client/) | your program | your TLS. Basic, Digest, Bearer | `ts_http` | no |

### Broadcast networks and head-ends

| Protocol | Client side | Server side | Crate | Sockets | Encryption and login | `multimux` in | `multimux` out |
|---|---|---|---|---|---|---|---|
| <a id="ts-udp"></a>**MPEG-TS over UDP**, unicast or multicast | engine: [`Session`](https://docs.rs/broadcast-client/latest/broadcast_client/session/struct.Session.html); tables only: [`UdpSectionStream`](https://docs.rs/dvb-stream/latest/dvb_stream/section_stream/struct.UdpSectionStream.html) | part: [`PcrPacer`](https://docs.rs/buffering-runtime/latest/buffering_runtime/pacer/struct.PcrPacer.html) times the packets you send | [`broadcast-client`](../broadcast-client/), [`dvb-stream`](../dvb-stream/), [`buffering-runtime`](../buffering-runtime/) | `dvb-stream`: yes (`tokio`); others: your program | no | `ts_udp` | `udp_push` |
| <a id="st-2022-7"></a>**SMPTE ST 2022-7** (one stream over two networks) | engine (merges the copies): [`SeamlessMerger`](https://docs.rs/st2022/latest/st2022/seamless/struct.SeamlessMerger.html) | no: send the same packets twice | [`st2022`](../st2022/); also in [`media-plane`](../media-plane/) | your program | no | no | no |
| <a id="common-interface"></a>**Common Interface**, EN 50221 (a decryption module in a receiver) | engine (the receiver side): [`Driver`](https://docs.rs/dvb-ci-runtime/latest/dvb_ci_runtime/driver/struct.Driver.html) | no: the module side is a test double | [`dvb-ci-runtime`](../dvb-ci-runtime/); messages: [`dvb-ci`](../dvb-ci/) | Linux devices: `LinuxCaDevice` (feature `linux`); else your program | no: the module does the decryption | no | no |

### Messages only

| Protocol | Client side | Server side | Crate | Sockets | Encryption and login | `multimux` in | `multimux` out |
|---|---|---|---|---|---|---|---|
| <a id="st-2022-6"></a>**SMPTE ST 2022-6** (uncompressed SDI video over RTP) | syntax: [`PayloadHeader`](https://docs.rs/st2022/latest/st2022/struct.PayloadHeader.html) | syntax | [`st2022`](../st2022/) | your program | no | no | no |
| <a id="simulcrypt"></a>**DVB SimulCrypt** (scrambling control in a head-end) | syntax: [`SimulcryptMessage`](https://docs.rs/dvb-simulcrypt/latest/dvb_simulcrypt/struct.SimulcryptMessage.html) | syntax | [`dvb-simulcrypt`](../dvb-simulcrypt/) | your program | no: keys stay opaque bytes | no | no |
| <a id="scte-104"></a>**SCTE 104** (ad-break commands from automation) | syntax: [`MultipleOperationMessage`](https://docs.rs/scte104/latest/scte104/multi/struct.MultipleOperationMessage.html) | syntax | [`scte104`](../scte104/) | your program | no | no | no |
| <a id="flute"></a>**FLUTE**, ALC, LCT and NORM (files over multicast) | syntax: [`AlcPacket`](https://docs.rs/rmt-flute/latest/rmt_flute/alc/struct.AlcPacket.html) | syntax | [`rmt-flute`](../rmt-flute/) | your program | no | no | no |
| <a id="dvb-mabr"></a>**DVB-MABR**, multicast adaptive bit rate | syntax (its XML configuration): [`MulticastServerConfiguration`](https://docs.rs/dvb-mabr/latest/dvb_mabr/config/struct.MulticastServerConfiguration.html) | syntax | [`dvb-mabr`](../dvb-mabr/) | your program | no | no | no |

## One client for many sources

[`broadcast-client`](../broadcast-client/) puts most of the client engines above
behind one type,
[`Session`](https://docs.rs/broadcast-client/latest/broadcast_client/session/struct.Session.html).
You give it a URL; it picks the protocol, and your program carries out the
actions it asks for (open a connection, send these bytes, wake me at this time).
You read the same events whatever the source: tracks, samples, buffering,
errors. Login, redirects, cookies, reconnecting and buffering are decided in one
place.

| URL | Source |
|---|---|
| `http(s)://`, path ends in `.m3u8` or `.m3u` | HLS and LL-HLS |
| `http(s)://`, path ends in `.mpd` | DASH |
| `http(s)://`, last path segment `Manifest` | Smooth Streaming |
| any other `http(s)://` | MPEG-TS over HTTP |
| `rtsp://`, `rtsps://` | RTSP 1.0; RTSP 2.0 with the feature `rtsp2` |
| `rtmp://`, `rtmps://` | RTMP play |
| `srt://` | SRT as the caller, with or without a passphrase |
| `udp://` | MPEG-TS over UDP |
| `rtp://` | MPEG-TS over RTP, or H.264 and AAC when you supply the session description (SDP) |

It has no sources for WHEP and RIST. `multimux` uses the same crate for the
sources it pulls.

## What each was tested against

Programs that share no code with this workspace, driven by tests in this
repository. A test whose program is missing says so and is skipped; for the suites in
[`tools/run-oracles.sh`](../tools/run-oracles.sh), which CI runs with the
programs installed, a skip counts as a failure.

| Protocol | Tested against |
|---|---|
| RTSP 1.0 | Client: plays from mediamtx, publishes to mediamtx with Basic and Digest. Server: ffmpeg over TCP and UDP, with and without Digest, and mediamtx |
| RTSP 2.0 | GStreamer, both sides |
| RTP | ffmpeg as the sender into `multimux`; ffprobe reads what `udp_push` sends |
| SRT caller and listener | libsrt (`srt-live-transmit`), both directions, encrypted and clear, with key changes and packet loss |
| SRT rendezvous | libsrt, both directions, clear |
| RIST Simple Profile | recorded librist traffic with real packet loss, read back; not a live session |
| RIST Main Profile | librist (`ristsender`, `ristreceiver`), both directions, clear and with AES-128 |
| RTMP publish | Server: ffmpeg. Client: mediamtx, read back by ffprobe |
| RTMP play | mediamtx |
| WHIP | Client: mediamtx. Server (`multimux`): ffmpeg, and a browser |
| WHEP | Client: mediamtx. Server (`multimux`): mediamtx, and a browser |
| HLS and LL-HLS | Server: Apple `mediastreamvalidator` (macOS only), ffprobe on the `ts_hls` output. Client: our own server and recorded playlists and segments, no outside server |
| DASH | Client: DASH-IF livesim2. Server: no outside player for `dash` |
| LL-DASH | Server: dash.js in a browser |
| Smooth Streaming | Client: files written by ffmpeg. Server: ffprobe on the fragments |
| DASH-IF Ingest, Interface 1 | Sender: the livesim2 receiver. Receiver: our own sender only |
| DASH-IF Ingest, Interface 2 | Receiver: ffmpeg pushes HLS and DASH, ffprobe reads it back. Sender: our own receiver only |
| MPEG-TS over HTTP | our own test server only |
| MPEG-TS over UDP | Receiving: recorded broadcasts sent by our own tests. Sending: ffprobe |
| ST 2022-6 | one recorded frame from an independent sender |
| ST 2022-7 | an RTP stream made by ffmpeg, split into two paths with losses |
| Common Interface | two real modules on Linux, by hand ([record](../dvb-ci-runtime/README.md#hardware-verification)); automatic tests use a test double |
| SimulCrypt, SCTE 104, FLUTE, DVB-MABR | no outside program: messages built by hand from the standards |

## Limits that surprise people

- **RTSP 1.0**: the clients in `broadcast-client` and `multimux` take media over
  the RTSP TCP connection, not over separate UDP ports. `multimux` publishes to
  an RTSP server; it does not let players connect to it over RTSP.
- **RTSP 2.0**: hardly any device speaks it. No engine falls back to 1.0 by
  itself; `v2::Probe` finds out which version a server speaks. No encrypted RTP.
- **RTP**: the engine of a session is missing on purpose. You decide when to
  send reports and how long to wait for a late packet.
- **SRT**: `multimux` cannot serve SRT players: its output dials out. A
  passphrase in the URL is refused; it has a key of its own.
- **RIST**: the Simple Profile engine decides what to ask for again; building the
  RTP packets and the regular reports is yours. `multimux` has no RIST.
- **RTMP**: no server for players. The older handshake with a digest is not implemented.
- **WHIP and WHEP**: in `multimux`, H.264 video only and no audio. The
  `multimux` command has both; in the library the features `whip` and `whep` are
  off by default. The WHIP input has no login check, so it refuses a public
  address unless you allow it. No TURN relay.
- **HLS**: the client engine follows one media playlist; `broadcast-client` adds
  the choice between variants. SAMPLE-AES and DRM are not decrypted. A
  `multimux` route is either TS segments (`ts_hls`) or fragmented MP4 (all the
  others), not both.
- **DASH**: encrypted, subtitle and MPEG-TS tracks are skipped and reported. An
  LL-DASH stream plays in whole segments.
- **Smooth Streaming**: H.264 and AAC only in the `multimux` output. The client
  refuses protected streams and does not play text streams.
- **DASH-IF Ingest**: the `multimux` listeners speak plain HTTP; put a proxy with
  TLS in front.
- **MPEG-TS over HTTP**: input only. To deliver TS over HTTP use `ts_hls`.
- **Common Interface**: no CI Plus session (its messages are typed in `dvb-ci`).
- **SimulCrypt, SCTE 104, FLUTE, DVB-MABR**: messages only. FLUTE has no error
  correction and does not read the file table (its XML).
- **ATSC 3.0 ROUTE**: [`atsc3-route`](../atsc3-route/) is archived and holds
  packet syntax only.
