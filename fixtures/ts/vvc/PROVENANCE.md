# Fixture provenance: `fixtures/ts/vvc/`

VVC (H.266) Main 10 in MPEG-2 TS (stream_type 0x33), remuxed by two independent writers from
`fixtures/mp4/nal-video/gpac-vvc-main10.mp4` (ffmpeg `testsrc2` encoded with vvencapp; own work, released under the repository's licence; see that directory's PROVENANCE.md).
Neither writer emits a `VVC_video_descriptor` (ITU-T H.222.0 §2.6.129); the PMT ES-info loop is empty in both. #5061.

Tools: ffmpeg 8.1.2, GPAC `gpac` 26.07-revrelease (Homebrew, macOS).

```bash
ffmpeg -y -i fixtures/mp4/nal-video/gpac-vvc-main10.mp4 -c copy -f mpegts ffmpeg-vvc-main10.ts
gpac -i fixtures/mp4/nal-video/gpac-vvc-main10.mp4 -o gpac-vvc-main10.ts
```

| file | bytes | sha256 |
|---|---|---|
| `ffmpeg-vvc-main10.ts` | 5452 | `c55c520b183ea5881867453036e7bc126d864f471db73d7f7a79799df9251a6f` |
| `gpac-vvc-main10.ts` | 4888 | `5cfc0c91724d3f4d2c0da2d3e5958cedc61bec34996d240547749f55c85cf2de` |
