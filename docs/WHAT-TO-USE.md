# What to use for which task

Find your task, start with the crate in the second column, and add the third
when you need it. Crate names link to their entry in [CRATES.md](CRATES.md).
If a ready-made program does the job, it is named under
[Programs](#programs).

For anything that talks to another machine (RTSP, SRT, RTMP, HLS, WebRTC and so
on), [PROTOCOLS.md](PROTOCOLS.md) says which side we implement and what is
missing.

## Broadcast streams (DVB, MPEG-2 transport stream)

| I want to | Start with | Then |
|---|---|---|
| Read services, the programme guide and networks from a transport stream | [`dvb-si`](CRATES.md#dvb-si) (`SiDemux`); fields of [every table](../dvb-si/docs/TABLES.md) and [every descriptor](../dvb-si/docs/DESCRIPTORS.md) | [`dvb-stream`](CRATES.md#dvb-stream) to read from UDP or a file with tokio |
| Split a transport stream into packets and table sections | [`mpeg-ts`](CRATES.md#mpeg-ts) | [`mpeg-pes`](CRATES.md#mpeg-pes) for the audio and video units and their time stamps |
| Decode a DVB-T2 modulator feed (T2-MI) down to the services in it | [`dvb-t2mi`](CRATES.md#dvb-t2mi) | [`dvb-bbframe`](CRATES.md#dvb-bbframe), then [`dvb-si`](CRATES.md#dvb-si) |
| Read DVB-S2 baseband frames | [`dvb-bbframe`](CRATES.md#dvb-bbframe) | |
| Read or write a Program Stream (`.mpg`, `.vob`) | [`mpeg-ps`](CRATES.md#mpeg-ps) | [`transmux`](CRATES.md#transmux) to convert it |
| Check a stream against the DVB measurement guidelines (ETSI TR 101 290) | [`dvb-conformance`](CRATES.md#dvb-conformance) | [`compliance-probe`](CRATES.md#compliance-probe) to watch a live stream with Prometheus |
| Repair a transport stream (counters, clock, tables) | [`ts-fix`](CRATES.md#ts-fix) | |
| Join several transport streams into one with a constant bit rate | [`ts-remux`](CRATES.md#ts-remux) | |
| Talk to a decryption module in a receiver (Common Interface) | [`dvb-ci-runtime`](CRATES.md#dvb-ci-runtime) | [`dvb-ci`](CRATES.md#dvb-ci) for the messages alone |
| Scramble or descramble with DVB-CSA, given the keys | [`dvb-csa`](CRATES.md#dvb-csa) | |
| Read or write head-end scrambling messages (SimulCrypt) | [`dvb-simulcrypt`](CRATES.md#dvb-simulcrypt) | |
| Read IP packets or files carried in a broadcast | [`ule`](CRATES.md#ule) for IP, [`rmt-flute`](CRATES.md#rmt-flute) for files | [`dvb-mabr`](CRATES.md#dvb-mabr) for the multicast streaming configuration |

## Media files and streaming formats

| I want to | Start with | Then |
|---|---|---|
| Find out what container a file is | [`container-probe`](CRATES.md#container-probe) | |
| Convert between TS, MP4, fragmented MP4, Program Stream, Matroska and FLV | [`transmux`](CRATES.md#transmux) | |
| Read or write MP4 boxes, or HEIF and AVIF images | [`isobmff`](CRATES.md#isobmff); fields of [every box](../isobmff/docs/BOXES.md) | [`isobmff-tokio`](CRATES.md#isobmff-tokio) for async files |
| Read or write Matroska and WebM | [`broadcast-matroska`](CRATES.md#broadcast-matroska) | |
| Package for HLS, DASH or Smooth Streaming | [`transmux`](CRATES.md#transmux) (segmenters) | |
| Read or write only the playlist or manifest | [`broadcast-hls`](CRATES.md#broadcast-hls), [`broadcast-dash`](CRATES.md#broadcast-dash), [`broadcast-smooth`](CRATES.md#broadcast-smooth) | |
| Encrypt or decrypt with Common Encryption (CENC, CBCS) | [`transmux`](CRATES.md#transmux) (feature `cenc`, on by default) | [`broadcast-cpix`](CRATES.md#broadcast-cpix) to exchange the keys |
| Read codec headers: resolution, frame rate, HDR, key frames | [`broadcast-bitstream`](CRATES.md#broadcast-bitstream) | [`broadcast-codec`](CRATES.md#broadcast-codec) to plug in a decoder of your own |
| Check a TS, HLS, DASH or fragmented MP4 asset | [`media-doctor`](CRATES.md#media-doctor) | |
| Read MXF, SDI ancillary data, timecode, non-PCM audio or Dolby Atmos metadata | [`st377-1`](CRATES.md#st377-1), [`st291`](CRATES.md#st291), [`st12-1`](CRATES.md#st12-1), [`st337`](CRATES.md#st337), [`rdd29`](CRATES.md#rdd29) | |
| Measure loudness (EBU R 128) | [`broadcast-loudness`](CRATES.md#broadcast-loudness) | |

## Live streaming

| I want to | Start with | Then |
|---|---|---|
| Run a server that takes live streams in and serves them to players | [`multimux`](CRATES.md#multimux) | [`media-plane`](CRATES.md#media-plane) if you are building your own |
| Play a stream from a URL in my own program | [`broadcast-client`](CRATES.md#broadcast-client) | [`buffering-runtime`](CRATES.md#buffering-runtime) for the buffer decisions alone |
| Be one end of one protocol | the crate in [PROTOCOLS.md](PROTOCOLS.md) | [`broadcast-auth`](CRATES.md#broadcast-auth) for Basic, Digest and Bearer |
| Record a live stream and play it back later | [`dvr-runtime`](CRATES.md#dvr-runtime) | |
| Build a channel from a schedule of files | [`playout-runtime`](CRATES.md#playout-runtime) | |

## Subtitles, captions and ad breaks

| I want to | Start with | Then |
|---|---|---|
| Convert captions, teletext or TTML to WebVTT or SRT | [`caption-convert`](CRATES.md#caption-convert) | |
| Read CEA-608 and CEA-708 captions | [`cc-data`](CRATES.md#cc-data) | |
| Read DVB picture subtitles | [`dvb-subtitle`](CRATES.md#dvb-subtitle) | [`broadcast-subtitle`](CRATES.md#broadcast-subtitle) to get show and clear events for a player |
| Read teletext and other data from the blanking interval | [`dvb-vbi`](CRATES.md#dvb-vbi) | |
| Read, check or write TTML and IMSC | [`ttml-subtitle`](CRATES.md#ttml-subtitle) | |
| Read or write SCTE 35 ad cues | [`scte35-splice`](CRATES.md#scte35-splice) | [`timed-metadata`](CRATES.md#timed-metadata) to carry them in HLS and DASH |
| Read or write SCTE 104 messages from automation | [`scte104`](CRATES.md#scte104) | |
| Insert ads per viewer on the server | [`ssai-runtime`](CRATES.md#ssai-runtime) | |

## Programs

| Program | Does | Install |
|---|---|---|
| `dvb-tools` | Prints the tables, services, programme guide and bit rates of a transport stream; unpacks T2-MI | `cargo install dvb-tools` |
| `multimux` | The live server | `cargo install multimux-cli` |
| `transmux` | Converts and packages files | `cargo install transmux --features cli` |
| `media-doctor` | Checks files and playlists | `cargo install media-doctor --features cli` |
| `ts-fix` | Repairs a transport stream | `cargo install ts-fix` |
| `ts-remux` | Joins transport streams | `cargo install ts-remux` |
| `ci-probe` | Exercises a Common Interface module (Linux) | `cargo install dvb-ci-runtime --features linux` |
| [Analyzer in the browser](https://fishloa.github.io/rust-broadcast/) | Inspects a TS or MP4 file on your own machine | nothing to install |
| [`dvb-si-py`](../bindings/python/) | `dvb-si` and `dvb-t2mi` from Python | `pip install dvb-si-py` |
