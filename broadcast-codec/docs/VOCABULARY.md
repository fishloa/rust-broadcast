# broadcast-codec: the frame vocabulary

[broadcast-codec README][crate-readme] · [docs.rs](https://docs.rs/broadcast-codec) · Other pages: [contract][contract] · [gapless trim][gapless_trim] · [registry][registry]

**This crate holds no codec.** It defines the vocabulary a decoder or encoder
adapter exchanges with the rest of the workspace:

- `CodecId` names the codec of a stream: H.264, HEVC, VVC, AV1, VP8/VP9,
  MPEG-2 video, AAC, AC-3/E-AC-3/AC-4, DTS, Opus, FLAC, MPEG audio, MPEG-H 3D
  audio, PCM or an `Other(u32)` format; it also states whether that codec needs a
  configuration record. `CodecParameters`
  says what a decoder needs before its first packet; `CodecProfile` names the
  variant of the codec a stream is in, with a typed key (`h264/high10`,
  `aac/lc`) every side shares.
- `Packet` is one coded access unit; `Frame` is one decoded audio or video
  frame. Video frames carry planar, semi-planar or packed storage at 8, 10 or
  12 bits, plus colour description, static HDR metadata and opaque ITU-T T.35
  payloads.
- `Decoder` and `Encoder` are object-safe, sans-IO traits. A real codec
  library (`symphonia`, `rav1d`, `rav1e`, `openh264`, …) is wrapped in a type
  that implements one of them, without changing this crate or `transmux`.
- `CodecProvider` is one adapter offering one or more implementations, and
  `Registry` holds any number of providers and picks one per codec, so an
  application links every adapter it likes and no call site names one.
- A lossy audio encoder adds priming samples before the first real sample and
  padding after the last. `CodecParameters` carries the container's initial
  and trailing padding, `Packet` carries per-packet trim, and `TrimStage`
  applies it all once; `Registry::trimmed_decoder` wraps any decoder that does
  not apply the trim itself.
- A live source can change its parameters mid-stream. `Decoder::reconfigure`
  takes a new `CodecParameters` after the caller has drained, and a decoder
  that cannot adopt them says so with `CodecError::CannotReconfigure` so the
  caller can build a fresh one.
- A codec's configuration record is either out of band in
  `CodecParameters::extradata` or said to be in-band with
  `CodecParameters::with_in_band_configuration`;
  `CodecParameters::configuration_record` distinguishes the two from "none
  stated".

[contract]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-codec/docs/CONTRACT.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-codec/README.md
[gapless_trim]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-codec/docs/GAPLESS-TRIM.md
[registry]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-codec/docs/REGISTRY.md
