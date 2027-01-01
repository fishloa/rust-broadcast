# transmux 0.35.5

_Released 2026-12-30._

For everyone who remuxes between containers or packages TS and fragmented MP4 for HLS, LL-HLS and DASH: the HLS, LL-HLS and DASH outputs keep playing through a track replacement, a track gap, a discontinuity and a restarted timeline; the RTP depacketiser emits only whole access units and follows a new SSRC cleanly; H.265 over RTP works; and the `transmux` command gains `--encrypt` alongside a fixed `--decrypt`. Each fix below stands on its own.

## Headline fixes
- **A video track can be replaced mid-stream** (#5265). `StreamingTsHlsSegmenter` no longer stops cutting segments when its video track is replaced: the old video and the audio up to the first keyframe of the new one close one segment, the next is marked discontinuous, the removed track leaves the PMT, and its PID goes to the next track of its codec. A codec change under one track id closes the segment too. `StreamingTsHlsSegmenter::remove_track`, `tracks`, `awaits_video`, `leave_timeline` are new; the stage takes `MuxInput::TrackRemoved`.
- **Audio and video come back together after a track gap** (#5260). `LlHlsSegmenter::leave_gap` and `StreamingTsHlsSegmenter::leave_gap` let the segmenter leave out the time a track had no media; `LlHlsSegmenter::follower_offset` and `StreamingTsHlsSegmenter::open_sequence` support renditions that follow. A Smooth fragment whose last sample lasts longer than 429 s is accepted instead of refused.
- **One audio timestamp off by 1 s or more no longer breaks the track timeline** (#5254): while the program's PCRs run, the stamp is left out and reported as `TimelineRepaired`.
- **A discontinuity is marked on the segment that opens there** (#5239): under `SegmentCutPolicy::AnyRap`, `MuxInput::Discontinuity` closes the open segment at the next random-access point and marks the segment that opens there.

- **Apple's players play LL-HLS of streams with reordered pictures** (#5355). They refuse a playlist whose non-final, non-independent part lasts less than 85 % of the part target, or any part that lasts longer. Parts were cut only between reorder groups and often missed that band. A part is now cut there only when that gives 85 % to 100 % of the target, and otherwise inside the group.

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
- **`rtp::TsRtpSender`** (`rtp::TsRtpSenderConfig`, `rtp::TsRtpPacket`, `rtp::NotTsAligned`, `rtp::RTCP_SENDER_REPORT_INTERVAL`; feature `rtp` with `std`): one sans-IO RTP sender for an MPEG-2 TS stream (RFC 2250 section 2). `plan` turns one message's TS packets into RTP packets (rows of up to seven TS packets, transmission-time stamped; sequence numbers are committed only by `sent`, so a retry stays gapless), and `report_due(now, wall)` gives the RTCP sender report (RFC 3550 section 6.4.1) when one is due, committed by `reported`. The RTP-over-UDP and RTSP push of `multimux` both run it.
- **`rtp_sdp::media_sections`** (`MediaSections`, `ServedSection`, `SkippedSection`, `NotServed`): one reading of the media sections of a parsed SDP for the ports a receiver feeds, up to its track limit. A section on a port not received or in an RTP mode not read is itemised, one over the limit is counted, and a codec not played or an unparsable payload type is left out silently (#5338).
- **`pending_avc_config`** is public (also `rtp_sdp::pending_avc_config`): the placeholder `avcC` of an H.264 track whose parameter sets arrive in-band.
- `rtp::sdp_media` builds the H.264 `a=fmtp` `profile-level-id` and `sprop-parameter-sets` with `rtp-packet`'s helpers; the bytes are the same.

## Fixed
- On streams whose samples carry no durations, `StreamingTsHlsSegmenter` no longer counts a gap left on a track twice: later segments started too late by the length of the gap. `CmafMuxStage` left the first sample of each fragment out of the stated duration (one frame per fragment) and cut one frame late. Streams with durations are unchanged.
- `LlSegmenter` no longer cuts a chunk that holds only a leading sample without a duration: it rides with the next sample, as in `LlHlsSegmenter` (#5347).
- **CENC**: a VVC track under `cbcs`, `cenc` and `cens` leaves the slice header and non-VCL NAL units clear, as GPAC writes them (#5283).
- **AC-4 in TS without an `ac4_dsi`**: the `dac4` from the table of contents is right for streams with dialogue enhancement or associated audio, 7.x.4, 9.x.4, 22.2 and shared substream groups (#5283).
- **CENC decryption and FLV muxing allocate less** with byte-identical output (#5220): `CencDecryptStage` reads each sample's IV and subsample map in place; `FlvMuxStage` writes each frame tag once.
- **Smooth**: a fragment whose last sample lasts longer than 429 s is accepted (#5260).
- **SAMPLE-AES**: `h264_encrypt_nal` and `h264_decrypt_nal` no longer unescape a NAL unit that cannot be protected (#5220).
- **Security on CPIX input**: a long namespace URI in a CPIX `ContentProtectionData` fragment is no longer copied per element (#5214).
- The `cli` feature builds without `cenc` (#5145).

## Behaviour changes

- **`LlHlsSegmenter::part_target` is no longer raised to fit the first reorder groups** (#5355): it is the configured target, fitted to the frame grid. A part states the sum of its samples' durations, so the parts of a segment still add up to `EXTINF`; a part cut inside a group does not present one unbroken stretch, which Apple's `mediastreamvalidator` comments on and the players accept. `PART_TARGET_UNFIT` now reports only a sample longer than the target, or samples that cannot add up to 85 % of it.
- **The RTP packetiser leaves out a NAL unit without its header** (an empty AVC NAL, an HEVC NAL under two octets; RFC 6184 section 5.6, RFC 7798 section 4.4.1) and goes on with the access unit, the marker bit on the last packet sent. It used to send an empty or truncated single NAL unit packet. The error for an MTU too small to fragment names `FU` instead of `FU-A`.
- **Segment targets are counted in exact integer ticks** in `Segmenter`, `LlSegmenter` and `LlHlsSegmenter`, as `TsHlsSegmenter` does: a 700 ms target at 90 kHz was 62999 ticks and is now 63000. `SmoothSegmenter` keeps the fraction of a second of its target (2.5 s was cut at 2 s, 0.5 s at 1 s) and follows a track's new timescale on `MuxInput::Track` (#5347).
- `RtpStreamDepacketiser` may drop an intact field in field-coded H.264 after a gap; a picture emitted after a gap is a sync sample only when the sets its slices refer to are known (#5141).
- An access unit that a stream of tiny NAL units used to reassemble past `max_au_bytes` now ends with `Error::BufferCapExceeded` (#5206).
- The `transmux` command with `--decrypt` writes a progressive `.mp4` (#5277).
- An H.265 track with VUI timing now has a known frame period, used by the Matroska demuxer when a track has no `DefaultDuration`.

## LL-HLS through a lost track

A loss of the video no longer gives one part and one segment as long as the loss (#5267, #5310). The sound goes on in parts of the part target and in segments of the target duration, and the video comes back inside the segment that is running. The same holds for a picture that lasts longer than a part and is pushed with `push_held`: the parts count it as long as the one before it, the bytes keep its own duration, and `flush` states the rest of the last part.

- **Video lost, sound goes on**: `LlHlsSegmenter::lead_without_anchor` and `lead_until_anchor` cut parts for the time without video, with what the other tracks have for it. Time for which no track has media becomes segments without bytes and without parts. Video that comes late goes in the next part and adds no duration. A loss shorter than a segment makes no extra segment.
- **Video and sound lost together**: the segment ends with its last media and a discontinuity follows. Nothing is put in for the time lost, and a hole shorter than a part target is no discontinuity. `start_later` moves the timeline on by the time the source had nothing.
- **A segment that a discontinuity opens** ends at its first key frame. It ran on to the first one past the target (1.96 s at a target of 1 s).
- **A segmenter built after a change of the tracks** starts where the one before it ended; its first part stated the time since the old track's last picture again. `flush` closes a segment that holds only parts without video (#5368).
- **A follower** states part for part what its leader states (`follow_part_stating`, `take_ready_stated_cuts`). A part of the leader for which it has no sample is a part without bytes, and the part in which its media ends states that media alone. The time of a loss was in the segment and in no part (#5310).
- **A sample that lasts longer than the part it starts in**, the last one before a gap in its track, is in that part, not in the one it ends in behind parts listed without media.
- **Sound beside a first track that is silent** is cut into parts in every segment; after some segments it was one part as long as the segment. A last sample that states no length is no longer left out behind parts without media.
- **After a discontinuity with `SegmentCutPolicy::IdrOnly`** the other tracks go on beside the key frame that ends the wait, by their times. They went on where they had stopped, so sound delivered later or earlier than its picture was off by that much for good (#5267).

`LlHlsSegmenter::with_part_target_resuming` (hidden) builds a segmenter from a `Resume`, which also states how far the segmenter before it had stated; `with_part_target_at` keeps its published arguments (`next_seq`, `current_segment`) and meaning. `MediaClock::position` reads the ticks elapsed since it began, and `MediaClock::advance` moves it over a gap or a lengthened last sample; `tick`, `new`, `resumed_at` and `last_dts` keep their meaning. `SegmentInfo::media_start` states the media time at which a segment starts. `LlHlsSegmenter` also gains `led_ticks`, `push_held`, `holds_long_samples`, `leave_out_late` and `end_of_media`.

## Smooth output

- A fragment whose last sample lasts longer than 429 s is accepted: it states the longest duration there is, and the next fragment starts at its own time. It was refused with `InvalidValue` (#5260).
- `SmoothPackager::package_track_fragment` rounds each sample's time from its absolute decode time to 10 MHz, so a fragment's duration ends where the next one of a continuous track starts. It used to end up to one tick later, which overlapped the next chunk in a manifest that states every chunk's own start.
- `SmoothSegmenter` keeps the fraction of a second of its target (2.5 s was cut at 2 s, 0.5 s at 1 s) and follows a track's new timescale on `MuxInput::Track` (#5347).

## Upgrading

No API break. `SegmentCutPolicy::AnyRap` users see the discontinuity on the new segment as documented. Operators of `transmux --decrypt` get a progressive MP4 and a new `--encrypt`.

---

Published from tag `transmux-v0.35.5`.
