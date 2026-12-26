# smooth-runtime

Sans-IO Microsoft Smooth Streaming (MS-SSTR) engine, both ends: a pull client and a live origin behind the optional `server` feature.

`SmoothClient` pulls; `server::SmoothOrigin` (feature `server`, off by default) serves. Both are sans-IO: the host performs the GETs the client asks for, and maps the origin's answers onto HTTP.

The [crate-root guide](https://docs.rs/smooth-runtime) has the quickstart, the `How do I...` task index with an example for each task, the module map and the feature flags.

## The live origin (`server`, feature `server`)

`SmoothOrigin` is the server-side counterpart of `SmoothClient`: given a `media_plane::Trunk`, the program's published segments and track set, and its init segment, it

- renders the MS-SSTR client Manifest through `broadcast_smooth::SmoothManifest::live(..)`/`to_xml` (no hand-written XML),
- resolves a fragment request (`QualityLevels(BITRATE)/Fragments(KIND=START)`) to that stream's re-muxed fragment bytes, with the `tfxd` the manifest advertises,
- reports each track's `FourCC`, `CodecPrivateData` and parameters through `transmux::resolve_codec`, the resolver the packager uses, so the manifest never disagrees with the fragments.

A second stream of a kind is named `TYPE_N` (`audio`, `audio_2`), subtitle tracks are a `text` `StreamIndex` with `Subtype="SUBT"`, and a track whose codec cannot be described (an AAC track with no `AudioSpecificConfig`) makes the Manifest a refusal rather than an empty `CodecPrivateData`.

`resolve` answers `Ready`, `Await` (nothing to describe yet — wait on `Trunk::listen`), `BadRequest` (a track cannot be described) or `NotFound`; it never blocks, sleeps or reads a clock.

## The pull client

Sans-IO Microsoft Smooth Streaming (MS-SSTR) pull client: `SmoothClient` plays a static or live client manifest to ordered, demuxed samples. The manifest syntax is `broadcast-smooth`'s and the codec glue (init segment synthesis, fMP4 demux) is `transmux`'s; this crate decides what to fetch next and what the bytes mean.

Use it to build a Smooth player or ingest without taking a dependency on an HTTP stack or an async runtime: the host performs the GETs the engine asks for, tells it the time, and reads back tracks, samples and typed outcomes. `broadcast-client` and `multimux` are both thin adapters over it.

## What it does / what it does not

**Does.**
- Fetches and refreshes the manifest, asking the caller to retry a failed fetch ([`Output::Retry`]; the caller owns the wait) and reporting a 404/410 on it.
- Refuses a manifest with a `Protection` element and a fragment carrying PIFF/CENC sample-encryption boxes, as typed fatal errors.
- Matches each stream across a refresh by its full identity (`Type`, `Name`, `Url`), abandons one that stays missing, and reports a window that moved past the last fragment as a discontinuity. A list that ends in the past and names known chunk times is an older copy and is waited out; one that names none and keeps growing is a restarted timeline, joined at its live edge with a discontinuity.
- Selects every video and audio stream up to the caller's `max_streams` and `max_chunks` (the first playable video and audio first), fetches at most `max_inflight_fragments` at once, with the video `QualityLevel` chosen by a caller-supplied `QualitySelector`.
- Enumerates the `c` timeline, resolves fragment URLs and joins a live presentation a configurable number of fragments behind the edge, never before the DVR window.
- Discovers each stream's wire track id from its first fragment, synthesizes the init segment from `CodecPrivateData`, announces one track per stream (ids `1..`), and rebases every fragment's samples onto its `tfxd` start.
- Asks for a failed fragment to be retried (the caller owns the wait and any `Retry-After`); skips it with a discontinuity on a live presentation, ends a static one. A live fragment the manifest no longer lists is not asked for: playback joins the live edge again, the streams that were failing together.

**Does not.**
- Perform I/O, read a clock or sleep: every instant is a `broadcast_core::stage::Instant` argument (nanoseconds) and `next_deadline` says when to call back.
- Decrypt, or play `text` streams. The origin renders text streams; the client does not play them.

## Example

```bash
cargo run -p smooth-runtime --example play_static
cargo run -p smooth-runtime --example play_live -- --look-ahead 0
```

## Damage reports

Every drop reaches the caller as `client::Output::Damage`, beside the
`Output::Dropped`/`Output::Discontinuity` it already produced, and
`SmoothClientConfig::damage_policy` decides whether a report also ends the
session (`SmoothError::Damage`).

Reported: a manifest that failed to fetch or parse (and will be retried), a
fragment skipped after its retries, an unresolvable fragment URL, a stream that
vanished from the refreshed manifest, a stream skipped because it is neither
video nor audio or has no quality level, the streams left out over a limit, a stream timeline that could not be
enumerated on a refresh, and a track that could not be set up. A fragment whose
demux damage was already reported is not reported twice.

What stays fatal: `<Protection>` (content this crate does not decrypt) and a
manifest with no usable video or audio stream.

## Verification

Behaviour goldens of both former clients (`fixtures/golden/smooth/pull-*.txt`), engine tests over the committed `fixtures/smooth` fixtures, a no-clock source guard and a fuzz target (`smooth_client`).

License: MIT OR Apache-2.0
