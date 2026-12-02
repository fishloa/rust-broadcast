# CENC interop fixtures

One-second synthetic clips (160x96, 25 fps; 48 kHz sine) made with FFmpeg 8.1.2 from `lavfi` sources, so no foreign
media is carried. `src-<codec>.mp4` is the clear fragmented clip (Bento4 `mp4fragment --fragment-duration 500` over the
FFmpeg output; `avc` carries two slices per picture). The other files are the same clip protected by one tool:

- `b4-<scheme>-<codec>.mp4`: Bento4 `mp4encrypt` 1.6.0.0 (`MPEG-CENC`, `MPEG-CENS`, `MPEG-CBC1`, `MPEG-CBCS`):
  `mp4encrypt --method MPEG-<SCHEME> --key 1:00112233445566778899aabbccddeeff:0123456789abcdef --property 1:KID:ffeeddccbbaa99887766554433221100 src.mp4 out.mp4`
- `gp-<scheme>-<codec>.mp4`: GPAC `gpac` 26.07 `cecrypt` from the progressive FFmpeg output with a DRM file
  (`gpac -i src.mp4 cecrypt:cfile=<scheme>.xml -o out.mp4:frag:cdur=0.5`); the DRM files use `CENC AES-CTR` (cenc, 8-byte
  IV), `CENC AES-CBC` (cbc1, 16-byte IV), `CENC AES-CTR Pattern` (cens, 8-byte IV, 1:9) and `CENC AES-CBC Pattern`
  (cbcs, 16-byte IV, 1:9), first IV `0123456789abcdef` repeated to the IV size.
- `ff-cenc-<codec>.mp4`: FFmpeg 8.1.2 `-c copy -movflags +frag_keyframe+empty_moov -encryption_scheme cenc-aes-ctr
  -encryption_key 00112233445566778899aabbccddeeff -encryption_kid ffeeddccbbaa99887766554433221100`
  (no AC-3 file: FFmpeg refuses to write that fragment layout).

Key and KID are test-only constants. Evidence verdicts: `private/specs-verified/de-facto/isobmff/cenc.md`.
