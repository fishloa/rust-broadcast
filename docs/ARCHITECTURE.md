# Architecture

How the crates fit together, for someone who wants to use several of them or
change one. The list of all crates is [CRATES.md](CRATES.md).

## The layers

An arrow means "is built on". Boxes name examples, not every crate.

```mermaid
flowchart TB
  app["Your program"]
  multimux["<b>multimux</b><br/>live server: sockets, HTTP, configuration"]
  client["<b>broadcast-client</b><br/>one player session for many protocols"]
  plane["<b>media-plane</b><br/>holds a live programme and hands it to many readers"]
  http["<b>HTTP streaming engines</b><br/>hls-runtime, dash-runtime, smooth-runtime"]
  session["<b>Session engines</b><br/>rtsp-runtime, srt-runtime, rtmp-runtime,<br/>rist-runtime, webrtc-runtime"]
  transmux["<b>transmux</b><br/>converts between containers, cuts segments"]
  formats["<b>Format crates</b><br/>mpeg-ts, dvb-si, isobmff, scte35-splice,<br/>rtp-packet, broadcast-hls, broadcast-dash, ..."]
  shared["<b>Shared helpers</b><br/>broadcast-common, broadcast-net, broadcast-auth"]
  core["<b>broadcast-core</b><br/>the contract: traits, errors, time, limits"]

  app --> multimux
  app --> client
  multimux --> client
  multimux --> plane
  multimux --> http
  multimux --> session
  client --> http
  client --> session
  http --> plane
  http --> transmux
  plane --> transmux
  transmux --> formats
  session --> formats
  formats --> shared
  session --> shared
  shared --> core
  formats --> core
```

You can enter at any level. A tool that prints DVB tables needs `dvb-si` and
nothing above it; a player needs `broadcast-client`; a server can be `multimux`
itself. The exact dependencies, generated from the manifests, are at the end of
[CRATES.md](CRATES.md#dependency-layers).

- **Format crates** turn bytes into typed values and back. They know nothing of
  networks. The largest are `isobmff` (MP4: [every box](../isobmff/docs/BOXES.md))
  and `dvb-si` (DVB: [every table](../dvb-si/docs/TABLES.md) and
  [every descriptor](../dvb-si/docs/DESCRIPTORS.md)).
- **`transmux`** moves coded audio and video from one container to another. It
  never decodes or encodes: a picture that goes in comes out unchanged.
- **Session engines and HTTP streaming engines** run a protocol.
  [PROTOCOLS.md](PROTOCOLS.md) says which sides exist. The arrow from the HTTP
  engines to `media-plane` is for their server sides only.
- **`media-plane`** is the middle of a live server. One source writes a
  programme into it; any number of outputs read from it, each at its own pace. A
  reader that falls behind is told what it missed; it does not slow the others.
- **`multimux`** and **`broadcast-client`** put the engines together, for a
  server and for a player.

Beside these stand tools (`dvb-tools`, `ts-fix`, `media-doctor`), crates for
captions, advertising, recording and playout, and test helpers that are never
published.

## Engines without input and output ("sans-IO")

The engines open no sockets, start no threads and read no clock. This style is
called *sans-IO*, "without I/O". You drive an engine from your own loop:

1. You received bytes: hand them in, together with the current time.
2. Ask the engine what to do: send these bytes, open this connection, call me
   again at this time.
3. Read what it found out: tracks, samples, events.

This is why the same engine runs under tokio, in a plain thread, on a small
device or in a test. In a test, ten minutes of a session pass in milliseconds,
because time is only an argument, and a lost packet is a call that is not made.
Several crates add a ready tokio adapter behind a feature named `tokio`.

Limits work the same way. How much an engine may hold, how deep a file may nest
and how long to wait are your decisions. A type for limits offers
`for_profile(Profile::Device)` and three more presets (`Embedded`, `Server`,
`Headend`), and a `with_...` method for each value.

## Parse and serialize

The format crates implement a pair of traits from
[`broadcast-core`](../broadcast-core/):

- `Parse`: from bytes to a typed value. The value usually borrows from your
  buffer and copies nothing.
- `Serialize`: from the value back to bytes.

The two are held together by tests: parse, then serialize, gives the same bytes;
serialize, then parse, gives the same value. So a crate that reads a structure
can also build it. Three consequences:

- Numbers that a standard gives a name are enums, with the name as text
  (`name()` and `Display`). A value the standard reserves is kept, not lost.
- `ParseWith` stands in for `Parse` where the input decides how much work
  parsing is. It takes your limits as an argument.
- Broken input is an error value, never a panic. The readers of whole streams go
  on after damage and report what they skipped as `Damage`.

A few crates have no wire format (loudness, buffering) and so no such pair.
Some parsers in `broadcast-bitstream` only read; its README says which.

## Versions and releases

- Five DVB crates, `dvb-si`, `dvb-t2mi`, `dvb-bbframe`, `dvb-conformance` and
  `dvb-tools`, always carry the same version. Every other crate has its own.
- Before `1.0`, a change of the second number (0.14 to 0.15) may break your
  code; after it, a change of the first may.
- Types of one crate appear in the interfaces of others. Take versions that were
  made for each other: if two versions of, say, `broadcast-core` end up in your
  `Cargo.lock`, their traits do not match. `cargo tree --duplicates` shows it.
- All crates need Rust 1.95.0 or later.
- Tags start the releases, and only CI publishes. Each crate has a
  `CHANGELOG.md`; notes per release are in [release-notes/](release-notes/).

## Further reading

[API-CONVENTIONS.md](API-CONVENTIONS.md) for the rules every public interface
follows, [extending.md](extending.md) for adding a parser,
[adr/](adr/) for recorded decisions.
