# rust-broadcast

Rust libraries and programs for television and streaming media. They read,
check, convert, send and receive the formats and protocols that broadcasters,
IP cameras and web players use: DVB and MPEG transport streams, MP4, HLS, DASH,
RTSP, SRT, RTMP, WebRTC and more. They do not decode or encode pictures and
sound.

**[Protocols: which clients and servers there are](docs/PROTOCOLS.md)** ·
**[What to use for which task](docs/WHAT-TO-USE.md)** ·
**[Getting started as a library](docs/GETTING-STARTED.md)**

MP4 boxes and DVB tables are not handed to you as bytes: they are Rust types
with named fields that you can read, change and write back. The pages list
[every MP4 box](isobmff/docs/BOXES.md),
[every DVB table](dvb-si/docs/TABLES.md) and
[every DVB descriptor](dvb-si/docs/DESCRIPTORS.md) with its fields.

## Try it

**In the browser, nothing to install.** Drop a `.ts` or `.mp4` file on the
[analyzer](https://fishloa.github.io/rust-broadcast/). The file stays on your
machine.

**List the services in a transport stream:**

```console
$ cargo install dvb-tools
$ curl -LO https://raw.githubusercontent.com/fishloa/rust-broadcast/main/fixtures/ts/tnt-5w-12732v-isi6-10s.ts
$ dvb-tools services tnt-5w-12732v-isi6-10s.ts
LCN    1  onid=0x20FA tsid=0x0006 service=0x0601  H.264/AVC HD digital television service  "TF1"  running=running
LCN    8  onid=0x20FA tsid=0x0006 service=0x0609  H.264/AVC HD digital television service  "LCP"  running=running
...
```

**Serve a file as a live stream** over HLS and DASH. Put this in `demo.json`:

```json
{ "routes": [{ "name": "demo", "outputs": ["llhls", "dash"],
               "input": { "type": "file", "path": "h264-aac-40s.ts" } }] }
```

```console
$ cargo install multimux-cli
$ curl -LO https://raw.githubusercontent.com/fishloa/rust-broadcast/main/fixtures/ts/h264-aac-40s.ts
$ multimux --config demo.json
```

Then play it with `ffplay http://localhost:8080/demo/master.m3u8` or any other
HLS player. The DASH address is `http://localhost:8080/demo/manifest.mpd`. For a
camera, no file is needed: `multimux --rtsp rtsp://camera.local/stream --name cam1`.

## Documentation

- [Architecture](docs/ARCHITECTURE.md): how the crates fit together.
- [All crates](docs/CRATES.md), with versions and dependencies.
- [Standards](docs/STANDARDS.md): which are implemented, how completely.
- [multimux](multimux/README.md), the live server.
- [Index of everything under `docs/`](docs/README.md).

Every crate has its own README, changelog and page on [docs.rs](https://docs.rs).

## Contributing and security

Work is tracked in [issues](https://github.com/fishloa/rust-broadcast/issues).
[CLAUDE.md](CLAUDE.md) has the commands and rules,
[docs/CRATE-ACCEPTANCE.md](docs/CRATE-ACCEPTANCE.md) what a new crate must meet.
Report a vulnerability as [SECURITY.md](SECURITY.md) describes, not in an issue.

## Toolchain and licence

Rust 1.95.0 or later, edition 2024; many crates also build without the standard library.

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option; contributions
are accepted under the same terms.
