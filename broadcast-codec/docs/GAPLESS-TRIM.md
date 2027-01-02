# broadcast-codec: gapless trim

[broadcast-codec README][crate-readme] · [docs.rs](https://docs.rs/broadcast-codec) · Other pages: [contract][contract] · [registry][registry] · [vocabulary][vocabulary]

## Gapless trim

A lossy audio encoder adds samples that are not part of the programme: a
priming lead-in before the first real sample and padding after the last. The
container says how many to discard, and the seam carries that in two places:

- `CodecParameters::initial_padding` and
  `CodecParameters::trailing_padding` are the stream's trim, in samples per
  channel. `initial_padding` is 0 when there is none or the container does not
  say; `trailing_padding` is `None` when the container does not say, which is
  distinct from `Some(0)`. Both builders refuse video parameters with
  `PaddingError::Video`.
- `Packet::trim_start` and `Packet::trim_end` are per-packet trim for
  containers that signal it packet by packet. A decoder copies them onto the
  `AudioFrame` it produces; `TrimStage` applies and clears them.

**Who trims.** A decoder returns every sample it decodes, untrimmed, unless its
`CodecDescriptor` states
`DecoderTrim::Implementation`, in which
case it has already applied the container's trim itself.
`Registry::trimmed_decoder` is the caller's way to get the right answer either
way: it returns the selected decoder unchanged when it trims, and otherwise
wraps it so `receive` goes through a `TrimStage`.

**The decoder's own delay.** A lossy decoder emits samples of its own before the
first real one, and that number is the implementation's, not the container's.
`CodecDescriptor::trim` states it as a
`DecoderDelay`: `Declared(n)` (zero means the
implementation compensates), `PerStream` (the decoder instance reports it
through `Decoder::output_delay`), or `Unknown`. `TrimStage` discards the
container's priming plus the declared delay at the front and shortens the tail
by the same amount, so the programme's duration does not change; when the delay
is unknown it applies the container's values alone, and
`render_inventory` says so.

**Pre-roll.** `CodecParameters::pre_roll` is how many samples a decoder must
consume after a seek or a splice before its output is correct. It is not a trim:
`TrimStage` never discards it as padding. `Registry::trimmed_decoder`
discards the decoder's settling output for it after a reset, a reconfiguration
or a `Decoder::discontinuity`, so a splice does not emit it.

`TrimStage` removes the initial padding (plus the declared delay) from the
front, applies and clears each frame's own trim, drops frames that become
empty, and holds back at most the trailing padding plus one frame until
`TrimStage::finish` discards it. It
works for interleaved and planar layouts and every `AudioSamples` variant. A
frame's `pts` is in the stream's time base; removing `n` samples at
`sample_rate` advances it by `n * time_base / sample_rate` ticks, truncated
toward zero (`broadcast_core::timescale::rescale_i64`).

[contract]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-codec/docs/CONTRACT.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-codec/README.md
[registry]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-codec/docs/REGISTRY.md
[vocabulary]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-codec/docs/VOCABULARY.md
