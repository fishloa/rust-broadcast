[transmux: transcoding (the codec feature)][codec] · [transmux README][crate-readme] · [docs.rs](https://docs.rs/transmux) · Other pages: [command-line packager][cli] · [standards, containers and codecs][coverage]

The crate still never encodes or decodes media. What the `codec` feature adds is
the *place* a codec plugs in, so adding one later is additive:

- `TranscodeStage` runs **one track** through a caller-supplied
  `broadcast_codec::Decoder` and `Encoder` — typically chosen from a
  `broadcast_codec::Registry` built from adapter crates outside this workspace.
  It holds no codec knowledge: it matches no codec id and parses no bitstream.
  Every other track passes through untouched and in order.
- A codec change is a property of the whole track. The stage holds its output
  until the encoder reports the parameters that name the new codec, then
  announces the track once — built from those parameters — before its first
  sample, so the muxer's init segment, PMT or file header describes the output
  rather than the input. It flushes decoder then encoder at end of stream and
  on a track removal, and its pre-announcement window is the caller's
  (`pending_limit`, a required argument).
- `codec_parameters_from_track` / `track_spec_from_codec_parameters` are the
  two conversions. Both are total: a track description the seam cannot carry
  (an MPEG audio layer, a DTS sample entry, Vorbis, a subtitle or data
  track) or a parameter set this crate cannot describe (PCM) is a typed error
  naming the missing fact, never a guess.

It is **not** a transcoder on its own: no decoder or encoder ships here, and no
crate in this workspace depends on one. A binary that transcodes links its own
adapter (see `docs/superpowers/specs/2026-11-26-bitstream-and-codec-seam-design.md`
§7.4 for the wall that keeps FFmpeg out of this graph).

Where a caller inserts a stage between the demuxer and a muxer:

| assembly | insertion point |
|---|---|
| the CLI | `cli::run_seekable_with(reader, container, total_len, opts, emit, transform, hold_limit)` |
| `test-harness`'s `Repackage` | `Repackage::run_transformed(fmp4, transform, hold_limit)` |
| any hand-written pipeline | `mux_stage::MuxChain`, which holds a stage's output until every announced track has been re-announced (so a muxer builds its header from the final set) |
| `media-plane`'s ingest | wrap the `IngestSession`: it is a `Stage`, so a wrapper needs no change to the driver, the trunk or the segmenter |

`serde` is opt-in and off by default; enable it explicitly:

```toml
transmux = { version = "0.35", features = ["serde"] }
```

[cli]: https://github.com/fishloa/rust-broadcast/blob/main/transmux/docs/CLI.md
[codec]: https://github.com/fishloa/rust-broadcast/blob/main/transmux/docs/CODEC.md
[coverage]: https://github.com/fishloa/rust-broadcast/blob/main/transmux/docs/COVERAGE.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/transmux/README.md
