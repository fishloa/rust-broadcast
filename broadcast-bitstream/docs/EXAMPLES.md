# broadcast-bitstream examples

[broadcast-bitstream README][crate-readme] · [docs.rs](https://docs.rs/broadcast-bitstream) · Other pages: [facts only][facts_only] · [modules][modules] · [standards][editions]

Run with `cargo run -p broadcast-bitstream --example <name>`:

- `split_annexb` and `annexb_to_avcc` take a real Annex B elementary stream,
  e.g. `fixtures/candidates/h264.annexb`.
- `decode_capture_sps` takes a transport-stream capture,
  e.g. `fixtures/ts/h264-aac.ts`, and prints the resolution, profile, level and
  RFC 6381 codec string of the SPS in force at its first IDR access unit.
- `print_capture_slices` takes the same capture and prints each coded picture's
  slice type and whether it is a frame or a field.
- `print_adts_headers` takes an ADTS elementary stream,
  e.g. `fixtures/audio/aac.adts`, and prints each frame's profile, sample rate,
  channel configuration and length, then the frame count.
- `print_mpeg_audio_headers` takes an MP3 or MPEG-audio elementary stream,
  e.g. `fixtures/audio/audio.mp3` (a leading ID3v2 tag is skipped), and prints
  each frame's version, layer, bitrate, sample rate and frame length, then the
  frame count.
- `split_audio_frames` splits an ADTS or AC-3 elementary stream into frames with
  the shared `FrameSync` walker.
- `decode_hevc_sps` takes a transport-stream capture carrying HEVC,
  e.g. `fixtures/ts/hevc/main10.ts`, and prints the first SPS's resolution,
  profile, tier, level, bit depth and RFC 6381 `hvc1` string.
- `aac_config` takes no input: it parses two `AudioSpecificConfig`s (AAC-LC and
  explicitly signalled HE-AAC), round-trips them, and prints their codec
  strings and the ADTS header each implies.

[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/README.md
[editions]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/STANDARDS.md
[facts_only]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/FACTS-ONLY.md
[modules]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/MODULES.md
