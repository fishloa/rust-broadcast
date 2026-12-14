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

Further variants of the AVC clip:

- `b4-cenc-iv8-avc.mp4`: as `b4-cenc-avc.mp4` plus `--global-option mpeg-cenc.iv-size-8:true` (8-byte IV).
- `b4-cenc-pssh-avc.mp4`: as `b4-cenc-avc.mp4` plus `--pssh edef8ba979d64acea3c827dcd51d21ed:payload.bin
  --pssh-v1 9a04f07998404286ab92e65be0885f95:payload.bin` (a 4-byte payload `aabbccdd`; one version 0, one version 1 `pssh`).
- `gp-cenc-mkey-avc.mp4`: GPAC 26.07 `MP4Box -crypt` with `multiKey="on"` and two keys
  (KID `...9a7e`/`...9a7f`, keys `...6b35`/`...6b36`: the conformance suite's `drm_cfg/cenc_mkey_base.xml`) over the progressive clip.
- `gp-cbcs-constiv-avc.mp4`, `gpprog-cbcs-constiv-avc.mp4`: `CENC AES-CBC Pattern`, 1:9, `constant_IV` `f0f1...feff`
  (fragmented through `gpac ... cecrypt ... :frag:cdur=0.5`, and progressive through `MP4Box -crypt`).
- `gp-cenc-roll-avc.mp4`, `gpprog-cenc-roll-avc.mp4`, `gp-cbcs-constiv-roll-avc.mp4`, `gpprog-cbcs-constiv-roll-avc.mp4`:
  as above with two keys (KID `...1100` and `...1101`, keys `...eeff` and `...1102`) and `keyRoll="roll=7"` (key rotation
  through `seig` groups, every seventh sample).

Multi-tile AV1 clip (each temporal unit carries four tiles per frame, some carry two frames):

- `src-av1-tiles.mp4`: FFmpeg 8.1.2 with SVT-AV1 4.2.0, `-f lavfi -i testsrc2=size=640x360:rate=25 -t 1 -c:v libsvtav1 -preset 8 -g 12
  -svtav1-params tile-columns=1:tile-rows=1 -pix_fmt yuv420p`, fragmented with Bento4 `mp4fragment --fragment-duration 500`.
- `gp-cenc-av1-tiles.mp4`, `gp-cbcs-av1-tiles.mp4`: GPAC 26.07 `cecrypt` over the progressive FFmpeg output, with the
  `cenc` and `cbcs` DRM files described above (same key, KID and first IV).

VP9 clip (`src-vp9-superframe.mp4`, `src-vp9-progressive.mp4`, `src-vp9.mp4`:

- `src-vp9-progressive.mp4`: FFmpeg 8.1.2,
  `ffmpeg -f lavfi -i testsrc2=size=640x360:rate=25 -t 1 -c:v libvpx-vp9
  -auto-alt-ref 1 -lag-in-frames 16 -tile-columns 1 -g 12 -b:v 500k -pix_fmt yuv420p`.
- `src-vp9-superframe.mp4`: Bento4 `mp4fragment --fragment-duration 500
  src-vp9-progressive.mp4 src-vp9-superframe.mp4`; `src-vp9.mp4` is a copy
  under the name the shared decrypt loop uses. The clip carries one frame per
  sample (0 superframe-indexed samples in 25 packets) because libvpx 1.14 in
  this FFmpeg build emits no hidden altrefs with these options; the parser
  still splits a superframe when one is present.
- `gp-cenc-vp9-superframe.mp4`: GPAC 26.07 `gpac -i src-vp9-progressive.mp4
  cecrypt:cfile=cenc.xml -o gp-cenc-vp9-superframe.mp4:frag:cdur=0.5` with
  `CENC AES-CTR`, 8-byte IV, KID `ffeeddccbbaa99887766554433221100`, key
  `00112233445566778899aabbccddeeff`, first IV `0123456789abcdef`.
- GPAC 26.07 refuses `cbcs` for VP9 ("Encryption mode cbcs is not supported
  with VP8/VP9, only cenc is"), so the `cbcs` clear-header map is checked by
  the unit test in `cenc_encrypt.rs` rather than by a GPAC file.
