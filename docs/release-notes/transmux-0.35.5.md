# transmux 0.35.5

_Released 2026-12-30._

For everyone who remuxes between containers or packages TS and fragmented MP4 for HLS, LL-HLS and DASH: the HLS, LL-HLS and DASH outputs keep playing through a track replacement, a track gap, a discontinuity and a restarted timeline; the RTP depacketiser emits only whole access units and follows a new SSRC cleanly; H.265 over RTP works; and the `transmux` command gains `--encrypt` alongside a fixed `--decrypt`. Each fix below stands on its own.

## Headline fixes
- **A video track can be replaced mid-stream** (#5265). `StreamingTsHlsSegmenter` no longer stops cutting segments when its video track is replaced: the old video and the audio up to the first keyframe of the new one close one segment, the next is marked discontinuous, the removed track leaves the PMT, and its PID goes to the next track of its codec. A codec change under one track id closes the segment too. `StreamingTsHlsSegmenter::remove_track`, `tracks`, `awaits_video`, `leave_timeline` are new; the stage takes `MuxInput::TrackRemoved`.
- **Audio and video come back together after a track gap** (#5260). `LlHlsSegmenter::leave_gap` and `StreamingTsHlsSegmenter::leave_gap` let the segmenter leave out the time a track had no media; `LlHlsSegmenter::follower_offset` and `StreamingTsHlsSegmenter::open_sequence` support renditions that follow. A Smooth fragment whose last sample lasts longer than 429 s is accepted instead of refused.
- **One audio timestamp off by 1 s or more no longer breaks the track timeline** (#5254): while the program's PCRs run, the stamp is left out and reported as `TimelineRepaired`.
- **A discontinuity is marked on the segment that opens there** (#5239): under `SegmentCutPolicy::AnyRap`, `MuxInput::Discontinuity` closes the open segment at the next random-access point and marks the segment that opens there.

## RTP depacketiser
- It emits an access unit only when all its slices arrived (#5141). The unit after a gap is emitted when its first slice is the picture's first; it used to be dropped or emitted depending on where the gap lay. `RtpLossEvent::DroppedAccessUnit` names every received unit not emitted, by its presentation time, and `RtpLossEvent::UnprovenAccessUnitStart` flags a unit that may lack what precedes its slices.
- A stray SSRC mixed into a stream no longer lets a unit through with a slice missing or costs it the unit (#5153). Each other source is held on probation (`rtp_packet::source`); a restart under a new SSRC is followed without loss; `push_rtcp` applies a Goodbye; `RtpLossEvent::SourcePacketsDiscarded` counts what was discarded. `RtpStreamLimits::source` and `with_source` bound this.
- The in-progress access unit counts `rtp_packet::payload::NAL_UNIT_OVERHEAD` (56 bytes) per NAL unit against `max_au_bytes` (#5206); the decode-time probe's held units and reordered video count against it too (#5208, #5182); AAC units sharing one RTP timestamp are bounded (#5182).
- An H.264 track whose SDP has no `sprop-parameter-sets` takes its reorder depth and frame period from the in-band SPS; an H.265 section with a VPS and a PPS but no SPS keeps them; H.265 parameter sets are kept one per id.

## What is new
- **The `transmux` command encrypts** (#5277): `--encrypt cenc|cbcs` with one key from `--key`, `--key-file` or `--key-env` through `CencEncryptStage`, to CMAF, HLS, LL-HLS and DASH; other outputs are refused with a typed error before anything is written. `--decrypt` takes keys from the same sources and now writes a progressive `.mp4`. The command ends quietly when its output pipe closes.
- **H.265 over RTP** (RFC 7798): `RtpMediaKind::H265`, SDP `H265/90000` to an `hvcC` (`hevc_config_from_fmtp`, `hevc_config_from_sprop`), in-band parameter sets, packetiser output, and `UnsupportedRtpMode` / `unsupported_rtp_mode` for unsupported SDP modes.
- **DTS-HD in TS**: the demuxer reads the extension substream header after the core frame and builds the `ddts` box and `dtsh` sample entry.
- **AV1 HDR10 and HDR10+** travel through the same places as H.265's: `mdcv` / `clli` boxes, `hdr10plus`, display colour for HLS `VIDEO-RANGE`, and `SMPTE2094-40` / `cdm4` announcements (#5283).
- **`nominal_frame_rate`** reads the frame rate of a VVC track from its SPS HRD (#5283).
- **A file input is read through `isobmff::driver::WindowReader`** (256 KiB), and the CLI's discovery pass over an MP4 or Matroska file ends once every declared track is announced (#5219). `Mp4Demux::declared_tracks` and `MatroskaDemux::declared_tracks` are new.
- **`JumpDetector::watches`**.

## Fixed
- **CENC**: a VVC track under `cbcs`, `cenc` and `cens` leaves the slice header and non-VCL NAL units clear, as GPAC writes them (#5283).
- **AC-4 in TS without an `ac4_dsi`**: the `dac4` from the table of contents is right for streams with dialogue enhancement or associated audio, 7.x.4, 9.x.4, 22.2 and shared substream groups (#5283).
- **CENC decryption and FLV muxing allocate less** with byte-identical output (#5220): `CencDecryptStage` reads each sample's IV and subsample map in place; `FlvMuxStage` writes each frame tag once.
- **Smooth**: a fragment whose last sample lasts longer than 429 s is accepted (#5260).
- **SAMPLE-AES**: `h264_encrypt_nal` and `h264_decrypt_nal` no longer unescape a NAL unit that cannot be protected (#5220).
- **Security on CPIX input**: a long namespace URI in a CPIX `ContentProtectionData` fragment is no longer copied per element (#5214).
- The `cli` feature builds without `cenc` (#5145).

## Behaviour changes

- `RtpStreamDepacketiser` may drop an intact field in field-coded H.264 after a gap; a picture emitted after a gap is a sync sample only when the sets its slices refer to are known (#5141).
- An access unit that a stream of tiny NAL units used to reassemble past `max_au_bytes` now ends with `Error::BufferCapExceeded` (#5206).
- The `transmux` command with `--decrypt` writes a progressive `.mp4` (#5277).
- An H.265 track with VUI timing now has a known frame period, used by the Matroska demuxer when a track has no `DefaultDuration`.

## Upgrading

No API break. `SegmentCutPolicy::AnyRap` users see the discontinuity on the new segment as documented. Operators of `transmux --decrypt` get a progressive MP4 and a new `--encrypt`.

## Known issues

- After a source clock jump, sound and picture can stay apart where a track had late or missing media (#5298, #5310). Both issues exist in earlier versions.
- A gap in the video is published as one LL-HLS part longer than PART-TARGET (#5267). This exists in earlier versions.

---

Published from tag `transmux-v0.35.5`.
