# Fixture provenance: `fixtures/ts/ac4/`

- `ac4-channel.ac4`: Chromium media test data, BSD 3-Clause (see `notice`).
- `gpac-ac4.mp4`: `ac4-channel.ac4` muxed into ISOBMFF by GPAC, which builds the `dac4` (`ac4_dsi_v1`, ETSI TS 103 190-2 Annex E) from the stream's `ac4_toc`. Independent evidence for #5061's DSI-from-TOC builder (ffmpeg 8.1.2 cannot write AC-4 to MP4). Its `dac4` body: `209a01600000001fffffffe0010ef9000009000011ca02000011c080` (28 bytes).
- `gpac-ac4.ts`: the same track remuxed to MPEG-2 TS by GPAC: stream_type 0x06 with only a registration descriptor (format_identifier `AC-4`), no `AC-4_descriptor` and no `ac4_dsi`, the case #5061 types.
- `dac4-oracle.md`: a 29-byte `dac4` from a different (Dolby) stream, see that file.

Derivatives of BSD-3 Chromium data, same licence. Tools: GPAC `MP4Box`/`gpac` 26.07-revrelease (Homebrew, macOS).

```bash
MP4Box -add ac4-channel.ac4 -new gpac-ac4.mp4
gpac -i gpac-ac4.mp4 -o gpac-ac4.ts
```

| file | bytes | sha256 |
|---|---|---|
| `gpac-ac4.mp4` | 139279 | `ba6c144b10b5797f26d524a00856105a24e7243db3eaf17b299eb3ee5294c597` |
| `gpac-ac4.ts` | 159048 | `c1078d761e2953af1a08b254c4c60bd244a7eeff2304dd7310be8f9b0e162e38` |
