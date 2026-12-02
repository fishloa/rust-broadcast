# PROVENANCE

These are differential goldens for `broadcast-matroska`'s sans-IO reader and
writer (streaming-first Phase 5, slice 3). They were recorded on 2026-11-25 from
`origin/main` commit `08593e64c`, before either crate code was changed, by a
throwaway program in a `.worktrees/` checkout of that commit:

- `track` lines are `transmux::WebmDemux`'s output for the fixture: per track,
  the Matroska `CodecID`, sample count, first and last presentation time in the
  crate's IR ticks (milliseconds), and the FNV-1a 64-bit hash of the
  concatenated sample bytes in decode order.
- `mkv` is `transmux::MkvMuxStage::new(Duration::from_millis(5_000))` fed the
  demuxed `Media` through `drive_media`, with the `Info.Duration` patch
  applied: the output's byte length and FNV-1a 64-bit hash.

The recorded program is not committed (it depends on `transmux`, which this
crate must stay below). Regenerate only against the same `origin/main` commit;
never re-pin these values to make a test pass.

The fixture bytes themselves are unchanged (`fixtures/mkv/*`, six files across
H.264/HEVC, VP8/VP9 and Opus/Vorbis; see `../PROVENANCE.md`).

## Re-pinned for #4570

The `transmux-mkv` line of `h264-aac.mkv.txt` (it was `mkv len=60049
fnv=afacfadd19c265cf`, now `len=60039 fnv=21a88382c0c6d568`) and of
`hevc-aac.mkv.txt` (`fnv=87402685cde34c0b` before, now `fnv=582ff7e224f7284d`,
same length) are re-recorded; the `mkv` line stays what `broadcast-matroska`'s
own writer produces from its own reader, which does not derive decode times: `MatroskaDemux` now gives the B-frame video of those two fixtures a
decode time (the reorder depth 2 timeline of `transmux/src/dts_derive.rs`) and
the 40 ms duration of the step to the next decode time, so `MkvMuxStage`
interleaves the two tracks by that decode time and writes the new durations.
The `track` lines (Matroska CodecID, sample count, first and last `pts`, bytes
hash) are unchanged. The other four fixtures carry no reordering and keep their
lines.

## Re-pinned for the Opus and Vorbis CodecDelay

The `transmux-mkv` lines of `vorbis.webm.txt`, `vp8-opus.webm.txt`,
`vp9-opus.mkv.txt` and `vp9-opus.webm.txt` are re-recorded: `MkvMuxStage` now
writes the track's `CodecDelay` and `SeekPreRoll` (RFC 9559 §5.1.4.1.6,
§5.1.4.1.7) from the pre-skip and pre-roll the demuxer read, where it wrote
neither and a reader lost the pre-skip (+7 bytes for the Vorbis file, +13 for the
Opus ones, one pair of elements each). The `track` lines and the `mkv` lines
(`broadcast-matroska`'s own writer) are unchanged.
