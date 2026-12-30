# Changelog

All notable changes to `transmux` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `MediaClock` holds the track's position: `position()` reads the ticks elapsed since it began (the sum of the increments `tick` returns), and `advance(ticks)` moves it over a gap or a lengthened last sample. `tick`, `new`, `resumed_at` and `last_dts` keep their meaning.

### Changed

- LL-HLS: a part of a reordering stream lasts 85% to 100% of the part target, as Apple's players require (they refuse a playlist whose non-final, non-independent, non-gap part is shorter, or any part over the target). The part is cut at the last reorder-closed boundary that leaves it 85% of the target; when none does, it is cut inside the reorder group after the last sample that fits. It states the sum of its samples' durations, so the parts still add up to `EXTINF`. The part target is no longer raised to fit the first reorder groups (a group longer than the target is cut inside), and `PART_TARGET_UNFIT` now reports only a sample that outlasts the target, or samples that cannot add up to 85% of it (#5355).
- The RTP packetiser leaves out a NAL unit without its header (an empty AVC NAL, an HEVC NAL under two octets; RFC 6184 §5.6, RFC 7798 §4.4.1) and goes on with the access unit, the marker bit on the last packet sent; it used to send an empty or truncated single NAL unit packet. The error for an MTU too small to fragment names `FU` instead of `FU-A`.

- `rtp::TsRtpSender` (`rtp::TsRtpSenderConfig`, `rtp::TsRtpPacket`, `rtp::NotTsAligned`, `rtp::RTCP_SENDER_REPORT_INTERVAL`; feature `rtp` with `std`): the one sans-IO RTP sender of an MPEG-2 TS stream (RFC 2250 §2): `plan` turns one message's TS packets into RTP packets (the rows of up to seven TS packets, transmission-time stamped by `Mp2tTransmissionClock`; sequence numbers are committed only by `sent`, so a retry stays gapless), and `report_due(now, wall)` gives the RTCP sender report (RFC 3550 §6.4.1) when one is due (the stream's start, then one per interval), committed by `reported`. The RTP-over-UDP and RTSP push of multimux both run it.
- `pending_avc_config` is public: the placeholder `avcC` of an H.264 track whose parameter sets arrive in-band (also `rtp_sdp::pending_avc_config`); multimux's WHIP ingest uses it.
- `rtp::sdp_media` builds the H.264 `a=fmtp` `profile-level-id` and `sprop-parameter-sets` with `rtp_packet::payload::h264`'s helpers (same bytes).

### Fixed

- LL-HLS: a picture held beyond a part lasts one frame when the segment closes before anything states the rest of its time, as at a break after an outage. It was written and counted as one tick, so the segment before the break was a frame short (#5267).
- LL-HLS: no segment of a few milliseconds without media before a returning picture. Where the parts cut without the picture end shortly before it returns and no other track has a sample in the rest, `lead_until_anchor` no longer states the rest as a part without bytes, which became a segment of its own (10 ms, listed with `EXT-X-GAP`); the picture's next part states that time.
- `StreamingFlvDemux`: an AAC frame lasts its own length. Where the next tag of the track is two frames or more away, the frame keeps the length its `AudioSpecificConfig` states and the rest is a step of the timestamps, as from the TS demuxer; it used to last up to the next tag, so the last frame before an outage of 8 s was stated 8 s long. A distance under two frames is the frame's duration as before (the millisecond either side). The frame length has one home, which the RTP depacketiser uses too. A sound codec whose configuration states no frame length is unchanged.
- LL-HLS: a segment that a discontinuity opens ends at its first key frame, as one that starts off a key frame does. It ran on to the first key frame past the target, 1.96 s at a target of 1 s (#5267).
- LL-HLS: the last picture of a stream, when it lasts longer than a part, makes no parts after it. In a playlist with video alone those parts were empty and not listed, so the parts of the last segment added up to less than its EXTINF (#5310).
- LL-HLS: a picture longer than its neighbours no longer puts a part outside 85% to 100% of the part target where the pictures leave no cut in that band (40 ms pictures and one of 120 ms gave 0.40 s or 0.52 s at 0.5 s, which Apple's players refuse). The part takes the picture that crosses the target and states the target; the next part states the rest together with its own media, and a follower is cut at the stated time. Such a part is published when the next picture of its segment is there. Nothing is carried over a segment: the segment's last parts state what is left, so a segment states its own media as before. Where a cut in the band exists, parts and segments are byte for byte as before (#5377).
- LL-HLS: a segmenter built to go on after another (`resume`, `with_part_target_at`) starts from the time that one stated, also beyond its last picture, and states the rest up to the first picture of a track that starts later (`set_start_decode_time`) in parts without it. The first part used to state all the time since the old track's last picture again: a video that came back as a new track after 2.3 s stated 62 s for 60 s of media. `flush` closes a segment that holds nothing but parts cut without the video; its parts were left without a segment (#5368).
- LL-HLS: while the video (the track that cuts the parts) has no media, parts are cut without it. `LlHlsSegmenter::lead_without_anchor` (the programme has media up to a time and the video has none there) and `lead_until_anchor` (the video has media again from a time on) cut parts of the part target from where the stated time ends, each holding what the other tracks have for it, in segments that end at the segment target. Time for which no track has media is stated by segments without bytes and without parts, which a playlist lists as gap segments; a part with media and time without media never share a segment. Video that arrives late, for time the parts already stated, rides in the next part and adds no duration, also at the end of the stream and after the segmenter was rebuilt for a change of tracks. The segment in which the video comes back ends at its next key frame, and a key frame exactly where the stated time ends starts the next segment, so a loss shorter than a segment makes no extra segment. Nothing is cut before the video's first sample: a gap the stream starts with counts in its first segment, as before. `led_ticks` says how much the parts state beyond the video's media. `leave_out_late` takes out video that came only after its time was stated without it, for a caller that knows that a hole follows it, where the segments hold nothing but video. One call leads over at most as many parts as `PendingLimits::max_samples` lets a track hold samples and returns `LimitExceeded` beyond that, with nothing cut. Before, the time of a video gap was added to one part and one segment: a part of several seconds against PART-TARGET, an EXTINF above TARGETDURATION, and no part at all until the video came back (#5267, #5310).
- LL-HLS, a segmenter that follows another's parts states what the leader states. `LlHlsSegmenter::take_ready_stated_cuts` gives each of the leader's cuts with the time its part states, and `follow_part_stating` takes that time for the follower's part: a part with media states it, and a leader part in which the follower has no sample is listed as a part without bytes (`PartInfo::bytes` empty) of that time. The part in which the follower's media ends states that media alone, and the rest is a part without bytes: hls.js asked again and again for the media that the part stated and did not hold. The follower's parts are numbered 0, 1, 2 with no number left out and add up to the segment, part for part as in the leader's playlist; the time of a loss inside a segment was in the segment and in no part, and a leader part without samples left a hole in the part numbers. A segment in which the follower has no sample at all is not emitted, as before. `follow_part` and `follow` state the follower's own media, as before (#5310).
- `CmafMuxStage` states each fragment's duration from the anchor track's one clock, so on a stream without durations the first sample of a fragment adds its `dts` delta, as every other sample does; the stated durations used to fall short by one frame per fragment, and the cut came one frame late.
- `StreamingTsHlsSegmenter` counts a gap left on a track (`leave_gap`, or a track joining late) once on a track whose samples carry no durations: the gap used to be added to the track's decode time and again by the next sample's `dts` delta, so later segments started too late (and the lengthened last sample's duration replaced its own `dts` delta).
- `StreamingTsHlsSegmenter`: a track that takes over as the anchor measures its progress from the last `dts` it was given, also when its last buffered sample carries none; it used to measure from the last buffered sample's `dts` only.
- `LlSegmenter` no longer cuts a chunk that holds only a leading sample without a duration: it rides with the next sample, as in `LlHlsSegmenter` (#5347).
- `Segmenter`, `LlSegmenter` and `LlHlsSegmenter` count their segment target in exact integer ticks, as `TsHlsSegmenter` does (a 700 ms target at 90 kHz was 62999 ticks, now 63000; the float product truncated one tick short for some duration and timescale pairs). `SmoothSegmenter` keeps the fraction of a second of its target (2.5 s was cut at 2 s, 0.5 s at 1 s) and follows a track's new timescale on `MuxInput::Track` (#5347).
- CENC: a VVC track under `cbcs`, `cenc` and `cens` leaves the slice header and the non-VCL NAL units clear, as GPAC 26.07 writes them (was the NAL header only); the subsample map equals GPAC's on `mp4/frag/vvc.frag.mp4` (#5283).

### Added

- `LlHlsSegmenter::held_ticks`: what `push_held` would return for a sample, for a caller that places the sample before it pushes it (#5267).
- `LlHlsSegmenter::start_later`: after a discontinuity every track's decode clock goes on later by a time for which the source had nothing, which no part and no segment states (#5267).
- `LlHlsSegmenter::push_held`: push a sample that may last longer than a part, a picture that is held while the other tracks go on. A sample of the track that cuts the parts that lasts longer than the part target in force is written with its whole duration and counted as one tick; the call returns the rest, which the caller states as time without that track's media (`lead_until_anchor`, `leave_gap`) before the track's next sample, so that the parts of that time state the part target and hold what the other tracks have. `flush` does so itself for a last sample (#5310).

- `rtp_sdp::media_sections` (`MediaSections`, `ServedSection`, `SkippedSection`, `NotServed`): one reading of the media sections of a parsed SDP for the ports a receiver feeds, up to its track limit; a section on a port not received or in an RTP mode not read is itemised, one over the limit is counted, and a codec not played or an unparsable payload type is left out silently (#5338).

- DTS-HD: the TS demuxer reads the extension substream header after the core frame and builds the `ddts` box and `dtsh` sample entry from it (sampling rate, sample depth, frame duration, stream construction, multi-asset flag); the track's timescale and channel count follow the extension substream (#5283).

### Documentation

- The transcoding (`codec` feature) and command-line packager sections moved from the README into `docs/CODEC.md` and `docs/CLI.md`, shown in the rustdoc through `pages` (#5269).

### Fixed

- `StreamingTsHlsSegmenter` states for the segment that ends a removed video track at least the media that is in it, also when the new track is placed before the end of the old one (#5265).
- `StreamingTsHlsSegmenter` closes no segment without a sample any more: when a sample is refused right after a break, when video joins at the first audio held, or at a flush before a new track has joined (#5265).
- `StreamingTsHlsSegmenter` goes on when its video track is replaced (#5265). It kept the removed track as the one that cuts, so no further segment came. The old video and the audio up to the first random-access point of the new video close one segment and the next is marked discontinuous; the audio leads while there is no video. A track that is gone leaves the PMT, its PID goes to the next track of its codec, and the other PIDs and all continuity counters go on.
- An audio track that `StreamingTsHlsSegmenter` was given with `add_track` while others play starts beside them. It started at the beginning of the timeline, as far behind the video as the stream had run (#5265).
- `StreamingTsHlsSegmenter` takes another codec under the same track id for another track (#5265): the open segment closes with the old codec, and the next one, marked discontinuous, has the new one. The open segment's PMT named the new codec over the old media, and the audio was up to a second out of step from then on.
- `CencDecryptStage` reads each sample's IV and subsample map in place from its `SampleProtection` instead of copying them into fresh vectors: two allocations per sample fewer (6562 fewer for the 3281 samples of a 40 s capture), with byte-identical output.
- `FlvMuxStage` builds each frame tag's body in a reusable scratch buffer and writes the tag once into its output buffer: 2.97 allocations and 1.53 bytes of allocation per input byte fewer (13 299 to 3 448 allocations, 2.88 MB to 0.96 MB over a 40 s capture; 105 153 to 26 407 and 22.9 MB to 7.5 MB at eight times the input), with byte-identical output.
- Smooth: a fragment whose last sample lasts longer than 429 s states the longest duration there is, and the next fragment starts at its own time; it was refused with `InvalidValue` (#5260).
- The `transmux` command ends quietly with success when its output pipe closes (`-o - | head`) instead of reporting `Broken pipe` (#5277).
- The `transmux` command with `--decrypt` writes a progressive `.mp4`; the plan pass was handed the still-protected tracks and refused them (#5277).

### Changed
- Dependencies: `quick-xml` 0.43; DASH, LL-DASH, Smooth and DRM output is byte-identical and the goldens unchanged.

- Tests only: the `hls-iv.txt` golden and its test now expect the `IV` of an `EXT-X-KEY` in uppercase hex digits, as `broadcast-hls` writes it (RFC 8216bis §4.2) (#5294).
- Documented: doc comments, changelogs and release notes state the rules of ITU-T H.222.0, RFC 8216bis and the other cited standards in our own words with the clause cited, instead of quoting them word for word (#5294).
- SAMPLE-AES `h264_encrypt_nal` and `h264_decrypt_nal` no longer unescape a NAL unit that cannot be protected (wrong type or 48 bytes or fewer): one allocation per such NAL unit instead of two, 814 to 504 per access unit of many NAL units. Output is unchanged (#5220).
- Documentation: the standards table says what of each standard can be used, whether that part is read or written, and what is still missing (#5269).

### Added

- `StreamingTsHlsSegmenter::remove_track`, `tracks`, `awaits_video` and `leave_timeline`; its stage takes `MuxInput::TrackRemoved` instead of refusing it (#5265).
- `LlHlsSegmenter::leave_gap` and `StreamingTsHlsSegmenter::leave_gap`: a track has no media for some time after its last sample, and its next sample decodes that much later; `LlHlsSegmenter::follower_offset`: how far a rendition that follows another segmenter is served from its place; `StreamingTsHlsSegmenter::open_sequence`: the number of the segment being filled (#5260).
- AV1 HDR10 static metadata and HDR10+ presence travel through the same places as H.265's: the `mdcv` / `clli` metadata OBUs of the `av1C` `configOBUs` and of the first sample fill `TrackSpec::hdr` and the `mdcv` / `clli` boxes of an `av01` sample entry (MP4 demux and the init-segment writer), `hdr10plus` is read from the first sample's metadata OBUs, the AV1 sequence header's `color_config()` fills the track's display colour (so HLS `VIDEO-RANGE` is derived as for H.265), and DASH / HLS announce HDR10+ (`SMPTE2094-40` / `cdm4`) for an AV1 track as for an HEVC one. A `mdcv` written from AV1 puts the primaries in the `mdcv` order of green, blue, red (AV1 is red, green, blue) (#5283).
- The `transmux` command encrypts: `--encrypt cenc|cbcs` with the one key of `--key`, `--key-file` or `--key-env`, through `CencEncryptStage`, to CMAF, HLS, LL-HLS and DASH; any other output is refused with a typed error before anything is written, and an unreadable key source names the source, never the key. `--decrypt` takes keys from the same three sources. The IV is drawn from the operating system (`getrandom`, behind `cli`) (#5277).
- `nominal_frame_rate` reads the frame rate of a VVC track from its SPS HRD (`FrameRateBasis::Normative`, fixed picture interval only; two pictures to a frame when `sps_field_seq_flag` is 1) (#5283).
- `JumpDetector::watches`: whether a track is one whose jumps the detector reports (#5239).
- `Mp4Demux::declared_tracks` and `MatroskaDemux::declared_tracks`: how many tracks the input's one track table declares, once it is read (#5219).
- The `transmux` binary reads a file input through `isobmff::driver::WindowReader` (256 KiB), a seek and a read per sample no longer being a system call each: a 32 MB fMP4 to CMAF run takes 0.32 s to 0.14 s (#5219).
- The CLI's discovery pass over an MP4 or Matroska file ends once every declared track has been announced and has given its first decode time; TS, PS and FLV, whose tracks can change mid-stream, are still read to the end (#5219).
- `RtpStreamLimits::source` and `with_source` (`rtp_packet::SourceLimits`): when a source of another SSRC takes over a track and how much is held until then. The presets use RFC 3550 §A.1's `MIN_SEQUENTIAL` (2) packets and give up a silent source after 128 packets of others (#5153).
- `RtpLossEvent::SourcePacketsDiscarded`: packets of a source the track did not follow, counted by SSRC (#5153).
- H.265 over RTP (RFC 7798): `RtpMediaKind::H265`; SDP `H265/90000` with `sprop-vps`/`sprop-sps`/`sprop-pps` to an `hvcC` that carries every stated set (`hevc_config_from_fmtp`/`hevc_config_from_sprop`); in-band parameter sets when the SDP has none (`complete_hevc_config`, `video_config_is_complete`, `hevc_sps_dimensions`); the packetiser stage's H.265 single NAL unit and FU output; IRAP sync flags; decode-timestamp derivation through `dts_derive`; and `sdp_media` rendering.
- `UnsupportedRtpMode` and `unsupported_rtp_mode`: why an SDP section of a played codec is not playable. H.265 with `sprop-max-don-diff` greater than 0 or a `tx-mode` other than `SRST` is refused by `sdp_track` and named here.

- `RtpLossEvent::UnprovenAccessUnitStart`: an access unit was emitted whose slices are all there but whose delimiter, SEI or parameter sets may have been lost with the packets before it.

### Changed

- `RtpLossEvent::DroppedAccessUnit` names every received access unit the RTP depacketiser does not emit, by its presentation time, including those a sequence gap, an unsupported packet or a failed reassembly cost (one over `max_au_bytes` is the error `push` returns).
- An H.265 track whose SPS declares VUI timing now has a known frame period (`vui_num_units_in_tick / vui_time_scale`), as H.264 already had. The Matroska demuxer uses it for a track without `DefaultDuration`, in place of a period observed from the file's rounded millisecond timestamps.

### Fixed

- AC-4 in TS without an `ac4_dsi` in the PMT: the `dac4` built from the table of contents is right for streams with dialogue enhancement or associated audio (`presentation_config` 1 and 4), 7.x.4, 9.x.4 and 22.2 channel modes, and substream groups several presentations share. Those tables were misread or refused (`broadcast-bitstream`).
- TS: one audio timestamp that is off by 1 s or more no longer breaks the track's timeline (#5254). While the program's PCRs still run with the track, the stamp is left out and reported as `TimelineRepaired`; the samples keep their cadence. A jump the PCRs share is taken at once, as before, also when audio of the old timeline still completes after the first new PCR. When the audio jumps before the PCR does, or without it, or the PCRs have stopped, the jump is taken at the second stamp: the first access unit of the new timeline is then placed at the end of the old one.
- `StreamingTsHlsSegmenter`: under `SegmentCutPolicy::AnyRap`, `MuxInput::Discontinuity` closes the open segment at the next random-access point, however short it is, and marks the segment that opens there (#5239). The mark was on the segment that held the media from before the break. A track added to the open segment just before the break is no second mark, under either policy.
- `RtpStreamDepacketiser`: the in-progress access unit of an H.264 or H.265 track counts `rtp_packet::payload::NAL_UNIT_OVERHEAD` (56 bytes) for each NAL unit its packets hold against `RtpStreamLimits::max_au_bytes`, besides their wire size (#5206). A stream of 2-byte units in STAP-A or aggregation packets took 13 times the limit in memory (13.97 MB peak for a 1 MiB limit) and takes 0.85 times it. A real access unit has 4 NAL units at most in the fixtures, so no real stream comes near the changed limit; one that held more than the limit now ends in `Error::BufferCapExceeded` where it was reassembled before.
- `RtpStreamDepacketiser`: the access units held by the start-of-run decode-time probe (8 to 16) and by the decode-step duration pass count against `RtpStreamLimits::max_au_bytes`, as the other held units do (#5208). Past it the oldest are released early with the depth or step measured so far, where they were held whatever their size.
- `RtpStreamDepacketiser` no longer holds AAC access units of one RTP timestamp without a limit (#5182). A group is held up to `max_reorder_window` units and `max_au_bytes` bytes; past either, the units are emitted spaced by the known unit duration and the group goes on from there, so a sender whose timestamp stands still plays. With no duration known, each is a `RtpLossEvent::DroppedAccessUnit`. 1220 MiB of units under one timestamp held 1240 MiB and now hold at most 2 MiB. A group whose timestamps give it no usable duration, which used to vanish, is reported the same way.
- Reordered video waiting for its presentation order counts against `max_au_bytes` as well as `max_reorder_window` (#5182): past it the oldest unit is emitted early, with its own presentation time. 16 MiB units with falling timestamps held 272 MiB and now hold 64 MiB.
- `sdp_track`, `unsupported_rtp_mode`: the `a=rtpmap` and `a=fmtp` lines of an SDP section are read once into a table by payload type and a payload type repeated on the `m=` line is looked at once, so a 256 KiB hostile SDP no longer takes 20 s (#5183). `attribute_of_payload` behaves as before.
- An RTP source that takes over a track with earlier timestamps no longer holds up to 16 video units (#5165). The change kept the old source's clock and reorder window, so a source whose timestamps were earlier read as reordered pictures. Now the units the old source holds come out first and the new source's units are ordered and delayed as at the start of a stream. Presentation times are as before: the first timestamp of the new source takes the 2^32 epoch nearest the old source's last, so a backup sender on the same clock goes on without a step, a wrap included; only when that epoch would lie below zero (a clock more than half a wrap behind) does the new source count from its own timestamp, where it was clamped to zero. The stream's start, and so `sync_start_decode_times`, stays the first source's. A change to a clock 1.5 billion ticks behind held 17 packets of H.264 and H.265 where a stream's start holds 1 to 8; the decode times of that source no longer sit above its presentation times. The reorder depth learned from the old source stays.
- Packets of a stray SSRC mixed into an RTP stream no longer let a unit through with a slice missing, no longer cost the unit they interrupt, and no longer come out as media of their own (#5153). With 1.5 % of packets from another source in a four-slice H.264 stream and no loss, 2,000 units gave 3 cut units, 92 units dropped and 72 units made of stray packets; now none of the three. Each source of another SSRC is held on probation (`rtp_packet::source`) while the followed one keeps its state.
- A restart under a new SSRC is followed one packet late and loses none of the packets that arrived, in whatever order. Of two full streams on one port one is followed and the other reported, where both used to come out in pieces. What the reorder buffer held of the old source is delivered, with its gap reported, instead of being cleared; a unit another source cuts off is dropped and reported unless the stream is known not to mark its unit ends (#5153).
- `push_rtcp` applies a Goodbye: the next packet of another source is then followed at once, and what the source that said it still sends is delivered (#5153).
- A Sender Report of an SSRC the track does not follow no longer moves its wallclock mapping once the followed source has sent one; it is used if that source takes over (#5153).
- Known limits: a stray that is the track's very first packet, or the last one before `flush`, comes out as media; so does one that sends a run of packets while the followed source pauses.
- `RtpStreamDepacketiser` emits an access unit only when all its slices arrived (#5141). A unit whose last packets were lost, or that a source joined after its first slice, that ended without its marker at `flush` or an SSRC change, that began in the packet a renumbering discards, or that outgrew `max_au_bytes` and went on, could be emitted in part. The unit after a gap is emitted when its first slice is the picture's first; it used to be dropped or emitted depending on where the gap lay, so one lost packet often cost the next, intact picture too. In field-coded H.264 a unit that holds one field is emitted there only if the stream sends each field in a unit of its own; until it has shown that, the unit and up to fifteen behind it wait, or as many as `max_au_bytes` holds; at that bound the oldest is dropped and reported, so a live consumer sees a pause and then a burst, for field-coded streams after a gap only. A stray packet of another SSRC costs the unit it interrupts and no other. In that case, and without parameter sets, an intact field can still be dropped.
- A picture emitted after a gap without its parameter sets is a sync sample only when the track's configuration holds the sets its slices refer to and they have not been replaced in band since (zero bytes at the end of a set do not count). It used to be marked sync in any case. The same goes for one that brings no sets and follows a dropped unit, if a set it needs never arrived. A set that changed in the lost packets cannot be seen: the picture is then emitted, and marked, by the old one.
- `TsMuxStage` puts the configuration's parameter sets in front of a sync picture that lacks any kind of them; it looked for an SPS only, so an H.265 picture without its VPS, or one without its PPS, got none.
- `flush` resolves every hole still in the reorder buffer. It resolved the first one and silently discarded the packets behind the next.
- One lost AAC packet costs its own access units only; the next packet was dropped with it.
- Packets released in one call by a filled hole are all used when one of them fails with `BufferCapExceeded`; the ones after it, and the samples completed before it, were lost. The samples come with the next call.
- An H.264 track whose SDP has no `sprop-parameter-sets` takes its reorder depth and frame period from the in-band SPS, as H.265 does. The depth was measured on the first eight access units, so a stream whose B-frames start later got samples with `dts` after `pts`.
- The `cli` feature builds without `cenc` (#5145).
- H.265 parameter sets collected from an access unit or an SDP are kept one per parameter-set id (VPS and SPS 0..=15, PPS 0..=63, ITU-T H.265 §7.4.3), a later set replacing an earlier one of its id and a set whose id does not decode left out. Every set used to be compared with every kept one, so one access unit of distinct tiny parameter sets in aggregation packets cost seconds.
- An H.265 section that states a VPS and a PPS but no SPS keeps them for the in-band SPS to complete; they were discarded and the track never played.

### Security

- A long namespace URI in a CPIX `ContentProtectionData` fragment is no longer copied for every element and prefixed attribute below it (#5214).

## [0.35.4] - 2026-12-22
### Added

- Opt-in source-PID preservation for TS output (`TsMuxStage::with_pid_policy`, `StreamingTsHlsSegmenter::with_pid_policy`, `PidPolicy::Preserve`) and declared-but-idle PMT components (`with_declared_components`) (#5105). `PidPolicy` selects how an elementary PID is chosen: `Allocate` (the default, unchanged: PIDs numbered from `ES_PID_BASE` in announce order) or `Preserve`, which keeps a track's `TrackSpec::source_pid` when it is usable (outside `0x0000..=0x000F`, not `PAT_PID`/`PMT_PID`/the null PID per ISO/IEC 13818-1 §2.4.4.9 Table 2-31, and not already held by another live track) and allocates otherwise, skipping any PID a preserved entry holds. A `Preserve` track whose `source_pid` cannot be kept is still muxed (allocated PID) and reported through `take_damage` naming the track. Since #5078 subtitle tracks can join after `TracksResolved` in data-arrival order, so a TS→TS re-mux under the default policy could permute a capture's DVB-subtitle PIDs (m6 swapped, france-2 dropped an idle declared service); `Preserve` keeps each PID. `with_declared_components` carries `DemuxEvent::ProgramDeclared`'s `DeclaredComponent`s into the PMT — each with no announced track is emitted with its `elementary_PID`, `stream_type` and `ES_info` loop verbatim (ISO/IEC 13818-1 §2.4.4.9), and a later track for that PID fills the slot with no `version_number` change; honoured only under `Preserve` (ignored under `Allocate`, where PIDs are renumbered). Default behaviour and every existing constructor are unchanged.

## [0.35.3] - 2026-12-19
### Added

- `DemuxEvent::ProgramDeclared` (and `DeclaredComponent`): once per applied PMT version (first sight and every applied version change, never an identical re-send) the TS demuxer publishes the program number and every elementary stream the PMT lists, in PMT order — PID, `stream_type` and the ES_info descriptor loop, with typed accessors for the `subtitling_descriptor` entries, `teletext_descriptor` entries, ISO 639 language entries and any descriptor tag. It fires before that PMT's track events, creates no track and does not advance the `TracksResolved` generation; an idle subtitle PID appears here before any `TrackAdded` (#5078). `TrackSpec::subtitling_entries` and `TrackSpec::teletext_entries` decode those descriptors from a track's `es_info_descriptors` too.

### Changed

- `StreamingTsDemux` no longer holds `DemuxEvent::TracksResolved` back for a data PID whose PMT ES_info loop carries a `subtitling_descriptor` (ETSI EN 300 468 §6.2.41), `teletext_descriptor` (§6.2.43) or `VBI_data_descriptor` (§6.2.47): it counts as stepped over from the moment the PMT declares it, so `TracksResolved` fires once the video and audio tracks resolve even though the subtitle PID is idle (`france2.ts` at 64-packet chunks fires at 372,992 B where it waited for the 4,187,136 B step-over horizon). When its first access unit arrives the PID is promoted through `TrackAdded` with a later track id and `TracksResolved` re-arms and fires again. Every other declared PID and the step-over bounds are unchanged (#5078).

## [0.35.2] - 2026-12-19

### Changed

- Test-only: external tools are spawned through `test_fixtures::process` (`output_bounded`/`spawn_group`), which runs them in their own process group with a parent-death watchdog, so a test process killed on timeout no longer leaves tools or shell grandchildren running (#4874).

- On the lossy captures the E-AC-3 tracks deliver only CRC-valid syncframes: `france-tnt-m6-eac3-zenith.ts` PIDs 0x82/0x83 deliver 1 and 1 (Drop) / 1 and 2 (DeliverFlagged) where the head delivered 0 / 19, 23 and 24 all failing their CRC; `live-channels/tf-1-8-mb.ts` delivers 271/279/285 (Drop) and 299/314/346 (DeliverFlagged), all CRC-valid, where the head delivered 243/245/250 valid plus 98 invalid under `DeliverFlagged`.

- `StreamingTsDemux` makes `mpeg-pes` `PesAssembler` the single owner of PES continuity: each TS payload is fed with its `continuity_counter` and adaptation-field `discontinuity_indicator` (ISO/IEC 13818-1 §2.4.3.3). A continuity gap now discards the PES in progress inside the assembler and is reported as a `Damage` of `MediaUnitDropped` naming the continuity gap (beside the existing `ContinuityGap` degradation); a bounded PES completes at its stated `PES_packet_length` (§2.4.3.7) instead of running on to the next PUSI, and a unit short of that length at a PUSI, or payload bytes past a finished unit, are reported (`ShortUnit`, trailing bytes as `Resynchronised`). A unit that can no longer complete (gap or short, also when the stream ends while a bounded PES is still short of its `PES_packet_length`: only an unbounded PES closes at `PesAssembler::flush`) is never delivered on the codec/sample path. A unit a continuity gap caught is still dropped and reported, and its bytes as received up to the gap still reach the parameter-set harvest (`harvest_damaged_au`), so a probing H.264/HEVC track is announced from a damaged access unit as it was before the assembler owned the gap (`france-tnt-m6-eac3-zenith.ts` PID 0x78 keeps its AVC track); under `UnitStart::Direct`, a `continuity_counter` repeated with different bytes (a continuity error, not the legal duplicate of §2.4.3.3) is a gap as well, so no unit spanning one is delivered. Under `UnitLossPolicy::DeliverFlagged` the assembler is not given the continuity (the caller has opted into damaged units), and the unit the reassembler hands out with its damage known (an unbounded PES closed by a gap'd `payload_unit_start` after a full payload packet) is still delivered flagged (#5048). The default TS output on the lossy `m6-*` captures gains the whole bounded PES that complete before a gap: PID 0x8C goes from 1 sample to 6.

### Added

- `TsMuxStage` writes the `VVC_video_descriptor` (H.222.0 §2.6.129, tag 0x39) in the PMT ES_info loop of every VVC track, as ETSI TS 101 154 V2.10.1 §4.1.8.33 requires for `stream_type` 0x33 (#5061): profile, tier, sub-profiles and level from the SPS `profile_tier_level()`, `frame_only_constraint_flag` from `ptl_frame_only_constraint_flag`, `progressive_source_flag`/`interlaced_source_flag`/`non_packed_constraint_flag` from the SPS VUI payload (0, "unknown", when the SPS has no VUI), and `HDR_WCG_idc`/`video_properties_tag` from the VUI colour description per Table 2-134/Tables 2-135…2-138 (3/0 "no indication" when absent). A TS→TS remux keeps the descriptor byte-identical: the demuxer carries the PMT ES_info loop on `TrackSpec::es_info_descriptors` and the muxer deduplicates the synthesized copy against an inherited one.

- AC-4 in MPEG-2 TS with no `ac4_dsi` (`StreamingTsDemux`, #5061): a `stream_type` 0x06 stream whose ES_info loop carries an AC-4 descriptor without an `ac4_dsi` or only a registration descriptor `'AC-4'` (ETSI TS 101 154 §6.6/§6.7, ETSI EN 300 468 §D.7) is typed as an AC-4 track instead of opaque data, with its `dac4` built from the first sync frame's `ac4_toc()` (ETSI TS 103 190-2 Annex E) through `broadcast_bitstream::ac4_dsi::Ac4DsiV1::from_toc`. A descriptor `ac4_dsi`, when present, still wins. When no `ac4_toc()` can be read the probe falls back to the opaque `Data` track the stream was before (same identity and samples) once its probe backlog budget is reached or at end of input, instead of abandoning the stream.
- AC-3 / E-AC-3 syncframe salvage from a damaged PES unit (#5053): under either `UnitLossPolicy` a damaged AC-3 / E-AC-3 unit (a continuity gap caught it, or a bounded unit closed short) is kept frame by frame — each syncframe whose own `crc2` verifies (`broadcast_bitstream::ac3_syncframe`'s check, ATSC A/52-2018 / ETSI TS 102 366 §4.4.5.2, §E.2.2) is delivered and only the broken ones are dropped, each as an `audio frame` `Damage` report. A syncframe whose CRC fails is never delivered under `DeliverFlagged` either (a decoder cannot conceal a corrupt audio frame the way it conceals a damaged video slice); a dropped syncframe keeps its slot on the frame-exact cursor (its time passes, nothing is emitted, one `Damage` report), so the frames after it keep their own timestamps and the track continues on the wire timeline, and the E-AC-3 config probe is now built only from CRC-verified frames, so a lossy E-AC-3 PID with no CRC-valid frame is not announced.

- `rtp::Mp2tTransmissionClock` (with `rtp::Mp2tRtpRow`) is the transmission-time RTP clock of an MPEG-2 TS payload (RFC 2250 §2; ETSI TS 102 034 Annex A.1; `mpeg_ts::pcr::PcrTimeline`): built for the PCR PID named at construction, it splits a pushed TS payload into RTP rows of at most seven TS packets and stamps each row at once with `initial_offset + (T - T0) / 300 mod 2^32`, where `T` is the arrival time of the row's first TS byte on the programme's PCR timeline and `T0` the first PCR's: rows before the first PCR, and the first PCR's own row, take `initial_offset`, and the clock runs on continuously from there. Nothing is queued: a row after the latest PCR is extrapolated at the last measured rate, and the stamps never step back (a PCR earlier than a stamped extrapolation holds later rows at the last stamp until the timeline catches up). `push` takes the stream in pieces of any size (a TS packet split across pushes goes out with the push that completes it) and hands the timeline's `PcrEvent`s to the caller, and `set_pcr_pid` follows the programme's PCR to another PID, continuing from the last stamp (#5020).
- `TsMuxStage::pcr_pid` reports the PID that carries the PCR of the current track set (#5020).

### Fixed

- `StreamingTsDemux` drops a `padding_stream` PES (`stream_id` 0xBE, ISO/IEC 13818-1 §2.4.3.7, Table 2-22) instead of delivering its stuffing bytes as an untimed data sample, one informational `MetadataSkipped` damage report ("padding_stream PES") per padding PES at its first packet (#5037). A padding PES carries no elementary-stream data, so it is never a sample; a TS to TS remux therefore no longer writes it back out as a `private_stream_1` (0xBD) PES. A data PID that carries only padding PES (as `france2.ts`'s subtitle PID 0x8E does) announces no track; `mpeg-pes` gains `StreamId::is_padding_stream` for the classification. The TS demux baselines change on Data tracks only (the padding samples are gone; `m6-single.ts`'s track 2 goes 6 -> 1 sample) and are re-pinned in `fixtures/ts/demux-baseline.txt` and `fixtures/golden/mp4/track-ids.txt`.

- `TsMuxStage` writes an untimed sample of an opaque data track as a PES with no PTS (`PTS_DTS_flags` '00', ISO/IEC 13818-1 §2.4.3.7; the PTS spacing rule of §2.7.4 binds audio and video only) instead of stamping it at the running time, so an unstamped source data PES comes back out of a TS to TS remux unstamped. A data stream whose carriage puts a PTS on every PES keeps the running-time stamp: VBI and teletext (EN 301 775 §4.3), SMPTE ST 2038 ANC data (its `anc_data_descriptor` only after a "VANC" `registration_descriptor`, §4.1.3), DVB-TTML subtitles (EN 303 560 §5.2.2.2.1), Dolby Vision and DVB bitmap subtitles (EN 300 743 §5.1.2), recognised by their ES_info descriptors. Its packets order at the running time either way (#5035, carried over from #5022).
- `TsMuxStage` gives a per-track `MuxInput::Discontinuity { track: Some(_) }` defined semantics: the track restarts against the stream origin and its first timed sample places it. When that sample decodes before the origin, the whole stream is re-anchored there as at a full-stream break (one flagged PCR, PAT/PMT due, every PID marked), reported as one coalesced `TimelineRepaired` damage, instead of stamping it and every later sample at the origin with clamp damage. A break of the PCR track is a new programme time base, opened by a flagged PCR at the first timed sample of a track that broke (carried in the PES of the PCR track's own sample, else a PCR-only packet), ahead of every packet of the new base (the lowest tie-break at its key, and none of the base keyed below it), at a PCR value no later than any sample of that instant; an untimed sample, or one of a track that did not break, stays on the old base until then, whose clock is kept alive for the tracks that carry on with a PCR-only packet every 100 ms (§2.4.2.2) and no more, so a video stall after a break of the PCR track no longer leaves the programme without a PCR. An untimed PES never spends a break's `discontinuity_indicator`: the mark rides the track's first timed packet, so the new base always opens with a flagged PCR. When the programme steps back at such a seam every PID's next packet is marked (one flagged PCR, PSI repetition carries on, no backward-PCR damage); a step forward past `max_pcr_fill` under a track that did not break is reported as PCR-gap damage. When the other tracks contradict the PCR track's new base (they carry on where they were), no timestamp is invented to reconcile them: they keep their own times and the contradiction past the fill limit is that damage (#5029).
- `TsMuxStage` writes the PAT/PMT of a changed track set only at the point of the change: a periodic or leading repetition that falls among packets still held from the previous set restates that set, so after a PCR PID change (video joining an audio-only start) no PMT naming the new `PCR_PID` precedes an old-set packet that still carries the PCR on the old one; and when two changes are held at once, each change's PAT/PMT describes its own track set, recorded when the change was made, not the final one, and a newly announced track's first packet waits behind a PAT/PMT recorded after its announcement (ISO/IEC 13818-1 §2.4.4.9; #5029).
- `StreamingTsDemux` delivers a data-track access unit whose PES carries no PTS (a `padding_stream` PES, or a private PES with `PTS_DTS_flags = '00'`) untimed (`Sample::timing` is `None`) wherever it falls, not only ahead of the PID's first stamp: after a stamp it used to repeat the previous unit's time, a time the source never gave it, since an opaque data stream has no frame period to carry a stamp forward with. A PES that carries a PTS keeps it, and no data sample is stamped 0 unless its PES said 0. The TS demux baselines change on data tracks only, in the last dts/pts and the timing hash (#5035).
- `TsMuxStage` emits each PCR-only fill packet before any packet later in time is released, so after a video stall the fills follow stream time instead of arriving bunched behind the audio already flushed (ISO/IEC 13818-1 §2.4.2.2): a fill is keyed at its own time as soon as the fed stream moves past it, rather than when the next PCR-carrying sample arrives, and the muxer holds back only packets past the last fed key. A gap past `max_pcr_fill` is still not filled further and is marked discontinuous, and the audio tail after the last PCR-carrying sample now carries the fills it was owed (#5022).
- `TsMuxStage` opens every time base with a PCR-only packet on the PCR PID, keyed at the base's first sample, so no PES of the base precedes its clock (T-STD timing, §2.4.2; §2.4.3.5 for the flagged case): after a full-stream `Discontinuity` the packet is flagged discontinuous and carries the break's mark for the PCR PID, and at the stream start it is written when the first sample is not on the PCR PID (audio ahead of video); the fill schedule starts from it. A sample with no timing at all is stamped at the stream's running time on the PCR timeline rather than at the origin (#5022).
- `InterleaveStage` gives up on a track only when it stays silent while the other tracks advance more than `InterleaveLimits::max_lead`, not when its samples run that far behind: a multiplex that carries audio about a second behind video (France 2) kept every audio track waiting for, instead of releasing video ahead and leaving the audio behind the PCR already written (#5022).
- `TsMuxStage` re-anchors its time origin at a full-stream `MuxInput::Discontinuity` on the next sample's `dts`, so a break to timestamps below the first origin starts a new advancing time base instead of stamping every PTS and PCR at the old origin (and reporting each as clamped), and makes the PAT/PMT due at the seam, from where they repeat on the new base: a backward break used to leave the next repetition due on the old timeline, with PAT gaps of tens of seconds. When the PCR moves to another PID (video joining an audio-only stream) the PCR-only fills keep their schedule on the new carrier, so the programme clock is never left without a PCR for more than 100 ms (§2.7.2) while the new carrier has not sent its first sample (#5022).
- `TsMuxStage` starts a new time base at `MuxInput::Discontinuity`: it releases the packets held on the old timeline, then forgets the affected tracks' ordering keys and running decode times (the time a sample without a `dts` takes), the latest fed key and (when the PCR track is affected) the PCR fill state. A source that restarts its timestamps after a break used to keep its new samples keyed on the old timeline, so every new frame was followed by PCR-only fills carrying the old timeline's PCR; now each break is one flagged PCR step per PID and is not reported as a backward PCR (#5022).
- `TsMuxStage` documents that it takes its samples in decode order (an `InterleaveStage` in front of it) and never writes a backward PCR silently: a PCR-carrying sample whose PCR would land below the last PCR already emitted carries `discontinuity_indicator` and is reported as a `TimelineRepaired` damage (#5022).
- `InterleaveStage` decides at announcement whether a track can hold the others: a track that is neither audio nor video (subtitles, SCTE-35, opaque data) never holds the other tracks' samples back, even before it sends anything, and a media track whose last sample carried no timing (`Sample::timing` is `None`) stops holding until it sends a timed sample again (#5022).
- `InterleaveStage` gives up on a silent or ended media track once the earliest held sample trails the latest media sample fed by more than the new `InterleaveLimits::max_lead` (`with_max_lead`; presets 3 s Embedded, 7 s Device and Server, 900 s Headend): the track no longer holds the others until it sends again, and the event is a `LimitReached` damage kept apart from the count-limit report, so a silent track costs at most that lead instead of the whole sample limit. The lead is measured from the latest timed media sample since each track's last `Discontinuity`, so a source restart onto an earlier timeline is not taken for a track trailing the old one; a sample with no timing (an SCTE-35 cue on a data track) never takes part in the lead comparison, and a track's running time restarts at a `Discontinuity`, so such a cue sent after a backward break is not held behind the new timeline (#5022).

## [0.35.1] - 2026-12-17
### Changed

- Technically breaking: LL-HLS parts of a reordering video stream fit `PART-TARGET` (RFC 8216bis section 4.4.4.9) when the stream's reorder groups are no longer than its first ones: the segmenter measures the anchor's first reorder groups with its frame grid and, when the longest is longer than the target, states a `PART-TARGET` of that group, so parts end on group boundaries, present one stretch of time and stay within the target (`h264-aac.ts` at a 120 ms target now states 160 ms and cuts 160 ms parts, where they overran 120 ms). No part is cut before the groups are measured. A longer group that comes later (`france2.ts` lengthens its groups from 3 to 8 frames) still ends its part at the group's end, over the target, reported as `PART_TARGET_UNFIT`; cutting inside the group would keep the target but Apple's validator reports such parts as a frame-rate change, a choice left open (#4980). The parts of such streams change.
- Technically breaking: An LL-HLS segment in which the anchor (video) has no time, such as an audio-only tail flushed after the last video, is cut into parts within `PART-TARGET` led by the track whose span the segment states, instead of one part over the whole span; the parts add up to the segment and their cut plans carry that track's own decode times. A part whose first samples add no time (the first after a break) now also takes the next sample that does, so it is no longer withheld until the segment's final part took the whole span (#4983). The parts of such segments change.
- Technically breaking: LL-HLS full segments are no longer re-muxed as one `moof`+`mdat`: a segment is the exact byte concatenation of its parts, so it now carries several `moof` boxes, `mfhd.sequence_number` is consumed by parts only, and the segment's one `styp` rides on the first non-empty part. No sample is lost: a part that would take every buffered anchor sample of a multi-track stream is held until the next anchor sample, so when the segment closes first (keyframe, flush or break) it becomes the final part and carries the trailing samples (audio that lags the last video frame) with anchor time. Every part stays within `PART-TARGET` and the parts add up to the segment's duration (RFC 8216bis section 4.4.4.9, section 3.2); in a multi-track stream a part is published one anchor sample later than before. Output layout, part timing and sequence numbering change for every LL-HLS consumer (#4970).
- Technically breaking: `cpix::plan` takes a required `broadcast_cpix::TrustedTransport` value for every document. CPIX signatures are never verified, so a recorded signature does not replace the caller's transport attestation, and a `PlainValue` key in a document with `DeliveryData` is refused (#4971).
- Technically breaking: CENC encryption requires a caller-supplied IV source. `EncryptConfig::new` takes the `IvGen` as a fourth argument and `IvGen::Counter` carries a `base`; `IvGen` has no default and `EncryptConfig::with_iv` is removed, so a caller supplies exactly one IV choice. Two stages under one key must use disjoint IV spaces, from the caller's CSPRNG or disjoint partitions. Also technically breaking: `CencEncryptStage::resume` is deleted as identical to `new`; a persisted `next_counter` goes in `IvGen::Counter`'s `base` (#4936).
- HLS playlist builders wrap `EXT-X-MAP` in `broadcast_hls::SharedMap`, sharing one init-section value across the segments it applies to (#4938).
- Sequential `Mp4Demux` without a caller read window reads a progressive file one sample at a time, whether or not the caller declared a total length; the pump drains every already-buffered batch per feed and `finish` drains to completion, so fixed chunks deliver the same samples and bytes as a whole-buffer feed. A track whose chunks share bytes or reach back to earlier ones is still read whole: the demuxer records, from the track tables, which samples later samples reach back below and never discards past that floor, and otherwise discards a sample's bytes only once the next sample is known. Fragmented input keeps whole-fragment batches. A 30 MiB progressive capture peaks at 1.7 MB instead of 68.0 MB (3 MB: 0.47 MB instead of 7.8 MB), with fewer allocations per sample (1.47 against 1.51) and 1.08 instead of 3.48 allocated bytes per input byte (#4924).
- Sequential `Mp4Demux` reuses its batch vector across one-sample batches. Sample payloads are still copied out of the forward-only buffer, once each, so a kept sample pins only its own bytes; handing out views of the buffer (#4945) is not done, because a view pins its whole buffer allocation and raised both allocation and retention. The Matroska half of #4945 is also undone.
- `StreamingTsDemux` reuses one resynchroniser packet vector across `feed` calls, processing one TS packet at a time and shrinking the vector afterwards: peak live bytes on the short capture fall from 492,625 to 232,961 (below the 426,498 baseline) while allocation bytes stay below the baseline (#4948).
- Display tracking no longer allocates in the steady state: slice/PPS ids, resolved SPS ids and SEI unescape storage are reused, and the candidate `DisplayInfo` is compared before it is wrapped in `Arc` (#4951).
- `mp4_demux::drive_slice` names its caller-bounded in-memory image `bounded_image`, so the wrapped-signature `bounded_input` guard can tell it from a whole-file API (#4560).
- FLV/RTMP: a track takes frames of its own codec only (a legacy AVC/AAC frame after an E-RTMP sequence start of another codec is a dropped-unit report); a further track of a media type is written as E-RTMP multitrack, and the CLI no longer drops it; MP3 at 11/22/44.1 kHz is written as legacy `SoundFormat` 2 and read back; `FlvDemuxLimits::max_tracks` bounds the tracks a stream announces (a further one is dropped and reported as `TrackDropped`); one `TimestampOffsetNano` per message is applied at the millisecond clock (a repeated one is reported); `MPEG2TSSequenceStart` is reported; AV1 takes its size from the `av1C` sequence header and a non-default track from `videoTrackIdInfoMap`. `flv_publisher_caps`, `flv_ingest_caps` and `flv_reader_caps` are the E-RTMP capabilities a publisher, an ingest and a play client state. Each media type's track 0 is the legacy-carried one (AVC, AAC or MP3) when the stream has one, whatever the announcement order. The `colorInfo` metadata frame maps to and from `TrackSpec::hdr` and the display geometry's colour description (`flv_color_info`); a `colorConfig` the track cannot hold is reported.
- An empty FLV audio tag is the E-RTMP silence message, no longer reported as a dropped unit. `FlvError::UnsupportedCodec` and `NoSupportedTrack` messages no longer say "AVC + AAC only". A VP9 sequence start is read in both the record form and `ffmpeg`'s FullBox form and written in the record form the specification names.
- `ts_demux` is split into a module directory: the demux core, its tests and its limits presets now live in files under `src/ts_demux/` instead of one 20k-line source file. Public paths, docs and behaviour are unchanged (#4574).
- Program Stream AC-3 splitting tracks a read offset into its buffer and compacts once per feed instead of draining the buffer once per frame (one front memmove removed per frame; frame bytes, offsets and damage unchanged).
- TS mux packet interleaving uses a stable deque instead of a sorted vector with mid-inserts and front drains (`ts/h264-aac.ts` bench 362.64 → 336.48 µs, 7.2% faster within noise), and the TS demux computes gap diagnostics lazily and avoids repeated per-access-unit allocations (whole-stream benches 8.7-17.3% faster); output bytes, event order and damage reports are unchanged.
- CENC `cbcs` encryption/decryption and HLS Sample-AES now expand the AES-128 key once per sample or NAL instead of once per crypt run, and CBC decrypt uses the multi-block backend. In the 1 MiB four-subsample benchmark, `cbcs` 1:9 encrypt measured 653 us -> 273 us and decrypt 495 us -> 161 us; `cbcs` 5:5 decrypt 416 us -> 169 us; Sample-AES H.264 NALs measured 48.3 us -> 35.8 us (encrypt). Ciphertext and chain IVs are byte-identical. The 5:5 encrypt and sample-AES decrypt deltas are within the drift shown by the untouched CTR control on this shared host.

### Added

- `stream_throughput` bench: an end-to-end throughput and allocation baseline over every streaming container demuxer and muxer, with per-cell sample-count readback checks, two input lengths per cell, zero-damage assertions, and TSV output. CMAF uses anchor-keyframe cuts, MP4 has an additional windowed read cell, and timing runs with counting disarmed while a separate counted pass reports allocations and peak live bytes.
- VP9 CENC subsample maps under `SubsamplePolicy::Video`: every frame keeps its uncompressed header clear, `cenc` growth block-aligns the protected part, and the superframe index stays clear; `cens`/`cbc1` are refused (#4543).
- Optional `cpix` feature (#4537 part 2): DASH-IF CPIX 2.3 usage rules select one content key per track (same-type filters OR'd, different types AND'd, multiple rules naming the same key OR'd, rules with unrecognised filters unusable per §5.2.13.1; `intendedTrackType` descriptive only). `CpixTrackKey::scheme` stays `None` when the document omits `commonEncryptionScheme`, so the caller chooses the CENC scheme; `plan` takes `Option<&DeliveryKeys>`: `Some(&keys)` for encrypted documents and `None` only for clear `PlainValue`-only documents when the caller has no keys (`plan_from_keys` is unchanged); `CpixDecryptionFailed`/`CpixAmbiguousKey` carry typed causes and KIDs. The result carries the KID, key, scheme, explicit IV, parsed `pssh` boxes (CENC namespace only) and a `KeyMap` for `CencEncryptStage`/`CencDecryptStage`; key-period rules are refused because CENC stages cannot carry rotation.
- `CencEncryptStage` writes AV1 subsample maps for `cenc` and `cbcs` under `SubsamplePolicy::Video`, keeping OBU headers, frame headers, tile-size fields and other metadata clear and protecting only whole 16-byte tile blocks under `cenc` or the whole tile under `cbcs` (AV1 ISOBMFF binding 1.3.0 §4.1, #4659). Callers supply the AV1 walk bounds through `EncryptConfig::with_av1_limits`; AV1 `Video` without them, or `cbcs` outside the binding's 1:9/5:5/10:0 patterns, is refused. `cens` and `cbc1` remain refused under `Video`; an AV1 sample whose tile data cannot be located keeps the whole sample protected and is reported through `take_damage` as Degraded with its own counter.
- `live_join::SyncGate`: the sync-sample gate of an output joined mid-flight (nothing passes before the first video sync sample), shared by multimux's push egress and the DASH-IF Interface-1 producer; `CmafMuxStage::next_decode_time` states where a track's timeline stands (#4882).
- Enhanced RTMP v2 in FLV and RTMP (#4534): `StreamingFlvDemux` reads HEVC, VVC, AV1, VP9, VP8, AVC, Opus, FLAC and AAC `SequenceStart` records, AC-3/E-AC-3/MP3 tracks configured from their first frame, and each multitrack `trackId` as its own track; `FlvMuxStage`, `RtmpMuxStage` and the FLV payload builders write HEVC, VVC, AV1, VP9, VP8, Opus, FLAC, AC-3, E-AC-3 and MP3 as E-RTMP bodies (AVC and AAC keep the Annex E layout). The CLI's `flv` output now carries those codecs; `ffprobe` and `ffmpeg` read the output (`tests/it/eflv_oracle.rs`, `cli_matrix`).
- `MatroskaDemux` reads `V_AV1` tracks (#4884). TS refuses FLAC with `UnsupportedTsCodec` (#4885).
- `FlvDemuxLimits::av1` lets the caller bound the `av1C` sequence-header read; the struct is `#[non_exhaustive]`, so this is additive and `for_profile` fills it from the caller's chosen profile. A skipped OBU is reported as damage.

### Fixed

- An LL-HLS part whose anchor is audio (or any other non-video track) ends at `PART-TARGET` whatever its presentation times say: only video reorders, so an audio unit that presents out of order is damage, and the part no longer runs on to a later presentation boundary (`m6-discontinuity.ts` with its damaged units gave a 576 ms part against 500 ms, #4981).
- An LL-HLS follower's last part, which no leader boundary ends when the stream ends, is cut into parts within the part target instead of taking all the audio that runs on past the leader (#4982).
- An LL-HLS follower track that has no sample in a leader segment starts a new timeline at its next sample, as its `tfdt` already did: a follower of duration-less audio stated the first part after a silent stretch from the last sample before it, a part of 9 to 19 seconds in multimux's split-audio route (#4982).
- No LL-HLS part states `DURATION=0`: a segment's final part whose samples add no time (damaged input whose decode time repeats or steps back after every earlier sample was published in a part) states the anchor's last frame duration, at most `PART-TARGET`, its segment's `EXTINF` includes that frame so the parts still add up, and the part carries a `PART_TIME_REPAIRED` finding (new public constant). The samples stay in the part (#4985).
- An LL-HLS part over the advertised `PART-TARGET` is always reported as `PART_TARGET_UNFIT`: the test compared anchor ticks, and a coarse anchor clock floors the target to whole ticks (a 30 ms target on a 25 Hz track was one 40 ms tick), so such parts passed unreported (#4986).
- The CLI's `ll-hls` playlist states the segmenter's own `PART-TARGET` (raised to a whole number of frames) instead of the configured one, which its parts could exceed (#4970).
- `CencDecryptStage` validates a multi-key `senc` subsample map against the sample length before building per-key shares, so a hostile map with `0xFFFFFFFF` protected runs is rejected without expanding into millions of filler runs; overruns return typed `BufferTooShort` and underruns a distinct uncovered-sample error (#4934).
- `CencDecryptStage` keeps no second copy of a content key: each track stores only the KID, multi-key shares borrow the key, and `KeyMap` entries are boxed `Zeroizing` values, so a BTreeMap node split moves only a pointer and an overwritten mapping drops the old box immediately. The cipher key expansions use the `aes` crate's zeroize feature and one AES context per sample instead of one per subsample (#4937).
- `MatroskaDemux` drops a track whose `CodecPrivate` cannot be parsed instead of failing the whole input: it emits `TrackAbandoned` and a `Damage` naming the same track id, the configuration and the typed cause at once, and never announces or recovers that track (AV1 `av1C`, AVC `avcC`, HEVC `hvcC`, Opus, Vorbis, AAC; #4891). Codecs configured from the first frame (VP8, AC-3, E-AC-3) keep their normal retry: a bad first frame is dropped and reported, a later good frame configures the track, and only a track still unconfigured at EOF is abandoned with the remembered typed cause. A Matroska file whose every track was dropped now ends with `Error::NoMatroskaPlayableTrack` listing each dropped track, its abandonment reason and cause, where it previously returned `Ok` with zero tracks; a declared track with no samples is playable.
- `MatroskaDemux` announces a track whose `CodecPrivate` configured it but that carried no Block at end of input whatever the other tracks did, so a file with an empty track reads back with every declared track (#4890).
- VP9 CENC maps carry clear-only frames (show-existing, tiny frames and the superframe index) into the next clear run instead of dropping them; the per-track stream state is updated by every parsed frame, with no guessed reference sizes (#4543).
- VP9 CENC subsamples keep one-byte show-existing frames wholly clear and seed reference sizes from the SVC layer pattern so superframe headers in SVC vectors get the same map as GPAC (#4543).
- CPIX `ContentProtectionData` now finds a `cenc:pssh` nested at any depth (still requiring the exact `urn:mpeg:cenc:2013` namespace), verified against the published Complex.xml pssh bytes. `plan` takes `Option<&DeliveryKeys>` (`None` only for clear documents), matching the upstream `decrypt_content_key` API. Usage-rule key-period refusal now applies only to rules whose other filters match the track; a non-applicable rotation rule no longer blocks a valid key. `pssh` boxes embedded in `ContentProtectionData` are read with the shared bounded XML reader and CPIX failures use typed errors naming the track or crypto failure instead of a string error or a fabricated all-zero KID.
- TS muxing now uses dvb-si's 10-bit PMT descriptor-loop maximum of 1023 bytes; the merge had used the 12-bit field's 4095-byte maximum. A loop past 1023 is refused by the merge instead of being accepted and then truncated. In practice the 1021-byte PMT `section_length` cap trips first, so no previously valid output changes.
- The 1021-byte PSI `section_length` check now lives in dvb-si's PAT, CAT and PMT serializers; transmux maps the typed error back to the same `BufferCapExceeded` as before.
- `StreamingTsDemux` no longer stamps PTS/DTS 0 on a data-track access unit whose PES carries no timestamp when no earlier PES on its PID did either (a `padding_stream` PES ahead of the first stamped one, or a private PES that is never stamped). There is nothing to derive a time from (ISO/IEC 13818-1 §2.4.2.6), so the sample is now delivered untimed, as a section-carried sample already is. The zero read as a time tens of thousands of seconds before the media on a live channel (broadcast-client #4859). Video and audio tracks are unchanged.

### Documentation

- README and crate-root examples stream a capture in bounded chunks instead of reading it whole into memory.
- README, rustdoc and examples use the `for_profile` preset as it is instead of overriding a bound with `NonZero*::MAX`.

## [0.35.0] - 2026-12-08
### Added

- `MatroskaDemuxConfig::for_profile` (the profile's Matroska `Limits` and a 64 MiB hold on every profile), `with_max_held_bytes` and `with_max_unspaced_hold_bytes`.
- `TsDemuxLimits::max_step_over_bytes`: the most input a silent or sparse non-video PID may hold the PIDs behind it for. `for_profile` gives 1 MiB on Embedded and 4 MiB on Device, Server and Headend (the pre-#4809 per-PID backlog), and `with_max_step_over_bytes` replaces it.

### Changed

- Technically breaking: `StreamingTsHlsSegmenter::new` and `with_start_sequence` take the segment target as `target_duration: Duration` (like `segmenter::Segmenter::new`) instead of whole seconds, so a fractional target is kept; a zero target is refused with `Error::InvalidConfig`.
- Technically breaking: `FlvDemuxLimits`, `InterleaveLimits`, `PsDemuxLimits`, `RtpStreamLimits`, `PendingLimits`, `TsDemuxLimits`, `TsHlsTimings` are `#[non_exhaustive]`. Build each with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `matroska_demux::MatroskaDemuxConfig::new` is removed and `TimelineJumpConfig::new` is crate-private; build them with `for_profile(profile)` and their setters. `TsDemuxLimits` and `RtpStreamLimits` still `Serialize` but no longer `Deserialize`.
- Technically breaking: the positional constructors `TsDemuxLimits::new`, `PsDemuxLimits::new`, `RtpStreamLimits::new` and `FlvDemuxLimits::new` are removed. Build each with its `for_profile(profile)` and a `with_*` setter for every field; `for_profile` and the setters are now `const fn`. Every workspace caller moves in this release.

### Fixed

- A silent or sparse non-video PID declared in a PMT no longer holds the tracks behind it for the whole capture. The step-over is bounded by the new `TsDemuxLimits::max_step_over_bytes`, not by the 64 MiB `max_probe_backlog_bytes` that #4809 raised, so a silent PMT entry holds later tracks for about 22 000 packets again instead of about 357 000 (#4843).

## [0.34.1] - 2026-12-05

### Added

- `TimelineJumpConfig::for_profile(broadcast_core::Profile)` with typed `with_*` setters: every profile carries the 1 s backward and 5 s forward-slack thresholds `transmux` always applied (#4766, #4775).
- Optional `motion-imagery-metadata` feature: `Sample::misb()` is a lazy, typed MISB ST 0601 view of a KLV sample, through the `motion-imagery-metadata` crate. `None` means the sample carries no UAS Datalink Local Set; a packet with its key that cannot be framed yields a `DamageKind::MetadataUninterpreted` report instead of an error, and a bad checksum stays a verdict on the packet. The container paths do not decode payloads unless the caller asks (#4266).
- `for_profile(Profile)` presets and a typed `with_*` setter per field on `TsDemuxLimits`, `PendingLimits`, `TsHlsTimings`, `FlvDemuxLimits`, `InterleaveLimits`, `PsDemuxLimits` and `RtpStreamLimits`. Every preset number is a documented constant; a preset delivers a damaged unit flagged (`UnitLossPolicy::DeliverFlagged`) and dropping it stays the caller's opt-in (#4766).
- `SegmentSummary::duration()` returns the segment's duration as a `Duration` (`None` for a zero timescale), converted exactly from ticks with no float (#4770).
- `DiscontinuityKind::TimelineReanchored` carries a `TimelineStep` (signed ticks plus timescale) and the `DamageKind::TimelineRepaired` report beside it states the same step: its media time range runs from where the timeline stood to where it landed, so `end - start` is the signed step, negative for a step back (#4771).

### Changed

- Copied `nz` and `timescale` test helpers now use `test_harness::values`; the `one_test_helper_home` guard pins the one home (#4794).
- Every media-unit cap accepts real 4K media on every profile, at no profile below its old value: `RtpStreamLimits::max_au_bytes` 64 MiB (was 1/4/4/4 MiB), `PsDemuxLimits::max_unit_bytes` 64 MiB (was 4/16/64/64 MiB), `TsDemuxLimits::max_unattributed_bytes` 64 MiB (was 1/4/4/4 MiB) and `InterleaveLimits::max_held_bytes` 64 MiB (was 4/16/16/16 MiB). Each names `broadcast_core::units::UNIT_BYTES_4K` (#4809).
- `PendingLimits::max_bytes` is 512 MiB on every profile (was 32/128/512/512 MiB) and `PsDemuxLimits::max_total_held_bytes` is 512 MiB (was 16/128/512/512 MiB), the old maxima (#4809).
- `PsDemuxLimits::max_held_bytes` is 64 MiB on Embedded (was 8 MiB), enough to hold one 4K access unit while a track is announced; Device 64 MiB, Server and Headend 256 MiB are unchanged (#4809).
- The FLV demuxer skips a video info/command frame (FrameType 5) before parsing an AVC packet header, so a legal short command frame is no longer reported as a dropped media unit (#4789-review).
- The FLV demuxer reports a truncated AVC or AAC tag body as `DamageKind::MediaUnitDropped` at that tag's offset instead of skipping it silently; non-AVC/non-AAC tags stay out of scope (#4792).
- PMT `ES_info` merging stops at the first malformed inherited descriptor and drops its incomplete tail before appending synthesized descriptors, so the emitted loop is framed correctly and codec-identifying descriptors are no longer swallowed by a declared-but-missing body. The dropped tail is reported through `TsMuxStage::take_damage()` as `DamageKind::MetadataSkipped` (#4789).
- The RTP packetiser sets the marker bit only on the last packet of an AAC access unit, including after a discontinuity: RFC 3640 §3.1's marker is the end of the AU, not RFC 3551 §4.1's generic start-of-talkspurt. A fragmented first AU after a break is no longer discarded by reassemblers (#4781).
- The `transmux` binary sizes its limits with `Profile::Headend` in place of its own constants. Its values are unchanged except the MP4/HEIF caps that were unlimited, which are now the preset's finite numbers (2^24 items, properties and references, 2^30 fragment samples, 2^24 item ranges, a 1 GiB resync scan); the 64 MiB TS PES unit ceiling stays the binary's own (#4766). The binary now keeps up to 16 MiB of top-level `free`, `skip`, `uuid` and file-level `meta` boxes it read (`max_carried_box_bytes` was 0) so a rewrite reproduces them byte-exact instead of dropping them (#4766).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: `TsDemuxLimits::for_profile` accepts real 4K and contribution media on every profile: a per-unit cap is a ceiling, not an allocation, so it is the same on all four. `max_pes_unit_bytes` is 64 MiB everywhere (was Embedded 2 MiB, Device 4 MiB, Server 4 MiB, Headend 4 MiB); `max_probe_backlog_bytes` is 64 MiB everywhere (was 1, 4, 4 and 4 MiB); `max_probe_backlog_total_bytes` is 64 MiB everywhere (was 4, 16, 64 and 64 MiB); `max_pes_total_bytes` holds one unit, Embedded 8 MiB to 64 MiB and Device 32 MiB to 64 MiB. The `transmux` binary's own 64 MiB PES unit ceiling is deleted, since the preset now carries it; its per-PID probe backlog rises from 4 MiB to 64 MiB (#4775).
- Technically breaking: `DiscontinuityKind::TimelineReanchored` is a struct variant `TimelineReanchored { step }`; match it with `{ .. }` (#4771).

### Fixed

- `ts_hls` docs now state that HEVC in MPEG-2 TS segments is outside Apple's authoring spec (`private/specs-verified/hls/apple/hls-authoring-spec.md`, section 1.5) and that `StreamingTsHlsSegmenter` still segments it best-effort, leaving the refusal to the caller (#4837).
- Smooth fragment probes treat a byte run with no `moof` as undetermined rather than clear (#4791).

## [0.34.0] - 2026-12-04
- SCTE 35 `emsg` examples and tests use version 1 with a PeriodStart-relative `presentation_time` (ANSI/SCTE 214-1:2024 §7.7.1(2), §7.7.3, `private/specs-verified/scte/dash/scte-214-1-2024.md`).

### Breaking

- Caller configuration mistakes, stage-misuse conditions, caller caps and a missing CENC key are typed: `Error::InvalidConfig { field, rule }`, `Error::FedAfterFinish`, `Error::InputModeMismatch`, `Error::TrackSetFixed`, `Error::TrackRemovalNotCarried`, the shared `Error::LimitExceeded` and `Error::CencKeyNotFound { track, kid }`. They replace `InvalidInput`/`UnsupportedFeature` strings for target durations, part targets, windows, MTUs, plan bounds, post-finish feeds, input modes, fixed track sets, reorder/pending/PT caps and a missing `default_KID` key. Match the variant, not the text (#4700 R5-2, #4701 item 8).
- The stage conditions formerly returned as `Error::InvalidInput("duplicate track_id")` / `"... no tracks"` / `"too many tracks: elementary PID exceeds 0x1FFF"` are typed: `Error::DuplicateTrack { track }`, `Error::NoTracks` and `Error::PidSpaceExhausted`. Match the variant; the strings are deleted (#4700, #4701 item 8).
- `TsDemuxLimits` has a last field, `damaged_units: UnitLossPolicy`; `TsDemuxLimits::new` keeps its arguments and sets `Drop`, `with_damaged_units` states it. A packet buffered before the PMT and a live packet follow the one policy: under the default `Drop` a unit that lost packets (a continuity gap inside it) or is short of its declared length is dropped and reported for both, so a capture whose units are all damaged (the public `m6-single.ts` E-AC-3 PIDs) announces no track for them; `DeliverFlagged` delivers them (#4717).
- `SampleFlags` has a `damaged` field; its `Debug` text names it only when set, so every existing golden of an undamaged sample is unchanged (#4717).
- `TsDemuxLimits::new` takes three more arguments, and the struct three more fields, all the caller's: `max_programs` (programmes the PAT may name, past which each is reported as `DamageKind::LimitReached` and not followed), `max_es_pids` (elementary PIDs the PMTs may declare, likewise) and `max_pes_total_bytes` (bytes allocated by every PID's in-progress PES buffer together, counted by capacity; past it the PID whose buffer grew loses its unit with a `DiscontinuityKind::BudgetExceeded` and damage, and resynchronises at its next PUSI). The `transmux` binary, `media-doctor` and `multimux` hold 512, 2048 and 64 MiB (audit R9-2, R9-6, #4708).
- `PsDemuxLimits::new` takes two more bounds after `max_held_bytes`: `max_total_held_bytes` (what all streams together hold before announcement, each held sample charged its record as well as its payload; past it the stream that grew the hold is dropped with `TrackDropped`) and `max_streams` (distinct streams tracked; the rest share one skipped stream and are reported as `LimitReached`). The `transmux` CLI and multimux use 512 MiB and 256 (#4708).
- The `ftyp` of every CMAF/fMP4 initialisation segment is major `iso6`, compatible `iso6` (it was `iso5` with `iso5`, `iso6` and `mp41` compatible): the fragments use `default-base-is-moof`, `tfdt` and version 1 `trun`, which `iso5` and `mp41` do not cover (`isobmff::writer::FileType::fragmented`, #4704).
- `cli::Emit` has a required method `rename_side(from, to)`, which moves a file written with `side` to a path (subdirectories allowed); the `transmux` binary's Smooth output places each fragment with it once the quality levels' bitrates are known (R4-1, #4697).
- `TsMuxStage::new` takes a third argument, `max_pcr_fill: Duration`, and `StreamingTsHlsSegmenter::new`/`with_start_sequence` take a last one: the largest gap between two PCR stamps the muxer fills with PCR-only packets. A decode-time jump or sample duration past it is no longer filled (a 2^36-tick jump asked for about 3.6 GB inside one segment); the packet after the gap carries `discontinuity_indicator` (ISO/IEC 13818-1 §2.4.3.5) and `take_damage()` on either type reports a `DamageKind::LimitReached` (#4668). The `transmux` binary uses 10 s.
- `SmoothPackager::stream_bitrates` is replaced by `stream_quality_levels` (the `QualityLevel` each stream states), which the CLI expands the fragment path from.
- `Error::UnannouncedTrack { track }` is the one error for a sample (or `set_start_decode_time`) naming a track the stage was never told about, raised by every segmenter, mux, packetiser and transform stage. It replaces `RebaseUnannouncedTrack`, `InterleaveUnannouncedTrack`, `CencUnannouncedTrack`, `FlvError::UnknownTrack` and the untyped `Error::InvalidInput("... unknown track_id" / "... unannounced track")` strings, which carried no track id.
- `set_start_decode_time` on `Segmenter`, `StreamingTsHlsSegmenter` and `LlHlsSegmenter` is set once per track, before the track's first sample: once the track has taken a sample it returns the new `Error::TrackAlreadyStarted { track }` instead of silently rewinding the clock between segments. `set_start_time` stays a no-op once any track has started (it used to test for pending samples, which a finished segment empties).
- `StreamingTsHlsSegmenter::new` and `with_start_sequence` take a `TsHlsTimings { max_pcr_fill, catch_up_hold }` instead of the bare `max_pcr_fill` `Duration`: the 1 s hold for a cut waiting on lagging audio was a library-chosen constant and is now the caller's. `transmux`'s CLI holds 1 s.
- `FlvDemuxLimits`, `PsDemuxLimits`, `RtpStreamLimits` and `TsDemuxLimits` are no longer `#[non_exhaustive]`: a caller builds them as a literal, as `docs/API-CONVENTIONS.md` says of every `*Limits` value struct.
- `StreamingFlvDemux::new` and `strict` take a `FlvDemuxLimits { amf0, max_resync_bytes }` (a `NonZeroUsize`) in place of `Amf0Limits`, and `with_max_resync_bytes(Option<NonZeroUsize>)` is deleted: the scan behind a damaged header had no bound by default. The `transmux` CLI examines at most 1 MiB per feed (#4648).
- `Severity` gains `Info`. The CMAF checks only some writers follow are `Info`, worded as the validator's reading: `init.cmf2.edit-list`, `media.cmf2.trun-version`, `media.cmf2.sample-duration`, `media.cmf2.sample-size`, `media.cmf2.sample-flags` (were `Error`), `media.styp.missing` and `media.moof.multi-traf` (were `Warning`). `track.tfdt.discontinuity` is an `Error` only for an overlap (14496-12:2026 8.8.12.1) and a `Warning` for a gap. The `init.ftyp.cmaf-segment-brand`, `init.ftyp.cmaf-minor-version` and `media.styp.cmaf-minor-version` checks are removed with `isobmff`'s brand findings. No check cites ISO/IEC 23000-19 any more: the text is not held, and `media.tfhd.default-base-is-moof`, `media.sample.non-sync-first` and `media.tfdt.missing` cite DASH-IF IOP v4.3 and the writers' evidence (`private/specs-verified/de-facto/isobmff/cmaf.md`) (#4548, #4649).
- Follows `isobmff`: `OpusSpecificBox` and `Vp9ConfigurationBox` literals carry the new `trailing` field (#4630).
- `Error` gains `ProtectionNotCarried`; `ProgressiveMuxStage`/`PlanPass`, `TsMuxStage`, `StreamingTsHlsSegmenter`, `MkvMuxStage`, `FlvMuxStage`, `RtmpMuxStage`, `RtpPacketiserStage` and `SmoothSegmenter` refuse a protected track or sample with it instead of writing ciphertext labelled as clear media (`MuxInput::require_clear` is the one check). `TrickPlayStage` no longer clears `Sample::protection` (#4608).
- `video_picture_facts` takes a `&Sample` instead of its bytes, so a protected sample is read only where its subsample map leaves bytes in the clear. `TrackSpec` gains `unrecognised_protection`; the `Error` enum gains `UnrecognisedProtectionScheme`; `AbandonReason` gains `ContentEncrypted` (#4599).
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `TrackId` (and `ir::TrackId`, with its conversions to and from the box layer's) is deleted: use `broadcast_core::ids::TrackId`. A demuxer that runs out of track ids reports it (`FieldOverflow` from the TS and FLV demuxers, a `TrackDropped` damage report from the PS demuxer) instead of wrapping. `RebaseStage::on_deadline` returns the release failure it used to drop.
- `PsDemuxLimits::new` takes `fallback_frame_duration` (90 kHz ticks) for a video frame whose spacing cannot be measured; the 3600 default is gone (#4583).
- `RtpStreamLimits::new` takes `max_track_wall_skew` (a `Duration`); the one-hour bound is the caller's (#4583).
- `RtpPacketiserStage::new(mtu)` takes the payload budget; `with_mtu`, `Default` for the stage and `DEFAULT_MTU` are removed (#4583).
- `rtp::sdp_media` returns a `broadcast_common::sdp::SdpMedia` and `rtp_sdp::{sdp_track, first_encoding_name, attribute_of_payload}` take one, instead of an `sdp_types::Media`; the crate no longer depends on `sdp-types` (a release of it is not a release of this crate).
- `DashPackager` has no `Default`: `DashPackager::new(min_buffer_time)` takes `MPD@minBufferTime`, and the `min_buffer_time` field is public; `LlDashPackager::new` takes it too (after `latency_target`). The packager wrote 2 s into every MPD before; callers passing 2 s render the same bytes (#4560).
- `ps_demux::{MAX_PES_BYTES, PsLimits}` are no longer re-exported; use `mpeg_ps::{MAX_PES_BYTES, PsLimits}` (#4560).
- `Repackage` and `RepackageOutput` (the whole-buffer `run`/`run_transformed` driver) are removed from the public API and live in `test-harness` as `test_harness::repackage`; the public form is the stage chain (`Mp4Demux`, `MuxChain`, `Segmenter`). `mux_stage::Passthrough` (crate-private) moved with it (#4560).
- The root no longer re-exports `CencScheme`, `KlvItem`, the `rtcp` module and its types, `SMOOTH_TIMESCALE` or `SMOOTH_DEFAULT_TIMESCALE`, nor `cenc_decrypt::CencScheme`; import them from `broadcast_core`, `broadcast_common::klv`, `rtp_packet::rtcp` and `broadcast_smooth` (#4560).
- `timeline::TimelineJumpConfig::new(backward, forward_slack)` replaces `Default`, `with_backward`, `with_forward_slack`, `DEFAULT_JUMP_BACKWARD` and `DEFAULT_JUMP_FORWARD_SLACK`; the caller supplies both thresholds (#4560).
- RTMP/FLV limits are the caller's: `StreamingFlvDemux::new(Amf0Limits)` and `strict(Amf0Limits)` (no `Default`), `RtmpMuxStage::new(ChunkLimits)` and `with_chunk_size(size, ChunkLimits)` (no `Default`; the chunk and message ceilings are the peer's), and `on_metadata_body`'s `source` carries its `Amf0Limits`. The `cli` binary holds its own values.
- `SampleProtection` gained `keyed_entry` (the keyed IVs and subsamples of a multi-key `seig` group, `Option<Arc<MultiKeySampleInfo>>`); a literal needs the field. `Error::CencKeyNotFound { track, kid }` is new (#4318).
- `CencDecryptStage` no longer refuses a sample that names a `seig` group with `KeyRotationNotCarried`: it decrypts it (see Added), and a sample whose key the set lacks is `CencKeyNotFound` naming the KID (#4318).
- `CodecConfig::Vp8` gained `config` (the `vpcC` record, `isobmff::vp9::Vp9ConfigurationBox`); a literal or exhaustive pattern needs the field. The WebM demuxer fills it with `matroska_demux::webm_vpcc()` (profile 0, 8-bit 4:2:0, level and colour unspecified). The IR `Debug` of a VP8 track changes with it, so the `vp8-opus.webm` hash in `sweep_output_golden` is re-pinned (`0x44663f064ecc766b` to `0xc16795161aa8e4d4`); no sample byte, timestamp or flag moved, and every other fixture hash is unchanged.
- `TsMuxStage` (and the TS HLS, `cli` TS outputs through it) now fails with the new `Error::UnsupportedTsCodec { codec, reason }` instead of `Error::InvalidInput` when no announced track is carriable and one is AV1, Opus or VP9.
- `SampleProtection` gained `key_group` (the `seig` entry naming a rotated key, IV width and pattern); a literal needs the field. `Error::KeyRotationNotCarried { track, stage }` is new.
- `ps_demux::MAX_PES_BYTES` is re-exported beside `PsLimits`, which is now built as a literal (`mpeg_ps::PsLimits` has no `new`/`Default`) (#4489).
- `mux_stage::InterleaveStage` is the one sample interleave (#4423). `cli::Reorder` and `CliError::InterleaveBufferFull` are deleted: the CLI puts the stage in front of its muxer and holds 65,536 samples and 16 MiB as its own limits; when a limit is reached the earliest held sample is released out of order and reported through `take_damage`/`degraded_releases` (the CLI prints one warning at the end) instead of failing the run. `FlvMuxStage` and `RtmpMuxStage` no longer reorder: they write samples in the order they are fed, so input must already be in decode order across tracks (put an `InterleaveStage` in front); `MuxInput::Flush` is a no-op for them. `Error::InterleaveUnannouncedTrack` is added.
- `SpliceTrack::samples` (a `Vec<SpliceSample>`, about 40 bytes a sample) is replaced by a run-length index: `sample_count`, `sample`, `first_sample`, `last_sample`, `samples()` (regenerated), `duration_before`, `index_at_duration` and `run_count`. A constant-rate track is one run and a video track about two runs per sync sample, so two million samples hold about 4 MB live instead of 134 MB. A sample's `pts` is `None` where the index cannot state it exactly (a video track keeps it at the first sample of each run, which includes every sync sample, the only place the planner reads it); plans are unchanged (#4360).
- The CLI core streams (#4354): `cli::Emit` (the output sink), `cli::run_seekable`, `cli::run_forward` and `cli::run_seekable_with(reader, container, total_len, opts, emit, transform, hold_limit)` are public; the whole-input, whole-output `cli::run_bytes`, `cli::run_bytes_with` and `cli::Output` are deleted and live on as test bridges in `test-harness` (`cli_run`). A `bounded_input` guard bans the names from production source.
- `TsDemuxLimits::new` takes a fifth argument, `max_degraded_events`, and `StreamingTsDemux::with_max_degraded_events` is deleted: the cap on queued `InputDegraded` events is a required field, never unbounded (#4378). The `transmux` binary and `media-doctor` hold 1,048,576.
- The un-cut hold of every segmenter is the caller's (#4379): `segmenter::PendingLimits { max_samples, max_bytes }` (no `Default`) is a required last argument of `Segmenter::new`, `StreamingTsHlsSegmenter::new`/`with_start_sequence`, `LlHlsSegmenter::with_part_target`/`with_part_target_at`, `LlSegmenter::new`, `SmoothSegmenter::new` and `Repackage::new`; `segmenter::MAX_PENDING_SAMPLES_PER_TRACK` is deleted. The bound now covers coded bytes as well as samples; a track with an empty buffer always accepts one sample. The `transmux` binary holds 7200 samples and 512 MiB as `CLI_PENDING_LIMITS`.
- `Repackage::trim(start, end, max_hold_bytes)` takes the cap on the window's hold; `Repackage::window_hold` and the unbounded default are removed (#4378).
- The hostile-input caps of the MP4 paths are the caller's (#4377): `Mp4DemuxConfig::new(limits)` replaces its `Default`; `CmafMuxStage::new`, `ProgressiveMuxStage::new` and `PlanPass::new` take an `isobmff::Limits`; `SegmentDemux::new(init, limits)` and `Repackage::new(duration, limits)` take one; `CencDecryptStage::new(keys, max_pending_bytes)` replaces `with_max_pending_bytes`. `build_init_segment` takes none (nothing is buffered). The `transmux` binary holds today's values as `ISOBMFF_LIMITS`.
- `display_track::SpsTracker::observe_nals` observes a NAL list directly; the in-band display tagger no longer rewrites every AVC/HEVC sample into Annex B, and the Matroska demuxer shares a 4-byte-length Block's bytes instead of copying them (#4352).
- `MatroskaDemuxConfig::new(limits)` replaces its `Default`: the `broadcast-matroska` caps are the caller's (`transmux::cli` states its own documented defaults) (#4385).
- `TsDemuxLimits::max_pes_unit_bytes` is a `NonZeroUsize`, not an `Option`: there is no "no ceiling" value, the caller states one (`NonZeroUsize::MAX` is the explicit way to hold a unit without one). `StreamingTsDemux::max_pes_unit_bytes` returns the `NonZeroUsize`. The stuck-head step-over window is no longer a fixed 4 MiB of input: it is the packets the caller's `max_probe_backlog_bytes` spans (#4378).
- `Mp4DemuxConfig` has no `Default` and no `with_limits`: `Mp4DemuxConfig::new(limits)` takes the hostile-input caps, so none is chosen for the caller (#4378).
- `MatroskaDemuxConfig::new(limits, max_held_bytes, max_unspaced_hold_bytes)` takes a third bound: the most bytes of Blocks all tracks together may hold while no spacing between Blocks is known. It replaces the per-track `max_element_bytes` hold, which let 256 tracks hold 256 times the element cap (#4340).
- Held-output limits are required arguments, none defaults to unbounded: `MuxChain::new(transform, expected, hold_limit)` (`hold_limit` is gone; every held item now counts, not only samples), `TranscodeStage::new(.., pending_limit)` (`pending_limit` is gone), `Repackage::run_transformed(fmp4, transform, hold_limit)` and `cli::run_bytes_with(input, opts, transform, hold_limit)` (#4379).
- `TsMuxStage::new(psi_interval, held_limit_bytes)`: the most it holds back while the PCR track has produced nothing is the caller's; past it the oldest packets are written without a PCR instead of the hold growing until `finish` (#4361).
- `SegmentSummaryLog::new()` and the `Default` of `SegmentSummaryLog` and `LogCapacity` are gone: the capacity is always the caller's (`SegmentSummaryLog::with_capacity`), and `LlSegmenter::new` takes the `LogCapacity` of its log (`with_log_capacity` is gone). A windowed log now also drops the period boundaries older than its oldest kept segment (#4359).
- `rtp::depacketise_klv` returns `rtp_packet::payload::Reassembly<Vec<u8>>` (the units and a damage report) instead of a bare `Vec` (#4482). The RTP stream depacketiser reports an H.264 access unit discarded for an unsupported packet type as `RtpLossEvent::DamagedAccessUnit` (#4481).
- `Error::LimitExceeded` is the shared `broadcast_core::error::LimitExceeded { what, limit, value }` (`#[from]`) instead of its own `{ what, limit }`.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it; `UnsupportedVersion::found` is `u32`.
- `RtpStreamLimits::max_loss_events: NonZeroUsize` (a fourth `RtpStreamLimits::new` argument): past it the oldest pending loss signal is discarded and counted in `dropped_loss_events` (#4345).
- `RtpStreamDepacketiser::new(tracks, limits)` takes the caller's `RtpStreamLimits` (`max_au_bytes`, `max_reorder_window`, `reorder_depth`, `max_loss_events`; no default): the 4 MiB access-unit cap and the 256-unit reorder window were library constants, and `DEFAULT_REORDER_DEPTH` is removed (a track without `with_reorder_depth` takes `RtpStreamLimits::reorder_depth`). `TrackAligner::new(tracks, max_held_samples)` takes the hold bound that was a 256-sample constant (#4378).
- `StreamingTsDemux::new(limits)` takes the caller's `TsDemuxLimits` (`max_pes_unit_bytes`, `max_probe_backlog_bytes`, `max_probe_backlog_total_bytes`, `max_unattributed_bytes`; no default, `None` PES ceiling only by saying so); `Default for StreamingTsDemux` and `StreamingTsDemux::with_max_pes_unit_bytes` are removed. The 4 MiB per-PID probe backlog and 4 MiB unattributed buffer were library constants; the CLI keeps them, with a 64 MiB total (#4338, #4378).
- `MatroskaDemuxConfig` has no `Default`: `MatroskaDemuxConfig::new(max_held_bytes)` takes the caller's bound on Blocks held while an earlier-declared track has not been announced (#4339).
- `CaptionDetector::observe(sample_data, findings)` adds the caption SEI structures it could not parse in that sample to the caller's `findings`; the detector keeps none, and `CaptionDetector::take_findings` is removed (#4346).
- `StreamingPsDemux::new` takes the caller's `PsDemuxLimits` (`with_limits` and `Default` are removed), and `PsDemuxLimits` has no default: `PsDemuxLimits::new(max_probe_bytes, max_held_samples, max_held_bytes, max_unit_bytes, scanner)` takes every bound. `max_held_bytes` and `max_unit_bytes` are new; the 64 MiB access-unit cap is now `max_unit_bytes`. `ps_demux::PsLimits` re-exports the scanner bounds (#4334, #4335, #4336, #4337).
- `flv` keeps only the IR bridge: the FLV tag-body syntax (typed video and
  audio tag headers, `read_si24`, `OnMetadata`/`parse_on_metadata`) is now
  `rtmp_runtime::flv`'s (issue #4237). `transmux::on_metadata_body` takes the
  source's script tag and stated file size as well
  (`tracks, duration, source, file_size`), and `StreamingFlvDemux::on_metadata`
  returns `rtmp_runtime::flv::OnMetadata`.
- The MP4 demuxer reports a fragment's `traf` for a track its init never
  declared as one `DemuxEvent::Damage` (`MediaUnitDropped`, `Degraded`, located
  at the track) per fragment per track, from `isobmff`'s new
  `Warning::UndeclaredTrack`. Previously the samples were dropped silently.
- `DemuxEvent::Damage(broadcast_core::damage::Damage)`: every skip the
  streaming demuxers tolerate reaches the caller as the workspace's one
  damage report (see `broadcast_core::damage` and
  `docs/API-CONVENTIONS.md`). `InputDegradation::to_damage` converts the
  existing degradation vocabulary into it. The TS demuxer now also reports
  the PES units it used to drop without a word (a unit whose header does not
  parse, a unit lost to a continuity gap, a bounded unit cut short at end of
  input) and the access units dropped by the caller's PES unit limit, with
  their byte range, track and media time.
- Every streaming demuxer takes a `DamagePolicy`
  (`with_damage_policy`): `Disposition::Fail` stops the run with `Error::Damage`
  (`FlvError::Damage` for the FLV stage) carrying the same report, and the
  default reports everything and fails on nothing. The FLV, Program Stream and
  Matroska demuxers now publish `DemuxEvent::Damage` beside their existing
  finding channels: a dropped FLV tag or damaged span, an unparsable PES or a
  resynchronised Program Stream pack, a Matroska reader warning (its `Warning`
  converts into a `Damage`), a Block whose NAL lengths do not fit, and a track
  dropped at end of input. `StreamingPsDemux` also reports the bytes an input
  leaves incomplete at end of stream as a truncation instead of dropping them
  silently.
- **Breaking:** `transmux::dovi_descriptor` and the root re-export `DoviVideoStreamDescriptor` are removed; the descriptor is `dvb_si::descriptors::dovi_video_stream::DoviVideoStreamDescriptor`, whose `parse`/`try_to_bytes` take and give the whole `descriptor()` (tag and length included) and whose `find`/`is_registered` replace `find_video_stream_descriptor`/`has_registration_descriptor` (`video_stream_descriptor_bytes` is `try_to_bytes`). The raw descriptor-loop walks in the TS demuxer and muxer are `mpeg_ts::descriptor_loop::RawDescriptorLoop` (#4238).
- The MISB ST 0601 decoder is gone from this crate, together with its
  `motion-imagery-metadata` feature. The `klv` module (the UAS Datalink Local
  Set type, its item type, the Universal Label and tag constants, the checksum
  and the BER-OID key codec) and its crate-root re-exports, the ST 0601 payload
  plug-in and the typed item-value accessor on the item type are removed.
  ST 0601 now comes from the third-party `misb` crate alone (the framing and
  the local-set decode), reached through `media-doctor`'s plugin for the
  read-out; the workspace keeps no ST 0601 code. KLV-over-RTP
  (`packetise_klv`/`depacketise_klv`, RFC 6597) and `Error::Klv` are
  unchanged.
- `live_join::RapKind` moves to `broadcast_bitstream::RapKind` (with its
  classifier `rap_kind_of_access_unit`, the SEI fields `AvcRecoveryPoint` and
  `is_leading_picture`); it is no longer re-exported here.
  `RapKind::RecoveryPoint` becomes a tuple variant holding that `AvcRecoveryPoint`
  rather than inline fields.
- `sample_aes::ExtXKey`, `sample_aes::HlsEncryptionMethod` and
  `sample_aes::format_iv` are removed. The `#EXT-X-KEY` tag is HLS playlist
  syntax, so `broadcast-hls` renders it (`MediaKey`, i.e. `SessionKey`, and
  its `to_tag_line`/`parse`); the AES encryption and the IV derivation
  (`iv_from_sequence_number`) stay here.
- An MP3 track's `TrackSpec::padding` is now the LAME tag's own encoder delay
  and padding, not a mapping that folded the MP3 decoder's 529-sample warm-up
  into it: the fixture is 576/960, where it was 1105/431. A decoder
  implementation declares its intrinsic delay through `broadcast-codec`, so a
  provider that compensates and one that does not both trim correctly.
- The codec-seam conversions carry a track's decoder pre-roll both ways
  (`TrackSpec::pre_roll` <-> `CodecParameters::pre_roll`), and
  `TranscodeStage` tells its decoder about a `MuxInput::Discontinuity` so the
  seam can drop the settling output after a splice.
- Every non-ISOBMFF demuxer is best-effort by default: a damaged input plays
  as far as it can. `StreamingFlvDemux` no longer returns `BadSignature` /
  `HeaderTooLarge` / `Header` when a tag chain survives a damaged header, and a
  backwards timestamp or too-large span is re-anchored with a
  `DemuxEvent::DamagedSpan` finding. A truncated FLV tail is reported, not
  silently dropped. `StreamingPsDemux` re-anchors every elementary-stream
  splitter after a scanner resync (so the timeline stays monotonic) and
  `MatroskaDemux` reports (instead of failing) a corrupt `TrackEntry`, a
  Block outside a Cluster, an oversized element, a bad `Cluster/Timestamp`
  and a Block whose NAL lengths do not fit. A `MatroskaDemux` track whose
  known codec config is corrupt is `TrackAbandoned` when another track
  survives, and a damaged gapless element (`CodecDelay`, `SeekPreRoll`,
  `DiscardPadding`) costs that field, reported, rather than the track. See
  `docs/demux-damage-matrix.md`.
- The MPEG-2 video sequence layer moved to `broadcast-bitstream`:
  `transmux::{mpeg_legacy, h262}` are deleted with `Mpeg2SeqHeader`,
  `SEQUENCE_HEADER_CODE`, `SequenceHeaderGeometry` and
  `SequenceDisplayExtension`. Import `Mpeg2SeqHeader` and
  `SEQUENCE_HEADER_CODE` from `broadcast_bitstream::mpeg2`, and the sequence
  walk (`find_sequence_header`, `parse_sequence_at`,
  `picture_user_data_payloads`, `afd_from_mpeg2_user_data`) and the geometry
  types from `broadcast_bitstream::h262` (feature `mpeg2`).
  `Mpeg2SeqHeader` keeps private fields with `width()`/`height()` accessors,
  and the geometry types with accessors. `DisplayGeometry::from_mpeg2_es`
  stays, and `DisplayGeometry::from_mpeg2_sequence` takes the moved type in
  place of the deleted `SequenceHeaderGeometry::to_display_geometry`.
- AFD and bar data moved to `broadcast-bitstream`: `transmux::user_data` is
  deleted. Import `AfdSignal`, `PictureUserData`, the T.35 / GA94 constants
  and the `afd_from_t35_payload` / `bar_data_from_t35_payload` /
  `bar_data_from_ga94_payload` decoders from `broadcast_bitstream::user_data`
  (`AfdSignal` and `PictureUserData` are also at the crate root).
  `PictureUserData` keeps private fields with `afd()` / `bar_data()`
  accessors and a `new` constructor. `UserDataCarriage`, `ActiveFormat` and
  the display trackers stay.
- The MPEG audio frame-header parsers moved to `broadcast-bitstream`:
  `transmux::mpeg_legacy::{MpegAudioLayer, MpegAudioFrameHeader}` and the
  `MPEG_AUDIO_SYNCWORD` / `MpegAudioLayer` root re-exports are deleted. Import
  `MpegAudioLayer`, `MpegAudioFrameHeader`, `MpegAudioVersion` and
  `MPEG_AUDIO_SYNCWORD` from `broadcast_bitstream` (feature `mpeg-audio`).
  `MpegAudioFrameHeader` keeps private fields with accessors
  (`hdr.frame_length` -> `hdr.frame_length()`), and `version()` names the MPEG
  version the header already carried.
- The H.264 slice-header layer moved to `broadcast-bitstream`: `transmux::slice_header` is deleted, and so is every root re-export of its items (`AvcSliceHeader`, `AvcSlicePps`, `AvcPicture`, `AvcFieldInfo`, `AvcParamSets`, `decode_avc_slice_pps`, `parse_avc_slice_header`). Import them from `broadcast_bitstream::slice_header`. Fields are private with accessors (`field_pic_flag` -> `field_pic_flag()`), and `AvcSlicePps` gains a constructor.
- The coded interlace fact types moved to `broadcast_bitstream::interlace`: the crate root no longer re-exports `VideoScan`, `PicStruct`, `SourceScanType` or `PictureFacts`. `video_scan`, `video_picture_facts` and `CodecConfig::video_scan` stay, built on the moved decoders. `PictureFacts` fields are private with accessors (`field_pic` -> `field_pic()`).
- The HDR10+ model moved to `broadcast_bitstream::hdr10plus`: `transmux::hdr10plus` and every root re-export of its items (`Hdr10PlusMetadata`, `WindowRegion`, `ColorVolumeTransform`, `PeakLuminanceTable`, `BezierToneMapping`, `DistributionPoint`, `AdditionalWindow`, `OverlapProcessOption`) are deleted. Fields are private: `Hdr10PlusMetadata::new` plus `with_*` setters and accessors, `WindowRegion::builder()`, and `new` constructors on the smaller types.
- The HDR10 static metadata moved to `broadcast_bitstream::hdr`: `transmux::hdr` and `HdrStaticMetadata` are deleted, and `transmux::hdr::HEVC_PREFIX_SEI_NUT` is now `broadcast_bitstream::nal::HEVC_PREFIX_SEI_NUT`. `HdrStaticMetadata` keeps private fields with `mastering_display()`/`content_light_level()` accessors and a constructor.
- The ISOBMFF codec-config glue moved to `broadcast-bitstream`: `transmux::{nalu_ext, codec_config_ext}` are deleted with `AvcSpsCodecInfo`, `HevcNalUnitCodecInfo`, `HevcRecordCodecInfo`, `VvcRecordCodecInfo` and `avc_config_from_sps_pps`. Import them from `broadcast_bitstream::{nalu_ext, codec_config_ext}` and `broadcast_bitstream::avc_config_from_sps_pps`. `EsdsBoxCodecInfo` moved on with the audio parsers to `broadcast_bitstream::codec_config_ext`.
- The audio bitstream parsers moved to `broadcast-bitstream`: `transmux::{aac_asc, ac3_syncframe, dts_core, mhas}` are deleted, and so is every root re-export of their items (`AudioSpecificConfig`, `AudioObjectType`, `SamplingFrequencyIndex`, `ChannelConfiguration`, `HeAacProfile`, `HeAacSignaling`, `AdtsHeader`, `parse_adts_header`, `build_adts_header`, `Ac3SyncframeInfo`, `Ec3SyncframeInfo`). Import them from `broadcast_bitstream::{aac_asc, ac3_syncframe, dts_core, mhas}` (features `aac`, `ac3`, `dts`, `mpegh`). Fields are private with accessors throughout (`adts.frame_length` -> `adts.frame_length()`, `info.strmtyp` -> `info.strmtyp()`), `Ec3SplitFrame`/`DtsCoreFrame` gain constructors and accessors, and `Ec3SyncframeInfo::with_bsmod` replaces mutating the field. `Ec3SyncframeInfo::parse_at`/`Ac3SyncframeInfo::parse_at`/`DtsCoreFrameInfo::parse_at` are public, and `ac3_crc16`/`eac3_frame_crc_ok` are the shared CRC helpers. The parsers build without `isobmff`; `into_dac3`/`into_dec3`/`into_ddts` and `ec3_specific_box_from_syncframes` need it.
- The sequence parameter set layer moved to `broadcast-bitstream`: `transmux::sps` is deleted, and so is every root re-export of its items (`AvcSpsInfo`, `HevcSpsInfo`, `VvcSpsInfo`, `AvcVuiTiming`, `HevcVuiTiming`, `HevcVpsTiming`, `AvcSliceSps`, `AvcPicTimingLayout`, `AvcReorderDepth`, `HevcInterlaceSps`, `decode_avc_sps`, `decode_hevc_sps`, `decode_vvc_sps`, `decode_avc_vui_timing`, `decode_hevc_vui_timing`, `decode_hevc_vps_timing`, `decode_avc_reorder_depth`, `decode_avc_slice_sps`, `decode_hevc_interlace_sps`, `decode_hevc_display_facts`, `decode_avc_display_facts`, `rfc6381_avc1`, `rfc6381_hvc1`, `rfc6381_vvc1`, `rfc6381_mp4a`). Import them from `broadcast_bitstream::sps` / `broadcast_bitstream::rfc6381`. The SPS fact types keep private fields with accessor methods and are `#[non_exhaustive]`, so `info.width` is `info.width()` and a struct literal becomes a constructor (`HevcSpsInfo::from_record`, `HevcVuiTiming::new`, `HevcVpsTiming::new`, `HevcInterlaceSps::new`, `AvcPicTimingLayout::new`); `DisplayFacts` is now the public `SpsDisplayFacts` with accessors. `is_high_profile` and `decode_ptl` are public there.
- The coded picture facts moved to `broadcast-bitstream`'s `facts` module: `transmux::ir` and the crate root no longer re-export `AspectRatioIdc`, `SampleAspectRatio`, `PictureRect`, `VideoFormat`, `ColourPrimaries`, `TransferCharacteristics`, `MatrixCoefficients`, `ColourDescription`, `VideoSignalType`, `ActiveFormatDescription`, `BarData` or `EXTENDED_SAR_IDC`. They gain private fields and accessor methods (`width` -> `width()`, `primaries` -> `primaries()`, and so on) and `BarData`/`ColourDescription`/`VideoSignalType` gain constructors. `DisplayGeometry`, `DisplayInfo`, `DisplayChangeSet`, `ActiveFormat`, `AfdPersistence` and the `INFERRED_*` constants stay.
- The codec bitstream layer moved to `broadcast-bitstream`: `transmux::{bitreader, rbsp, nal, annexb, au}` and every root re-export of their items are deleted. Import `NalCodec`, `nal_unit_type`, `is_keyframe_nal`, `access_unit_is_idr`/`_is_keyframe`/`_is_rap`, `caption_cc_data`, `iter_annexb_nals`, `iter_length_prefixed_nals`/`_with`, `annexb_to_length_prefixed`, `length_prefixed_to_annexb`, `normalise_nal_length_size`, `NAL_LENGTH_SIZE*` and `AccessUnitSplitter`/`split_access_units` from `broadcast_bitstream`. `avc_sps_dimensions` and `avc_access_unit_dimensions` stay here (as do the SPS decoders they call). `AccessUnitSplitter::new` no longer imposes a library-chosen 64 MiB bound: `StreamingPsDemux` passes that value explicitly through `with_max_open_nal_bytes`. `Error` gains `Bitstream` for a bitstream error with no direct counterpart; `BufferTooShort`, `InvalidValue`, `FieldOverflow` and `InvalidInput` keep their variants.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `StreamingTsDemux` no longer caps one PID's in-progress PES at a library-chosen 4 MiB (`MAX_PES_BUFFER_BYTES` is gone). The cap is the caller's: `with_max_pes_unit_bytes(Option<NonZeroUsize>)` sets it, and the default is unlimited, so a legitimate access unit larger than 4 MiB (a high-bitrate intra frame) is delivered whole. A caller that treats its input as hostile (network ingest) sets the old bound explicitly and still gets the `DiscontinuityKind::BudgetExceeded` event for a unit above it.
- `rtmp-runtime`, `rtp-packet`, `mpeg-ps`, `broadcast-matroska`, `broadcast-hls` and `cc-data` are no longer unconditional dependencies: each now backs one feature (`flv`, `rtp`, `ps`, `matroska`, `hls`, `captions`) that gates the modules using it, and all six are on by default, so the default build is unchanged. A `default-features = false` build keeps the IR and the MP4/TS paths only:
  - `flv`: `flv`, `flv_stream`, `rtmp` and their re-exports (`FlvMuxStage`, `StreamingFlvDemux`, `RtmpMuxStage`, the FLV payload helpers).
  - `rtp`: `rtp_align`, `rtp_stream`, `rtp_dts`, the `rtcp` re-export and the RTP wire items inside `rtp` (`RtpPacket`, `RtpPacketiserStage`, the packetise/depacketise functions, `Mp2tPacketiser`). `rtp` also keeps the payload-format types and clock constants the IR, the TS path and the SDP parsing use.
  - `ps`: `ps_demux` and `StreamingPsDemux`/`PsDemuxLimits`.
  - `matroska`: `matroska_demux` and `mkv_mux` (`MatroskaDemux`, `MkvMuxStage`, `IR_TIMESCALE`).
  - `hls`: `ll_hls`, `ts_hls`, `media::HlsPackager` and the HLS `INSTREAM-ID` half of `caption_detect`. `sample-aes` now implies it.
  - `captions`: `caption_detect` (`CaptionDetector`, `DetectedCaption`, `declared_caption_services`).
  `Error` variants that wrap a gated crate's error (`Ps`, `Matroska`, `HlsAttrValue`) are gated with it. `dvb-si` stays an unconditional dependency: the TS mux and demux parse and build PAT/PMT and the MPEG-H 3D audio descriptor through it, and `TrackSpec::audio_metadata` reads its ES-info descriptors.
- The whole-input repackaging helpers are deleted: `Repackage::run_media`, `repackage::{select_tracks, select_tracks_by, trim}`, `Media::anchor_duration` and `PlanPass::for_media`. Callers that held a `Media` use the streaming `Repackage::run` and the mux/segmenter stages; tests collect through `test_harness::collect` (which now owns the track-selection, window and plan helpers).
- The whole-input IR types `Media` and `Track` are deleted, with `mux_stage::drive_media` and their re-exports. A demux emits `DemuxEvent`s (a track spec plus samples) and every mux/segmenter/transform stage consumes them one sample at a time; tests collect through `test_harness::collect::{Collected, CollectedTrack, drive}`.
- `SplicePlan::concat` and `SplicePlan::insert` take a payload-free `SpliceIndex` (built one `DemuxEvent` or sample timing at a time with `SpliceIndexBuilder`) instead of whole-track slices; they read only timing and flags.
- `SmoothOrigin::from_tracks` takes an iterator of `(Timescale, &[Sample])`, and `SmoothPackager::package_track_fragment` takes a `&TrackSpec` and `&[Sample]` instead of a whole `Track`.
- `TsDemux`, `FlvDemux`, `RtmpDemux` and `RtpDepacketiser` (and their
  `Unpackage` impls) are deleted: `StreamingTsDemux`, `StreamingFlvDemux` and
  `RtpStreamDepacketiser` are the only demuxers, and RTMP ingest is
  `rtmp-runtime`'s session engine feeding `StreamingFlvDemux`. `RtpInput`,
  `RtpInputStream`, `RtpTimingWarning` and `MAX_TIMING_WARNINGS` go with them.
  Each deleted demuxer's output is pinned by a per-container baseline
  (`fixtures/{ts,flv,rtmp}/demux-baseline.txt`, plus the private TS corpus)
  that the streaming stages reproduce fed in 1-byte, one-packet/natural and
  64 KiB chunks. `test_harness::collect` gained `media_from_ts`,
  `media_from_flv`, `media_from_rtmp` and `media_from_rtp` for tests that need
  a whole `Media`.
- `WebmDemux` and its `Unpackage` impl are deleted; `MatroskaDemux` is the one
  Matroska/WebM demuxer (a `Stage`, like `Mp4Demux` and `StreamingPsDemux`).
  `--max-whole-input-bytes` and `CliError::WholeInputTooLarge` are deleted.
- `PsDemux` and its `Unpackage` impl are deleted; `StreamingPsDemux` is the one
  Program Stream demuxer. The CLI streams a PS input like every other
  container, and `media-plane` / `multimux` stream PS files with no size cap.
- `StreamingFlvDemux::finish` returns `Result<(), FlvError>`: a live source logs the error and keeps ingesting, a file tool returns it. `StreamingFlvDemux::last_walk_was_truncated` is renamed `ended_inside_a_tag` (a tail cut inside a tag after at least one complete tag is still not an error, only observable), and `DemuxEvent` gained the non-exhaustive `DamagedSpan` variant.
- `cli::Opts` gained `data_identity: DataIdentityMap` (construct with `..Opts::default()`); `cli::Args` gained `--data-identity`. CMAF output of an input longer than `--segment-duration` now has several fragments rather than one.
- `Error::RepackageWindowNeedsWholeInput` is removed: the streaming `Repackage::run` accepts a window, bounded by `Repackage::window_hold` (`Error::RepackageWindowHoldExceeded`).
- `Error::UnmuxableDataTrack` is replaced by `Error::DataIdentityMismatch { track, have, want }`, naming the track and both container families through `DataIdentity::name()`. The TS muxer accepts only a `DataIdentity::Ts` data track, the fMP4/CMAF muxers only `DataIdentity::Mp4`, and `MkvMuxStage` only `DataIdentity::Matroska`; any other identity is that one refusal instead of a per-muxer `UnsupportedCodec` or a silent skip.
- `ProgressiveMux` and its `Package` impl are deleted. The replacement is
  `progressive::ProgressiveMuxStage`, a `Stage` over `MuxInput`/`MuxOutput`
  built from an `isobmff::plan::OwnedPlan`, a `Layout` and the movie header:
  it writes `ftyp`+`moov` (fast start) or `ftyp`+`mdat` up front, then each
  sample's bytes as it arrives, and holds no sample. A sample whose size or
  position disagrees with the plan is `Error::PlanMismatch`, naming the track
  and sample index. The new `plan_pass::PlanPass` is the first of the two
  passes: fed the same `MuxInput` stream, it records the plan without sample
  bytes (`PlanPass::for_media` for a caller that already holds a `Media`).
  Its output is byte-identical to the former whole-`Media` muxer (every golden
  unchanged, both box orders).
- The `transmux` CLI treats `-` as standard input; progressive output from it
  is refused with `Error::ProgressiveNeedsReplayableInput`, naming fragmented
  MP4, because the two passes need a replayable input. Every other output
  reads stdin.
- One MPEG-2 TS muxer: `TsMuxStage` replaces `TsMux` and `StreamingTsMux`
  (both deleted with their `Package` impls). It is a `Stage<In = MuxInput,
  Out = MuxOutput>` fed one sample at a time, emitting whole 188-byte packets
  as `MuxOutput::Bytes`; its PAT/PMT repetition interval is a constructor
  argument (`Some(DEFAULT_PSI_INTERVAL)` repeats, `None` writes the PSI once
  only). Continuity counters, the PCR PID choice, PES framing and the PSI
  schedule are the same, and the same input driven through the stage produces byte-identical output (every committed TS
  fixture and the output golden tests pin it). A `MuxInput::Track` announced
  after samples have started writes a new PMT with `version_number`
  incremented modulo 32, so a live PMT update continues instead of being
  refused (#1024, Phase 4).
- `TsHlsPackager`, `TsHlsOutput` and `TsSegment` are deleted: classic TS-HLS is
  `StreamingTsHlsSegmenter` alone, which now speaks `Stage<In = MuxInput,
  Out = MuxOutput>` and emits a `MuxOutput::Segment` with a filled
  `SegmentSummary`. The segment URI is `{uri_prefix}{sequence}.ts`; feed the stage and render the playlist with
  `StreamingTsHlsSegmenter::playlist`.
- The DASH, LL-DASH, Smooth and CMAF-HLS manifest packagers are renderers over a
  `segment_log::SegmentSummaryLog`, not whole-`Media` packagers: `DashPackager`,
  `LlDashPackager`, `SmoothPackager` and `HlsPackager` take a track-spec list
  plus the log and never see a sample (their `Package` impls are deleted), so a
  manifest costs no sample walk and no input in memory. `MuxOutput::Segment`
  now carries the per-track parts (`TrackPart`: start, duration, bytes, samples)
  a per-representation manifest needs.
- `LlSegmenter` emits `MuxOutput` (delete: its `Chunk` type, `take_ready` and
  `Package` impl); `SmoothSegmenter` replaces `SmoothPackager`'s fragment half.
- `SmoothPackager`, `SmoothFragment` and `SmoothOutput`: the fragment builder is
  the `SmoothSegmenter` stage; `package_track_fragment` returns a `SegmentOut`.
- `repackage`: `Repackage::run` drives the demux stage and `run_media` the
  muxer stage through the same filters, never building a `Media` for the
  streaming path.
- The FLV, RTMP, Matroska and RTP muxers are stages:
  `FlvMux`/`RtmpMux`/`MkvMux`/`RtpPacketiser` (and their `Package` impls) are
  replaced by `FlvMuxStage`, `RtmpMuxStage`, `MkvMuxStage` and
  `RtpPacketiserStage`, each `Stage<In = MuxInput, Out = MuxOutput>`, so an
  output is written as the samples arrive instead of from a whole `Media`.
  `MkvMuxStage::new` takes the `Cluster` duration (caller policy);
  `RtpPacketiserStage` assigns the session's dynamic payload types at track
  announcement and emits one whole RTP datagram per packet, and `RtpOutput`,
  `RtpStream` and `RtpPacketiser::packetise_video` are gone —
  `RtpPacket::from_contiguous`, `packetise_video_sample` and `sdp_media`
  replace them. FLV frame timestamps now come from each sample's own decode
  time rather than a per-track running sum; the file's `onMetaData` duration
  and Matroska's `Info.Duration` are patched at `finish` with
  `MuxOutput::BytesAt`, and a Matroska `Segment` is written with the RFC 8794
  unknown-size encoding (its length is a whole-stream fact the stage never
  holds).
- `flv_frame_payloads(&Media)` and `flv_sequence_header_payloads(&Media)` are
  per-sample/per-spec: `flv_frame_payload(&TrackSpec, &Sample)` and
  `flv_sequence_header_payloads(&[TrackSpec])`; `on_metadata_body` takes
  `&[TrackSpec]` too.
- `MkvMuxStage` muxes a `CodecConfig::Data` track whose identity is
  `DataIdentity::Matroska` (CodecID and CodecPrivate written as given) and
  refuses any other data identity with `Error::UnsupportedMkvCodec`.
  `WebmDemux` now carries an unmapped CodecID as such a data track instead of
  dropping it.
- `Fmp4Demux`, `ProgressiveDemux` (its `Unpackage` and `Stage` impls too),
  `demux_progressive` and `samples_from_stbl` are deleted, together with the
  `transmux_progressive_demux` fuzz target. The replacement is
  [`mp4_demux::Mp4Demux`](src/mp4_demux.rs): `Mp4Demux::seekable` for a source
  that answers byte ranges, `Mp4Demux::sequential` for forward-only input. No
  whole-input MP4 demux entry point remains. Tests use
  `test_harness::collect`; the CLI and the repackager collect through a
  crate-private driver over the same stage.
- CENC/CBCS protection now rides on each sample: `Sample::protection:
  Option<Arc<SampleProtection>>` carries the IV and subsample map, and
  `TrackSpec::protection: Option<TrackProtection>` carries the scheme and
  `tenc` defaults. `Track::encryption`, `TrackEncryption` and its parallel
  per-track `samples` list are deleted; `cenc_segment::protect_init_segment`
  takes a `&TrackProtection`. A muxer now emits `senc`/`saiz`/`saio` from the
  samples themselves when they carry protection, so the separate
  `protect_media_segment` post-pass is no longer needed for the fragment half.
- `CodecConfig::Data` is now a struct variant over a `DataIdentity`: TS fields
  moved verbatim into `DataIdentity::Ts { stream_type, descriptors, carriage }`,
  and `DataIdentity::{Mp4 { handler, sample_entry }, Matroska { codec_id,
  codec_private }}` give a data track a native identity in the other
  containers.
- `mp4_demux::Mp4Demux` no longer abandons a track whose sample entry has no
  typed `CodecConfig` (GoPro `gpmd`, QuickTime `tmcd`/`fdsc`, …). It announces
  it as `CodecConfig::Data` with an `DataIdentity::Mp4` carrying the raw sample
  entry, samples included; only a known four-CC whose parse failed still takes
  the `TrackAbandoned` path. A CENC `encv`/`enca` entry is no longer data at
  all: its `sinf`/`frma` restores the wrapped codec, with the protection left
  on `TrackSpec::protection`.
- Whole-Media CENC is gone. `CencEncryptor` and its `broadcast_common::Encrypt`
  impl, `CencDecryptor` and its `Decrypt` impl (and its `demux_protected` file
  walk) are deleted. The replacements are `CencEncryptStage` and
  `CencDecryptStage`, `Stage<In = MuxInput, Out = MuxInput>` values that
  protect or unprotect one sample at a time; decryption reads the IV and
  subsample map the demuxer already put on the sample. `DataIdentity::protected_mp4_entry`
  is deleted (a consumer asks `TrackSpec::protection.is_some()`). HLS
  SAMPLE-AES gains `SampleAesStage`/`SampleAesOp` over the existing per-NAL and
  per-frame transforms.
- `CmafMux` and its `Package` impl are deleted. The replacement is
  `media::CmafMuxStage`, a `Stage` over `MuxInput`/`MuxOutput` that writes
  through `isobmff::writer::FragmentedWriter`; `FragmentCut` states when a
  fragment closes, with no library default. Its output is byte-identical to the
  former whole-`Media` muxer (every golden unchanged).
- `Segmenter` and `ll_dash::LlSegmenter` speak `mux_stage::MuxInput`; their
  inherent `push`/`take_ready*`/`flush`/`mark_discontinuity` methods are
  deleted. `Segmenter::Out` is now `MuxOutput` (each cut a
  `MuxOutput::Segment` carrying a `SegmentSummary`), and `SegmentMeta` is
  deleted — the discontinuity flag is `SegmentSummary::discontinuous`.
  `MuxInput::Discontinuity` replaces `mark_discontinuity` and
  `MuxInput::Flush` replaces `flush`. `LlSegmenter` keeps its `Chunk` output
  (a chunk is a fragment, not a whole segment) and maps one into
  `MuxOutput::Bytes` through `From`.
- `ll_hls::LlHlsSegmenter`'s `Stage` input is now `MuxInput`; its `Out` stays
  `LlHlsStageOutput` because a part has no `MuxOutput` form.
- `Segmenter::take_ready_with_meta` is deleted; callers drive the stage
  (`feed`/`poll`/`finish`). `LlSegmenter` keeps its inherent chunk API and
  `Package` impl because `Chunk`'s fields (segment number, chunk sequence) have
  no `SegmentSummary` form; only its `Stage` input changed.
- A `DataIdentity::Mp4` data track is now carriable by every fragmented muxer:
  `isobmff::writer::SampleEntry::Raw` re-emits its own sample entry, so a
  camera telemetry/timecode track survives MP4 → CMAF → MP4 byte-for-byte.
  `CodecConfig::is_muxable_in_bmff` accepts it; a TS or Matroska data identity
  is still refused with the existing named errors.
- **BREAKING:** `Mp4Demux::reset_fragments` is removed. A sequential consumer
  that wants to end a unit (a media segment) feeds
  `Mp4Input::SegmentEnd` instead; the reader's new `end_of_unit` drops a
  damaged partial top-level box and resumes the walk at the next unit.
- **BREAKING:** `fragment_build` is gone. `FragmentProtection`,
  `protect_media_segment`, `media_fragment_run` and the per-sample run
  descriptor (`RunSample`, formerly `MediaRunSample`) live in the box crate now:
  `isobmff::writer::fragmented` (re-exported from `isobmff::writer`), beside
  the new `isobmff::writer::FragmentedWriter`. `transmux::pipeline`'s
  `build_init_segment` / `build_media_segment` / `build_chunk` keep their output
  byte-identical but delegate the box assembly to that writer; `smooth.rs`
  assembles its `tfxd` fragment with the moved `media_fragment_run`.
- **BREAKING:** the sample entries and the `moov` tree moved to `isobmff`: the visual/audio/subtitle sample entries (`AVCSampleEntry`, `HEVCSampleEntry`, `VVCSampleEntry`, `Mp4vSampleEntry`, `Mp4aSampleEntry`, `Ac3SampleEntry`, `Ec3SampleEntry`, `OpusSampleEntry`, `FlacSampleEntry`, `Ac4SampleEntry`, `DtsSampleEntry`, `MhaSampleEntry`, `WvttSampleEntry`, `XmlSubtitleSampleEntry`, the `av01`/`vp09`/`avs3`/`avst` entries), `SampleEntryVariant`/`SampleEntryChild`/`StblChild`/`DataEntry`, the `moov`/`trak`/`mdia`/`minf`/`stbl`/`dinf`/`edts`/`mvex` boxes, the AVC parameter set stream types, and `TrackReferenceBox` (`isobmff::init_segment`, `isobmff::sample_entries`, `isobmff::subtitle_entries`, `isobmff::avc_parameter_set`, `isobmff::track_reference`, `isobmff::av1`/`vp9`/`avs3`). The crate-root re-exports are gone; import them from `isobmff`. `protect_init_segment`, `protect_media_segment` and the sample-entry protection policy stay in `transmux`.
- **BREAKING:** the codec configuration boxes moved to `isobmff`: `avcC`/`hvcC`/`vvcC` (`isobmff::avc_config`/`hevc_config`/`vvc_config`), the AVC/HEVC NAL-unit newtypes (`isobmff::nalu_types`), `av1C`/`vpcC` (`isobmff::av1`/`vp9`), `dOps`, `dfLa`, `dac4`, `dac3`/`dec3`, `ddts`, `mhaC`, the Dolby Vision record (`isobmff::dovi`), `mdcv`/`clli` (`isobmff::hdr_boxes`), the `esds` descriptor chain (`isobmff::mp4esds`), and the AVS2/AVS3 configuration records (`isobmff::avs2`/`avs3`/`avs3_audio`). The crate-root re-exports are gone; import them from `isobmff`. The sample entries (`av01`, `vp09`, `avs3`/`avst`, `AVCSampleEntry`, ...) and the bitstream halves (`ac3_syncframe`, `dts_core`, `mhas`, `dovi_descriptor`, `hdr`) stay in `transmux`.
- **BREAKING:** the `emsg` Event Message Box moved to `isobmff::emsg` (`EmsgBox`,
  `PresentationTime`, `EmsgVersion` and the box constants). The
  `transmux::pipeline` re-export and the crate-root re-exports are gone; import
  them from `isobmff::emsg`. `Error::EmsgSerialize` keeps its name and its
  `Display` text but now carries `isobmff::Error`.
- **BREAKING:** `transmux::sample_aes::KEY_LEN` is removed. The AES-128 content-key width is `isobmff::cenc::KEY_LEN`; import it from the box crate that now owns it.
- **BREAKING:** the ISO BMFF box layer moved to the `isobmff` crate. `BoxHeader`/`BoxType`/`BoxIter`/`BoxRef`/`FullBoxHeader`/`box_iter`/`parse_box`/`OpaqueBox`, the `segments`, `timing`, `visual_ext`, `cenc`, `sample_groups` and `movie_fragment` box types, and `frag_offsets` are imported from `isobmff` now, not re-exported from `transmux` (e.g. `isobmff::cenc::SampleEncryptionBox`, `isobmff::movie_fragment::MovieFragmentBox`). `CencScheme` stays at `transmux::cenc_decrypt::CencScheme`, re-exported from `broadcast_common::cenc`.
- **BREAKING:** the ISOBMFF box layer is split out of the modules that mixed it with bitstream parsing, ahead of moving it to a dedicated crate. Public paths move in place: `init_segment::{OpaqueBox, ChildOrder}` -> `box_support`, `ac3::{Ac3SyncframeInfo, Ec3SyncframeInfo, split_*}` -> `ac3_syncframe`, `dts::{DtsCoreFrameInfo, DtsCoreFrame, split_dts_core_frames}` -> `dts_core`, `mpegh::{find_mpegh3da_config, walk_mhas_packets, MhasPacket}` -> `mhas`, `dovi::{DoviVideoStreamDescriptor, find_video_stream_descriptor, has_registration_descriptor, video_stream_descriptor_bytes, DOVI_VIDEO_STREAM_DESCRIPTOR_TAG, ...}` -> `dovi_descriptor`, `hdr::{ChromaticityXy, MasteringDisplayColourVolume, ContentLightLevel}` -> `hdr_boxes`, `movie_fragment::{FragmentProtection, MediaRunSample, media_fragment_run, protect_media_segment}` -> `fragment_build`, `init_segment::protect_init_segment` -> `cenc_segment`, `Ec3SpecificBox::from_syncframes` -> `ac3_syncframe::ec3_specific_box_from_syncframes`. Codec-metadata methods that need the bitstream parsers become extension traits: `nalu_ext::{AvcSpsCodecInfo, HevcNalUnitCodecInfo}` and `codec_config_ext::{HevcRecordCodecInfo, VvcRecordCodecInfo, EsdsBoxCodecInfo}` replace the inherent `decode`/`rfc6381`/`decode_sps`/`dimensions`/`audio_specific_config` methods. Wire bytes, output and behaviour are unchanged.
 builds against `motion-imagery-metadata` 0.2 (was 0.1). `LocalSetItem::value_typed()` returns that crate's `St0601Value`, so a consumer naming its types moves to 0.2 with it; 0.2 types tag 81/115/116/121/122/127/128/130/138/139/141/142 packs through new accessors and drops the `St0903VmtiItem::AlgorithmSeries`/`OntologySeries` variants.
- `smooth_fragment` (`FragmentState`, `fragment_state`, `fragment_track_id`, `fragment_tfxd`) moved to `isobmff::smooth`, which walks every box header through `BoxIter`: a fragment whose `moof` uses the 64-bit `largesize` form is now classified `Encrypted`/`Clear` instead of `Undetermined`, and `fragment_track_id` returns the `isobmff` track id and error (#4418).
- `nal_params::{ParamKind, parameter_set_is_valid}` (crate-private; the role argument is gone, the NAL's own type decides) and the local picture-start, AC-3 syncword and IDR scans of the Program Stream demuxer: `broadcast_bitstream::nal`, `h262::find_picture_start`, `ac3_syncframe::find_syncword` and `nal::is_idr_nal` are the owners (#4420).
- The RTP payload formats moved to `rtp_packet::payload` (#4245): `rtp::{Mp2tPacketiser, mp2t_rows, mp2t_rtpmap, MP2T_PT, MP2T_TS_PACKETS_PER_PACKET, MP2T_CLOCK_RATE, MP2T_MAX_PAYLOAD}` (now `payload::mp2t::{Packetiser, Packetiser::rows, rtpmap, PAYLOAD_TYPE, TS_PACKETS_PER_PACKET, CLOCK_RATE, MAX_PAYLOAD}`), `rtp::{AAC_SIZE_LENGTH, AAC_INDEX_LENGTH, AAC_INDEX_DELTA_LENGTH}` (`payload::aac`), `rtp::KLV_ENCODING_NAME` (`payload::klv::ENCODING_NAME`) and `NAL_TYPE_IDR` (`payload::h264::NAL_TYPE_IDR`, also gone from the root). `RtpPacketiserStage`, `packetise_klv`, `depacketise_klv`, `packetise_video_sample`, `rtp_sdp` and `rtp_align` stay and bridge the IR to those formats; `Mp2tPacketiser` errors are now `rtp_packet::Error`. `RtpClockOrigin` needs both `std` and `rtp`.
- `smooth::{FOURCC_H264, FOURCC_AVC1, FOURCC_AACL, FOURCC_AACH, FOURCC_STPP, FOURCC_WVTT}` (and the root `FOURCC_AACL`, `FOURCC_H264`): the typed `broadcast_smooth::FourCc` replaces them (#4246).
- `smooth_fragment::manifest_declares_protection`, a second quick-xml walk of a Smooth manifest: `broadcast_smooth::SmoothManifest::parse(..)`'s `protection` replaces it (#4246).
- `smooth::TfxdBox`, `smooth::TFXD_UUID` (and their root re-exports) and
  `smooth_fragment::PIFF_SAMPLE_ENCRYPTION_UUID`: the boxes are typed in
  `isobmff` (`isobmff::smooth::{TfxdBox, TFXD_UUID}`,
  `isobmff::piff::PIFF_SAMPLE_ENCRYPTION_UUID`), which `SmoothSegmenter` and
  `smooth_fragment::fragment_tfxd` now use. `fragment_tfxd` returns the
  `isobmff` type, whose times are read through `fragment_absolute_time()` and
  `fragment_duration()` (#4246, #4258).
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.
- `validate_media_segment` and `validate_cmaf_track` take the caller's `&isobmff::Limits` (the zero-width `trun` allowance was a constant inside `isobmff`), and `cenc_segment::protect_init_segment` takes one for the `moov` it reads back.

### Added

- `InputDegradation::StreamNeverIntact { stream_type, units_dropped }`: one report, with the PID as provenance, for a PMT-declared elementary stream that never yielded an intact unit and so announced no track; raised at the end of the input and when the PMT drops or replaces the stream, never for a stream that configures (#4717).
- `UnitLossPolicy` (`Drop`, the default; `DeliverFlagged`): what a streaming demuxer does with a unit that lost packets. `DeliverFlagged` delivers it with `SampleFlags::damaged` set beside a `DamageKind::MediaUnitDamaged` report; a muxer does not write the flag, it stops at the mux boundary. `StreamingTsDemux` takes it through `TsDemuxLimits`, the `transmux` CLI through `--damaged-units <drop|deliver-flagged>` and `cli::Opts::damaged_units` (#4717).
- `fixtures/ts/lossless-synthetic.ts`, a synthetic lossless programme (H.264 with B-frames, AAC, AC-3, E-AC-3), the primary TS fixture for new tests; `m6-single.ts` stays the damage fixture (#4717).
- `SmoothPackager::stream_quality_levels` states the `QualityLevel` the manifest gives each track, which with the stream name names a fragment's request path (R4-1, #4697).
- `CencEncryptStage::take_damage` and `unlocated_slice_headers` (above). Tests: `our_avc_subsample_map_is_the_tools_map_byte_for_byte` and the HEVC twin (every sample's `(clear, protected)` list equal to Bento4's and GPAC's), `avc_slice_header_length_is_the_clear_run_both_tools_write_under_cbcs` and the HEVC twin, the slice-header lengths pinned to the evidence note, tool-run-now variants (tool-gated, loud skip), the conformance files' clear run, `a_slice_whose_header_cannot_be_located_is_reported_and_still_encrypted`; fixtures `fixtures/mp4/avc-slice-headers` and `fixtures/mp4/hevc-slice-headers` (#4688). `nal_aware_subsampling_clears_the_two_byte_hevc_header` is now `..._clears_the_hevc_header_and_slice_segment_header` (old: clear run = length field plus the 2-byte NAL header; new: plus the slice segment header). `encrypted_slice_headers_are_not_readable_before_decryption` is now `slice_headers_are_readable_before_decryption_except_under_cbc1`.
- Tests: `our_subsample_map_agrees_with_the_committed_tool_files`, `..._with_bento4_and_gpac_run_now` (tool-gated, loud skip), the conformance and FFmpeg disagreement pins, `a_sample_of_many_slices_is_packaged_with_a_16_bit_saiz_and_decrypts`, `a_16_byte_cenc_iv_carries_into_its_upper_half_as_gpac_writes_it` (GPAC only: SINGLE).
- Fuzz targets `transmux_ll_hls_segmenter` and `transmux_segmenters` drive the LL-HLS, CMAF, TS-HLS, LL-DASH and Smooth segmenter stages with arbitrary track sets and sample scripts (#4660).
- The `cens` and `cbc1` protection schemes, in `CencDecryptStage` and `CencEncryptStage`. `cens` is AES-CTR over a crypt:skip pattern that restarts at each subsample's protected range, the counter consuming only encrypted blocks; `cbc1` is AES-CBC over whole blocks with the chain running on across subsamples and a 16-byte IV. Verified against GPAC and FFmpeg output, MPEG's conformance files (`video_cens_64iv`, `video_cens_128iv`, `video_cbc1`) and Bento4 (`cbc1`); Bento4's `cens` runs the pattern on across subsamples, which GPAC, FFmpeg and the conformance files do not, and is recorded as a divergence. Multi-key `cens`/`cbc1`, `cbc1` with an 8-byte IV and `sve1` stay typed refusals. The encryptor writes whole-block protected ranges for `cens` and `cbc1`; HLS has no method for them (`cenc_ext_x_key` returns `None`) and DASH `mp4protection` carries the four-CC (#4529).
- Tests against files written by Bento4 `mp4encrypt`, GPAC `cecrypt` and FFmpeg for the four schemes over AVC, HEVC, AV1, AAC and AC-3 (committed fixtures, and a tool lane that has the tools decrypt our output); an encrypted slice header is never readable before decryption under any scheme (#4599).
- `segmenter::MediaPreference` and `segmenter::stating_track` are public (`stating_track` takes `Option<usize>` for the anchor, `None` for a reader that does not know it), so a reader applies the same stating-track rule as the segmenters.
- `PartInfo::finding` (`Option<Damage>`) and `ll_hls::PART_TARGET_UNFIT`: the report for a part whose reorder-closed boundary is outside 85 to 100% of the part target; the remedy is a part target that is a multiple of the stream's closed-boundary spacing (#4651).
- `Sample::readable_prefix`, `Sample::readable_nals` (`ReadableNals`) and `Sample::opens_idr`: the one rule for in-sample syntax. A protected sample yields only the bytes its subsample map leaves clear; a key-frame decision falls back to the container's sync flag. `LiveJoin`, the TS-HLS and `ProgramSegmenter` IDR cut, the MP4 demuxer's legacy config refinement, MP3 gapless sniffing, HDR10+ detection and in-band display tagging all follow it (#4599).
- `TrackSpec::unrecognised_protection` (`UnrecognisedProtection`) carries a track protected under a scheme this workspace does not name (`cens`, `cbc1`, `sve1`, an unregistered four-CC): samples pass through a repackage untouched and the source `sinf` is written back byte for byte (`cenc_segment::carry_unrecognised_protection`); decrypt and encrypt refuse it with `Error::UnrecognisedProtectionScheme` (#4599).
- `StreamingTsHlsSegmenter::set_start_decode_time` and `LlHlsSegmenter::set_start_decode_time`: start one track's decode clock at a given tick count, as `Segmenter::set_start_decode_time` does, so a track that starts after the earliest keeps that offset (#4569).
- The `transmux` binary writes four more outputs: Matroska (`-f mkv`, `.mkv`, through `MkvMuxStage`), FLV (`-f flv`, `.flv`, `FlvMuxStage`), Smooth Streaming (`-f smooth`, `.ismc`: the client manifest plus `<stream>-<start time>.m4s` fragments from `SmoothSegmenter` and `SmoothPackager`) and Low-Latency HLS (`-f ll-hls`: a playlist with `EXT-X-PART` lines, `seg<N>.<P>.m4s` parts and `seg<N>.m4s` segments from `LlHlsSegmenter`). Matroska and FLV stream to standard output (the duration patch is skipped on a pipe); the manifest outputs refuse it with the existing typed error. `cli::OutputFormat` has the variants `Mkv`, `Flv`, `Smooth` and `LlHls`, and `Container::ALL` and `OutputFormat::ALL` list every variant. RTMP stays a library stage (a push is a connection, not a file).
- `Error::UnsupportedSmoothCodec { codec }` and `CliError::Flv`: Smooth and FLV refusals are typed, where Smooth's was `Error::InvalidInput` with a message.
- `tests/it/cli_matrix.rs`: every CLI input container against every CLI output on real fixtures, read back through the output's own demuxer and by `ffprobe` (and `mediastreamvalidator` where installed); known defects are marked with their issues (#4569 to #4573).
- `CencDecryptStage` decrypts key rotation and multi-key streams from its `KeyMap` (KID to key, caller-supplied, never in `Debug`): a sample in a single-key `seig` group takes that group's key, IV width, constant IV and pattern; a sample in a multi-key group is decrypted subsample by subsample, each key's protected ranges as one AES-CTR stream (`cenc`) or restarting per subsample (`cbcs`), the other keys' bytes left for their own share. Proved on MPEG's `video_cenc_roll*`, `video_cbcs_const_iv_roll*`, `video_cenc_mkey_*` and `video_cbcs_mkey_const_iv_subs` files against the single-key clip, with GPAC 26.07 `MP4Box -decrypt` as an independent oracle (compared once, locally). A key the set lacks is a typed error naming the KID, raised before anything of the sample is emitted: the stage announced the track as decrypted, so no output can state that a sample is still protected (#4318).
- A protected track whose `sinf` states no `tenc` (the multi-key files) is announced with protection whose `tenc` says nothing is protected by default; every key, IV width and pattern comes from the samples' `seig` groups (#4318).
- VP8 in ISOBMFF: `V_VP8` from WebM/Matroska muxes to progressive MP4, CMAF, DASH, HLS and LL variants as a `vp08` sample entry with `vpcC` (VP Codec ISO Media File Format Binding), `Mp4Demux` reads it back to the same `CodecConfig::Vp8`, and the RFC 6381 string is `vp08.PP.LL.DD`. Proved on the real `vp8-opus.webm`: same sample count, payload bytes, timestamps and key flags after WebM to MP4, WebM to CMAF and MP4 back to Matroska, and `ffprobe` reads the produced MP4 as `vp8` 320x240 with the source's packet sizes and key flags. The codec transcode bridge names VP8 (`CodecId::Vp8`, `vpcC` extradata). TS, FLV, RTMP and Smooth keep refusing it with a typed error. Vorbis stays `Error::UnsupportedCodec`: no published specification defines Vorbis in ISOBMFF.
- TS carriage of VVC and AC-4 in both directions. VVC: `stream_type` 0x33, an access unit delimiter per access unit (ISO/IEC 13818-1 clause 2.23); the demuxer builds a `vvcC` from the in-band VPS/SPS/PPS (no `VvcPTLRecord`). AC-4: `stream_type` 0x06 on `private_stream_1` with AC-4 sync frames, `random_access_indicator` on sync frames and the AC-4 descriptor carrying the `ac4_dsi` (ETSI TS 101 154 V2.10.1 §6.6/§6.7); the demuxer takes the `dac4` and the frame duration (ETSI TS 103 190-1 Table E.1) from that descriptor. AV1, Opus and VP9 stay refused (draft-only or no carriage). Proof: real `vvc.frag.mp4` and the real `ac4-channel.ac4` stream through the muxer and demuxer, `ffprobe` reads the VVC stream, TSDuck decodes the AC-4 descriptor, no TR 101 290 first-priority finding.
- The FLV timestamp unroll's half-range tie is pinned forward (2^31 ms), as `broadcast_common::modular` resolves it; test added (#4489).
- Key rotation passes through a repackage without decryption: `Mp4Demux` delivers samples of a track with `seig` groups (progressive `stbl` or fragment `traf`) carrying their group on `SampleProtection::key_group`, and the CMAF/fMP4 writers (`CmafMuxStage`, `Segmenter`, LL-HLS/LL-DASH) state the same group per sample with fragment-level `sgpd`/`sbgp`, so a read-back gives every sample the same key identifier, IV and bytes (proved on MPEG's `video_cenc_roll*`/`video_cbcs_const_iv_roll*` files, two generations). The `transmux` CLI writes the `sinf`/`tenc` of a protected track into the CMAF, HLS and DASH init segments it emits for input it does not decrypt. The TS, progressive MP4, Matroska, FLV, RTMP, RTP, Smooth, TS-HLS, SAMPLE-AES, transcode and single-key decrypt stages refuse a sample in a group with `Error::KeyRotationNotCarried`; multi-key decryption is not implemented (#4461, #4318).
- `dovi_config::{record_from_descriptor, descriptor_from_record}`: the one conversion each way between dvb-si's `DOVI_video_stream_descriptor` and the ISOBMFF `dvcC`/`dvvC` configuration record; the TS demux reads the descriptor through it.
- `mux_stage::{InterleaveStage, InterleaveLimits, InterleaveOrder}`: merges the samples of several tracks into exact decode order (rational comparison across timescales, ties to announcement order then arrival), releasing a sample once every live track has one queued or has been seen past it, holding at most the caller's `InterleaveLimits` (no default) and reporting a limit as `Damage` (#4423). `TsMuxStage` keeps its packet window, which schedules PCR-only packets rather than interleaving samples.
- `mp4_demux::{drive, drive_slice, drive_read_seek}`: the one driver of a seekable `Mp4Demux` over an in-memory image or a `Read + Seek` source, with one error policy (events already queued are delivered, the outer result is the caller's read or sink error, the inner one the stage's). The CLI, `Repackage`, `media-doctor` (three loops) and the demo call it instead of their own copies (#4450).
- `rtp::RtpClockOrigin`: a per-connection RTP clock (SSRC plus start instant),
  with `timestamp`/`timestamp_after` giving RFC 2250 §2's 90 kHz timestamp
  from an elapsed `Duration` / an `Instant`, wrapping at 32 bits.
- `segment_demux`: `SegmentDemux`, one fMP4 Initialization Section fed once
  to a streaming `Mp4Demux` and every media segment after it fed to the same
  stage (`feed` in the caller's pieces, `end_segment`, or `segment` for one
  piece), never concatenated with the init. Each unit's events fold into
  `SegmentEvents` (ordered `TrackChange`s, per-track samples, the count of
  malformed/truncated units and the reader's damage reports);
  `skipped_from_reason` is the one `AbandonReason` to `SkippedTrack` labelling.
  The stage holds no client policy (sample encryption, restart after damage,
  feed size stay with the caller). The HLS, DASH and Smooth clients each
  carried their own copy of this fold (issue #4244).
- Every mux stage now signals a timeline break or refuses it, as
  `MuxInput::Discontinuity` has always required: `LlHlsSegmenter` closes the
  open segment and its parts and marks the next segment
  (`SegmentInfo::discontinuous`), the DASH packager opens a new `Period`
  (`SegmentSummaryLog::period_boundaries`, `PeriodBoundary`) with its own
  `presentationTimeOffset`, `LlSegmenter` emits the new
  `MuxOutput::Discontinuity`, `SmoothSegmenter` closes the open fragment and
  states the jump in `tfxd` and the Manifest's `c@t`, `MkvMuxStage` cuts a
  `Cluster` (refusing a backwards break), and `FlvMuxStage`/`RtmpMuxStage`
  rebase their one millisecond timeline. `RtpPacketiserStage` marks the next
  audio talkspurt (RFC 3551 §4.1) and adds no H.264 marker.
- `LlSegmenter::segment_log` (`with_log_capacity`): a chunked LL-DASH
  segmenter closes the open segment at a break and records the following
  segment's period opening, so `LlDashPackager::render(tracks,
  segmenter.segment_log())` renders the new `Period` a chunk stream cannot
  state itself. The same break is still emitted in place as
  `MuxOutput::Discontinuity`, and a guard in the integration suite fails a
  non-test `MuxOutput` consumer that does not name it.
- `TrackSpec::padding` (`GaplessTrim`) and `Sample::trim` (`SampleTrim`): the
  audio gapless trim in the IR, in samples per channel at the track's sample
  rate, defaulting to "none stated". `Mp4Demux` states it from the edit list,
  then the codec's own pre-skip (Opus `dOps`), then the iTunes `iTunSMPB`
  item, in one precedence function; a disagreement is reported as
  `DemuxEvent::GaplessSignalConflict` (`GaplessSignal`, `GaplessTrimFinding`)
  rather than resolved silently. `MatroskaDemux` states the track priming from
  `CodecDelay` and each Block's `DiscardPadding` as that sample's
  `Sample::trim` (nanoseconds to samples, rounded to nearest). An MP3 track's
  LAME/Xing tag states its padding (TS and MP4 `mp3 ` tracks), with the tag
  frame passed through unchanged. The transcode conversions carry the trim
  into `CodecParameters` and back out of the encoder's reported padding.
- `TrackSpec::pre_roll` (`DecoderPreRoll`): the samples a decoder must decode
  after a seek before its output is correct. `Mp4Demux` reads it from a
  `prol` or negative `roll` sample group (§10.1) and `MatroskaDemux` from
  `SeekPreRoll` (RFC 9559 §5.1.4.1.26). It is a decoder requirement, not a
  gapless trim, and is not folded into `padding`.
- `TranscodeStage::factory`: when a source re-announcement changes the
  parameters and the decoder cannot adopt them, a caller-supplied factory
  builds a fresh decoder; without one the change stays
  `Error::TranscodeSourceChanged`. The stage drains the decoder first and
  keeps output order and accounting either way.
- The stage derives an encoder's in-band configuration record
  (`ConfigurationRecord::InBand`) from the first access unit: AAC from its ADTS
  header, H.264 from its SPS and PPS. The derivation lives in
  `transcode::bridge` and is the one place the stage reads a bitstream.
- The `codec` feature (off by default, implied by no other feature) and
  `transcode::TranscodeStage`: one track's samples through a caller-supplied
  `broadcast_codec::Decoder` and `Encoder`, and on to a track described by the
  encoder's parameters. It holds no codec knowledge — no codec id is matched,
  no bitstream is parsed — and every other track passes through untouched. The
  stage holds its output until the encoder reports the parameters that name the
  new codec, announces the track once before its first sample, forwards a
  source re-announcement only when it restates what the decoder was built for
  (a change is `Error::TranscodeSourceChanged`), and flushes decoder then
  encoder at end of stream or on `MuxInput::TrackRemoved`. The pre-announcement
  window is the caller's (`TranscodeStage::pending_limit`, unlimited by
  default). Errors are typed and carry the track (`Error::Transcode`).
- `codec_parameters_from_track` and `track_spec_from_codec_parameters`, the two
  conversions between `TrackSpec` and `broadcast_codec::CodecParameters`. Both
  are total: a description the other side cannot carry (an MPEG audio layer, a
  DTS sample entry, VP8/Vorbis, a subtitle or data track, PCM) is
  `Error::TranscodeUnrepresentable` naming the missing fact. Container
  provenance (`source_pid`, `program_number`, `es_info_descriptors`) is not the
  seam's business and does not survive the round trip.
- `MuxInput::TrackRemoved`: the mux vocabulary now names the track removal the
  demux vocabulary already had. The MPEG-2 TS muxer re-signals its PMT without
  the stream; a muxer whose output has a fixed track set (CMAF/LL-HLS/LL-DASH
  segmenters, progressive MP4, Matroska, Smooth, DASH, repackaging) refuses it
  with `Error::UnsupportedFeature` instead of describing a track it will never
  see again, and FLV/RTMP refuse it with `FlvError::TrackRemovedAfterStart`.
- `mux_stage::MuxChain`: the seam that lets a stage replace a track's
  `TrackSpec`, emit a different number of samples, delay its output and flush.
  It drives any `Stage<In = MuxInput, Out = MuxInput, Error = Error>` and
  releases its output only once every track the upstream announced has been
  re-announced or removed, track announcements first, so a muxer builds its
  init segment, PMT or file header from the whole final set. `hold_limit` is
  the caller's pre-settlement byte cap (unlimited by default).
- `Repackage::run_transformed(fmp4, transform)` inserts such a stage between
  the demux events and the resegmenter. The transform is per run, so a
  configured `Repackage` stays `Clone`.
- `cli::run_bytes_with(input, opts, transform)` is the CLI assembly's
  insertion point, the stage-shaped counterpart of its own optional
  `--decrypt` slot; a progressive output replays the input against a recorded
  plan and refuses it (`CliError::TransformNeedsReplayableInput`).
- `MuxInput::from_demux` is the one translation from a `DemuxEvent` to the mux
  vocabulary, used by both insertion points.
- `matroska_demux::MatroskaDemux`, the streaming Matroska/WebM stage over
  `broadcast_matroska::reader::Reader`: it answers the reader's byte-range
  demands (`MatroskaInput::At`) or consumes a forward-only stream
  (`MatroskaInput::Next`), emits the hub's `DemuxEvent` vocabulary (one sample
  per laced frame, the Block's own timestamp spread over the lace at the
  track's cadence), and never holds a whole file. It replaces the deleted
  whole-buffer `WebmDemux` and carries its CodecID mapping and AVC/HEVC NAL
  length normalisation unchanged. `test_harness::collect::media_from_matroska`
  drives it for tests that need a whole `Media`.
- `MkvMuxStage` writes through `broadcast_matroska::writer::Writer`: every EBML
  byte (header, unknown-size `Segment`, `SeekHead`, `Info`, `Tracks`,
  `Cluster`/`SimpleBlock`, `Cues`, the `Info.Duration` patch) comes from that
  crate, and its output is byte-identical to the previous hand-written muxer.
- The `transmux` CLI streams a Matroska/WebM input through `MatroskaDemux`
  (seekable for a file, sequential for stdin). `--max-whole-input-bytes` is
  gone: no input is read whole.
- `StreamingPsDemux`, the streaming MPEG-1/2 Program Stream stage: a
  `Stage<In = &[u8], Out = DemuxEvent>` over `mpeg_ps::PsScanner` that never
  holds the input (one PES in the scanner, one access unit of lookahead per
  elementary stream). Its hostile-input bounds are `PsDemuxLimits`
  (`max_probe_bytes`, `max_held_samples` and the scanner's `PsLimits`).
  `test_harness::collect::media_from_ps` drives it for tests that need a whole
  `Media`. Every committed PS fixture demuxes to the same per-track samples,
  timestamps and coded bytes as the deleted whole-buffer demuxer, fed in 1-byte,
  188-byte and 64 KiB chunks (`fixtures/ps/demux-baseline.txt`).
- The `transmux` CLI now **streams**: it detects the container from a prefix and drives the matching streaming demux stage (`StreamingTsDemux`, `Mp4Demux` seekable or sequential, `StreamingFlvDemux`), merges samples by decode time exactly as `mux_stage::drive_media` does, and writes each `MuxOutput` as it arrives — no `fs::read` of media and no whole output buffer. `cli::run_bytes` drives the same path over an in-memory reader. Every supported container (TS, MP4/CMAF, MPEG-PS, Matroska/WebM, FLV) streams; a whole-file read cap no longer exists. Progressive output makes its two passes over a seekable input; stdin is refused with `Error::ProgressiveNeedsReplayableInput`, and a non-seekable output with `CliError::ProgressiveNeedsSeekableOutput`.
- `--format cmaf` cuts a CMAF fragment at the first anchor-track keyframe at or after `--segment-duration` (the existing caller value), so a file of any size converts in bounded memory instead of failing at `isobmff::Limits`' fragment cap. An input shorter than one segment duration still yields exactly one fragment, byte-identical to before; a longer input keeps every sample and its bytes, with only the fragment (`moof`/`mdat`) boundaries changing.
- The CLI takes `--data-identity <track>=<spec>` (repeatable): `ts:<stream_type>[:<descriptors-hex>]`, `mp4:<handler>:<sample-entry-hex>` or `matroska:<codec_id>[:<codec-private-hex>]`. It builds a `DataIdentityMap` and applies it through a `DataIdentityStage` before the muxer, so an opaque data track (a GoPro `gpmd`, a QuickTime `tmcd`) crosses container families; without a mapping a muxer of another family still refuses it with `Error::DataIdentityMismatch` naming the track.
- `repackage`: the streaming `Repackage::run` now honours `Repackage::trim`, holding samples until every announced track has produced its first sample and the window's lower edge has snapped back to a keyframe, then applying the one `trim` rule. `Repackage::window_hold` bounds that hold in bytes; past it the run fails with the new `Error::RepackageWindowHoldExceeded`.
- `payload`: a caller-owned `PayloadRegistry` holds object-safe `PayloadDecoder`s and renders one opaque data-track sample as named `PayloadValue`s (`PayloadScalar` is text, signed/unsigned integer, float, bytes, a POSIX-epoch-microsecond timestamp or a boolean). A plug-in is a type the caller implements and registers; this crate compiles none in.
- `data_identity`: `DataIdentityMap` is a caller-built table from a source track to the `DataIdentity` it should carry in the output, and `DataIdentityStage` rewrites that data track's `MuxInput::Track` announcement while passing samples and every other input through unchanged. There is no library-chosen default: an unmapped data track reaches the muxer with its own identity.
- `StreamingFlvDemux` resynchronises past FLV tag framing it cannot parse and keeps the tags after the damage, instead of stopping at the first damaged tag and losing the tail. It decides with `rtmp_runtime::flv::resync_decision`, the incremental form of the same consistency rule the whole-buffer `tags_resync` walks with, so the stage never holds more than one tag's declared size plus the bytes needed to validate the next tag header. Damage is reported on the event stream as the new `DemuxEvent::DamagedSpan { offset, dropped_bytes }` (one event per skipped span), which `test_harness::collect` folds into `Media::degraded`.
- `StreamingFlvDemux::finish` diagnoses an input that ends before it can yield anything: a header shorter than 9/13 bytes, a `DataOffset` past the input and an incomplete first tag are `FlvError::Codec(BufferTooShort)`, and a complete input carrying no supported track is `FlvError::NoSupportedTrack`. Everything decodable is queued before the error.
- `PlanPass` (module `plan_pass`) records an `isobmff::plan::OwnedPlan` from
  the mux input: per-sample size, duration, composition offset and sync flag
  only, with the same `stts`/`ctts`/`stss`/`elst` rules the former whole-`Media`
  progressive muxer applied. A track must be uniformly timed or uniformly
  untimed.
- `media::{CmafMuxStage, FragmentCut}` and
  `mux_stage::{MuxInput, MuxOutput, SegmentOut, SegmentSummary}` are the
  streaming shape every converted muxer speaks.
- `mux_stage`: `MuxInput`, `MuxOutput`, `SegmentOut` and `SegmentSummary`, the one
  input and output vocabulary every muxer stage speaks.
- Timeline transforms are now stages, so none holds a whole `Media`:
  `RebaseStage` is fed `MuxInput` (a `Track` announcement carries the
  timescale), built with `with_origin` for exact per-track `RebaseOrigin`s or
  `start_window(window, max_bytes)`, which finds one common origin — the
  earliest first decode time across the announced tracks, compared across
  timescales — and refuses (`RebaseBeforeOrigin`) rather than clamping a
  sample earlier than it. `OffsetStage` and `GapStage` are fed
  `(TrackId, Sample)`. `TrickPlayStage` announces its derived track through
  `MuxInput`. `SpliceStage` applies a `SplicePlan` (`SplicePlan::concat` /
  `SplicePlan::insert`, with `snap_to_preceding_sync` kept as a plan query) or,
  built with `switching(max_gop_bytes)`, holds at most one GOP and snaps a
  `splice()` to the preceding sync sample (`SpliceGopOverflow` past the cap).
  The whole-input `rebase_to_zero`, `apply_offset`,
  `insert_discontinuity_gap`, `derive_iframe_track`/`append_iframe_track`,
  `concat`, `splice_insert` and `SpliceResult` are deleted.
- `Media::select_tracks`, `Media::select_tracks_by` and `Media::trim` are
  deleted; the functions `select_tracks`, `select_tracks_by` and `trim` live in
  `repackage` for the `Repackage` driver, and tests reach them through
  `test_harness::collect`.
- `ir::SampleProtection` (a sample's IV and subsample map) and
  `ir::TrackProtection` (scheme, `tenc` defaults, constant-IV `senc` policy)
  with `From` conversions to and from `isobmff::writer::SampleAux`;
  `ir::DataIdentity` and its `name()`/`Display` labels.
- `Error::LimitExceeded { what, limit }`, reporting a count or size read from
  the input that exceeded an `isobmff::Limits` cap before anything was
  allocated from it; it is the variant `isobmff::Error::LimitExceeded` maps
  onto.
- `nal::NAL_TYPE_MASK` (the 5-bit H.264 `nal_unit_type` mask of ITU-T H.264 §7.3.1) and `cenc::KEY_LEN` (the AES-128 content-key width) are the one definitions of those values, exported from the modules that own them; `sample_aes::NAL_TYPE_MASK` keeps its existing path as a re-export; `sample_aes::KEY_LEN` no longer does (see Breaking).
- `mp4_demux::Mp4Demux`, the one streaming MP4 demux stage: it drives
  `isobmff::reader::Reader` through `Stage`, answering its byte demands itself
  and emitting `DemuxEvent`s. `Mp4Demux::seekable` asks for one byte range per
  structure or sample request (neighbouring samples coalesce up to the
  caller's `Mp4DemuxConfig::read_window`, `None` by default), and
  `Mp4Demux::sequential` takes forward-only input and holds at most one
  bounded unit. `Mp4Input::{At, Next, Eof}` is the input shape; feeding the
  wrong one is `Error::InvalidInput`. A second `moov` is a typed
  `Error::InvalidInput` telling the caller to start a new stage.
- `Mp4Demux::init_tracks`, the mapped tracks' specs as soon as the `moov` is
  parsed (no `finish`), and `Mp4Demux::buffered`, the sequential buffer's
  length and capacity. A sequential stage now releases its buffer at every
  `Mp4Input::SegmentEnd`, so a large init or segment is not carried into the
  next one.
- `Error::InputRangeMismatch { expected_offset, expected_len, got_offset,
  got_len }`: a caller-supplied byte range did not match the one the stage
  asked for.
- `Mp4Input::SegmentEnd` for a sequential stage: a segment consumer declares
  that the bytes fed so far end one media segment. The stage calls
  `isobmff::Reader::end_of_unit`, reports a tolerated fault as
  `DemuxEvent::InputDegraded` with `InputDegradation::MalformedUnit` (the kind
  `Fmp4Demux` uses for the same damage), and drops the buffered partial bytes,
  so a damaged segment cannot affect the next one. Feeding it to a seekable
  stage is `Error::InvalidInput`.
- `AbandonReason::{UnsupportedSampleEntry { fourcc, detail }, UnsupportedCodec,
  MalformedTrack { expected }}` and `InputDegradation::TruncatedUnit
  { position }`, the causes the streaming MP4 demux reports for a track it
  cannot map and for a final unit cut short.
- `publish_tracks`: the `TrackSpec` to `rtmp_runtime::flv::PublishTrack`
  conversion an RTMP publish needs, with a typed `FlvError::Codec` when an
  `avcC` cannot be serialised or an AAC `esds` has no DecoderSpecificInfo
  (a publish never opens with an empty decoder configuration).
- `complete_avc_config`: completes an RTP-delivered AVC track's empty `avcC`
  from the SPS/PPS pair carried in band in an access unit (RFC 6184 §5.1), the
  one rule the WHIP and RTSP paths share.
- The fMP4/CMAF validator reports the CMAF brand constraints (ISO/IEC
  23000-19 draft CD Ed.4) as findings: `init.ftyp.cmaf-segment-brand` (a
  `cmfs`/`cmfl`/`cmff`/`cmfr` brand in a `ftyp`, Table 7.1),
  `init.ftyp.cmaf-minor-version`/`media.styp.cmaf-minor-version` (7.2), and,
  where the `ftyp` or `styp` declares `cmf2`, `init.cmf2.edit-list` (7.7.2) and
  `media.cmf2.trun-version`/`sample-duration`/`sample-size`/`sample-flags`
  (7.7.3). The `styp` segment-brand check reads typed brands, so an unregistered
  `cmf*` code no longer counts as a segment brand.
- `Mp4DemuxConfig::with_mode`/`mode`: how strictly the MP4 demuxer's reader
  treats a known fault. Best effort is the default (a fault that still leaves
  media addressable is delivered and published as `DemuxEvent::Damage` beside
  the existing `DemuxEvent::InputDegraded` view); a validator asks for
  `isobmff::Mode::Strict`.
- `StreamingFlvDemux::strict()`, which keeps the pre-best-effort contract
  (a damaged header, backwards timestamp or too-large span is an error).
- `StreamingFlvDemux::with_max_resync_bytes`: the caller's bound on the search
  for a tag chain behind a damaged header (unlimited by default). A damaged
  header is always reported and abandoned rather than waited for, so an absurd
  declared `DataOffset` can never size a buffer or a scan; the walk resumes at
  the first tag within the bytes actually supplied.
- `OnMetadata` (`rtmp_runtime::flv::OnMetadata`, read with `OnMetadata::parse` / `parse_body`): the typed view of an FLV script tag's `onMetaData` properties (duration, width, height, frame rate, codec ids, audio sample rate and size, stereo, file size, encoder) with every other property kept as the AMF0 value the file carried and the original body retained for a byte-exact rewrite. `StreamingFlvDemux` exposes the file's tag through `on_metadata()`, and `FlvMuxStage::with_metadata_body` writes a caller's body back verbatim.
- `Segmenter::set_start_decode_time` is public: a caller feeding a segmenter directly must anchor each track's first `tfdt` (the streaming `Repackage::run` already did).

### Changed

- `ProgressiveStage` clones its `isobmff::writer::Layout` when starting its writer, which now carries the source `mdat` spans; no caller-visible behaviour changes (#4704).
- Re-pinned for the damaged-unit policy (#4717, owner-approved): the demux baselines (`fixtures/ts/demux-baseline.txt` and its private twin), `fixtures/golden/mp4/track-ids.txt` and the `ts/m6-single.ts` hash of `sweep_output_golden`. Under the default `Drop` the E-AC-3 PIDs of the decimated `m6-*.ts` captures announce no track; no surviving sample changed. The notes are in the PROVENANCE files.
- `choose_anchor` picks the first track of the most preferred media type (video, then audio, then any other that can advance a clock) instead of the first video track, else the first track that can.
- Fuzz targets `transmux_ll_hls_segmenter` and `transmux_segmenters` model a segment's and part's stated duration from the stating track (the anchor when it has time, else the most preferred type that does) and assert that an LL-HLS segment lists a part; the old model counted the anchor's samples only and tolerated a zero-duration segment with no parts.
- Under `cenc`, `cens` and `cbcs`, the AVC and HEVC subsample map leaves every VCL NAL unit's slice header (H.264 `slice_header()`, H.265 `slice_segment_header()`) clear with its length field and NAL header, and protects the rest, as Bento4 and GPAC do: under `cbcs` the clear run is the header and the protected run the remainder of the NAL (both tools write exactly this, entry for entry); under `cenc` and `cens` the protected run is the whole 16-byte blocks counted back from the NAL end and the leading remainder joins the clear run, which is GPAC's map exactly (Bento4 clears a larger run, at least 96 bytes, in the same aligned form: the extents disagree, the held ISO text is not available to decide, the smaller run is applied). `cbc1` (GPAC clears the slice header, Bento4 protects it) and VVC are unchanged. A slice whose header cannot be located (a parameter set the stage has not seen, syntax outside the reader, a malformed header) keeps the NAL-header-only run and is counted in `CencEncryptStage::unlocated_slice_headers` and reported once per call of `CencEncryptStage::take_damage` (`DamageKind::MetadataUninterpreted`); the sample is still encrypted. A reader of a protected file now sees every slice header without decrypting (`video_picture_facts` on a `cenc`, `cens` or `cbcs` file). `private/specs-verified/de-facto/isobmff/cenc.md` sections 3.1 and 3.2 (#4688).
- Under `cenc`, `cens` and `cbcs`, the AVC and HEVC subsample map leaves every non-VCL NAL unit (SEI, parameter sets, delimiters) wholly clear, merging its bytes into the next protected range's clear run (a clear-only entry when none follows); `cbc1` and VVC keep every payload protected. Verified against Bento4 `mp4encrypt` 1.6.0.0 and GPAC `gpac cecrypt` 26.07, which both write it, and MPEG's HEVC conformance files; FFmpeg 8.1.2 protects them (recorded, not followed); for `cbc1` Bento4 and GPAC differ (not followed). `private/specs-verified/de-facto/isobmff/cenc.md` section 3. The slice header is left clear as well (previous entry, #4688).
- `CencDecryptStage` refuses a multi-key sample whose key index width was guessed (`Error::CencKeyIndexWidthUnsettled`); other samples are unaffected.
- `Mp4Demux` reports an empty edit whose shift cannot be added to a track's sample times as damage (`edit shift not representable`) and plays the track unshifted; it refused the whole file.
- The HLS playlist writer names `broadcast_hls::SubRange` (was `ByteRange`) (#4672).
- `SubsamplePolicy::Video` on an AV1 track is refused with `Error::InvalidInput`: the AV1 ISOBMFF binding 1.3.0 requires OBU headers, frame headers and tile-size fields to stay clear, which this crate does not build, so it no longer writes a whole-sample map under that name (`WholeSample` still protects it in full).
- A multi-key protected stream (`SampleProtection::keyed_entry`) passes through a CMAF/fMP4 repackage without keys: the group descriptions, the version 1 `senc` and the matching auxiliary-information sizes are written, and the keyed IVs, subsample maps and sample bytes read back equal on MPEG's multi-key conformance files; decrypting after the repackage equals decrypting before (#4559).
- The sample-description builder spells its box, sample-entry, handler and brand four-CCs through `isobmff::codes` and `isobmff::registered`, not byte literals (#4560); no output byte changes.
- Subtitle and CMAF validator citations name the published ISO/IEC 14496-14/-30 and 23000-19 editions (#4548); no behaviour change.
- A WebM/Matroska or MP4 VP8 track no longer fails `CmafMuxStage`/`ProgressiveMuxStage` with `Error::UnsupportedCodec { codec: "VP8" }`; it is written as a `vp08` entry with `vpcC`.
- The TS demuxer's frame-period span, unstamped-PES continuation and provenance reduction run through `broadcast_common::clock33`; the local `TS_WRAP`/`TS_WRAP_MASK` copies are deleted. A test at each wrap-unrolling site (TS, PS, RTP timestamps, RTP align) pins the half-clock tie forward (#4489).
- The Program Stream demuxer reads the `private_stream_1` substream header through `mpeg_ps::private_stream::PrivateStream1Header`; its own header struct and offset constants are gone. Demuxed output is unchanged (#4421).
- The TS demuxer hands a completed PES on as a shared `bytes::Bytes`: audio frames, MPEG-2 and data/section access units and the probe backlog are views of the reassembled buffer instead of fresh copies, so past reassembly each payload byte is copied at most once (video Annex B to length-prefixed conversion is that one copy). Bytes allocated per input byte on `aac-5-1-640k.ts` fall from 4.60 to 2.51 and on `h264-aac-40s.ts` from 4.52 to 3.54; demuxed output is unchanged (#4351).
- `mp4_demux::drive_read_seek` and the CLI's ranged reader grow their buffer as bytes arrive instead of zero-filling the demanded size first, so a `moov` header that declares 200 MiB over a short file costs the bytes delivered (#4450).
- `flv::on_metadata_body` and `flv::publish_tracks` share one IR-to-FLV mapping (`PublishTrack` per AVC/AAC track), since `rtmp_runtime::flv::OnMetadata` takes `PublishTrack`; the `onMetaData` bytes are unchanged (#4426).
- `ProgressiveMuxStage` no longer copies the `moov` the writer produces (#4360). `SpliceIndex` still holds a record per sample.
- The AAC, MPEG audio and MPEG-2 video `esds` of the TS, FLV, SDP and transcode paths are built by `isobmff::mp4esds::EsdsBox::for_stream` instead of six hand-written descriptor stacks; the bytes are unchanged, including the SDP path's `ES_ID` of 0 that the interpretation goldens record (#4422).
- `SmoothSegmenter` writes the `tfxd` as an opaque `traf` child of the typed `moof` instead of splicing it into serialised bytes and patching the box sizes by hand; the fragment bytes are unchanged (#4419).
- Fixed-width timestamp unwrapping goes through `broadcast_common::modular` at every site: the RTP depacketiser's `unwrap_ts`/`extend_near`, the aligner's `wrapped_gap`, the FLV demuxer's `TimestampUnroll` (32-bit) and the Program Stream demuxer's stamp chain (33-bit, `clock33::PTS_SPACE`) no longer carry their own modular arithmetic. At exactly half the 32-bit range a step now resolves forward, as the owner's half-range rule does (#4417).
- Test support reads an EBML element header through
  `broadcast_core::ParsePrefix`.
- A demux damage report's typed cause is `broadcast_core::error::WireError`
  (formerly `broadcast_core::damage::DamageCause`).
- `rtp_stream`'s sequence gate holds its out-of-order packets in `rtp_packet::ReorderBuffer` instead of its own vector (#4245); behaviour is unchanged.
- `std` now takes `rtp-packet` for the `AAC-hbr` constants the SDP reader checks.
- The PAT/PMT packetiser goes through `mpeg_ts::mux::SectionPacketiser`, the CRC gate is `mpeg_ts::section::crc_ok`, the PCR-PID filter reads `mpeg_ts::ts::TsHeader`, and the adaptation-field discontinuity bit is `mpeg_ts::ts::AF_DISCONTINUITY`; the private copies are gone. Output bytes are unchanged (#4247).
- Progressive MP4 inputs now report their samples in the track-id baseline; the
  old demuxer reported none for them. Fragmented entries are unchanged.
- Internal: `ProgressiveMux::package` builds an `isobmff::plan::OwnedPlan` from
  its `Media` and writes the file through
  `isobmff::writer::Writer::progressive` with a seekable sink; the layout rules
  (chunk boundaries, interleave order, `stco`/`co64`, the `mdat` header form)
  moved into the box crate and the sample bytes go straight to their planned
  offset. Output is byte-identical (every golden unchanged).
- `Error::SampleDataBudgetExceeded { limit }` carries a `u64` allowance, matching
  the `u64` sample offsets and byte counts it bounds (it mirrors
  `isobmff::Error::SampleDataBudgetExceeded`).
- Internal: the fMP4 demuxer, the protected-fragment collector and the fMP4
  validator address a fragment through `isobmff::frag_offsets` with the
  `moof`, its offset and the `mdat` payload ranges instead of a file slice;
  the parsed ranges are `u64` and indexed after a checked conversion.
- Internal: the progressive demuxer and the protected-progressive path read
  their sample tables through `isobmff::sample_table::TrackCursor` instead of
  local expanders, and the progressive muxer uses `isobmff::sample_table`'s
  table builders. Output is unchanged; the per-sample tables are no longer
  expanded into one vector entry per sample.
- Internal: the crate keeps one definition of each shared constant instead of a per-module copy — the box/full-box header widths, four-CC length and flag mask in `box_types`, the NAL header widths, type masks and parameter-set types in `nal`/`nalu_types`, the key width in `cenc`, and a new crate-private `units` module for the kilobit and round-to-nearest divisors. Byte-width constants are now `size_of::<T>()`/`T::BITS` at the use site. No output, behaviour or public signature changes.
- Internal: the shared MP4 conditioning helpers now take the reader's
  `isobmff::reader::TrackInfo` view and one sample at a time
  (`track_spec_from_track_info`, `refine_legacy_config(config, first_sample)`,
  `normalise_nal_lengths`, `normalise_spec_nal_length`,
  `InbandDisplayTagger`), so the streaming stage reuses the same code as the
  whole-input demuxers; their output is unchanged.
- Docs: the VVC sample-entry and config comments no longer cite 14496-15:2022 clause numbers; they cite the evidence note (#4649).

### Fixed

- The TS-HLS tsanalyze oracle parses the dot-padded `Unexpect:` count and fails on a stream with continuity errors; it read the padding instead of the number, so the assertion always saw zero and could never fail (#4731).
- The DASH packager keeps a track whose first segment opens at a recorded timeline break in the first Period, so a lossy capture delivered under `UnitLossPolicy::DeliverFlagged` names every track that has an initialisation segment (the MPD named two Representations while the files carried three, #4732).
- `LlHlsSegmenter` closes the open segment at a break naming one track only when that track has samples in it and no break is already pending, then marks the next segment; the other reanchors of one join do not close another segment. A break starts a new timeline for the tracks it names at their next sample, and no sample, part or `EXTINF` measures a span across a break of its own track, whether or not the break closed the segment; a segment's parts add up to its `EXTINF` (a break after a flush left the anchor clock running across it: a 4 s segment with no part, #4732; a later break of one join stretched an audio sample with no duration across the gap: 49 s stated for 2 s, #4743). A per-track reanchor no longer counts the restarted clock as media time: doubling `ts/lossless-synthetic.ts` wrote 8.224 s of `EXTINF` for 7.96 s of media (#4732).
- `MkvMuxStage` refuses a sample whose time does not fit the Matroska 64-bit timestamp (a timescale of 1 and about 9.2e15 ticks, a thousand times that in milliseconds) with the new `Error::SampleTimeOutOfRange { track }`; it wrote the wrapped value (R13-7, #4729).
- `StreamingPsDemux` states a video sample duration that does not fit 32 bits (a decode-time gap of 2^32 ticks or more, 13.25 hours at 90 kHz) as the largest value the field holds and reports it as `DamageKind::LimitReached`, as the TS demuxer does; it wrapped into a short duration with no report (R13-6, #4729).
- `TsMuxStage` keeps each track on the PID and `stream_id` it was first given for the track's whole life, and never hands a removed track's PID to another stream. It numbered them by position, so removing a track moved every later track onto the removed track's PID and `stream_id`, continuing that PID's continuity counter and leaving receivers to feed its data to the wrong decoder (R13-1, #4729).
- `TsMuxStage` writes the changed PAT/PMT where a track announcement, update or removal falls in the output, ahead of the first packet of an announced track, whatever the repetition interval. It waited for the next repetition, and with `None` never wrote it (R13-2, #4729).
- `TsMuxStage::take_damage` also reports a sample that decodes before the stream origin and is stamped at it (`DamageKind::TimelineRepaired`); it was clamped without a word (R13-12, #4729).
- `StreamingTsDemux` ran its promotion pass after every packet, null packets included, and the pass took the parked bytes of every other unresolved PID once per silent PID: a PAT/PMT set declaring a thousand programmes whose video PID never sends cost a million visits per null packet (368 ms per packet at 1000 programmes, 50 ms at 400, 3.6 ms at 100). The pass now runs only after a packet on a PID that still waits or when a stepped-over head's timeout is reached, and sums the parked bytes once (audit R9-2, #4708).
- A PMT version dropping many PIDs scanned the declaration-order lists once per dropped PID; it scans them once (audit R9-14, #4708).
- A probe-backlog entry cost its payload bytes only, so one-byte access units held about 270 times what the bound said; an entry costs its bytes plus its slot, and a view under one TS payload is copied out of the PES buffer it was cut from. The pre-PMT buffer likewise charges its entries, and its order queue no longer keeps an entry per payload of every PID already replayed or removed (audit R9-6, R9-9, #4708).
- A PES whose header was split across TS packets (an adaptation field of 178 bytes or more leaves the first packet fewer than six payload bytes) lost its declared length, so a short bounded PES was delivered; the length is read once six bytes have arrived (audit R9-13, #4708).
- A section-carried elementary PID reassembled across a continuity gap and over scrambled packets, delivering a welded or ciphertext section as data; both now drop the unit (audit R9-8, #4708).
- A PID first stamped after a signalled discontinuity never took the programme's lift and stayed behind its siblings by the whole offset; every PID of the programme takes it (audit R9-3, #4708).
- An AC-4 frame over 16 KiB straddling two PES packets was dropped without a report; the carry bound is per codec (AC-4's is its 24-bit `frame_size`), and a tail over the bound is reported as damage (audit R9-12, #4708).
- Packets buffered before the PMT arrived were replayed by a second copy of the per-packet logic that ignored scrambling: ciphertext was replayed as clear PES. Live and replayed packets now share one function. A scrambled packet is dropped and reported, live or replayed; a unit that lost packets or is short of its declared length follows the caller's `UnitLossPolicy`, the same for both (audit R9-4, #4708, #4717).
- A programme dropped from the PAT kept its tracks forever (no `TrackRemoved`) and its PMT PID swallowed a later elementary stream on that PID. The PAT is diffed once all its sections of a version have arrived, and a removed programme releases its PMT state, its tracks and its PIDs. The `test-059.ts` baseline's programme-1045 tracks deliver fewer samples while the PAT omits it (audit R9-5, #4708).
- A one-behind sample duration past `u32` (a data track's first stamp is 0 and the next a real clock value) was truncated modulo 2^32; it saturates at `u32::MAX` and is reported as `DamageKind::LimitReached` (audit R9-11, #4708).
- `Mp4Demux` applies `Limits::max_sample_bytes` to fragment samples: a sample over it is reported as `DamageKind::LimitReached` and skipped without being requested (seekable) or buffered (sequential), and the samples after it are delivered; `Mode::Strict` refuses it with `LimitExceeded`. A sequential stream used to end with `LimitExceeded("mp4 sequential buffer")` (R9-7, #4708).
- `MatroskaDemux` hold bounds (`max_held_bytes`, `max_unspaced_hold_bytes`) charge each held frame its record and handle as well as its payload: 200 000 one-byte Blocks with no spacing held 47 MB against a 64 KiB bound and now hold under 1 MB (#4708).
- `StreamingFlvDemux::new` (best effort) repairs a tag timestamp that does not advance, or advances further than a span can state, with a `DamageKind::TimelineRepaired` report and the track's last span, instead of ending the stream with `FlvError::TimestampBackwards`; `StreamingFlvDemux::strict` keeps the error (#4708).
- `CencEncryptStage::take_damage` also reports, as a `DamageKind::LimitReached` of `Severity::Degraded` labelled `saiz 16-bit form (read by few tools)`, each sample whose auxiliary information (IV plus subsample map) exceeds 255 bytes and so is stated in `saiz`'s 16-bit form, which Bento4 1.6 and GPAC 26.07 do not read; the file is still written and still decrypts here. The evidence note records the verdicts: VVC clear bytes DISAGREE (GPAC clear prefix, Bento4 whole sample, FFmpeg refuses), `cbc1` DISAGREE (no third independent writer), the 16-byte `cenc` IV carry SINGLE (no second tool takes an explicit 16-byte IV), so none of those policies changed (#4701, #4682).
- `LlHlsSegmenter` sized a part for a track that joined after the part opened (`set_start_decode_time`) by its own span from the track's first sample, so the late track's audio ran ahead of the part's window (a part's audio ended 2.56 s of audio ticks past the part's end in the regression test); the span a track may take is now measured on the shared timeline, from the part's start less the track's lead (#4701).
- `LlSegmenter` measured each chunk's span for a track from its base decode time rather than from the last sample it had drained, so on input that carries decode times and no durations a track starting later than the anchor took one sample per chunk instead of its share; and `flush` did not close a segment whose samples had all left in chunks, so the last segment was never entered in `segment_log` (found by the extended `transmux_segmenters` target) (#4701, #4660).
- The `transmux_segmenters` fuzz target now reads its TS-HLS segments back through `StreamingTsDemux`, checking that every delivered sample names a fed identity, appears once and stays in decode order, and checks LL-DASH and Smooth durations against an independent per-track clock model (#4701, #4660).
- A segment that states no time on any track (a timeless sample closed by `Flush`) no longer lists a part of duration zero: Apple's `mediastreamvalidator` objects to "#EXT-X-PART partial segment must have positive duration", and the part tag is optional (RFC 8216bis section 4.4.4.9). Its `SegmentInfo::part_count` is 0 and its samples stay in the segment file (#4701).
- `MatroskaDemux` refused a `V_VP8` track whose first key frame header could not be read, where an `A_AC3`/`A_EAC3` track skips to the next Block that parses. The Blocks that cannot configure the track (the unreadable key frame and the frames before the next key frame) are skipped and reported as `DamageKind::MediaUnitDropped` by Block ordinal (the first at once, the latest when the track announces), and the track is configured from the first key frame that parses; a track none of whose key frames parse is still refused with the first error (no other codec configures from a Block) (#4701).
- `DashPackager` multi-period output stated each Representation's own first segment start as its `@presentationTimeOffset` in a Period, so a track that began later than the first (a staggered start) lost its offset inside the Period; every Representation of a Period now states the Period's earliest start as its offset, and `Period@duration` is the span from that start to the latest end. The `transmux` binary's DASH output states, when it addresses by `SegmentTimeline`, each segment's real decode time and span, so `S@t` equals the first fragment's `tfdt` in every Period rather than on the first (#4701).
- Packets buffered before the PMT arrived were replayed by a second copy of the per-packet logic that ignored scrambling: ciphertext was replayed as clear PES. Live and replayed packets now share one function. A replayed packet that is scrambled is dropped and reported; one after a continuity gap, and a PES short of its declared length, are reported as `DamageKind::MediaUnitDamaged` and still delivered, so a capture that opens mid-stream loses no track (audit R9-4, #4708).
- `CencEncryptStage` allocated per VCL NAL unit to read its slice header and the allocation ceiling in `tests/alloc_measurement.rs` had been widened from a quarter of the payload to a third to hide it; the stage reads every header through one scratch buffer it owns, the ceiling is a quarter again, the dated measurements are re-pinned (101 to 71 allocations, 6,576 to 5,152 bytes for `cenc`), and `encrypt_allocations_do_not_grow_with_the_number_of_slices` fails if allocations scale with the slices per picture (R4-5, #4696).
- The `transmux` binary, reading a forward-only input, started its output when the 1 MiB settle budget ran out even though a track had no sample yet, and placed that track at the origin when its first sample arrived, so standard input and a file gave different HLS, TS-HLS, LL-HLS and DASH outputs (the late track played early by the gap). The track is now placed at its real offset from the origin when its first sample arrives; a first sample before the origin starts at the origin with a warning on standard error naming the track (R4-2, #4697). `Segmenter`'s sibling `LlHlsSegmenter::set_start_decode_time` and `StreamingTsHlsSegmenter::set_start_decode_time` were no-ops for every track once any track held samples; they now act for a track that holds none itself.
- The `transmux` binary's DASH output wrote a final segment of zero duration (`S@d="0"`, an MPD that does not parse) for a track that ended before the last anchor boundary; the empty segment is no longer written (R4-2, #4697).
- A segment states its duration from one media type, preferring video, then audio, then the rest (RFC 8216bis, Media Segment formats, general rules; Apple's HLS Authoring Specification item 8.1 holds the sum to within a video frame). The `transmux` binary's fragmented-MP4 HLS playlist stated the longest track's span in each segment, so audio that outlasted the video made `#EXTINF` run long (3.091 s against 3.000 s of video; Apple's `mediastreamvalidator` reported "Playlist vs segment duration mismatch" for audio that led the video); it now states the segmenter's own `SegmentSummary`. `HlsPackager::render` stated the union of every track's span and now states the preferred type's. TS-HLS and LL-HLS already stated the anchor's span, which is this rule; the matrix's expectation of the union span was wrong (#4686).
- A segment in which the video has no samples (a flush or a timeline break between two groups of audio) was stated as zero seconds, and an LL-HLS segment of that kind listed no part, so a client could not read it back. `Segmenter`, `CmafMuxStage`, `StreamingTsHlsSegmenter` and `LlHlsSegmenter` now state such a segment from the audio (or other preferred type) that is in it, and `LlHlsSegmenter` emits its part with that span; a segment with no time at all lists one part of zero duration instead of none. `ts/m6-discontinuity.ts`, three E-AC-3 tracks across signalled timestamp discontinuities (its raw timestamps differ by 22 885 s because they jump, not because the tracks start apart), now reads back through every output (#4687).
- `StreamingTsHlsSegmenter` stated `SegmentSummary::start` as the segment's end; it states the first decode time of the track the summary names.
- A `max_pcr_fill` below the 40 ms maximum PCR interval (or zero) no longer marks every PCR packet with `discontinuity_indicator` and reports damage per sample: the limit acts as at least that interval, because a gap that needs no fill is never over the limit (#4680).
- Smooth output: a track whose samples precede the origin, or a repeated keyframe decode time, no longer gives two fragments one start time (which overwrote one staged file and failed the CLI run with no manifest). A track that begins before the origin is measured from its first sample (its durations survive), a fragment never starts before the previous one ends, and the CLI stages each fragment under its per-stream sequence number.
- Matroska: Blocks dropped for want of a codec configuration (AC-3 / E-AC-3) are reported with the track and the Block's own ordinal instead of a count in `ordinal` with no track: the first at once (so a live stream is not silent until it ends), and at most one more, for the latest, when the track announces or the input ends. The demuxer now mints a track's id at its first report rather than at announcement.
- The `transmux` binary's DASH output gave every track's first segment the anchor's start, so a track that started before the video (audio leading, as a TS capture often has) was stated one lead short: `mediaPresentationDuration` missed it and, with `SegmentTimeline`, the first `S@t` disagreed with the fragment's `tfdt`. A track that leads the anchor, or starts later than a `$Number$` template's default `@tolerance` (50 % of `@duration`, ISO/IEC 23009-1:2026 section 7) allows, now gets a `SegmentTimeline` stating its own first start, still addressed by number; the other inputs keep `$Number$` (R3-1, #4684).
- `DashPackager` stated `S@t` as 0 and `mediaPresentationDuration` as the longest track's summed durations for a single-Period MPD whatever the log's first segments started at; each Representation now states its own first start, `@presentationTimeOffset` carries the earliest start when it is not zero, and the duration runs from the earliest start to the latest end. A multi-Period MPD states its duration to the millisecond (rounded up) instead of rounded to a tenth of a second, which could end a tenth before the media (R3-1, #4684).
- The `transmux` binary read a forward-only input (standard input) and started the output on `TracksResolved`, before the last track's first sample: that track's offset was lost, a Matroska input with B-frames never got the negative-decode-time rebase, and a fragmented MP4 whose audio first appears after its second fragment lost the audio track. The output now starts once every announced track (an MP4's `moov` tracks included) has a timed first sample, bounded by the 1 MiB settle budget FLV and Program Stream inputs already use; a track that first appears later is reported on standard error instead of being dropped silently (R3-2, #4684).
- The `transmux` binary's FLV output wrote a second audio track into the one FLV audio stream, which no reader could play back; it keeps the first audio and the first video track and reports the others as dropped (#4684).
- The `transmux` binary's Smooth output wrote fragments as `<name>-<start>.m4s` beside a manifest whose `Url` said `QualityLevels({bitrate})/Fragments(...)`, so a client following the manifest found no file. Each fragment is now written at the path the standard pattern names for it, `QualityLevels(<bitrate>)/Fragments(<stream name>=<start time>)` under the output directory (moved there once the run has ended and the quality level's bitrate is known), and the manifest states that pattern; the CLI matrix expands every fragment from the manifest's own `Url` with `broadcast_smooth::expand_fragment_url` and opens the file (R3-3, R4-1, #4684, #4697).
- `MatroskaDemux` read an `A_AC3` or `A_EAC3` track (configured from its first Block) and let one damaged first Block abandon the track, or refuse a single-track file, though every later Block was good; the Block is now dropped with a `MediaUnitDropped` damage report and the track is configured from the next one that parses, within the existing hold limits (R3-5, #4684).
- The CMAF validator's `media.sample.non-sync-first` check now ends its sample-flags precedence at the init segment's `trex.default_sample_flags`, as it already did for durations; a fragment that left its flags to a non-sync `trex` default passed unflagged (R3-6, #4684).
- `Segmenter` stated a first segment of duration-less samples as long as its anchor's absolute decode time: the cut measured each span from the track's `tfdt` instead of the previous sample's decode time. The segment's and each track part's `duration` now follow the same clock as the cut decision (#4660).
- `SmoothSegmenter` and `SmoothPackager::package_track_fragment` stated the coded sample bytes as `SegmentSummary::bytes`, which is the size of the segment's bytes (a 22-byte payload in a 190-byte fragment); it is now the fragment's size, and `TrackPart::bytes` keeps the coded bytes (#4660).
- `LlHlsSegmenter` after a segment boundary (a `Flush`, `finish` or a keyframe cut): the part cutter's clock still stood at the sample before the previous segment's last drained part, so a duration-less sample's span after the boundary counted in the segment's stated duration but not in its parts, and a segment could state a span with no part and a sample in none. The part clock now resumes from the segment clock at the boundary (#4660).
- With `IvGen::Constant` and the default `ConstantIvSenc::Emit` the encryptor wrote `tenc` with a `default_constant_IV` beside `default_Per_Sample_IV_Size` 16, which GPAC reports as extra bytes; the constant IV now rides only in the `senc` entries there.
- The validator no longer reports `media.sample.zero-duration` and `track.tfdt.discontinuity` as errors on a segment whose `tfhd` and `trun` leave every sample duration to the init segment's `trex` default (GPAC `cmaf=cmfc` writes every segment this way): the duration is the `trun` value, else the `tfhd` default, else the `trex` default `validate_cmaf_track` reads from the init segment, and a span that cannot be resolved is not judged (#4548).
- `LlHlsSegmenter` cuts a part only where the presentation timeline is closed (no sample before the boundary presents after one from it on), so `EXT-X-PART:DURATION` is the part's presentation span and the parts add up to the segment's `EXTINF`. Video with B-frames was cut mid-reorder, which Apple's `mediastreamvalidator` refused as "Playlist vs partial segment duration mismatch"; a part boundary now waits until no later sample can present ahead of it, so a reordered stream's parts appear up to its reorder depth later, and a stream without reordering is cut as before. The segment's last parts are cut at the same closed boundaries. A playlist never states a duration the media does not have, so the 85% part floor and the part target yield to the tiling: a part is cut at the largest closed boundary at or below the target (the first above it when none lies below), states its true duration, and `PartInfo::finding` carries a `Damage` (`ll_hls::PART_TARGET_UNFIT`, kind `LimitReached`, the anchor track, the part's decode span and index) when that leaves it over the target or under 85% of it; the caller's part target is not altered (#4651).
- `MatroskaDemux` skips a zero-length laced frame (no sample can be made of no bytes) and reports `DamageKind::MediaUnitDropped`; the other frames of the Block keep their times (#4622).
- `Error::UnmuxableSubtitleTrack` no longer says the sample entry cannot be rebuilt (`TODO(#753)`): it is reachable only for a subtitle track with no ISOBMFF sample entry, and its documentation and message now say so (#4575).
- A sample of a track under an unrecognised protection scheme carries its protection itself, even when the file states no per-sample auxiliary data, so `Sample::opens_idr` and `LiveJoin` called on the sample alone read it as protected, not clear (#4608).
- `TrickPlayStage` carried protected samples as clear: the derived track now keeps `Sample::protection` (the sample is decryptable alone), and a protected sample on a derived track whose `TrackSpec` is clear is refused with `Error::CencUnexpectedSampleProtection` (#4608).
- `MatroskaDemux` takes the H.265 reorder depth for its decode timeline from the SPS (`sps_max_num_reorder_pics` of `HighestTid`) instead of observing the first access units, as it does for H.264; the first samples leave after `N` frames, not after the eight-unit probe (#4584).
- A track protected under an unnamed scheme was announced as cleartext with protected samples; it is now carried as above.
- The MP4 demuxer no longer rewrites NAL length prefixes of a protected sample (which desynchronised its subsample map); `CencDecryptStage` normalises them after decrypting.
- A Matroska track with `ContentEncryption` is abandoned (`AbandonReason::ContentEncrypted`) instead of passing ciphertext on as clear coded data (#4599).
- Table and clause citations in the DASH packagers follow ISO/IEC 23009-1:2026 (a Table 5 citation named the AdaptationSet table of the fifth edition; it is Table 6 in the sixth).
- A static `DashPackager` / `LlDashPackager` MPD with `$Number$` addressing states `@endNumber` on the `SegmentTemplate` of every Representation that is shorter than the Period, so a reader deriving the segment count from the Period duration (ISO/IEC 23009-1:2022 5.3.9.5.3) no longer derives a segment number that was never written (a 3.000 s video against a 3.042 s presentation derived four segments where three were written). The CLI matrix now checks, without an outside tool, that every segment address derivable from each DASH MPD was written and every written media segment is derivable (#4586).
- `Mp4Demux` applies each track's edit list to the `dts` and `pts` it emits, so the inter-track start an MP4 states (a leading empty edit, the media time the first media edit skips) is on the hub and survives every output: `fixtures/mp4/progressive/av-prog.mp4` demuxes with its video 23 ms after the audio, and the CLI reads back the same offset for all 11 outputs. A fragmented movie's `moov` list applies to the whole track. An edit list the shift cannot express (a non-continuous media edit, a rate other than one, a dwell) is reported as `DemuxEvent::Damage` and the rest still applies; a file with no edit list is unchanged (#4577).
- `StreamingPsDemux` carries the MPEG-1/2 audio streams of a Program Stream (`stream_id` 0xC0 to 0xDF) as `CodecConfig::MpegAudio` tracks, with the frames cut by their own length and stamped from the PES timestamps; they were dropped without a report, so every output of a Program Stream with MP2 audio had no audio (#4572). The `ts_demux` MPEG audio configuration is now `ts_demux::mpeg_audio_config`, one function for both demuxers.
- The `transmux` binary's progressive MP4 output keeps every track of the input: the plan pass fixed the track set at the demuxer's `TracksResolved`, which a fragmented MP4 raises before the audio track's first fragment, so the audio track was dropped without a report. A seekable input now takes one pass for its track set first (as every other output does), then the plan pass and the write pass (#4573).
- `MatroskaDemux` reads `A_AC3` and `A_EAC3` tracks as `CodecConfig::Ac3` / `Eac3` (they were opaque `Data`, so an AC-3 Matroska file could not be repackaged): the `dac3` / `dec3` come from the first Block, as the TS and PS demuxers build them from the first syncframe, through `ts_demux::{ac3_config, eac3_config}`, now the one home of that construction (#4571).
- The `transmux` binary's file sink appends each write at the end of the file: after a progressive MP4's first patch of an earlier box it wrote the following sample data at the patched offset, so the file's sample tables pointed at the wrong bytes and ffmpeg could not decode it (#4576).
- `MatroskaDemux` gives H.264 and H.265 video a decode timeline: `dts` was `pts`, so a stream with B-frames went backwards in decode order and broke every output that needs a monotonic one (FLV, Smooth, the HLS playlists against their segments, ffprobe durations). It is derived from the reorder depth (the SPS `max_num_reorder_frames`, else observed) as the RTP depacketiser already derived it, and a B-frame sample's duration is the step to the next decode time, not the gap to the next Block in storage order. The derivation moved out of the `rtp` feature to `dts_derive` (`rtp_dts` is gone; it had no public item), with the SPS frame period and reorder depth helpers; Matroska fixtures with B-frames change their demuxed `dts` and durations, and `MkvMuxStage` output for them (#4570).
- The `transmux` binary keeps the offset between the first samples of a programme's tracks in its CMAF-HLS, TS-HLS, LL-HLS, DASH, LL-DASH and Smooth outputs: each track started at its own zero, so audio that began 57 ms after the video began with it (`fixtures/ts/h264-aac.ts`). The tracks now share one timeline whose origin is the earliest first decode time (found by the pass over a seekable input that already reads the track set, or in the buffered start of a forward-only input), each track's first segment starts that long after it, and a DASH chunk's `tfdt` is the decode time of its first sample, not the segment boundary the Representations share (audio sample 41 of `fixtures/mp4/cmaf/av-frag.mp4` was at 1.009 s in the input and 1.000 s in the output); the MPD still states the shared grid. An input whose earliest decode time is negative (B-frame lead-in) is shifted so the earliest is zero in every output that cannot state a negative time (single-file CMAF and FLV clamped it, which moved the video 57 ms against the audio). The progressive output states the offset in its edit lists as before. The transform entry point `run_seekable_with` starts every track at zero as before: a transform owns its own timeline (#4569).
- The DASH `mediaPresentationDuration` the packager states is the longest track's total rounded up to the millisecond (it was rounded to the nearest tenth of a second, so `PT2S` for a 2.021 s Opus track, which a DASH-capable reader cut at 2 s, losing its last two packets), and the `transmux` binary's last chunk of each Representation states the track's real end, so the total is the presentation's true end (#4585).
- `MkvMuxStage` writes `CodecDelay` and `SeekPreRoll` for a track that has a pre-skip or a pre-roll (Opus, Vorbis): it wrote neither, so an Opus track repackaged to Matroska lost its 312-sample pre-skip and a reader played decoder fill (ffprobe `initial_padding` 0 against the input's 312). The `cli_matrix` oracle reads FFmpeg's `dash` demuxer by the rule it follows (it ends at the first representation that runs out of segments; FFmpeg's own `dash` muxer output reads back 130 of 131 audio packets through it), proves the Representations exact one by one, requires the stated `mediaPresentationDuration` to cover every sample's presentation end (a reordered video track ends later than its last decode time), and clamps negative stream starts (a codec delay) at zero; the `transmux` binary's last DASH chunk of a Representation states its presentation end, so `mediaPresentationDuration` covers a B-frame track's last picture (`PT3.042S` -> `PT3.08S` for `fixtures/mp4/progressive/av-prog.mp4`).
- WebM/Matroska Opus was written to MP4 with a `dOps` of `Version` 1, copied from the `OpusHead` version (which is 1); the Opus-in-ISOBMFF box is `Version` 0 and an independent reader refused the file. The Matroska demuxer builds the box with `isobmff::opus::OpusSpecificBox::from_opus_head` and the sample-entry writer always writes `Version` 0; `MkvMuxStage` rebuilds the `OpusHead` with `to_opus_head`, so MP4 to Matroska returns a byte-identical header. A `dOps` read with another version is kept, reported as a `Damage` (`opus-dops-version`) and written back as 0. The `vp9-opus.webm`, `vp9-opus.mkv` and `vp8-opus.webm` hashes in `sweep_output_golden` are re-pinned (`0xfec110a63d715331` and `0xc16795161aa8e4d4` before); only the `dOps` version moved. `ffprobe` oracle tests read the produced audio and video tracks.
- `codec_parameters_from_track` dropped the coded width and height of an AV1 and a VP9 track, so they were lost on a round trip through the codec bridge (`track_spec_from_codec_parameters` refused them). Every video codec the bridge names now keeps its dimensions.
- The AAC `esds` an SDP `fmtp` builds carries `ES_ID` 1 (`isobmff::mp4esds::AUDIO_ES_ID`), the one audio `ES_ID` every other path uses, not 0; the `h264-aac.mkv` and `hevc-aac.mkv` demux hashes and the sdp-tracks goldens are re-pinned for it (#4422).
- The Program Stream demuxer built its `avcC` without the chroma format and bit depths, so a High 4:2:2 or 10-bit stream got a different record and RFC 6381 string than the same SPS from a Transport Stream. Both demuxers (and the TS path's `hvcC`) now build the record through `broadcast_bitstream::codec_config_ext`, whose trailer gate is the one the serializer emits (#4416).
- The H.264 Program Stream path held the elementary-stream bytes before the first start code twice (its own scan buffer and the splitter's); it reads the offset from `AccessUnitSplitter::first_start_offset` and holds them once (#4349).
- A forward-only `MatroskaDemux` discards the bytes of an element the reader skips (`Attachments`, `Tags`, `Void`) as they arrive instead of buffering all of it until the next read position (#4341).
- `RtpClockOrigin::timestamp_after` reduced the 90 kHz tick count modulo 2^32 only by saturating at `0xFFFF_FFFF`, so an RTP stream open past about 13.3 hours froze its timestamp; it now wraps (#4478).
- The progressive muxer takes an owned buffer from the writer (`moov`, trailer) as `Bytes` instead of copying it again (#4363).
- `CencEncryptStage` kept one AES-CTR counter range per sample for the life of the stage (about 48 bytes a sample, about 3 GB a week on a live stream). Under `IvGen::Counter` the counters are issued monotonically, so it now keeps only the high-water range and refuses any start below it; the state is O(1). Explicit IV lists stay fully checked and are bounded by the caller's list (#4355).
- `StreamingTsDemux` bounds the probe/parked backlog of all PIDs together by the caller's `max_probe_backlog_total_bytes`: a PMT naming thousands of PIDs no longer multiplies the per-PID bound; the PID whose backlog takes the total past it is abandoned (`TrackAbandoned { BudgetExceeded }` and a `TrackDropped` damage) (#4338).
- A forward-only `Mp4Demux` over a progressive (fast-start) MP4 emits as it goes (#4333): a batch is sealed once it spans the caller's `read_window` (or the reader's `max_need_bytes` without one) and as soon as its bytes are buffered and the next sample's are not; its demand asks only for the bytes the next unit needs; the batch span is kept as samples join it instead of being recomputed over the whole batch for every sample. The `transmux` CLI reads standard input with a 1 MiB window.
- `MatroskaDemux` no longer holds every Block of the later tracks while an earlier-declared track sends nothing (#4339): past the caller's `max_held_bytes` a silent track is announced from its declared config (or dropped with a `TrackDropped` damage when its config needs a frame it has not sent), and the held Blocks flow.
- SEI parse findings no longer build up for the life of a stream (#4346): `Mp4Demux` reports an in-band track's per-sample SEI findings as damage with that sample, and `StreamingPsDemux` drains its display tracker's findings with the stream's other damage.
- `RtpStreamDepacketiser` remembers the presentation times of the newest reorder window plus reorder depth of access units only: a wire timestamp that keeps falling no longer grows that table for the life of the session (#4344).
- `Mp4Demux` no longer fails the whole demux on a sample in a fragment-level `seig` group, and no longer drops the track: the group is carried on the sample (see Added) (#4461).
- A PMT ES_info loop ending in one stray `0x6A`/`0x7A`/`0x7B` byte no longer reclassifies a PES-private stream as AC-3/E-AC-3/DTS: a tag without its length byte is not a descriptor, while a header whose body overruns the loop still counts, as before #4291 (#4458).
- `StreamingPsDemux` holds nothing that grows with the input (#4334, #4335, #4336, #4337): an H.264 stream with no valid SPS/PPS, and a stream that waits for an earlier stream that never configures, hold at most `max_held_samples`/`max_held_bytes` before the stream that cannot announce is dropped with a `TrackDropped` damage (the others play); an announced stream with no decode timing resolves its held units at the same bounds; an MPEG-2 picture or H.264 unit past `max_unit_bytes` is dropped with a `LimitReached` damage and the stream resynchronises on the next unit, instead of growing (MPEG-2) or failing the demux (H.264); the `picture_start_code` search resumes where it stopped; an AC-3 substream with no syncframe within `max_probe_bytes` is dropped and reported, bytes that cannot begin a syncword are discarded in one pass, and its queued PES timestamps no longer grow. A failed AC-3 substream no longer queues timestamps for every later PES.
- `Mp4Demux` reads no byte of the input for a sample whose data `isobmff`
  reports in another file (`SampleLocation::External`, a `url `/`urn ` data
  reference without the self-contained flag); the reader's
  `external-data-reference` damage says so, where those samples used to be
  dropped or read from the wrong offsets (#4301).
- `TsMuxStage` frames a PES header through `mpeg-pes` (`PesPacket` with a
  `PesHeader`) instead of hand-building it, so the muxer and the demuxer share
  one implementation of the header and of the `PES_packet_length` form
  (ISO/IEC 13818-1 §2.4.3.7). Video still writes the unbounded `0` form and
  audio/data the exact length, so every output byte is unchanged.
- `StreamingPsDemux` and `StreamingTsDemux` keep a stream's PTS and DTS on
  one unrolled 33-bit timeline. Each was unrolled on its own chain, so an
  access unit whose DTS sat just below 2^33 and whose PTS sat past it (a
  B-framed stream crossing the wrap, about 26.5 h into a recording at
  90 kHz) came out with a PTS a whole modulus behind its DTS, and the TS
  muxer refused it with `CompositionOffsetRange`. The PTS is now the DTS
  plus the wrap-correct signed distance (`clock33::signed_distance`), and a
  PTS-only stamp unrolls on the same chain.
- `Mp4Demux` pairs every degradation it signals. A malformed or truncated
  fragment it skips used to publish only the `InputDegraded` signal; it now
  publishes the reader's `Damage` report for the same fault too, so one
  fault is one report with no emitter left unpaired.
- `StreamingTsDemux` reports a timeline break for **every** track whose
  decode timestamps stepped, not only the audio one (issue #4196). The
  `DiscontinuityKind::TimelineReanchored` event is per track by its own
  contract (`DemuxEvent::Discontinuity::track`), so a video or data track's
  backward `dts` now raises it too, immediately after that track's last
  old-base sample, carrying the pid and packet index that began the new time
  base. Only a step between two **wire** decode stamps is a break: a value
  interpolated forward for an unstamped PES (§2.4.2.6) that overshoots the
  next real stamp is a guess being corrected, and a wire stamp still behind
  the program's running PCR is a track-local shift, not a program timeline
  break. Each break also publishes the `DamageKind::TimelineRepaired` report
  the best-effort rule requires for a repaired timeline, with the track, the
  new media time and the packet's byte offset — and a signalled discontinuity
  whose rebase lifts a track's timeline now publishes that report as well.
- The streaming demuxers forward every parse failure `broadcast-bitstream`
  tolerates as `DemuxEvent::Damage` (issue #4196): a rejected parameter set
  (already reported), a malformed SEI in the display walk, HDR metadata that
  does not parse, an audio frame whose header fails, and an access unit the
  Program Stream splitter cannot delimit. Each report names the structure, the
  track (when resolved), the media time and the byte offset. A caller that
  fails on the report stops there with the same `Damage` inside the error.
- No output refuses a timeline break that moves time backwards (issue #4154).
  `SmoothSegmenter` rebases the affected track onto the fragment timeline it has
  already written — the first fragment after the break continues from that
  track's last start plus its last duration, and later fragments keep their
  spacing — so its `tfxd` and the Manifest's chunk times stay on the one
  forward timeline a client accumulates (MS-SSTR §2.2.2.6). `MkvMuxStage` does
  the same for its Block timestamps, so the `Cues` written after the break and
  the patched `Info.Duration` describe one non-decreasing timeline (RFC 9559
  §11, §12). A forward jump keeps being stated as given. `PlanPass` maps a break
  the same way for a progressive MP4, whose `stts` can state a decode time only
  as the sum of the preceding durations (ISO/IEC 14496-12:2026 §8.6.1.1), and
  `ProgressiveMuxStage` accepts the mark, so the CLI's `-f progressive` and
  `-f cmaf` byte outputs write a file over a capture whose timeline breaks
  where the CLI used to fail; its plan also continues a backward step inside
  one track that no signalled break named, rather than stating a track
  presentation duration shorter than the samples it holds. The arithmetic is one shared `BreakRebase`, the
  mapping FLV/RTMP already applied; a break that names every track now marks
  each track's next fragment, not only the first one's.
- The `transmux` CLI forwards a demux discontinuity to the output stage
  (issue #4147). `DemuxEvent::Discontinuity` becomes `MuxInput::Discontinuity`
  once the decode-order interleave has released every sample the break follows,
  so a segmenter marks the cut that starts after the break. A CMAF-HLS playlist
  now writes `#EXT-X-DISCONTINUITY` for a segment the segmenter marked (it
  rendered every segment as continuous) and `#EXT-X-DISCONTINUITY-SEQUENCE`
  stays `0` for the complete playlist; the TS-HLS playlist already carried the
  tag once the mark reached it. `tests/it/cli_discontinuity.rs` pins both
  against two plays of `fixtures/ts/h264-aac.ts` back to back, whose seam is a
  real backward jump of the 90 kHz timeline.
- `TsMuxStage` signals `MuxInput::Discontinuity` instead of refusing it
  (issue #4147): the next packet of each affected elementary PID — on the PCR
  PID, the packet carrying the new time base's first PCR — carries the
  adaptation-field `discontinuity_indicator` (ISO/IEC 13818-1 §2.4.3.5),
  gaining an adaptation field where it had none. `track: None` marks every
  announced PID, `track: Some(id)` only that track's; PSI packets stay
  unmarked and the continuity counters keep counting (§2.4.3.3). The CLI's
  `-f ts` output therefore remuxes a capture whose timeline breaks, where it
  used to fail; `-f dash` opens a new Period at the break.
- `DisplayGeometry::from_mpeg2_es` and the MPEG-2 geometry probes reject a
  `sequence_header()` with a zero size value (`broadcast-bitstream` now enforces
  H.262 §6.3.3), so an invalid stream recovers no geometry instead of a 0-pixel
  one; the TS/PS path then leaves the codec undecided as it does for a stream
  with no sequence header, and an MP4 sample refines nothing.
- `RtpStreamDepacketiser` keeps every access unit and gives each one its decode-step duration. A sequence gap now drops the unit under construction and, when the lost packet's marker bit says its unit continued, the remainder of that unit too, so a partial access unit is never handed downstream as a sample; the final unit's duration falls back to the smallest positive decode step rather than the last one. The marker bit ends an access unit for AAC as well as H.264 (it previously waited for the next packet's timestamp change), and a declared reorder depth of zero is honoured.
- The CLI's `--decrypt` streams: the demux events pass through `CencDecryptStage`
  on their way to the muxer (`CliStream` owns the stage and feeds every
  `Track`/`Sample` into it), so each protected sample is deciphered and written
  one at a time. The former path read the whole file into memory, decrypted it
  into a whole `Media` and re-muxed that into an in-memory fMP4 buffer before
  demuxing it again; `mp4_collect`'s whole-image bridge is deleted with it.
  Issue #953's conversion — a CENC fragmented MP4 to MPEG-2 TS — is pinned by
  `tests/bench_953.rs`, which generates a protected file one sample at a time
  (soak-gated at 2 GiB, a small size on every run), runs the same `cli::run` the
  binary runs under a per-thread 128 MiB cap, and checks the output TS carries
  every sample and that the first and last samples of each track decrypt to the
  generator's cleartext bytes. Measured on a debug build: 2 148 690 736 input
  bytes to TS in 258.5 s, peak **26 324 407 bytes (25.1 MiB)**; the pre-fix path
  peaked at 257 973 788 bytes on a 34 606 288-byte input, the same ~7.5× ratio
  behind the issue's 6.66 GB.

## [0.33.0] - 2026-11-22
### Breaking
- **BREAKING:** `HEVCDecoderConfigurationRecord::is_valid_length_size` is removed. It had no caller (the parser validates `lengthSizeMinusOne` against `VALID_LENGTH_SIZES`; the VVC record keeps its own, used copy) and its doc comment described an unrelated reserved-bit rule, so it was a dead, untested duplicate public API (audit 23 finding 268, #3781).
- **BREAKING:** `TrackFragmentBox::into_bytes` is removed (unused; use `Serialize::try_to_bytes`) (#3698).
- `BitReader::read_bits` reports an over-wide field (`n > 64`) as `Error::InvalidValue`, the class `VvcBitReader::bits` and `bit_error` already use, instead of `Error::BufferTooShort`; a caller matching the short-buffer variant for that input sees the new class (#3998).
- **BREAKING:** builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `broadcast-dash` 0.2 -> 0.3, `broadcast-hls` 0.8 -> 0.9, `broadcast-smooth` 0.2 -> 0.3, `cc-data` 0.10 -> 0.11, `container-probe` 0.5 -> 0.6, `dvb-si` 15 -> 16, `mp4-emsg` 0.8 -> 0.9, `mpeg-pes` 0.9 -> 0.10, `mpeg-ps` 0.9 -> 0.10, `mpeg-ts` 0.9 -> 0.10, `rtmp-runtime` 0.11 -> 0.12, `rtp-packet` 0.8 -> 0.9, `scte35-splice` 7 -> 8). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch.

### Added

- Optional `motion-imagery-metadata` feature: `LocalSetItem::value_typed()` returns `motion_imagery_metadata::St0601Value`, the item value decoded per the MISB ST 0601 tag table by the separately released `motion-imagery-metadata` crate (built on the `misb` crate by Matt Busel, #3955). transmux keeps only the KLV framing.

### Changed
- Internal: error types derive `thiserror::Error` in place of hand-written `Display`/`Error` impls (messages unchanged) (#3974, #4020).
- Internal: the public `bitreader::BitReader` (Exp-Golomb `ue`/`se`, RBSP unescape) stays a thin wrapper, now resuming `broadcast_common::bits::BitReader` at its position for each read; the `vvcC` record reader holds a shared `BitReader`; the FLV and `test_bits` test bit writers use `broadcast_common::bits::BitBuf`. No private bit cursor remains; public API, results and errors are unchanged (#3961).
- Hex and base64 go through `broadcast_common::{hex, base64}`; the direct `hex` and `base64` dependencies are removed. Output is unchanged (#3957).

### Fixed

- The TS demuxer reads a PPS id through `broadcast_bitstream::nal::pps_pic_parameter_set_id` instead of its own bit reader (#4420).
- The BER-OID documentation no longer claims every ST 0601 tag fits one byte: tags 128..=143 take two-byte keys (contributed by Matt Busel, #3955).
- An over-wide `BitReader::read_bits` request is `InvalidValue` with its field, width and reason, and leaves the cursor where it was (#3998).
- The `vvcC` record reader no longer swallows an error from its byte skip or advances its cursor unchecked over `ptl_reserved_zero_bit` padding: the skip's error is propagated, a length that would overflow the byte cursor is a typed `BufferTooShort` instead of a panic, and alignment reads its padding bits (#3999).
- 192-byte M2TS source packets demux: the resynchroniser now locks at the 192-byte stride and strips the 4-byte `TP_extra_header`, so `TsDemux` yields the tracks `fixtures/ts/m2ts-192.m2ts` really carries instead of nothing (#3988).
- **`av1C` byte-2/3 flags, the mandatory marker bit and the presentation-delay field are pinned.** The only oracle record had profile 0, tier 0, 8-bit, chroma 1/1 and no delay, so a flipped mask or shift on any of those bits (or a missing marker check) shipped. Hand-built records now decode each flag on its own and together, reject a clear marker, assert `bit_depth()`/`rfc6381()` and re-encode byte-exactly (audit 23 finding 216, #3721).
- **The buffered-NAL cap is a literal 64 MiB and its boundary is exact.** The old cap test derived its loop count from the constant, so a `*` become `+` (~1 MiB) still passed and would have rejected a real 4 MiB IDR. A 4 MiB NAL is now accepted as one access unit, the constant is asserted, and exactly the cap is accepted while one byte more is the typed error (audit 23 finding 217, #3722).
- **HEVC access units split on `first_slice_segment_in_pic_flag` without an AUD.** The flag sits after the 2-byte NAL header, but nothing exercised an AUD-less HEVC stream, so reading the second header byte collapsed every slice into one AU. VPS/SPS/PPS, an IDR and three TRAIL slices now yield three AUs with the continuation slice in the third (audit 23 finding 218, #3723).
- **VVC access-unit splitting is pinned.** No test used `NalCodec::Vvc`, so a VCL range become `>` or the AUD type become `!=` split a VVC stream at every NAL. An `AUD SPS PPS IDR AUD IDR` stream now yields two AUs, and prefix APS/SEI start the next AU while suffix APS/SEI, EOS and FD trail the picture (audit 23 finding 219, #3724).
- **An AUD closes an access unit that has no VCL yet.** Every AUD test put the AUD after a slice, where the fallback split gives the same result; `AUD SPS AUD IDR` now yields two AUs for both AVC and HEVC (audit 23 finding 220, #3725).
- **HEVC reserved and unspecified suffix NAL types trail their picture.** Types 45..=47 and 56..=63 had no coverage, so an `||` become `&&` made them start a new AU; they now stay in the first AU while the prefix-class type 41 starts the next one (audit 23 finding 221, #3726).
- **`finish()` on a stream that never primed emits nothing.** With an `&&` become `||`, leading junk before any start code was flushed as a bogus access unit; a junk-only stream now drains empty in both the streaming and one-shot forms (audit 23 finding 222, #3727).
- **HE-AAC overrides target only fMP4-muxable audio tracks.** The only test passed an empty track list, so an `&&` change or a dropped `!` could select a video or non-muxable data track and mis-apply (or refuse on) the wrong track. `Index(0)`/`TrackId(258)` now pick the AAC track and leave video/data byte-identical, `Index(1)` is unmatched, and a declaration on non-AAC audio is refused (audit 23 finding 223, #3728).
- **An aggregated AAC packet's group delta is split exactly.** A `>`→`<` used a smaller earlier observed step instead of the group's own forward delta, a `*`→`+`/`/` on the declared count gave wrong per-AU durations, and a `+`→`*` in the last-AU test dropped the remainder. Three AUs over 3000 ticks now give `[1000,1000,1000]`, 3001 gives `[1000,1000,1001]`, a backward timestamp with declared 1024 gives `[1024,1024]`, and with a 2000-tick step gives `[1000,1000]` (audit 23 finding 318, #3837).
- **A repeated timestamp is not a reorder, and the smallest positive step drives unresolved durations.** An equal consecutive timestamp could raise `NonMonotonicTimestamp` (`<`→`<=`) and enter the reorder window (`<`→`<=`), changing when AUs are emitted; a `&&`→`||` made the frame-period estimate the last positive step rather than the smallest. A repeated-timestamp stream now emits `[0,3000,3000,6000]` with 3000-tick durations and one AU per push, and a `5000,1000,2000,4000` reorder resolves the 5000 head with 1000 ticks (the smallest step, not 2000) (audit 23 finding 317, #3836).
- **The reorder window's depth release and 256-AU drop bound are pinned.** With a known frame period and a head whose successor is further away, the window released a full AU early under `>=`/`==`; the drop bound was never exercised at 256 vs 257. Sixteen descending AUs now emit nothing (seventeen resolve the window), two AUs resolved in one call keep their successors after pruning, and reaching 257 pending drops exactly the oldest AU while 256 drops none (audit 23 finding 316, #3835).
- **Flushing several pending AUs spaces them by the per-AU duration.** An `&&`→`||` routed a non-reordered H.264 track through the reorder resolver (using the declared 3600-tick period instead of the observed 3000), and a `*`→`+` collapsed the spacing for index >= 1, giving the last AUs of a stream wrong timestamps. Three aggregated AAC AUs now flush to `[t, t+1920, t+3840]`, and a non-reordered H.264 flush keeps the observed duration (audit 23 finding 315, #3834).
- **The declared AU durations, the SPS reorder depth and `known_duration` precedence are pinned.** The VUI frame period (`2 * num_units_in_tick / time_scale`) and the AAC frame length feed every duration with no value assertion, a zero `time_scale` divides by zero under an `&&`, and a declared `max_num_reorder_frames` was never consumed. A 1001/60000 SPS now yields 3003 (odd 60001 too), `time_scale` 0 falls back without panicking, a period rounding to zero declares nothing, 44.1 kHz AAC at 90 kHz yields 2090, and an SPS declaring depth 2 offsets the first DTS by two 3600-tick periods (audit 23 finding 314, #3833).
- **The Sender-Report wallclock arithmetic, skew refusal and rejection counter are pinned.** The offset's sign, the fewer-than-two-anchors rule, the one-hour `WallSkewExceeded` spread, round-half-up of start ticks and the zero-NTP counter were unasserted, so A/V offsets could be negated and skew never refused. Tracks whose SR RTP timestamps differ from their first AUs now assert A `0` / B `24000`, a 0.5-tick offset rounds up to 1, one anchor returns empty, spreads of 3601 s and 3600 s are refused and accepted, and the counter goes 0→1→2 (audit 23 finding 313, #3832).
- **An SSRC change and a single wild forward jump are pinned.** A `||`→`&&` would keep the old sequence state across an SSRC change (RFC 3550 §8.2) and report loss, and deleting the `WildJumpArmed` arm would hold a stray far-ahead packet that later surfaces as a gap. A mid-stream SSRC change now delivers three AUs with no signal, and a lone seq-30000 packet between in-order runs yields nothing, is never delivered, and raises no gap (audit 23 finding 312, #3831).
- **The 4 MiB access-unit buffer cap and `Stage::demand` are pinned at the boundary.** Only a runaway FU-A run was asserted to error eventually, so the cap's value (a `*`→`+` lowers it to ~1 MiB and truncates legitimate large IDRs), the exact-cap success (`>`→`>=` errors one byte early), and the saturated demand (`>=`→`<`, or a constant `Default`) were unobserved. Exactly 4 MiB of same-timestamp packets is now accepted with saturated demand, one more byte errors with that cap and resets the buffer, and a 2 MiB AU is accepted (audit 23 finding 311, #3830).
- **A slice's `slice_type` bound, its own PPS selection and repeated field slices are pinned.** `slice_type` 9 was never parsed, `peek_pps_id` could return a constant so a slice naming PPS 3 parsed against PPS 0, and an AU with two identical field slices could be misclassified as a frame. Values 9 and 10, two PPS with different entropy modes selected by the slice, and repeated versus mixed-parity field slices now assert the exact result (audit 23 finding 321, #3840).
- **The PPS id/group bounds and every slice-group map type are pinned.** Only a default PPS walked the map-type-6 arm, so `pps_id` 255, `sps_id` 31 and `num_slice_groups_minus1` 7 could be rejected at their inclusive maxima, an `||` could hide one out-of-range id, and a deleted map-type arm would misread `redundant_pic_cnt_present_flag`. The boundaries and map types 0, 2, 3, 5 and 6 now assert the flag and the unchanged entropy mode (audit 23 finding 320, #3839).
- **High-profile SPS scaling lists no longer shift every later field.** No committed SPS carried a non-trivial `seq_scaling_matrix_present_flag`, so `next_scale = (last_scale + delta_scale + 256) % 256` and its early-termination rule were unobserved; a wrong operator reads the wrong number of `delta_scale` values and misreads width, height, VUI timing and reorder depth. A synthetic High-profile SPS with list 0 `+8, -16` and list 1 `-8` now asserts 320x240, 1001/60000 timing and `max_num_reorder_frames` 2 (audit 23 finding 324, #3843).
- **A splice past a reseeded track's end reads its end decode time, not the duration sum.** Only a cut inside a track was tested, so a split at or after the last sample could reconstruct the boundary as `start_decode_time + Σ durations` and resume the base timeline in the wrong place when absolute `dts` diverge after a `tfdt` reseed. An audio-like track at absolute `dts` 0/5000 (durations 100) cut past its end now reports the 5100-tick end decode time, not 200 (audit 23 finding 323, #3842).
- **Smooth AAC 3-, 4- and 5-channel configurations are pinned.** Only mono, stereo, 5.1 and 7.1 were asserted, so a deleted Table 1.19 arm would have rejected those counts as `UnsupportedCodec`. The literal ASC bytes `11 98`, `11 A0` and `11 A8` (and the parser's channel counts) are now asserted (audit 23 finding 322, #3841).
- **Crop and default-display windows are pinned at equality and on a single oversize axis.** A crop that consumes the whole picture must keep the zero-size rect (only a strictly larger total falls back), and an oversize on one axis alone must still fall back, for AVC `frame_cropping`, HEVC `conformance_window` and HEVC `default_display_window` (audit 23 finding 325, #3848).
- **HEVC `frame_field_info_present` inference requires both source flags.** Constraint-flag combinations that set only `progressive_source`, only `interlaced_source`, both and neither now pin the §E.3.1 `&&` (audit 23 finding 326, #3849).
- **The AVC POC-cycle 255 and HRD `cpb_cnt_minus1` 31 boundaries are pinned.** 255 ref frames and 31 `cpb_cnt_minus1` decode through to the fields after them, while 256, 32 and 40 stop the walk (audit 23 finding 327, #3850).
- **AVC and HEVC VUI frame rates and a zero `num_units_in_tick` are pinned.** 1001/60000 yields 29.97 and 59.94, and 0 yields no frame rate while still exposing the zero tick count (audit 23 finding 328, #3851).
- **The HEVC HRD walk's low-delay branch, cpb bound and sub-layer consumption are pinned.** Three sub-layers with `sub_pic_hrd_params` (one low-delay, one carrying a cpb count, a final fixed-rate one) now report the last sub-layer's value, and `cpb_cnt_minus1` 31/32 are separated (audit 23 finding 329, #3852).
- **HEVC `scaling_list_data()` is walked through to the VUI.** Every size id and both prediction modes now reach a timing field placed after the scaling list (audit 23 finding 330, #3853).
- **HEVC inter-RPS derivation (7-61/7-62) and the 64-set bound are pinned.** Chained predicted sets with both delta signs and mixed `use_delta` flags reach the VUI, and 64/65 sets are separated (audit 23 finding 331, #3854).
- **HEVC explicit RPS accumulation, the 16-entry bounds and the long-term POC width are pinned.** 16/17 pictures on either side, a derived set growing to 17, the negative/positive accumulation feeding a prediction, and `log2_max_poc_lsb + 4` bit entries all reach the VUI or stop it (audit 23 finding 332, #3855).
- **Every `hvc1` constraint byte and the multi-sub-layer PTL padding are pinned.** A distinct nonzero byte at all six positions renders the exact `.91.A2.B3.C4.D5.E6` suffix, and a two-sub-layer PTL decodes its dimensions and profile (audit 23 finding 333, #3856).
- **`stpp` non-empty schema/aux strings and extra child boxes round-trip.** Both strings and three children (an 8-byte empty box, a size with a nonzero third byte and one with a nonzero second byte) survive byte-identically, and a child size below the header stops the walk (audit 23 finding 334, #3857).
- **The STAP-A NAL header and 16-bit size boundary are pinned.** The F bit, the maximum NRI and type 24 are asserted for mixed-NRI and forbidden-bit aggregates, and a 65 535-byte NAL is accepted while 65 536 is refused, so an operator slip can no longer corrupt the header or truncate a size prefix unnoticed (audit 23 finding 299, #3818).
- **The FU-A and KLV per-packet payload budgets are pinned.** A 499-byte NAL at MTU 100 must split into 86-byte fragments never exceeding the MTU, and an MTU of exactly the header (14 for FU-A, 12 for KLV) must return the documented `InvalidInput` rather than panicking on a zero budget (audit 23 finding 300, #3819).
- **The 32-bit RTP timestamp unroll is tested across the modulus and at both half-range boundaries.** Forward and backward wraps, the exactly-half-range step, a large first timestamp and a small B-frame backward step are now asserted, so a broken wrap constant or init would show as a wrong decode time (audit 23 finding 301, #3820).
- **Equal consecutive presentation timestamps raise no reorder warning, and zero decode steps reuse the right duration.** The seed, the last-AU delta and the previous-nonzero fallback are asserted on explicit timestamp series, so a bogus reorder warning or a zero duration can no longer reach a muxer (audit 23 finding 302, #3821).
- **Every RTP error-mapping arm, the base64 invalid-byte arm and the placeholder AVC length prefix are asserted.** A deleted arm now fails a test instead of falling through to a generic message, and depacketising H.264 without a config pins `length_size_minus_one` to 3 (audit 23 finding 303, #3822).
- **A timestamp-change flush with an empty reassembly buffer emits no empty unit.** A video AU without a marker and a KLV padding-only packet ahead of a timestamp change now assert that only real units come out (audit 23 finding 304, #3823).
- **The STAP-A and FU-A length boundaries are pinned.** A zero-size STAP-A entry is accepted while a truncated size prefix is `BufferTooShort`, and a two-byte FU-A header with an empty body is valid while a one-byte one is refused (audit 23 finding 305, #3824).
- **AAC-hbr multi-AU, size-mismatch and stale-run paths are asserted.** Three AU headers must yield three exact AUs, a continuation declaring a different size must restart the run, and a later timestamp must drop an incomplete one, so a mis-counted or glued AU cannot pass (audit 23 finding 306, #3825).
- **An RTCP SR-derived lane target is not overwritten by a later RTP-Info arrival.** The precedence guard is now exercised with an existing target, as is a small positive correction that must snap immediately (audit 23 finding 307, #3826).
- **Field-coded depth and `set_declared` are asserted at the value level.** `frames * 2 + 1` capped at 16, and a declaration that applies only before the first sample, are pinned so PAFF spacing or a late config cannot silently change (audit 23 finding 308, #3827).
- **Depth growth, its cap and duplicate-PTS probing are pinned.** Each inversion grows the depth by exactly one to 16, the exceed events report it, and duplicated presentation times no longer inflate the probed depth (audit 23 finding 309, #3828).
- **`DtsDeriver::anchor`'s step fallback tiers and `pop_last` handling are pinned.** A zero period, a zero window gap and a zero held duration each fall through to the next tier, and only the last held sample consumes the window entry (audit 23 finding 310, #3829).
- **An AAC-hbr fragment plus its headers fills, but never exceeds, the MTU.** No test bounded the packet size, so the payload budget could be wrong and fragment a real AU into oversized or needlessly tiny packets. A 500-byte AU at MTU 100 now fragments as `84x5 + 80`, every packet is at most 100 bytes, a 17-byte MTU yields one-byte fragments, and a 16-byte MTU is refused (audit 23 finding 298, #3814).
- **The dynamic payload-type allocator hands out 127 and only then reports exhaustion.** The upper boundary had no test, so a valid type 127 could be refused or an invalid 128 handed out; the full 31-type run (96..=127 minus the KLV type) and the following `None` are now pinned (audit 23 finding 297, #3813).
- **Every `RtmpFlvError` variant renders its diagnostic text.** `Display` was never asserted, so it could return an empty string for all variants; the truncation message is now exact and the chunk-size, message-size and field-overflow messages carry their numbers (audit 23 finding 296, #3812).
- **`rbsp::unescape` only drops a `03` after two zero bytes.** No test fed a non-zero byte between a zero and a `03`, so the second-zero guard could be dropped and `00 05 03` silently rewritten to `00 00`; the non-match, the match, the trailing triplet and a leading `01` are now pinned (audit 23 finding 295, #3811).
- **A `dOps` body that stops inside the channel-mapping header is a `BufferTooShort`, not a panic.** With a non-zero `ChannelMappingFamily`, 11- and 12-byte bodies now report the missing two-byte header and a 13-byte body with a 2-channel map reports the missing table (audit 23 finding 294, #3810).
- **`HevcNalArray` reports the sum of its entries and keeps both header bits.** Tests only read `numNalus`, so `serialized_len` could multiply, `array_completeness` could be dropped or `nal_unit_type` forced to `0x3F`; a two-entry array now pins `15`, `0xA1`, `00 02`, and an incomplete array pins `0x21` (audit 23 finding 293, #3809).
- **`HevcNalUnit::decode_sps` treats a 0/1-byte NAL as headerless but decodes a 2-byte SPS-typed one.** The short-NAL boundary was untested, so an empty NAL could panic on `self.0[0]` or a 2-byte SPS-typed NAL could be skipped; both sides are now pinned (audit 23 finding 292, #3808).
- **An SPS that decodes to zero width or zero height is not a valid parameter set.** The `is_ok_and(width > 0 && height > 0)` guard had no input that decodes to zero geometry, so each operator could invert and let a fully cropped set through; hand-built AVC and HEVC SPS values cropping the whole width (and the whole height) now decode to `0` and are rejected (audit 23 finding 291, #3807).
- **Parameter-set validity accepts the exact maximum length and the smallest real PPS.** The length boundaries had no test, so the maximum record length could be refused, a 1-byte `[0x68]` accepted as a PPS, or a real 2-byte PPS rejected; all four boundaries are now pinned (audit 23 finding 290, #3806).
- **A short ATSC caption SEI is ignored instead of panicking.** The fixed-offset reads behind `payload.len() < 8` and `cc.len() < 2` had no short-payload test; a 3-byte, 7-byte and header-only payload now assert no output and no panic, while a complete `cc_data()` block still appends its six bytes (audit 23 finding 289, #3805).
- **A SEI message whose `payloadType` byte is `0x80` is read, not mistaken for trailing bits.** `more_rbsp_data()` only treats `0x80` as `rbsp_trailing_bits` when it is the last byte, but no test had a message of type 128; a type-128 and a type-5 message in one body now both survive `sei_messages` (audit 23 finding 288, #3804).
- **An HEVC SEI `payloadType` at or above 255 is encoded as its `0xFF` run and read back exactly.** Every tested type was below 255, so the `payloadType` escape loop's decrement was unobserved; type 300 now asserts the `FF 2D` run and a three-message round trip through `sei_messages` (audit 23 finding 287, #3803).
- **The AVC access-unit scan reports the real SPS geometry and both in-band parameter sets.** Nothing called `avc_access_unit_dimensions` or `avc_access_unit_parameter_sets`, so a fixed size, a dropped SPS/PPS arm or a wrong NAL filter shipped unnoticed; a 4-byte length-prefixed AU with SEI, the real SPS, PPS and IDR now pins `320x240` and exactly one SPS plus one PPS, and an SPS-less or malformed AU pins the empty results (audit 23 finding 285, #3801).
- **The `mhm1.0xNN` codec string is pinned.** Profile levels `0x0B`, `0x1D` and `0x05` now assert `mhm1.0x0B`, `mhm1.0x1D` and `mhm1.0x05` (audit 23 finding 283, #3799).
- **Escaped MHAS lengths and the 8-bit packet-type bound are pinned.** Only unescaped 16-bit headers were tested, so a second-tier/third-tier length and the `> u8::MAX` guard were unobserved. A 2052-byte payload, an all-ones third tier that frames nothing (and its zero tier), a third-tier label that stays aligned, and packet types 255/256 now pin the walker (audit 23 finding 284, #3800).
- **A truncated MPEG-2 sequence header reports `need: 7`.** 0-2 bytes of the size fields now return `BufferTooShort` and exactly 3 bytes parse (audit 23 finding 281, #3797).
- **MPEG-2.5 and Layer I frame headers are pinned.** MPEG-2.5 (ID `00`) at 11 025 Hz / 576 samples, and Layer I's `(12*br/sr + pad)*4` length at 32 and 36 bytes (audit 23 finding 282, #3798).
- **Seeding an MPEG-2 display tracker suppresses the first access unit.** `seed_state`/`seed_full` had no unit test, so a no-op seed shipped and the first access unit raised a spurious `initial` change; a seeded tracker now reports `Unchanged`, and a second seed is ignored (audit 23 finding 279, #3795).
- **A picture user-data payload shorter than the 4-byte identifier is ignored.** Only a 5-byte payload was tested, so a `<` tightened to `==` indexed a 2-byte payload. A 2-byte and an empty payload now leave the active format unset without panicking (audit 23 finding 280, #3796).
- **Every `esds` `upStream` bit is parsed and written.** Every `esds` in the suite carried streamType `0x15` (upStream 0), so a parser that ignored the bit or a serializer that dropped it still round-tripped. A real ffmpeg `esds` with the byte set to `0x17` (type 5, upStream 1) now parses to `up_stream == true` and re-serializes byte-identically, and a `DecoderConfigDescriptor` built with `up_stream: true` writes `0x17` (audit 23 finding 275, #3791).
- **An unmodelled `esds` sub-descriptor at position 0 (DC) or 2 (ES) keeps its place.** The only placement tests used position 1 on both levels, so an unknown before the DSI or after the SL config could be dropped, reordered, or emitted twice. Both cases now assert the parsed position and a byte-exact round trip including the returned byte count (audit 23 finding 276, #3792).
- **Every `esds` truncation and over-range guard reports its exact need.** No test truncated a decoder-config or ES descriptor field by field, so a length guard short by a byte sliced out of range or reported a wrong need. Every prefix of a 13-byte decoder config and of a fully-flagged ES descriptor now asserts the exact `BufferTooShort { need, have, what }`, an overlong sub-descriptor size reports `need == cursor + size`, a non-UTF-8 URL after a valid prefix reports the offending byte, and an undersized serialization buffer is `OutputBufferTooSmall` (audit 23 finding 277, #3793).
- **The `ObjectTypeIndication`/`StreamType` labels are pinned.** Nothing read `name()` or `Display`, so a blanked or swapped label shipped. All 20 object-type and 15 stream-type arms now assert their exact label and the `name (0xNN)` display form (audit 23 finding 278, #3794).
- **EBML VINT size widths 3-5 are pinned at their boundaries.** Only the 1- and 2-byte forms were asserted, so a `<=` reversed to `>` would mis-size a 4- or 5-byte cluster size and produce a malformed WebM. `0x1F_FFFE`/`0x1F_FFFF`, `0x0FFF_FFFE`/`0x0FFF_FFFF` and `0x07_FFFF_FFFE`/`0x07_FFFF_FFFF` now assert their exact widths and marker bytes (audit 23 finding 274, #3787).
- **`UasLocalSet::verify_checksum` reports the real 19-byte minimum.** Only longer packets were checked, so the guarded sum could shrink to 17 or inflate to 18 and a short packet would be accepted instead of rejected. An 18-byte packet now reports `BufferTooShort { need: 19, have: 18 }` and a 19-byte one checks without panicking (audit 23 finding 273, #3786).
- **A UAS Local Set's computed length and its serializer's returned count match the bytes it writes.** Only `KlvItem` was length-tested, so the item sum, the checksum term, the BER packet length and `serialize_into`'s return could each drift with no test failing, mis-sizing any caller's buffer. An empty set, a small-item set, a 200-byte value under a 2-byte OID, and a set carrying an existing tag-1 item now all assert `serialized_len == try_to_bytes().len`, `serialize_into`'s count, and byte equality with `serialize_with_checksum` (audit 23 finding 272, #3785).
- **The BER-OID overflow guard and its truncation error are pinned at their boundaries.** `u32::MAX` was never encoded or decoded, so the guard could reject the largest valid tag or be disabled by a `>>` to `<<`, silently wrapping an over-long OID. `encode_ber_oid(u32::MAX)` round-trips as `(u32::MAX, 5)`, `[FF FF FF FF 7F]` is `InvalidValue { field: "ber_oid" }`, and a lone continuation byte reports `BufferTooShort { need: 2, have: 1 }` (audit 23 finding 271, #3784).
- **The HEVC interlace-facts path is exercised end to end.** Only H.264 TS was covered, so SPS selection from the `hvcC` arrays, the 1-based NAL length size, the VCL gate at the VPS boundary and prefix-SEI-only `pic_timing` selection were unobserved. A synthetic hvcC (VPS array before SPS, `frame_field_info_present = 1`, 4-byte prefixes) now reports `None` for a VPS-only sample, exact `TopBottom`/interlaced facts for a VCL plus `pic_timing`, ignores a VCL whose body mimics an SEI and a header-only SEI, and only reads prefix SEI NALs (audit 23 finding 270, #3783).
- **Every `PicStruct` code and `source_scan_type` value is pinned to its table.** Only `TopBottom` and `TopField` were asserted, so a deleted `Frame`/`TopBottomTop`/`BottomTopBottom`/`FrameDoubling`/`FrameTripling` arm, a lost HEVC-only gate on 9..=12, a wrong `code()`, or progressive `source_scan_type` falling through to `Unknown` would have mislabelled field order and pull-down unnoticed. Codes 0..=8 now round-trip for both tables, 9..=12 are HEVC-only and round-trip, 13 is `None` for both, and `source_scan_type` 0/1/2/3 map to `Interlaced`/`Progressive`/`Unknown`/`Unknown` (audit 23 finding 269, #3782).
- **The `hvcC` record's `Display` and its box serializer's returned length are asserted.** `Display` was never formatted and the box serializer's return was never compared with `serialized_len()`, so a wrong label or a multiplied cursor would have advanced callers' buffers silently. The real `hevc-main.mp4` record now prints `HEVC(tier=main, profile_idc=1, level=60, lenSize=4, arrays=3)` and `serialize_into` returns the box's `serialized_len()` (audit 23 finding 267, #3780).
- **A High-tier, profile-space-2 `hvcC` keeps its tier flag, profile space and all six constraint bytes.** Every committed fixture carried profile space 0, main tier and only the top constraint byte, so `<<`/`>>` swaps in the profile byte and constraint serialization and a dropped tier flag would have shipped (and corrupted the RFC 6381 string). A record with profile space 2, High tier, profile idc 2 and constraints `0x0123456789AB` now asserts the exact profile byte `0xA2`, the six constraint bytes, a parse round-trip and `hvc1.B2.6.H120.01.23.45.67.89.AB` (audit 23 finding 266, #3779).
- **`DtsSpecificBox` decodes and encodes `stereo_downmix` and both trailing flag bits.** Only the all-clear spec vector was exercised, so a dropped `stereo_downmix` bit or an inverted `|=` for `lbr_duration_mod`/`reserved_box_present` shipped. Each bit is now set alone, pinned to its literal bytes (`0x0B` / `0x40` / `0x20`), and required to survive a parse round trip (audit 23 finding 252, #3765).
- **A `dfLa` whose blocks never set `last` stops at the box end.** Every test box ended with a last-flagged block, so the bound that must terminate a box with no `last` flag, or with 1-3 stray trailing bytes, was never what stopped the loop; it now parses to one non-last block without reading past the box (audit 23 finding 253, #3766).
- **The fragment sample-byte budget is inclusive at the boundary.** No fragment copied exactly the allowance, so the DoS cap could reject an input it must accept. A run totalling the input's allowance is now accepted, the same run one byte over is refused with that exact limit, and both `+`/`>` variants on the counter are pinned (audit 23 finding 254, #3767).
- **The derived MPEG-2 sample aspect ratio's zero-term and `u16` bounds are pinned.** No test reached the `None` paths, so a zero size term could yield `(0,1)` and a component of exactly 65535 could be rejected; zero width and height, 65535 versus 65536 on each component, and a large-but-reducible pair are now asserted (audit 23 finding 255, #3768).
- **A `sequence_display_extension()` after a `sequence_extension()` is reached, and the first one wins.** The extension walk's step could jump past the following section and a second display extension could overwrite the first; two different display extensions now pin both (audit 23 finding 256, #3769).
- **`picture_user_data_payloads` reports a `sequence_header()` in the access unit.** The flag was only ever observed false, so dropping the arm that sets it shipped; access units with and without a sequence header now assert both values (audit 23 finding 257, #3770).
- **`HdrStaticMetadata::is_empty` is false with either message, and a suffix SEI is ignored.** Only the neither and both cases were tested, so an `||` could report one present message as empty and an inverted NAL guard parsed a suffix SEI as a prefix SEI; one-message values, a suffix SEI and a 2-byte NAL are now asserted (audit 23 finding 258, #3771).
- **The first `mdcv`/`clli` wins across SEI NALs and sample-entry boxes.** The documented first-wins contract was untested, so a later message or box could silently replace the first; two messages of each kind and two boxes of each kind now assert the first is kept (audit 23 finding 259, #3772).
- **Serializing `mdcv`/`clli` into a short buffer is an error, not a panic.** The checked output bound was untested; an undersized buffer now asserts `OutputBufferTooSmall` for both payloads (audit 23 finding 260, #3773).
- **The `name()` labels of `VideoScan`, `PicStruct`, `SourceScanType` and `OverlapProcessOption` are pinned.** The #204 label convention requires the spec token, and `Display` only delegates to `name()`, but none of these four enums was asserted; every variant's label and rendered form now are (audit 23 finding 261, #3774).
- **HDR10+ T.35 screening rejects every non-HDR10+ shape.** The positive path over the private fixture was the only coverage, so a 7-byte header, a wrong country or provider byte, a future `application_version`, a suffix SEI, a non-T.35 payloadType and a T.35 message without the header were unspecified; all are now public-tree cases (audit 23 finding 263, #3776).
- **A peak-luminance LUT over 25 in only one dimension is rejected on read and write.** Every test LUT was valid, so a 26x1 or 1x26 table could be parsed or written (and it drives the allocation size); both orientations are now refused when writing and when reading a hand-patched bit stream (audit 23 finding 262, #3775).
- **HDR10+ parse rejections carry the field and the offending value.** The bad `application_identifier` branch was unreachable in tests and the trailing-bytes test matched only the error kind; byte 5 = 3 and two appended bytes now assert `application_identifier`/3 and `HDR10+ payload`/2 (audit 23 finding 264, #3777).
- **A non-zero `alignment_padding` on a byte-aligned HDR10+ payload is an error.** The no-padding-bits rule was never exercised, so the value could be silently dropped; a metadata whose syntax lands on a byte boundary now refuses padding 1 and accepts 0 (audit 23 finding 265, #3778).
- **The AC-3 `bsi()` optional-field skip is pinned for every `acmod`.** `cmixlev` is carried when `(acmod & 0x1) != 0 && acmod != 0x1`, `surmixlev` when `(acmod & 0x4)` and `dsurmod` when `acmod == 2` (§4.4.2.2), and that accounting decides where `lfeon` is read: only the fixture's own layout was ever checked, so a wrong skip for any other one would flip `lfeon` — and with it the channel count and the `dac3` box — with every test green. Every acmod with both `lfeon` values now asserts `acmod`, `lfeon` and the Table 4.5 channel count (audit 23 finding 208, #3713).
- **A `dec3` serializes the same into a caller-supplied dirty buffer.** The `Serialize` contract takes any buffer, and the box relies on the bit writer's clear mask to emit its reserved 0 bits; only zeroed buffers had ever been passed, so a wrong mask would have leaked the caller's `1` bits into reserved fields and produced an invalid `dec3`. One-, two- and dependent-substream boxes now serialize identically into `0x00`- and `0xFF`-filled buffers and parse back (audit 23 finding 214, #3719).
- **Every AC-3/E-AC-3 sample-rate, half-rate, block-count and channel-count table entry is pinned.** Only 48 kHz and a couple of layouts were exercised, so a mistyped 32 kHz rate, a wrong half-rate `sr_code2`, a wrong `numblkscod` block count or a wrong `acmod` channel count would change durations and `data_rate` silently. Each table is now asserted over every code, including the reserved fallbacks, and a half-rate frame's parsed `sample_rate`/`numblks` is pinned (audit 23 finding 215, #3720).
- **The E-AC-3 `bsi()` walk past `bsid` is pinned on every conditional branch.** The real captures only take the common path (acmod 2/7, no 1+1 mode, no mixing metadata), so a wrong `compr2e`/`pgmscl2e`/`paninfoe`/`paninfo2e`/`blkmixcfginfoe` flag, a wrong `ltrtcmixlev` condition, a wrong paninfo gate, a wrong `numblks == 1` branch or a wrong `mixdata2e` aux flag would read `bsmod` and `chanmap` from the wrong bits and signal a missing audio-description mode or a wrong 7.1 `dec3` with every test green. Frames built from §E.1.2.2 now exercise each branch, asserting `bsmod` and the dependent substream's `chanmap` (audit 23 finding 213, #3718).
- **The byte counts a truncated `dec3`/E-AC-3 `bsi` reports are pinned.** Every short-input path returned an error, so a wrong count or a field-level error from a read that should never have started went unnoticed: a three-byte `dec3` body declaring one substream now reports `need` 5 / `have` 3 / `dec3 substreams`, the `mixdata` skip cut one byte short reports itself as the bsi's own error, and cut exactly at its end it succeeds and the walk stops on the next field (audit 23 finding 212, #3717).
- **`dec3`'s `data_rate` is built from `frmsiz + 1`, and `chan_loc` is merged per location.** §F.6.2.2 computes `ceil((frmsiz + 1) * fs / (numblks * 16 * 1000))`; the real captures' rate was too loosely pinned to see the `+ 1` (about 1 kbit/s), so it is now asserted exactly (384 kbit/s for `frmsiz` 766 at 48 kHz over 6 blocks). §F.6.2.13 collects the *additional* locations of every dependent substream, so two dependents declaring the same one now keep its bit instead of XOR-ing it away (audit 23 finding 211, #3716).
- **A PES payload that ends mid-E-AC-3-frame is dropped instead of sliced past the buffer.** Both walkers bound the declared length with `len == 0 || off + len > payload.len()`, and `len == 0` can never hold (`frmsiz` is "one less than the size in 16-bit words"), so with `||` weakened to `&&` the overrun check is dead: `split_eac3_syncframes` panics and `split_eac3_syncframe_ranges` reports a range past the payload. The committed Dolby capture's track, cut one byte short and cut to one frame plus two bytes, now yields only the whole frames (audit 23 finding 210, #3715).
- **A false sync word whose header does not parse parts the strict and resyncing AC-3 scans.** The resync guard in `split_ac3_syncframe_ranges` had only been tested against a damaged syncword and an ended stream, so it could be fixed to either answer: always stopping loses every frame after a false sync in resync mode, always stepping one byte on makes the strict scanner skip over garbage. A reserved-`fscod` `0B 77 FF FF FF FF` inserted between two real frames now yields only the first frame when strict and both frames (the second shifted past the inserted bytes) when resyncing (audit 23 finding 209, #3714).
- **A "frame" that is only the `0x0B77` syncword is not CRC-verified.** `eac3_frame_crc_ok` checked `frame.len() > 2`, and nothing tested the two-byte case, so `>` could become `>=` and a syncword-only buffer — whose empty checked region has CRC zero — would verify as an intact frame for `first_crc_verified_bsmod`/`from_es_first_au_crc_verified`. The empty buffer and the bare syncword are now rejected and the committed Dolby capture's first syncframe still verifies (audit 23 finding 207, #3712).
- **A damaged H.264 parameter set never reaches the `avcC`, and the first valid SPS/PPS is kept.** No PS test fed a damaged set or two valid ones, so the issue #1171 validity guard could be bypassed (a garbage SPS/PPS accepted) or overwritten by a later set. Garbage before and after the real sets, a garbage-only stream (declined, no track), and two distinct valid sets (the first kept) now pin both guards (audit 23 finding 94, #3568).
- **Only a PES fragment's first stamp applies to its access unit.** The `&&` that suppresses a second stamp could become `||`, letting a later PTS+DTS stamp overwrite a PTS-only first stamp on the same access unit. Both the mixed and the fully stamped cases now assert the first stamp wins (audit 23 finding 95, #3569).
- **`TimelineJumpConfig`'s builders actually set their thresholds, and the epoch screening drops stale tracks.** Every in-module test used `default()`, so both setters could ignore their argument; and after a timeline jump the other tracks on the old timeline were never screened. A 250 ms/9 s config now drives a -300 ms jump and an +8 s non-jump, and an epoch now drops old-timeline audio until a sample lands within `forward_slack`, accepts exactly the boundary on both signs, keeps the jumped/untracked tracks, and stays a no-op with no config (audit 23 findings 90-91, #3564/#3565).
- **The handled latch, `clear`, the rendered-audio selection and a non-zero previous pts are pinned.** Removing `set_rendered`/`clear`/`note_reset`, inverting the `already_handled` latch or its `&&`, and a sign error in `is_jump`'s `pts - prev.pts` all left every test green. The latch now re-arms only on the second post-reset record of a known track, `clear` forgets the sample, the rendered second audio track (and restoring the first) selects which audio is watched, and a 10 s previous pts distinguishes same/subtraction/addition (audit 23 findings 92-93, #3566/#3567).
- **A track's aggregate `total_duration` across a multi-`moof` segment is a sum.** Only the tfdt continuity was checked, so a `+=` mutated to `*=` would make a two-fragment segment (durations 5 and 7) read 35 instead of 12 with every test green; the internal aggregate now asserts `12` with distinct fragment durations (audit 23 finding 89, #3563).
- **The first-sample sync rule honours the §8.8.8.1 three-level flag precedence.** `trun.first_sample_flags`, then the sample's own `sample_flags`, then `tfhd.default_sample_flags`, and only bit `[16]` marking non-sync, were completely unobserved: a segment opening mid-GOP was never flagged and the default-flags fallback had no guard. Each level now decides on its own, the first level wins, and the neighbouring bits plus `0x0100` stay sync (audit 23 finding 88, #3562).
- **A `tfhd` without `default-base-is-moof` is an error.** The `&` guard could invert (`flags | MASK == 0`, never true) and no test cleared the bit, so a fragment lacking the CMAF flag validated clean. Clearing it on a real fragment now reports `media.tfhd.default-base-is-moof` (audit 23 finding 87, #3561).
- **The single-track CMAF fragment warning fires on exactly two or more `traf`s.** Only an untested `>` decided it, so it could warn on a single-traf fragment or never fire on a multi-track one. Zero trafs now reports only `media.traf.missing`, one traf no warning, and two trafs exactly one `media.moof.multi-traf` (audit 23 finding 86, #3560).
- **A `moof` followed by anything but an `mdat` is reported, not just a missing box.** The pairing guard could be forced true and only the "no next box" case was tested, so a `moof` followed by `free` (or a box between the `moof` and its `mdat`) validated clean. Both shapes now report `media.mdat.missing` (audit 23 finding 85, #3559).
- **Overlapping `trun` sample ranges are rejected at both boundaries.** The two-run `mdat` overlap test compared its bounds in a way nothing exercised, so it could be reversed or weakened to never fire; a muxer writing two runs over the same bytes validated clean. Adjacent runs must pass, a one-byte overlap must report `media.mdat.overlap`, and a gapped run must pass with the widened `mdat` (audit 23 finding 84, #3558).
- **An IR video sample's unstated span is a warning, not a declared zero, once the init segment types the track.** No test drove the zero-duration path with an init segment, so `init_video_track_ids` could return empty or invert its handler test, the typed-video arm could be deleted, and the counters could flip with every test green. An audio-first/video-second init now asserts that three zero-span video samples report `media.sample.timing` naming three samples (not `media.sample.zero-duration`), the same three on the audio track report the zero-duration error, and a clean pair yields no warning at all (audit 23 finding 83, #3557).
- **`Severity::name`/`Display` labels are asserted.** The #204 label pair for `Severity` could be replaced with any string unnoticed while JSON and CLI consumers print it; `error` and `warning` are now pinned for both surfaces (audit 23 finding 82, #3556).
- **The `styp` segment-brand rule accepts exactly `msdh`/`msix`/`cmf*`.** The predicate could be inverted, made constant, or the whole box re-slice could return `None` with every test green. A real media segment now asserts that `msdh`, `msix`, `cmfc` and a compatible-only `cmfs` pass while `isom`+`iso6`, `xmsd` and `cmxx` warn, that a no-`styp` segment reports `media.styp.missing`, and that the builder's own styp yields no warning (audit 23 finding 81, #3555).
- **`Segmenter`'s `mfhd.sequence_number` is asserted to increment per segment.** Nothing read the number back from a second segment, so `next_seq += 1` becoming `*=` left every segment numbered 1. Three cuts now parse to `[1, 2, 3]` (audit 23 finding 148, #3624).
- **Every `mdat` size form is pinned at its bounds.** A header-only box, a size below the header, a size past the buffer, a `largesize` below 16, a `size == 0` box that takes the rest of the buffer and a compact size that excludes trailing bytes now each assert the exact payload (audit 23 finding 149, #3625).
- **`styp`/`ftyp` body bounds are pinned.** A header-only box, a size below 8, a size past the buffer and a valid box with trailing bytes now assert the body slice, so a loosened `||` or `<` cannot slice out of range (audit 23 finding 150, #3626).
- **The `starts_with_box_type`/`starts_with_moof` helpers are exercised on non-matching input.** A constant `true` used to pass because every call was handed a `moof`; a `mdat`, a short buffer and a mismatched four-CC now return false, and `splice_tfxd_into_traf` rejects a non-`moof` buffer (audit 23 finding 151, #3627).
- **`TfxdBox::serialize_into`'s returned count is asserted.** It could return a multiplied cursor with no test noticing; the count now equals `serialized_len()` and its literal 44 bytes (audit 23 finding 152, #3628).
- **Audio `QualityLevel` attributes are gated on an audio stream.** A video stream carrying sampling rate and channels must get no audio attributes while keeping its size (audit 23 finding 153, #3629).
- **`smooth_timeline` uses the gap to the next sample and falls back on a backwards dts.** Declared durations that disagree with the dts step now assert the rescaled gap, and a non-monotonic dts stays `Ok` with the own-duration fallback instead of underflowing (audit 23 finding 154, #3630).
- **The over-range `smooth_timeline` duration reports its true value.** A 500 s sample now asserts `InvalidValue { field: "trun sample_duration", value: 5_000_000_000 }` (audit 23 finding 155, #3631).
- **`splice_tfxd_into_traf` reads the whole 32-bit `traf` size above 64 KiB.** A 6000-sample fragment whose `traf` is 72 032 bytes now asserts the patched size and the parsed `tfxd` (audit 23 finding 156, #3632).
- **`FragmentState`'s labels and `Display` are pinned** to `clear`/`encrypted`/`undetermined` (audit 23 finding 157, #3633).
- **A header-only box before a `moof` is walked, not treated as malformed.** An 8-byte `free` before an encrypted `moof` still classifies `Encrypted`, a clear one `Clear`, and a `size == 4` box takes the malformed path (audit 23 finding 158, #3638).
- **`fragment_tfxd` skips a foreign `uuid` box.** A PIFF sample-encryption uuid ahead of the real `tfxd` no longer stops the walk (audit 23 finding 159, #3639).
- **A configured `#EXT-X-MEDIA-SEQUENCE` reaches the batch playlist.** A packager set to 42 now renders 42 instead of the default 0 (audit 23 finding 160, #3640).
- **Duration-less samples with a dts are placed by that dts against the anchor origin.** A 10 s anchor with 0.5 s section samples now partitions `[2, 2, 0, 0]`, and `timeline_origin_secs` is asserted at 10.0, 0.0 and for a negative dts (audit 23 finding 161, #3641).
- **`segment_duration`'s half-up rounding is pinned.** 5 ticks at 90 kHz is 55 556 ns with a 1 s ceiling, and 90 000 ticks is exactly one second (audit 23 finding 162, #3642).
- **An AAC AudioSpecificConfig change at the same rate and channels arms a discontinuity.** Identical bytes still return `Unchanged` (audit 23 finding 163, #3643).
- **`StreamingTsHlsSegmenter::set_start_time` is pinned.** 90 kHz video and 48 kHz audio timelines move to 10 s (plus the 9000-tick PCR lead), and a start time set after buffering is a no-op (audit 23 finding 164, #3644).
- **The IDR cut-policy API is pinned.** `with_cut_policy` returns the configured policy, `fall_back_to_any_rap` lets a no-IDR open-GOP stream cut on any RAP, and switching policy after buffering does not re-arm the wait (audit 23 finding 165, #3645).
- **A VVC CRA does not open an `IdrOnly` stream; the IDR does.** The dropped leading access unit count is asserted before and after the IDR (audit 23 finding 166, #3646).
- **A discontinuity marked before any cut does not flag the first segment.** The pre-gap tail stays continuous and the segment after the resync IDR carries the tag (audit 23 finding 167, #3647).
- **The deferred cut and audio-lag rules are pinned.** A 0.9 s audio lag defers and then closes with the 47 pre-boundary samples, 1 s of anchor media waits the lag out, and neither a not-yet-started audio track nor a section track that has delivered samples is treated as lagging audio (audit 23 finding 168, #3648).
- **`add_track` only re-anchors to a new video track before any output, and flags no first-segment discontinuity.** Adding a non-video, adding after buffering, and adding after a cut keep the existing anchor (audit 23 finding 169, #3649).
- **An anchor timescale change re-derives the target ticks.** A 90 kHz to 30 kHz update still cuts on a 2 s cadence; a display-only change leaves it unchanged (audit 23 finding 170, #3650).
- **The streaming playlist's `EXTINF`, `#EXT-X-VERSION` and `#EXT-X-TARGETDURATION` are asserted.** A 5 s late-keyframe segment pins the target duration to 5 while shorter segments follow (audit 23 finding 171, #3651).
- **`Stage::demand` saturates at the pending-sample bound.** `MAX-1` buffered samples report unsaturated and `MAX` report saturated (audit 23 finding 172, #3652).
- **LL-DASH chunk boundaries and merge order are pinned.** A chunk whose samples fill the target exactly keeps the sample that lands on it (25 fps, 7200-tick target), the `LlSegmenter` demand bound flips exactly at `MAX_PENDING_SAMPLES_PER_TRACK`, and equal decode-time audio/video merges audio first regardless of declaration order (audit 23 findings 125-127, #3600/#3601/#3602).
- **LL-HLS sequence numbering, deferral, follower guards and tfdt continuity are pinned.** `next_sequence_numbers` resumes past the last emitted moof, a deferred part is released only by the next anchor sample, every `follow`/`follow_part` "already cut" condition rejects, a silent track gets no empty `traf`, every path's `mfhd` increases by one, and `tfdt` continues across segments and parts (audit 23 findings 128-136, #3603/#3604/#3605/#3606/#3607/#3608/#3609/#3610/#3611).
- **The LL-HLS frame-grid tuning, deferred-tail edges, demand bound, long-sample part and probe give-up are pinned.** The 85% band's exact edge accepts and a just-below grid rejects, the 59.94 fps trigger lands on the eleventh frame, the retune gives up on a too-loose grid, a part that leaves a remainder is emitted at once, a sample longer than the part target is its own part, the probe gives up after 16 samples, dts-only streams still retune, `ticks_duration` rounds to the nearest nanosecond and `ticks_to_i64` saturates (audit 23 findings 137-145, #3612/#3613/#3614/#3615/#3616/#3617/#3618/#3619/#3620).
- **Follower part/segment durations and `MediaClock::last_dts` are pinned.** A follower part of five AAC frames reports 106.666667 ms, the dts-delta baseline survives a part/segment window, and the `follow`/`follow_part` guards and the empty-plan `flush` leave a silent track untouched (audit 23 findings 146-147, #3621/#3622).
- **`into_ddts` maps the 1024-, 2048- and 4096-sample cores to their own `FrameDuration` codes.** Only the 512-sample case was covered, so a 31/63/127-block core could be signalled as code 0 with nothing failing. `NBLKS` 31, 63 and 127 now assert codes 1, 2 and 3 (audit 23 finding 249, #3757).
- **The `ddts` packed word writes `CoreLFEPresent` and `StereoDownmix` into their own bits.** Only zero-valued flags were ever serialized, so a 5.1 core could be signalled without the LFE bit and a downmix flag be lost. A box with both set now asserts bit 24 (`buf[13] & 0x01`) and bit 3 (`buf[16] & 0x08`) of the word and parses back, and `into_ddts` of an `LFF = 2` header sets `core_lfe_present` (audit 23 finding 251, #3759).
- **A truncated trailing DTS frame is dropped rather than indexed past the payload.** The split's length bound had only ever run on whole frames, so its `||` could become `&&` and a final frame cut mid-way would slice beyond the buffer. Two whole frames plus a third cut at 500 bytes now yield exactly two, and a single frame one byte short of `FSIZE + 1` yields none (audit 23 finding 250, #3758).
- **The write-only "unresolved PPS" bookkeeping is deleted.** `SpsTracker` remembered every dangling PPS reference and pruned the list, but nothing ever read it: the state comparison already raises the change once, at the access unit whose SPS and PPS arrive. A demux test now pins that (a slice on an unseen PPS, then the access unit carrying the sets, then a picture on the same sets reports one change and nothing more), and `unresolved`, `Unresolved`, `MAX_UNRESOLVED_PPS`, `remember` and `forget_resolved` are gone (audit 23 finding 241, #3749).
- **A promoted track announces the geometry its `TrackSpec` carries, and both tracker setters are pinned.** `set_state` (restore the authoritative geometry after the probe backlog) and `seed_full` had no test, so promotion could leave the initial `DisplayChanged` on the backlog's last geometry and lose the switch: an access unit carrying two SPS with the same id (the probe keeps the first) now asserts the initial event carries the config geometry and that the following access unit still reports the switch, and each setter's fill-only / always-replace contract is asserted directly (audit 23 finding 240, #3748).
- **H.265 parameter sets are resolved by their own ids, and the random-access flag by the picture type.** Every HEVC test used SPS/PPS id 0, so a lookup that ignored `sps_seq_parameter_set_id`, `pps_seq_parameter_set_id` or `slice_pic_parameter_set_id` still resolved: a stream with a second SPS (id 1) reached through PPS 2 would have shown no display change at all. A 64x64 SPS 0, then SPS 1 (128x96) through PPS 2, then SPS 3 (192x108) through PPS 4 now assert their own geometry, `IDR_W_RADL` sets `random_access`, and a CRA picture does not (audit 23 finding 238, #3746).
- **An H.264 SVC/MVC prefix NAL can no longer replace the SPS a picture uses.** A `nal_unit_type` 14 prefix NAL was fed back through the parameter-set walker from its second byte, but ITU-T H.264 §7.3.1.1 and §7.3.2.12.2 give it a 3-byte SVC header extension and `prefix_nal_unit_rbsp()` — never a nested SPS, PPS or slice. A prefix NAL whose extension bytes happened to spell an SPS with the active id overwrote the geometry every later slice resolved: a 128x128 picture was announced as 256x256. Prefix NALs are now ignored, and an access unit reports the same change with and without one (audit 23 finding 239, #3747).
- **The smallest legal DTS core `NBLKS` and `FSIZE` are accepted.** Nothing tested the acceptance side of either minimum, so a `<` tightened to `<=` would have dropped every 192-sample (5-block) and 96-byte frame stream. `NBLKS` 5 and `FSIZE` 95 now parse to 192 samples and 96 bytes, and 4 / 94 stay `InvalidValue` (audit 23 finding 248, #3756).
- **Every DTS `SFREQ`, `AMODE` and `CoreLayout` table entry is pinned.** Only 48 kHz and a couple of arrangements were exercised, so a mistyped sampling frequency or channel count for any other code would have shipped a wrong `ddts` sample rate, channel count or `CoreLayout` with every test green. All nine valid `SFREQ` codes and the seven reserved ones, `AMODE` 0..=15 with the whole user-defined range, and the Table E-3 layouts (including the `31` fallback) are now asserted against the table values (audit 23 finding 247, #3755).
- **The FairPlay `pssh` data and the PlayReady KID VALUE decode are pinned.** Both public helpers were untested, so the `skd://` URI could be written as an empty or placeholder payload and the decode could return a constant KID, or accept a 15/17-byte body. The URI bytes are asserted through both `fairplay_pssh_data` and the box, two different KIDs decode to their own bytes (from the literal base64 of each LE-GUID), and 15 and 17 bytes are `InvalidValue` (audit 23 finding 246, #3754).
- **The DOVI registration descriptor is matched on its tag as well as its body.** `has_registration_descriptor` had no test, so an always-true or a tag-OR-body match would flag a `HEVC` registration descriptor, or any non-`0x05` descriptor whose body carried `DOVI`, as Dolby Vision. The `DOVI` ES_info now matches, and `HEVC`, a wrong tag with `DOVI` bytes, and an empty loop do not (audit 23 finding 245, #3753).
- **A `DOVI_video_stream_descriptor` cut before its `dependency_pid` or its closing compatibility byte is a typed error, not an out-of-range read.** The base length covers only a `bl_present_flag == 1` body, so the dependency branch needed its own 7-byte bound; a five-byte body now returns `BufferTooShort` there, a four-byte one at the base bound, and the five-byte base form still parses with an empty extension (audit 23 finding 244, #3752).
- **`DOVI_video_stream_descriptor`'s widths and dependency-PID bound are pinned on both sides.** Nothing exercised the acceptance side of the level/profile/compatibility-id widths or the 13-bit `dependency_pid` guard, so a valid maximum could be refused and `0x2000` written over the adjacent bits instead of erroring. Level 63, profile 127 and compatibility id 15 now serialize to `0xFFFD`/`0xF0`'s bits and parse back, `0x1FFF` serializes to `0xFFF8`, and each over-wide value is `InvalidValue` on its own (audit 23 finding 243, #3751).
- **The Dolby Vision record's 6-bit level and 4-bit compatibility id are pinned at both edges.** Only the rejecting side of either bound was implied by other tests, so level 63 and compatibility id 15 — the field maxima, both legal — could be refused, while 64 and 16 were bit-masked into the field instead of erroring. The maxima now serialize to their exact bytes (level 63 into `0x11FD`'s low bits, id 15 into `0xF0`) and parse back, and 64 / 16 are `InvalidValue` (audit 23 finding 242, #3750).
- **`AudioSpecificConfig` reads the escape sampling rate's last bit from byte 4 bit 7.** It was read as bit 0, which is the `GASpecificConfig` `extensionFlag`, so an odd explicit rate parsed one Hz low and a set extension flag fabricated an odd rate, breaking the byte-identical round trip. Odd rates, the 192000/0x7FFFFF top bits and the hand-written extension-flag form are now pinned (audit 23 findings 196-197, #3701/#3702).
- **Every AAC label, `From<u8>` arm and `raw()` value is pinned.** All five spec enums' `name()`/`Display` strings, every object-type/sampling-index/channel-configuration arm (including reserved values and the out-of-range masks) now have table tests, so a deleted arm or a wrong label cannot silently ship (audit 23 finding 198-199, #3703/#3704).
- **The HE-AAC sync-extension and ADTS bit-field edges are pinned.** The `GetAudioObjectType` escape (32 + 6 bits), the AAC-LC-only SBR/PS sync extensions (including an explicit extension rate and the PS-only sync), `samples_per_frame` with SBR signalled, the 13-bit ADTS `frame_length` maximum, `adts_buffer_fullness`, the upper frame-length bound and the syncword/layer error payloads now assert literal spec-derived bytes (audit 23 findings 200-206, #3705/#3706/#3707/#3708/#3709/#3710/#3711).
- **The fragmented `senc` flag bytes, the `tfdt` seed and the `trun` sample flags are pinned through the decryptor.** A `senc` whose `UseSubSampleEncryption` flag is read from the wrong byte silently drops every subsample map and "decrypts" the clear NAL headers; a per-sample-IV track with no `senc` must leave the entry list empty (the count check then rejects it) rather than synthesize empty-IV placeholders; the first sample's `dts` must come from the *target* track's `tfdt`, not 0 and not another track's base time; and `is_sync` must follow the trun flags (`0x02000000` sync, `0x01010000` non-sync). Synthetic fragments built from `ts/h264/main.ts` through the real packager now assert each, including the exact flag words and decrypted plaintext (audit 23 findings 173-175 and 177-178, #3654/#3655/#3658/#3659).
- **A truncated `senc`, `stsd` or `mdhd` is a typed error, and the skipped-track FourCC labels are pinned.** Every `senc` prefix, every `stsd` shorter than its FullBox plus `entry_count`, and a version-1 `mdhd` cut before its timescale now return their typed errors instead of indexing out of range, the version-1 (`creation`/`modification` 8 bytes each) timescale offset is asserted alongside version 0, every supported sample entry (`avc1`/`encv`, `mp4a`/`enca`, `hvc1`/`hev1`, `vp09`, `av01`, `ac-3`, `ec-3`, `stpp`, `wvtt`) keeps its label in `Media::skipped`, and a minimal 24-byte `stsd` still resolves `avc1` (audit 23 findings 175-176 and 179, #3656/#3657/#3660).
- **NAL-aware subsampling is pinned for HEVC and VVC, not just AVC.** Deleting either `CodecConfig::Hevc` or `CodecConfig::Vvc` from `nal_codec_for` left every test green, silently protecting the whole sample and encrypting the NAL headers a compliant packager requires to stay clear. The real `ts/hevc/main.ts` and `mp4/frag/vvc.frag.mp4` fixtures now assert one subsample per NAL, a clear run of exactly the 4-byte length prefix plus the 2-byte NAL header, a protected run equal to the payload, and unchanged clear bytes in the ciphertext (audit 23 finding 184, #3665).
- **The `cenc` AES-CTR range check's acceptance side is pinned.** Only the rejecting side of `assert_ctr_ranges_disjoint` was tested, so an over-counted block count or a `<` become `<=` boundary could falsely reject IVs spaced by exactly the previous sample's protected block count (valid, adjacent ranges). Samples of 16, 17 and 32 bytes (1, 2 and 2 blocks) plus a length-prefixed AVC sample whose subsample map protects 32 of 37 bytes now assert both the exactly-spaced acceptance and the one-block-closer rejection (audit 23 finding 183, #3664).
- **The `cbcs` pattern's 4-bit boundaries are pinned at both edges.** `15` is the largest legal `crypt_byte_block`/`skip_byte_block` (the two share one `tenc` byte, `(crypt << 4) | skip`), and `15:15` is now asserted to encrypt and to serialize that byte as `0xFF`, while `(1, 16)`, `(1, 200)` and `(16, 1)` are rejected (audit 23 finding 182, #3663).
- **`CencEncryptor`'s `IvGen::Counter` advance can no longer overflow into IV reuse.** `validate_iv_gen` proved only that the *last* IV (`next_counter + total_samples - 1`) fit a `u64`, so `CencEncryptor::resume(key, u64::MAX)` encrypting one sample passed validation and then `next_counter += total_samples` overflowed: a panic with overflow checks, and in a release build a wrap to 0, so the next `encrypt` call under the same key handed out IVs 0.. again (AES-CTR keystream reuse). The guard now requires the counter *after* the call to be representable (`checked_add(total_samples)`), refuses an IV of exactly `u64::MAX`, and the advance itself is a checked assignment rather than a bare `+=` (#3661).
- **A `moof`'s trailing `size == 0` child keeps that form, and a non-last one does not get it.** The "to end of box" rule (§4.2) was only pinned on a `traf` child, so the `moof`-level last-child test could invert: a trailing `free` came back with an explicit size (breaking byte-exact rewrites) or a child followed by a `traf` was written as size 0 and swallowed it. Both directions are now asserted (audit 23 finding 195, #3699).
- **Each protected `traf`'s `saio` offset counts the bytes actually before its `senc`.** The running offsets were only exercised on a one-`traf` moof with no opaque child, so a cursor that multiplied instead of accumulating still produced the right single value. A moof holding an opaque `free` child and two protected `traf`s now asserts each `saio.offset[0]` against the located position of its own `senc` (§12.3) (audit 23 finding 193, #3697).
- **The `saiz` per-sample aux-info size is pinned, and 255 bytes stays legal.** Nothing asserted the `IV + 2 + 6 x subsamples` formula (§12.3.2), so a `saiz` that disagreed with the `senc` could ship, and the `> 255` guard could fire at exactly 255 or miss 256 (a silent `u8` truncation). One, three and zero subsamples now assert `[16, 28, 10]`, and 255 is accepted where 256 is an `InvalidInput` (audit 23 finding 192, #3696).
- **A `saiz`/`saio` `aux_info_type` is read only when the version and flag bit allow it, and a short payload is absent rather than a panic.** Nothing exercised a payload shorter than the FullBox word, a version-0 box without flag bit 0, a different flag bit alone, or a version-1 box with no type bytes, so the gate could invert and a non-CENC pair be mistaken for CENC's. Each case is now asserted, alongside the existing foreign-type end-to-end (audit 23 finding 191, #3695).
- **`trun::effective_flags` clears every stale per-sample presence bit and keeps the rest.** Nothing covered a non-empty sample list whose stored flags carried a presence bit with no sample field, so a mask that lost an operand still wrote a header promising per-sample words it did not write, misaligning every following box. All six presence bits with an all-`None` sample now serialize to flags `0x1000` and a zero-width stride, which round-trips (audit 23 finding 190, #3693).
- **A `trun` with a per-sample field is never treated as zero-width.** The entry width (one four-byte word per present field) was only exercised with flags 0, so a division instead of the multiplication made any one-field run zero-width: its samples then spent the shared allowance and a normal duration-only `trun` could fail with `ZeroWidthTrunBudgetExceeded`. A hostile count on a duration-only run is now a typed short-buffer error, and a five-sample run leaves a caller's budget of ten untouched (audit 23 finding 189, #3692).
- **`trun`'s `first_sample_flags`, per-sample `sample_flags` and v1 composition offset are read from their own bytes.** Every existing round trip used values whose neighbouring bytes coincided, so a wrong index agreed with the right one. A six-field version-1 body (and a version-0 composition offset) with four distinct non-zero bytes per word now asserts each parsed value (audit 23 finding 188, #3691).
- **A `trun` cut short inside any optional field is a typed error, not a panic.** The `data_offset`/`first_sample_flags` guards were only reached with complete boxes, so a payload of `sample_count` plus 0-3 bytes passed the bound and then indexed past the end. Every optional field (`trun.do`, `.fsf`, `.dur`, `.sz`, `.flg`, `.cto`) is now asserted as `BufferTooShort` with its own `need`/`have`/`what` for 0-3 trailing bytes (audit 23 finding 187, #3690).
- **`tfhd::effective_flags` clears every stale presence bit and keeps the rest.** Only a stale `sample_description_index` bit was covered, so a mask that kept `default_sample_duration`/`default_sample_size`/`default_sample_flags` set with no value behind them still wrote a header promising bytes it did not carry. A box storing all five presence bits with every `Option` `None` now serializes to 16 bytes with flags 0, and a stored `default-base-is-moof` survives (audit 23 finding 186, #3689).
- **Every optional `tfhd` field is parsed from its own four bytes.** The `default_sample_size` and `default_sample_flags` reads were only exercised with values whose wrong-neighbour bytes coincided (a `256` size and a `0x0101_0000` flags word), so re-reading the first byte or a backwards index returned the same number. A five-field `tfhd` whose every field carries four distinct non-zero bytes now asserts each exact value (audit 23 finding 185, #3688).
- **The `HlsPackager` playlist's content is asserted, not just its URI.** Only the presence of `seg1.m4s` was checked, so a span that added the composition offset instead of subtracting it, a `#EXT-X-VERSION`/`#EXT-X-MEDIA-SEQUENCE` dropped from the fields, a missing `#EXT-X-ENDLIST` and a wrong `#EXT-X-TARGETDURATION` (RFC 8216 §4.3.3.1 requires the ceiling of `EXTINF`) could all ship; a 90 kHz three-sample track with a uniform 3 000-tick offset now pins `#EXTINF:0.100`/`TARGETDURATION:1`, the 2.5 s and 2.0 s ceiling boundary, and `ceil_secs` itself (audit 23 finding 55, #3463).
- **`trex.default_sample_size` is inherited only when it is declared.** The `!= 0` guard was untested in both directions: a non-zero `trex` size must fill a size-less `trun` (3 samples of 8 bytes), and a zero one must not inject a zero-length sample (audit 23 finding 56, #3464).
- **The `stsd` fallback's guard is exercised from both sides.** An opaque `stbl` child that is not `stsd` (a `free` box) ahead of the real `stsd` must not hide the track, an `avc3` entry whose typed parse fails must still name the real error, and a child too short for a box header must be reported rather than indexed (audit 23 finding 57, #3465).
- **`pasp` reduction and the `clap` origin are pinned.** `pasp` 64:54 must read 32:27, a zero spacing must leave the SPS ratio, equal spacings must be Square, and a `clap` on an entry that declares the coded size must anchor at (0,0) of that picture; the HEVC in-band entries (`hev1`, Dolby Vision `dvhe`) are now told apart from `hvc1`, and an `hvcC` declaring 2-byte NAL lengths is normalised to 4 like `avcC` (audit 23 findings 58-60, #3466/#3467/#3468).
- **`presentation_size` rounding, `FrameRateBasis`'s labels and the HEVC VPS fallback are pinned.** A 1 px width at 3:2 (1.5) must round to 2 while 5:4 (1.25) rounds to 1, a SAR-less display must keep its cropped width, `name()` must be `normative`/`convention`, and the VPS timing array must be selected by NAL unit type 32 rather than by array order (an SPS-first record with no usable SPS timing still yields 29 970 millihertz) (audit 23 findings 61-63, #3469/#3470/#3471).
- **The progressive movie's `stts` runs, interleave tie-break, chunk boundary and `co64` round trip are pinned.** Variable durations must keep separate `stts` entries, equal chunk-start ticks must order the lowest track first, a sample starting exactly at the chunk boundary must open the next chunk, a `co64` table must resolve every sample as its `stco` twin does (and an offset past the file is reported, never wrapped), and the `stco`→`co64` retry has an ignored test that really crosses `u32::MAX` (audit 23 findings 64-68, #3472/#3473/#3474/#3475/#3476).
- **The PS private-stream header, its AC-3 probe and the MPEG-2 picture split are pinned.** The pointer is read big-endian (0x0123, not 0x0101), a payload too short for the header is refused instead of panicking, the `is_consistent` truth table covers every pointer boundary, a non-syncword payload is never classified AC-3, a complete frame in the prefix the pointer skips is not emitted, and a bare `00 00 01` at the end of a video ES does not index past it (audit 23 findings 69-73, #3477/#3478/#3479/#3480/#3481).
- **The FLV streaming demuxer's demand, frame-move accounting and short tag bodies are pinned.** `bytes_wanted` is asserted at every wait (13 for a fresh header, then the tag header, then the rest of the tag, never 0), `bytes_moved` is exactly the partial tag it keeps, a header at the maximum `DataOffset` is accepted and one past it refused, a header or tag that has fully arrived is consumed in the same `feed`, the bad-`PreviousTagSize` drain leaves exactly the trailing bytes, and video/audio bodies too short for their packet header are skipped while an empty AVC sequence header is ignored (audit 23 findings 77-80, #3504/#3505/#3506/#3507).
- **`FlvPayloadKind::name` and `flv_track_kind` are asserted.** The label pair (`video`/`audio`, with `Display` equal), and the classifier that decides which tracks an FLV/RTMP writer carries (AVC video, AAC audio, and `None` for anything else) had no direct test, and `on_metadata_body` now asserts the AVC track's 1280x720 geometry rather than a silent 0x0 (audit 23 findings 74-76, #3501/#3502/#3503).
- **Every `AudioSampleEntryV1`-eligible entry now requires an `stsd` version 1.** Only the `fLaC` arm was exercised, so an `mp4a`/`ac-3`/`ec-3`/`Opus`/`ac-4`/`mha1`/`dtsc` entry with `entry_version == 1` fell into `_ => 0` and was written into a version-0 `stsd`, which ISO/IEC 14496-12:2026 §12.2.3.2 forbids (audit 23 finding 18, #3318).
- **`co64`, `vmhd`, `smhd` and `edts` are pinned as typed children, not silent opaque fallbacks.** Each parse arm's fallback is byte-identical, so a deleted arm still round-tripped while the typed field stayed `None`; two-offset `co64`, both media headers and an `edts/elst` now assert their typed values and byte round trip (audit 23 finding 19, #3319).
- **Opaque children of `dinf`/`edts`/`mdia` keep their wire order and size.** A wrong `typed_four_ccs`/`child_order` reordered a vendor box behind the typed child, and a wrong opaque `serialized_len` mis-sized the header; both orders plus an opaque-only container now round-trip (audit 23 finding 20, #3320).
- **The audio config-box scan keeps an 8-byte child and reads the second size byte.** `sz <= 8` dropped a header-only config box with everything after it, and a wrong byte index was invisible below 64 KiB; a `[free(8)][esds]` area and a 65 552-byte child followed by another now pin the result (audit 23 finding 21, #3321).
- **An `stsd` keeps a trailing header-only sample entry.** When the last entry ended exactly at `off + 8`, the `>` guard dropped it, shrinking the box below its `entry_count`; a lone 8-byte entry and one after a real `avc1` entry now round-trip (audit 23 finding 22, #3322).
- **`protect_init_segment` is tested on an init-only buffer.** Every test fed the muxer's whole output, so `prefix_len * moov_len` stayed inside the buffer; a bare `ftyp`+`moov` now parses back with its appended `sinf` (audit 23 finding 23, #3323).
- **`saio` version 1, multiple offsets and `aux_info_type` are pinned.** With one zero-upper-byte offset the index arithmetic was invisible; v0 with three offsets, v1 with two 64-bit offsets, and v1 with the auxiliary-info pair now assert their literals and byte round trip (audit 23 finding 24, #3324).
- **Truncated `saio`/`frma` input is rejected, not indexed.** A loosened guard went straight to `bytes[8..12]`; a 10-byte `saio` header, a 3-byte body and a 10-byte `frma` now return `Err` (audit 23 finding 25, #3325).
- **`schm` carrying a `scheme_uri` is pinned, and the fixture asserts none.** Flags-0 boxes parse as `None`, and a flags-1 box with `urn:x\0` round-trips byte-exactly at the right offset (audit 23 finding 26, #3326).
- **`schi`/`sinf` vendor boxes, empty boxes and 300/65 552-byte boxes are preserved.** The `extra_boxes` branches were never run; both containers now keep every sibling, size themselves and round-trip (audit 23 finding 27, #3327).
- **An frma-only `sinf` parses, and a truncated `schm` reports its exact shortfall.** The `<=` guard rejected a valid 12-byte body and a cut-short `schm` slipped past a `&&`/`==` guard into an out-of-range slice (audit 23 finding 28, #3328).
- **`ConstantIvSenc::name`/`Display` labels are pinned** to `"emit"`/`"omit"` (audit 23 finding 29, #3329).
- **The WebM/Matroska demuxer's lacing, codec dispatch and EBML framing boundaries are pinned.** An EBML lace whose running size reaches exactly 0 is a zero-length frame (not a negative size) and one below 0 is reported as negative; the no-`DefaultDuration` step skips a zero-gap block pair and divides by the block span; an unsupported CodecID (`V_AV1`, `A_AC3`) is skipped rather than sent to the HEVC/AAC parser; the VP8 key-frame bit, Xiph lacing `need` and identification-header `need` payloads are asserted; a Vorbis sample rate above 64 kHz pins every byte offset; the Opus family-1 channel-mapping table is parsed and a head one byte short is an error; the unknown-size-Cluster sibling scan rejects a decoy `Cluster` id whose size overruns the buffer; and a truncated or five-byte element ID is a damaged unit, not a panic or a parsed element (audit 23 findings 111-118, #3586-#3593).
- **The IR field-enum labels, Vorbis channel accessors and display-change set are pinned.** Every `name()` of `AudioType`/`MixType`/`EditorialClassification`/`AudioRole`/`DataCarriage`/`SubtitleFormat`/`TransferCharacteristics`/`ActiveFormatDescription`/`UserDataCarriage`/`AfdPersistence`/`DiscontinuityKind`/`AbandonReason`/`InputDegradation` is asserted with its `Display`, Vorbis reports its channel count through both accessors, `DisplayChangeSet::initial`/`any()`/`names()` and the AFD wire code are checked, `is_mpeg2()` is false for an H.264-shaped geometry, and VVC/AV1/VP9/MPEG-2 sample entries and their 16.16 `tkhd` size carry the coded dimensions (audit 23 findings 119, 122-124, #3594/#3597/#3598/#3599).
- **Only the first PMT `AAC_descriptor` sets `he_aac`, and the supplementary descriptor's own language marks audio description.** A later plain AAC-LC descriptor no longer clears an earlier HE-AAC v2 signal, and a supplementary language equal to `qad` is audio description while any other language leaves the track Main (audit 23 findings 120-121, #3595/#3596).
- **A truncated `vvc1` sample entry reports the length it actually requires.** Its guard was `8 + 78 + 8` (94 bytes) but the error reported `need: 8 + 80 + 8` (96), so a caller sizing a buffer from the error allocated two bytes it never needed; the guard is now the shared `BARE_ENTRY_MIN_LEN` via `need_in`, matching `avc1`/`hvc1` (audit 23 finding 100, #3574).
- **The sample-entry minimum-length and config-body boundaries are pinned.** A 93-byte `avc1`/`hvc1`/`vvc1` entry, a config box that is exactly its 8-byte header, the constructors' default `compressorname`, and a trailing child declaring one byte past the region now each assert the exact outcome, so the shared minimum cannot shrink and an empty config body cannot take the parse path (audit 23 findings 99, 101-102, #3573/#3575/#3576).
- **The PS demux frame period and AC-3 anchor drift are pinned.** `stamped_frame_duration`/`interpolate_dts` were only exercised with the first stamp at index 0, where an index-sign error is invisible, and no PS AC-3 stream crossed the re-anchor threshold; stamps on AUs 2 and 6, descending/equal stamps, and drift of exactly the threshold, one tick past it and of the opposite sign now pin each branch (audit 23 findings 96-97, #3570/#3571).
- **`Media::trim`'s exclusive end and sync snap are pinned.** No sample sat exactly on the exclusive end, so an inclusive comparison could keep it, and no track started with a non-sync sample, so the snap-back loop's `idx > 0` bound was unobserved. Tests assert the end-edge sample is absent on both tracks, that the anchor's end edge is not a snap point, and that an all-non-sync track trims without panicking (audit 23 finding 98, #3572).
- **A `tref` with several track ids per reference type serializes at the right offsets.** Single-id boxes kept a `*=` cursor advance invisible; a two-type box with three ids now pins the exact bytes and the parsed order (audit 23 finding 103, #3577).
- **The WebM demuxer's header minimums, lacing guards, BlockGroup sync inference and resync offsets are pinned.** Truncated VP8 and Vorbis headers, an unlaced block starting with `0xFF`, a block shorter than its own header, `ReferenceBlock` sync inference, a damaged BlockGroup, `DefaultDuration` frame timing, the first Cluster after damage and each damage's byte offset now each have a test on synthetic or real WebM input (audit 23 findings 104-110, #3578/#3579/#3580/#3581/#3582/#3583/#3584).
- **`sidx` serialization refuses an out-of-range reference type or SAP field instead of misframing the box.** `SidxReference`'s `reference_type` (1 bit), `starts_with_sap` (1 bit) and `sap_type` (3 bits) were shifted into the reference words unchecked, so `sap_type = 8` set the `starts_with_sap` bit of the same word and `reference_type = 2` vanished, silently corrupting the random-access index a player or packager reads. Each now goes through `fit_bits` like `referenced_size` and `sap_delta_time`, so an out-of-range value is a typed `FieldOverflow` error (audit 23 finding 54, #3424).
- **The `stts`/`ctts`/`cslg`/`elst`/`sidx`/`ssrt` timing-box boundaries are pinned.** Truncated bodies at every cut point were unpinned (a body ending inside the `ssrt` 16-bit `entry_count`, an `elst` entry one byte short, a `cslg` payload short of its five fields, a `sidx` body inside its fixed part or its final reference, a 3-byte `stts` body), as were valid-but-empty forms (a long-form `ssrt` with no entries, an empty `elst`), the high byte of the long-form `ssrt` and `sidx` counts, every byte index of the 32-bit and 64-bit timing fields, `cslg`'s reported length/size field and the `sidx` `starts_with_SAP` mask. Each is now asserted against literal spec-derived bytes and error payloads (audit 23 findings 41-53, #3411-#3423).
- **The ffprobe golden gate can no longer skip itself on CI.** `tests/golden_gate.rs` skipped every case when `ffprobe` was absent, and its CI job was `continue-on-error`, so a broken CMAF/progressive/TS-HLS/DASH output could ship green; `REQUIRE_FFPROBE=1` (set on the job, which installs ffmpeg itself) turns a missing tool into a failure and the job is required (audit 23 finding 17, #3266).
- **The init-segment box tree's fixed-offset readers and table walkers are pinned.** A `mvhd`/`tkhd` matrix with non-zero low bytes (the identity matrix every test used could not tell a wrong byte index from a right one), `walk_children`'s trailing-child-header shortfall fields, `ChildOrder::is_empty`, a `url ` entry's external `location` (rewritten as self-contained before), `co64`'s 8-byte entries, `AudioSampleEntryV1`'s `1 << 16` samplerate placeholder, and the `stsc`/`stsz`/`dref` table walks (a declared-but-absent entry, the last entry that fits, and a short `urn `) now each have a test that asserts the literal values (audit 23 findings 1-3 and 13-16, #3250/#3251/#3252/#3262/#3263/#3264/#3265).
- **`prft` and `sgpd` are parsed and written at their boundaries.** Every `prft` field was tested with zero upper bytes and its `serialize_into` byte count was unpinned, and `sgpd`'s per-entry lengths, group index and hostile `entry_count`/`description_length` bounds were only reached by valid small-box input; both now assert every field (including a `default_length` above 255), the returned lengths, every truncation as an exact `BufferTooShort`, and the hostile-count `need` values (audit 23 findings 11-12, #3260/#3261).
- **`sbgp`, `subs` (v0/v1/v2) and `ssrt` are pinned at their boundaries.** A version-0 `sgpd` with entries of different widths was never serialized, so a per-entry length prefix could be emitted into a format that has none, and an empty version-1 `sgpd` indexed `entries[0]`; `sbgp`'s empty box, every truncated body and multi-byte entry values (a wrong byte offset read the same zeros); `subs`'s size field, entry `wire_len` and `serialized_len` (`+` movable to `*`), an entry whose last subsample count is 0 (rejected by a `<` becoming `<=`), every one-byte truncation in v0/v1/v2 and both size/reference forms, the 4-byte `subsample_size` and 257-entry counts, and the `codec_specific_parameters` 1..=4-byte range (a `||` becoming `&&` wrote a zero-length or over-long csp) had no test; `ssrt`'s body guard behind a 16-byte largesize header was unreached. All now assert literal bytes, exact `need`/`have` and round trips (audit 23 findings 30-40, #3374/#3375/#3376/#3377/#3378/#3379/#3380/#3381/#3382/#3383/#3384).
- **`BoxType::name`, the header-size boundaries and the FullBox writers are pinned.** The 54 `BoxType::name` labels (the #204 label of every box type) had no test, so a deleted arm silently became `"<unknown>"`; the 64-bit `largesize`/`uuid` header boundaries, the `FullBoxHeader` return value, the `for_payload` `uuid` extra 16 bytes, `Display`'s literal space and `clamped_boxes`' too-short-box guard were unpinned too (audit 23 findings 8-10, #3257/#3258/#3259).
- **A version-1 `pssh` now round-trips.** Every `pssh` test used version 0, where the `KID_count`/KID-table branch is skipped entirely, so `serialized_len` could ignore the KID table, a KID could be copied from the wrong offset and `KID_count`/`DataSize` could be mis-sized with every test green — the Widevine/PlayReady v1 forms are the normal production input (ISO/IEC 23001-7 §12.1). A three-KID, 300-byte-Data box now pins the serialized length, the KID_count, KID and DataSize offsets, the returned byte count and the byte-exact round trip (audit 23 finding 4, #3253).
- **`tenc`/`senc`/`pssh`/`saiz` reject truncated input instead of panicking.** Each `need_in` guard sits in front of a direct index, so loosening one changed no valid parse; every prefix of a valid box (and a `tenc` cut inside its constant IV) must now be `BufferTooShort` with the exact `need`/`have`/`what` (audit 23 finding 5, #3254).
- **A `tenc` with a constant IV reports the length it wrote.** `serialize_into` returned `c` after `c += iv.len()`, movable to `*=` with nothing observing the wrong count — every cbcs stream's `tenc` carries that IV (audit 23 finding 6, #3255).
- **A per-sample-size `saiz` table is parsed with more than one entry.** The `offset + table` bound became `offset * table` unnoticed; version 0/1/2 boxes with four entries (`[8, 16, 24, 16]`) now assert their sizes and round trip (audit 23 finding 7, #3256).
- The damaged-access-unit probe in `ts_demux` carried a leftover `let _ = track_id;` that discarded and re-derived nothing; the statement is gone (audit 22 finding 69).
- **`LiveJoin::is_keep`, the policy getter and the VVC join path are pinned.** `is_keep()` was asserted only through callers and could be a constant; the VVC arm of `for_config` and the VVC IDR/CRA random-access kinds had no test, so a live H.266 stream never joined. New gates cover each decision, the non-default policy round trip, VVC IDR_W_RADL/IDR_N_LP/CRA, and the leading-picture boundary (`pts == rap_pts` kept, one tick earlier dropped), including an HEVC sample that also carries a parameter set (audit 22 finding 62, #3093).
- **DASH RFC 6381 MPEG codec strings, the Dolby Vision companion-set disqualifiers and an empty duration list are pinned.** `oti_of` could return a constant (the `mp4v.61`/`mp4a.6B` strings never observed), each `||` in the companion-set gate could flip, and an empty caller-supplied `TrackSegments` list indexed `durs[0]`. Tests assert the OTI-derived strings from a real `esds`, each disqualifier alone (AVC base, dual layer, non-HEVC profile, non-compatible base layer), the empty-list fallback and the `Addressing` labels (audit 22 finding 66, #3097).
- **The TS demuxer's live-track attribution and drained-degraded budget are pinned.** A continuity gap, an over-budget PES, a truncated unit and a scrambled payload on a resolved PID must all name `track: Some(..)` (the `None` arm was untested), the PES cap is asserted at exactly and one byte past `MAX_PES_BUFFER_BYTES`, and a test loops three drained waves of `InputDegraded` to prove the budget is released rather than accumulated by `poll_event` (audit 22 finding 55, #3086).
- **The RTP track aligner is pinned end to end.** `note_rtp_info`/`refresh_from_rtp_info` could be no-ops, `flush` could drop every held sample, the unit conversions and the backward-slew step could be constants, and the switch/discontinuity threshold and `current_state` polarity were untested. Tests now exercise RTP-Info placement (and that a later Sender Report does not move it), held-sample flush and its bound, the exact `SR_SWITCH_TOLERANCE_US` boundary (equal absorbed, one microsecond past steps), the half-sample backward slew, conversions at 48/90 kHz, label/state reporting and skew counts (audit 22 finding 60, #3091).
- **The splice reference-track pick and trick-play/I-frame boundaries are pinned.** `pick_reference_track` could return track 0 regardless (audio-first media), the `either side has a dts` rule could become `&&`, the resume point at a past-the-end split and the boundary decode time could flip, and `append_iframe_track` and `IdrWait::tripped` were unasserted. Tests cover an audio-first media using its video track as the reference, the duration-sum fallback and past-the-end resume, appended-sample timing and the out-of-range error, and the IDR wait binding (audit 22 finding 63, #3094).
- **The SDP playable-payload predicates are pinned.** `first_encoding_name`/`is_played_encoding` could be constants, a present-but-broken `sprop-parameter-sets` could be accepted with a placeholder `avcC`, an unparsable `rtpmap` could fall back to 90 kHz, any audio section could be built as AAC, and the leading payload-type token could be stripped from a non-numeric word. Table-driven tests now fix each row (audit 22 finding 61, #3092).
- **The FLV muxer's CompositionTime, mono/stereo flag and first-track pick are pinned, and the demuxer's SI24/tag boundaries are constant-checked.** A `>>`->`<<` wrote every B-frame composition offset wrong, the SoundType could be hardcoded, `locate_av_tracks` could pick the last track, and the SI24/32-bit-ms limits, error mapping, tag-length guards and last-sample duration were untested. Tests read the exact wire bytes through an independent FLV tag parser, assert the SI24 and millisecond limits, pin `FlvError` labels/conversions, and check the six-sample duration backfill (audit 22 findings 64/65, #3095/#3096).
- **`tfhd` parse bounds and `track_ID` byte order are pinned, and the media-fragment `trun` flags are pinned.** A truncated `tfhd` (0..=7 body bytes) must be a typed `BufferTooShort`, the four `track_ID` bytes are asserted as one big-endian `u32` including non-zero upper bytes, and `media_fragment_run`'s serialized `trun` flags are asserted for runs with and without composition offsets; the stored flags are kept because a zero-sample `trun` serializes them verbatim (audit 22 finding 68, #3099).
- **`cbcs`'s `0:0` pattern is pinned as full-sample protection.** Flipping either `crypt_byte_block == 0` / `skip_byte_block == 0` comparison left every CENC test green, so a `cbcs` audio track could be left in the clear or fail to decrypt. A `WholeSample` `cbcs` sample of five blocks plus a seven-byte tail is now compared byte-for-byte against an independent AES-128-CBC over the blocks, with a `1:9` contrast and the rejected `0:nonzero` pattern (audit 22 finding 67, #3098).
- **HEVC parameter-set gating is pinned through the probe and re-probe.** A garbage VPS/PPS could be counted as a valid set, a replaced VPS could lose the changed flag, a seeded probe could be overwritten by a later valid set, the hvcC minimum-size and MpegH config-length boundaries were unpinned, and an HE-AAC probe could lose its output/core duration scale. Tests drive `ParameterSets::observe`, `seed_probe_parameter_sets` and `finalize_probe` with the real `ts/hevc/main.ts` VPS/SPS/PPS and a main10 seed (audit 22 finding 56, #3087).
- **Cross-PES audio carry and E-AC-3 hold-back are pinned at the cursor.** A multi-frame hold released on a re-anchor and at a flush now asserts every dts/pts value, `clear_audio_carry` must flush the held unit and drop the tail, the re-anchor threshold is pinned at exactly 1 800 ticks and one tick past, and a payload that completes the 7-byte ADTS header exactly is not treated as mid-frame when the completed header is invalid. The `scale_plan_durations` `>` is equivalent to `>=` (scaling by 1 is the identity) (audit 22 finding 57, #3088).
- **The probe backlog, stuck-head, E-AC-3 walk and tail-resolution gates are pinned.** Exact-cap and one-byte-over backlog abandonment, the E-AC-3 walk growth threshold and tail cap, the stuck-head byte/input bounds, strict PMT order never stepping over a head, damaged-promotion AFD-only suppression of a live display change, a split E-AC-3 header resolving from the joined window, the non-E-AC-3 tail skip over a real E-AC-3 frame, and a resolved E-AC-3 track keeping its state are all asserted; the probe limit constants are literal (audit 22 finding 58, #3089).
- **The remaining TS demux boundaries are pinned.** A zero-span is not a frame period, an unstamped PES masks the fallback back onto 33 bits, a multi-section PMT is ignored while `(0,0)` is accepted, unattributed eviction happens only one byte past the cap, `Stage::demand` saturates one packet early, a zero-length adaptation field is not a signalled discontinuity, an unbounded PES is flushed whole at end of input while a bounded one short of its declared length is not, and out-of-range track re-insertion/replacement behave (audit 22 finding 59, #3090).
- **The display-geometry ffmpeg oracle tests can no longer pass by testing nothing.** `tests/it/display_demux.rs` carried the author's absolute `/Volumes/...` fixture path, so on CI, in any other checkout and in every git worktree both tests printed `SKIP: private fixture missing` and passed (from a worktree that path also pointed at the MAIN checkout's private data, silently testing another commit). They now resolve the capture through `test_fixtures::require` (a loud skip only without a private checkout, a hard failure under `REQUIRE_PRIVATE_FIXTURES=1`, or when the checkout has it but the file is missing) and gate on `test_fixtures::process::tool_available("ffmpeg", "-version")` with a `REQUIRE_FFMPEG=1` hard failure; the CI `golden-gate` job, the one that installs ffmpeg, now restores the private fixtures and runs them with `REQUIRE_FFMPEG=1`. A new `test-fixtures` guard fails if any test file hard-codes an absolute `/Volumes/`, `/Users/` or `C:/Users/` path (audit 21 finding 59, #2954).
- **The PAFF fixtures can no longer be blessed from the code under test.** `tests/it/paff_pairing.rs` kept a `#[ignore]`d generator that rewrote `fixtures/video/paff/` from `paff_gen`'s current output, so `cargo test -- --ignored` re-created the goldens the neighbouring test compares against. The writer is now `examples/regen_paff_fixtures` (`cargo run -p transmux --example regen_paff_fixtures -- --write`), and the pinning test checks each committed file against the SHA-256 recorded in `fixtures/video/paff/PROVENANCE.md` as well as against the generator, so a regeneration has to update the recorded digest in the same commit (audit 21 finding 61, #2956).
- **The TS muxer's PMT, PSI packetisation, repetition schedule and PCR filler are pinned.** 46 surviving mutants in `ts_mux.rs` showed that no test observed (1) the PMT `stream_type` of an MPEG-2 video, an MPEG-1 vs MPEG-2 Layer audio (`0x03` vs `0x04` from the `esds` OTI), a data-PES, a data-sections and an MPEG-H track — a track could be dropped from the PMT, or a receiver told to decode it as the wrong codec, with every test green; (2) a PMT longer than 183 bytes, where the 184-byte PSI payload split (`pointer_field` only on the PUSI packet, continuation capacity, 0xFF stuffing) could be perturbed silently; (3) the PAT/PMT repetition schedule, whose `due`/catch-up arithmetic keeps TR 101 290 indicators 1.3/1.5 satisfied, and the PCR-only filler that keeps indicator 2.3 (40 ms) satisfied across a sparse audio/video gap. `tests/it/ts_mux_psi_pcr.rs` muxes one track per carriage and parses the muxed PMT back, splits a 220-byte 12-ES PMT over two packets, asserts an exact PAT count and gap for a 250-sample 40 ms grid, and asserts 24 PCR-only packets exactly 3 600 ticks apart across a one-second gap (and none across a gap of exactly the bound); the `ts_mux` unit tests add the 183/184-byte packetisation boundary and the 4 095-byte `ES_info` cap (audit 21 finding 56, #2951).
- **The TS demuxer pins its audio frame cursor, PSI CRC gate, discontinuity rebase, MPEG-2 random-access detection and DoS caps at their boundaries.** Mutants surviving across `ts_demux.rs` showed the audio carry path (a frame straddling a PES boundary, the held-back E-AC-3 access unit and the frame cursor that continues past it), the PSI `CRC_32` gate that decides whether a PAT/PMT is trusted at all, the signalled-discontinuity rebase that keeps `dts` monotonic across a splice, the MPEG-2 `sequence_header`/I-picture scan that marks segment cut points, and the two 4 MiB pre-PMT/PES memory caps were unpinned: a threshold boundary, a start-code byte or a length check could be moved one tick or one byte with every test green. New `ts_demux` tests exercise a real ADTS frame stream whose wire stamps sit exactly at, and one tick past, the 1 800-tick (20 ms) re-anchor threshold; a held E-AC-3 access unit flushed at the old cursor (and the cursor advancing by exactly one 1 536-sample frame); a restart that drops the audio anchor seed and a `Probing` PID backlog; PSI sections of 183/184/259 bytes with one flipped CRC byte, a `section_syntax_indicator` of 0 and a length below the header + CRC; the rebase boundaries (a full period back lifts, a fractional one is the old cadence, a shared offset landing exactly on, or half the 33-bit range past, the last stamp is refused); `mpeg2_is_sync` for a sequence header, an I- and a P-picture and for stray `0x00`/`0x01` bytes that are not a start code; the E-AC-3 tail classifier at `bsid` 1/8 and at a dependent `strmtyp`; a degenerate and an exactly-minimum E-AC-3 frame length; invalid SPS/PPS/VPS counting; the 1 800-tick audio threshold at a low sample rate; and the two caps as the literal `4_194_304` (audit 21 finding 57, #2952).
- `frag_offsets::MAX_SAMPLE_BYTES_PER_INPUT_LENGTH` and `sample_bytes_budget`'s literal values are asserted, so the sample-byte allowance cannot change silently (audit 21 finding 49, #2944).

- **AV1 `initial_presentation_delay_minus_one` serializes its presence bit and delay.** The only `av1C` fixture carried `None`, so a present delay could be ORed/XORed into the wrong nibble, writing 3 as `0x1F` (wrong delay, presence bit intact). Delays 3 and 15 now assert `0x13`/`0x1F` and parse back (audit 23 finding 224, #3732).

- **An `avcC` with SPS extensions gets the right length and writes each extension once.** Every test record had `sps_ext: vec![]`, so the `2 + len` length term and the cursor advance were unexercised: a High-profile record with two extensions would report a wrong length or have the second overwrite the first. Two extensions of 3 and 5 bytes now assert the exact 29-byte body and parse back (audit 23 finding 225, #3733).
- **The `avcC` box's `serialize_into` return value and the record's `Display` are pinned.** Callers use `serialized_len`, so the serializer could return `8 * config_len` unnoticed, and the `Display` could print nothing. A known record now asserts the written length equals `serialized_len` and the exact `AVC(profile=100, ...)` string (audit 23 finding 226, #3734).

- **`declares_no_parameter_sets` requires both arrays empty.** Only the both-empty and both-full cases were tested, so an `avcp` entry with an SPS but no PPS (or the reverse) could be accepted as declaring none, hiding the §5.4.3.1 violation. Both mixed shapes now report the sets present (audit 23 finding 227, #3735).

- **AVS secondary layer configurations are selected by their own FourCC.** An `avst` entry's `la2c` box could return `None` (the arm deleted), and an `avs3` entry's first unrelated child (`btrt`) could be decoded as `lavc` (the FourCC guard forced true). A `la2c` child now decodes for `avst`, a `btrt` before a `lavc` is skipped, and a `btrt`-only entry yields `None` (audit 23 finding 228, #3736).
- **A three-byte `av2c` sequence-header record is accepted.** The `bytes.len() < 3` boundary was never hit, so the exact minimum (version + zero length, no trailing byte) could be rejected as short; both the acceptance and the two-byte `BufferTooShort { need: 3, have: 2 }` are now asserted (audit 23 finding 229, #3737).
- **The `lrap` entry writes every library sample once and the `a3lg` entry is zero bytes.** With two or more samples the cursor `+= 2` could become `*= 2`, overwriting the wrong offsets, and the empty entry's length could report 1. Three samples now assert the exact seven bytes and round-trip, and `LibrarySampleGroupEntry::serialized_len()` is asserted to be 0 (audit 23 finding 230, #3738).
- **A lossless `dca3` with long `addition_info` and no explicit frequency serializes correctly.** `8 * len` was only tested where `8 + len` rounded to the same byte, and the `(false, None)` arm was never written; a five-byte addition list and `sampling_frequency_index` 2 now assert the exact 10-byte body and round-trip, and the GeneralHigh path its own 13-byte body (audit 23 finding 231, #3739).

- **`CaptionDetector::for_config` keeps its HEVC and MPEG-2 carriages.** Deleting either arm returned `None`, silently disabling caption detection for every HEVC or MPEG-2 track; both codecs, a synthetic HEVC prefix-SEI CC1 sample, and a non-video config now pin the selection (audit 23 finding 236, #3744).
- **An MPEG-2 user-data payload shorter than the four-byte identifier is skipped, not sliced past.** The `payload.len() < 4` guard protected `split_at(4)`; a two-byte user_data before a valid ATSC payload now leaves the detector working and still finds CC1 (audit 23 finding 237, #3745).

- **Every public spec-enum `name()`/`Display` label in these modules is asserted.** No test checked the strings, so a label could be blanked or garbled while CI stayed green; `LibraryDependencyIdc`, `AvsVideoEntryKind`, `AvsVideoConfig`, `Avs3AudioContent`, `Ca3Config`, `DetectedCaption`, `DoviSampleEntryKind` and `Container` now assert each variant's token and its `Display` form (audit 23 finding 232, #3740).
- **`Container::segment_extension` is pinned to each container's own extension.** A blank or wrong extension would produce unplayable segment/part URLs; `m4s`, `ts` and `vtt` are now asserted alongside the `name()` tokens (audit 23 finding 233, #3741).

- **A full 64-bit bit-field read is accepted and its boundary pinned.** The explicit `n > 64` guards could become `>=`/`==`, refusing the valid 64-bit maximum and leaving a 65-bit request to the fallback path; `read_bits_checked` and `BitReader::read_bits` now read exactly 64 bits big-endian, and 65 bits is still refused (audit 23 finding 234, #3742).
- **`bit_error` keeps the offending value and reason for over-wide and too-many-bits errors.** Deleting either arm fell back to a generic `value: 0, reason: "bit reader error"`, losing the diagnostic; both are now asserted directly (audit 23 finding 235, #3743).
- **An unterminated `stpp` namespace reports the exact missing-byte count.** No test read the `BufferTooShort.need` from `parse_cstring`, so its `+ 1` could be dropped or turned into a product; a `stpp` body without the NUL now asserts `need == body.len() + 1` (audit 23 finding 335, #3858).
- **`VttCueBox` equality observes each content field and ignores wire order.** A payload/settings/id/extra difference could compare equal in round-trip assertions; four one-field variants now assert inequality and a reordered candidate asserts equality (audit 23 finding 336, #3859).
- **A `vttc`/`wvtt` child walk reads second and empty children, and a removed extra is not re-indexed.** With only a leading child the `pos + N` and `sz < 8` boundaries were invisible, and `write_order`'s `<` could let a stale extra index panic; multi-child cues, an 8-byte empty child, trailing short garbage and an extra pop now pin the walk and serialization (audit 23 finding 337, #3860).
- **An unknown `wvtt` sample box and entry-level extras serialize to their announced length.** `WvttSampleBox::Other` and `WvttSampleEntry::extra_boxes` were never written in a test; a `vtte` plus 5-byte `abcd` box and an entry with two extras now pin `serialized_len`, the returned count and a byte-identical round trip (audit 23 finding 338, #3861).
- **The `AfdSignal` and `ColourType` labels render their spec tokens.** `name()` and `Display` were unasserted; `no_format`/`format`, `nclx`/`rICC`/`prof`/`reserved` and `reserved(0x61626364)` are now exact (audit 23 finding 339, #3862).
- **A minimum-length T.35 bar-data payload and each bar flag are pinned.** A 9-byte bar message with no flags is accepted and 8 bytes is not, and each of `0x80`/`0x40`/`0x20`/`0x10` alone yields only its own field, killing a mask slip and a dropped not (audit 23 finding 340, #3863).
- **Each bar-present flag reads its own value.** Only the all-flags-set case was tested, so a `&`/`|`/`^` slip or a removed `!` could read a different field set; four single-flag payloads and the no-flag case now pin the fields (audit 23 finding 341, #3864).
- **A `clap` field's second byte comes from the next wire byte.** Every tested value had equal high bytes, so `at + 1` mistyped as `at * 1` read the same; a width of `0x0102_0304` and an offset of `-0x0001_0203` now round-trip exactly (audit 23 finding 342, #3865).
- **The VVC NAL-unit type codes, DCI/OPI array shape and labels are pinned.** `to_u8`, the absent `num_nalus` field for DCI/OPI and `name()` were unobserved; 12..=17 plus `Other(20)` round-trip, a DCI+OPI record matches exact bytes without a count field, and every label is asserted (audit 23 finding 343, #3866).
- **The VVC record rejects `LengthSizeMinusOne = 2`, writes length sizes 0/1 and reports its real box length.** `is_valid_length_size`, the 2-bit mask, `Display` and `VvcConfigurationBox::serialize_into`'s return were unasserted; each is now pinned, with 0- and 2-sub-profile PTLs round-tripping at the announced length (audit 23 finding 344, #3867).
- **Each AAC-hbr header width is required on its own.** A `||` could become `&&` and accept a stream deviating in only `sizeLength`, `indexLength` or `indexDeltaLength`; each single deviation is now unplayable and 13/3/3 is playable (audit 23 finding 345, #3868).
- **`derive_nominal_frame_duration` skips a pair with no intervening frames.** Without `-D warnings` the `frames > 0` guard is testable, and a `>=` mutant divides by zero; a zero-frame block followed by a two-frame block now asserts the 20-tick step from the first positive pair (audit 23 re-judged mutant, #3788).

## [0.32.1] - 2026-11-17
### Fixed
- **Overlapping samples can no longer each copy the same bytes (quadratic memory).** `progressive_demux::sample_layout` bounded only `stsz.sample_count` against the file length, so `stco` entries all pointing at one region with a uniform `stsz` made `sample_count x sample_size` samples — `file_len^2` bytes from a `file_len` input — and every one of them copied those same bytes again. The expander now accumulates the resolved sample bytes and refuses a total past `frag_offsets::MAX_SAMPLE_BYTES_PER_INPUT_LENGTH` times the input length (samples that do not overlap can never total more) with the typed `Error::SampleDataBudgetExceeded { limit }`; the protected-progressive path of `CencDecryptor` expands through the same function and inherits the bound (audit 20 finding 6, #2817).
- **The fMP4 sample-byte bound is per run, not per `moof`.** `Fmp4Demux` and `CencDecryptor` capped each fragment's sample total against the file length, so one large `mdat` followed by N tiny `moof`s that each name it in `tfhd.base_data_offset` passed every check and copied the whole payload N times (tens of GB from a few MB). Both now thread one never-refilled counter through the run (`frag_offsets::sample_ranges_in_run`) and refuse a fragment past `MAX_SAMPLE_BYTES_PER_INPUT_LENGTH` times the input length with `Error::SampleDataBudgetExceeded`; `Fmp4Demux` records such a fragment in `Media::degraded` and keeps the samples before it, while `CencDecryptor::demux` returns the error (audit 20 finding 13, #2824).
- **The `mdat` containment check is a binary search.** Every resolved sample asked whether it lies inside some `mdat` payload by scanning the file's whole payload list, so a file of 8-byte empty `mdat`s and a `trun` of zero-size samples cost O(samples x mdats) — 2e11 comparisons for a 1.6 MB input. `mdat_ranges` is file-ordered and disjoint, so only the first payload whose end reaches the sample can contain it: `partition_point` makes the check O(log mdats) (audit 20 finding 39, #2850).

## [0.32.0] - 2026-11-15
- `scte35-splice` 6 -> 7: `SpliceTime::pts_time` is a validated `broadcast_common::clock33::Clock33`, and `SpliceInsert` carries its flags and times in one `SpliceMode` (see that crate's changelog).

### Changed
- BREAKING: the segmenters and packagers take and expose their durations as `core::time::Duration` instead of bare `f64` seconds, `u32` milliseconds or `u64` nanoseconds (part of #2731). `Segmenter::new`, `ll_hls::LlHlsSegmenter::with_part_target`/`with_part_target_at`, `ll_dash::LlSegmenter::new`, `repackage::Repackage::new` and `ll_dash::LlDashPackager::new` take their target/segment/chunk duration as a `Duration`; `ll_hls::PartInfo::duration` and `ll_hls::SegmentInfo::duration` and `ts_hls::TsSegment::duration` are `Duration`s; `LlHlsSegmenter::part_target_secs()`/`part_target_ms()` become one `part_target() -> Duration`; `LlDashPackager::segment_duration_secs`/`chunk_duration_secs` are `segment_duration`/`chunk_duration: Duration` and `availability_time_offset()` returns that `Duration`; `SmoothPackager::target_duration_secs: u32` is `target_duration: Duration`; and `LlHlsSegmenter::set_start_time_ns`/`StreamingTsHlsSegmenter::set_start_time_ns` are removed in favour of the existing `set_start_time(Duration)`. Wire formats are unchanged (a `Duration` renders the same decimal seconds at the encode edge). Migration: `Segmenter::new(t, ts, 2.0)` -> `Segmenter::new(t, ts, Duration::from_secs(2))`, `with_part_target(t, ts, 1.0, 334)` -> `with_part_target(t, ts, Duration::from_secs(1), Duration::from_millis(334))`, `part_target_ms()` -> `part_target()`, `set_start_time_ns(ns)` -> `set_start_time(Duration::from_nanos(ns))`.
- `validate_media_segment` reports a timed sample with no stated span on a segment this crate wrote as `media.sample.timing`, the same finding `validate_cmaf_track` makes, without needing the init segment: a segment does not type its tracks, so every `traf` of a segment validated on its own is untyped and a zero `trun` duration there is an unstated span, not a declared zero length. A segment that carries no video-typed track at all keeps `media.sample.zero-duration` (`SegmentOrigin::External` zero spans, or a video-typed fragment in `FromIr`) (#2788).
- BREAKING: `Error::TimestampSpanOverflow` (a sample's `pts - dts` exceeds `i64`) and `Error::CompositionOffsetRange { offset }` (the offset does not fit the signed 32-bit `trun` field) replace the two `Error::InvalidInput("...")` strings from `Sample::composition_offset`, so a caller branches on the typed variant rather than the message text (#2734).
- BREAKING: the decoded codec records `AvcSpsInfo`, `HevcSpsInfo`, `VvcSpsInfo`, `AudioSpecificConfig`, `Ac3SyncframeInfo`, `Ec3SyncframeInfo`, `DtsCoreFrameInfo`, `NclxColourInfo`, `AvcFieldInfo` and `DecoderSpecificInfo` are `#[non_exhaustive]`, so a field the decoder learns to report later is an additive change for a consumer that holds one. A decoder or parser is the only producer: migrate to reading or parsing the record instead of building it by struct literal, and `AvcFieldInfo::new(bottom, frame_num, is_reference, idr)` and `NclxColourInfo::new(colour_primaries, transfer_characteristics, matrix_coefficients, full_range_flag)` (padding `reserved` = 0) build the two a caller composes itself (#2736).
- BREAKING: `DemuxEvent::ClockReference` carries the parsed `Pcr` itself (`pcr: Option<mpeg_ts::Pcr>`, and `clock_reference(ticks, pcr, ..)` takes it), so every observation keeps its 33-bit base and 9-bit extension (ISO/IEC 13818-1 §2.4.3.5) instead of only the first one. The side queue behind the batch fold grew by one entry per PCR for the life of a streaming demux and compared only its head against each event's 27 MHz `ticks`, so every later off-clock extension was lost and a failed rebuild dropped the sample silently; the queue is gone and `TsDemux` reads the wire value from the event (#2719).
- BREAKING: `FlvError` gains `TimestampBackwards { previous, next }` and `SampleDurationTooLarge { ticks }`. `StreamingFlvDemux` now reports a publish whose tag timestamps step backwards on a track as `TimestampBackwards` (it used to emit the previous sample with a silently zero-length span) and a forward delta too large for a span as `SampleDurationTooLarge`, instead of an unchecked `i64` subtract that panicked a debug build (#2720).
- BREAKING: a sample span is never invented, and the helpers that used to invent or swallow one are typed: `SampleTiming::with_duration` and `Sample::rescale_timescale` cannot fail (`with_duration` now returns `Self`, a positive span is exactly what it sets; `rescale_timescale` returns `Result<Self>` and refuses a span that no longer fits 32 bits instead of clamping it to one tick or `u32::MAX`). `Sample::new`/`from_annexb`/`from_raw` return `Result<Self>`: a PTS with no DTS is refused rather than fabricating `dts = pts`, and a zero span with no timestamps is refused rather than swallowed. A caller that has both timestamps uses the new infallible `Sample::timed`/`Sample::timed_annexb`/`Sample::timed_raw`; `Sample::from_duration` takes a `NonZeroU32`. The fragment validator gained `SegmentOrigin`: a zero span on a video track of a segment this crate wrote means the IR never stated one and is `media.sample.timing` (WARNING), while any other track's zero stays `media.sample.zero-duration` (ERROR); `validate_media_segment` and `validate_cmaf_track` take the origin (#2721).
- BREAKING: `SampleTiming` is now an enum instead of a struct. A sample with a clock carries `SampleTiming::Timed { dts, pts, duration: Option<NonZeroU32> }` (the span is stated where the source had one, `None` where it did not); a sample with only a span carries `SampleTiming::DurationOnly { duration: NonZeroU32 }`; and a section-carried track stays `timing: None`. `SampleTiming::from_options` is removed (use `SampleTiming::timed`, `SampleTiming::timed_with_duration` or `SampleTiming::duration_only`), and `Sample::composition_offset` now returns `Result<Option<i32>>` via `checked_sub` + `i32::try_from` instead of silently clamping an over-range offset (#2688).
- BREAKING: `PcrSample::pcr_27mhz: u64` is `PcrSample::pcr: mpeg_ts::Pcr` and `PcrSample::new` takes that `Pcr`. A PCR is a 33-bit base plus a 9-bit extension (ISO/IEC 13818-1 §2.4.3.5), so a capture's off-clock extension in `300..=511` now survives into the IR instead of being lost to a 27 MHz integer; the previous reading is `PcrSample::pcr_27mhz()`, which is `None` for such a value. Migration: `PcrSample::new(pcr.as_27mhz(), pid, index, discontinuity)` becomes `PcrSample::new(pcr, pid, index, discontinuity)` with the parsed `Pcr`, and `sample.pcr_27mhz` becomes `sample.pcr_27mhz()` (#2652).
- BREAKING: `smooth_fragment::fragment_track_id` returns the IR's `TrackId` instead of a raw `u32`, so a wire `tfhd@track_ID` never leaves the typed-id boundary. Migration: `fragment_track_id(x)?` now yields a `TrackId`; compare against `TrackId::new(1)` or call `.value()` for the integer (#2647).
- BREAKING: durations and positions are typed instead of bare integers: `TimelineJumpConfig::backward`/`forward_slack` and `with_backward`/`with_forward_slack` are `Duration`s (were `backward_us`/`forward_slack_us` and the `_us` setters; `DEFAULT_JUMP_BACKWARD`/`DEFAULT_JUMP_FORWARD_SLACK` replace the `_US` constants), `TsMux::with_psi_interval`/`psi_interval` and `StreamingTsMux::with_psi_interval`/`psi_interval` take and return `Option<Duration>` (`DEFAULT_PSI_INTERVAL`; `None` or a zero span writes the PSI once, was `Option<u32>` milliseconds), and `ll_dash::LlDashPackager::latency_target` is a `Duration` (was `latency_target_ms: u32`, still written as whole milliseconds). Migration: `with_psi_interval_ms(Some(100))` -> `with_psi_interval(Some(Duration::from_millis(100)))`, `with_backward_us(u)` -> `with_backward(Duration::from_micros(u))`, `LlDashPackager::new(s, c, 3000, t)` -> `new(s, c, Duration::from_secs(3), t)` (#2693).
- BREAKING: the HLS packagers' sequence numbers are the playlist's own types: `HlsPackager::media_sequence: u64` and `TsHlsPackager::media_sequence: u64` are `msn: broadcast_hls::MediaSequence`, `ll_hls::PartCutReady::msn` is a `MediaSequence` and its `part_index` a `broadcast_hls::PartIndex`, `PartInfo::part_index`, `PartCut::part_index` and `LlHlsSegmenter::follow_part`'s `segment_seq`/`part_index` are those types too, so the number a segmenter emits is the one a playlist and a client read with no lossy cast. Migration: wrap a literal with `MediaSequence::new(..)`/`PartIndex::new(..)`, read a number back with `.value()`; `follow_part`'s `u32` arguments become those types (#2699).
- BREAKING: `EncryptConfig`, `TimelineJumpConfig`, `ll_hls::PartInfo` and `ll_hls::SegmentInfo` are now `#[non_exhaustive]`; build them with `EncryptConfig::new(scheme, kid, subsample)` + `with_*`, `TimelineJumpConfig::default()` + `with_*`, and `PartInfo::new(bytes, duration, segment_seq, part_index)`/`SegmentInfo::new(bytes, duration, segment_seq)` + `with_*` instead of struct literals (#2664).
- BREAKING: every timescale is a `Timescale` end to end; none is a raw integer a consumer decides the meaning of zero for. `SegmentIndexBox::timescale`, `rtp::RtpStreamTrack::{clock_rate, new}`, `SdpTrack::clock_rate`, `TrackAligner::new` (its `(TrackId, bool, Timescale)` tuples, no longer reading a zero rate as 1 Hz), `DemuxEvent::ClockReference::clock_hz` and `clock_reference`, `IR_TIMESCALE`, `track_spec_from_quality_level`, `dash::TrickModeRepr::timescale` and `LlHlsSegmenter::with_part_target_at` take or hold `Timescale`; a zero `sidx.timescale` is `Error::InvalidValue`, and `CencDecryptor::demux` refuses a zero or missing `mvhd`/`mdhd` timescale (typed error) instead of falling back to 1000 Hz / the movie timescale. Added `VIDEO_CLOCK_TIMESCALE` and `SMOOTH_DEFAULT_TIMESCALE`. Migration: `90_000` -> `Timescale::from_nonzero(90_000)`; a runtime `u32` -> `Timescale::try_new(v)?` (#2657).
- The RTMP spokes match `rtmp_runtime::message::MessageTypeId` instead of the `msg_type` byte constants for the message types they dispatch on (`SetChunkSize`, `Audio`, `Video`, `DataAmf0`); no public transmux type changes (#2666).
- PTS/DTS demux reads go through `mpeg_pes`'s checked `Pts`/`Dts::ticks()` and the TS muxer writes the PTS-only field with its own `encode_timestamp` (the same `pack_marked` codec) instead of `mpeg_pes::Pts(u64)`; demux output and mux bytes are unchanged (#2747).

#### Changed
- PSI parsing/building in `ts_demux`/`ts_mux` now uses `dvb_si::tables::pat::PatSection` and `dvb_si::tables::pmt::PmtSection` instead of hand-rolled copies; behaviour and goldens unchanged (#2667).

- BREAKING: `Sample` timing is now a single optional `SampleTiming { dts, pts, duration }` (`Sample.timing`) instead of separate `dts`/`pts`/`duration` fields; `TrackSpec.timescale` and `Track.timescale()` are now `broadcast_common::timescale::Timescale` (non-zero) instead of `u32`. Call sites that read `sample.dts`/`sample.pts`/`sample.duration` must go through `sample.timing.map(|t| t.dts)` etc., and timescale values through `.get()` (#2657).

- BREAKING: uses `rtsp_runtime`'s typed `InterleavedFrame` payload (`Bytes`) and `ChunkSize` newtype (#2659).

## Removed
- BREAKING: `LiveJoin::with_policy(policy)`: one type had a builder form and a setter for the same field. `LiveJoin::set_policy(&mut self, policy)` is the one way to choose the policy, at construction (`let mut j = LiveJoin::new(..); j.set_policy(..)`) or later. Migration: `LiveJoin::new(..).with_policy(p)` becomes `let mut j = LiveJoin::new(..); j.set_policy(p);` (#2665).
- Removed the unused optional `url` dependency (and the `dep:url` entry in the `std` feature): base-URL resolution goes through `broadcast-dash`/`hls-runtime`, so a `std` build of `transmux` compiles 40 fewer crates and no longer pulls the `idna`/`icu_*` stack.

## [0.31.0] - 2026-11-14
### Changed
- Legal-duplicate TS packet detection now imports `mpeg_ts::ts_dup` instead of `broadcast_common::ts_dup` (#2466).
- Test-harness `which` now lives in `test-fixtures::process::which`.
- RTP sequence validity now uses `rtp_packet::SeqValidity` instead of a local copy.
- `transmux::sdp_track` (module `rtp_sdp`, `std`) is the one reading of an SDP media section as a playable track: `SdpTrack` (kind, `CodecConfig`, clock rate, payload type, `a=control`) of the first payload type on the `m=` line whose own `a=rtpmap`/`a=fmtp` describe H.264 (RFC 6184) or `MPEG4-GENERIC` AAC (RFC 3640); H.264 without parameter sets is a placeholder `avcC`, and the SPS gives the coded size. With `attribute_of_payload`, `rtpmap_encoding_name`, `first_encoding_name` and `is_played_encoding`, it replaces the copies `broadcast-client` and `multimux` kept.
- `rtp_align` (`TrackAligner`, `AlignOut`, `AvSync`, `SR_SWITCH_TOLERANCE_US`): the sans-IO rule that puts every RTP track of a session on one common timeline from RTCP Sender Reports (RFC 3550 §6.4.1), the `RTP-Info` of the PLAY response, or the first samples before either is known. It moved here from `broadcast-client` so every RTSP pull places its tracks by one rule (#2380).
- The `onMetaData` body `FlvMux` writes (and, through `on_metadata_body`, the RTMP push publishes) carries `audiosamplerate` from the AAC track's own rate, and `stereo` now follows that track's channel count instead of always being `true` — both are properties Adobe FLV v10.1 §E.5 defines (issue #2369 follow-up). A mono AAC track's FLV file therefore records `stereo: false` where it recorded `true`.
- BREAKING: the Smooth Streaming client Manifest moved to the new `broadcast-smooth` crate, below this container hub as the HLS playlist syntax is (#2356). Removed from `transmux` and the crate root: the module `smooth_parse` and its `SmoothManifest`, `StreamIndex`, `QualityLevel`, `C`, `StreamType`, `SmoothParseError`, `default_limits`, `MAX_CHUNK_RUN`, `MAX_CODEC_PRIVATE_DATA_HEX_LEN`, `TOKEN_BITRATE`, `TOKEN_START_TIME` and the private `xml_walk` plumbing. Parse and render with `broadcast_smooth::SmoothManifest` (`parse` / `parse_with_limits` / `to_xml`); `SMOOTH_TIMESCALE` is re-exported unchanged from `broadcast_smooth`. `track_spec_from_quality_level` stays here (now `transmux::smooth_codec`) because it builds this crate's `TrackSpec`, and takes a `broadcast_smooth::QualityLevel`.
- `broadcast-smooth` is an optional, std-only dependency (`dep:broadcast-smooth` in the `std` feature), so `transmux` builds `no_std` again as the other XML paths allow.
- `SmoothPackager` renders its manifest by building a `broadcast_smooth::SmoothManifest` and serializing that, so the writer and the reader are one model; the rendered bytes are unchanged (the Smooth goldens were not regenerated). The representation choices that used to live in the serializer are the packager's: it numbers every `c` (`c@n` from 0) and writes a `t` + `r` run as explicit start times before handing the model to `to_xml`.
- BREAKING: `base_url` is gone. `resolve`, `resolve_chain` and `first_forbidden_char` (with the `resolve_url_reference`/`resolve_base_url_chain` crate-root aliases) moved to `dash_runtime::mpd::base_url`, the only crate that resolved MPD `BaseURL` chains; transmux writes MPDs and never fetched them (#2355).
- BREAKING: the `xs:duration` reader moved to `broadcast_dash::duration` (`parse_iso8601_duration`, `DashParseError`). `transmux::dash_parse`, `transmux::parse_iso8601_duration` and `transmux::DashParseError` are removed; transmux keeps only the writer.
- BREAKING: the `xs:duration` writer `dash::xs_duration` is removed; use `broadcast_dash::duration::xs_duration`, the one writer in the workspace (the rendered strings are unchanged) (#2465, #2502).
- BREAKING: `rtp::base64_encode` and `rtp::base64_decode` are removed; use `broadcast_common::base64::{base64_encode, base64_decode_lenient}` (the same RFC 4648 encoding and lenient decoding) (#2463).
- `DashPackager` and `LlDashPackager` render the MPD by building a `broadcast_dash::Mpd` and calling its `to_xml` instead of writing XML events themselves; the bytes are unchanged (every `fixtures/golden/dash/*` and LL-DASH golden matches without regeneration). `LlDashPackager` sets the `ServiceDescription`, `UTCTiming` and `availabilityTimeOffset`/`availabilityTimeComplete` fields on the model instead of re-reading and rewriting the base MPD string. The caller-supplied `availability_start_time`, `publish_time` and live-duration strings are now parsed into the model and re-printed in its canonical form (`PT60S` prints as `PT1M`); an unparsable one is `Error::InvalidField`. `broadcast-dash` is now a regular dependency of the `std` feature (it was a dev-dependency) (#2355).
- BREAKING: transmux describes RTP media sections only; the SDP session description is built by `rtsp_runtime::sdp::session_description` (#2357). `RtpOutput::sdp` is replaced by `RtpOutput::medias` (`Vec<sdp_types::Media>`, one per stream, the same media descriptions as before); `build_sdp`, `build_sdp_with_connection` and `LOCAL_CONNECTION_ADDRESS` are removed. Build the document with `rtsp_runtime::sdp::session_description("transmux RTP", sdp_types::Origin::with_ip_addr(0, 0, Ipv4Addr::LOCALHOST), sdp_types::Connection::from_ip_addr(addr), out.medias)`; the bytes are unchanged (`fixtures/golden/rtp/rtp-sdp-*.sdp` and `fixtures/golden/rtsp/sdp-transmux-h264-aac.sdp` were recorded from the old renderer and match without regeneration).
- KLV failures from the demuxers and muxers arrive as `transmux::Error::Klv(broadcast_common::klv::KlvError)` (the shared codec), instead of transmux's own BER variants.
- `StreamingFlvDemux` decodes the FLV header and every tag header with `rtmp_runtime::flv`'s parsers (`FlvHeader::parse`, the new `FlvTagHeader`) instead of its own `u32::from_be_bytes` reads; its incremental buffering is unchanged, and every committed fixture fed one byte at a time still yields the whole-buffer demuxer's samples.
- `FlvMux` writes its `onMetaData` script tag through `rtmp_runtime::amf0` (the workspace's AMF0 encoder) instead of a private AMF0 writer; the bytes are unchanged (the FLV tag-walk golden covers the script tag's body). `rtmp_runtime::amf0::amf0_values` encodes the value sequence (`onMetaData` string + ECMA array).
- One FLV tag walker: `rtmp_runtime::flv::tags_resync` now does the tolerant walk (resynchronising past a damaged span, reporting the damaged offsets and the truncated tail) that `transmux`'s FLV demuxer used to keep for itself, and `FlvDemux` adapts its result. Behaviour is unchanged, byte for byte: `transmux`'s tag-walk golden (`fixtures/golden/flv/tag-walk.golden`) was recorded from the old walker first and had to match without regeneration.
- `RtmpDemux` rejects a Set Chunk Size message with the reserved top bit set (the bit must be zero, RTMP 1.0 §5.4.1), where it previously masked the bit (`& 0x7FFF_FFFF`) and used the remaining value. `rtmp-runtime` owns the chunk stream and refuses the message as malformed, which fails the whole demux; the stricter reading is its documented policy.
- BREAKING: transmux no longer reads MPDs; `dash_runtime::mpd` is the workspace's one MPD reader (#2340). Removed: `Mpd`, `MpdType`, `Period`, `AdaptationSet`, `Representation`, `SegmentTemplate` (including `match_url`), `SegmentTimeline`, `S`, `TimelineSegment`, `TemplateMatch`, `dash_parse::default_limits` and `dash_parse::MAX_TIMELINE_SEGMENTS`, and every `DashParseError` variant except the one `parse_iso8601_duration` returns. Parse with `dash_runtime::mpd::Mpd::parse` (or `parse_with` for limits); reverse-match a segment URL with `dash_runtime::address::template::match_url`. transmux keeps MPD writing (`DashPackager`) and `parse_iso8601_duration`.
- BREAKING: removed `MAX_FORMAT_WIDTH` (and its `transmux` re-export); the `%0Nd` template width bound belongs to the MPD reader, `dash_runtime::address::template::MAX_FORMAT_WIDTH`.
- BREAKING: KLV framing comes from `broadcast_common::klv` (SMPTE ST 336, #2341). Removed from `transmux::klv` and the crate root: `encode_ber_length`, `ber_length`, `KlvItem`, `UniversalLabel` and `UNIVERSAL_LABEL_LEN`; use `broadcast_common::klv::{encode_ber_length, decode_ber_length, ber_length_size, KlvItem, UniversalLabel, UNIVERSAL_LABEL_LEN}`. Broadcast-common's borrower `KlvItem<'a>` is now the workspace's one KLV item type: `transmux::KlvItem` (the crate root) re-exports it, and transmux's own owned `KlvItem { key, value: Vec<u8> }` with its `Parse`/`Serialize` impls is gone (keep `item.key` and `item.value` as owned locals if a copy is needed). The MISB ST 0601 Local Set (`UasLocalSet`, `LocalSetItem`, BER-OID tags, checksum) stays in transmux.
- BREAKING: `klv::UasLocalSet::serialize_with_checksum` returns `Result<Vec<u8>>`: a value whose BER length cannot be encoded is reported instead of producing a packet with a corrupt length field.
- `FlvDemux`, `StreamingFlvDemux`, `FlvMux` and the RTMP spoke frame FLV tags with `rtmp_runtime::flv` instead of their own header and tag code; the media mapping and the damaged-input resync heuristics are unchanged (#2342).
- BREAKING: the RTMP spokes `RtmpDemux` and `RtmpMux` run on `rtmp-runtime`'s chunk stream (`ChunkAssembler`, `ChunkWriter`), and transmux's own copy of the RTMP wire layer is removed (#2339). Removed from `transmux` and `transmux::rtmp`: `AmfValue`, `BasicHeader`, `Command`, `DEFAULT_CHUNK_SIZE`, `HANDSHAKE_PACKET_LEN`, `Handshake0`/`Handshake1`/`Handshake2`, `Message`, `MessageHeader`, `ProtocolControl`, `RTMP_VERSION`, `read_chunks`, `write_chunks`, the `rtmp::msg_type` and `rtmp::bandwidth_limit` constant modules, the AMF0 marker constants and `MAX_AMF0_DEPTH`. Use `rtmp_runtime::handshake`, `rtmp_runtime::chunk::{ChunkAssembler, ChunkWriter, Message, DEFAULT_CHUNK_SIZE}`, `rtmp_runtime::message::ProtocolControl` and `rtmp_runtime::amf0` instead. `RtmpFlvError` wraps wire errors as `RtmpFlvError::Rtmp(rtmp_runtime::RtmpError)` and adds `ChunkSizeTooLarge`; transmux gains a dependency on `rtmp-runtime`.
- `RtmpDemux` now applies the limits of `rtmp-runtime`'s assembler: a single RTMP message larger than `rtmp_runtime::chunk::MAX_MESSAGE_LEN` (8 MiB) is rejected instead of buffered without bound.
- `StreamingTsDemux` tracks the in-flight PES assembly state as one explicit private enum instead of a bare boolean (#2032).
- Avoid the per-section `Bytes::to_vec` copy in `StreamingTsDemux` by reusing the reassembler's `Bytes` directly (#2031).
- BREAKING: `rtmp::RtmpError` is renamed `rtmp::RtmpFlvError` (re-exported as `transmux::RtmpFlvError`), so it no longer shares a name with `rtmp_runtime::RtmpError` (c6 C6-13).
- The container box writers share one FullBox header writer and one visual sample entry writer, and the fragmented-init `trak` is assembled from a small builder per box instead of one function; written bytes are unchanged (#2004, #2005, #2023).
- BREAKING: the eight `CleanApertureBox` fields are `i32`, as ISO/IEC 14496-12:2026 §12.1.4.2 types them (`signed int(32)`); `horizOffN`/`vertOffN` may be negative and were misread as large positive values. New `CleanApertureBox::aperture_within`. Reason: a negative centre offset is routine for an off-centre aperture (#1918).
- **BREAKING:** `SampleGroupDescriptionBox::default_sample_description_index` is renamed `default_group_description_index`, the 2026 name; the old name read as a sample-entry index, which is a different thing (#1906).
- **BREAKING:** `SampleAuxInfoSizesBox::default_sample_info_size` and `sample_info_sizes` are `u32` / `Vec<u32>` (were `u8` / `Vec<u8>`) so one struct holds the 8-, 16- and 32-bit forms of `saiz` versions 0 to 2 (#1907).
- **BREAKING:** `DataReferenceBox::entries` is `Vec<DataEntry>` (was `Vec<DataEntryUrlBox>`), so an entry other than `url ` can be held without being rewritten; wrap an existing url entry as `DataEntry::Url(..)` (#1908).

### Added
- `skills/transmux-basics/SKILL.md`: a Symposium agent skill shipped in the published package, so an AI coding agent working in a project that depends on `transmux` gets usage guidance covering the `Unpackage`/`Package` hub loop, the `Media`/`Track`/`Sample`/`TrackSpec`/`CodecConfig` IR, streaming demux and segmentation, repackaging, timeline transforms and splice, CENC decrypt, the fMP4/CMAF validator, the `cli` packager, features and the common pitfalls.
- `audio_profile` (serde behind the `serde` feature): `AudioTrackSelector` (with `position`), `AudioProfile`, `AudioProfileOverride` and `apply_overrides`, the operator-declared HE-AAC description moved from multimux; it reports unmatched and refused declarations instead of logging them (issue #2554).
- `stitch::Stitcher` (`set_tracks`, `discontinuity`, `apply`): one continuous sample timeline across a source's reported discontinuities (DASH Period boundaries, skipped segments), one offset for every track so A/V alignment survives; moved from multimux (issue #2554).
- `rtp::rescale_ts(ticks, from, to)`: rescale a timestamp between clock rates, wrapping modulo 2^32 as RTP timestamps do (RFC 3550 §5.1) (#2463).
- `transmux::Container` (`Fmp4`, `MpegTs`, `WebVtt`) with `name()` and `segment_extension()`: which container a segmenter cuts and an origin serves, defined once here; moved from `hls_runtime::server` (issue #2554).
- `smooth::resolve_codec` returns `smooth::SmoothCodec` (stream type, FourCC, `CodecPrivateData`, SPS geometry, AudioSpecificConfig sampling rate and channels) instead of an anonymous tuple, and `smooth::to_smooth_ticks` is public — the one codec resolver for a Smooth manifest, shared by the packager and `smooth-runtime`'s live origin (issue #2453).
- `insert_event_message_boxes_after_styp` splices serialized `emsg` boxes after the first top-level `styp` box using parsed box boundaries (a 64-bit `largesize` box before it is stepped over), and `segments::MOOF`, the Movie Fragment Box four-CC.
- Timeline-jump detector (`timeline` module): `JumpDetector`, `TimelineJumpConfig`, `DEFAULT_JUMP_BACKWARD_US`, `DEFAULT_JUMP_FORWARD_SLACK_US` moved from `broadcast-client`; per-track discontinuity detection with configurable thresholds.
- `flv_track_kind` (whether FLV can carry a codec config: AVC video or AAC audio) and `on_metadata_body` (the `onMetaData` script body for a media, with an optional `duration` so a live publication can omit it) are public, and `FlvMux` writes its script tag through them, so any other FLV/RTMP writer in the workspace can carry the same bytes instead of keeping a second builder (issue #2369). `FlvMux`'s output is unchanged.
- `rtp::Mp2tPacketiser` (`new(ssrc, initial_seq)`, `packetise(ts_packets, timestamp)`): MPEG-2 TS over RTP (RFC 2250 §2) — up to seven whole TS packets (`rtp::MP2T_TS_PACKETS_PER_PACKET`) per RTP packet at static payload type 33 (`rtp::MP2T_PT`, `rtp::MP2T_CLOCK_RATE`), serialized through `rtp_packet::RtpPacket`. It is sans-IO: the caller supplies the 90 kHz timestamp, and a slice that is not a whole number of 188-byte TS packets is `Error::InvalidInput` rather than being split.
- `LlHlsSegmenter::set_start_time_ns` and `StreamingTsHlsSegmenter::set_start_time_ns` start the decode clock (`tfdt`, TS PES times) at a given time instead of zero, so a segmenter for a reconnected source continues the previous run's timeline.
- `SubSampleInformationBoxV2` and `SubSampleReferenceTableBox` (`ssrt`): `subs` version 2 and the new `ssrt` box of ISO/IEC 14496-12:2026 §8.7.7.2 / §8.7.10, byte-exact round trip (#1905).
- `DataEntry` (`url `, `urn `, `imdt`, `snim`, plus `Other` for an unmodelled type such as QuickTime `alis`) with `DataEntryUrnBox`, `DataEntryImdaBox` and `DataEntrySeqNumImdaBox` (ISO/IEC 14496-12:2026 §8.7.2.2) (#1908).
- `HEVCSampleEntry::array_completeness_violations`: the arrays whose `array_completeness` breaks the `hvc1` rule of §8.4.1.1.1 (1 on VPS/SPS/PPS, 0 elsewhere; `hev1` only defaults to 0 and is never reported). Parsing stays tolerant because real `hvc1` files (GPAC) write 0 on the parameter sets. Public constants `HEVC_VPS_NUT`, `HEVC_SPS_NUT`, `HEVC_PPS_NUT`, `HEVC_SUFFIX_SEI_NUT` in `nalu_types` (#1915).
- `avc_parameter_set` module: `AVCParameterSampleEntry` (the `avcp` entry, `declares_no_parameter_sets`) and `AVCParameterSample` (`parse_with` the record's `lengthSizeMinusOne`, symmetric `Serialize`), ISO/IEC 14496-15:2017 §5.4.3.1/§5.4.3.2; `AvcNalUnit`. `SampleEntryVariant::AvcParameterSet` (the enum is `#[non_exhaustive]`) replaces `Unknown` for an `avcp` stsd entry, which round-tripped opaquely before. The IR has no track kind for a parameter set stream, so a demux still reports `Error::UnsupportedSampleEntry` for an `avcp` track (#1916).
- `track_reference` module: `TrackReferenceBox` / `TrackReferenceTypeBox` (ISO/IEC 14496-12:2026 §8.3.3) with `AVCP_REFERENCE_TYPE` (14496-15:2017 §5.4.3.3), and `TrackBox::track_references`, which parses the `tref` that stays an opaque child for in-place round-tripping (#1916).
- `InputDegradation::Scrambled` (on the `#[non_exhaustive]` enum, so not breaking): reported once per payload packet with `transport_scrambling_control != 0` on a PES-carried PID.
- `InputDegradation::PesUnitTruncated { declared, available }` (on the `#[non_exhaustive]` enum, so not breaking): reported when a PES unit ends before its declared `PES_packet_length` — a stream join, the norm on mid-stream captures — so a consumer can tell a short unit apart from a complete one. Nothing is dropped: the TS demux keeps the unit's payload as received (`mpeg-pes::PesPacket::parse_unit`), so sample output is unchanged.

### Fixed
- The HLS packager's `EXTINF` span no longer wraps an out-of-range `dts` plus composition offset into a negative presentation time, nor emits an infinite one: the sample sum is checked and a span whose extent is not finite is `Error::InvalidInput` instead of a panic in the `DecimalSeconds` constructor; a sample more than the whole `i64` tick range from the shared timeline origin is likewise refused rather than saturated into the wrong place on the timeline (issue #2722).
- A short bit-level input is reported in bytes everywhere: the RBSP reader, the `&[u8]` cursor reader the AC-3/DTS headers share, and the shared `BitError` mapping (used by the HDR10+ reader) all go through `broadcast_common::bits::BitError`'s one `BufferTooShort` conversion instead of each computing its own count, in bits for some and bytes for others (issue #2461).
- Emulation-prevention unescape/escape unified into `rbsp` module; Sample-AES round trip is now byte-identical for NALs ending in `00 00 03` (#2456).
- EBML VINT readers unified in `webm_demux` (#2460).
- PES buffer cap now uses `PesAssembler` bookkeeping (#2459).
- Zero timescale is a typed error at `repackage`/`splice`/`flv` wrappers (#2462).
- DASH `AdaptationSet@lang` is now canonicalised to a BCP 47 tag via `broadcast-common::lang::bcp47_language`, so `fre`/`fra` share one AdaptationSet.
- `aac_asc::parse_adts_header` now rejects non-ADTS headers: layer must be `00`, sampling frequency index must not be reserved/escape, and `frame_length` must be at least the header length. `adts_header_len` now lives only in `aac_asc` (taking the parsed header); `sample_aes` and `ts_demux` call it instead of keeping their own copies. BREAKING: `sample_aes::ADTS_HEADER_LEN_NO_CRC` and `ADTS_HEADER_LEN_WITH_CRC` are removed; use `aac_asc::adts_header_len` on the parsed header (#2455).
- `TrackAligner::sender_reports_refused`: the 3600 s skew refusal covers every track at once and keeps them `AvSync::Provisional` while the clocks disagree; it is now observable as state (cleared on the next accepted evaluation) and documented in the module docs (audit A9-6).
- The 3600 s wallclock-skew refusal in `RtpStreamDepacketiser::sync_start_decode_times` was invisible: a wrong NTP clock on one track silently left the tracks `Provisional`, and `TrackAligner` re-ran the sync computation (a `Vec` allocation) on every sample. New `RtpStreamDepacketiser::try_sync_start_decode_times` returns `Err(WallSkewExceeded { skew_seconds })` for it (`sync_start_decode_times` keeps its signature), `TrackAligner::skew_rejections` counts each refused set of Sender Reports, and the aligner stops re-evaluating until the next Sender Report.
- An RTCP Sender Report's RTP timestamp is extended onto the track's own unwrapped 64-bit timeline (RFC 3550 App. A.1) instead of being compared through a 32-bit wrap, so `RtpStreamDepacketiser::sync_start_decode_times` and `TrackAligner` stay correct past 2^31 ticks (6.6 h at 90 kHz); before, the anchor flipped by hours and audio pts went negative for the rest of the session (audit 7 A7-1).
- A Sender Report with NTP timestamp 0 (an unsynchronised sender, RFC 3550 §6.4.1) is ignored and counted in the new `RtpStreamDepacketiser::rejected_sender_reports`; `sync_start_decode_times` declines to align tracks whose first-sample wallclocks are more than an hour apart, and `TrackAligner` rejects an unrepresentable offset instead of saturating it into a lane shift of billions of seconds (audit 7 A7-2).
- `rtp_sdp::sdp_track` documents why AAC-hbr without `indexDeltaLength` stays unplayable (RFC 3640 §3.3.6 fixes it at 3; the §4.1 default 0 gives 13-bit trailing AU headers the 16-bit-header depacketiser would misread), pinned by a test on a real-world style `fmtp` that omits it.
- `rtp_sdp::fmtp_param` compares parameter names ASCII-case-insensitively (RFC 3640 §4.1).
- `rtp_sdp::sdp_track` accepts only AAC-hbr (mode `AAC-hbr`, sizeLength 13, indexLength 3, indexDeltaLength 3) and H.264 packetization-modes 0/1 (absent = 0); unsupported modes/sizes and AAC without an rtpmap clock rate are now unplayable.
- `rtp_sdp::rtpmap_clock_rate` rejects a zero clock rate; `DEFAULT_CLOCK_RATE_HZ` is no longer applied to AAC; payload types are limited to 0..=127.
- A Sender Report whose RTP timestamp lies before a 32-bit wrap that the first access unit is already past is no longer anchored 2^32-window-short: the wallclock of an access unit is now its signed wrapping distance from the report's RTP timestamp, instead of a `saturating_sub` on a timeline that starts at the raw first timestamp. `sync_start_decode_times` was wrong by the pre-wrap ticks for such a track (#2380).
- The DVB-DASH HDR branch of the MPD writer is covered by a golden recorded from an HEVC HDR10+ stream (`fixtures/golden/dash/dash-cover-dvb-hdr10plus.mpd`), and the coverage test pins the values of `HDR_METADATA_SCHEME` and `DVB_HDR_DMI_SCHEME` as well as the element and attribute names. `GOLDEN_BLESS` and `REGENERATE_FLV_WALK_GOLDEN` refuse to rewrite a committed golden when `CI` is set.
- `FlvDemux` and `StreamingFlvDemux` report an FLV header whose signature is `"FLV"` but whose `DataOffset` is below the 9-byte header as the new `FlvError::Header(rtmp_runtime::RtmpError)`, and keep `FlvError::BadSignature` for a wrong signature. Both demuxers now reject such a header (they used to clamp its `DataOffset` up to 9).
- `RtmpMux` frames at exactly the chunk size it announces: a `chunk_size` of 0 or above `rtmp_runtime::chunk::MAX_CHUNK_SIZE` (16 MiB) is rejected with `RtmpFlvError::ChunkSizeTooLarge` instead of announcing it and framing at the writer's clamped value. A tag body over `rtmp_runtime::chunk::MAX_MESSAGE_LEN` (8 MiB) is rejected with the new `RtmpFlvError::MessageTooLarge { len, max }` instead of producing a message `RtmpDemux` refuses.
- `RtmpMux::with_chunk_size(n)` with `n` other than 128 now opens its output with a Set Chunk Size control message (Adobe RTMP 1.0 §5.4.1), and `RtmpDemux` applies a Set Chunk Size it meets mid-stream. The output used to be chunked at `n` with no announcement, so neither `RtmpDemux` nor any peer could reassemble it (#2339).
- A signalled TS time-base discontinuity lifts every stream of the program by one common offset (the first stream to reach the new base fixes it), so the new base's own A/V skew survives the splice; each PID used to be lifted independently to its own last stamp plus one period, replacing the new skew with the old one (up to one frame). A stream the shared offset would not keep monotonic falls back to its own lift.
- `StreamingTsDemux::finish` demuxes the aligned packets at the end of input that `TsResync` could not yet confirm (up to four after a corrupt sync byte) instead of dropping them.
- `SubSampleInformationBox` rejects `subs` version 2 with a typed error instead of silently reading it with the version 0 layout; parse it with `SubSampleInformationBoxV2` (#1905).
- `SampleGroupDescriptionBox` reads and writes `sgpd` version 2 and 3 per ISO/IEC 14496-12:2026 §8.9.3.2: `default_length` for every version >= 1 plus `default_group_description_index` for version >= 2, so `entry_count` and the entries are read from the right offset; per-entry `description_length` applies to every version >= 1. `SampleGroupDescriptionBox::is_essential` reports a version 3 (essential) group (#1906).
- `SampleAuxInfoSizesBox` reads and writes `saiz` versions 1 and 2 (16- and 32-bit `default_sample_info_size` / `sample_info_size[]`, ISO/IEC 14496-12:2026 §8.7.8.2) instead of reading every version as 8-bit sizes; a version above 2 is rejected with a typed error (#1907).
- `DataReferenceBox` keeps each entry's four-CC: a `urn `, `imdt` or `snim` entry was parsed as `url ` and re-serialized with the type rewritten, so the round trip was not byte-identical and the entry changed meaning (#1908).
- The demuxed `TrackSpec::display` takes the sample aspect ratio from the sample entry's `pasp` even when the SPS VUI declares a different one, as ISO/IEC 14496-12:2026 §12.1.4.1 says `pasp` over-rides the codec's own structures (it used to fill in only an unspecified VUI ratio). For an in-band (`avc3`/`hev1`) track `pasp` applies to the access units whose SPS declares the sample entry's ratio; a later in-band SPS with a different ratio is reported as it is. `clap` crop precedence is not applied (#1909, follow-up #1918).
- `StreamingTsDemux` unrolls the 33-bit PTS/DTS of all elementary streams of one program in a single epoch; audio starting before the 2^33 wrap and video after it no longer land about 26.5 hours apart in the IR (bug audit E).
- A lost last packet of an unbounded (video) PES, seen as a continuity gap at the next `payload_unit_start` after a packet that filled its whole payload, now drops that access unit instead of delivering it truncated; the lost-tail shape is the only evidence an unbounded PES offers (bug audit E).
- A PMT version change that removes an elementary stream now flushes the access units the demux still holds for it (the complete last PES and the one-behind pending sample) before `TrackRemoved` (bug audit E).
- A scrambled payload (`transport_scrambling_control != 0`) on a PES-carried PID is dropped and reported as `InputDegradation::Scrambled`, and the access unit it belonged to is no longer delivered as a clean sample of ciphertext (bug audit E).
- A CRC-valid PMT whose body does not parse no longer consumes its `version_number`, so the intact repeat of that version is applied (bug audit E).
- `Fmp4Demux` reports a trailing `moof` with no following `mdat` as `InputDegradation::MalformedUnit` instead of dropping it silently (bug audit E).
- `StreamingFlvDemux` unrolls the 32-bit millisecond tag timestamp, so a session past 2^32 ms keeps `dts` monotonic instead of stepping back to zero (bug audit E).
- `AVCDecoderConfigurationRecord` rejects `bit_depth_luma_minus8` / `bit_depth_chroma_minus8` above 4 on parse and on serialize with `Error::InvalidValue` (ISO/IEC 14496-15:2017 §5.3.3.1.3); a 3-bit value of 5 to 7 used to be accepted and written back (#1913).
- `AVCDecoderConfigurationRecord::parse` accepts `numOfSequenceParameterSets == 0` (ISO/IEC 14496-15:2017 clause 5.3.3.1.1: a parameter-set-stream or in-band-parameter-set record may carry no SPS/PPS), so `avcp` and `avc3`/`avc4` tracks with an empty record demux; the FLV demuxers keep refusing a sequence header without an SPS themselves (#1914).
- `HEVCDecoderConfigurationRecord::parse` keeps a `hvcC` array whose `NAL_unit_type` is not VPS/SPS/PPS/prefix SEI/suffix SEI, as before: ISO/IEC 14496-15:2017 §8.3.3.1.1 restricts the arrays to those types but tells readers to ignore the others, so rejecting would refuse real files. `HEVCDecoderConfigurationRecord::unpermitted_arrays` and `HevcNalArray::has_permitted_nal_unit_type` / `is_parameter_set` now name them (#1915).
- The demuxed `DisplayGeometry::output_rect` follows the sample entry's `clap` instead of the codec's own crop (ISO/IEC 14496-12:2026 §12.1.4.1); a `clap` that is not a whole-sample rectangle inside the picture (odd or fractional aperture, non-positive size or denominator, out of frame) is ignored and the codec crop stays (#1918).

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12, `broadcast-hls` 0.6 -> 0.7, `cc-data` 0.8 -> 0.9, `container-probe` 0.3 -> 0.4, `dvb-si` 13 -> 14, `mp4-emsg` 0.6 -> 0.7, `mpeg-pes` 0.7 -> 0.8, `mpeg-ps` 0.7 -> 0.8, `mpeg-ts` 0.7 -> 0.8, `rtp-packet` 0.6 -> 0.7.
- New sibling dependencies: `broadcast-dash` 0.1, `broadcast-smooth` 0.1, `rtmp-runtime` 0.10.

## [0.30.0] - 2026-11-07
### Added
- `Mpd::parse_with_limits` and `SmoothManifest::parse_with_limits` take a caller-chosen `broadcast_common::xml_chars::XmlLimits`; `dash_parse::default_limits()` and `smooth_parse::default_limits()` are what `parse` applies.
- `CodecConfig::name()`: one label per codec family (c4 D3); `flv` and `mkv_mux` unsupported-codec errors use it, so MPEG-H, MPEG-2 video and MPEG audio read `MPEG-H 3D Audio`, `MPEG-2 Video`, `MPEG-1/2 Audio` and a subtitle track `Subtitle` in both.
- `box_types::clamped_boxes` / `ClampedBox`: a tolerant top-level box walk that clamps a truncated tail to the buffer end; `frag_offsets::mdat_ranges` and the hls-runtime iframe helpers use it instead of three private copies (c3 d:B1).

### Changed
- The DASH and Smooth manifest writers use the shared `broadcast_common::xml_chars` writer helpers (output byte-identical).
- `transmux::rtcp` re-exports `rtp_packet::rtcp` (the former `rtcp-packet` crate, absorbed by `rtp-packet`); the `serde` feature forwards to `rtp-packet/serde`.
- Error enums derive `Clone`, `PartialEq` and `Eq` wherever every field allows it (c6 C6-14).
- BREAKING: `DashPackager::package` (and so `LlDashPackager::package`) returns `Error::InvalidField` (new variant) when `dynamic` is set and `publish_time` is `None`; ISO/IEC 23009-1 §5.3.1.2 Table 3 requires `MPD@publishTime` for `type="dynamic"`. `LlDashPackager` (always dynamic) behaves the same: set `base.publish_time` explicitly and advance it on every update. Static MPDs are unchanged.
- BREAKING: `serde` is no longer a default feature; enable `features = ["serde"]` (owner decision 2026-11-07).
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall` and `InvalidValue` now wrap `broadcast_common::error::{BufferTooShort, OutputBufferTooSmall, InvalidValue}` (`Error::BufferTooShort(e)`); the hand-written `From` impls are replaced by `#[from]`. `OutputBufferTooSmall` and `InvalidValue` display with the shared message text. `FieldOverflow` now names the `broadcast_common::error` path (same type).
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- The WebM `DefaultDuration` to IR-tick conversion and the progressive-MP4 interleave chunk length use `broadcast_common::timescale` (same rounding) (c6 F7).
- The `stco`, `co64`, `stss` parse and all six flat FullBox table serializers (`stco`, `co64`, `stss`, `stts`, `ctts`, `elst`) go through one `parse_flat_table` / `serialize_flat_table`; `stts`/`ctts`/`elst` keep their own `parse_body` (they report a truncated entry as an error, the others a count check) (c3 d:ST1).
- The in-crate test bit writers of `slice_header` and `display_track`, and the `hdr10plus` integration test, use one `BitWriter` (`test_bits.rs`, `tests/it/support/bit_writer.rs`) (c3 d:L2).
- `splice` uses `CodecConfig::is_video` and compares codec families by enum discriminant instead of its private string table; the AVC, HEVC and VVC length-size check shares one `VALID_LENGTH_SIZES` (c4 D2, D3, M3).
- `pipeline::build_trak` takes its sample entry, media kind and `tkhd` size from one per-codec function (`pipeline/stsd.rs`, `MediaKind` owning the handler and media-header boxes) instead of a 700-line tuple-returning `match` (c3 t:S2); the seven `init_segment` container boxes (`dinf`, `minf`, `mdia`, `edts`, `trak`, `mvex`, `moov`) serialize through one `serialize_container` (c3 d:C1).
- `TimelineOrigin`, the progressive-MP4 movie-timescale conversions, the LL-HLS ceil rescale and the tick comparisons use `broadcast_common::timescale`; a zero timescale counts as 1 uniformly (c3 L1).
- Timescale rescaling goes through `broadcast_common::timescale` with the rounding each site already used; a zero timescale counts as 1 instead of returning the input unchanged (RTP, repackage windows) or panicking (c2 H6).
- XML 1.0 character-data validation (`Char` production, entity/character references) comes from `broadcast_common::xml_chars` instead of a private copy (dedupe D5).
- One `ADTS_HEADER_SIZE` constant shared by `aac_asc`, `ts_demux` and `sample_aes` (dedupe C1; the 7/9-byte `sample_aes::adts_header_len` is left as the Apple SAMPLE-AES rule, distinct from the raw-data-block offset in `ts_demux`).
- The four segmenters build `Stage::demand` with `Demand::saturated_if` (dedupe C3).
- `ac3` and `dts` import `bitreader::read_bits_checked` instead of declaring forwarding `read_bits` wrappers (dedupe R5).
- The `rtcp` module file is replaced by a re-export of `rtp_packet::rtcp`; paths unchanged (c2 TH8).
- One `build_chunk` builds the CMAF segment, event segment, LL-DASH chunk and LL-HLS part; `trun` `data_offset` is now range-checked instead of cast (c2 H5).
- VVC reader/writer, AVS3-audio and HDR10+ serializers share `bitreader::{read_bits_checked, write_bits_checked}`; an AVS3-audio `dca3` write overrun is now `BufferTooShort` (was `InvalidInput`) (c2 M4).
- The DASH MPD and Smooth manifest parsers share one quick-xml walker (`xml_walk`: tags, attribute decoding, subtree skipping, attribute helpers) over a small error trait (c2 H2).
- The TS muxer uses `mpeg_pes::PACKET_START_CODE_PREFIX` instead of a private copy (c2 L3).
- `name()` of the AAC/ESDS label types returns `&'static str` (was `&str`; compatible for callers) (c6 C6-11).

### Removed
- BREAKING: `rtp::hex_decode`, `smooth_parse::hex_decode` and the `smooth_hex_decode` re-export are now crate-private; both only wrapped the `hex` crate with this crate's own error type. Use `hex::decode` (dedupe R6).
- BREAKING: Unused public items `UUID_TYPE_BYTES`, `DashPackager::with_profiles`, `StblOpaque`, `new_vvi1`, `MhaCBox`, `user_data::{MIN_BAR_DATA_LEN, picture_user_data, carriage_for}`, `TrackSpec::with_hdr`/`with_dovi`, `SkippedTrack::with_track_id`, and `ir::sample::NON_SYNC`; `new_avc3`, `new_hev1`, `HdrStaticMetadata::hevc_sei_nal_carries_hdr` and `SENC_OVERRIDE_FIELDS_LEN` are now test-only; the AVS2 FourCC constants are now what `AvsVideoEntryKind` returns (c2 TH1).

### Fixed
- `LlDashPackager`'s MPD rewrite and `smooth_fragment::manifest_declares_protection` resolve XML namespaces: an `MPD`/`Period`/`SegmentTemplate` in a foreign namespace is no longer rewritten, and a `Protection` element counts only when it is in no namespace (a foreign-namespace `<ms:Protection>` no longer reports protection); the probe is bounded by the Smooth manifest limits and reports `false` past them.
- The DASH MPD and Smooth manifest readers resolve XML namespaces (`quick-xml` `NsReader`) and are bounded (#1708). An element or attribute is read only when it is in the parser's namespace: a foreign-namespace `<ext:BaseURL>` no longer becomes the MPD base URL, a foreign `<ext:Period>` is no longer a Period, and a foreign attribute with a DASH local name is ignored; a DASH default namespace under any prefix (`<d:MPD>`) parses. A root in a wrong namespace is `UnexpectedElement`, an undeclared prefix and content after the root are `Xml` errors, and a manifest over 4 MiB, 32 levels deep, 100 000 elements, 8 KiB per attribute value or 256 attributes per element is the new `DashParseError::TooLarge` / `SmoothParseError::TooLarge` (the `dash-runtime` ceilings; Smooth allows `CodecPrivateData` its own 64 Ki hex cap). A document whose root is unbound keeps parsing as before. `cenc:default_KID` is not read: the MPD model has no `ContentProtection`. transmux has no PlayReady WRMHEADER reader (it only writes one), so there was nothing to change there.
- `StreamingTsHlsSegmenter` (and the TS muxer's continuing path) increments the PMT `version_number` modulo 32 whenever the PMT content changes, so a track added with `add_track` mid-stream reaches a demuxer that joined earlier; an unchanged PMT keeps its version; the first segment after `add_track` is flagged `#EXT-X-DISCONTINUITY` (RFC 8216bis section 4.4.4.3: track set changed) (#1699).
- `WebmDemux` reports an `Info` whose `TimestampScale` is 0 or does not fit an `i64` as a malformed unit (the default scale then applies) instead of applying it: 0 collapsed every pts to 0 and values of 2^63 or more made pts negative (c5 R5-2).
- The `vvcC` writer no longer indexes the output buffer directly: a short buffer or a short `general_constraint_info` is a typed `BufferTooShort` instead of a panic (c2 M4).

### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `broadcast-hls` 0.5 -> 0.6, `cc-data` 0.7 -> 0.8, `container-probe` 0.2 -> 0.3, `dvb-si` 12 -> 13, `mp4-emsg` 0.5 -> 0.6, `mpeg-pes` 0.6 -> 0.7, `mpeg-ps` 0.6 -> 0.7, `mpeg-ts` 0.6 -> 0.7, `rtp-packet` 0.5 -> 0.6. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.29.1] - 2026-11-03
### Fixed
- The `cc-data` requirement is raised from `0.7` to `0.7.1` (and every other workspace-sibling requirement now names the sibling's full current version). `caption_detect` uses `Cea608Channel`'s `Ord`/`Hash` impls, `Cea608Channel::number`, `Cea608Decoder::has_caption_text` and `Cea708Decoder::services_seen`, which arrived in `cc-data` 0.7.1; 0.29.0 declared `0.7`, so a lock file holding `cc-data` 0.7.0 failed to compile `transmux` with 6 errors.

## [0.29.0] - 2026-11-03
### Added
- `declared_caption_services(&TrackSpec::es_info_descriptors)` reads the ATSC `caption_service_descriptor` (tag 0x86) from a video track's PMT loop, and `DetectedCaption::declared_language` maps it onto a detected stream: a CEA-708 service by `caption_service_number`, a CEA-608 channel only when every declared 608 entry names the same language (A/65 gives `line21_field` no polarity, so entries cannot be assigned to `CC1` to `CC4` individually). Needs `dvb-si` with `AtscCaptionServiceDescriptor` (issue #1428).
- `smooth_fragment` module (issue #1460): client-side checks a Smooth Streaming (MS-SSTR) puller runs before demuxing. `manifest_declares_protection` finds a manifest `<Protection>` element with `quick-xml`; `fragment_state` classifies a fragment as `FragmentState::Clear`, `Encrypted` (`senc`/`saiz`/`saio` or the PIFF sample-encryption `uuid`, `PIFF_SAMPLE_ENCRYPTION_UUID`, inside `moof`/`traf`) or `Undetermined` (fails closed on a `moof` that cannot be walked); `fragment_track_id` reads `tfhd@track_ID` and `fragment_tfxd` the `tfxd` box (MS-SSTR 2.2.4.4). `multimux`'s Smooth pull and `broadcast-client`'s Smooth source share these walkers.
- `StreamIndex::same_stream`: stream identity by `Type` + `Name` + `Url` template (MS-SSTR 2.2.3), so two audio `StreamIndex` elements are no longer collapsed onto the first.

### Breaking
- `CaptionDetector` now reports each CEA-608 channel `CC1` to `CC4` and every CEA-708 service 1 to 63 actually present (issue #1428). A 608 channel is reported once caption text (not control codes, XDS or null padding) has been written to it, routed by field and by the data-channel bit of the control codes; a pair with bad odd parity is ignored. `DetectedCaption::Cea608Field1`/`Cea608Field2` are replaced by `DetectedCaption::Cea608(Cea608Channel)`, and a service is reported when it received a service block with content, no longer only when it defined a window of services 1 to 6.

## [0.28.0] - 2026-11-01

### Changed (BREAKING: epoch)
- Builds against new caret epochs of workspace siblings (`broadcast-hls` 0.4 -> 0.5). A caret-epoch change is major-class for a 0.x crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` section 2), whatever its own API diff, so this release is a minor bump; consumers must resolve a single copy of each of those crates.

### Breaking
- `rfc6381_hvc1` / `HEVCDecoderConfigurationRecord::rfc6381` wrote a malformed HEVC codec string (output change: every HEVC `codecs` / `CODECS` value differs from earlier releases) (`hvc1.02.00000004.L99.90` for a Main 10 level 5.1 stream): ISO/IEC 14496-15 uses the decimal `general_profile_idc` (with an `A`/`B`/`C` prefix for a non-zero profile space), the bit-reversed compatibility word in hex without leading zeros, and the decimal `general_level_idc`. It now gives `hvc1.2.4.L153.90`. This is a visible change to the `codecs` string of every HEVC output (HLS `CODECS`, DASH `codecs`, demo/Python bindings); the grammar is RFC 6381 plus ISO/IEC 14496-15 Annex E (paywalled, not transcribed; the corrected form is restated in ETSI TS 103 285 section 5.2.2, `private/specs-verified/dash/docs-specs/etsi-ts-103-285/ch05-video.md`). It is what an HLS `CODECS` attribute for a real HEVC stream needs (issue #1428).
- Explicit HE-AAC tracks (`TrackSpec::with_explicit_he_aac`, a DVB `AAC_descriptor` HE-AAC v2 value in the TS demux) now use the output sample rate (twice the core rate) as their media timescale, so every sample duration and timestamp doubles while presentation times are unchanged; `Track::with_explicit_he_aac` and `Sample::rescale_timescale` carry already-cut samples across. Output change: every sample duration and timestamp of an existing HE-AAC TS input differs from earlier releases.
- Dependency `sdp-types` 0.2 -> 0.3. Public API exposure: `build_sdp_with_connection` takes `Vec<sdp_types::Media>` (`transmux/src/rtp.rs:856`, re-exported `transmux/src/lib.rs:389`); the `sdp_types::Media` type is therefore part of this crate's public API.
- `StreamingTsHlsSegmenter::update_track` (issue #1425) now returns `Result<UpdateTrackOutcome>` (`Changed`/`Unchanged`/`Unknown`; an unknown `track_id` is now `Unknown` rather than an error) instead of `Result<bool>`; discontinuity arming compares typed fields only (audio sample rate / channel count / AudioSpecificConfig bytes; video timescale + display) instead of a `Debug` string of the whole `CodecConfig`, so a codec-config refresh (e.g. new SPS) with unchanged geometry/timing no longer arms a discontinuity. `PartialEq`/`Eq` derived on `CodecConfig` and `TrackSpec`. Breaking change for callers matching on the boolean.
- **`TrickModeAdaptationSet.id` and `.main_adaptation_set_id` changed from `String` to `u32`** (breaking, 0.x minor-class). Migration: pass integers (e.g. `id: 7, main_adaptation_set_id: 0`).
- `DoviVideoStreamDescriptor` gains an `extension: Vec<u8>` field and is no longer `Copy`; `DoviDecoderConfigurationRecord::codec_string` returns `Option<String>` (`dvh1.PP.LL` for HEVC profiles 4/5/7/8, `dva1.09.LL` for AVC profile 9, `None` otherwise). Both types are new in this unreleased cycle.

### Added
- Dolby Vision signalling for HEVC (issue #1428): `dovi` module with a typed `DoviDecoderConfigurationRecord` (symmetric parse/serialize, `DoviBlSignalCompatibilityId`), the TS `DOVI_video_stream_descriptor` (tag `0xB0`), and `TrackSpec::dovi`. The record is read from the PMT descriptor (a `stream_type` 0x06 stream with the DOVI registration descriptor and a descriptor of an HEVC profile is now an HEVC track instead of opaque data) and from the `dvcC`/`dvvC` box of an fMP4 sample entry (`dvh1`/`dvhe` entries are now read). The init segment writes `dvcC` (profile <= 7) or `dvvC` (profile > 7) with `hvc1` for a compatible base layer and `dvh1` for a non-compatible one (profile 5). Reserved bits of the record and descriptor are captured and re-emitted byte-exact, never a reason to drop signalling. Single-layer streams only; enhancement-layer carriage, `dvwC` and profile 10 are not implemented.
- HDR10+ dynamic metadata (SMPTE ST 2094-40, issue #1428): `hdr10plus` module with a typed `Hdr10PlusMetadata` (every syntax branch: up to three windows with elliptical selectors, both actual-peak-luminance tables, distribution percentiles, Bezier tone mapping, colour saturation weight; symmetric parse/serialize, byte-exact over all 259 SEI of the Tears of Steel fixture) and detection of the `B5 00 3C 00 01 04` T.35 header in HEVC prefix SEI. The wire syntax is reconstructed from FFmpeg and `hdr10plus_tool` because CTA-861-H Annex S is paywalled; the unit of `targeted_system_display_maximum_luminance` and the position of `color_saturation_mapping_flag` with more than one window are unconfirmed. Parsing is lenient: the ApplicationVersion 1 value constraints (Table 1 `V1`/`V2`, 9 percentiles, 9 anchors) are not enforced because real encoder output violates them. `TrackSpec::hdr10plus` is set from the first access unit of a TS or fMP4 HEVC track; the SEI passes through the fMP4/CMAF, TS and TS-HLS outputs unchanged. `DashPackager` emits `SupplementalProperty` `http://dashif.org/metadata/hdr` `SMPTE2094-40` on a video set whose Representations all carry HDR10+, plus `urn:dvb:dash:hdr-dmi` `ST2094-40` under a `urn:dvb:dash:profile:dvb-dash:*` profile. LL-DASH MPD output does not emit the property yet.
- HDR10 static metadata (issue #1428): `HdrStaticMetadata`, `MasteringDisplayColourVolume`, `ContentLightLevel` (H.265 SEI payloadType 137 and 144, D.2.28/D.2.35), `TrackSpec::hdr`. `TsDemux` keeps the first SEI NAL carrying each message in the `hvcC` record (prefix SEI array after VPS/SPS/PPS, as ETSI TS 103 285 section 5.2.4 asks for `hvc1`), and `TrackSpec::new` derives `hdr` from it. `build_init_segment` writes `mdcv` then `clli` after `colr` in the `hvc1` entry (layout reconstructed from free sources, see `private/specs-verified/mpeg/hdr/isobmff-mdcv-clli-boxes.md`; byte-equal to the boxes GPAC writes for the same stream), and `Fmp4Demux` reads them back. The `colr` nclx box and HLS `VIDEO-RANGE` (PQ for transfer 16, HLG for 18) already followed the VUI colour description.
- `caption_detect` (issue #1428): `CaptionDetector` / `DetectedCaption` report which caption streams a video track carries, from A/53 caption data in H.264/HEVC SEI (via `caption_cc_data`) or MPEG-2 picture user data: CEA-608 field 1 / field 2 data (HLS `CC1` / `CC3`) and CEA-708 services 1 to 6 whose window the `cc-data` decoder has defined. Null padding triplets report nothing. New dependency on `cc-data` (with `decode`).
- Explicit HE-AAC signalling (issue #1428, Apple HLS rule: HE-AAC in fMP4 MUST use explicit SBR). `AudioSpecificConfig::with_explicit_he_aac(HeAacProfile)` builds the hierarchical form (`audioObjectType` 5 for v1 / 29 for v2, core rate, extension rate = 2x core, underlying AAC-LC) and re-expresses an already explicit one; `core_audio_object_type()` and `extension_sampling_frequency()` read it back. `CodecConfig::with_explicit_he_aac` / `TrackSpec::with_explicit_he_aac` rewrite an AAC track's `esds` (RFC 6381 becomes `mp4a.40.5` / `mp4a.40.29`; `sample_rate` becomes the SBR output rate, the track timescale stays the core rate; v2 reports 2 channels). New `HeAacProfile` enum (`name()`, `Display`).
- `AudioMetadata::he_aac`: `Some(HeAacProfile::V2)` when a PMT `AAC_descriptor` (tag 0x7C) declares an HE-AAC v2 `component_type` (EN 300 468 Table 26: `0x43 0x44 0x45 0x46 0x49 0x4A`; Parametric Stereo always rides on SBR), else `None`. The TS demuxers apply it: such an ADTS AAC track is emitted with explicit hierarchical PS signalling (`mp4a.40.29`). The HE-AAC v1 rows (`0x01 0x03 0x05 0x40 0x41 0x42 0x47 0x48`, and `0xA0`) are deliberately NOT acted on: Table 26 note 7 says plain AAC-LC streams must use those same values, so they do not show SBR is present. HE-AAC v1 is reachable only through an explicit override (`TrackSpec::with_explicit_he_aac`, multimux `audio_profiles`). Output is byte-identical when no descriptor says HE-AAC v2.
- `AudioSpecificConfig::samples_per_frame`: samples per AAC frame from the `GASpecificConfig` `frameLengthFlag` (ISO/IEC 14496-3 §4.4.1), `None` for object types or HE-AAC signalling it does not cover.
- `RtpStreamDepacketiser::set_track_config` replaces a track's codec configuration after SETUP (for dimensions learned from an in-band parameter set).
- `avc_sps_dimensions` and `avc_access_unit_dimensions`: the cropped output size of an H.264 SPS (the rule the TS demuxer uses for `TrackSpec` dimensions), and the same from the first SPS in a length-prefixed access unit.
- `LlHlsSegmenter` follower-cut mode (issue #1428 slice 2a): `CutPlan`/`PartCut` external-cut input and `follow()` so an audio-only segmenter cuts segments and parts where the (video) leader cut, with the leader's sequence numbers; the leader exposes its cuts via `record_cuts()`/`take_ready_cut_plans()` (absolute decode times of the anchor's segment and part starts), leaving `PartInfo`/`SegmentInfo` unchanged. A sample belongs to the segment/part it starts in; boundaries are converted with exact integer ceiling rescale; a segment or part with no follower sample starting in it is not emitted; the pending buffer is bounded.
- `LlHlsSegmenter::set_timeline_origin` (issue #1428 slice 2b) aligns a follower with its leader: the first segment each track emits in follower mode starts its `tfdt` at that track's first sample's decode time minus the shared origin (floored at 0), and a segment that follows a silent stretch (no sample of that track in an earlier leader segment) re-anchors the same way instead of continuing contiguously. A leader never consults it; default output is unchanged.
- `LlHlsSegmenter` part-level incremental cuts (issue #1428 part-level audio): a leader opted in with `record_part_cuts()` hands out each part boundary as it closes via `take_ready_part_cuts()` (`PartCutReady { msn, part_index, start_dts, timescale }`), independent of `record_cuts()`/`take_ready_cut_plans()`; a follower cuts matching parts via `follow_part()` as soon as a buffered sample starts at or after the next boundary (holding otherwise, bounded by the pending cap, typed error on overflow), and a `follow_part` for a later segment closes the open one at that boundary. `follow()` keeps working for whole-segment plans; incremental parts and segments are identical to whole-segment follow.
- `IdrWait` and `StreamingTsHlsSegmenter::{with_idr_fallback, fall_back_to_any_rap, idr_fallback_active}`: a bounded fallback for `SegmentCutPolicy::IdrOnly`. Open-GOP H.264 (recovery-point SEI, zero IDR NALs) never delivers the IDR the policy waits for; after `bound` of dropped anchor media the segmenter cuts on any sync sample for the rest of the stream. Without `with_idr_fallback` the wait is unbounded as before. `IdrWait::observe_dropped` is the shared media-time accounting for callers that gate samples before the segmenter.
- `CodecConfig::is_video()` is public: true for every video codec the IR carries (AVC, HEVC, VVC, AV1, VP9, VP8, MPEG-2 video), the counterpart of `audio_sample_rate().is_some()`. A consumer no longer has to infer "video" from `LiveJoin::for_config`, which is `None` for AV1, VP9, VP8 and MPEG-2.
- `SkippedTrack::track_id: Option<TrackId>` (+ `SkippedTrack::with_track_id`): the skipped `trak`'s `tkhd.track_ID`, set by `Fmp4Demux` and `ProgressiveDemux`, so a consumer can report one drop per track id. `None` for a record with no track header to name (the `CencDecryptor::demux` skip records).
- `StreamingTsDemux::with_strict_pmt_order()`: the pre-fix promotion policy (global PMT order, no new step-over bounds) for callers that hold the whole input and `finish()`.
- `StreamingTsDemux::release_silent_heads()`: the caller declares the input so far is a complete self-contained unit (an HLS segment), so a PID its PMT declares that sent no payload packet is absent, not late, and stops holding back its program (a parked-bytes bound a short unit never reaches).
- `StreamingTsDemux::restart_timeline()`: a new, unrelated timeline begins (HLS `EXT-X-DISCONTINUITY`). Flushes the old timeline's tails like `finish()` but abandons nothing; resolved tracks keep their id, config and parameter sets, per-PID timing (33-bit unwrap, frame periods, audio anchor and carry, in-flight PES, continuity counters) and PMT versions are reset, and unresolved PIDs keep probing without their old-timeline backlog. A fresh demuxer re-probing from the new timeline alone lost every PID whose parameter sets were not in it.
- **`SegmentCutPolicy` for the streaming TS-HLS segmenter (issue #1425, Apple HLS Authoring Spec 7.4).** New public `SegmentCutPolicy { AnyRap, IdrOnly }` (non-exhaustive, `name()`, `Display`, serde, default `AnyRap` so existing behaviour is byte-for-byte unchanged) selected with `StreamingTsHlsSegmenter::with_cut_policy`. `IdrOnly` cuts only on an H.264 IDR slice or an HEVC `IDR_W_RADL`/`IDR_N_LP` picture (no CRA/BLA, recovery-point SEI or SPS-only heuristic); the segmenter drops every access unit until the anchor's first IDR (and again after `mark_discontinuity`, which then closes the pre-gap segment at the resync IDR and flags the segment it opens), counting anchor drops in `dropped_leading_aus()`. New `is_idr_nal` / `access_unit_is_idr` helpers. `TsHlsPackager` (batch) is unchanged. Segmenters do not yet see track updates, so the ASC-change (2.11) and frame-rate-change (8.14) discontinuities are not signalled (tracked on #1425).
- **DASH-IF ingest template matcher (P1).** New public `SegmentTemplate::match_url(template, candidate, known_representation_ids) -> Option<TemplateMatch>` reverses `SegmentTemplate::resolve` for ingest path classification: extracts `$RepresentationID$`/`$Number$`/`$Time$`/`$Bandwidth$` from a resolved URL, with `%0Nd` width fidelity and unique-match disambiguation. The internal tokenizer is now shared by `resolve` and `match_url` (byte-identical `resolve` behaviour).
- **HEVC frame rate now also uses VPS timing.** `decode_hevc_vps_timing` parses `video_parameter_set_rbsp` timing (`vps_num_units_in_tick`/`vps_time_scale` when `vps_timing_info_present_flag`) per `private/specs-verified/mpeg/transmux/codec/hevc-vps-timing.md`; `nominal_frame_rate` reads the first VPS array (nal_unit_type 32) from the hvcC and falls back to VPS timing when the SPS VUI carries none (SPS timing still wins; VPS HRD not used, so at most tier B). Applying the inheritance when the SPS has no VUI at all is an inference (doc §4).
- **Nominal frame rate now covers HEVC.** `transmux::nominal_frame_rate(config) -> Option<(u32, FrameRateBasis)>` returns the nominal frame rate in millihertz plus its basis (normative vs. convention), per `private/specs-verified/mpeg/transmux/codec/vui-timing-frame-rate.md` §1.4/§2.7. H.264 `time_scale / (2 * num_units_in_tick)` (normative when `fixed_frame_rate_flag == 1`, convention otherwise); H.265 normative from HRD `fixed_pic_rate_within_cvs_flag` (`ClockTick * (elemental_duration_in_tc_minus1 + 1)`, halved for `field_seq_flag == 1`), convention `vui_time_scale / vui_num_units_in_tick` when no fixed-rate info and `field_seq_flag == 0` and `frame_field_info_present_flag == 0`. New `AvcVuiTiming`/`HevcVuiTiming` (non-exhaustive) and `decode_avc_vui_timing`/`decode_hevc_vui_timing` (HRD walk included); `nominal_frame_rate_millihertz` is now a thin wrapper. `HevcSpsInfo::fps` doc corrected (convention tier only).
- **HLS `FRAME-RATE` source helper.** New public `transmux::nominal_frame_rate_millihertz(config: &CodecConfig) -> Option<u32>` returning the nominal frame rate in millihertz derived solely from an SPS's VUI timing (H.264 and now HEVC). AVC/H.264: `round_half_up(1000 * time_scale / (2 * num_units_in_tick))`; HEVC as above. Codecs without VUI timing, or `num_units_in_tick == 0`, or overflow yield `None` — never invented or guessed from sample durations.
- **HLS master playlist `RESOLUTION` (display-geometry Q8).** New public `transmux::presentation_size(display, coded_width, coded_height) -> (u32, u32)` returning the square-pixel presentation size (cropped output, rescaled by SAR) in whole pixels (16.16 value rounded to nearest); `tkhd_presentation_size` shares its core so the two cannot drift. `tkhd` bytes are unchanged.
- **DASH MPD advertises display geometry (design `docs/display-geometry/DESIGN.md`, Phase 4c).** `DashPackager` (and `LlDashPackager`, which wraps it) now writes `@sar="w:h"` (gcd-reduced, including `1:1`) on every video `Representation`, derived from `TrackSpec::display.sample_aspect_ratio()` (SPS VUI via the Phase 1a API; unknown/unspecified SAR yields no attribute), placed after `@frameRate`; and `@par="w:h"` (picture aspect ratio `(width*sar_w):(height*sar_h)`, gcd-reduced) on a video `AdaptationSet` only when every Representation in the set yields the same value (otherwise omitted). The trick-mode Representation is unchanged (no `sar`; `TrickModeRepr` keeps its public fields). Semantics follow ISO/IEC 23009-1:2022 Table 5/Table 14 (`@par` = `(@width*sarx):(@height*sary)`; `@width`/`@height` stay the cropped sample counts, the pixel shape lives in `@sar`) and ETSI TS 103 285 v1.4.1 §4.4, transcribed in `private/specs-verified/dash/docs-specs/23009-1/dash-23009-1-2022-aspect.md` (the 2026 6th edition is paywalled and was not checked). AdaptationSet/Representation MPD bytes therefore change for anamorphic or square-pixel video input.
- **Init-segment mux writes display geometry (design `docs/display-geometry/DESIGN.md`, Phase 4a-1).** `pipeline::build_trak` now appends a `pasp` (`PixelAspectRatioBox`) to AVC/HEVC sample entries when `TrackSpec::display.sample_aspect_ratio()` is specified and not 1:1 (hSpacing/vSpacing = the signalled SAR terms), and a `colr` (`ColourInformationBox`, colour_type `nclx`) when a colour description was signalled (primaries/transfer/matrix = the enums' `.code()` widened to u16, full_range_flag = the signalled full-range flag). Order after the codec config box: `pasp` then `colr`. Square-pixel, colour-unsignalled input produces byte-identical output (no box written); inferred defaults are never invented. `tkhd` width/height are now the cropped output size rescaled for the sample aspect ratio as 16.16 (see the Phase 5 entry below). Init-segment bytes therefore change for anamorphic or colour-signalled AVC/HEVC input (design Q9).
- **MPEG-2 video display geometry, AFD and bar data (design `docs/display-geometry/DESIGN.md`, Phase 3b).** New `h262` module: `DisplayGeometry::from_mpeg2_es(&[u8])` parses the first `sequence_header()` (H.262 §6.2.2.1), its `sequence_extension()` size extension (§6.2.2.3) and `sequence_display_extension()` (§6.2.2.4), and derives the sample aspect ratio from Table 6-3 + §6.3.3 (4:3 on 704x480 -> 10:11, 16:9 on 704x576 -> 16:11, 16:9 on 720x576 -> 64:45, 2.21:1 on 720x576 -> 221:125), expressed as `AspectRatioIdc::Square` or `AspectRatioIdc::ExtendedSar` (reduced); aspect 0 and 5..=15 are unspecified. `DisplayGeometry` gains a `mpeg2` marker (`is_mpeg2()`) so the inferred colour is codec-aware: absent extension / `colour_description` yields BT.709 1/1/1 for MPEG-2 (H.262 §6.3.6) and stays 2/2/2 for H.264/H.265. New `mpeg2_display::Mpeg2DisplayTracker` folds each MPEG-2 access unit (sequence header, picture header, `extension_and_user_data(2)` `DTG1` / `GA94`+0x06 user data) into the existing `DisplayChanged` / `Sample::display` machinery under the H.262 persistence rule (AFD and bar data last until the next `sequence_header()` or a new AFD, independent of `AfdPersistence`; bar data clears on a new AFD), and `from_codec_config` reads an `esds` that carries a sequence header. Both TS demux paths tag MPEG-2 samples and raise the per-AU events in order. `bar_data_from_t35_payload` accepts the MPEG-2 `DVB1_data()` body through the new `bar_data_from_ga94_payload`.
- **Demux-side display geometry (design `docs/display-geometry/DESIGN.md`, Phase 4a-2).** `track_spec_from_trak` (shared by `Fmp4Demux` and the progressive MP4 path) now overlays container-level `pasp` / `colr nclx` from an AVC/HEVC sample entry onto the SPS-derived `TrackSpec::display`: `colr nclx` overrides the bitstream colour (primaries/transfer/matrix/full_range; video_format kept if a video_signal was signalled, else Unspecified; code points above 255 are ignored), and a `pasp` fills in an unspecified VUI sample aspect ratio (Square idc when the reduced ratio is 1:1, otherwise Extended_SAR with the gcd-reduced pair; on a specified-vs-specified conflict the VUI SAR is kept because the available ISO/IEC 14496-12 §12.1.4 text does not define precedence). When the SPS yielded no display, one is created from the visual width/height plus the applicable SAR/colour. AVC/HEVC only; entries without either box are byte-for-byte unchanged.
- **fMP4 in-band display tagging (design `docs/display-geometry/DESIGN.md`, Phase 2b).** `Fmp4Demux::unpackage` now tags every sample of an in-band track (`avc3`/`avc4`/`hev1` sample entry) with `Sample::display`, running a per-track `SpsTracker` over the samples in decode order (length-prefixed NALs converted to Annex B for observation only; stored sample bytes unchanged). Out-of-band entries (`avc1`/`hvc1`) keep the existing `display == None` per sample and byte-identical output. The tracker is seeded from the track's `TrackSpec.display` (init avcC/pasp/colr overlay) and the same sample-entry overlay (pasp fill-in, colr nclx override) is applied to every tag via the shared `overlay_sample_entry_geometry` helper, so track-level and sample-level geometry agree. A sample whose length prefix overruns its data does not panic and keeps the previous tag.
- **Program Stream (PS) per-AU display tagging (design `docs/display-geometry/DESIGN.md`).** `PsDemux` now tags every video sample with `Sample::display`: H.264 via `SpsTracker` (seeded from the recovered avcC geometry) and MPEG-2 via `Mpeg2DisplayTracker` (seeded from the first `sequence_header()`), in decode order with the same `Arc`-sharing behaviour as the TS/fMP4 paths. Audio and other tracks keep `display == None`. MPEG-1 Program Streams produced by ffmpeg `-f mpeg` are now accepted by a direct PES scan (the MPEG-2 pack layer rejects them).
- `rfc6381_track_codec_string(&TrackSpec)`: the track-level codec string `DashPackager` / `LlDashPackager` write, which names `dvh1.PP.LL` for a track written with the Dolby Vision `dvh1` sample entry. `DoviDecoderConfigurationRecord::{is_avc_profile, uses_dolby_hevc_entry}`, `DVA1_FOURCC`, and `RtpLossEvent::DroppedAccessUnit`.

### Changed
- **DASH `AdaptationSet@id` is now an unsigned integer** (ISO/IEC 23009-1:2022 Table 5, printed p. 41). Regular sets keep their deterministic sequence (`0`, `1`, `2`, ...). Previously `t0`, `t1`, ... (rejected by `xs:unsignedInt`).
- **`TRICKMODE_SCHEME` changed from `urn:mpeg:dash:trickmode:2016` to `http://dashif.org/guidelines/trickmode`** (DASH-IF IOP v4.3 SS3.2.9).
- **AdaptationSet child-element order now follows the 6th-edition schema**: `ContentProtection` and `InbandEventStream` precede `Role`/`Representation`; LL-DASH `UTCTiming` emitted after `Period`.
- **AFD and bar data for H.264/H.265 (design `docs/display-geometry/DESIGN.md`, Phase 3a).** `ir::display` gains `ActiveFormatDescription` (16 codes, Table B.5), `BarData`, `UserDataCarriage`, `ActiveFormat` and `AfdPersistence` (`UntilReplaced` default / `ResetAtRandomAccess`), and `DisplayInfo` gains `active_format: Option<ActiveFormat>` (additive `with_active_format`); `DisplayChangeSet` gains `afd` and `bar_data`. A shared `user_data` module parses `afd_data()` (`DTG1`) and `bar_data()` (`GA94` + 0x06) from H.264 SEI NAL type 6 and H.265 prefix SEI only (suffix SEI ignored). Persistence is configurable on both demuxers via `with_afd_persistence`. AFD is folded into the existing per-AU `DisplayInfo`/`DisplayChanged` machinery with merged change sets and `random_access` as the AU's own. MPEG-2 picture user_data landed in Phase 3b (see above).

### Fixed
- The LL-HLS segmenter sizes its part target to the anchor's frame grid (issue #1621): when the first anchor frames show a near-constant duration and a whole number of frames below the configured target would fall under 85% of it (23.976 fps with 200 ms: 4 frames are 83%), the target is raised to the next whole number of frames (209 ms) and a part is cut on its last frame; otherwise the configured target is kept. `LlHlsSegmenter::part_target_ms` reports the value to advertise. A variable or unmeasurable frame duration keeps the configured target and the previous cut rule (RFC 8216bis section 4.4.4.9).
- `RtpStreamDepacketiser` now derives a monotonic `dts <= pts` for H.264 video with B-frames (issue #1611). RTP carries only the presentation time (RFC 6184 section 5.1), so every sample used to carry `dts == pts` in decoding order, which stepped backward under reorder. `dts` is now the sorted-PTS grid shifted by the reorder depth `N` (`pts` of the `(k-N)`-th frame in output order; the first `N` extrapolate by one frame period), with `N` from the SPS `max_num_reorder_frames` (ITU-T H.264 section E.2.1), 0 for Baseline and intra-only profiles, else measured over the first 8 access units. Steady state adds no latency; the start of a run holds `N` samples (8 when `N` is not declared). A stream that violates its assumed depth raises the new `RtpLossEvent::ReorderDepthExceeded` and keeps `dts` strictly increasing. Streams without B-frames are unchanged (`dts == pts`). New `decode_avc_reorder_depth` / `AvcReorderDepth`.
- `PartInfo::independent` is now true when a part contains a sync sample of the anchor track, wherever it sits in the part, instead of only when its first sample is one (RFC 8216bis section 4.4.4.9: `INDEPENDENT=YES` when the Partial Segment contains an independent frame). Apple `mediastreamvalidator` reported the old behaviour as 'Partial segments that contain a sync frame SHOULD be marked INDEPENDENT' (issue #1599).
- `LlHlsSegmenter` no longer emits a Partial Segment in which the anchor track contributes no time (issue #1597). When audio or teletext lagged the video, the part that drained the last video sample before the next keyframe left only that lagging audio for the segment's final part, which reached the playlist as `EXT-X-PART:DURATION=0`. A part that would drain every anchor sample of a segment already long enough to close is now held until the next anchor sample, so the keyframe's cut merges it with the lagging samples into one final part (the part target is not exceeded, and the parts again add up to the segment duration, which Apple's validator also checks). A part whose anchor span is zero is skipped; its samples stay in the segment. No sample is dropped.
- `RtpStreamDepacketiser`: an RFC 3640 `AAC-hbr` packet aggregating several access units gave all of them the packet's `pts` and every non-final one duration 0. The group's step to the next timestamp is now divided across its AUs.
- `RtpStreamDepacketiser`: access units no longer get duration 0. Under B-frame reorder the step to the next AU in wire order is zero or negative, so a stream joined mid-GOP (a P frame followed by earlier-presented B frames) emitted zero-duration samples; a reordered H.264 track now resolves each AU against a small window of presentation timestamps (duration = step to the next presentation instant; the window is the largest wire-order distance observed between an AU and its presentation predecessor, capped at `MAX_REORDER_DEPTH` = 16 AUs, so a stream with no reorder holds nothing extra; drained by `flush`). A trailing or flushed AU takes, in order, the last real per-AU duration, the smallest positive timestamp step, then the stream's own declared timing (H.264 SPS VUI `timing_info`; AAC `AudioSpecificConfig` frame length). With none of these the AU is held, never given an invented duration, and is not emitted at end of stream. An aggregated group whose delta is smaller than its AU count uses the declared per-AU duration, or is not emitted. The first AU of a track that is reordered from its second AU keeps the forward step it was emitted with.
- **`StreamingTsDemux` now harvests valid H.264/HEVC parameter sets from a damaged access unit.** A continuity gap or truncated PES used to drop the whole access unit *and* its SPS/PPS(/VPS), so a lossy start waited ~4 MB for the first usable init segment. Valid parameter sets are now taken from the damaged unit (and its config resolved when the track is still probing), while the damaged slice data is still dropped and the unit still counts as `InputDegraded` (invalid parameter sets stay ignored, #1171). `InputDegraded::InvalidParameterSet` is emitted for any rejected set, unchanged.
- **`Fmp4Demux` takes a sample's duration, flags and size from the init movie's `trex` when neither the `trun` nor the `tfhd` gives one** (ISO/IEC 14496-12 section 8.8.7). A packager that declares its sample durations once in `trex` and writes `trun` entries with sizes only (GPAC does for a fragment of equal-length samples) produced samples of duration 0 that all shared the fragment's first `dts`, and, because the flags default of every sample was 0, marked every sample a sync sample. Found by playing GPAC's real multi-Period output (`fixtures/dash/multiperiod-restart/`) through `multimux`'s DASH pull. A `trex` size of 0 is not applied (writers use it for "not declared"). Covered by `tests/fmp4_trex_defaults.rs` on that real fixture.
- **`StreamingTsHlsSegmenter` holds a cut for lagging audio.** A live multiplex delivers audio after the video it accompanies, so cutting the instant the anchor reached its next sync sample closed each segment with however much audio had arrived (1.15 s to 1.34 s of audio against 1.28 s of video on the zenith captures), which Apple's `mediastreamvalidator` reports as "Playlist vs segment duration mismatch". The cut is now held until every audio track that has delivered media holds a sample at or past the boundary, bounded by one second of further anchor media (`CATCH_UP_MAX_SECS`); a segment `EXTINF` still equals its video span. Pushes that already interleave by time cut exactly as before.
- **Box walkers no longer panic on an untrusted `largesize` that overflows `usize` arithmetic.** `find_config_box` (`off += size`, libFuzzer `transmux_sample_entries` crash), the `stsd`/`dref` entry walks, and the `stsd`/`dref`/`cenc`/subtitle/`webm` child walkers now clamp every extent to the bytes present (`box_types::child_extent_in`) and use checked/saturating advances; `parse_box` no longer truncates a `u64` size on 32-bit targets; the progressive chunk cursor saturates. Reachable through hls-runtime init validation (so `broadcast-client`).
- `LlHlsSegmenter` keeps cutting parts after a segment passes its target duration while it waits for the next keyframe. The part boundary used to be suppressed past the target, so every sample until the next IDR piled into the segment's final part (0.28-6.04 s against a 0.2 s `PART-TARGET` on real TS captures), breaking RFC 8216bis §4.4.4.9. The final part is now the short remainder. A single source sample longer than the part target still cannot be split.
- **`StreamingTsDemux` no longer holds every resolved track back behind one stuck PID until `finish()`.** A `Probing` head used to stop `try_promote_ready` for all later PIDs of the whole multiplex, so a short or sparse multi-program capture (`private/fixtures/csa/csa2-plain.ts`, tsduck `test-062.ts`) emitted nothing until `finish()` and a live source stayed `Establishing` forever. An unresolved head now blocks only the PIDs of its own program (PMT order within a program is unchanged), and a head that cannot be a legitimate wait is stepped over, still probing and announced by a later `TrackAdded` if it resolves: `STUCK_HEAD_OWN_BYTES` (2 MiB of its own payload without a single access unit: scrambled or unframeable video never grows the byte-capped backlog) and, for non-video heads only, `STUCK_HEAD_INPUT_PACKETS` (4 MiB of input since the PID was declared). A video head that does produce access units is still bounded by `MAX_PROBE_BACKLOG_BYTES`. **Behaviour change for live consumers:** track ids follow resolution order across programs, not PMT order. The batch `TsDemux` (`demux`/`unpackage`) keeps strict PMT order, so `track_id_baseline` is untouched.
- **A `DisplayChanged` parked for an access unit was released before the *previous* access unit's sample.** `PendingOneBehind::pending_events`' doc (and design §6.5) say a change is released with its own sample; `advance_one_behind` instead pushed it immediately, before the sample of the access unit already in the one-behind slot, labelling one picture with the new state (the MPEG-2 per-AU tracker is the first consumer that parks a change on every event). It now stays parked on the new slot. The equally early `TrackUpdated` push is a separate, pre-existing behaviour and is unchanged here.
- **Documentation and regression test for `TrackUpdated` at a programme/slate switch (#1380).** The 0.27.7 release note described the two `TrackUpdated` events seen on the slate-switch captures as a pre-existing duplicate caused by the track re-probe. That diagnosis was wrong: they are two *independent* events. The broadcaster's PMT lists fewer `es_info` descriptors on the slate (9 vs 3 on the real captures), which raises the descriptors-only `TrackUpdated` (#774, codec config unchanged) when the PMT is processed; the new SPS/PPS then raises the config-change `TrackUpdated` (r04-W51) immediately before `DisplayChanged` and the first new-geometry sample. Both are correct and each carries the full current `TrackSpec`; nothing is emitted twice. `DemuxEvent::TrackUpdated` now documents all three causes (it previously omitted the TS in-band config change), `docs/display-geometry/DESIGN.md` §6.1/§6.5 name the PMT cause, and `tests/track_updated_causes.rs` pins the behaviour on the three real captures (the two events, their order, their contents, and the strict placement of the config one) and on the public `h264-two-resolutions.ts` (exactly one).
- DASH `Representation@codecs` of a Dolby Vision profile 5 track was the hvcC string (`hvc1.2.4.L153.B0`) while the init segment carried a `dvh1` sample entry; it is now `dvh1.05.LL` (`private/specs-verified/dolby/vision/dolby-vision-streams-in-mpeg-dash-v2.0-2018-11.md` 4.3.2). Profile 8.x keeps `hvc1` and gains a companion `AdaptationSet` with `codecs="dvh1.08.LL"` over the same Representation, as in the Dolby DASH example 4.3.1.
- Dolby Vision profile classification follows profiles-levels Table 1: only profiles 4, 5, 7, 8 are HEVC (profile 10 and unknown profiles no longer reclassify a PID as HEVC), profile 9 is AVC (`dva1.09.LL`), and an enhancement-layer-only PID (`bl_present_flag` 0) is no longer surfaced as a standalone HEVC track.
- A `DOVI_video_stream_descriptor` with bytes beyond the defined syntax inside `descriptor_length` no longer drops Dolby Vision signalling: the extra bytes are kept in `extension` and re-emitted byte-exact (TS spec Table 3-2).
- The `hvcC` declarative SEI array built by `TsDemux` holds a rebuilt prefix SEI NAL with only the `mdcv`/`clli` messages, not the whole source NAL (ISO/IEC 14496-15 restricts the array to declarative SEI).
- `hdr10plus`: no `.expect()` outside tests and the length-prefixed sample walk uses checked arithmetic, so a 32-bit target cannot overflow on an untrusted NAL length.
- `RtpStreamDepacketiser`: a sequence resync emits the complete access units the reorder window still held (those without a resolvable duration are reported as `RtpLossEvent::DroppedAccessUnit`) and resets the reorder state instead of discarding them silently; a reorder-window overflow reports each dropped AU the same way.

- `RtpStreamDepacketiser`: field-coded (PAFF) H.264 no longer under-counts the reorder depth. `max_num_reorder_frames` counts frames and field pairs while each field is its own access unit, so once a slice header with `field_pic_flag` = 1 is seen the declared depth is widened to `2N + 1` access units and a conformant stream raises no `ReorderDepthExceeded`.

### Documentation
- Fixed documentation links/citations to resolve to existing paths (docs/tools hygiene).

## [0.27.7] - 2026-10-19
### Added
- **Display geometry change event and per-access-unit tag (design `docs/display-geometry/DESIGN.md`, Phase 2).** `DemuxEvent::DisplayChanged { track_id, display: Arc<DisplayInfo>, changed: DisplayChangeSet, dts, pts, random_access, provenance }` (constructor `DemuxEvent::display_changed(..)`) tells a player *which* access unit first shows a new shape, and `Sample::display: Option<Arc<DisplayInfo>>` (`Sample::with_display`) carries that state on every video access unit of the TS demuxer, so a batch `Media`, an IR transform and a `media-plane` `Trunk` each keep the per-picture geometry (the Program Stream demuxer is unchanged: `Sample::display` stays `None` there). New types in `ir::display`: `DisplayInfo { geometry }` and `DisplayChangeSet { initial, aspect_ratio, output_rect, default_display_rect, video_signal, overscan }`, with `DisplayInfo::changes_from(previous)` comparing the **parsed** geometry (never the parameter-set bytes): a change of SAR wire form with an identical display aspect ratio (idc 4 `16:11` -> `Extended_SAR` `64:45`, both 16:9 at 720 wide) still sets `changed.aspect_ratio`, while an identical SPS re-sent on every IDR emits nothing. The TS demuxer tracks SPS and PPS **by id** and advances the geometry at the access unit whose slices first reference the changed SPS (slice `pic_parameter_set_id` -> PPS `seq_parameter_set_id` -> SPS), not at the access unit that carries it, and a slice that references a PPS (or an SPS) not yet received keeps the previous state (the change is raised on the first access unit that resolves it). Every track with display state gets one level-triggered `DisplayChanged { changed.initial }` right after its `TrackAdded`. The change travels inside the access unit's own one-behind slot and is released after that slot's `TrackUpdated` (when the config bytes changed) and immediately before its `Sample`: the event sits after the last picture of the old state and right before the first picture of the new one, and its `dts`/`pts`/`random_access` are that picture's own (an H.264 IDR or an H.265 IDR/BLA; the segmenter's broader sync flag is not used). `TrackUpdated` is currently emitted twice per switch on the switch captures (a pre-existing r04-W51 re-probe effect, tracked separately); `DisplayChanged` is emitted exactly once. Tests: the three real SAR-switch captures (`stimmungsgarten-sar-16-11-to-1-1-switch-zenith-tv.ts`, `stimmungsgarten-sar-1-1-to-16-11-switch-zenith-tv.ts`, `krone-sar-16-11-to-64-45-switch-zenith-tv.ts`), the single-geometry captures (`melodie`, `krone`), the six-track tsduck `test-092.ts`, and spec vectors for the by-id activation (new-id ahead of use, geometry-neutral change, mid-CVS change, unseen PPS/SPS, H.265 ids). AFD/bar data are Phase 3; fMP4 in-band `avc3`/`hev1` tagging is 2b and not in this change.

## [0.27.6] - 2026-10-19
### Added
- **VUI colour signalling on every video `TrackSpec` (design `docs/display-geometry/DESIGN.md`, Phase 1b).** `DisplayGeometry` now carries `overscan_appropriate: Option<bool>` and `video_signal: Option<VideoSignalType>`, read from the H.264 / H.265 SPS VUI (`overscan_info_present_flag`/`overscan_appropriate_flag`, then `video_signal_type_present_flag`, `video_format`, `video_full_range_flag`, `colour_description_present_flag` and the `colour_primaries`/`transfer_characteristics`/`matrix_coefficients` triple). New typed enums, each with `name()` + `Display` and a lossless `Reserved(u8)` catch-all (`from_wire`/`code` round-trip every 0..=255): `VideoFormat` (H.264 Table E-2 / H.265 Table E.2), `ColourPrimaries` (Table E-3 / E.3), `TransferCharacteristics` (Table E-4 / E.4, incl. PQ 16 and HLG 18) and `MatrixCoefficients` (Table E-5 / E.5, BT.709 / BT.470 System B,G / System M / BT.2020), plus `ColourDescription { primaries, transfer, matrix }` and `VideoSignalType { video_format, full_range, colour }`. A player can now pick the Y'CbCr-to-RGB matrix instead of guessing from resolution. The struct records only what was **signalled**; the spec's inferred defaults are accessors: `DisplayGeometry::full_range() -> bool` (false when absent), `video_format()` (5), `colour_description()` (2/2/2). Tables are page-verified and transcribed in `private/specs-verified/mpeg/transmux/codec/vui-colour-tables.md`. Additive on `#[non_exhaustive]` types and derived by `TrackSpec::new` from `avcC`/`hvcC`, so TS batch, `StreamingTsDemux` and fMP4 demux all expose it.

## [0.27.5] - 2026-10-18
### Added
- **Display geometry on every video `TrackSpec` (design `docs/display-geometry/DESIGN.md`, Phase 1a).** A new `ir::display` module with `DisplayGeometry` (coded picture size plus the SPS VUI aspect ratio), the typed `AspectRatioIdc` (ITU-T H.264 §E.2.1 Table E-1 / H.265 §E.3.1 Table E.1: idc 0 `Unspecified`, 1..=16 named rows, 17..=254 `Reserved(u8)`, 255 `ExtendedSar { sar_width, sar_height }`) and `SampleAspectRatio` (both terms non-zero, `reduced()`). `DisplayGeometry::sample_aspect_ratio() -> Option<(u16, u16)>` is `None` for idc 0, a reserved idc, or an extended SAR with a zero term, never a `0:0` sentinel. `DisplayGeometry::from_avc_sps` / `from_hevc_sps` / `from_codec_config` are public. `TrackSpec::display: Option<DisplayGeometry>` is derived by `TrackSpec::new` from the first SPS in the `avcC`/`hvcC` (and re-derived on every `TrackUpdated`), so an anamorphic SD picture (real captures: SAR 64:45 via `Extended_SAR`, 16:11 via idc 4) reaches every demux path without per-path edits; `TrackSpec::with_display` lets a source with better information override it. The H.264 and H.265 VUI walks no longer discard `aspect_ratio_idc` / `sar_width` / `sar_height`. Additive on `#[non_exhaustive]` types: no `CodecConfig::Avc`/`Hevc` field added. Cropping, the colour description, a change event and per-sample tags are later phases.

### Fixed
- **`DemuxEvent::TrackUpdated` arrived one picture early.** Video samples are emitted one access unit behind the input, so pushing the event before the triggering access unit put it ahead of the *previous* (last old-config) sample: a consumer applying it on receipt mislabelled that picture, and derived geometry one frame early. `StreamingTsDemux` now releases the pending sample first and then the event, so `TrackUpdated` falls after the last sample of the old configuration and before the first sample of the new one (fixed against the public `h264-two-resolutions.ts` fixture). Audio is unchanged (its access unit's samples are emitted immediately, so the event already preceded them).

## [0.27.4] - 2026-10-18
### Fixed
- **`DemuxEvent::ClockReference` on a multi-program TS (#1354).** `StreamingTsDemux` emitted a `ClockReference` for the PCR on *any* PID and carried no program. Measured on the real captures before the fix: France TNT UHF32 5 PCR PIDs (all PCR_PIDs), Hot Bird MHP 20 PCR PIDs for 19 PMT-named PCR_PIDs - PID 985 carries one stray PCR (packet 68185) that no PMT names. It now emits only from a PID some program's PMT names as `PCR_PID` (ISO/IEC 13818-1 §2.4.3.5, §2.4.4.8-9), one event per program naming it, with the new `EventProvenance::program_number`. Before every announced PMT is known (PAT unseen or a PMT pending) a PCR on an as-yet-unclaimed PID is emitted with `program_number: None` instead of held (holding would lose the first PMT interval of clock samples, and the PID cannot yet be ruled out); `None` means "not yet attributable". `Media::pcr` (batch `TsDemux`) is filtered the same way. A byte offset is not added: `packet_index * 188` is the offset only when no resync loss preceded it, and `InputDegraded::SyncLoss` already reports true stream offsets.

### Added
- `EventProvenance::program_number: Option<u16>` (additive on a `#[non_exhaustive]` type; today set only by `ClockReference`).
- `StreamingTsDemux::with_max_degraded_events(cap)` + `degraded_events_dropped()` (#1352): opt-in cap on queued `InputDegraded` events with a counted overflow. Default is unchanged (unbounded); other event kinds are never dropped.

### Documentation
- `StreamingTsDemux::feed` / `poll_event` / `finish` state the draining requirement: the event queue only empties via `poll_event`, so an undrained caller grows memory linearly (about 2 `InputDegraded` per loss on lossy input) (#1352). README and crate docs updated.

## [0.27.3] - 2026-10-17
### Fixed
- **`Media::degraded_at[i].track` was `None` for a PID that is in `Media::tracks` (#1348).** The streaming core stamps `InputDegraded::track` with what had resolved when the event fired, and a Data/DSM-CC PID only becomes a track once its first section completes (or at `finish()`), so on `orf3-dvbs2-raw-zenith-tv.ts` every record for PID 0x1C90 had `track: None` although it is a Data track. The batch `TsDemux` now resolves each still-`None` record against the final tracks (`spec.source_pid == provenance.pid`). A record whose PID never became a track, or stream-wide damage (`provenance.pid == None`), stays `None`; the live `DemuxEvent::InputDegraded::track` is unchanged (only what had resolved at that moment; documented).

## [0.27.2] - 2026-10-17
### Fixed
- **`InputDegradation::ContinuityGap` under-counted a run of identical repeats.** ISO/IEC 13818-1 §2.4.3.3 allows exactly one byte-identical repeat of a packet (the duplicate); every further repeat is a continuity fault (ETSI TR 101 290 1.4, "duplicate more than twice"). The first fault used to reset the PID's one-duplicate allowance, so the next repeat was accepted as legal again and a run alternated legal/fault: `orf3-dvbs2-raw-zenith-tv.ts` (DSM-CC carousel PID 0x1C90: 118 legal duplicates, 180 repeats beyond the first, 7 real gaps) reported 97 entries instead of 187. Now one fault per excess packet, and the run stays spent until a fresh original arrives. The excess copy's payload is discarded like a duplicate's (nothing was lost, so the access unit under construction is no longer dropped). Behaviour change: captures with long identical-repeat runs report more `ContinuityGap` entries (the other bundled captures are unchanged; their counts were checked per PID against an independent byte walk).

### Added
- `Media::degraded_at: Vec<DegradationRecord>`: for a TS input, parallel to `Media::degraded` (same order and length) with the TS PID, packet index and resolved track of every entry, so a consumer can ignore damage on PIDs it does not keep (a carousel) and act on damage to its tracks. Empty for containers without PID/packet provenance. Not breaking: `Media` and `DegradationRecord` are `#[non_exhaustive]`.

## [0.27.1] - 2026-10-17
### Fixed (a damaged TS no longer passes the `Media::degraded.is_empty()` gate)
- **`TsDemux` reported nothing for a damaged transport stream.** Zeroing the sync byte of every 7th packet of a real 720p50 H.264 + AC-3 + 3x MP2 capture (`orf1-dvbs2-raw-zenith-tv.ts`, packets 56392..56792, 58 packets) lost samples (h264 1471 -> 1468, ac3 916 -> 912, mp2 1224 -> 1224 / 1216 / 1220) while `Media::degraded` stayed empty. Two causes, both present in 0.26.0 and 0.27.0 (0.26.0 had no `degraded` field at all): (1) `mpeg_ts::resync::TsResync` silently skipped the 188 bytes of a packet with a broken sync byte (only an internal counter moved), and (2) the batch `TsDemux::demux` threw away *every* `DemuxEvent::InputDegraded` the streaming core had raised (transport_error_indicator, continuity gaps, rejected parameter sets), so `Media::degraded` could never be non-empty for a TS.
- `Media::degraded` now carries every `InputDegraded` the streaming core raises, in input order, plus the two new variants below. Behaviour change: captures with real continuity gaps (`m6-*.ts`, the `france-tnt-*` and `hotbird-*` excerpts) now report them; they used to report an empty list only because the events were dropped.
- `StreamingTsDemux` emits the same `InputDegraded` events for sync loss at any `feed` chunking, with `provenance.packet_index` = the index of the next intact packet and `pid: None`.

### Added
- `InputDegradation::SyncLoss { offset, dropped_bytes }`: bytes discarded between the loss of sync (bad sync byte, garbage between packets, or a tail that never re-locks) and the resynchroniser re-locking; one entry per span. Junk before the first lock (a capture that starts mid-packet) is not degradation.
- `InputDegradation::TruncatedPacket { offset, dropped_bytes }`: the input ended inside a packet.
- Not breaking: `InputDegradation` is `#[non_exhaustive]`; both variants carry `name()` and `Display`.
- Where there is no reporting channel: `multimux`, `hls-runtime`, `ts_hls`/`ll_hls` and the media-plane ingest ignore `DemuxEvent::InputDegraded` (they have no counter for it); the event is now emitted for them to consume, none of them surfaces it yet.

## [0.27.0] - 2026-10-17
### Documentation
- README restructured: what the crate does and does not do, a standards-supported table (edition, scope, status), feature-flag table, a doctested quick start and related crates; crate-root docs now render the README (or are kept in step with it).

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `broadcast-hls` 0.3 -> 0.4, `container-probe` 0.1 -> 0.2, `dvb-si` 11 -> 12, `mp4-emsg` 0.4 -> 0.5, `mpeg-pes` 0.5 -> 0.6, `mpeg-ps` 0.5 -> 0.6, `mpeg-ts` 0.5 -> 0.6, `rtcp-packet` 0.5 -> 0.6, `rtp-packet` 0.4 -> 0.5, `scte35-splice` 3 -> 4). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Changed (head-of-line bound of the unreleased 512-AU skip: non-video heads only, round-2 audit)
- Nothing here changes a published release: 0.26.0 has no head-of-line skip at all (a never-resolving head blocks every later track until `finish()`, or until the 4 MiB probe-backlog cap abandons it). The 512-access-unit skip (`PROBE_HEAD_BLOCK_AUS`) is introduced by the unreleased E-AC-3 promotion fix below, and as first written it also stepped over a stalled *video* head, so a video with a long GOP could come out as track 3 behind two audio PIDs promoted past it, breaking consumers that assume video is track 1 (`ts_hls`, `multimux`). The skip therefore applies to non-video heads only; a video head blocks until it resolves, the byte cap abandons it, or (round 3, below) it proves entirely silent.

### Fixed (StreamingTsDemux head-of-line, round-3 audit)
- **A stepped-over head now counts toward `DemuxEvent::TracksResolved`.** With the unreleased 512-AU skip a stalled non-video head stayed unresolved, `resolved.len() == known` never held, `TracksResolved` was never emitted and `multimux`'s `ProgramTracker` never announced the programme (the promoted tracks' samples were dropped by its `track_program` guard). Semantics, now documented on the event: the signal means "nothing more is being waited on", so skipped heads count; a skipped head is not resolved and, if it resolves later, is still promoted with a `TrackAdded` (a later id) and its whole backlog, and that promotion re-arms `TracksResolved` so a consumer learns of it (`multimux` then emits `TracksChanged`). `ts_hls`/`ll_hls`/`media-plane`/`compliance-probe` do not wait on the signal; `multimux` `file_reader` ignores it. Tests: `ts_demux::tests::{stalled_head_counts_toward_tracks_resolved, stepped_over_head_resolving_late_is_promoted_and_rearms_the_signal}` and, end to end through `TsIngestSession` and `IngestDriver`, `multimux` `source::ts_program::tests::stalled_head_does_not_hide_the_programme_from_the_session`.
- **A declared PID that never sends a packet no longer blocks every later track.** A video PID in the PMT that is absent (a radio service with a stale video entry, video dropped upstream) held all later tracks back until end of input, in 0.26.0 as before, because nothing grows toward the backlog cap of the silent PID itself and the 512-AU bound has no access units to count. Criterion (round 4, replacing the first draft's 8192-stream-packet count, which reordered a video that started 0.3 s into a 38 Mbit/s mux and gave it track id 2): a head that has delivered no payload packet at all is stepped over, whatever its codec, once the PIDs behind it hold `SILENT_HEAD_PARKED_BYTES` (2 MiB, half of `MAX_PROBE_BACKLOG_BYTES`) of `Probing`/`Parked` backlog in total. That is a byte count of the other tracks' elementary stream, independent of the mux bitrate (about two minutes of 128 kbit/s audio). Honest comparison with 0.26.0: 0.26.0 never stepped over anything, it held later tracks behind a head that never resolved until the 4 MiB per-PID cap abandoned the *later* PID's backlog (the audio was lost) and, for a silent head, nothing ever resolved it before `finish()`; so this is not a behaviour loss, but a video that starts later than 2 MiB of other-track data is now reordered (announced with a later id when it arrives), where 0.26.0 would instead have abandoned the audio at 4 MiB. A head that has delivered any data keeps blocking exactly as in 0.26.0, so a slow-but-present video keeps the lowest track id, and a video head with data is never stepped over. A silent head that later sends data is still promoted (later id, backlog kept). Limit: scrambled video still delivers payload packets and remains bounded only by the byte cap. Tests: `declared_but_absent_video_does_not_block_audio` (asserts audio is announced exactly when the parked bytes reach the criterion, not earlier), `late_video_after_8192_stream_packets_keeps_track_one`, `slow_but_present_head_keeps_track_one_and_a_late_one_is_still_announced`, `present_but_unresolved_video_head_still_blocks_past_the_silent_bound`.
- `finish()` abandoned a still-`Probing` PID with `resolved.insert` but left it in `skipped` if it had been stepped over, so `resolved.len() + skipped.len()` double-counted it at end of input (spurious or suppressed `TracksResolved`); it is now removed from `skipped`. Test: `finish_abandoning_a_skipped_head_keeps_resolved_and_skipped_disjoint`.
- Removing an E-AC-3 track (PMT version change) while it was holding back its final access unit for a possible dependent substream (#1186) dropped that complete access unit; it is now emitted before `TrackRemoved`, as `finish()` does. Test: `removing_an_eac3_track_flushes_the_held_final_access_unit`.
- The E-AC-3 probe re-walked its whole held window (up to ~64 KiB) for every unresolved PES, so a stream of tiny PES carrying large frames cost O(PES count x 64 KiB) before the 16-frame bound (0.26.0's tail cap was 4 KiB). After 4096 re-walks of a non-empty window (`EAC3_PROBE_FULL_WALKS`) a payload that grows the window by less than an eighth is appended without a walk, which bounds the work at ~4100 walks plus a logarithmic few; any stream that resolves in fewer payloads (every real capture, and the existing frame bound for sane PES sizes) is untouched, and a pathological one defers its fallbacks (broken-chain, unverified, any-frame) until the window has grown by an eighth. Round 4: the walk-length bookkeeping (`probe_walked_len`) was not reset when the held tail was cleared or replaced, so a stale length above ~58 KiB made the gate demand growth past the 64 KiB tail cap, the tail cleared first and the window was never re-walked in full; it now follows every clear or replacement of the tail (test: `eac3_walked_len_follows_the_held_tail`). Test: `eac3_probe_rewalk_is_bounded_for_tiny_pes` (one-byte PES; reverted gate: 31 553 walks, test fails).
- An E-AC-3 track promoted from an unverified or broken-chain first frame (a lossy capture) announces no dependent substream, so it never held back a final access unit and a dependent frame that began a later PES was orphaned and dropped. A dependent frame *observed* folded into an access unit now turns the hold-back on (`dec3` is not changed after announcement; a dependent frame that began a PES before any was observed is still lost). Test: `observed_dependent_substream_enables_the_hold_back`.
- Removed the three `try_to_bytes().unwrap()` calls on `AudioSpecificConfig::from_adts_header` from the demuxer (they degrade to "no config observation" instead). Serializing an ADTS-derived config cannot fail, so this is a code-hygiene change with no output change and no biting test.

### Fixed (E-AC-3 probe, round-2 audit)
- `Ec3SyncframeInfo::from_es_first_au_or_broken_chain` returned `Some(vec![])` when frame 0 itself failed to parse (a non-`BufferTooShort` error); it now returns `None` when there is no frame. Test bites (reverted: `Some(0)`).
- The `StreamingTsDemux` E-AC-3 probe built the tail+payload window three times per unresolved payload (probe window, broken-chain fallback, next tail); it is now built once and shared, and the fallbacks are skipped for a window too short to hold a frame. Behaviour is unchanged (the full suite is the oracle); the re-walk of the bounded held tail per payload remains.

### Fixed (MPEG-H TS descriptor, H.222.0 Table 2-121)
- The synthesized `MPEG-H_3dAudio_descriptor` ES_info entry is now the complete Table 2-121 form (`3F 04 08 <profile_level> 7F C1`-shaped: `mpegh3daProfileLevelIndication`, `interactivityEnabled`, `compatibleProfileSetsPresent`, `reserved`, `referenceChannelLayout`), built from `dvb-si`'s typed `MpegH3dAudio` instead of hand-assembled constants. The old 4-byte form omitted the two mandatory bytes. `referenceChannelLayout` now comes from the `mhaC` record; a value above 6 bits cannot be represented and is written as `0` (unspecified), the same marker the demuxer uses (behaviour change from the earlier unreleased draft that returned `Error::InvalidValue`: H.222.0 §2.6.106 requires the descriptor for `stream_type` 0x2D, so omitting it or failing the whole mux was wrong; TS 101 154 §4.1.8.31 only limits it to at most one per loop). `interactivityEnabled` is written 0 and `compatibleProfileSetsPresent` 1 because the IR carries neither (also noted in the README). The previous claim that H.222.0 2.6.106 is "paid and not vendored" was wrong: it is vendored; the table is transcribed (verified on the rendered page) in `private/specs-verified/mpeg/transmux/codec/mpegh-3daudio-descriptor-h222.md`. Real-fixture cross-check `3F 04 08 10 7F C1` retained.

### Fixed
- Serialize: the `colr` nclx `reserved` byte was masked silently (`& MASK`), so an over-range hand-set value was written as a different value; it is now a checked `broadcast_common::len::fit_mask` returning `FieldOverflow` (the #1129/#1197 class, found by the extended `serialize_mask_guard` of adversarial review #1268).

### Fixed (StreamingTsDemux E-AC-3 promotion regression, zenith)
- **`StreamingTsDemux` emitted only the video track of a real French TNT capture** (video + three E-AC-3 PIDs signalled as PMT `stream_type` 0x06 + descriptor 0x7A + a DVB subtitle/data PID); 0.26.0 emitted all of them. Root cause: #1192 (#1186) made the E-AC-3 config probe wait for a *provably complete* first access unit (a following independent frame), and PMT-order promotion (`try_promote_ready`) stops at the first still-`Probing` PID, so one E-AC-3 PID that never completed held back every later track (the other two E-AC-3 PIDs and the subtitle PID sat `Parked`) until `finish()`, which a live feed never calls. The capture has dropped packets, so after the first whole syncframe the bytes are not a frame chain and no next independent frame is ever seen. Fixed at the root, three ways: (1) when no chain-verified first access unit is available in a payload, one whose frame chain *breaks* after a whole frame is accepted (`Ec3SyncframeInfo::from_es_first_au_or_broken_chain`, new, additive) (bytes that are not a syncword; frames are contiguous per ETSI TS 102 366 §E.1.3.1.2, so no dependent frame can follow), running out of data or a truncated next frame is still waited on (the #1186 7.1 behaviour is kept). Behaviour change on the public `m6-single.ts` capture: its second E-AC-3 track's `dec3` `bsmod` is 2 again (the isolated first frame, as 0.26.0) instead of 0 (#1186 waited for a later chain-verified frame); the golden is re-blessed; (2) bounded fallback: an E-AC-3 probe holding 16 chained frames (`EAC3_PROBE_MAX_FRAMES`, counted in frames not PES so a muxer's PES cutting cannot trigger it) without its first access unit being provably complete resolves from them, as end of input does; (3) a `Probing` PID that has seen 512 access units without resolving (`PROBE_HEAD_BLOCK_AUS`) no longer blocks later-ranked `Parked` PIDs, which are promoted past it (below the bound PMT declaration order, hence track ids, is unchanged). Every consumer (`TsDemux`, `ts_hls`, `media-plane`, `multimux`, `hls-runtime`, `compliance-probe`) goes through this one engine. Tests: `tests/streaming_ts_demux_eac3_promotion.rs` (real capture, private submodule), `ts_demux::tests::{stalled_probe_does_not_block_later_pids_forever, slow_probe_still_blocks_later_pids_below_the_bound, eac3_probe_that_never_completes_resolves_after_the_bound}`, `ac3::tests::first_au_completes_on_a_broken_chain_but_not_on_missing_data`.

### Fixed (StreamingTsDemux follow-ups to the zenith fix: E-AC-3 `bsmod`, CRC, programs)
- **The `m6-single.ts` `bsmod` 0 -> 2 re-bless is the verified truth, and the E-AC-3 probe now chooses its frame by `crc2` and takes `bsmod` from the stream's intact frames.** An independent parse of every intact (CRC-valid, ETSI TS 102 366 §E.2.2) frame's `bsi()` shows PID 0x83 (PMT `component_type` 0xD2 = Visually Impaired; `ffprobe` reports `visual_impaired`) carries `bsmod` 2 in every intact frame that carries it, and PIDs 0x82/0x84 (0xC2 = Complete Main) carry 0; but the encoder sets `infomdate` in some frames only, and `dec3.bsmod` of a frame without it is 0 (§F.6.2.8), so the old 0 was the #1186 bug (a config read from a frame that happened to lack `infomdate`), not a different stream. The probe now (1) prefers an access unit whose frames all pass `crc2` (new `Ec3SyncframeInfo::from_es_first_au_crc_verified`; a damaged or false-sync frame is skipped), falling back to the first header-valid frame only when no intact one is held (liveness on lossy captures, as #1315), and (2) takes `bsmod` from the first intact frame of the window that carries one (new `Ec3SyncframeInfo::first_crc_verified_bsmod`). No golden changes. Tests: `tests/streaming_ts_demux_eac3_bsmod.rs` (independent BSI parse + PMT vs the demuxer's `dec3`, both captures), `ts_demux::tests::{eac3_probe_skips_a_damaged_frame_in_front_of_an_intact_one, eac3_bsmod_comes_from_the_first_intact_frame_that_carries_it, eac3_probe_with_no_intact_frame_still_announces_the_track}`, `ac3::tests::{eac3_bsi_bit_vector_is_hand_computed, crc_verified_first_au_rejects_damaged_frames, first_crc_verified_bsmod_skips_absent_and_damaged}`.
- Documented (no code change; module docs of `ts_demux`): the demuxer follows the PAT only, so the unreferenced PMT for service 0x0601 that shares the capture's PMT PID yields no tracks and loses nothing (its own PIDs have no packets); a PMT-declared PID that never carries a packet (0x8D, HD DVB subtitles) is deliberately not announced from the PMT (it would add an empty `Data` track every ISOBMFF muxer rejects), at the cost of `TracksResolved` waiting for it; and an E-AC-3 track cannot be announced from the PMT `enhanced_AC-3_descriptor` alone because `data_rate`, `fscod`, `acmod`, `lfeon`, `bsmod` and the dependent-substream fields of `dec3` are not in it (field table in the module docs).

### Fixed (adversarial review of transmux, `review/transmux`)
- **Panic on a short `largesize` sample entry (hostile init segment).** #1147 started a box body after the 16-byte `largesize` header but the minimum-length guards still assumed 8 bytes, so a 19-byte `largesize` `stpp` or an 86-byte `largesize` `av01`/`vp09`/`avs3` indexed out of bounds (also through `SampleDescriptionBox::parse`); `TrackExtendsBox` (`trex`) and the audio sample-entry reader had the same flaw, and the `av01`/`vp09`/`avs3` child region started 8 bytes early for a `largesize` entry. New `box_types::box_body(bytes, min_body, what)` derives every minimum from the real header size; each reader uses it. Tests: `tests/largesize_truncation.rs` (every sample-entry fourcc x both header forms x every body length 0..=160 x 4 fills, plus `trex`/`schi`/`sinf`), `review_findings::short_largesize_sample_entries_panic_instead_of_erroring`, and a new fuzz target `transmux_sample_entries`.
- **Memory blow-up from many zero-width `trun`s.** `MAX_ZERO_WIDTH_TRUN_SAMPLES` applied per `trun`, so 16 sixteen-byte `trun`s (256 input bytes) allocated ~1.28 GiB. The allowance is now aggregate per `moof` (and per run of `moof`s waiting for their `mdat` in `Fmp4Demux`); exceeding it is the typed `Error::ZeroWidthTrunBudgetExceeded { limit }` (a `moof` rejected that way is reported in `Media::degraded`). Tests: `review_trun_aggregate_alloc`, `tests/trun_budget.rs`.
- **E-AC-3 hold-back (#1186) lost or mis-timed an intact access unit.** A continuity gap in the PES after a held access unit threw the held (complete, intact) access unit away with the damaged one; it is now emitted before the carry is dropped, and the cursor advances past it. When the next PES re-anchors the timeline (PTS jump), the held access unit keeps its own timeline (previously it was stamped `new_pts - lead`, moving it by the whole jump). Tests: `review_findings::eac3_cc_gap_in_next_pes_drops_the_held_intact_access_unit`, `eac3_held_access_unit_is_retimed_onto_the_next_pes_timeline_after_a_pts_jump` (real 7.1 capture, private submodule).
- **`SegmentTimeline::resolve` contract.** `S@t` and `$Time$` are on the MEDIA timeline; the Period-relative time is `S@t - @presentationTimeOffset` (ETSI TS 103 285 §10.9.7). `period_end_ticks` is therefore on the same media timeline (`@presentationTimeOffset + Period length`), now stated in the doc comment. New `SegmentTimeline::resolve_in_period(start_number, presentation_time_offset, period_duration_ticks)` adds the offset for a caller that holds the Period length (a bare Period length under-counts by `PTO / d` segments and yields none once PTO exceeds it). A negative `@r` whose next `S@t` is not after its own start is the typed `DashParseError::TimelineNotIncreasing { t, next_t }` instead of silently producing no segments.
- `vttc` with a repeated `payl`/`sttg`/`iden` child is rejected at parse (ISO/IEC 14496-30 `VTTCueBox` lists each once); it used to parse and then serialize to more bytes than `serialized_len()` reported.
- `av3c` and `lavc`/`la2c` (and `av2c`) reject bytes after the configuration record instead of dropping them on re-serialize.
- `smooth_parse::track_spec_from_quality_level` builds a subtitle `TrackSpec` (synthesised `stpp` TTML-namespace / `wvtt` `WEBVTT` sample entry) for the `Type="text"` stream `SmoothPackager` writes, instead of `UnsupportedCodec`; test `tests/smooth_text_roundtrip.rs` (packager -> parse).

### Fixed (E-AC-3 dependent substreams, a real 7.1 stream, #1255)
- An AC-3 syncframe (`bsid` <= 8) is now an independent substream 0 of an E-AC-3 stream (ETSI TS 102 366 §E.1.3.1.2; Annex J.1.5.2.2 allows `bsid` 6 or 8 with a dependent substream). `Ec3SyncframeInfo`, `ac3::split_eac3_syncframes` and `StreamingTsDemux` recognised E-AC-3 syntax only, so a real Dolby Digital Plus 7.1 stream (AC-3 core + dependent E-AC-3 frame, FFmpeg FATE `the_great_wall_7.1.eac3`) produced no track from MPEG-2 TS (`stream_type` 0x87, or 0x06 + descriptor 0x7A) and no access units.
- `Ec3SpecificBox::from_syncframes`: `num_dep_sub` is the number of dependent substreams (highest dependent `substreamid` + 1). It was the last dependent frame's `substreamid`, which is 0 for the first (dependent substreams are numbered from 0), so a lone dependent substream gave `num_dep_sub` 0 and no `chan_loc`. MP4Box (GPAC 26.07) and ffmpeg 8.1.2 both write 1; the resulting `dec3` for the real stream matches MP4Box's byte for byte (`24 00 0c 0f 02 02`).
- Track counts on the three `m6-*` captures: track 1 (PID 0x82, signalled `stream_type 0x06` + Enhanced AC-3 descriptor) gains one real E-AC-3 frame (7 -> 8 samples): a `0B 77` pair in the payload whose byte 5 read as bsid <= 8 used to be parsed as an E-AC-3 header with a garbage length and swallow it; an AC-3-shaped candidate is now judged by its AC-3 CRC. Codec, track ids and the other tracks are unchanged; plain AC-3 PIDs are unaffected (`track_id_baseline` golden updated with this justification).
- Real-stream tests (`tests/eac3_real_dependent_substreams.rs`; the stream has an unstated licence so it is in the private submodule `private/fixtures/eac3-dep/` and the tests skip loudly without it) against the tools' own output: gpac's per-sample CRC32 of MP4Box's file, MP4Box's `dec3`, MPEG-2 TS from ffmpeg and from gpac (PES boundaries inside access units), both producers' MP4s through demux and CMAF. ffmpeg's `dec3` for the same stream disagrees (data_rate 576, `chan_loc` bit 4); the dependent frame's own `chanmap` (Lrs/Rrs) supports MP4Box.

### Changed (BREAKING) / Added (real wvtt producers, #1249)
- **BREAKING:** `VttCueBox` gains `extra_children` (every `vttc` child other than `payl`/`sttg`/`iden`, e.g. `vsid`/`ctim`, kept verbatim) and remembers the wire order of its children. Before, a parsed cue was written back `payl, sttg, iden` and unknown children were dropped, so it did not serialize to the bytes it was parsed from; MP4Box and gpac both write `iden, sttg, payl`, which is now also the order of a cue built with `VttCueBox::new` (after any extras). The struct literal can no longer be built outside the crate; use `VttCueBox::new` and set the public fields.
- New `VttAdditionalTextBox` (`vtta`, the `NOTE` text both producers write ahead of the cue after a comment), `WvttSampleBox` (`Cue`/`Empty`/`AdditionalText`/`Other`) and `parse_wvtt_sample`: a `wvtt` media sample as typed boxes, serializing back to the same bytes.
- Real `wvtt` / `stpp` artifacts from MP4Box and gpac (progressive, fragmented, DASH) under `fixtures/subtitles/`, checked against the tools' own parse (gpac `inspect` per-sample dts/cts/dur/size/CRC32; MP4Box `-raw` WebVTT export for cue ids, settings, text and NOTE blocks).

### Fixed (E-AC-3 orphan dependent substream, #1245)
- An E-AC-3 dependent-substream syncframe with no independent frame before it (the data starts on it at stream start, or after a continuity gap / dropped PES / re-anchor cleared the carry) was emitted as a sample of its own with an independent frame's duration, shifting every following timestamp by one frame. It cannot be decoded alone (ETSI TS 102 366 §E.1.3.1.2: dependent substreams immediately follow their independent substream), so `StreamingTsDemux` and `ac3::split_eac3_syncframes` now drop it; a dependent frame after its independent frame still folds into that access unit.

### Changed
- The Annex B start-code scan (`find_start_code_prefix`, behind every NAL and access-unit
  splitter) finds each `01` byte with `memchr` instead of testing every offset. Same results,
  `annexb_to_length_prefixed` 2.6–4.7× faster and `StreamingTsDemux` 13–39 % less time on the
  H.264 fixtures (new `annexb_scan` bench). Adds a `memchr` dependency
  (`default-features = false`, so the crate stays `no_std`).
- The H.264 I-slice check behind `StreamingTsDemux`'s random-access-point detection unescapes
  only the first 32 bytes of each slice NAL, enough for the two `ue(v)` slice-header fields it
  reads, instead of copying the whole slice. Same results, 17–44 % less `StreamingTsDemux` time
  on the H.264 fixtures on top of the `memchr` start-code scan.

### Added (subtitles in manifests, #1243)
- `DashPackager` writes a subtitle track as an `AdaptationSet` with `contentType="text"`, `mimeType="application/mp4"` and `Representation@codecs` `stpp` (TTML/IMSC) or `wvtt` (WebVTT), after the video and audio sets (ETSI TS 103 285 §7.1.1; bare `stpp` is the form that clause allows when no TTML profile is declared, and the `stpp` sample entry carries none). New `MediaKind::Text`. `rfc6381_codec_string` returns `stpp` / `wvtt` for such a track; a `Subtitle` track with no ISOBMFF sample entry (TS DVB / Teletext) is still `UnsupportedCodec`.
- `SmoothPackager` writes a subtitle track as `StreamIndex Type="text" Subtype="SUBT"` with `QualityLevel FourCC="stpp"` / `"wvtt"` and the samples as ordinary Smooth fragments ([MS-SSTR] §2.2.2.3 / §2.2.2.5). New `SmoothStreamType::Text`, `FOURCC_STPP`, `FOURCC_WVTT`, `SUBTYPE_SUBT`. The error for any other unsupported codec now names subtitles as supported.

### Added (#1234 - AVS2/AVS3 video and Audio Vivid ISOBMFF boxes, GY/T 420-2025 Annex A)
- `avs3`: `Avs3ConfigurationBox` (`av3c`, A.3.2.2) with `LibraryDependencyIdc` (Table A.1), `LAvsConfigurationBox` (`lavc`/`la2c`, A.3.2.3/A.2.2.3, per-layer `TemporalLayerInfo`, typed `AvsFrameRateCode`), `AvsVideoSampleEntry` (`avs3`/`lav3`/`avst`/`lav2`; byte-exact children, secondary layer box decodable), and the `telg`/`lrap`/`a3lg` sample-group entries (`TemporalLayerEntry`, `VisualLrapEntry`, `LibrarySampleGroupEntry`).
- `avs2`: `Avs2ConfigurationBox` (`av2c`, A.2.2.2).
- `avs3_audio`: `Ca3SpecificBox` (`dca3`, A.4.3.1) with the general-bit-rate and lossless `Avs3Audio*SpecificConfig` (bit-packed, typed `content_type`).
- Not modelled: the `lidx` LRAP segment index box and the `av3l` restricted-scheme wrapper (A.3.3.3/A.3.3.6), the `av3a` audio sample entry wiring in the init-segment machinery, and `sequence_header()` decoding (carried verbatim).

### Added (#1227)
- Caption SEI extraction (`caption_cc_data`) also accepts the China GY/T 270-2013 clause 6.3.3 form: `itu_t_t35_country_code` `0x26` (provider 0x0031, `GA94`, type 0x03), in addition to the ATSC `0xB5`.

### Added
- `dash::xs_duration(Duration) -> String` is public: the workspace's one ISO 8601 / `xs:duration` spelling (jiff `SpanPrinter`); a duration beyond `i64::MAX` seconds saturates to the largest representable value. `multimux` now calls it instead of its own copy (#1216).

### Changed
- Internal: the 5-byte marker-bit PTS/DTS/`DTS_next_AU` field is encoded/decoded by `broadcast_common::clock33::{pack_marked, pack_marked_with, unpack_marked}` instead of a local copy (each crate keeps its own prefix / marker validation and error variants); no behaviour change (#1208).

### Fixed (DASH SegmentTimeline, #1187)

- `SegmentTimeline::resolve(start_number, period_end_ticks)` (new, with `TimelineSegment { number, time, duration }`) implements ISO/IEC 23009-1 §5.3.9.6 in full: absolute first `S@t`, explicit `S@t` jumps (timeline gaps) and a **negative `S@r`**, which repeats to the next `S`'s explicit `@t` (`ceil((t_next - t) / d)`) or to the Period end (`ceil((period_end - t) / d)`), as transcribed by DASH-IF IOP v4.3 §3.10.2.2.4 (`private/specs-verified/rules/dash-mpd-rules.md`). `enumerate` is kept as the no-Period-end wrapper (a negative `r` with no bound is still a single occurrence).

### Changed (BREAKING, #1186)

- **BREAKING: `CodecConfig::Subtitle` carries its ISOBMFF sample entry (ex-`TODO(#753)`).** The variant gains `sample_entry: Option<SubtitleSampleEntry>` (new `#[non_exhaustive]` enum `Ttml(XmlSubtitleSampleEntry)` / `WebVtt(WvttSampleEntry)`, re-exported from `ir` and `pipeline`). `Fmp4Demux` fills it from the `stpp`/`wvtt` entry whole (namespace, `vttC` header block, trailing boxes), and `build_init_segment` and every packager built on it now re-emit the track: the entry verbatim, an `sthd` (`stpp`/`subt`) or `nmhd` (`wvtt`/`text`) media header kept first in `minf` (ISO/IEC 14496-12 §6.2.3), handler `subt`/`text`. `CodecConfig::is_muxable_in_bmff()` is now true for a subtitle track that has a sample entry; one without (`sample_entry: None`, e.g. a TS DVB/Teletext subtitle) is still rejected with `Error::UnmuxableSubtitleTrack`. (DASH/Smooth manifest packagers write subtitle tracks since #1243, see "Added (subtitles in manifests, #1243)" below; only a track with no ISOBMFF sample entry is still `UnsupportedCodec`.) Migrate patterns `CodecConfig::Subtitle { format }` to `{ format, .. }`. Tests: `tests/subtitle_remux.rs` (real ffmpeg `stpp` CMAF round trip, `wvtt` spec vector, entry-less rejection).

### Fixed (TS demux, #1186)

- **E-AC-3 dependent substreams join their access unit across PES boundaries.** A dependent substream (`strmtyp == 1`) that began a PES used to be emitted as a separate sample; when the programme has dependent substreams (7.1 / Atmos), the final access unit of each PES is now held back until the next PES shows whether a dependent frame follows (ETSI TS 102 366 §E.1.3.1.2: dependent substreams follow their independent substream), and released at the next PES or by `finish()`. Programmes without dependent substreams are untouched (nothing is held). A dependent-frame prefix no longer counts as an access unit commencing, so it cannot move the timeline anchor.
- **E-AC-3 config recovery waits for a complete access unit.** The `dec3` was built from the first independent frame found, so a PES ending right after it produced a config without the dependent substreams (7.1 signalled as 5.1). The probe now resolves only once the first access unit is provably complete (the next independent frame has been seen), joining PES payloads up to 16 syncframes, and at end of input accepts whatever the access unit holds. A leading dependent frame is skipped. Tests: `ts_demux::tests::eac3_*` (independent frames from the committed Dolby capture plus a spec-built dependent frame; a real capture with dependent substreams was found later and is covered by #1255, `tests/eac3_real_dependent_substreams.rs`), `tests/eac3_real_capture.rs` (committed captures and the local archive pinned to the pre-change output).
- **PPS `A -> B -> A` is re-reported (follow-up of #1166).** PPS tracking is keyed by `pic_parameter_set_id` (H.264 §7.3.2.2 / H.265 §7.3.2.3.1): re-sending an id with identical bytes is silent however ids interleave (the #1166 rotation), while an id announced with different bytes is a `TrackUpdated` at every switch; the old "never seen before" test missed the return to an already-seen set. Tests: `ts_demux::tests::pps_a_b_a_on_one_id_is_reported_at_every_switch`, `tests/pps_real_capture.rs` (real captures stay at zero updates). The #1166 rotation tests now rotate real distinct ids (their synthetic "rotation" reused one id with different bytes, which is a replacement per the spec).

### Fixed (no_std builds, #1181)

- `--features cenc` and `--features sample-aes` now build for bare-metal (`thumbv7em-none-eabi`): `cenc_decrypt` and `sample_aes` were missing `alloc` imports (`ToString`, `format!`) that only the `std` prelude supplied. CI now builds these optional features on the no_std target.

### Changed (#982)

- `cenc_decrypt`'s private box-navigation copies (`find_box`, `iter_child_boxes`, `iter_top_boxes`, `descend`) are replaced by shared `box_types` helpers (`child_boxes`, `find_child_box`, `descend_boxes`) built on `box_slices`. Behaviour is identical on every real fixture (pinned by an agreement test); the shared helpers also read the true container header length, so a `largesize`-form container's children are found where the old hardcoded 8-byte skip missed them.

### Security (secrets and identity handling, #1142)

- `KeyMap` and `CencEncryptor` wipe their content keys when dropped (`zeroize`), and `KeyMap` equality compares keys in constant time (`subtle`). Both dependencies are pulled in by the `cenc` feature only. New `tests/key_hygiene.rs` and `tests/secret_debug_guard.rs`.

### Fixed

- **Over-range version-0 box fields are rejected instead of wrapped (#1129).** `mvhd`/`tkhd`/`mdhd` `creation_time`/`modification_time`/`duration` and `prft` `media_time` above `u32::MAX` now return `Error::FieldOverflow` when `version == 0` (they were written as `value as u32`); `mp4esds` `bufferSizeDB` over 24 bits and `progressive` `stsz` sizes/counts over `u32` likewise. `flv_frame_payloads` (the RTMP payload path) now applies the same 32-bit-millisecond and signed-24-bit `CompositionTime` checks as `FlvMux::package` instead of `as u32`/`as i32`. Tests: `tests/serializer_length_truncation.rs` (also a lexical guard against unchecked `.len() as uN`), `tests/flv.rs::frame_payloads_reject_out_of_range_timestamps`.
- **`trun` with no per-sample fields can no longer drive an unbounded allocation (#1130).** Every entry of such a `trun` is zero bytes wide, so the remaining-bytes bound never limited `sample_count`: four overwritten bytes of `fixtures/mp4/llcmaf/ll_chunked.mp4` made `Fmp4Demux` request a 10 GB `Vec`. `sample_count` is now capped at `MAX_ZERO_WIDTH_TRUN_SAMPLES` (2^20) and `bounded_entry_count` never sizes an up-front allocation from a zero-width count. Found by a hostile-count sweep that is now committed (`tests/hostile_count_sweep.rs`, 21 702 inflated-count parses of every committed MP4 fixture under a 128 MiB live-byte cap) next to the pinned repro (`tests/trun_zero_width_alloc_bound.rs`).
- **ADTS multi-block frames with CRC (#1012).** A frame with `protection_absent == 0` and `number_of_raw_data_blocks_in_frame > 0` now has its `raw_data_block_position[]` table and every `crc_check` word (header-level and per-block, ISO/IEC 13818-7:2004 §6.2 Tables 5-7) stripped; the AAC sample is the concatenated `raw_data_block()` payloads. A self-inconsistent position table degrades to stripping only the header CRC and table instead of rejecting the frame. CRC values are not validated. Layout transcribed in `private/specs-verified/mpeg/transmux/codec/adts-error-check.md`. Single-block and unprotected frames are byte-identical to before.

### Changed
- `AudioSpecificConfig`'s stack-less fallback no longer panics on an unserializable value (it hands the parser an empty buffer); `smooth` tfxd splice propagates the serializer error.

- **BREAKING (#1159): typed track and program ids.** New `TrackId(u32)` and `ProgramNumber(u16)` newtypes (re-exported at the crate root and from `ir`; `new`/`value`, no silent `From`, `Debug`/`Display` render the bare number and serde is `transparent`, so every golden, JSON and manifest is byte-identical). Every public `track_id: u32` is now `TrackId`: `TrackSpec::{track_id, new}`, `Track::track_id()`, `FragmentTrackData`, `DemuxEvent` track fields (`Sample`, `TrackRemoved`, `TrackAbandoned`, `Discontinuity`, `InputDegraded`), the `push(track_id, ..)` of the segmenters, `RtpInputStream`/`RtpTrackInit`, the ISOBMFF box structs (`tkhd`/`tfhd`/`trex`/`mvhd.next_track_id`/`prft.reference_track_id`), `Error::UnmuxableDataTrack`, the Smooth/DASH track descriptors, and `TrackSpec::program_number` (now `Option<ProgramNumber>`, `with_program(ProgramNumber)`). `TrackId::next()` hands out consecutive ids. Migrate with `TrackId::new(n)` / `.value()`.
- Test: `tests/track_id_baseline.rs` demuxes every committed fixture (and every `.test-streams` capture up to 40 MB when present) and compares per-track ids and sample counts with `tests/golden/track_ids.txt`, captured while `track_id` was a bare `u32`.

### Changed (BREAKING)

- **BREAKING (#1159, typed PIDs):** `TrackSpec::source_pid` is `Option<Pid>` and `TrackSpec::with_source` takes a `Pid`; `PcrSample::{pid,new}` and `EventProvenance::pid` are `Pid`. `Debug` of the IR now renders a PID as `Pid(0x0100)` instead of `256` (the `sweep_output_golden` hashes normalise this and are unchanged: the demux output itself is identical). `TsMux` reports `Error::InvalidInput` if a track would be assigned an elementary PID above `0x1FFF`.

### Fixed

- ISOBMFF box sizes past `u32::MAX` use the `size = 1` + 64-bit `largesize` form (ISO/IEC 14496-12 §4.2) instead of silently wrapping (#1147). Every variable-size box writer (sample tables `stts`/`ctts`/`stsc`/`stsz`/`stco`/`co64`/`stss`/`elst`, `stsd` and every sample entry, `hdlr`/`dref`/`url `, `esds`/`avcC`/`hvcC`/`vvcC`, CENC `senc`/`pssh`/`saiz`/`saio`/`schm`/`schi`/`sinf`, `sgpd`/`sbgp`/`subs`, the subtitle entries, `trun`, and the `moov`/`trak`/`mdia`/`minf`/`stbl`/`dinf`/`edts`/`mvex`/`traf`/`moof` containers) now derives its header through one shared helper, and its `serialized_len` counts the extra 8 `largesize` bytes, so the two stay consistent. `OpaqueBox`/`OpaqueChild` switch to `largesize` on their own when their payload no longer fits. Fixed-layout boxes (`mvhd`, `tkhd`, `mdhd`, `vmhd`, `smhd`, `mfhd`, `tfdt`, `prft`, `cslg`, `tenc`, `sidx`) and the brand-list `ftyp`/`styp` and the compact-only sample-entry `OpaqueBox` return a typed `FieldOverflow` error rather than a wrapped size. The typed readers (stsd/dref children, sample-entry config and extra-box scanners, `parse_body` slicing in every typed box) accept the `largesize` form. Output for every real fixture is byte-identical.
- One damaged unit no longer aborts a whole one-shot demux (audit T16, #1144): `PsDemux` resynchronises past a Program Stream pack that fails to parse (via `mpeg_ps::program_stream::scan_packs`; input with no recoverable pack is still an error), `Fmp4Demux` skips a `moof` whose body does not parse, and the batch `RtpDepacketiser` skips a packet with a malformed RTP header, STAP-A, FU-A or AAC AU-header, then carries on with the data after it.

- `WebmDemux` skips a corrupt `Cluster` (resynchronising at the next Cluster ID), `TrackEntry` or (Simple)Block, `Fmp4Demux` skips a `traf` whose `trun` addressing/timing is invalid (committed atomically per `traf`), and `FlvDemux` skips a tag with damaged framing (resynchronising on the next consistent tag chain via StreamID/`DataSize`/following-header checks), a corrupt NAL-length framing, or a corrupt AVC/AAC sequence header; each is reported in `Media::degraded` and the data after it is decoded unchanged. A truncated *final* tag/cluster is still the tail case, not damage. Behaviour change: inputs that used to fail the whole demux on such damage now succeed with `degraded` populated.

### Added

- **BREAKING (listed here with the addition that caused it):** `Media` is now `#[non_exhaustive]`, so a `Media { .. }` struct literal no longer compiles outside the crate; build one with `Media::new(tracks, movie_timescale)` and set the public fields.
- `Media::degraded` (`Vec<InputDegradation>`; `Media` is `#[non_exhaustive]`) and `InputDegradation::MalformedUnit { position }` (the enum is `#[non_exhaustive]`): the skipped unit is reported, never silent. `position` is the byte offset (PS pack, fMP4 box) or the packet index in the stream (batch RTP).

## [0.26.0] - 2026-10-13
### Fixed

- Smooth fragment build and Matroska `CodecPrivate` (avcC/hvcC/av1C) propagate serialize errors instead of panicking via `to_bytes`.

### Changed

- PS demux and TS mux 33-bit wrap arithmetic now delegates to `broadcast_common::clock33` (no behaviour change); added `tests/clock33_guard.rs` lexical tripwire and a PS wrap-straddle test.
### Added
- `StreamingTsMux` (#1024): an incremental `Package` counterpart of `TsMux` for a live feed fed one chunk (even one sample) at a time. It keeps continuity counters, one shared time origin (absolute `Sample::dts`/`pts`) and the PAT/PMT repetition schedule across `package` calls, so the concatenated output is one continuous transport stream; per PID it is byte-identical to a whole-`Media` `TsMux` mux, only the PAT/PMT placement differs. Additive.

## [0.25.6] - 2026-10-13
### Fixed

- Damaged TS input no longer makes `TsDemux`/`StreamingTsDemux` hand a consumer an unserializable codec config (#1171). A garbled access unit could yield an H.264 "SPS" of 85 704 bytes (a plausible NAL header followed by garbage running to the end of the access unit), which became the track's `avcC` and raised `TrackAdded`/`TrackUpdated`; `config.to_bytes()` then panicked with `FieldOverflow` (`sps NALU length` > 65 535, the `u16` length field of ISO/IEC 14496-15 §5.3.3.1.2 / §8.3.3.1.2). H.264 SPS/PPS and HEVC VPS/SPS/PPS are now validated before use: non-empty, at most 65 535 bytes, correct `nal_unit_type` and header bits, RBSP stop bit present, and an SPS must decode to non-zero geometry. An invalid set is ignored (never recorded as current, no `TrackAdded`/`TrackUpdated`) and counted as one `InputDegraded` event. The same validation guards the Program Stream demuxer's in-band SPS/PPS.
- `Ec3SpecificBox::from_syncframes` now returns `Error::InvalidValue` when the independent substreams are not numbered contiguously from 0 (previously it built a `dec3` that `serialize_into` rejects), and the MPEG-H TS probe ignores an `mpegh3daConfig()` longer than the `mhaC` `u16` length field, so every config the TS demuxer emits serializes.

### Added

- `InputDegradation::InvalidParameterSet` (the enum is `#[non_exhaustive]`): an H.264/HEVC parameter-set NAL was rejected as unusable for a decoder configuration and ignored (#1171).

## [0.25.5] - 2026-10-13
### Fixed

- `StreamingTsDemux` no longer raises a `TrackUpdated` per step of a rotating PPS set (H.264 and HEVC) (#1166). PPS change detection compared each arriving NAL against a single "last seen" slot, so an encoder cycling several PPS ids (orf1: three, one per access unit) flipped it on every access unit and re-emitted an identical config 15-17 times per 10 s. A PPS now counts as a change only when its bytes were never seen before on the track (bounded to 64). SPS/VPS are unchanged: any difference from the current set is a change, so an SPS A -> B -> A switch (resolution change and back) still raises one update per switch, as does a same-length different-bytes SPS.

## [0.25.4] - 2026-10-13
### Added

- `TsMux::with_psi_interval_ms(Option<u32>)`, `TsMux::psi_interval_ms()` and `DEFAULT_PSI_INTERVAL_MS` (100): configure the PAT/PMT repetition interval (#1162 R7). `None`/`Some(0)` restores the old write-once-at-start layout.

### Changed

- `TsMux` now **repeats PAT and PMT periodically** (default every 100 ms of media time, between PES runs, continuity counters continuous on the PSI PIDs, PMT content/version unchanged), so a `TsDemux`->`TsMux` file can be joined at any packet-aligned offset (previously a cut such as 1128 bytes in yielded zero tracks) and meets ETSI TR 101 290 1.3/1.5. Elementary-stream packets are byte-identical to before; the only difference is the extra PSI packets. The classic-HLS segmenter (`ts_hls`) is unchanged (PSI at each segment start).

### Added

- `TrackSpec::audio_metadata()` -> `AudioMetadata` (#1162 R1): typed audio-track metadata decoded from the PMT `ES_info` descriptors a TS demux already stores. Carries every `ISO_639_language_descriptor` entry (`AudioLanguage`: language + `AudioType` clean-effects / hearing-impaired / visual-impaired-commentary), the DVB `supplementary_audio_descriptor` (`SupplementaryAudio`: `MixType`, `EditorialClassification`, language; EN 300 468 §6.4.11 Tables 154/155), and a derived `AudioRole` (`Main`/`AudioDescription`/`HearingImpaired`/`Unknown`). Documented heuristic: audio description = `audio_type` 3, editorial 1 or language `qad` (France 2/TF1); hearing impaired = `audio_type` 2 (ORF) or editorial 2; `audio_type` 1 (clean effects) does **not** imply non-main (ServusTV). Reuses `dvb-si`'s descriptor parsers (new `dvb-si` 11.0 dependency, `no_std`+`alloc`); the DASH `@lang` extraction now goes through it instead of its own walker. Real-fixture test on `fixtures/ts/france2.ts` (`fre`/`qad`+editorial 1/`qaa`).
- `CodecConfig::audio_sample_rate()`, `channels_with_lfe()` and `nominal_bitrate()` (#1162 R2). `channels_with_lfe()` adds the AC-3 `lfeon` / E-AC-3 `lfeon` + dependent-substream `chan_loc` channels (a 5.1 AC-3 track: `channel_count` 5, `channels_with_lfe()` 6; `channel_count` is unchanged). `nominal_bitrate()`: AC-3 `bit_rate_code` (Table F.4.1), E-AC-3 `dec3` `data_rate`, MPEG audio first-frame `bitrate_index`, DTS core `ddts` rate; AAC reports the `esds` `avgBitrate` only if the source signalled one (ADTS/ASC carry none). Also `Ac3SpecificBox`/`Ec3SpecificBox::channels_with_lfe`/`nominal_bitrate_kbps` and `MpegAudioFrameHeader::bitrate_bps`. Expected values verified against `ffprobe` on the committed fixtures.

### Changed

- `TsDemux`/`StreamingTsDemux`: an MPEG-1/2 audio track's `esds` now carries `maxBitrate`/`avgBitrate` taken from the first frame header (previously 0).

### Added

- **Video interlace facts** (#1162 R3), new `transmux::interlace` module. Per track: `CodecConfig::video_scan()` / `video_scan(&config)` -> `VideoScan` (`Progressive`, `Paff`, `Mbaff`, `FieldSequence`) from the SPS (`frame_mbs_only_flag`, `mb_adaptive_frame_field_flag`; HEVC `field_seq_flag`). Per sample: `video_picture_facts(&config, &sample.data)` -> `PictureFacts { field_pic, fields, bottom_field_first, pic_struct, source_scan_type }` — `field_pic_flag`/first-field parity from the slice header (a PAFF-paired sample reports `fields == 2` and the first field's parity), plus `pic_struct` (`PicStruct`, H.264 Table D-1 / H.265 Table D.2) and HEVC `source_scan_type` from the picture timing SEI when the stream carries one. The H.264 VUI walk now continues through `nal_hrd`/`vcl_hrd` `hrd_parameters()` to `pic_struct_present_flag`, and the HEVC SPS walk handles inter-RPS prediction (7-61/7-62) so `field_seq_flag` is reachable on every stream (it was discarded before). Facts that the stream does not carry are `None`, never inferred. A free function rather than a `Sample` field to keep the hot IR type untouched. Spec transcriptions: `private/specs-verified/mpeg/transmux/codec/h264-vui-pic-timing.md`, `private/specs-verified/mpeg/transmux/codec/h265-vui-pic-timing.md`.
- **`LiveJoin`** (#1162 R4), new `transmux::live_join` module: a sans-IO state machine fed a video track's samples in decode order that finds the first usable random-access point (`RapKind`: IDR, BLA, CRA, H.264 `recovery_point` SEI with its `recovery_frame_cnt`/`exact_match_flag`/`broken_link_flag`, or the SPS+I fallback) and drops what precedes it (`DropReason`): samples before the point, and *leading pictures* (HEVC RASL by NAL type, otherwise `pts` below the join point). `JoinPolicy::SelfContainedOnly` refuses non-self-contained recovery points (`NotSelfContained`), and `LiveJoin::rejoin()` asks for the next acceptable point after a decoder failure or `Discontinuity`.
- `StreamingTsDemux` rustdoc documents the **chunk-size invariance** invariant (#1162 R5) and the `TrackAdded`/`TrackUpdated`/`Discontinuity` semantics, pinned by `tests/streaming_chunk_invariance.rs` (whole buffer vs 1 B, 7, 187, 188, 189, 1000, 65536 B and 32 fixed-seed random chunkings, identical event sequence and sample hashes over audio+video, discontinuity and track-update captures).

## [0.25.3] - 2026-10-12
### Fixed

- `TsDemux`/`StreamingTsDemux`: field-coded (PAFF) H.264 now yields **one sample per complementary field pair** instead of one per field (#1161). Broadcast PAFF (TF1, M6, Gulli, arte, ...) sends one PES per field; ISO/IEC 14496-15 samples are whole access units, and a per-field sample decodes to half-filled frames. The second field (opposite parity, same `frame_num`, both reference or both non-reference, not an IDR; ITU-T H.264 §3.35-3.37) is merged into the pending first field's sample, which keeps the first field's PTS/DTS (its AUD is dropped, so the sample holds one AUD). An unpaired field, or a second field arriving more than one second after the first (discontinuity), is emitted alone. MBAFF (`field_pic_flag = 0`), progressive and PAFF-free streams are unchanged. The only golden hash that moved is `ts/gulli-opengop.ts`, a real PAFF capture (293 fields -> 147 samples). Verified bit-exact against `ffmpeg` on spec-built TFF/BFF fixtures (`../fixtures/transmux/paff/`).

### Added

- `transmux::slice_header`: bit-exact H.264 slice-header prefix (§7.3.3), PPS prefix (§7.3.2.2) and field-pair classification (`AvcParamSets::classify_au`, `AvcFieldInfo::pairs_with`); `sps::decode_avc_slice_sps` for the SPS fields a slice header needs. Spec transcription: `private/specs-verified/mpeg/transmux/codec/h264-slice-header.md`.

## [0.25.2] - 2026-10-12
### Fixed

- `TsDemux`/`StreamingTsDemux`: audio frames that straddle a PES boundary are no longer dropped, for **MPEG-1/2 audio, ADTS AAC, AC-3, E-AC-3 and DTS core** (#1160). One bounded per-PID carry (at most one frame, <= 16384 bytes) holds the unfinished tail and joins it to the next PES of the same PID; the carried frame keeps the frame-exact cursor position (the PTS of the PES it started in). A carry is accepted only when a valid header follows the completed frame, is cleared on a continuity gap / dropped PES, and a dangling tail at end of stream emits nothing. AC-3/E-AC-3/DTS now resync past a PES that starts mid-frame like MPEG audio/ADTS already did (previously such a PES yielded no frames at all). Codec-config recovery now also works when the first PES starts mid-frame or a header straddles PES boundaries, and the ADTS config re-probe skips the mid-frame bytes of a carried frame (they could read as a bogus header). Verified on a trimmed CC BY 3.0 Sintel AC-3/E-AC-3 stream re-packetised in-test so frames straddle PES, and on the real `m6-single.ts` capture, whose three E-AC-3 tracks gain 4/5/1 -> 7/6/3 samples; the committed `mpeg2_mp2_pes_misaligned.ts` now yields all 39 frames (was ~15). Golden hashes for those two fixtures changed accordingly.

## [0.25.1] - 2026-10-11
### Fixed

- `tkhd`/`mdhd` version-1 parsing reads its 64-bit fields through a checked `be_u64` helper (`BufferTooShort` instead of `try_into().unwrap()`); behaviour identical for valid input.

## [0.25.0] - 2026-10-05

### Security
Fixes for twelve security issues. Upgrade if transmux parses or encrypts untrusted input.

### Fixed
- Reject malformed KLV BER lengths, `esds` descriptor sizes, `sinf` child boxes and `pssh` v1
  bodies with an error instead of panicking.
- Bound sample-table, sample-group and SPS field counts by the input actually present, so a
  malformed file is rejected instead of allocating or looping without limit.
- RTMP chunk reassembly starts a fresh message on every fmt 0/1/2 chunk header instead of
  carrying over bytes from an incomplete previous message.
- `CencEncryptor::encrypt` validates every sample before encrypting any, so a rejected call leaves
  the media and the IV counter untouched, as documented.
- `KeyMap`, `CencEncryptor` and `CencDecryptor` no longer derive `Debug`: a manual impl on each
  now redacts content key bytes (KIDs, which are not secret, still print) and, for
  `CencDecryptor`, summarizes the protected file by length instead of dumping its bytes.
- `progressive_demux`'s `stsc` chunk-run expansion now clamps each entry's chunk range to the
  track's actual chunk count before iterating, instead of iterating the wire `first_chunk` value
  directly (an out-of-range `first_chunk`, up to `u32::MAX`, could cost billions of loop
  iterations per entry).
- `cli::Args` now implements `Debug` by hand: `--key` entries are redacted to their (non-secret)
  KID half instead of being printed as the raw `<KID>:<key>` argument.
- `cli::CliError::BadKey` now carries an already-redacted form of the offending `--key` argument
  (the KID half if it parsed, otherwise just the argument's length) instead of the raw string, so
  neither its `Display` nor its derived `Debug` can print key hex.

- `CencDecryptor` on a progressive protected MP4 now honours `co64` chunk offsets (the duplicated raw-byte stbl expander read only `stco`) (#1141).
- Progressive sample layout (`ProgressiveDemux` and the protected-progressive path of `CencDecryptor`) follows one rule for uniform and per-sample `stsz`: `stsz.sample_count` is authoritative, surplus `stsc`/`stco` capacity (a short last chunk, extra chunks) is tolerated and clamped, and only a shortfall (chunk tables cover fewer samples than `stsz` declares) is an error. `stsc.first_chunk` must now be >= 1 and strictly ascending (ISO/IEC 14496-12 §8.7.4), else `Error::InvalidValue`; the expansion is one forward pass (#1141).
- `frag_offsets`: a final `mdat` cut short by a truncated capture is now clamped
  to the file end as documented (it was dropped because `parse_box` reports a
  truncated box as `BufferTooShort`), so early samples in it resolve instead of
  failing with "outside every mdat". The `mdat` scan also runs once per file
  rather than once per `traf` (`Fmp4Demux`, `CencDecryptor` and the validator
  were O(fragments x boxes)). `cli`: the unsupported-container message no longer
  carries a run of spaces; `webm_demux` no longer has an `unreachable!` in
  library code.
- `read_sei_varint` returns `None` when the running `payloadType`/`payloadSize` total would overflow
  `u32` (a ~16.8 MB run of `0xFF`), instead of panicking in debug builds and wrapping in release
  (#1079, r04-O6).
- `AVCSampleEntry::bare_parse` / `HEVCSampleEntry::bare_parse` report the minimum length they actually
  check (94 bytes) in `BufferTooShort::need`; the HEVC path said 96 (#1079, r04-O8).
- **The batch TS-HLS packager runs in O(samples), not O(segments × samples)**
  (#1081, audit r05-W33). `TsHlsPackager::package` recomputed each segment's
  per-track base DTS — and re-walked the anchor track's prefix — once per
  segment, so a two-hour 60 fps recording at 6 s segments cost roughly 10⁹
  `MediaClock::tick` calls. It now carries a running per-track clock and base
  across the segment loop, so each sample is ticked exactly once. Output is
  unchanged: a golden test pins the exact bytes (segment and playlist FNV-1a
  hashes recorded from `main`'s packager on the same fixture), and a second
  test asserts the literal tick count. A track whose samples a segment's range
  does not cover has its gap folded into the running base *before* that segment
  is muxed, rather than after, so a skipped sample can no longer land in the
  wrong segment.

- **`Repackage` no longer overflows when interleaving tracks whose timescales
  have a huge least common multiple** (#1081, audit r05-W32). The resegmenter
  normalised every track onto the LCM of their `mdhd` timescales to compare
  decode times; three large coprime timescales (all of which `mdhd` may legally
  carry, and which no validator can rule out) make that LCM exceed `u64`, so the
  `a / gcd * b` fold panicked in debug and wrapped in release — stranding a
  track's samples in one segment. The comparison is now an exact rational
  cross-multiply in `u128` (the same approach `LlSegmenter` already used), which
  cannot overflow for any pair of `u32` timescales.

- **Audio tracks at 88.2/96/176.4/192 kHz keep their real sampling rate instead
  of silently wrapping to a wrong one** (#1081, audit r05-W31). An
  `AudioSampleEntry`'s `samplerate` field is 16.16 fixed point, so its integer
  part tops out at 65535 Hz: muxing such a track wrote `192000 << 16` truncated
  to `0xEE000000`, which reads back as 60928 Hz (`96000` becomes
  `0x77000000`, read as 30464 Hz). `build_init_segment` now emits the
  `AudioSampleEntryV1` form the spec requires for these rates — `entry_version
  = 1`, the `samplerate` placeholder, a `SamplingRateBox` (`srat`) carrying the
  true rate, and an `stsd` version of 1 (ISO/IEC 14496-12:2015 §12.2.3.1 and
  §12.2.3.2 as amended by Amd 1:2017) — and the demux path reads `srat` in
  preference to the 16.16 field. Rates that fit the field are unchanged (still
  the version-0 form, no `srat`). Verified end-to-end: our own muxer's output
  is parsed back by MP4Box (which reads the sample entry's rate, 192000, and
  reports 60928 without the fix) and ffprobe, and its decoded PCM is
  md5-identical to the ffmpeg-made source (`../fixtures/transmux/audio_srat/`).

- **A parsed audio sample entry re-serializes byte-identically** (#1081, audit
  r05-W31). The writer re-derived `entry_version` as 0-or-1 and zeroed the two
  fixed regions it did not model, so a QuickTime sound description lost its
  `compression_ID` (QuickTime's VBR marker is `-2`, `ff fe`) and a QuickTime
  **v2** entry (`entry_version = 2`) was silently rewritten as v0. The version
  and both regions (`reserved_1`, `compression_id_and_packet_size`) are now
  parsed and written back verbatim.

- **`TsMux` emits a conformant access unit per video sample and never silently
  truncates a PES, and its PCR is anchored to a stream that can carry it**
  (#1080, audit r05-W17/W19/W20).
  - Every AVC/HEVC access unit now begins with an access unit delimiter
    (`00 00 00 01 09 F0` / `00 00 00 01 46 01 50`) when the sample does not
    already carry one — ITU-T H.222.0 §2.14.1 / §2.17.1 make one mandatory, and
    an IR sample from fMP4/MKV/FLV/RTMP never has one. A stream that already
    carries an AUD does not get a second.
  - A non-video PES longer than 65535 bytes is now an error rather than a
    clamped `PES_packet_length` over a longer payload (which every demuxer would
    truncate); §2.4.3.7 permits the unbounded `0` form for video only.
  - The PCR no longer falls back to a sparse PES-carried `Data` PID (DVB
    subtitles/teletext, whose PES packets arrive seconds apart, far past the
    §2.4.2.2 100 ms bound): audio is preferred, and where even the chosen PID
    leaves a gap, PCR-only adaptation packets hold the interval within 40 ms
    (TR 101 290 indicator 2.3). A PCR-only packet carries no payload, so it
    repeats the PID's continuity counter rather than advancing it (§2.4.3.3).
- **`validate` no longer reports phantom or missing CMAF problems** (#1080,
  audit r05-W30). The `mdat` bounds check now resolves *every* `trun` range
  (including one that omits `data_offset`, which continues from its predecessor)
  and reports `media.mdat.overlap` for ranges that claim the same bytes; a
  multi-fragment media segment is compared against its *last* fragment's decode
  end instead of its first, so it no longer raises a false
  `track.tfdt.discontinuity`; cross-segment continuity pairs fragments by
  `tfhd.track_id` rather than by position; a `tfhd` naming a track the init
  segment does not declare is reported; and `media.sample.zero-duration` is
  raised once per fragment with a count, not once per sample.
- **LL-HLS parts and LL-DASH chunks carry every track, and stay within the part
  target** (#1080, audit r05-W27). A regular part/chunk drained only the anchor
  (video) track and left all audio for the segment's final part, so a client
  playing at the live edge had video with no audio until the segment closed.
  Every track now contributes the samples whose decode span falls inside the
  part/chunk's span, and a part stops *before* the sample that would take it
  past `PART-TARGET` (RFC 8216bis §4.4.4.9 bounds a part duration above by the
  part target), instead of rounding every part up by one anchor sample.
- **DASH groups Representations by language and codec, and the CLI honours
  `--segment-duration`** (#1080, audit r05-W28/W29). One `AdaptationSet` per
  (kind, `@lang`, codec family) — ISO/IEC 23009-1 §5.3.3 makes the members of a
  set switchable encodings of the same content, and a single set for every
  language put an ABR client in a position to switch between `eng` and `fra`, or
  between AAC and AC-3, on a bandwidth change. The `hls`/`dash` outputs are now
  genuinely segmented at `--segment-duration` (a DASH media segment is
  `styp`+`moof`+`mdat` with no `moov`, which §6.3.4.2 forbids there), the CMAF
  HLS playlist lists one segment per slice with an `#EXT-X-MAP` and an `init.mp4`
  beside it, and `detect_container` handles M2TS (192-byte stride) and
  mid-packet captures.
- **`moof`/`traf` children the crate does not model are preserved, and a `traf`
  with no `trun` parses** (#1080, audit r05-W11). §6.2.3's `traf` table lists
  `sbgp`/`sgpd`/`subs`/`saiz`/`saio`/`meta` besides `tfhd`/`trun`/`tfdt`; only
  the last three were modelled, so a parse → serialize — and in particular
  `protect_media_segment`, which re-serializes any `moof` it touches — silently
  dropped roll-recovery and sample-encryption-group signalling (`sgpd`/`sbgp`
  `seig`), `subs`, `sdtp` and an existing `senc`/`saiz`/`saio` from a segment
  that merely had a track encrypted. `TrackFragmentBox`/`MovieFragmentBox` now
  record their children's wire order and carry every unmodelled child verbatim,
  so a parsed box round-trips byte-for-byte. Separately, a `traf` with zero
  `trun`s is **legal** — §8.8.3/§8.8.8 require none, and `tfhd`'s
  `duration-is-empty` flag (`0x010000`) exists to declare a track with no
  samples in this fragment — but was rejected with "traf missing trun", which
  failed the whole `moof` and with it `Fmp4Demux`, `cenc_decrypt` and
  `protect_media_segment`. A `traf` with a `tfhd` and **zero or more** `trun`s
  now parses. A `moof` with zero `traf`s is still rejected ("moof missing
  traf"), and so is a `traf` with no `tfhd`: those name no track, so there is
  nothing for a caller to resolve. See `### Changed (breaking)` above for the
  new fields and constructors.
- **`Fmp4Demux` tolerates a truncated final box and queues every pending
  `moof`** (#1080, audit r05-W26). `parse_box` on the cut-short tail of a live
  capture or an interrupted recording failed the *whole* demux, so a
  mostly-complete file could not be read at all; the demuxer now treats a
  short tail as the end of the data (its lenient-but-loud contract, the same
  rule `ProgressiveDemux` and the TS demuxers follow) and anything else as a
  real framing error. Separately, a single pending-`moof` slot meant that a
  `moof`, `moof`, `mdat` run — legal per §8.8.4, and what a multi-track CMF2
  segment writes — overwrote the first fragment and silently dropped its
  samples; the pending fragments are now a queue, resolved in order by the
  `mdat` that follows them.
- **`ProgressiveMux` interleaves the `mdat` and promotes a too-large duration
  to a version-1 header** (#1080, audit r05-W24/W25). Every track's samples used
  to be concatenated into a *single* chunk, so the `mdat` held all of track 1
  then all of track 2: starting playback needs the first video *and* the first
  audio sample, which sat roughly the whole video track apart, so `faststart`
  bought nothing for a client that can only read strictly forward. Each track
  is now cut into ~0.5 s chunks and the chunks are merged in start-time order
  (`stsc`/`stco` describe the resulting runs). The merge honours each track's
  own sample order: a `Media` whose decode time steps backwards partway (a TS
  discontinuity, a spliced stream) is legal input, and a flat sort keyed on
  `(start tick, track, sample)` reordered such a track's chunks and rejected it
  with `InvalidInput`; the tracks are now merged head-by-head, so the tick only
  decides the cross-track interleave. Separately, `mvhd`/`tkhd`/`mdhd`
  were always written at version 0, whose `duration` is 32 bits, while
  `set_track_durations` computed 64-bit values — so a duration past `u32::MAX`
  was truncated by the v0 serializer (a 10 MHz track, e.g. a
  [`smooth_parse`](crate::smooth_parse)-sourced timeline, wrapped after 7.2
  minutes; 90 kHz after 13.2 hours), and players reported a wrong length and
  sought wrongly. Each header is now promoted to version 1 when its own
  duration does not fit version 0 (ISO/IEC 14496-12:2015 §8.2.2.2, §8.3.2.2,
  §8.4.2.2). Both changes are verified against ffmpeg's demuxer as well as
  in-crate.
- **`MkvMux` starts a new `Cluster` when a block's relative timestamp would
  leave the signed 16-bit range, and rebases a negative `Cluster` base**
  (#1080, audit r05-W23). A `SimpleBlock` timestamp is a `signed int(16)`
  relative to the `Cluster` timestamp (RFC 9559 §12), but a `Cluster` was only
  split on a *forward* span: a backward step — a TS splice or signalled
  discontinuity, a timestamp wrap, or a large B-frame reorder across a keyframe
  — kept it inside the same `Cluster`, where `debug_assert!` panicked in debug
  builds and the `as i16` cast wrapped in release, putting blocks at arbitrary
  times. The split rule now also fires when `rel` would leave
  `[i16::MIN, i16::MAX]` in either direction. Separately, the base was written
  as `cluster_start.max(0)` while the blocks stayed relative to the *negative*
  `cluster_start` (a `Cluster` `Timestamp` is unsigned, RFC 9559 §13), so every
  block of a `Cluster` whose first PTS was negative — the ordinary result of
  B-frame composition — came out shifted by `-cluster_start` ms. The base and
  the blocks are now measured from the same value. Verified with ffmpeg's own
  Matroska demuxer (`ffprobe -v error` silent on this crate's output) as well
  as in-crate.
- **`tfhd`/`trun` presence bits are derived from their values, and a `tfhd` with
  both base rules is rejected** (#1080, audit r05-W16). Field presence in
  `tfhd`/`trun` is flag-driven (ISO/IEC 14496-12:2015 §8.8.7.1/§8.8.8.1) while
  the values live in `Option`s, and the serializers used the *stored* flags with
  `unwrap_or(0)` — so a builder that set a presence bit without the value wrote
  a `0` (a `base_data_offset` of 0 pointing at the start of the file rather than
  the fragment; a `sample_description_index` of 0 where §8.8.7.1 defines 1 as the
  first entry), and a builder that set the value without the bit silently
  dropped it (a `trun.data_offset` lost, so the samples resolved against the traf
  base instead of where the caller pointed them). The written flags are now
  computed from the values by `TrackFragmentHeaderBox::effective_flags` /
  `TrackFragmentRunBox::effective_flags`; every non-presence bit is kept from
  `flags`. A `trun` sample list that carries a per-sample field on some samples
  and not others is `Error::InvalidInput` — a record is fixed-width, so the field
  is either there for every sample or for none, and neither dropping the supplied
  values nor writing `0` for the gaps is acceptable. A `tfhd` that would carry
  both `default-base-is-moof` and an explicit `base_data_offset` is now
  **accepted and preserved**: §8.8.7.1 has `default-base-is-moof` ignored when
  base-data-offset-present is 1, so such a box is
  well-formed (merely redundant) and a parser must be liberal — it parses and
  re-serialises byte-identically rather than being rejected. A `trun`'s
  `version` is also derived: any negative
  `sample_composition_time_offset` forces version 1 (§8.8.8.2 makes the field
  signed there), so a negative offset can never be written under version 0 where
  a reader would take it as a huge positive value. The offset is modelled as
  `i64` (`TrunSample::sample_composition_time_offset`,
  `frag_offsets::FragmentSampleRange::composition_offset`), because version 0's
  field is *unsigned*: a legal v0 offset of `0x8000_0001` used to wrap negative
  and be re-serialized as version 1, changing both the bytes and the meaning. A
  negative offset still selects version 1, and one that fits neither field is
  `Error::InvalidInput` rather than a wrap. A zero-sample `trun` keeps
  its own flag bits across a round trip (they describe the records it would
  carry).
- **`sgpd` version 2 round-trips, and a `roll` entry wider than two bytes stays
  opaque** (#1080, audit r05-W15). Version 2 of the Sample Group Description Box
  replaces `default_length` with `default_sample_description_index`
  (ISO/IEC 14496-12:2015 §8.9.3.2) — the same 4 bytes in the same position. The
  parser skipped the field and the serializer wrote it only for `version == 1`
  while keeping `version = 2`, so a parsed v2 box re-serialized 4 bytes short of
  its own syntax and every reader took `entry_count` from the wrong offset.
  `SampleGroupDescriptionBox` gains a `default_sample_description_index:
  Option<u32>` field, written for v2 (and required there — `None` is
  `Error::InvalidInput` rather than a guessed value). Separately, a `roll`
  description is exactly the 2-byte `roll_distance` (§10.6.1); a box whose
  `default_length`/`description_length` was larger was parsed down to those 2
  bytes and re-serialized 2 bytes wide, shrinking the whole entry list. Such an
  entry is kept opaque and byte-exact. (The `subs` v0 `subsample_size` and
  `subsample_count` truncations this warning also named were already fixed under
  #1129.)
- **Init-segment containers keep the child order the file used** (#1080, audit
  r05-W12). Each container serialized its typed children first and every opaque
  one after, so a file whose children did not already match that shape was
  reordered by a parse → serialize — breaking the "every other byte round-trips
  unchanged" claim of `protect_init_segment`. A subtitle track's `sthd` (and a
  data track's `nmhd`), which §6.2.3 places *first* in `minf`, moved after
  `stbl` where strict readers (older Android MediaExtractor, some STBs) reject
  it, and a `moov`'s `pssh` moved after the `trak`s. Each container now carries
  a `ChildOrder` recording the wire sequence, so a parsed container
  round-trips byte-exactly and a rewrite (`protect_init_segment`,
  `ProgressiveMux`) preserves the file's own layout. See
  `### Changed (breaking)` above for the fields and constructors.
- **An init-segment container's children are framed exactly: a `largesize`
  child keeps its siblings, a truncated child is an error, and a declared table
  count the body cannot hold is rejected** (#1080, audit r05-W13). Every
  container loop in `init_segment` read the four-byte `size` itself, clamped
  with `size.min(remaining)` and `break`ed on `size < 8`, so: a child written
  with 64-bit `largesize` (`size == 1`, §4.2) took itself *and every sibling
  after it* out of the parse (a conformant `moov` came back missing its
  `trak`s); a child whose declared size ran past its container was silently
  shortened, so a truncated file parsed "successfully"; and trailing bytes too
  short to hold a header were ignored. One shared `walk_children` now drives
  every container (and `stbl`), using the crate's `parse_box` so `largesize`
  and `usertype` are handled and a declared size past the buffer is
  `Error::BufferTooShort`; a container's own `Parse` locates its body through
  its real header length rather than assuming 8 bytes, so a container written
  in the `largesize` form parses correctly. Separately, `stsc`, `stco`/`co64`,
  `stss`, `stsz` (per-sample form) and `stsd` used to `break` out of their entry
  loops when the bytes ran out and still return `Ok`, so a truncated sample
  table parsed to *fewer* entries than its own `entry_count` declared and the
  tables then silently disagreed with each other; a count the body cannot hold
  is now `Error::BufferTooShort` (`check_entry_count`). A `size == 0` child
  ("extends to the end of the enclosing container", §4.2) is preserved in that
  exact form rather than rewritten with an explicit size. Trailing bytes
  shorter than a child header inside a `moov` are a hard error, matching every
  other container in `init_segment`; `tests/init_segment_sweep.rs` documents
  the policy against the TS/Matroska demuxers, which stop at a short tail
  instead because a live capture legitimately ends mid-packet while a container
  states its own length.
- **A `uuid` child box keeps its 16-byte `usertype` through a parse →
  serialize** (#1080, audit item 1). `parse_box`'s body begins after the *whole*
  header, so the `usertype` of a `uuid` box (ISO/IEC 14496-12:2015 §4.2) was not
  part of it — and every container stores an opaque child's body verbatim. A
  `uuid` child therefore came back 16 bytes shorter than the original and
  shifted, with its extended type replaced by the first eight payload bytes:
  a PlayReady/ISMV `moov`/`trak` uuid, or a Smooth `tfxd`/`tfrf` in a `traf`.
  An opaque child now carries the payload after `size`/`type` with the
  `usertype` included, and remembers whether the wire used the compact or the
  `size == 1` + 64-bit `largesize` header form (§4.2) so that form is
  re-emitted. A child written in the compact form round-trips byte-identically;
  one written with `largesize` also does, because the 8 `largesize` bytes are
  *excluded* from the stored payload (the serializer writes its own). Fixtures:
  `../fixtures/transmux/mp4/uuid_boxes/` (real ffmpeg output with real `uuid`
  children spliced in — see its README for the generator and the `mp4dump`
  verification), consumed by `tests/uuid_child_roundtrip.rs`.
- **`protect_media_segment` counts a `moof`'s opaque children, refuses a `traf`
  that already carries `senc`/`saiz`/`saio`, and checks its `data_offset`
  shift** (#1080, audit items 2/3). The rebuilt `moof`'s length was
  `header + mfhd + Σ traf`, so any `moof` with a moof-level opaque child
  (`meta`, `pssh`, a `uuid`) under-counted by exactly those bytes and failed the
  consistency check at the end — such a segment could not be protected at all.
  The length and the `saio` running offset are now computed in the same wire
  order the serializer emits. A `traf` that already carries
  `senc`/`saiz`/`saio` (preserved as opaque children) is `Error::InvalidInput`
  rather than being given a second set, since ISO/IEC 23001-7 §12.3 defines one
  `senc` per `traf` — but `senc` is CENC by definition while `saiz`/`saio` are
  generic auxiliary-information boxes other schemes use, so only a pair whose
  `aux_info_type` names a CENC scheme (or is absent, which §8.7.8.2 defines as
  `cenc`) is refused; a differently-typed pair is left in place. The
  `trun.data_offset += delta` shift is a checked `i32` conversion returning
  `Error::InvalidInput` instead of a wrapping add.
  Verified end-to-end against Bento4 `mp4decrypt` and this crate's own
  `CencDecryptor` (`tests/cenc_mux.rs`).
- **`Fmp4Demux` tolerates exactly one thing: a truncated tail** (#1080, audit
  item 4). The fragment walk treated *any* `parse_box` failure as end-of-data,
  so a mid-file `BoxSizeUnderflow` (a declared size of 2..7, or a bad
  `largesize`) silently truncated the demux at the first corrupt box — every
  later fragment vanished with no error. Only a "does not fit the bytes present"
  error on the tail (a declared size past the end of the data, which is how a
  live capture or an interrupted recording ends) ends the walk; anything else
  propagates. That now covers all three variants `parse_box` reports for it —
  a body past the end, a `uuid` usertype cut short, and a `largesize` field cut
  short — since a file cut inside a trailing `uuid` box's header is the same
  truncation as one cut inside a normal box body.
- **A `vp09`/`av01` sample entry keeps its other children (`pasp`, `btrt`,
  `colr`, …)** (#1080, audit item 9). `Vp9SampleEntry`/`Av1SampleEntry` modelled
  only their config box, so a parse → serialize dropped 46 bytes of every real
  ffmpeg AV1/VP9 file — caught by the new sweep over every committed init
  segment (`tests/init_segment_sweep.rs`, 63 files) rather than by the two
  fixtures W12 checked. Both now carry `children: Vec<SampleEntryChild>`
  recording the entry's child wire order: emitting the config box first
  unconditionally reordered an entry whose `pasp` preceded it, the walk
  `break`ed on a child with `size < 8` (dropping every sibling after it), and a
  truncated child was kept with a size field longer than its bytes — it now
  comes from the same `walk_children`/`parse_box` pair every container uses and
  reports `Error::BufferTooShort`.
- **`MkvMux` writes monotonic `CueTime`s and errors instead of clamping a block
  time** (#1080, audit item 7). A backward timestamp jump opens a new `Cluster`,
  so a later cluster's keyframe can sit at an *earlier* presentation time than
  an earlier one; emitting it left the `Cues` index unsorted and defeated a
  player's binary search. Every keyframe still gets a cue — one whose time would
  step backwards is emitted at the previous cue's time rather than dropped, so
  its cluster stays reachable by seeking (RFC 9559 §20 requires the sort, not
  uniqueness). The cluster builder also returned a silently `clamp`ed block
  timestamp in release builds (a `debug_assert` does nothing there), writing the
  block at an arbitrary instant; an out-of-range relative timestamp is now
  `Error::InvalidInput`, and the builder returns `Result`.
- **Fragment sample ranges are bounded to an `mdat` payload and to the file
  length** (#1080, audit r05-W7 follow-up). A `trun` could previously name any
  offset in the file, so a hostile fragment read `moov`/`moof` bytes as sample
  data and returned `Ok`; many runs aimed at the same offset could also amplify
  work without bound. Each range must now lie inside some `mdat` payload, the
  total bytes handed out is capped at the file length, and `tfdt`/dts/pts
  arithmetic is checked (an over-range `tfdt` or a dp overflowing addition is
  `InvalidInput` rather than a wrap).
- **`CencDecryptor`'s second `decrypt` pass no longer `expect`s its lookups, and
  `assert_ctr_ranges_disjoint` skips zero-block samples** (#1080, audit r05-W5/W3
  follow-ups). The decrypt pass re-resolved the track record and content key with
  `.expect("pass 1 proved ...")`; those cannot fire today, but a panic on a path
  driven by untrusted input is not acceptable, so they now return the same
  `InvalidInput` errors pass 1 would, plus a sample-count recheck. A `cenc`
  sample that protects no whole block consumes no keystream and is skipped
  rather than given a degenerate zero-width counter range.
- **H.264/E-AC-3 Sample-AES verified against independent oracle fixtures, and
  the wrong transcription/claim corrected** (#1080, audit r05-W1/W2). The
  repo's own `private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §3.4 contradicted §11 on H.264 CBC
  chaining, and `sample_aes/README.md` claimed the E-AC-3 IV was carried across
  syncframes. `transmux/../fixtures/transmux/ORACLES.md` now pins both with three
  independent implementations (a pycryptodome reference, Bento4 `mp4hls`, and
  ffmpeg's decryptor): H.264 chains across a NAL's encrypted blocks with the IV
  reset per NAL; E-AC-3 resets the IV at every syncframe. See the two
  `### Changed (breaking)` entries above for the resulting code changes.
  `tests/sample_aes_h264_oracle.rs` consumes the H.264 fixtures and
  `sample_aes::tests::eac3_reset_per_syncframe_matches_oracle` the E-AC-3 ones.
- **`cenc::SampleEncryptionBox::parse_body` rejects `senc` flag `0x000001`**
  (#1080, audit r05-W9). That flag (PIFF 1.1 / ISO/IEC 23001-7:2012 v0) inserts
  a 20-byte `AlgorithmID(24) IV_size(8) KID(128)` triple before `sample_count`
  to override the `TrackEncryptionBox`. The parser read such a box as if the
  flag were clear, consuming the override bytes as the count and the first
  entries — garbage IVs, or a spurious length error. It is now
  `Error::UnsupportedFeature` (this crate decrypts with the track-wide `tenc`
  only). The `senc` subsample-count and `saio` v0 offset truncations this
  warning also named were already fixed under #1129 (`FieldOverflow`).
- **Fragment addressing (§8.8.7/§8.8.8) is one shared resolver, and both
  `CencDecryptor::demux` and `Fmp4Demux` use it** (#1080, audit r05-W7). Both
  read every run as `moof_off + trun.data_offset`, so `tfhd.base_data_offset`
  (explicit-base files, e.g. some PIFF/Smooth-derived CMAF) was ignored, a
  `trun` with no `data_offset` sliced bytes from the start of the `moof`, and a
  later run's `data_offset` was measured from the previous run's end instead of
  the traf base — any of which CTR then "decrypted" to garbage and returned
  `Ok`. `transmux::frag_offsets::sample_ranges` now resolves the base
  (`tfhd.base_data_offset` when present, else the `moof` start under
  `default-base-is-moof`, else the running `moof` start / end of the preceding
  fragment's data), makes a `trun`'s `data_offset` relative to that **traf
  base** (never the previous run's end), continues a run with no `data_offset`
  after the previous run, and bounds every sample range to an `mdat` payload
  with a total cap of the file length. Verified against all nine
  `../fixtures/transmux/cenc_frag_layouts/enc_*.mp4` (three base rules × explicit /
  implicit multi-trun) for **both** the video and the audio traf
  (`all_layouts_decrypt_to_clear_video_samples`, `all_layouts_decrypt_audio_to_clear`),
  and against the clear variants
  (`tests/fmp4_frag_layouts.rs::all_clear_layouts_demux_identically`). The
  omit-tfhd-offset rule has no independent decryptor (see the fixture README).
- **`CencDecryptor`'s `Decrypt::decrypt` is now atomic across the whole `Media`**
  (#1080, audit r05-W5). It decrypted each track as it walked, so a missing
  content key on track 2, a sample-count mismatch, or a malformed subsample map
  on sample `k` returned `Err` *after* track 1 (or samples `0..k`) had already
  been decrypted in place — the caller could not tell which samples were now
  plaintext, and under AES-CTR a retry XORs those samples back to ciphertext.
  Every track is now validated in full (record match, `tenc`, key, sample count,
  and each sample's content-dependent preconditions) in a first pass that
  mutates nothing; a rejected call leaves `media` byte-identical.
- **`CencDecryptor::demux` skips a protected track whose original format is not
  AVC instead of failing the whole file, and reports it** (#1080, audit r05-W6).
  A typical CENC asset is `encv`+`enca`; the old code `return Err`ed on the first
  non-`avc1` protected track, so such a file — and any protected HEVC file —
  could not be demuxed at all. The AVC track is still reconstructed, and a
  `Media` narrowed to a skipped track still fails clearly in `decrypt`. The skip
  is recorded in `Media::skipped` (the dropped track's original-format FourCC
  and the reason) — including an **unprotected** track sitting next to a
  protected one, which was previously dropped with no record at all.
- **`StreamingTsDemux` drops, rather than delivers, an access unit whose
  reassembly spanned a continuity-counter gap, and discards legal §2.4.3.3
  duplicate packets before reassembly** (#1080, audit r04-W49). The demux
  already *reported* a CC gap but then handed the truncated access unit on: the
  IR cannot tell a complete PES from one missing 184-byte payloads, so every
  downstream muxer wrote the corruption out (a `payload_unit_start` clears the
  mark, because it begins a new, intact unit). Legal duplicates — a repeat
  with the same `continuity_counter` and identical bytes bar the PCR field —
  were likewise detected only for the CC check and then fed to the reassembler
  anyway, duplicating that packet's payload into the access unit under
  construction; they are now skipped. The duplicate comparison covers the
  whole packet (not just `pkt.payload`, which excludes a legally re-encoded
  adaptation field) via the shared `broadcast_common::ts_dup` helper, and a
  PID's continuity baseline is reset when its track is removed, so a re-added
  PID is not judged against the pre-removal sequence. A unit is damaged by
  exactly two things — a CC gap on one of its *own* packets, or a bounded PES
  arriving short of its declared length — and never by a
  `discontinuity_indicator` alone, which would drop the intact last unit of the
  old segment at every seam. **Visible behaviour change:** a stream with genuine
  CC gaps now yields fewer samples than before — the damaged ones are gone
  rather than corrupt — and an unbounded (video) unit ended by a counter jump is
  still delivered, so a genuinely truncated tail can pass through; H.222.0
  offers no length to distinguish the two.
- **`StreamingTsDemux` interpolates a PES packet that carries no PTS/DTS
  instead of reusing the previous access unit's stamps** (#1080, audit r04-W48).
  `PTS_DTS_flags == '00'` is legal (ISO/IEC 13818-1 §2.4.3.7) and the stamps
  are only required periodically, so a video PID's access units routinely
  alternate stamped/unstamped. Both were given the same `(pts, dts)`, so the
  one-behind duration rule gave the earlier one `duration = 0` and the next
  stamped access unit absorbed the whole gap — zero-duration samples plus one
  long one, which breaks playback cadence and trick modes. Each unstamped
  access unit now continues the timeline by the measured frame period (the
  span between the last two stamped access units, divided by the access units
  it covered), exactly the T-STD derivation §2.4.2.6 permits. Until a period
  has been measured the previous stamps are still reused, since there is
  nothing to interpolate from.
- **`StreamingTsDemux` rebases the decode timeline at a signalled
  discontinuity** (#1080, audit r04-W50). `discontinuity_indicator`
  (ISO/IEC 13818-1 §2.4.3.5) marks a sample of a *new system time clock* for
  the program — a splice, an encoder switch, a remultiplex — and the new base
  routinely begins *below* the old one. The 33-bit unroll cannot tell that
  from a genuine backward jump within the range, so `dts` went non-monotonic
  and violated the IR's "samples in decode order with a non-decreasing
  absolute dts" invariant. Per §2.4.3.5 the indicator is carried on the
  program's `PCR_PID`, so exactly that program's elementary streams lift their
  timelines — a multi-program multiplex leaves the other services alone. The
  lift is non-negative (a forward splice is never pulled back, so a real gap
  survives), lands one nominal frame period past the last stamp emitted, and
  uses the median of the last five plausible inter-access-unit steps capped at
  one second, so jitter (3754/3753 at 23.976 fps) cannot consume the flag and an
  8-second splice cannot become the frame period. Decode order stays monotonic
  across the seam while the intervals inside each time base are untouched. The
  same trajectory also applies at the final `finish()` flush, where a bounded
  PES short of its declared length is now dropped rather than delivered.
- **`StreamingTsDemux` reports a changed in-band codec config as
  `DemuxEvent::TrackUpdated`, and maps ADTS `channel_configuration` through
  ISO/IEC 14496-3 Table 1.19** (#1080, audit r04-W51, extending W16). Codec
  config recovery was single-shot for the life of the stream, so a mid-stream
  SPS/PPS or AAC-config change (SD↔HD ad break, re-encode, multiplex
  reconfiguration) left the track labelled with the original `avcC`/`hvcC`/
  `esds` and the init segment describing a stream that had stopped being sent.
  An AVC/HEVC/AAC track whose parameter sets or ADTS header actually change now
  re-probes on that access unit and emits `TrackUpdated` with the same
  `track_id` — and emits nothing for an *unchanged* repeat, which encoders send
  routinely (often on every keyframe). Separately, `CodecConfig::Aac`'s
  `channel_count` came from the raw `channel_configuration` field: configuration
  7 is **eight** channels (7.1) and 0 means the mapping is in-band via a
  `program_config_element`, which this crate does not decode, so 7.1 was
  reported as 7 channels and a PCE-signalled stream as 0. The field now maps
  through Table 1.19, with `0` marking "not derivable" rather than a fabricated
  count, matching `flv_stream`'s existing convention.
- **`ts_demux`'s codec-config probes scan only the newest access unit**
  (#1080, audit r04-W47). Every probe but H.264/HEVC re-walked the whole
  accumulated backlog — with byte-by-byte sync scans inside — on *every*
  incoming access unit, so a PID whose config never resolves (garbage payload,
  or an ADTS `sampling_frequency_index` of 13/14) grew toward
  `MAX_PROBE_BACKLOG_BYTES` while re-scanning it each time: O(n²) byte probes
  per PID, ~4 × 10⁹ over a 2 000-access-unit PID, enough to pin a core on a
  hostile PMT. All probes now scan the newest access unit only, and the
  H.264/HEVC probes carry parameter sets seen earlier forward explicitly, since
  an encoder may put SPS and PPS in separate access units. Guarded by a
  complexity test that counts probes at the scan site and asserts they stay
  proportional to the input length.
- **`dash_parse::Mpd::parse` keeps `@duration` and `SegmentTimeline` exclusive in
  both directions.** A child `SegmentTemplate` that declares its own `@duration`
  used to inherit the parent's `SegmentTimeline` unconditionally, so the
  effective template carried both — contradicting §5.3.9.4.4 and silently
  cancelling the child's own `@duration` (#1079).
- **`ps_demux` keeps a decided substream's bytes when its header is unusable.**
  A mid-stream packet with `first_access_unit_pointer == 0` together with a
  non-zero `number_of_frames` (or a pointer past the payload) was skipped even
  after the substream had been identified as AC-3, dropping real audio — and a
  muxer writing pointer 0 on *every* packet never classified at all and produced
  no track. The consistency check now applies only while the substream is
  undecided, and classification falls back to the payload's own start when the
  pointer is 0 (#1079).
- **`ps_demux`'s `first_nal_offset` folds back every leading zero byte**, not just
  one, so a run longer than the 4-byte start code (`00 00 00 00 01`, legal
  padding) no longer shifts every access-unit offset. The splitter's
  slice-equality check that catches such a shift is a returned error rather than
  a `debug_assert!`, so release builds cannot emit mis-stamped samples silently
  (#1079).
- **`klv::UasLocalSet`'s tag-1 Checksum is now the MISB ST 0601 running 16-bit
  sum, not a CRC-16/CCITT** (audit r04-W10). ST 0601 §5.5 specifies "a running
  16-bit sum through the entire LDS packet", §7.1 repeats "Lower 16-bits of
  summation", and the standard's change history records removing the earlier
  "CRC-16" wording because tag 1 "represents a checksum and not a cyclic
  redundancy check" (`checksum_bcc16` replaces the `crc16_ccitt` helper, which
  is removed). Every packet `serialize_with_checksum` emitted carried a
  checksum a conformant receiver rejects, and `verify_checksum` disagreed with
  every real UAS stream — while the crate's own round-trip tests stayed green,
  because both sides shared the wrong algorithm. Now pinned to three published
  third-party packets (sensor-geometry, checksum-only and unknown-tag fixtures
  from the jmisb test suite, each carrying its own expected tag-1 bytes), which
  the old algorithm fails by a wide margin, plus a byte-for-byte
  serialize-against-real-packet check (#1079).
- **`webm_demux::WebmDemux` now unlaces laced blocks instead of rejecting the
  file**, and the block's frames are spaced by a rounded `DefaultDuration`
  rather than a truncated one (audit r04-W40). Lacing is how one Matroska block carries several
  frames of a track, and mkvmerge — the most common Matroska muxer — laces
  audio by default, so "lacing is not supported" made every ordinary
  mkvmerge-muxed MKV/WebM fail outright. All three encodings of RFC 9559 §12
  (Xiph, EBML and fixed-size) are now decoded, and each frame becomes its own
  sample timed from the block's timestamp at the track's frame cadence: frame
  `i` of a block starts `i` frame durations after the block's own time, where
  the duration is `DefaultDuration` when the TrackEntry declares one (converted
  from nanoseconds with rounding, not by truncating to whole milliseconds first)
  and is otherwise derived from the interval to the next block. Matroska times the
  *block*, not the frames inside it, so giving every frame of a laced block the
  block's single timestamp would leave all but the last with duration 0; a
  declared lace size that overruns the payload, an EBML size that goes negative,
  a zero-length frame, and a fixed-laced payload that is not a whole multiple of
  the frame count are each `Err` rather than a silent truncation. A laced block
  may carry at most the format's 256 frames (the count byte is `FrameCount - 1`,
  RFC 9559 §12), and a frame declared with zero length is rejected rather than
  emitted as an empty sample (#1079).
- **`ps_demux::PsDemux` demultiplexes `private_stream_1` substreams** (audit
  r04-W19). A 0xBD PES is a container: it multiplexes independent substreams
  (AC-3, DTS, LPCM, subpictures), told apart by the `substream_id` byte at the
  front of each payload's substream header. Elementary streams are now keyed by
  `(stream_id, substream_id)`. A substream is classified from the syncword at
  its header's `first_access_unit_pointer`, not at the payload's first byte, so
  a stream whose first packet resumes a frame an earlier packet opened is still
  carried (its leading partial-frame tail is dropped, since no syncword scan can
  start mid-frame); the DTS (`0x88..=0x8F`), LPCM (`0xA0..=0xA7`) and
  subpicture (`0x20..=0x3F`) substream ids are skipped explicitly. A header
  whose pointer names bytes the packet does not carry is rejected only while the
  substream is still undecided: once it is known, every byte it carries is frame
  data and is kept, so a muxer that writes `first_access_unit_pointer = 0`
  (meaning "no access unit starts here", which legal muxers do write) loses
  nothing and still yields its track — so a VOB
  with two audio languages plus subpictures no longer comes out as one track of
  interleaved, unrelated bytes. Pinned to real fixtures
  `fixtures/ps/ffmpeg-mpeg2video-2xac3.ps` (0x80 and 0x81, each 58 syncframes
  per ffprobe) and `ffmpeg-mpeg2video-2xac3-with-dts.ps` (a DTS substream
  alongside them, which ffprobe reads as a `dts` stream) (#1079).
- **`ps_demux::PsDemux` splits AC-3 frames by each syncframe's declared
  length** (audit r04-W20). The old scanner split at every raw `0x0B77` byte
  pair, but that 16-bit value occurs inside AC-3 payload by chance, so real
  frames were cut in half and each half stamped with a full 1536-sample
  duration — corrupt access units plus A/V drift against the PES stamps. The
  shared `ac3::split_ac3_syncframes` (length-driven from `frmsizecod`,
  ETSI TS 102 366 Table 4.13) is now used (#1079).
- **`ps_demux::PsDemux` splits H.264 access units without requiring an
  access-unit delimiter** (audit r04-W21). An AUD is optional in H.264 and is
  absent from most PS captures, so an AUD-only split left such a stream as a
  single "access unit" spanning the whole file — one sample, one IDR flag. The
  shared `au::AccessUnitSplitter` (which decides a boundary from
  `first_mb_in_slice`, H.264 §7.4.3, as well as from an AUD) is now used.
  Pinned to a new real AUD-free fixture, `fixtures/ps/ffmpeg-h264-noaud.ps`,
  whose 75 pictures all arrive in one PES packet. The access-unit offset walk
  now anchors at the stream's first start code rather than at byte 0, so bytes
  before it no longer make every unit mismatch and lose the whole track, and a
  splitter resource-limit rejection (`AccessUnitSplitter`'s 64 MiB cap) is
  returned as an error instead of being swallowed into "no video track" (#1079).
- **`splice::concat`/`splice_insert` match tracks by `track_id` independently of
  document order** (audit r04-W35). The #992 injectivity fix still took the
  first id match and fell back to the *positional* index when that match was
  already claimed, so with `a` ids `[2, 2, 3]` and `b` ids `[2, 3, 2]` — three
  same-codec, same-timescale audio tracks — `a[1]` and `a[2]` were cross-wired.
  Nothing in the compatibility check can see that (the codecs and timescales
  match), so language tracks were silently swapped. The search now takes the
  first *unclaimed* id match (#1079).
- **`splice::splice_insert` cuts every track at the same absolute instant**
  (audit r04-W36). The video cut is the snapped sample's absolute `dts`, but the
  non-video cut was found by comparing each sample's position past *its own*
  track start against the video-*relative* offset, and by accumulating
  `duration`s from 0. Both differ from the video's instant whenever the tracks
  do not share a start or a track is not gap-free (a late audio join, a
  per-fragment `tfdt` reseed, a dropped run of audio), so the audio cut landed
  at the wrong wall-clock position and A/V desynchronised at the ad boundary.
  `sample_index_at_absolute_dts` now compares the video's absolute cut instant
  against each sample's own absolute `dts` (in `i128`, so a rebased timeline's
  negative decode times sort before the cut rather than wrapping), rescaled into
  the track's timescale with `div_ceil` — flooring the rescale picked a tick
  *before* the video's instant and cut the audio one sample early. The module doc
  already promised every boundary read was absolute (#1079).
- **`ac3::split_ac3_syncframes_resyncing` resynchronises after an unparseable
  frame** (audit r04-W20 review). A splitter that stops at the first frame it
  cannot parse discards the whole remainder of the stream to recover from a
  single corrupt or truncated frame, which is exactly what a real capture
  contains. It also returns each frame's `(start, end)` byte range, because
  after a resync the frames are no longer contiguous from offset 0, so a caller
  reconstructing offsets by summing lengths slices mid-frame. `ps_demux` uses
  both; the plain `split_ac3_syncframes` keeps its stop-at-first-bad behaviour
  (#1079).
- **`dash_parse::Mpd::parse` merges `SegmentTemplate` attributes across the
  `Period` > `AdaptationSet` > `Representation` chain instead of replacing
  whole elements** (audit r04-W11). ISO/IEC 23009-1 §5.3.9.1 makes segment
  information hierarchical, with a lower level overriding only the attributes
  it declares; the standard's own Annex G examples depend on it (G.13 gives
  each `Representation` a `SegmentTemplate` carrying only `@initialization`
  and inherits `@media`/`@timescale`/`@duration`/`@startNumber` from the
  `AdaptationSet`). Previously such a Representation came back with
  `timescale = 1` (the spec default) and no `initialization` or timeline, so
  every segment time and URL was wrong or missing. A `Period`-level
  `SegmentTemplate` was skipped entirely as an opaque element. `@duration` and
  `SegmentTimeline` are mutually exclusive (§5.3.9.4.4), so the effective
  template never carries both: a child that introduces a timeline does not also
  inherit the parent's `@duration`, and a child that declares its own `@duration`
  does not also inherit the parent's `SegmentTimeline` (the direction that was
  missing — the timeline used to be taken from the parent unconditionally, which
  silently cancelled the child's own `@duration`). Covered by a derived
  `fixtures/dash/manifest-inheritance.mpd` (the real ffmpeg fixture
  restructured into the G.12/G.13 shapes; see `fixtures/dash/README.md`), whose
  resolved URLs are checked against the committed segment files (#1079).
- **`dash_parse` resolves `BaseURL` chains and segment URLs** (audit r04-W11).
  `Mpd::try_resolve_segment_url` is the same as `resolve_segment_url` but
  returns `None` for a reference carrying a control character or whitespace.
  `BaseURL` is inherited over the same `MPD` > `Period` > `AdaptationSet` >
  `Representation` chain as segment information (§5.6.5), and several
  `BaseURL` children of one element are *alternates* consulted in order, so the
  first non-empty one is kept — a later `BaseURL` no longer replaces an earlier
  one, and an empty one no longer clears the value. `Mpd`/`Period`/
  `AdaptationSet`/`Representation` each report their own level's value
  (`Mpd::base_url` is new) and `Mpd::base_url_chain`/`Mpd::resolve_segment_url`
  walk the chain, resolving each reference against its parent (new `base_url` module,
  `std` only, over the `url` crate) (#1079).
- **`rtp::RtpDepacketiser` no longer fails the whole input on ordinary loss**
  (audit r04-W31). An FU-A continuation fragment with no preceding start fragment
  — a mid-stream capture, or one lost start packet — made every packet after it
  unreadable, because the run returned `Err` for the entire input; it is now
  skipped, so the rest of the stream is recovered, which is what the streaming
  `RtpStreamDepacketiser` already did (`DamagedAccessUnit`).
- **`rtp::RtpDepacketiser` now uses RTP sequence numbers to detect loss inside a
  reassembly run, and runs that check *before* closing the access unit.** A lost
  fragment in the middle of an FU-A NAL, or between two single-NAL/STAP-A packets
  of one access unit, previously produced an access unit concatenated across the
  hole — a NAL silently missing its middle, or an AU missing a NAL, emitted as if
  intact. RFC 3550 §5.1 makes each packet's sequence number one more than the last,
  so a discontinuity now drops the AU it damaged (including any open FU-A run, so
  its continuation cannot join a later one) and reassembly resumes at the next
  NAL/AU, matching what the streaming `RtpStreamDepacketiser` already does per
  RFC 3550 §A.1. Because the check precedes the timestamp flush, a packet lost at
  the *end* of an access unit costs exactly that one AU — the previous placement
  attributed the gap to the *next* AU and discarded its first packet too, so one
  lost packet cost two AUs.
- **`rtp::RtpDepacketiser` reassembles RFC 3640 §3.2.3.1 access-unit
  fragmentation.** An AAC AU larger than the payload budget arrives split over
  packets sharing one timestamp, each AU-header declaring the AU's full size; the
  fragments are now concatenated into the access unit, and a run is accepted only
  when it is **contiguous and exactly `AU-size` bytes** — a run with a hole, or one
  whose bytes overrun the declared size (duplicated fragments), is dropped rather
  than emitted truncated or oversized, since the header states the AU's full size
  (§3.2.3.2). Previously such a packet was
  rejected as `BufferTooShort` and the whole stream failed. Covered by a new real
  5.1 640 kb/s fixture, `fixtures/ts/aac-5_1-640k.ts`, whose frames are 785 bytes
  — far over the stereo fixtures' access units that fit one packet.
- **`RtpDepacketiser` reads that timestamp back as `pts`, and reconstructs `dts`
  from the whole stream.** RTP carries no decode time, so for a reordered stream
  the wire cannot supply one. If the stream's presentation order *is* its wire
  order, `dts == pts` exactly (keeping the earlier behaviour, and the only correct
  answer for a variable-frame-rate or lossy stream). Otherwise the decode timeline
  the decode instants are the *presentation* instants re-laid in wire (decode)
  order — every frame is presented exactly once, so only the assignment changes —
  delayed by the smallest constant that keeps `dts <= pts` at every sample. That
  is exact rather than an estimate: a real 23.976 fps stream at the 90 kHz clock
  presents frames 3753 or 3754 ticks apart, so any fixed "frame period" (their
  greatest common divisor is 1) would give every duration 1-2 ticks, 2000x too
  short. Both series are then translated so the track starts at decode time 0,
  which keeps `dts` non-decreasing and every composition offset (`pts - dts`)
  non-negative, as the IR and every container writer require. The delay is found
  in one sort rather than per-sample scan (the previous shape was O(n²), ~4e9
  comparisons on a 90 000-access-unit batch input). One origin **for the whole
  `Media`** is then applied to every track, so a reordered video track and a
  non-reordered audio track keep one relationship rather than one being zero-based
  while the other stays absolute. A non-final frame never gets a zero duration
  (two access units stamped with the same instant give the timeline a zero step,
  and every writer in this crate rejects a zero-duration sample): it falls back to
  the last non-zero step, and to 1 tick if there has not been one. A stream fed
  through this path previously produced a non-monotonic `dts` sequence.
- **`rtp::RtpDepacketiser` gains `poll_timing_warning`, `dropped_timing_warnings`
  and the public `MAX_TIMING_WARNINGS`, and `rtp::RtpTimingWarning` is a new public
  type** reporting a decode timeline the wire did not state itself
  (`ReorderedPresentationTimestamps`). Drain the queue after each `unpackage` call.
  It is **bounded** (RTP is untrusted input, and one warning per access unit over a
  long session is an unbounded-allocation vector): the oldest entries are dropped
  and the number dropped is reported by `dropped_timing_warnings`, so the loss is
  never silent.
- **`rtp_stream::RtpLossEvent` gains the `NonMonotonicTimestamp` variant**, raised
  when an access unit's wire (presentation) timestamp is earlier than a previous
  one's. The streaming depacketiser keeps its documented low-delay model
  (`dts == pts`) — it cannot know the frame period from a live stream — so a
  reordered source now reports the assumption's failure instead of emitting a
  silently non-monotonic `dts`. The variant is additive for matching callers
  (`#[non_exhaustive]`).

- **`rtp_sdp::avc_config_from_sps_pps` fills in the High profile `chroma_format`/
  `bit_depth_luma_minus8`/`bit_depth_chroma_minus8` trailer for a High profile SPS**
  (audit r04-W33). ISO/IEC 14496-15 §5.3.3.1.2 makes those record fields
  conditionally present on `AVCProfileIndication ∈ {100, 110, 122, 244}`, and the
  values are already in the SPS the function parses — but the record was always
  built without them, so every `avcC` recovered from an RTSP session (RTSP cameras
  are overwhelmingly High profile) was four bytes short of what ffmpeg writes for
  the same stream, and a strict reader mis-parses the record. Verified byte-exact
  against ffmpeg 8.1's own `avcC` for `fixtures/ts/h264/high.ts`, committed as
  `../fixtures/transmux/rtp/high-ffmpeg.*` with provenance. A non-High profile still
  omits the trailer, as the spec requires: the gate is the record's own
  `{100, 110, 122, 244}` set, not the wider H.264 Table A-1 list the SPS *parser*
  uses, so a profile in the wider list but outside that set is left alone. An SPS
  for one of the four that cannot be decoded is now an error rather than a record
  silently written without the trailer — the trailer's values exist nowhere else,
  and a record missing them is the very misparse this fixes.
- **The `samplingFrequencyIndex` → Hz table (ISO/IEC 14496-3 Table 1.10) now has
  one copy, `aac_asc::SamplingFrequencyIndex::table_hz`.** `rtp_sdp`, `flv`
  (`asc_rate_hz`), `dash` and `smooth` each carried their own transcription of the
  same 13 values, so a correction to one would silently leave the others wrong
  (audit r04-W33).
- **`rtp_sdp::aac_config_from_asc_bytes` derives the channel count from
  ISO/IEC 14496-3 Table 1.19 instead of copying the raw `channelConfiguration`
  field** (audit r04-W33). Configuration 7 was reported as 7 channels (it is 8 —
  7.1), and configuration 0 (the mapping is carried in-band by a
  `program_config_element`) was reported as 0 channels rather than as undetermined;
  both now go through the same `channel_count()` mapping the FLV demuxers use, with
  0 marking "not derived". This is the fourth copy of that table removed — the
  values come from `aac_asc`, not a local duplicate.

- **`RtpStreamDepacketiser` now applies RFC 3550 §A.1's `update_seq` verbatim as its
  sequence-number gate** (replacing the first attempt at this in the same release).
  A stray packet far behind the live run is discarded and merely arms `bad_seq`;
  only a *second* packet at the new numbering — §A.1's "two sequential packets ...
  just re-sync" — restarts the source. The previous "abandoned range" version was
  wrong: one stray packet moved the baseline, the range was never cleared once set
  (so the live run was itself discarded when it climbed past the bound, up to the
  original 32 768-packet blackout), and only an SSRC change could clear it. A
  confirmed resync is now §A.1's `init_seq` and nothing else carries over, so a run
  of any length — past the old numbering, past the 16-bit wrap, and repeated seeks —
  is delivered in full. See `private/specs-verified/mpeg/transmux/rtp/rtp-sequence-validation.md` for the
  arm-by-arm mapping and the one deliberate divergence (a bounded reorder buffer,
  which §A.1 has no equivalent of).
- **`RtpStreamDepacketiser` resyncs when the sender moves its RTP sequence number
  backward on the same SSRC, instead of discarding every following packet** (audit
  r04-W32). A large backward jump is a seek (a new `RTP-Info` `seq` after an RTSP
  `PLAY`) or a source restart that kept its SSRC, not a late packet: the old
  classification treated it as a duplicate and never moved the expected number, so
  the stream went dark until the 16-bit counter came back round — up to 32 768
  packets, tens of seconds of media, with no loss signal. RFC 3550 §A.1's
  `MAX_MISORDER` now bounds which side of the seam is "misordered" and which side
  is abandoned, and a resync drops the access unit straddling the seam and
  re-establishes the track's timestamp origin rather than measuring a delta across
  two unrelated random RTP clock origins (§5.1). No `RtpLossEvent` is raised: the
  sender renumbered, nothing was lost. See
  `private/specs-verified/mpeg/transmux/rtp/rtp-sequence-validation.md` for the updated account of where
  this follows RFC 3550 §A.1 and where it deliberately diverges (#1079).

- `rtmp::read_chunks` applies a fmt-3 chunk's inherited timestamp **delta**: a fmt-3 chunk that
  begins a new message advances the running timestamp by the delta the preceding fmt-1/fmt-2 chunk
  declared (§5.3.1.2.4), rather than reusing the previous timestamp. `librtmp`/`ffmpeg` send
  constant-rate audio exactly this way, so every such message previously carried an identical DTS
  and `FlvDemux` saw zero-duration samples (#1079, audit r04-W26).
- `rtmp::read_chunks` honours an **Abort Message** (§5.4.2), discarding the in-progress message on
  the chunk stream the message names. Ignoring it left the abandoned bytes buffered, so the sender's
  re-sent message was appended to them and emitted as one misframed message (#1079, audit r04-W26).
- `AmfValue::parse` caps AMF0 object/ECMA-array nesting at `MAX_AMF0_DEPTH` (32), returning
  `RtmpError::Amf0TooDeep` past it. Each nesting level costs about four wire bytes, so an
  unconstrained recursive descent over peer-supplied command bytes (a ~1 MiB `connect` reaches
  ~250 000 frames) overflowed the stack, which aborts the process and cannot be caught (#1079,
  audit r04-W27).
- `StreamingFlvDemux::feed` consumes a tag whose codec config is structurally corrupt instead of
  leaving it buffered. Before, a single bad ASC/avcC stayed in the pending buffer, so every later
  `feed` re-parsed the same bytes and returned the same error — the live ingest could never get
  past one bad tag (#1079, audit r04-W13).
- `StreamingFlvDemux` emits `DemuxEvent::TrackUpdated` only when a re-sent sequence header's bytes
  actually **differ** from the config the track currently carries. Encoders commonly repeat the
  header on every keyframe; reporting each repetition as a change would make a consumer rebuild its
  init segment hundreds of times a minute for a config that never changed (#1079, audit r04-W13).
- `StreamingFlvDemux::feed` now memmoves the pending buffer once per call rather than once per tag.
  Each completed tag used to `drain(0..total)` from the front, so a single `feed` of a large chunk
  moved the whole remainder once per tag — quadratic in the tag count (8 MiB of small audio tags,
  ~20 000 of them, moved ~80 GB). The bytes are now parsed at a moving cursor with one drain at the
  end (#1079, audit r04-W14).
- The FLV demuxers no longer truncate AVC dimensions into the IR's `u16`: `config.width as u16`
  folded a 65 536-wide SPS down to 0, producing a track that misdescribed its own coded size. A
  dimension that does not fit is now `FlvError::Codec(Error::InvalidInput)` (the `#997` class,
  previously fixed only in `ts_demux`) (#1079, audit r04-W38).
- `aac_asc::ChannelConfiguration` gains `channel_count() -> Option<u16>`, the ISO/IEC 14496-3
  Table 1.19 channel count for the configuration, and both FLV demuxers use it for
  `CodecConfig::Aac::channel_count` instead of the raw field. The field is an index, not a count:
  configuration 7 is **8** channels (7.1) but was reported as 7, and configuration 0 was reported
  as 0 — which reads as "no channels" for what is really "not determined". For 0 (the mapping is
  carried in-band by a `program_config_element`, which this crate does not decode — a PCE is a raw
  data element, not part of the ASC) and for the reserved values 8..=15, the count is now the
  documented `AAC_CHANNEL_COUNT_UNKNOWN` placeholder, `0`, meaning "not derived": the same
  convention `ts_demux` already uses for MPEG-H. The distinction is that the placeholder is now
  deliberate and named, not whatever the configuration index happened to be (#1079, audit
  r04-W16).
- `FlvDemux` gains `last_walk_was_truncated()`, reporting whether the most recent
  `unpackage` call ended on a truncated final tag. That case was already tolerated (the tags before
  it are returned) but silently — indistinguishable from a intact file. The returned `Media` is
  unchanged; the flag lets a caller warn, trim or re-fetch. A tag that is complete except for its
  redundant trailing `PreviousTagSize` (Annex E §E.4.1) is *not* reported: it is kept, and the walk
  ends cleanly (#1079, audit r04-W15).
- `FlvDemux::unpackage` stops at a truncated **final** tag and returns every complete tag before it,
  instead of failing the whole demux. A recorded or captured live FLV routinely ends mid-tag, and
  the previous behaviour discarded all of it (`FlvError::TagOverrun` for the entire file). A stream
  whose *first* tag is already incomplete still reports `TagOverrun`, since there is nothing to keep
  (#1079, audit r04-W15).
- `FlvMux::package` now rescales each track's `Sample::duration` running sum and its composition
  offset from the track's own timescale into FLV's millisecond `Timestamp`/`CompositionTime` fields
  (Annex E §E.4.1/§E.4.3.2), instead of writing the raw tick count. A 90 kHz input (any `TsDemux`
  source) previously came out with timestamps 90× too large, so the A/V timeline was wrong and every
  composition offset past ±8 388 607 ms was silently truncated into the SI24 field. An offset that
  cannot be represented, or a tag clock that would run backwards, is now an error rather than a
  truncation (#1079, audit r04-W12).
- `visual_ext::NclxColourInfo` gains a `reserved: u8` field recording the 7 `reserved` bits of the
  `nclx` flag byte, which are now preserved instead of being zeroed on a round trip (#1079,
  audit r04-W39).
- `mp4esds::UnknownDescriptor` gains a `position: usize` field and descriptors are re-emitted in
  place, so an `esds` that interleaves an unmodelled descriptor between the decoder config and the
  SL config keeps it there rather than collecting it at the end (#1079, audit r04-W24).
- `BoxHeader::serialize_into` rejects a compact header whose `size` exceeds the 32-bit field
  instead of silently wrapping it (`Error::InvalidValue`) (#1079, audit r04-W8).
- `visual_ext::ColourInformationBox` no longer mis-frames an `nclx` `colr` with no `nclx` params
  (`serialized_len` counted 7 bytes but only 4 were written and 4 returned — now
  `Error::InvalidValue`), and the trailing bytes some writers pad an `nclx` body with are kept
  verbatim so the box re-serializes byte-identically (#1079, audit r04-W39).
- `sample_entries` `hvc1`/`hev1`/`vvc1` sample entries now capture every sibling box, not just the
  codec config: `colr`, `pasp`, `btrt`, `clli`, `mdcv` and Dolby Vision's `dvcC`/`dvvC`. A sibling
  box placed before the config is captured too (the AVC path previously only walked forward from
  `avcC`). An HDR10 or Dolby Vision profile 8.1 source previously lost its colour signalling on an
  fMP4-to-fMP4 repackage and played as SDR, with Dolby Vision lost entirely (#1079, audit r04-W37).

- `nal::access_unit_is_rap` no longer treats a bare SPS as a random-access point: the SPS fallback
  (for open-GOP streams that omit the `recovery_point` SEI) now also requires the access unit to
  carry an I-slice (`slice_type` 2/7 modulo 5, ITU-T H.264 §7.4.3 Table 7-6). Hardware encoders and
  IP cameras commonly repeat SPS/PPS on every picture, so every access unit of such a stream was
  previously reported as a RAP and a segmenter cut segments starting on a P/B frame that cannot be
  decoded independently (#1079, audit r04-W23).

- `BoxHeader::serialize_into` now writes the header form the header was parsed or built with,
  instead of re-deriving it from `size`. A wire header that used `size == 1` + 64-bit `largesize`
  and whose `size` fits in 32 bits previously serialized as the compact 8-byte form while
  `serialized_len()` reported 16, leaving 8 stale bytes in any caller that laid out `header_size()`
  bytes. A `uuid` header with no `usertype` and a header with `size == 1` but no largesize now
  return `Error::InvalidValue` rather than writing an under-length or misframed header (#1079,
  audit r04-W8).
- `AudioSpecificConfig::serialize_into` no longer zeroes the whole caller buffer: it clears only the
  bytes it writes. A caller batching several configs into one larger shared buffer previously lost
  everything it had already written past this config (#1079, audit r04-W9).

- `AnnexBNalIter::next` no longer recurses once per empty NAL: a run of consecutive start codes
  (reached from any hostile H.264 PES through `annexb_to_length_prefixed`) used to grow the stack
  until the process aborted, which cannot be caught (#1079, audit r04-W4).
- `AccessUnitSplitter` now keeps trailing non-VCL NALs with the picture they follow, per codec
  (H.264 §7.4.1.2.3 filler/EOS/end-of-stream; H.265 §7.4.2.4.4 suffix SEI/FD/EOS/EOB and the
  reserved/unspecified suffix ranges; H.266 §7.4.2.4.3 suffix APS/SEI). A CBR AVC stream whose
  pictures end in filler previously alternated between a picture access unit and a filler-only
  one, and every HEVC suffix SEI was attributed to the following picture. Its start-code scan also
  resumes from a cursor instead of rewalking the whole buffer, so a 1 MiB IDR fed in 1316-byte
  chunks is no longer rescanned ~800 times — and the cursor is rebased when the buffer is trimmed,
  without which the next push resumed past the retained bytes, skipped their start codes and merged
  NALs, losing access-unit boundaries (#1079, audit r04-W2, r04-W3).
- `FlacSpecificBox::parse` rejects a metadata block whose declared 24-bit length runs past the end
  of the box, and enforces `isoflac.txt`'s "the first metadata block MUST be STREAMINFO" rule. A
  truncated block previously parsed as a shorter valid one, so re-serializing it wrote a different
  length and silently broke the byte-exact round trip (#1079, audit r04-W17).
- `OpusSpecificBox::parse` rejects a `dOps` whose channel-mapping table is shorter than its
  `OutputChannelCount` declares, instead of accepting a shorter map and re-serializing a different
  box (#1079, audit r04-W25).
- `AudioSpecificConfig::to_adts_header` no longer emits ADTS profile 0 (AAC Main) for HE-AAC /
  HE-AAC v2 explicit hierarchical signaling (`audioObjectType` 5/29): it now decodes the core AOT
  the same way `heaac_signaling` does, rejects a core AOT ADTS's 2-bit `profile` field can't
  represent (anything outside 1..=4), and rejects `sampling_frequency_index == Escape` instead of
  copying the forbidden `0xF` into ADTS (#1008).
- `PsDemux` no longer misidentifies MPEG-2 video as H.264 for every `stream_id` in the video range
  (0xE0-0xEF): it now probes the reassembled elementary stream for a MPEG-2 `sequence_header()`
  before falling back to the H.264 SPS/PPS path, and MPEG-2 video now comes out as
  `CodecConfig::Mpeg2Video` with real picture geometry instead of a garbage `avc1` track built
  from MPEG-2 slice start codes misread as an AUD/SPS/PPS (#1009).
- `SegmentIndexBox` (`sidx`) parse/serialize now read/write the 16-bit `reserved` field before
  `reference_count`, per ISO/IEC 14496-12 §8.16.3.2 — every conformant sidx previously parsed with
  `reference_count == 0` (its `reserved` bytes misread as the count), and every sidx this crate
  serialized was 2 bytes short of a conformant one (#1010).
- `WebmDemux` no longer loses every Cluster after the first when Clusters are written
  unknown-size (live/recorded WebM from a browser `MediaRecorder`, `ffmpeg -f webm -live 1`, or
  OBS): an unknown-size Segment child now terminates at the next Segment-level sibling element
  (RFC 8794 §6.2), not at the end of the buffer (#1011).
- `TsDemux` no longer leaves the 2 `crc_check` bytes of a CRC-protected ADTS frame
  (`protection_absent == 0`) inside the emitted AAC sample, and an ADTS frame with
  `number_of_raw_data_blocks_in_frame > 0` now gets a duration scaled by the number of raw data
  blocks it actually carries instead of always `1024` samples (#1012).
- `avcC`/`hvcC` NALU-array serializers no longer silently wrap `numOfSequenceParameterSets`
  (5-bit), `numOfArrays`/`numOfPictureParameterSets`/`numOfSequenceParameterSetExt` (8-bit), or a
  NALU/config length (16-bit) past their field width while still emitting every entry (#1129).
- `mhaC` (`mpegh3daConfigLength`), `vpcC` (`codecIntializationDataSize`), `dfLa` (24-bit
  `METADATA_BLOCK_LENGTH`, issue-run W17), and `esds` (`URLstring` length) config records now
  reject an oversized field instead of misframing (#1129).
- RTMP `ChunkWriter`/FLV muxer no longer silently truncate a 24-bit `message_length`/`DataSize`
  past 16 MiB, and AMF0 object/ECMA-array key/string/count fields are range-checked (#1129).
- CENC `senc` (`sample_count`, `subsample_count`), `saio` (`entry_count`, v0 32-bit offset),
  `saiz` (`sample_count`), `pssh` (`KID_count`, `DataSize`), `tenc` (`default_constant_IV_size`),
  and the `subs`/`sgpd`/`sbgp` sample-group boxes' `entry_count`/`subsample_count`/
  `subsample_size` fields are now range-checked (#1129).
- The PMT `section_length` is now bounded to 1021 bytes (§2.4.4.4) and returns
  `Error::BufferCapExceeded` instead of masking the 12-bit field and emitting an out-of-spec or
  (past 4095 bytes) wrapped section (#1129).
- `sidx`'s version-0 `earliest_presentation_time`/`first_offset` (32-bit) and its per-reference
  31-bit `referenced_size`/28-bit `sap_delta_time`, and `elst`'s version-0
  `segment_duration`/`media_time` (32-bit), are now range-checked instead of silently masked or
  narrowed (#1129).
- `trun`/`stsz`/`dref`/`stsc`/`stco`/`co64`/`stss`/`stsd` box `sample_count`/`entry_count` fields
  are now range-checked before narrowing to their 32-bit wire field (#1129).
- `mvhd`/`tkhd` version-1 (64-bit `creation_time`/`modification_time`/`duration`) boxes now use
  the correct size and field offsets: `mvhd` v1 is 120 bytes, not 124, with `next_track_id` at
  byte 116 (#1015); `tkhd` v1's `duration`/`layer`/`alternate_group`/`volume`/`matrix` were read 4
  bytes early (#1016). Previously a real v1 `mvhd`/`tkhd` (produced whenever a duration in movie-
  timescale ticks exceeds `u32::MAX`) failed to parse or was silently misframed on serialize.
- H.264 SAMPLE-AES encryption no longer encrypts a NAL's final block when exactly 16 bytes of the
  eligible region remain; the HLS SAMPLE-AES spec (§3.2, `private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md`) leaves that
  trailing block clear (`bytes_remaining() > 16`, strictly greater) (#1014).
- The E-AC-3 `dec3` (`EC3SpecificBox`) serializer no longer under-sizes a substream that has
  dependent substreams (`num_dep_sub > 0`): such a substream is 4 bytes on the wire (the extra
  `chan_loc(9)` field), not always 3, so re-serializing a 7.1 E-AC-3 init segment no longer
  panics/misframes (#1055).
- `TsMux` and `ProgressiveMux` now take each sample's timing from the IR's own `dts`/`pts` on one
  origin shared by every track, instead of rebuilding every track from zero as a sum of
  durations; inter-track start offsets and gaps survive, and `ProgressiveMux` places each track
  on the movie timeline with an `elst` (#1020).
- `Media::trim` measures its window on one origin for all tracks and starts the non-anchor tracks
  at the anchor's snapped keyframe, and `Repackage` keeps each track's start offset in its first
  `tfdt`, so audio no longer plays early by the keyframe snap distance (#1021).
- `SmoothPackager` writes `trun` sample durations and composition offsets, and the `c@t`/`tfxd`
  times, in the 10 MHz manifest `TimeScale` instead of the track's media timescale (#1022).
  The 2nd and later `StreamIndex` of a type now carry a unique `Name` (`audio_2`, ...) and a `Url` template
  keyed by it, so two same-type tracks no longer share one fragment URL (#1022).
- `HlsPackager` emits one `#EXTINF` covering the presentation span of all tracks instead of one
  sequential entry per track, and the CLI's `-f hls` writes the single segment it names (#1023).
- `ProgressiveMux` (and the Smooth fragment builder) derive the `mdat` header length from the
  payload size, so chunk offsets are no longer 8 bytes early once the `mdat` needs a 64-bit
  `largesize` header (#1019).
- CLI `--key` no longer panics on a 32-byte non-ASCII argument and rejects a `+`/`-` sign in the hex.

### Added
- `CencDecryptor::from_fmp4_bytes` — `from_fmp4` over an already-shared `bytes::Bytes`, so the file is
  not copied and `demux` hands out samples as slices of it (#1081, r05-O2).
- `AudioSpecificConfig::effective_sampling_frequency` — the explicit rate when present, else the
  `samplingFrequencyIndex` rate (#1081, r04-O5).
- `impl Serialize for SampleEntryVariant` (#1081, r05-O3).
- `ll_dash::UTCTIMING_HTTP_HEAD_2014` / `_HTTP_XSDATE_2014` / `_HTTP_ISO_2014` /
  `_NTP_2014` / `_HTTP_NTP_2014` / `_DIRECT_2014` — the registered
  `urn:mpeg:dash:utc:*:2014` `UTCTiming` scheme identifiers (ISO/IEC 23009-1
  §5.8.4.11) accepted by `LlDashPackager::with_utc_timing`.
- `webm_demux::ns_to_ir_ticks` — nanoseconds to IR ticks, rounding to nearest
  (used for per-frame timing of laced WebM blocks).
- `ac3::Ec3SpecificBox::from_es_all` — parse every E-AC-3 syncframe of an
  elementary stream (independent plus dependent), stopping at the first bad
  sync word or truncated tail.
- `annexb::NAL_LENGTH_SIZE_MINUS_ONE` — the `lengthSizeMinusOne` (3) an
  `avcC`/`hvcC` must declare for the IR's 4-byte NAL length prefix
  (ISO/IEC 14496-15 §5.3.3).
- `frag_offsets::mdat_ranges` / `MdatRange` / `sample_ranges_in` — scan the
  file's `mdat` payload ranges once and resolve each `moof` against them.
- `rfc6381_codec_string(&CodecConfig)` — the RFC 6381 codec string `DashPackager`
  writes into `Representation@codecs`, exposed so an HLS origin can fill
  `#EXT-X-STREAM-INF` `CODECS` (#1089).
- `smooth::SmoothPackager::package_track_fragment` — build **one** Smooth
  fragment for a single track at an explicit smooth-timeline start (a
  `SmoothFragment` whose `tfxd` `FragmentAbsoluteTime` is the caller's value
  and whose duration is the track's own summed `trun` durations), without
  segmenting the track. Needed by `multimux`'s live Smooth output, whose
  per-track `c@t` timeline must match the served fragment's `tfxd` and must be
  stable as the window slides (#1083).

- **`init_segment::sampling_rate_override`** (#1081, audit r05-W31) — reads the
  `srat` value out of an audio sample entry's config children, returning `None`
  when the box is absent, malformed, or declares `sampling_rate == 0` (a zero
  rate is not a rate; honouring it would replace a good 16.16 field with "0
  Hz"). `SamplingRateBox::parse` now also validates the four-CC.
- **`init_segment::SamplingRateBox` and `init_segment::AudioSampleEntryV1`**
  (#1081, audit r05-W31). `SamplingRateBox` is the `srat` FullBox
  (ISO/IEC 14496-12:2015 §12.2.3.1) with `new`/`FOURCC`/`SIZE` and the
  `Parse`/`Serialize` pair; `AudioSampleEntryV1` names the v1 sound-entry form
  (§12.2.3.2 as amended by Amd 1:2017) via `ENTRY_VERSION`,
  `STSD_VERSION`, `SAMPLERATE_PLACEHOLDER` and `rate_fits_v0`. Also new:
  `SampleEntryVariant::required_stsd_version()`, which reports the `stsd`
  version an entry demands (1 for an `AudioSampleEntryV1`, else 0).
- `sample_aes::eac3_encrypt_frame` / `eac3_decrypt_frame` — Sample-AES for a
  **multi-syncframe** E-AC-3 audio frame, and `ac3::split_eac3_syncframe_ranges`
  (#1080, audit r05-W2). The protected block is a single syncframe, so each gets
  its own 16-byte clear leader, whole 16-byte blocks are encrypted and a partial
  tail is clear (`ac3_encrypt_frame` applies one leader over whatever slice it is
  handed, which skips the later leaders in a multi-syncframe frame). The IV is
  **reset at every syncframe**, per the independent oracle
  (`transmux/../fixtures/transmux/sample_aes_eac3/`; ffmpeg decodes the reset form 9/9
  audio frames and a carried chain 1/9, and Bento4's encryptor is byte-identical
  to the reset reference). Both return `Result`: a payload that is not a clean
  run of syncframes (no sync word, or a truncated / trailing-junk syncframe) is
  `Error::InvalidInput` rather than being emitted unchanged or half-encrypted.
  Carrying the IV across an *independent + dependent* syncframe pair has no
  independent oracle (`ORACLES.md` B3) — that case resets too and is labelled
  unverified.
- **`base_url` — URL-reference resolution for `BaseURL` chains** (`std` only, over the `url` crate, WHATWG `Url::join`): `resolve`, `resolve_chain`, `first_forbidden_char`, with crate-root `resolve_url_reference`/`resolve_base_url_chain`. A base or reference containing a control character or whitespace is rejected (`None`), since a raw CR/LF in a URL lets a manifest smuggle a second request line into anything that later writes an HTTP request from it. `dash_parse::Mpd::resolve_segment_url` (new; takes the MPD's own URL as `Option<&url::Url>` and returns `Option<String>`) and `Mpd::base_url_chain` resolve through it (#1079, audit r04-W11).
- `ac3::split_ac3_syncframes_resyncing` and `ac3::split_ac3_syncframe_ranges` —
  frame splitting that resynchronises after an unparseable frame, returning byte
  ranges rather than slices (#1079, audit r04-W20).
- `ts_hls::StreamingTsHlsSegmenter::with_start_sequence` — seeds a streaming classic-TS
  segmenter's segment numbering from a caller-given value instead of `Self::new`'s implicit `0`,
  the classic-TS analogue of `ll_hls::LlHlsSegmenter::with_part_target_at`. Lets a consumer
  (`multimux::source::segment::ProgramSegmenter`) resume numbering across a rebuild rather than
  renumbering from `0` against a `Trunk` that already holds segments, which its monotonic
  `sequence_number` guard rejects forever after.

### Changed
- Dependency bumps, non-breaking (no public API change): `aes` 0.9, `ctr` 0.10, `cbc` 0.2 (RustCrypto 0.13 generation). CENC `cenc`/`cbcs` and HLS Sample-AES ciphertext is byte-identical (oracle fixtures pass).

Optimization sweep (#1079, #1080, #1081). Apart from the three behaviour changes listed under
`### Changed (breaking)` and `### Fixed`, every change below leaves the output byte-identical on the
committed fixtures (pinned by `tests/sweep_output_golden.rs`, whose hashes were captured on the
pre-sweep code) and is backed by a deterministic allocation or work counter
(`tests/alloc_counts_sweep.rs` and in-module counters), never a timing.

- `MovieFragmentBox` / `TrackFragmentBox` child walks use the crate's one container-child walker (`init_segment::walk_children`) instead of two private `parse_box` loops (#1141).
- The AAC `esds` -> `DecoderSpecificInfo` / `AudioSpecificConfig` lookup is one `EsdsBox` helper shared by DASH, TS mux and Smooth; a missing DSI in the TS muxer is now `Error::UnexpectedBox` (was `InvalidInput`) (#1141).
- AC-3 and DTS header parsing share one `bitreader::read_bits_checked` (the DTS copy lacked the `n > 64` check) (#1141).
- `box_types::box_slices` / `find_top_box` are now the one best-effort top-level box walker over `box_iter`; the copies in `cenc_decrypt`, `media` and `progressive` and `validate::children` are gone, behaviour unchanged (#1141).
- The four Annex B start-code scanners (`annexb::start_code_positions`, `au::first_nal_start`, the streaming splitter's resumable scan, `au::start_code_len`) and `mpeg_legacy::find_start_code` now share one `annexb::find_start_code_prefix` primitive; behaviour unchanged (#1141).
- Progressive `stsz`/`stsc`/`stco`/`co64` sample-layout expansion is one `progressive_demux::sample_layout` shared by `ProgressiveDemux` and the protected-progressive path of `CencDecryptor` (#1141).
- `Segmenter` no longer rebuilds the whole `moov` on every cut to detect an init change that its API
  cannot produce; the dead detection is deleted (109 -> 18 allocations per cut) (#1081, r05-O5).
- `hvcC` parsing bounds its array/NAL pre-allocation by the body length (1 581 000 -> 32 bytes for a
  hostile header) (#1079, r04-O4).
- `AudioSpecificConfig::heaac_signaling`/`rfc6381` no longer allocate per call (#1079, r04-O2).
- Duplicates removed (#1079, r04-O1/O5, #1081, r05-O6): `ps_demux`'s copy of the Annex B start-code
  scanner (now `annexb::start_code_positions`) and its copy of the first-NAL-start finder (now
  `au::first_nal_start`); the three per-module bit readers (now one `read_bits_at`); the avcC/hvcC
  byte cursors; the sfi -> Hz table; the esds ASC accessor; the XML writer; the sample-flag constants;
  the `tfhd`/`trun` builder. The streaming splitter's resumable scan in `au` and
  `mpeg_legacy::find_start_code` answer different questions and stay separate.
- `PsDemux` keeps access-unit ranges instead of per-unit copies (MPEG-2 video 3.70x -> 3.05x of input
  bytes allocated); `TsDemux` hands a live track the PES payload by reference (10.08x -> 9.44x);
  `read_chunks` moves the per-csid context instead of cloning its partial message (468 750 464 -> 524 544
  bytes for a 200 kB message); the RTP depacketiser moves each packet into the AU buffer (7.47x ->
  6.47x); `WebmDemux` partitions blocks by track once (8000 -> 1000 block visits for 8 tracks x 1000
  blocks) (#1079, #1080, r04-O6/O7/O9/O10).
- `CencDecryptor` shares the file buffer and slices samples out of it (2.14x -> 1.21x of the file size;
  0.21x through the new `from_fmp4_bytes`), and its `stsc` expansion is one forward walk (80 599 -> 799
  entry examinations for 400 chunks) (#1081, r05-O1/O2).
- `ProgressiveMux` (4.12x -> 2.20x), `MkvMux` (11.45x -> 2.93x) and `TsMux` (7.70x -> 5.40x of the
  output size allocated) write into pre-sized output buffers (#1081, r05-O4).
- `Serialize` is implemented once on `SampleEntryVariant`, replacing four 17-arm matches (#1081, r05-O3).
- `cargo test -p transmux --no-default-features` builds again (the in-crate tests link `std`) (#1079).
- `jiff` replaces the hand-rolled `civil_from_days` (CLI `availabilityStartTime`); `base64`/`hex` crates replace the hand-rolled codecs.

Intentionally not done: `BitReader::from_rbsp` borrowing (a public lifetime change for one allocation
per SPS), the three merge-by-decode-time loops (their tie-break rules differ), and a typed-parser
rewrite of `cenc_decrypt`'s remaining box walker (#1081).

### Changed (breaking)
- `transmux::Error` no longer derives `Eq` (now `PartialEq` only); code that required `Error: Eq` (e.g. as a `HashMap` key or in a generic `Eq` bound) must relax the bound.
- **BREAKING: XML support now requires the `std` feature; hand-rolled XML replaced by `quick-xml`;
  `roxmltree`/the private tokenizer dropped.** `dash`, `dash_parse`, `smooth`, `smooth_parse`,
  `ll_dash::LlDashPackager` and `drm::{playready_wrmheader, playready_pro, playready_pssh}` are gated
  behind `std` (and so are their crate-root re-exports); a `--no-default-features` build keeps
  everything else (`LlSegmenter`/`Chunk`, the Widevine/FairPlay `pssh` builders, …). The private
  `xml_parse` tokenizer and `xml_writer` are deleted: parsing is a `quick_xml::Reader` pull loop and
  every attribute value and text node is written through quick-xml's escaping. Rendered MPD, Smooth
  manifest, LL-DASH MPD and WRMHEADER output is byte-identical to the previous release for every
  committed fixture; a value containing `\t`/`\n`/`\r` in an attribute is now written as a character
  reference (`&#9;`/`&#10;`/`&#13;`) so it survives a re-parse. The parsers are stricter on malformed
  input (an undefined entity or a mismatched end tag anywhere is an error; a raw `&` in an attribute
  is no longer tolerated) and `DashParseError`/`SmoothParseError` gain an `Xml { pos, message }`
  variant; `MismatchedEndTag::expected` is now a `String`. `LlDashPackager` now rewrites the base MPD
  with `quick-xml` events instead of line-based text surgery.

- **Behaviour differences from the hand-rolled XML code (all follow XML 1.0):**
  - a literal newline, tab or carriage return inside an MPD/Manifest attribute value is normalised
    to a space (attribute-value normalisation, XML 1.0 §3.3.3): `<Period id="a⏎b"/>` now parses
    `id` as `"a b"` (previously `"a\nb"`); write `&#10;` to keep a newline;
  - an attribute value containing `\t`, `\n` or `\r` is now *written* as `&#9;`, `&#10;`, `&#13;`
    so it survives a re-parse (`profiles = "a\nb"` renders `profiles="a&#10;b"`);
  - a duplicate attribute is an error: `<Period id="1" id="2"/>` is `MalformedAttribute` (previously
    the first value won silently);
  - `<BaseURL>a<x/>b</BaseURL>` (nested markup in a text-only element) now yields no base URL
    instead of a `MismatchedEndTag` error;
  - a character outside the XML 1.0 `Char` production, literal or via a reference
    (`<BaseURL>&#x1;</BaseURL>`, `id="&#x1;"`), is a structured error.
- The shared fragment `trun` builder (CMAF, LL-DASH and Smooth fragment writers) returns
  `Error::InvalidInput` for a sample larger than the 32-bit `sample_size` field (4 GiB); the old code
  wrapped the size with `as u32` and wrote a misframed `trun` (#1081, r05-O6).
- **The eight public audio sample-entry structs gained three fields** (#1081,
  audit r05-W31). `Mp4aSampleEntry`, `Ac3SampleEntry`, `Ec3SampleEntry`,
  `OpusSampleEntry`, `FlacSampleEntry`, `Ac4SampleEntry`, `MhaSampleEntry` and
  `DtsSampleEntry` each carry `entry_version: u16`, `reserved_1: [u8; 6]` and
  `compression_id_and_packet_size: [u8; 4]` — the fixed sound-description
  fields a parse now preserves (see the round-trip fix below). A struct-literal
  construction must name them; `entry_version`/`reserved_1` are the QuickTime
  version and `revision_level`/`vendor`, and
  `compression_id_and_packet_size` is ISO/IEC 14496-12's
  `pre_defined`/`reserved` pair or QuickTime's
  `compression_ID`/`packet_size` (all zeros for output this crate muxes).

- **Transport-stream packaging gained continuity state and closed its
  `stream_id` families; the CLI and the DASH/LL-DASH packagers changed shape**
  (#1080, audit r05-W22/W27/W29). New public API:
  - `transmux::TsContinuity` — per-PID `continuity_counter` state
    (ISO/IEC 13818-1 §2.4.3.3), threaded across every `.ts` segment by
    `TsHlsPackager` and `StreamingTsHlsSegmenter`, so concatenating a stream's
    segments no longer jumps the counter on every PID at each boundary.
  - `ll_dash::LlDashPackager::with_utc_timing(scheme, value)` and a
    `pub utc_timing` field, with the `ll_dash::UTCTIMING_*_2014` scheme
    constants: a `dynamic` MPD without `MPD/UTCTiming` (ISO/IEC 23009-1
    §5.8.4.11) leaves a client with no way to obtain the wall clock its
    `availabilityStartTime` is measured against.
  - `Error::TooManyElementaryStreams { family, max }`: a program exceeding the
    16-video / 32-audio `stream_id` families (Table 2-22) is refused instead of
    wrapping into `ECM_stream` or the video range.
  - `cli::CliError::UnsupportedContainer(&'static str)`: container detection now
    runs `container-probe` (a `cli`-only optional dependency) and distinguishes
    "recognised but not demuxable here" from "not recognised".
  - `TsMux` now returns `Error::BufferCapExceeded` for a non-video PES whose
    `PES_packet_length` would exceed 65535 (`0`, the unbounded form, is defined
    only for video), and it now prepends an access unit delimiter to every
    AVC/HEVC access unit that lacks one.
  - `validate::validate_media_segment` gained the `media.mdat.overlap`,
    `media.tfhd.default-base-is-moof`, `media.sample.non-sync-first` (WARNING)
    and `track.tfhd.unknown-track` checks; `track.tfdt.discontinuity` now pairs
    fragments by `tfhd.track_id`.
  - **The CLI's segmented outputs changed shape.** `--segment-duration` is now
    honoured by every segmented format, so:
    - `-f hls` writes a separate `init.mp4` (the `#EXT-X-MAP` target) and
      **media-only** `segN.m4s` files (`styp`+`moof`+`mdat`), where it used to
      write one self-initializing blob per `#EXTINF` and repeat the init bytes
      under every segment name. Each `#EXTINF` is the segment's real measured
      duration (and `#EXT-X-TARGETDURATION` its ceiling), not the presentation
      span divided by the segment count.
    - `-f dash` writes per-Representation media segments whose boundaries are
      **shared** across tracks (so the `segmentAlignment="true"` the MPD
      declares is true), each carrying no `moov` — ISO/IEC 23009-1 §6.3.4.2
      forbids one in a media segment.
    - `-f dash --ll` now emits a `static` MPD with `mediaPresentationDuration`
      (the CLI writes static files; a `dynamic` MPD over them computes a live
      edge a player cannot resolve) and **no** `MPD/UTCTiming` unless
      `--utc-timing-url <URL>` is given — the previous build baked a third-party
      time server into every LL MPD.
    - `AdaptationSet@id` values are now emitted (`t0`, `t1`, …), unique within
      the MPD.
- **Box containers record their children's wire order, and several public
  structs gained fields and constructors** (#1080, audit r05-W11/W12 and the
  round-3 follow-ups). A container's typed fields carry no order of their own,
  so serializing them in declaration order reordered any file that did not
  already match — a `moov`'s `pssh` moved after the `trak`s, a subtitle track's
  `sthd` moved after `stbl`, a `vp09`/`av01` entry's `pasp` moved after its
  config box, and a `moof`/`traf` lost every child the crate does not model.
  New public API:
  - `init_segment::ChildOrder` and a `pub order: ChildOrder` field on
    `MovieBox`, `TrackBox`, `MediaBox`, `MediaInformationBox`,
    `DataInformationBox`, `EditBox`, `MovieExtendsBox` and `SampleTableBox`;
    `ChildOrder::append_opaque(four_cc)` must accompany an `opaque` push on a
    parsed container so the two stay in step.
  - `movie_fragment::{TrafChild, MoofChild, OpaqueChild}` and a
    `pub order: Vec<TrafChild>` / `Vec<MoofChild>` field on
    `TrackFragmentBox` / `MovieFragmentBox`.
  - `init_segment::OpaqueBox` and `movie_fragment::OpaqueChild` gain
    `pub to_end: bool` and `pub largesize: bool`: the `size == 0` and `size == 1`
    wire forms are preserved rather than rewritten (ISO/IEC 14496-12:2015 §4.2).
    A `size == 0` child is only written that way when it is its container's last
    child, since §4.2 defines it as "extends to the end of the enclosing
    container" and a sibling appended after it would otherwise be swallowed. An
    opaque child's stored payload is the bytes after `size`/`type` — a `uuid`'s
    usertype included, the 8 `largesize` bytes excluded.
  - `sample_entries::SampleEntryChild` (`Config`, or `Other(bytes)`) and
    `Vp9SampleEntry::children` / `Av1SampleEntry::children`, replacing
    `extra_boxes`: the config box's position among the entry's children is now
    recorded.
  - `movie_fragment::TrackFragmentHeaderBox`/`TrackFragmentRunBox` gain
    `effective_flags()`; `TrackFragmentRunBox` gains `check_sample_fields`.
  - `movie_fragment::TrunSample::sample_composition_time_offset` and
    `frag_offsets::FragmentSampleRange::composition_offset` are `Option<i64>` /
    `i64`, not `Option<i32>` / `i32`: `trun` version 0's field is unsigned, so a
    legal v0 offset can exceed `i32::MAX`.
  - `sample_groups::SampleGroupDescriptionBox` gains
    `pub default_sample_description_index: Option<u32>` (the v2 syntax field).
  - `MovieBox`, `TrackBox`, `MediaBox`, `MediaInformationBox`,
    `DataInformationBox`, `EditBox`, `MovieExtendsBox`, `TrackFragmentBox` and
    `MovieFragmentBox` gain a `new(...)` constructor, and the `MkvMux` cluster
    builder returns `Result<Vec<u8>>`; a struct literal must switch to the
    constructor or set the new fields.
- **H.264 Sample-AES now chains the CBC state across the encrypted blocks of one
  NAL; the previous per-block IV reset is corrected** (#1080, audit r05-W1).
  `sample_aes::h264_encrypt_nal`/`h264_decrypt_nal` restarted the CBC context at
  every encrypted 16-byte block, so every block after the first in each slice
  NAL was wrong — the IV is reset only at the start of each NAL, then chains
  (each block uses the previous ciphertext block as its IV). This is what
  ffmpeg's `libavformat/hls_sample_aes.c` `decrypt_nal_unit` does: a chained
  stream decodes identically to clear (10/10 frames) while the old per-block
  reset decodes to nothing (0/10). Pinned by the independent fixtures in
  `transmux/../fixtures/transmux/sample_aes_h264/` (python reference, Bento4
  `mp4hls`, ffmpeg) — see `ORACLES.md`. **Output bytes change**, so any
  SAMPLE-AES H.264 output produced by this crate before this fix must be
  re-encrypted. The transcription (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md` §3.4/§11) and
  the module doc are corrected to match.
- **`CencEncryptor::encrypt` rejects overlapping AES-CTR counter-block ranges
  under `cenc`** (#1080, audit r05-W3). `IvGen::Explicit`'s uniqueness check
  compared IVs for equality only, but under `cenc` the per-sample IV *is* the
  128-bit AES-CTR counter block and the counter advances once per 16-byte
  protected block (ISO/IEC 23001-7 §10.1). A caller that supplied the natural
  sequential list `base + i` passed that check while sample *i+1*'s first
  keystream block equalled sample *i*'s second — a two-time pad across every
  consecutive pair, the exact bug the uniqueness rule exists to prevent. Such a
  config is now `Error::InvalidInput`, checked on the planned IV/subsample
  sequences before a byte is ciphered (so a rejection still leaves `media`
  byte-identical), and `cbcs` is exempt because its IV seeds a CBC chain rather
  than a counter. An existing per-sample IV list must be spaced by at least the
  preceding sample's protected block count.
- **`IvGen::Counter` under `cbcs` now emits 16-byte per-sample IVs** (#1080,
  audit r05-W4). It emitted 8-byte IVs — the shape this module's own
  `IvGen::Constant` doc records that Bento4's `mp4decrypt` silently no-ops, so
  a default `EncryptConfig { scheme: Cbcs, iv: IvGen::default(), .. }` produced
  output a reference decryptor would not touch. The width is now
  scheme-dependent (8 under `cenc`, the common CMAF convention; 16 under
  `cbcs`), so existing `cbcs` output changes and any decryptor must be fed the
  matching `tenc.default_per_sample_iv_size`.
- **`smooth_parse::track_spec_from_quality_level` dispatches on the `QualityLevel`'s
  `FourCC` instead of assuming H.264/AAC** ([MS-SSTR] §2.2.2.5). Every audio level was
  parsed as an AudioSpecificConfig whatever its FourCC, so a Dolby `FourCC="EC-3"`/`"AC-3"`
  level (whose `CodecPrivateData` is Dolby, and which "parses" as an ASC for any ≥2-byte
  input) produced a garbage `CodecConfig::Aac` track with a nonsense rate/channel count;
  a non-H264 video level likewise built an `avcC` from bytes that are not Annex-B SPS/PPS.
  The match is now case-insensitive over `H264`/`AVC1` (video) and `AACL`/`AACH` (audio);
  any other token — a Dolby `EC-3`/`AC-3`, an `H265`, a private one — returns
  `Error::UnsupportedCodec` (reject-only: Dolby audio, HEVC video are not synthesised).
  An empty `CodecPrivateData` on an `AACL`/`AACH` level now synthesises the
  `AudioSpecificConfig` from `SamplingRate`/`Channels` (ISO/IEC 14496-3 §1.6.2.1) instead
  of failing `BufferTooShort` — the plain **core** AAC-LC config for both FourCCs, so an
  `AACH` level's SBR is carried implicitly (the hierarchical explicit-signalling form is not
  synthesised; the `esds` reports the core rate, not twice it). A `SamplingRate` that is not
  an ISO/IEC 14496-3 Table 1.10 entry, or a channel count with no Table 1.19 configuration
  (Table 1.19 has no 7-channel entry — `Ch7_1` is eight), is `Error::UnsupportedCodec`
  rather than a guessed value. Both the SPS-decoded geometry and the `MaxWidth`/`MaxHeight`
  fallback are converted to the IR's `u16` with `try_from`, so an over-range value is
  `Error::InvalidValue` rather than a wrapped dimension (#1080, audit r04-W41).
- **`vvc_config::VvcPtlRecord::general_constraint_info` is a `Vec<u8>`, not a `u64`**, and
  `VvcDecoderConfigurationRecord::dimensions` returns `Option<(u32, u32)>`, not
  `Option<(u16, u16)>` (#1080, audit r04-W42). `num_bytes_constraint_info` is a 6-bit field,
  so a `general_constraint_info` of more than 8 bytes (up to 502 bits) did not fit a `u64`:
  the reader rejected it with `n > 64`, failing the whole `vvcC` and with it the whole VVC
  track — and `decode_vvc_sps` likewise rejected any SPS with `gci_present_flag == 1`, which
  is ordinary in the field. The SPS reader now steps over the `general_constraint_info()`
  block exactly (ITU-T H.266 §7.3.3.2) instead of rejecting it, and the payload is carried as
  bytes. `dimensions()` widened because `sps_pic_width_max_in_luma_samples` is `ue(v)`: a
  `u16` cast reported a wrapped geometry (65 536 → 0). A caller converting to the sample
  entry's `u16` field uses `try_from`.
- **`sps::rfc6381_vvc1` takes the constraint bytes as `&[u8]`, not a `u64`**, and
  `VvcPtlRecord` serialization validates `general_constraint_info` (#1080, audit r04-W42).
  The `u64` argument could not represent a constraint block wider than 64 bits, so it went
  with the `Vec<u8>` field; a caller must pass `&ptl.general_constraint_info`. A record whose
  `general_constraint_info` is shorter than its `num_bytes_constraint_info` is now
  `Error::InvalidValue` on serialize instead of panicking on an out-of-bounds index. The SPS
  reader also skips the exact reserved-bit count of `general_constraints_info()` (ITU-T H.266
  §7.3.3.2: `gci_num_additional_bits - (n > 5 ? 6 : 0)` `gci_reserved_bit`s) instead of
  skipping none for a count of 1..=5.
- **Pass-through demuxers normalise NAL length prefixes to the crate's 4-byte form and say so
  in the config they emit** (`WebmDemux`, `FlvDemux`, `StreamingFlvDemux`) (#1080, audit
  r04-W43). An `avcC`/`hvcC` declares its NAL length-prefix size as `lengthSizeMinusOne + 1`
  (ISO/IEC 14496-15 §5.3.3: 1, 2 or 4 bytes), and these demuxers carried a block's payload
  verbatim — but the rest of the pipeline (`iter_length_prefixed_nals`, keyframe detection,
  the TS/RTP writers) is fixed at 4 bytes, so a 2-byte-length source parsed every sample as
  garbage lengths and produced a corrupt stream. New `annexb::normalise_nal_length_size` /
  `iter_length_prefixed_nals_with` rewrite a sample's prefixes, and the emitted
  `AVCDecoderConfigurationRecord`/`HEVCDecoderConfigurationRecord` now carries
  `length_size_minus_one = 3` so a fMP4/CMAF/TS mux describes the samples it actually has
  (previously it kept the source's value, promising 2-byte lengths over 4-byte samples). The
  framing is validated for every length size, including the canonical 4 (a declared length
  past the buffer is an error rather than a silent pass-through); a length size other than 1,
  2 or 4 is an error — 3 (`lengthSizeMinusOne = 2`) is reserved by §5.3.3, so it is rejected
  rather than guessed at.
- **`Fmp4Demux` and `ProgressiveDemux` normalise an AVC/HEVC track's NAL length prefixes the
  same way** (`media::normalise_track_nal_lengths`) (#1080, audit r04-W43). Both carried a
  sample's bytes verbatim, so an fMP4 whose `avcC`/`hvcC` declared `lengthSizeMinusOne` 0 or 1
  gave the IR 1-/2-byte-prefixed samples while every downstream consumer
  (`iter_length_prefixed_nals`, keyframe detection, the TS/RTP writers) is fixed at 4 bytes —
  a corrupt remux. The samples are now rewritten and the reported config's
  `lengthSizeMinusOne` set to match; a track whose samples then fail to walk (a truncated
  prefix, a declared length past the buffer) is skipped with a reason rather than passed on.
- **`vpcC` boxes whose FullBox version is not 1 are now rejected outright** (#1080, audit
  r04-W44). The VP Codec ISO Media File Format Binding v1.0 declares
  `FullBox('vpcC', version = 1, 0)` and deprecates version 0, publishing no v0
  syntax for the record. The parser previously accepted any
  version and always read the v1 layout, so a **version-0 box (written by some early
  ffmpeg/libwebm muxers) parsed to wrong bit depth / chroma / colour values and was then
  re-serialized as v1**. Such boxes are now `Error::InvalidValue` on both parse and
  serialize, so media that used to demux (incorrectly) no longer parses at all — the intended
  behaviour, since a guessed layout is worse than a clear refusal. `Vp9ConfigurationBox`
  loses the two `color_space` / `transfer_function` fields that existed only for that
  undocumented layout, so a caller constructing the struct must drop them. `bit_depth` (4
  bits) and `chroma_subsampling` (3 bits) are written through the checked `fit_bits` helper,
  so an over-range value is `Error::FieldOverflow` instead of shifting bits out of the byte or
  corrupting `videoFullRangeFlag`. A `codecInitializationDataSize` that overruns the box is
  `Error::BufferTooShort` rather than a silent `min(len)` truncation.
- **Every serializer writes its reserved/`pre_defined` bytes as zeros instead of skipping
  them** (audit r04-W45). `Serialize::serialize_into` accepts any `&mut [u8]`, so a reused or
  dirty output buffer kept whatever was there: `VisualSampleEntry`'s 6 + 16 reserved bytes and
  the audio `SampleEntry`/`AudioSampleEntry` 6 + 8 + 4 reserved/`pre_defined` bytes
  (`sample_entries.rs`), the `stpp`/`wvtt` 6 reserved bytes (`subtitle_entries.rs`), `mvhd`'s
  reserved(10)/`pre_defined`(24), `tkhd`'s reserved(4)/reserved[2](8)/reserved(2), `mdhd`'s
  quality(2), `hdlr`'s `pre_defined`(4)+`reserved[3]`(12) and `smhd`'s reserved(2)
  (`init_segment.rs`), and the `vpcC`-style bit writer used by the VVC PTL record
  (`vvc_config.rs`, which OR-ed set bits and left alignment padding untouched) all emitted
  garbage, which a conformance validator rejects. Each site now zeroes the range it advances
  over, and a dirty-buffer test covers `mvhd`, `tkhd` (v0/v1), `mdhd`, `hdlr`, `smhd`, `vmhd`
  and every audio sample-entry FourCC.
- **The manifest XML tokenizer ends a start tag at the first `>` outside a quoted attribute
  value, and resolves numeric character references in attribute values** (audit r04-W46). XML
  1.0 §2.4 requires only `<` and `&` to be escaped in an attribute value, so a `>` there is
  legal raw — but the tag scan stopped at it, truncating a DASH `SegmentTemplate@media` or a
  `ContentProtection` value (and every later event was misparsed). Numeric references
  (`&#38;`, `&#x26;`) were also left literal, so a template written with them resolved to a
  URL containing `&#38;`; attribute values now use the same resolution rule as text content.
  A reference candidate also ends at the next `&` as well as the first `;`, so a bare `&`
  before a later valid reference (`"a & b &amp; c"`) no longer consumes it as text.
  A numeric reference outside XML 1.0 §2.2's `Char` production (a zero code point, a bare
  control character, a surrogate, anything above `#x10FFFF`, or a leading `+`/`-`) is left
  verbatim rather than decoded into an illegal character, and the reference scan advances past
  the terminating `;` (or the whole malformed `&`-run) every iteration, so it is linear in the
  input rather than rescanning each `&`.
- **`RtpPacketiser` now stamps each access unit's RTP timestamp with the sample's
  `pts`, not its `dts`** (audit r04-W29). RFC 6184 §5.1 makes the RTP timestamp
  the sampling instant, i.e. the presentation time, of the content, and has
  receivers use it to synchronize the display process. On a
  B-frame stream the two differ substantially (`fixtures/ts/h264/high.ts`: 12 of
  its 15 samples), and stamping decode times made a receiver present frames in
  decode order at the wrong instants.
- **`RtpPacketiser` fragments an AAC access unit that exceeds the payload budget
  instead of refusing it** (audit r04-W31). RFC 3640 §3.2.3.1 requires it — one
  fragment per packet, all sharing the AU's timestamp, marker on the last — and
  §3.2.3.2 makes the AU-header's `AU-size` the size of the *entire* AU rather than
  of the fragment, which is exactly what lets a receiver reassemble. Such an AU is
  the ordinary case for high-rate audio (a 640 kb/s 5.1 frame is ~3.7 kB), and a
  track carrying one previously failed to packetise at all.

- **`RtpPacketiser` gives every stream its own SDP payload type.** A payload type is
  a session-wide binding (RFC 3551 §6 reserves 96-127 "for dynamic assignment"), but
  only "has a video track been seen" was tracked, so a third video (or audio) track
  reused `video_pt + 2` — colliding with the second track's type — and `96 + 2 = 98`
  collided with `DEFAULT_KLV_PT`. Allocation now walks the dynamic range from the
  configured bases (96 video, 97 audio by default, both still honoured for the
  common single-video/single-audio session) and never reuses a value, erroring with
  `Error::InvalidInput` if a session needs more than the 32 dynamic types. The
  generated SDP's `a=rtpmap` therefore binds each stream exactly once.
- **The generated SDP gains a session-level `c=` line** (RFC 4566 §5.7: "A session
  description MUST contain either at least one `c=` field in each media
  description or a single `c=` field at the session level"). Without it a strict
  parser had no connection data to resolve and rejected the description. The
  address is `LOCAL_CONNECTION_ADDRESS` (the loopback the `o=` line already names);
  `build_sdp_with_connection` is new for a caller that transmits elsewhere.

- **`rtp::RtpInputStream` is `#[non_exhaustive]` and can no longer be built by struct
  literal** — use `RtpInputStream::new(kind, packets)` plus `with_clock_rate`/
  `with_config`, which also validate kind/clock/config agreement (see below). It
  gains `clock_rate` and `config` fields on top of that, and the batch
  `RtpDepacketiser` now describes each depacketised track with its own payload
  format, RTP clock and codec config (audit r04-W30). An RTP timestamp is a count
  in the stream's own clock (RFC 3550 §5.1), but every track the depacketiser
  returned was declared AVC at the 90 kHz video clock — so an AAC stream came back
  as a 90 kHz video track whose durations were the audio sample counts (1024 per
  frame, not 1920), and any packager consuming it wrote a video sample entry for
  audio. `Media`'s movie timescale was `0` for the same reason and is now the video
  clock. `RtpInputStream::new`/`with_clock_rate`/`with_config` build the struct
  (`#[non_exhaustive]`, so its fields are no longer directly constructible).
  An AAC stream with no `config` is now `Error::InvalidInput` rather than silently
  described by an invented AVC config: RTP carries no codec config, so a caller
  must supply the SDP's `config=` parameter (RFC 3640 §4.1). A zero `clock_rate` is
  rejected for the same reason. **An AAC stream's clock rate is taken from its
  config's own sample rate** — RFC 3640 §3.1 defines an MPEG-4 audio stream's RTP
  clock as its sampling rate, so `with_config` sets it and the
  `DEFAULT_AAC_CLOCK_RATE` (48000 Hz) constructor placeholder is replaced; a rate
  asserted with `with_clock_rate` that disagrees with the config, a non-90 kHz
  clock on an AVC config, and a `kind` that disagrees with the config's variant are
  each `Error::InvalidValue`/`Error::InvalidInput` rather than silently timed at
  whichever value happened to win. A caller constructing the struct literally must
  add the two fields (plus the private explicit-clock flag).

- **`StreamingFlvDemux` now emits `DemuxEvent::TrackUpdated` when a publisher re-sends a track's
  sequence header, carrying the new codec config** (FLV/RTMP ingest). Previously the second and later
  sequence header was ignored, so an encoder that changed resolution, profile, sample rate or
  channel count mid-publish (routine for OBS/ffmpeg) kept reporting the stale config and every
  downstream init segment described a stream that was no longer being sent. `TrackUpdated` was
  documented as never changing `config`; it can now, and a consumer must treat it as "reload the
  init segment" (#1079, audit r04-W13). `DemuxEvent::TrackUpdated`'s doc is updated accordingly.
- `FlvDemux::unpackage` and `StreamingFlvDemux::feed` return
  `FlvError::Codec(Error::InvalidInput)` for an AVC sequence header whose SPS decodes to a width or
  height that does not fit the IR's `u16`. An SPS's `pic_width_in_mbs_minus1` is an unbounded
  `ue(v)`, so a 65 536-wide SPS previously came back as a track claiming width 0 (#1079, audit
  r04-W38).
- **`FlvMux::package` now returns `FlvError::Codec(Error::InvalidInput)` for a composition offset it
  cannot represent and for a zero track timescale**, rather than writing a truncated or flattened
  value. An offset outside `CompositionTime`'s signed 24-bit millisecond field (Annex E §E.4.3.2)
  used to be written with its low 24 bits, describing a moment the sample is not at; and a track
  whose `TrackSpec::timescale` is 0 made every tag's `Timestamp` 0, flattening the whole file onto
  one instant (#1079, audit r04-W12). A zero timescale is reachable: `RtpDepacketiser` has produced
  such tracks (audit r04-W30).
- `rtmp::RtmpError` gains the `Amf0TooDeep { depth }` variant. The enum is `#[non_exhaustive]`, so
  this is an additive change for matching callers, but an exhaustive `match` over it outside this
  crate (allowed only via a wildcard arm) now has a case it did not before (#1079, audit r04-W27).
- **Several paths that previously returned a value now return an error**, because accepting the
  input produced a box/header that misdescribed itself. Each is listed again under `### Fixed` with
  its full rationale:
  - `FlacSpecificBox::parse` rejects a `dfLa` metadata block whose declared 24-bit length runs past
    the end of the box, and a first block that is not STREAMINFO (r04-W17).
  - `BoxHeader::serialize_into` rejects a `uuid` header with no `usertype`, a header with
    `size == 1` but no largesize, and a compact header whose `size` exceeds 32 bits (r04-W8).
  - `ColourInformationBox::serialize_into` rejects a `nclx` `colr` with no `nclx` params (r04-W39).
  - `ESDescriptor::serialize_into` rejects a `streamDependenceFlag`/`URL_Flag`/`OCRstreamFlag` that
    disagrees with its field (r04-W24).
  - `Ec3SpecificBox::serialize_into` rejects `substreams.len() != num_ind_sub + 1` (r04-W6).
  - `webm_demux::WebmDemux` rejects a laced block whose declared lace sizes do not
    describe its payload (r04-W40).
- **`klv::crc16_ccitt` is removed, replaced by `checksum_bcc16`** (audit r04-W10). The
  name documented the wrong algorithm: MISB ST 0601 tag 1 is a running 16-bit sum, not a
  CRC (§5.5/§7.1). A caller that used `crc16_ccitt` directly should call `checksum_bcc16`
  instead; its result is deliberately different.
- **`klv::UasLocalSet::serialize_with_checksum` writes a different (correct) tag-1 value**,
  so byte-for-byte comparisons against a packet this crate produced before the change will
  differ — as will `verify_checksum`'s verdict on any real ST 0601 stream, which it now
  accepts (r04-W10).
- **`dash_parse::Mpd` gains a `base_url: Option<String>` field**, and
  `dash_parse::Period`, `AdaptationSet` and `Representation` each gain one
  (`BaseURL`, §5.3.9.2), and `Mpd::parse` now resolves
  `SegmentTemplate` inheritance attribute-by-attribute rather than whole-element, so the
  `segment_template` a caller reads is the merged effective one (r04-W11). A struct literal
  for any of the four must add the new field; code that relied on a child's template
  *replacing* its parent's now sees the inherited values, which is the spec behaviour.
  `Mpd::base_url_chain` and `Mpd::resolve_segment_url` are new.
- `ps_demux::PsDemux` emits one track per `private_stream_1` substream rather than one per
  `stream_id`, so a PS whose 0xBD stream multiplexes several substreams now yields several
  tracks (and skips substreams that are not AC-3) (r04-W19). Its signatures are unchanged,
  but a video stream whose reassembled Annex B data exceeds `au::AccessUnitSplitter`'s
  buffered-NAL cap is now an error rather than a silently absent track (r04-W21).
- `au::AccessUnitSplitter::push` now returns `Result<()>`: a stream whose open NAL or assembled
  access unit grows past a 64 MiB cap without completing is rejected instead of buffering without
  limit (`Error::InvalidValue`). The bound is far above any real coded picture, so a conformant
  stream never reaches it (#1079, audit r04-W3).
- `mp4esds` descriptor types now record the wire width of their size varint and every uncommon
  sub-descriptor, and `ESDescriptor` presence is derived from its fields. `DecoderSpecificInfo`,
  `SLConfigDescriptor` and `DecoderConfigDescriptor` gain a `size_width: usize` field;
  `DecoderConfigDescriptor` and `ESDescriptor` gain `unknown_descriptors: Vec<UnknownDescriptor>`
  (new public type); `ESDescriptor` gains `size_width`. Constructors `DecoderSpecificInfo::new`,
  `SLConfigDescriptor::new`/`predefined_two`, `DecoderConfigDescriptor::new` and
  `ESDescriptor::new` cover the common MP4-storage shapes. An `esds` authored with minimal
  (GPAC/Apple/Bento4) size varints previously always re-serialized with the 4-byte expanded form, so
  it grew on every round trip; unmodelled sub-descriptors (e.g. the
  `ProfileLevelIndicationIndexDescriptor` 0x14, an IPI pointer or language descriptor) were dropped
  entirely; and a `streamDependenceFlag`/`URL_Flag`/`OCRstreamFlag` set without its field made the
  declared descriptor size count bytes that were never written, misframing the descriptor while
  still returning `Ok` (now `Error::InvalidValue`) (#1079, audit r04-W24).

- `ac3::Ec3SpecificBox` gains a `reserved_tail: Vec<u8>` field (ETSI TS 102 366 §F.6.2.14) and its
  serializer now returns `Error::InvalidValue` when `substreams.len() != num_ind_sub + 1`, because
  §F.6.1 derives the independent-substream count from `num_ind_sub` — a mismatched struct previously
  serialized to a `dec3` that parsed back differently. The tail is captured verbatim on parse, so a
  Dolby Atmos `dec3` (whose extension signalling lives in those reserved bytes) now survives a
  parse/serialize round trip instead of being dropped (#1079, audit r04-W6).
- `ac3`'s `chanmap`->`chan_loc` derivation is corrected against ETSI TS 102 366 §E.1.3.1.8 / §F.6.2.13:
  Table E.1.4 numbers its bits **MSB-first** (bit 0 sits in the most significant bit of
  the `chanmap` field), so the previous `1 << n` test read every location mirrored. The `bsi()` walk
  also gates the programme-mix block on `strmtyp == 0x0` rather than "not a dependent stream", since
  `strmtyp == 0x2` is an AC-3-derived *independent* stream with no programme-mix block. Both tables
  and the `bsi()` structure are transcribed with clause citations in
  `private/specs-verified/mpeg/transmux/codec/eac3-bsi-chanmap.md`. (#1079, audit r04-W5)
- `ac3::Ec3SyncframeInfo` gains `chanmap: Option<u16>` and `bsmod: u8`;
  `Ec3SyncframeInfo::into_dec3` and the new `Ec3SpecificBox::from_syncframes` both return `Result`.
  They take the syncframes of a **single access unit** (`Ec3SyncframeInfo::from_es_first_au`) so
  dependent substreams are folded into `num_dep_sub`/`chan_loc` and `num_ind_sub` is §F.6.2.3's
  "substreamID of the last independent substream". Previously the count came from the writing
  frame's own `substreamid`, `num_dep_sub` was always 0, `chan_loc` always `None`, and `bsmod` was
  hardcoded 0 — so a 7.1 DD+ stream was signalled as 5.1 with an inflated substream count. Feeding
  a whole demuxer backlog (N repeated access units -> N substreams, `data_rate` summed) is what
  `ts_demux` did and produced a `dec3` its own serializer rejects; a dependent-only or empty slice
  now returns `Error::InvalidValue` rather than that unserializable box (#1079, audit r04-W5).

- **`sample_aes::ExtXKey::to_tag` now returns `Result<String>`** (was
  `String`), and the inherent `Display` impl for `ExtXKey` is removed
  (issue #1140 / audit r05-W10, T12): `uri`/`keyformat`/
  `keyformatversions` are caller-supplied (often assembled from a
  key-server request) and previously went straight into the tag with no
  validation, so a `"`, CR or LF in any of them terminated the attribute
  list and injected arbitrary playlist tags. `to_tag` now builds through
  `broadcast_hls::AttrValue`'s checked constructors and the shared
  `broadcast_hls::render_attribute_list` (the single workspace attribute
  renderer this issue introduced), returning the new
  `Error::HlsAttrValue` for an invalid value instead.
- Serializers now return an error, instead of silently truncating, when a length, count, or
  offset does not fit its wire field (#1129). `Error` gains a new `FieldOverflow` variant; several
  previously-infallible builders (`transmux::rtmp::write_chunks`, `MessageHeader::write_into`,
  `OutTag::write_into`, `HevcNalUnit`/`HevcNalArray::serialize_into`, `drm::playready_pro`/
  `playready_pssh`) now return `Result` for the same reason.
- `cenc::SampleAuxInfoSizesBox` and `init_segment::SampleSizeBox` gain a `sample_count: u32`
  field. Previously the uniform-size form (`default_sample_info_size`/`sample_size != 0`) derived
  the wire `sample_count` from the always-empty per-sample table, so it silently collapsed to 0 on
  every parse -> serialize round trip of a real whole-sample-protected or constant-bitrate track
  (#1013, #1018).
- `init_segment::Mp4aSampleEntry` gains a `codec_type: [u8; 4]` field recording the real sample
  entry four-CC (`mp4a` or `enca`); serialize previously hard-coded `mp4a`, silently re-labelling a
  CENC-protected (`enca`) audio track as clear (#1017).

- **`StreamingTsDemux` now emits `DemuxEvent::TrackUpdated` when a TS track's
  in-band codec configuration actually changes mid-stream, and drops — rather
  than delivers — access units damaged by a continuity-counter gap**
  (#1080, audit r04-W49/W51). Both are visible behaviour changes for a consumer,
  which is why they are listed here as well as under `### Fixed` below.

  **`TrackUpdated` from TS.** Codec-config recovery used to be single-shot for
  the life of a stream, so a mid-stream SPS/PPS or AAC-config change (an SD↔HD
  ad break, a re-encode, a multiplex reconfiguration) left the track labelled
  with its original `avcC`/`hvcC`/`esds`. Now an AVC/HEVC track whose
  accumulated parameter sets change, or an AAC track whose
  `audioObjectType`/`samplingFrequencyIndex`/`channelConfiguration` change,
  raises `DemuxEvent::TrackUpdated` with the same `track_id` and the new config
  — the two-source contract `DemuxEvent::TrackUpdated` already documented for
  FLV. A consumer that rebuilds its init segment only on `TrackAdded` will now
  miss such a change; `TrackUpdated` means "reload the init segment / rebuild
  the sample entry". An **unchanged** repeat emits nothing, so the event rate
  stays low (encoders resend their headers on every keyframe).

  **Damage-aware delivery.** An access unit is dropped rather than delivered
  truncated when either of two things is true, and only these two:

  1. a continuity-counter gap landed on one of **its own** packets (a gap on a
     continuation packet: those bytes provably belong to it); or
  2. it is a **bounded** PES (`PES_packet_length != 0`) that arrived shorter
     than its own header declared — no continuity-counter evidence is needed for
     this one, since the declared length settles it outright.

  A legal §2.4.3.3 duplicate packet is discarded before it reaches the
  reassembler (it used to be detected for the CC check and then fed in anyway,
  duplicating 184 payload bytes inside the access unit under construction). A
  stream with genuine CC gaps therefore yields **fewer samples than before** —
  the damaged ones are gone rather than corrupt.

  A `discontinuity_indicator` is **not**, by itself, a reason to drop anything.
  It marks where the source's time base changes, and a normal HLS or splice seam
  has an intact last unit of the old segment immediately before it; treating the
  indicator as damage lost that unit at every seam. When the indicator lands on
  a *continuation* packet it coincides with a gap and rule 1 applies as usual.

  **Documented tradeoff (unbounded PES at a CC-jump boundary).** A
  `payload_unit_start` ends the previous unit, so a counter restart there is the
  ordinary segment-concatenation shape and is not damage. For an **unbounded**
  PES (`PES_packet_length == 0`, what every video PES uses) that also means an
  access unit which really did lose its tail is indistinguishable from one that
  ended cleanly, and it is delivered. H.222.0 gives no length to tell them
  apart: the alternative — dropping every unit that precedes a counter jump —
  loses a whole access unit at every seam instead of occasionally carrying a
  short one. A bounded PES has no such tradeoff.

  **ADTS channel count.** `CodecConfig::Aac`'s `channel_count` for a TS AAC
  track now maps `channel_configuration` through ISO/IEC 14496-3 Table 1.19
  instead of using the raw field: configuration 7 reports **8** (7.1) where it
  used to report 7, and configuration 0 (an in-band `program_config_element`,
  which this crate does not decode) reports **0** — "not derivable", never a
  fabricated count, matching `flv_stream`'s convention. A caller that treated 0
  as "mono" must check for it.

  **Signalled-discontinuity rebase.** A TS track's decode timeline is now
  rebased at a signalled discontinuity so `dts` stays monotonic across a splice;
  previously every downstream muxer could write negative or zero deltas there.
  The rebase is **scoped to the signalling program**: per ITU-T H.222.0
  §2.4.3.5 a system time-base discontinuity is signalled on the program's
  `PCR_PID`, so only that program's elementary streams are lifted and a
  multi-program multiplex leaves the other services' timelines untouched. The
  lift is non-negative and one nominal frame period past the last stamp emitted
  (never a reduction, so a forward splice survives as the real gap it is), and
  the frame period it uses is the **median of the last five** plausible
  inter-access-unit steps, capped at one second — so a single late access unit
  or an 8-second splice cannot become "the frame period" for the frames that
  follow.
- DASH writer: `xs:duration` attributes are the shortest ISO 8601 form (`PT2.0S` -> `PT2S`, `PT0.0S` -> `PT0S`, `PT3.0S` -> `PT3S`, `PT90.0S` -> `PT1M30S`); equal durations, different bytes.
- `dash_parse::parse_iso8601_duration` now checks the XML Schema 1.1 `xs:duration` lexical space (then converts with `jiff`) instead of hand-splitting. Every valid form representable as an unsigned `Duration` is accepted (including seconds fractions longer than nine digits, truncated to nanoseconds as before: `PT3.6666666666666665S`). Accept/reject changes vs the previous parser, with examples:
  - now rejected, were accepted: a unit with no digits (`PTS`, `PTHS`, `PTMS` read as zero), `PT.5S` (XSD needs a digit before the point), a `+` sign (`PT+1S`, `P+1D`), and magnitudes beyond `jiff`'s span limits (`PT999999999H`, `P999999999999D`: the old parser saturated; they are now `InvalidDuration`, never a panic).
  - unchanged rejections (still `InvalidDuration`): lower-case designators (`PT1h30m`, `Pt1S`), weeks (`P1W`), fractions on hours/minutes (`PT1.5H`), the comma separator (`PT1,5S`), calendar units (`P1Y`, `P1M`, `P1Y2M3DT4H5M6.7S`: lexically valid but a `Duration` has no calendar), negative durations (`-PT1S`: valid XSD, `Duration` is unsigned), trailing garbage and mis-ordered units.
- `rtp::base64_decode` is stricter than the pre-crate decoder: input whose length is 1 mod 4 (`QUJDR`) is an error (the stray character used to be dropped silently), and `=` anywhere other than as the final one or two characters (`Zm9v=YmFy`, excess padding `Zg===`) is an error. Padding stays optional and non-zero trailing bits stay tolerated.
- CLI `--key` hex now rejects a `+`/`-` sign and non-ASCII input (it used to accept the sign, and panic on non-ASCII).

- `ESDescriptor::parse` now reads the bytes `Serialize` writes — `ES_DescrTag` + expandable-size varint + body — instead of the body alone, so the public `Parse` impl no longer misreads that framing as `ES_ID`/flags/`URLlength` and silently truncates the descriptor chain; an `esds` carrying a `URLstring` longer than ~100 bytes (up to the 255 its 8-bit `URLlength` allows, ISO/IEC 14496-1 §7.2.6.5) no longer fails parse with a spurious `BufferTooShort` (#1148).
  **Breaking (migration):** the *input contract* of the public `Parse` impl changed: it used to read
  the bare descriptor body and now reads the framed bytes `Serialize` writes (`ES_DescrTag` +
  expandable-size varint + body). A caller that previously fed `ESDescriptor::parse` the bare body
  (the bytes after a manually stripped tag/size prefix) must now pass the framed bytes instead, or
  keep parsing through `EsdsBox::parse_body`/`parse_box`, which strip the box and FullBox framing
  themselves and pass exactly what this impl expects. The only in-workspace caller was
  `EsdsBox::parse_body` (`esds` box path); no other crate, example, fuzz target or binding calls
  `ESDescriptor::parse`. Feeding bare-body bytes now returns `InvalidValue { field:
  "descriptor_tag" }` (or a silently misread result if the first body byte happens to be `0x03`).
- `ESDescriptor::parse` rejects a non-UTF-8 `URLstring` with `InvalidValue { field: "URLstring" }`
  instead of decoding it lossily: ISO/IEC 14496-1 §7.2.6.5 defines the field as UTF-8 (ISO/IEC
  10646-1), and a lossy decode (0xFF -> U+FFFD) silently broke byte-identical round trips (the
  re-serialized bytes differed, and 765 replacement bytes from a 255-byte input overflowed
  `URLlength`). A wire `esds` with an invalid URL byte failed to round-trip before and now fails to
  parse at all (#1148 E).

## [0.24.1] - 2026-08-30

### Fixed
- **OOM guards** for unbounded wire-driven allocations:
  - **#987**: `progressive_demux` `total_samples` (stsc × stco/co64 sum) now
    bounded against file size; protects 7 downstream capacity-sized allocations.
  - **#988**: `sample_groups` sgpd/sbgp/subs `entry_count` now guarded by
    `bounded_entry_count` against remaining buffer length.
  - **#983**: `movie_fragment` trun `sample_count` now guarded by
    `bounded_entry_count` against remaining buffer and per-sample field size.
- **Parse panic guards**:
  - **#989**: `cenc::SchemeInformationBox::parse` and
    `ProtectionSchemeInfoBox::parse` panicked on input shorter than `BOX_HDR`.
    Now returns `BufferTooShort` instead.
- **Silent truncation/overflow fixes**:
  - **#996**: `composition_offset()` bare `as i32` cast → clamped to `i32` range.
  - **#997**: AVC width/height bare `as u16` → `.min(u16::MAX as u32) as u16`,
    matching the HEVC path.
  - **#981**: ADTS frame_len bare `as u16` → 13-bit max validation (8191).
  - **#984**: AMF0 string length bare `as u16` → `u16::MAX` length check with
    error on overflow.
  - **#998**: WebM `CLUSTER_TIMESTAMP` uses `i64::try_from`; `cluster_ts + rel_ts`
    uses `checked_add` with error on overflow.
- **MKV u64 offsets** (#995): `running_offset`/`pos_info`/`pos_tracks`/
  `cluster_offsets` widened from `u32` to `u64`, preventing wrap on files > 4 GB.
- **Reserved field zeroing** (#986): mvhd/tkhd `serialize_into` now zero-fills
  all reserved byte regions instead of skipping them with `c += N`.
- **CENC seig detection** (#990): content using `seig` sample-group key rotation
  (ISO/IEC 23001-7 §12.2) is now detected and explicitly rejected with
  `Error::UnsupportedFeature` instead of silently decrypting with the wrong key.
- **mdat lower-bound validation** (#991): `data_offset` values pointing into the
  moof itself (below mdat payload start) are now rejected.
- **Splice match_tracks non-injective mapping** (#992): track matching now
  tracks claimed indices, preventing two source tracks from mapping to the
  same destination track in dual-audio content.
- **Repackage presentation_times** (#993): now uses each sample's absolute
  `dts` when available, falling back to the running-sum accumulator only when
  a sample has no explicit dts.
- **LL-DASH Timeline addressing** (#994): `inject_ll` now matches both
  self-closing `<SegmentTemplate …/>` and non-self-closing
  `<SegmentTemplate>…</SegmentTemplate>` (Timeline/`$Time$` addressing).

## [0.24.0] - 2026-08-11

### Fixed
- Six audit findings in the fMP4/CMAF/CENC parse paths, all reachable from
  ordinary or malformed third-party media (no fuzzing required):
  1. **`cenc::TrackEncryptionBox::parse_body` panicked** on a `tenc` body of
     exactly 19 bytes: the minimum-length guard undercounted the fixed
     1-byte fields ahead of the 16-byte `default_KID` by one
     (ISO/IEC 23001-7:2016 §12.2.2), so a 19-byte body passed the guard and
     then panicked slicing the KID at offset `4..20`. The guard now requires
     the correct 20 bytes.
  2. **`sample_entries::find_config_box` panicked** on a config-region child
     box declaring a wire `size` (ISO/IEC 14496-12:2015 §4.2) larger than
     the region actually holding it. The returned slice is now clamped to
     the region's remaining length, matching the bound
     `init_segment::parse_stbl_children` already applied to its own child
     walk.
  3. **`init_segment::parse_stbl_children` silently discarded malformed
     `stts`/`ctts`/`stsc`/`stsz`/`stco`/`co64`/`stss` boxes**, defaulting
     each to an empty typed box that falsely claimed the table had zero
     entries — the same defect issue #952 fixed for `stsd`. All seven now
     get the `stsd` arm's treatment: kept as raw bytes
     (`StblChild::Opaque`) so the real parse error survives; a new
     `progressive_demux::find_stbl_child` helper re-parses a same-four-CC
     `Opaque` box to recover that error at the point of use, so a corrupt
     sample table now fails the carrying track loudly (visible in
     `Media::skipped`) instead of silently behaving as absent or empty.
  4. **Seven wire-count-driven `Vec::with_capacity` sites in
     `init_segment.rs`** (`dref`/`stsc`/`stsz`/`stco`/`co64`/`stss`/`stsd`)
     allocated on an untrusted `u32` entry count *before* validating it — a
     16-byte `co64` declaring `count = 0xFFFFFFFF` asked for ~32 GB up
     front. A new `bounded_entry_count` helper caps the count against what
     the remaining buffer could actually hold, computed before any
     allocation (the same discipline `cenc::SampleEncryptionBox::parse_body`
     already applied to `senc`'s `sample_count`); the per-iteration bounds
     checks these parsers already had make this a pure allocation-size fix,
     not a behavior change for any input that parsed successfully before.
  5. **`ll_hls.rs` divided by the anchor track's timescale with no zero
     guard** in three places (`part_target_secs`, whole-segment duration,
     part duration) — `ts_hls.rs` already guards the identical computation
     with `.max(1)` at every call site; `ll_hls.rs` now does too. A
     malformed zero `mdhd.timescale` used to turn these into
     `f64::INFINITY`/`NaN`, rendered verbatim into `#EXT-X-PART-INF`/
     `#EXT-X-PART`/`#EXTINF` — a wrong value shipped to every client with no
     panic to flag it.
  6. **`repackage::anchor_index` only recognised `CodecConfig::Avc` as a
     video anchor**, so HEVC/AV1/VVC-only media (all supported elsewhere in
     this crate) fell through to `unwrap_or(0)` — track 0, which may be
     audio, cutting `Media::trim`/resegment boundaries on audio "keyframes"
     instead of real video IDRs, on ordinary well-formed input. It now
     delegates to the shared `segmenter::choose_anchor` (first video track
     of any codec, else the first anchor-capable track; the same fix issue
     #628 made for `Segmenter`/`ts_hls`), so `Repackage` and `Segmenter`
     can no longer disagree on which track anchors segmentation. A media
     with no anchor-capable track at all is now a named `Error::InvalidInput`
     instead of an unchecked index-0 fallback.
- `Fmp4Demux` dropped an entire H.264 video track when a High-profile `avcC`
  omitted its optional ISO/IEC 14496-15:2017 §5.3.3.1.2 trailer
  (`chroma_format`/`bit_depth_*`/`sps_ext`) — a real DASH-IF `livesim2`
  capture does exactly this, and ffmpeg reads it without complaint (issue
  #952). Two defects, both fixed:
  1. `avc_config::AVCDecoderConfigurationRecord::parse` read the trailer
     unconditionally whenever `profile_indication` was in the High-profile
     family (100/110/122/244), even with zero bytes remaining. It is now
     read only when at least one byte remains, leaving `chroma_format`/
     `bit_depth_luma_minus8`/`bit_depth_chroma_minus8` `None` (never an
     invented default) when the encoder omitted it; `Serialize` mirrors this
     so a trailer-less record round-trips without growing one back.
  2. `init_segment::parse_stbl_children`'s `stsd` arm swallowed a parse
     failure into a blank placeholder (`entries: Vec::new()`), which cost
     the *entire* track and surfaced only a generic "expected box: stsd
     entry" — hiding which field actually failed and why. A `stsd` that
     fails to parse is now kept as raw bytes (`StblChild::Opaque`);
     `media::track_spec_from_trak` re-parses those bytes so the real error
     reaches `Media::skipped`'s `SkippedTrack::reason` (shared by
     `Fmp4Demux` and `ProgressiveDemux`, both of which call
     `track_spec_from_trak`).
  Audited `hvcC`/`vvcC` for the same shape: `hvcC`'s chroma/bit-depth fields
  are unconditionally mandatory per ISO/IEC 14496-15:2017 §8.3.3 (no `if`
  gate at all); `vvcC`'s optional PTL block is already gated by an explicit
  on-the-wire `ptl_present_flag` that `VvcDecoderConfigurationRecord::parse`
  correctly branches on. Neither has this bug.

### Changed
- Internal-only duplication-audit consolidation, no behaviour or public API
  change:
  - `ts_demux`'s 33-bit PTS/DTS wrap-unroll (`unwrap_ts`) now delegates to
    `broadcast_common::clock33::unwrap_delta` — the shared owner of this
    math (also used by `timed-metadata`, `media-doctor`, `compliance-probe`,
    which previously each hand-rolled their own copy). `transmux`'s own
    algorithm was already the correct, bidirectional one; nothing about its
    behaviour changes here.
  - The six independent MSB-first bit-extraction loops in `bitreader`
    (RBSP/Exp-Golomb), `mpegh`, `vvc_config`, `ac3`, `dts`, and `aac_asc` now
    all delegate the actual bit extraction to
    `broadcast_common::bits::BitReader` (already reused by
    `dvb-t2mi`/`rdd29`/`st291`) instead of re-implementing the same loop six
    times; a bit-order/overrun fix there now reaches all of them. Each
    module keeps its own bounds-checking, error type, and higher-level
    semantics (Exp-Golomb, MHAS escaped-value coding, etc.) exactly as
    before — only the innermost extraction moved.
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.

## [0.23.1] - 2026-08-08

**Note:** this was cut as a *patch* release while also adding public API
(`flv_sequence_header_payloads`/`flv_frame_payloads`/`FlvPayload`/
`FlvPayloadKind`, below) — a minor by this workspace's own 0.x scheme. That
mismatch is what produced the understated-floor bug fixed under `multimux`
(its `push::rtmp` called these functions while multimux's manifest still
declared `transmux = "0.23"`, which resolves to 0.23.0 and does not have
them). Recorded here so the next release does not repeat the mistake of
shipping additive API as a patch.

### Added
- `MkvMux` — a Matroska (MKV) container muxer, the exact inverse of
  `WebmDemux`: EBML header + `Segment` (`SeekHead`/`Info`/`Tracks`/`Cluster`s
  of `SimpleBlock`s/`Cues`), sharing `WebmDemux`'s CodecID ↔ `CodecConfig`
  mapping (`V_MPEG4/ISO/AVC`, `V_MPEGH/ISO/HEVC`, `V_VP9`, `V_VP8`, `V_AV1`,
  `A_AAC`, `A_OPUS`, `A_VORBIS`, `A_AC3`, `A_EAC3`) plus the ISOBMFF-family
  codecs a DVR recording carries, so `{WebM/Matroska} → IR → {Matroska}`
  round-trips (issue #915). Previously shipped at `HEAD` with no version
  bump, an empty changelog entry, and no README coverage-table row — all
  three fixed here.
- `flv::flv_sequence_header_payloads` + `flv::flv_frame_payloads` + `FlvPayload`/`FlvPayloadKind`
  (issue #934): build the same `VideoTagHeader`+`AVCVIDEOPACKET` /
  `AudioTagHeader`+`AACAUDIODATA` tag *bodies* `FlvMux::package` writes into
  each FLV tag, without FLV tag/file framing — the bodies an RTMP
  `send_video`/`send_audio` message needs. `flv_frame_payloads` rescales each
  sample's absolute `dts`/composition-offset (in its track's own timescale)
  to FLV's millisecond clock directly, unlike `FlvMux::package`'s zero-based
  running-duration sum — safe to call once per drained batch from a live
  push driver, where "start of this batch" isn't "start of the stream".
  Added for `multimux`'s RTMP push output, which previously shipped raw
  MPEG-2 TS as an RTMP video payload (no RTMP server can decode that).

### Fixed
- Documentation-only corrections: several places where module/README docs
  overclaimed what the code does.
  - The crate root's and README's "every `{input} → {output}` combination
    composes" claim did not disclose that WebM's VP8/Vorbis tracks have no
    ISOBMFF sample entry in this crate and so cannot be muxed into
    fMP4/CMAF/progressive-MP4/DASH/LL-DASH/CMAF-HLS/LL-HLS/Smooth — only
    `WebM → WebM`/MKV round-trips them. Now stated explicitly in both docs;
    the README codec table marks VP8/Vorbis 🟡 (new legend entry) instead
    of a bare ✅.
  - Smooth Streaming output (`SmoothPackager`) rejects every codec but
    H.264 video + AAC-LC audio, but this restriction was undisclosed
    everywhere Smooth was presented as a supported output; now called out
    in the crate root and README.
  - The README's TS-demux "nothing dropped" guarantee (opaque `Data` track
    fallback for unrecognised `stream_type`s) was stated without
    qualification; it does not extend to the FLV demux, which silently
    skips non-AVC video and non-AAC audio tags (no track, no error, no
    other signal). Now called out in the README and in the `src/flv.rs`/
    `src/flv_stream.rs` module docs.
  - `WebmDemux`'s lacing limitation (a laced block is a hard error, not
    silently skipped) was documented only in that module's own doc
    comment; now also surfaced in the crate root and README.

## [0.23.0] - 2026-08-05

### Added
- `TrackSpec::program_number: Option<u16>` — the MPEG-2 TS program_number from
  the declaring PMT (ISO/IEC 13818-1 §2.4.4.3), populated by `StreamingTsDemux`
  at ES promotion time. `None` for non-TS sources. Enables downstream consumers
  (e.g. `multimux`'s `ProgramTracker`) to distinguish programmes in an MPTS
  (issue #906).
- `TrackSpec::with_program(u16)` builder method.
- `LlHlsSegmenter::next_sequence_numbers()` — returns the `(next_seq,
  current_segment)` pair the segmenter would give the next emitted part
  and segment (issue #781). Used by a caller that rebuilds the segmenter
  mid-stream to resume sequence numbering.
- `LlHlsSegmenter::with_part_target_at()` — builds a segmenter whose
  `mfhd.sequence_number` and 1-based segment number start from the given
  values, resuming where a previous segmenter left off.

## [0.22.0] - 2026-08-02

### Fixed
- `HlsPackager` (CMAF-HLS) now emits an `#EXT-X-MAP` tag on every Media
  Segment, with a `BYTERANGE` covering the leading `ftyp`+`moov` span of
  the self-initializing CMAF artifact each segment names (issue #870).
  Previously no `#EXT-X-MAP` was emitted at all — a real conformance gap
  caught by wiring Apple's `mediastreamvalidator` in as an independent
  oracle over the packager's actual output (RFC 8216bis: every fMP4 segment of
  a Media Playlist requires an `EXT-X-MAP` tag), not by any of this
  crate's own round-trip tests, which shared the same blind spot.

### Changed (BREAKING)
- **HLS (M3U8) playlist syntax moved to the new `broadcast-hls` crate**
  (issue #878). `transmux::hls` and every `transmux::{MediaPlaylist,
  MasterPlaylist, MediaSegment, Variant, IFrameVariant, LowLatencyConfig,
  OpenSegment, PartSpec, MapTag, ByteRange, PreloadHintType,
  RenditionReport, SkipInfo, CENC_KEYFORMAT, CENC_KEYFORMATVERSIONS,
  cenc_ext_x_key, mark_init_discontinuities}` path no longer exists — no
  compatibility re-export. Depend on `broadcast-hls` directly for playlist
  syntax; `transmux` now depends on it for its own HLS/LL-HLS
  **segmenters** (`ts_hls`, `ll_hls`, which still live here — they produce
  container bytes, not playlist syntax). `Error::HlsParse` is removed from
  `transmux::Error` (playlist parsing, and its error type, moved with the
  syntax); `broadcast_hls::Error::HlsParse` replaces it.
- **`CencScheme` moved to `broadcast-common` 9.2** (`broadcast_common::cenc`).
  `transmux::CencScheme` / `transmux::cenc::CencScheme` still resolve — they
  are now re-exports of that single shared definition, so `transmux` and
  `broadcast-hls` name the *same* type and `broadcast_hls::cenc_ext_x_key`
  takes it with no conversion. Two consequences for callers:
  - `CencScheme` is `#[non_exhaustive]` **across a crate boundary** now, so a
    downstream `match` on it needs a wildcard arm.
  - New `Error::UnsupportedCencScheme { scheme }` — the encrypt/decrypt cipher
    dispatch sites now reject a scheme this crate has no cipher for rather
    than relying on compile-time exhaustiveness. Unreachable today (only
    `cenc` and `cbcs` exist); it is there so adding `cens`/`cbc1` to
    `broadcast-common` later can never turn those sites into a panic.
- **`rtp::hex_encode` moved to `broadcast-common` 9.2** (`broadcast_common::hex`).
  `transmux::rtp::hex_encode` still resolves, as a re-export.
  `rtp::hex_decode` is unchanged and stays here (it reports through this
  crate's own `Error`).
- Requires `broadcast-common` **9.2** (was 9.0) — the floor for the two items
  above. Same caret epoch, so no consumer migration.

## [0.21.1] - 2026-07-30

### Fixed
- Floor `mpeg-ts` to `0.3.1`. The `^0.3` bucket also contains 0.3.0, which is
  built against `broadcast-common` 8, so a consumer could resolve two
  `broadcast-common` majors into one graph and hit trait-resolution errors
  pointing at this crate's internals (#858).

## [0.21.0] - 2026-07-30

### Added
- `RtpPacket` public type (exported from `transmux::rtp`).
- `InputDegradation` enum + `DemuxEvent::InputDegraded` (issue #778):
  `StreamingTsDemux` now emits `TransportError` when the MPEG-2 TS
  `transport_error_indicator` (`tei`) is set, and `ContinuityGap { expected,
  got }` when a genuine continuity-counter gap is detected (excluding
  legal duplicates — same CC + identical payload — and signalled
  discontinuities per ISO/IEC 13818-1 §2.4.3.3). A consumer repackaging a
  lossy UDP multicast can now distinguish a clean stream from one losing
  packets, rather than seeing silently-corrupt samples.
- `ConstantIvSenc` enum (`Emit`/`Omit`) and `constant_iv_senc` field on
  `EncryptConfig` (issue #783). Controls whether a `cbcs` +
  `IvGen::Constant` track emits a `senc` box with the constant IV
  replicated per sample (the new default, for interop with Bento4
  `mp4decrypt` and other tools that require an explicit `senc`), or omits
  the `senc`/`saiz`/`saio` triple entirely (the spec-minimal, `tenc`-only
  shape). The old shape remains reachable via `ConstantIvSenc::Omit` and
  is still tested for self-consistency round-trips.
- `tests/non_exhaustive_coverage.rs` drift guard (issue #806).

### Changed (Breaking)
- `RtpStream::packets` is now `Vec<RtpPacket>` instead of `Vec<Vec<u8>>`
  (issue #777). `RtpPacket` carries a small, owned `header: Bytes` and a
  `payload: Bytes`; on the single-NAL and FU-A paths the payload is a
  zero-copy `Bytes::slice` of the original sample data, so fanning a sample
  out to multiple RTP streams doesn't copy the coded payload bytes.
  `RtpPacket::as_contiguous()` returns a single `Bytes` for consumers that
  need a contiguous packet (e.g. the depacketise path, which reassembles by
  concatenation and may reasonably copy).
- `packetise_klv()` now takes `&Bytes` instead of `&[u8]`; each fragment's
  payload is a zero-copy `Bytes::slice`.
- `EncryptConfig` gains `constant_iv_senc: ConstantIvSenc` — every
  struct-literal construction site must add this field.
- `TrackEncryption::new` gains a fourth argument (`constant_iv_senc:
  ConstantIvSenc`).
- The following public enums now carry `#[non_exhaustive]` (issue #806's
  non_exhaustive drift-guard audit -- every other public enum in the
  workspace already did): `Addressing`, `MediaKind` (`dash`); `SgpdEntry`
  (`sample_groups`); `PreloadHintType` (`hls`); `SampleEntryVariant`,
  `StblChild` (`init_segment`); `MpdType` (`dash_parse`); `ColourType`
  (`visual_ext`); `MpegAudioLayer` (`mpeg_legacy`); `StreamType`
  (`smooth_parse`); `VvcNalUnitType` (`vvc_config`); `SmoothStreamType`
  (`smooth`); `FormatArg`, `CliError`, `Output` (`cli`, `cli` feature). A
  downstream `match` on any of these now needs a wildcard arm.
- Fixed a latent panic this same audit surfaced: `smooth_parse::StreamType`
  gaining `#[non_exhaustive]` exposed that `ll_hls_runtime`/`multimux`'s
  Smooth-pull ingest matched `Video`/`Audio`/`Text` exhaustively and would
  have panicked on any future stream type; see `multimux`'s own changelog for
  the corresponding fix.

### Changed
- STAP-A aggregation and AAC-hbr audio packets interleave headers with
  payload, so they build the full RTP packet in a `BytesMut` (which copies).
  The parameter sets and audio AUs are small, so this is negligible.

## [0.20.0] - 2026-07-28

### Fixed

- **RTP depacketisation now detects loss/reorder instead of silently
  corrupting reassembly** (issue #779): `RtpHeader.sequence` was parsed but
  never read at any non-test call site, so `RtpStreamDepacketiser` decided
  access-unit boundaries purely from the RTP timestamp and marker bit — a
  dropped FU-A fragment was silently concatenated with its neighbours into a
  malformed access unit. Each track now tracks its expected 16-bit sequence
  number (RFC 3550 §5.1/§A.1, compared with wrapping arithmetic, never `>`):
  an in-order or legally-duplicate packet is unaffected; a reordered packet
  is held in a bounded buffer (`RtpStreamTrack::with_reorder_depth`, default
  `DEFAULT_REORDER_DEPTH`) and replayed once the gap fills, reassembling
  byte-identically to the in-order capture; a genuine gap drops the access
  unit under construction rather than reassembling it from a run missing a
  fragment, and records the new `RtpLossEvent::SequenceGap`
  (drained via `RtpStreamDepacketiser::poll_loss_event`) — a clean capture
  raises zero loss events end to end. The reorder buffer is a hard bound
  (never a fifth unbounded-allocation vector). See
  `private/specs-verified/mpeg/transmux/rtp/rtp-sequence-validation.md` for the RFC 3550 §A.1
  transcription this is adapted from, and `rtp_stream`'s module docs for why
  the signal surfaces locally rather than in `ir::DemuxEvent`.

**Publish order:** `broadcast-common` 8.7.0 → `transmux` 0.20.0 → `media-doctor` → (steps 4/5: `ll-hls-runtime`, `multimux`, `multimux-cli`).

Media plane step 2: consolidates the IR to carry absolute, unwrapped
timestamps (`Sample::dts`/`pts` as `Option<i64>`, `duration` as `Option<u32>`)
so downstream callers (splice, DVR, pacing, live origin) can work with real
time, and adds track-lifecycle events (`TrackUpdated`/`TrackRemoved`/
`TrackAbandoned`) for mid-stream PMT changes. An aggregate review of the whole
step-2 range then found 11 blocking defects; the five worst are fixed here
(folded into this still-open release rather than shipped separately),
alongside two CENC confidentiality vulnerabilities disclosed under Security
below.

- **`splice::concat`/`splice_insert` now rebase the spliced-in content's
  `dts`/`pts` onto the join (issue #782).** Both used to place a second
  `Media`'s samples after a join point but never shift their absolute
  timestamps onto it — harmless while decode time was reconstructed by
  summing `duration` from `start_decode_time`, but since this release's
  switch to reading absolute `dts` (above) the spliced-in asset simply kept
  whatever timeline it was demuxed with. Two independently-demuxed assets
  have unrelated absolute timelines (each anchored on its own
  `tfdt`/PCR/FLV clock), so a join could jump backwards or forwards by an
  arbitrary offset while the segment structure claimed continuity —
  producing a wrong fragment `tfdt` and wrong PTS/DTS on TS re-mux, and a
  player that stalls or skips at an SSAI ad break (`splice_insert`'s
  advertised use case). Every incoming sample's `dts`/`pts` (when `Some`;
  a section-carried sample with `dts: None` has nothing to rebase and
  fabricates nothing) now shifts by a single offset derived from one
  reference track (video, else the first timed track) and converted into
  each matched track's own timescale — never derived independently per
  track, which would silently re-align tracks relative to each other and
  destroy A/V sync.
- `TsDemux` stored **audio** sample timing in 90 kHz PES-clock ticks while the
  track's timescale is its sample rate, so `dts` deltas (e.g. 2089) disagreed
  with `duration` (1024 AAC samples). Audio `dts`/`pts` — and the audio track's
  `start_decode_time` anchor — are now rescaled into the track's own timescale,
  the same unit as `duration`. Latent before this release only because the old
  `SourceTiming` was never read back.
- `PsDemux` left every AC-3 sample's `duration` at `0`, making the recovered
  audio timeline uninterpretable; it now carries the intrinsic 1536-sample
  syncframe duration (ETSI TS 102 366 §4.1) and absolute time rescaled from the
  PES stamps.
- `RtpDepacketiser` (batch) discarded the RTP timestamp and the per-AU sync
  flag entirely, emitting `duration: 0` / `is_sync: true` for every sample. It
  now carries the unwrapped absolute RTP media clock and the real IDR-derived
  sync flag.
- **CRITICAL — a PMT that reclassifies a PID's codec no longer panics the
  process.** PMT version diffing (above) made PMT application *destructive*,
  which turned several latent weaknesses into live faults; this is the worst
  of them. `apply_pmt_diff` wrote `stream.codec` in place, leaving the
  `ConfigProbe`, the `Carrier`, and any buffered access units built for the
  **old** codec. A version change that reclassified a still-probing PID — DVB's
  routine `stream_type` `0x06` gaining an `AC-3_descriptor`, so
  `Codec::Data(0x06)` becomes `Codec::Ac3` (issue #641) — then reached
  `finalize_probe`'s `unreachable!("ConfigProbe::Data is only created for
  Codec::Data")` and **aborted on ordinary broadcast input**. A codec change is
  a different elementary stream, so the PID is now torn down and re-registered,
  which rebuilds every derived piece of state in one move. That also fixes the
  stale-`Carrier` half of the same bug: ISO/IEC 13818-1 Table 2-34 splits
  `stream_type` into PES- and section-carried families, so a `0x86` → `0x1B`
  reclassification used to feed H.264 PES bytes to a `SectionReassembler` and
  produce silence while the track still claimed to exist. The `unreachable!`
  itself is gone: a probe/codec mismatch now degrades to "unresolved" (and is
  concluded by the existing `TrackAbandoned` paths) rather than aborting a
  `#![forbid(unsafe_code)]` library on remote input. Every remaining
  panic-class site in `ts_demux` reachable from parsed input was converted the
  same way.
- **CRITICAL — PSI `CRC_32` is validated before any PAT/PMT is acted on**
  (ISO/IEC 13818-1 §2.4.4.1, via `broadcast_common::crc32_mpeg2`). Nothing
  checked it before: `CRC32_LEN` was used only to skip the trailer in length
  arithmetic. Now that PMT application tears tracks down, one bit error in a
  version byte or an ES loop destroyed a live track and reassigned its
  `track_id`; and because `process_packet` consults `pmt_reasm` *before*
  `streams`, a corrupt PAT permanently hijacked an elementary PID into PMT
  reassembly, shadowing its stream for the rest of the run. A section failing
  CRC — or clearing `section_syntax_indicator`, which a PAT/PMT never legally
  does — is now dropped silently and disturbs nothing, not even
  `last_applied_version` (bumping that off a corrupt section would have
  swallowed the genuine version that follows).
- **A PAT may remap a PMT PID, and a "next" PAT is not applied.** The
  PAT-derived `program_number` was write-once (`entry().or_insert_with()`) and
  the PAT was applied ignoring `current_next_indicator`, so a legitimate remap
  — or a `cni == 0` "next" PAT — froze the binding and made the defensive
  `program_number` cross-check reject every PMT on that PID **forever**: a
  silent zero-track demux. The `cni == 1` rule PMT application already used now
  gates the PAT too, and a current PAT updates the binding (clearing
  `last_applied_version`, since the version counter belongs to the program, not
  the PID).
- **A removed PID's payload is not replayed into the re-added track.**
  `remove_track` left the dropped PID's traffic flowing into `unattributed` —
  the *pre-registration* replay buffer — so post-removal orphan payloads
  accumulated to the 4 MiB cap and were then delivered as the **re-added**
  track's first samples, anchoring its `start_decode_time` in the past. The
  backlog is now purged on removal and the PID is blacklisted from that buffer
  until a PMT declares it again.
- **An ES PID declared by two programs survives one of them dropping it.**
  `streams`/`es_seen` are global while a PMT's `applied_es` is per-PMT, so a
  shared audio/subtitle component was torn down as soon as *either* program's
  PMT stopped listing it. Removal is now refcounted by declaring PMT PID; only
  the last declarer's drop removes the track.
- **The audio re-anchor threshold is derived from real muxer behaviour, not
  from one sample period.** The B5 anchor's discontinuity threshold was
  `ceil(90000 / sample_rate)` — 3 ticks at 44.1 kHz — while a 1024-sample AAC
  frame is `2089.795…` ticks, so a muxer stamping the rounded constant `2090`
  drifts `+0.204…` ticks per frame *on a perfectly continuous stream* and
  crossed the threshold about every 15 frames; non-frame-aligned MP2 PES (issue
  #638) crossed it on essentially every access unit. `TimelineReanchored` was
  therefore pure noise and the anchor effectively inert. The bound is now
  20 ms of 90 kHz (1800 ticks) — below the lip-sync detectability floor the
  broadcast recommendations work to (ITU-R BT.1359-1; ATSC A/85's ±15 ms), so
  re-anchoring inside it would trade a real `Discontinuity` event for an
  inaudible correction — floored at two intrinsic sample periods for
  degenerate sample rates. `DiscontinuityKind` had no assertion coverage
  anywhere in the crate; it now has both halves of the contract (a
  constant-increment 44.1 kHz stream emits **zero** re-anchors; one genuine gap
  emits exactly one).
- **A gapped/discontinuous fMP4 keeps its gap.** `Fmp4Demux` seeded `next_dts`
  from only the **first** fragment's `tfdt` and then pure-summed `trun`
  durations, so every sample after a gap came out short by exactly the gap —
  re-muxing to a wrong `tfdt`/PES stamp and permanently desyncing A/V. `tfdt`
  is per-fragment and authoritative (ISO/IEC 14496-12:2015 §8.8.12), so every
  fragment that carries one now re-seeds the cursor; `Track::start_decode_time`
  still records the first fragment's anchor. A gapless stream is byte-for-byte
  unaffected.
- **`rescale_to_track` preserves a negative audio anchor.** Its `.max(0) as
  u128` fabricated `dts = 0` for audio where a legitimately negative unwrapped
  anchor (reordering across the 2^33 boundary) is carried through verbatim for
  every other track kind — desyncing the audio track alone.
- **CRITICAL — a `duration` of `Some(0)`/`None` on the anchor track no longer
  stalls segmentation forever** (all four segmenters: `Segmenter`,
  `LlSegmenter`, `LlHlsSegmenter`, `StreamingTsHlsSegmenter`). The anchor
  accumulator advanced only from `Sample::duration`, so a stream carrying
  `Some(0)` never reached the segment target: no part and no segment was ever
  emitted, `pending` grew without bound, and `Stage::demand()` still reported
  "not saturated", inviting a well-behaved driver to feed to exhaustion. This
  was reachable on a shipped path — `StreamingFlvDemux` derives `duration` as
  the forward delta between FLV tag timestamps, so an RTMP publish's first
  sample (and any two tags sharing a timestamp) is `Some(0)`. Since
  `Sample::dts` is absolute, the new shared `segmenter::MediaClock` advances
  on each sample's own `duration` when that is a real, non-zero span and on
  the **`dts` delta** otherwise; a stream with real durations segments exactly
  as before. Per-track `tfdt`/`base_media_decode_time` accounting was the same
  duration sum and is fixed alongside it, so segment decode times no longer
  all collapse to 0. `StreamingTsHlsSegmenter::push` also no longer rejects an
  anchor sample with `duration: None` outright.
- **CRITICAL — a legal single-IDR / infinite-GOP stream is now bounded instead
  of growing without limit** (all four segmenters). With one keyframe at the
  start and none after, no cut is possible — and cutting mid-GOP would break
  CMAF's (and classic HLS's) random-access guarantee — so the pending buffer
  is bounded on **data**, not time (these types are sans-IO and `no_std`): at
  the new `segmenter::MAX_PENDING_SAMPLES_PER_TRACK` un-cut samples,
  `Stage::demand()` reports `saturated` so a cooperative driver stops feeding,
  and `push`/`Stage::feed` then return a named `Error::InvalidInput`. `flush`/
  `finish` closes the trailing partial segment and input flows again.
- **`LlSegmenter`/`LlHlsSegmenter` anchor on any video codec, not just AVC.**
  Both selected the anchor with `matches!(config, CodecConfig::Avc { .. })`,
  so an HEVC-plus-AAC media with audio first anchored on the **audio** track:
  segments did not begin on an IRAP, and since every AAC sample is a sync
  sample every `PartInfo.independent` was `true`, advertising
  `INDEPENDENT=YES` (RFC 8216bis §4.4.4.9) on parts that actually start
  mid-GOP. Both now use the shared `segmenter::choose_anchor`, matching
  `Segmenter`/`ts_hls` as their doc comments already claimed. A track set with
  no anchor-capable track (all section-carried) is a construction error in all
  four rather than a silent stall.
- **`TsHlsPackager` places a timestamped section sample in the right segment.**
  `partition_tracks` advanced its per-track placement clock only from
  `duration`, which a section-carried track never has, so **every** section
  sample landed in segment 0 — an SCTE-35 cue for t=40 s was muxed at t=0 —
  while the streaming path placed it in the segment that was open on arrival.
  Both paths now share `placement_secs`, which falls back to the sample's
  absolute `dts`, restoring the batch/streaming equivalence the module docs
  claim (and now enforced by a test).
- **`ProgressiveDemux` cannot return silently-wrong sample payloads after a
  buffer-cap rejection.** A `Stage::feed` rejected for exceeding `max_bytes`
  discarded that chunk but was neither terminal nor recorded, and `demand()`
  still advertised headroom — so a following smaller chunk was accepted and
  `finish()` parsed a buffer **with a hole** using file-absolute `stbl` chunk
  offsets (ISO/IEC 14496-12:2015 §8.7.5), yielding either a misleading
  `UnexpectedBox` or a `Media` whose samples carried the wrong bytes. The
  rejection now poisons the demuxer permanently: every later `feed` and
  `finish` re-report the original `BufferCapExceeded`, `demand()` stays
  `saturated`, and no parse is attempted. `feed` after `finish` is likewise
  rejected instead of silently appending, and `finish` releases the
  accumulated buffer rather than retaining the whole file alongside a copy of
  every sample.
- **`StreamingFlvDemux::demand()` reports the real want.** It returned a
  constant 11-byte `want_bytes` even mid-tag-body, so a driver sizing its
  reads by `want_bytes` made ~1.5 million `feed` calls to deliver one 16 MiB
  tag. It now returns exactly the bytes still missing for the unit `feed` is
  blocked on.
- **`StreamingTsHlsSegmenter` keeps one ready queue, not two.** Its `Stage`
  adapter had a separate `stage_ready` beside the inherent inline return, so
  delivery routed per call and the two could drift; both now drain a single
  `ready`. The `Stage` impls of `StreamingTsHlsSegmenter` and
  `StreamingFlvDemux` also call their inherent methods by fully-qualified
  path, since `self.finish()` resolved to the inherent one only by
  inherent-over-trait precedence at identical arity — renaming it would have
  turned the delegation into silent infinite recursion.
- **`Segmenter::push` no longer loses the sample that triggered a failing
  cut.** A `build_media_segment` failure (reachable since `new` stopped
  filtering BMFF-unmuxable tracks) propagated *before* the triggering keyframe
  was buffered, punching a hole in the timeline on every subsequent anchor
  keyframe; the sample is now buffered first and the error surfaced after.
- **`trickplay::derive_iframe_track` doc corrections**: dropped a bullet
  naming the removed `composition_offset` field, and the false claim that the
  derived track "covers the same total timeline as the source" (it starts at
  the first sync sample, so it is shorter when `samples[0]` is not one).
- **`TsMux` no longer drops a recognised codec's PMT `ES_info` descriptors**
  (issue #775, closes #775; nullified a shipped rust-skyfire track-picker
  feature). `plan_elementary_streams` only carried a track's inherited
  `TrackSpec::es_info_descriptors` into the re-muxed PMT for an opaque
  `CodecConfig::Data` track — a stale guard from issue #576, written when the
  IR genuinely carried no descriptors for a decoded codec. Since issue #582
  `TsDemux` populates `es_info_descriptors` for **every** track, so a
  recognised codec's audio-language (`ISO_639_language_descriptor`) and DVB
  `subtitling_descriptor` were silently lost on a TS re-mux — a track lost
  information precisely *because* its codec was understood.
  - The new policy (documented with its spec citations in the `ts_mux` module
    doc) is a **deny-list, not an allow-list** — an allow-list would silently
    drop an unknown-but-valid broadcaster-private or newly-registered
    descriptor, which is the same class of bug.
  - **`CA_descriptor` (tag `0x09`, ISO/IEC 13818-1 §2.6.16) is denied.** It
    signals that the elementary stream is scrambled and names the `CA_PID`
    carrying its ECMs; this muxer emits cleartext, so copying it forward would
    falsely advertise the re-mux as encrypted and point at a `CA_PID` absent
    from the new PMT.
  - Inherited descriptors are **de-duplicated against the descriptors the
    muxer synthesises itself** (e.g. the `MPEG-H_3dAudio_descriptor` built
    from the typed `mpegh3daProfileLevelIndication`, issue #579), keeping the
    synthesised copy — emitting both yields a malformed `ES_info` loop with
    contradictory signalling under one tag.
  - Surviving descriptors keep their **source order**.
  - A merged loop over the 12-bit `ES_info_length` field's 4095-byte maximum
    (§2.4.4.8) returns `Error::BufferCapExceeded { what: "PMT ES_info
    descriptor loop", cap }` rather than being silently truncated into a
    malformed PMT.
- **BREAKING — one strictness policy everywhere: DEMUX = lenient but loud,
  MUX = strict but filterable** (B1-B4).
  - `Fmp4Demux` no longer fails the whole file on one track it cannot
    reconstruct (a QuickTime hint/chapter track, `c608`/`c708`, GoPro
    `gpmd`, ...) — it skips that track and records it, named, in the new
    `Media::skipped: Vec<SkippedTrack>`, matching `ProgressiveDemux`'s
    existing per-track leniency (the two used to diverge on identical
    input).
  - `CodecConfig::is_muxable_in_bmff()` (new, `pub`) now covers both the
    opaque `CodecConfig::Data` carriage and `CodecConfig::Subtitle` — B1:
    `CmafMux` (and every other fMP4/CMAF mux entry point) previously had no
    predicate covering `Subtitle`, so a subtitle-bearing CMAF asset that used
    to repackage fine now failed. A caller must pre-filter with
    `media.select_tracks_by(|t| t.spec.config.is_muxable_in_bmff())` before
    muxing a `Media` that mixes carriable and non-carriable tracks.
  - `Error::UnmuxableSubtitleTrack { track_id, format }` (new): the named
    rejection for a `Subtitle` track, mirroring `UnmuxableDataTrack`.
  - The strict-but-filterable check is now centralized in
    `build_init_segment` itself, so `CmafMux`, `ProgressiveMux`,
    `Segmenter`, `LlSegmenter`, and `LlHlsSegmenter` all reject a
    non-muxable track the same way (previously only `CmafMux` did; the
    other four silently dropped it).
  - The `transmux` CLI (`cli` feature) now filters non-muxable tracks (with
    a stderr warning naming them) before every fMP4/CMAF-based output
    format, so it no longer fails on an ordinary real-world DVB multiplex
    (DVB subtitle/teletext/ANC/SCTE-35 tracks are routine).
- **Audio DTS is frame-exact again (B5)**: `TsDemux` no longer re-derives an
  audio track's dts/pts from the lossy 90 kHz PES clock on every access
  unit (which injected up to ±1 track tick of jitter at every PES boundary,
  since 90000 does not evenly divide a typical sample rate) — it anchors
  once from the first access unit, then advances by the intrinsic per-frame
  duration, and only re-anchors (emitting `DemuxEvent::Discontinuity`) on a
  genuine gap. The same re-anchor-on-every-stamp bug, found via the new
  invariant test below, is fixed identically in `PsDemux`'s AC-3 track
  recovery.
- Added a per-timed-track invariant, checked on real fixtures across every
  demuxer in the crate (`tests/demux_timing_invariant.rs`): a track's
  `start_decode_time` must equal its first sample's `dts`, and
  `sum(sample.duration)` must equal the span from the first to the last
  sample's `dts` plus the last sample's `duration` — the standing guard
  against the whole re-derive-from-a-lossy-clock class of bug.
- **A codec-changed re-registration bypassed the shared-PID refcount.** The
  "removed" branch of `apply_pmt_diff` already refused to tear down a PID
  another PMT still declares (above); the codec-changed branch never got the
  same check, so a PID declared by two programs (an ordinary shared audio/
  subtitle component) had its track torn down and rebuilt — a fresh
  `track_id`, a spurious `TrackRemoved`/`TrackAdded` — the moment *either*
  declaring PMT reclassified its codec, even though the other program's
  declaration was unchanged. The codec-changed branch now consults
  `es_declarers` too: reclassification is refused while any other declarer
  still lists the PID (the existing classification wins; two programs
  declaring one PID under different codecs is a malformed multiplex, and
  last-writer-wins was rejected as letting either program's routine version
  bump flip the shared track back and forth), proceeding only once this PMT
  is the *last* declarer. The same re-registration also now restores the
  PID's original PMT-declaration-order slot in `codec_order`/`data_order`
  instead of losing it to the back of the list, which reordered `TrackAdded`
  emission and could block a later-ranked PID's promotion behind it.
- **`splice::concat`/`splice_insert` read a sample's true absolute `dts` for
  the join/snap position, not a duration-sum reconstruction.**
  `track_end_decode_time`, `snap_to_preceding_sync`, and `splice_insert`'s own
  boundary-decode-time calculation still derived decode time as
  `start_decode_time + Σ duration` — harmless while the two representations
  agreed, but the per-fragment `tfdt` reseed (above) can legitimately leave a
  gap between `start_decode_time` and a sample's true `dts`, which silently
  mis-placed the splice join/snap one step downstream of that fix. All three
  now read the sample's own absolute `dts` directly, falling back to the
  duration sum only for a genuinely timestamp-less (section-carried) sample.
- **The four flagship segmenter doctests (`Segmenter`, `LlSegmenter`,
  `LlHlsSegmenter`, `StreamingTsHlsSegmenter`) actually run now** (#780).
  Each was wrapped in `# if false { … }` with a `spec()` stub returning
  `unimplemented!()`, so rustdoc only type-checked the body and never
  executed it — a user copying the example got code that merely compiled.
  `spec()` now builds a real minimal AVC `TrackSpec`, the `# if false`
  wrapper is gone, and each example carries an assertion tied to the
  segmenter's actual cut/flush behaviour (verified to fail under a mutated
  segmenter, then reverted).
- **Cleared the non-blocking latest-stable clippy canary** (issue #770),
  failing on `main` unnoticed for many merges because it doesn't gate CI.
  Every change is a behaviour-preserving rewrite; no `#[allow]` was added.
  - `StreamingTsDemux::try_promote_ready`'s `loop { let Some(..) = .. else {
    break }; .. }` is now a `while let` (`clippy::while_let_loop`).
  - `FlvStreamDemux::process_audio_tag`'s nested `if
    audio.track_id.is_some()` inside the `aac_packet_type::RAW` match arm is
    now a match guard (`clippy::collapsible_match`); a guard-fail falls
    through to the pre-existing `_ => {}` no-op, exactly as before.
  - `tests/ir_timing.rs` drops two no-op `i64 as i64` casts
    (`clippy::unnecessary_cast`).

  The canary was red workspace-wide, not only here: `cargo` stops at the
  first crate that fails to compile, so clearing transmux's errors unmasked
  four more latest-stable-only lints in `multimux` and `ll-hls-runtime`,
  fixed in the same change (see those crates' changelogs). The full
  `cargo +stable clippy --workspace --all-features --all-targets -- -D warnings`
  now exits 0.

### Added

- **`CodecConfig::Subtitle { format: SubtitleFormat }`** (media plane step 2d):
  `Fmp4Demux` now demuxes `stpp` (TTML/IMSC, ISO/IEC 14496-30 §7.2) and `wvtt`
  (WebVTT, §9.2) ISOBMFF sample entries into this variant instead of silently
  dropping the track — samples stay opaque (never cue-parsed).
  `SubtitleFormat` (`#[non_exhaustive]`, `name()`/`Display` per the #204
  convention) also carries `DvbBitmap`/`Teletext` tokens for the PES-carried
  broadcast subtitle formats (still `CodecConfig::Data` on the TS demux path
  today). There is no re-mux path yet for a `Subtitle` track — `build_trak`
  rejects it with `Error::UnsupportedCodec` (`TODO(#753)`).
- The `ac-4` ISOBMFF sample entry now demuxes to the existing
  `CodecConfig::Ac4` (the mux direction already worked; only the demux arm was
  missing) — a full mux ↔ demux round trip.
- **Shared segmentation primitives in `transmux::segmenter`**, now public
  because all four segmenters use them and their behaviour is observable:
  `MediaClock` (per-track elapsed-media accounting: `duration` when it is a
  real, non-zero span, else the absolute `dts` delta), `choose_anchor` /
  `is_anchor_capable` (first video track of any codec, else the first track
  whose clock can advance; a section-only track set is an error), and
  `MAX_PENDING_SAMPLES_PER_TRACK` (the un-cut buffer bound). Previously each
  module carried its own copy, so the four could — and did — drift apart.
- **`DemuxEvent::TrackUpdated`/`TrackRemoved`/`TrackAbandoned`, PMT version
  diffing** (issue #774, unblocks rust-skyfire#96): `StreamingTsDemux` now
  diffs a PMT's `version_number`/`current_next_indicator` (ISO/IEC 13818-1
  §2.4.4.8) instead of only ever inserting newly-seen PIDs.
  - A version change that no longer lists a previously-declared PID emits
    `TrackRemoved { track_id, provenance }` (only for a PID that had already
    reached `Live` — a real `track_id` a consumer has seen).
  - A version change that alters an existing PID's `es_info_descriptors` or
    reclassifies its `stream_type` emits `TrackUpdated(TrackSpec)` (codec
    config recovery itself stays single-shot and permanent).
  - A track whose codec config never becomes recoverable by end of input, or
    whose probe/parked backlog exceeds its byte budget, emits
    `TrackAbandoned { track_id: Option<u32>, reason: AbandonReason,
    provenance }` (`AbandonReason::ConfigUnrecoverable` /
    `AbandonReason::BudgetExceeded`).
  - A carousel-repeated identical-version PMT section (several times a second
    on a real broadcast) is parsed but never re-diffed — no spurious events on
    an unchanged track set.

### Changed

- **BREAKING — two silent drops are now typed errors** (media plane step 2d,
  landed only after the coverage above, so `stpp`/`wvtt`/`ac-4` — which used
  to hit these paths — no longer do):
  - `Fmp4Demux` no longer silently skips a track whose sample entry it cannot
    reconstruct into a `CodecConfig`; it now returns
    `Error::UnsupportedSampleEntry { fourcc }`, naming the offending sample
    entry.
  - `CmafMux` no longer silently filters `CodecConfig::Data` tracks out of the
    init/media segments; it now returns
    `Error::UnmuxableDataTrack { track_id, stream_type }`. A caller that wants
    the old best-effort behaviour must pre-filter explicitly, e.g.
    `media.select_tracks_by(|t| !matches!(t.spec.config, CodecConfig::Data { .. }))`.
- **BREAKING — `Sample` timing is now absolute and optional** (media plane step
  2c, `docs/superpowers/specs/2026-07-26-media-plane-architecture.md` §4).
  `Sample` is now `{ data, dts: Option<i64>, pts: Option<i64>, duration:
  Option<u32>, flags: SampleFlags, provenance: Option<Provenance> }`:
  - `dts`/`pts` are **absolute** tick values in the track's own media timescale
    (`TrackSpec::timescale`), replacing the previous model in which a sample's
    time was the running sum of preceding `duration`s anchored on
    `Track::start_decode_time` — an anchor that FLV, WebM, MPEG Program Stream,
    RTMP and RTP all left at `0`. The IR can now address a splice point, rebase
    across sources, and express a send deadline.
  - 33-bit (MPEG-2 Systems, ISO/IEC 13818-1 §2.4.3.7) and 32-bit (RTP,
    RFC 3550 §5.1) rollover is unwrapped **once, at the demux edge**, and never
    re-derived downstream.
  - `Option`, not mandatory: section-carried tracks (SCTE-35 `stream_type`
    `0x86`, DSM-CC, private sections) genuinely have no timestamp, so they keep
    `dts`/`pts`/`duration` of `None` rather than a fabricated value.
  - `composition_offset` is no longer a stored field — it is implied by the
    pair, via the new `Sample::composition_offset()` (`pts - dts`), and still
    round-trips fMP4 `ctts` byte-identically.
  - `is_sync` moved into the `#[non_exhaustive]` `SampleFlags` struct
    (`sample.flags.is_sync`; `SampleFlags::SYNC` / `NON_SYNC` / `new`).
  - `Sample::new`/`from_annexb` take `(data, dts, pts, duration, is_sync)` and
    `from_raw` takes `(data, dts, pts, duration)`.
- **BREAKING — `SourceTiming` deleted.** It was write-only (the crate's own docs
  admitted "all mux paths in this crate ignore this field"). The source
  container's raw, pre-unwrap wire stamps survive as the debug-only
  `Provenance { wire_dts, wire_pts }` side-field (`Sample::with_provenance`), so
  no information is lost — the crate just stops presenting a debug field as a
  timing model.
- **BREAKING — `rebase::unroll_33bit_wraps` and `rebase::MPEG_TS_WRAP` removed.**
  Wrap-unrolling now happens once at the demux edge, so re-folding the IR
  timeline back into 33 bits in order to unwrap it again was exactly the
  anti-pattern this step removes. `rebase_to_zero` / `apply_offset` /
  `insert_discontinuity_gap` now shift every sample's absolute `dts`/`pts` in
  lockstep with `Track::start_decode_time` (and never fabricate a timestamp for
  a `None`-timed sample).
- **BREAKING — `DemuxEvent` reshaped a second time within this release**
  (found by the aggregate review below; applied here rather than deferred to a
  later major bump):
  - `TrackAdded(Track)` → `TrackAdded(TrackSpec)` — drops the always-empty
    `samples` and never-set `encryption` fields that came along with the full
    `Track`; every existing consumer already only read `track.spec`.
  - `Discontinuity { track, provenance }` → `Discontinuity { track, kind:
    DiscontinuityKind, provenance }`, and the variant is now `#[non_exhaustive]`
    with a `DemuxEvent::discontinuity(...)` constructor. `DiscontinuityKind` is
    `Signalled` (an MPEG-2 TS adaptation-field `discontinuity_indicator`),
    `TimelineReanchored` (a live audio track's frame-exact anchor drifted from
    the wire PES clock), or `BudgetExceeded { bytes }` (a per-PID buffer cap
    dropped in-flight data). `abandon_backlog`'s probe/parked-backlog budget
    cap now emits `TrackAbandoned` instead of a `Discontinuity` — it was
    mis-typed before (a budget overflow abandons the track; nothing survives
    to "continue" from).
  - `TracksResolved` → `TracksResolved { generation: u32 }` — fixes a live bug
    where the de-dup key was the known-PID *count*: a removal immediately
    followed by an addition could return the count to a previously-seen
    value, silently suppressing the re-fire a consumer needs. `generation` is
    a monotonic counter bumped once per applied PMT diff (add/update/remove).
  - `ClockReference` is now `#[non_exhaustive]` too, with a matching
    `DemuxEvent::clock_reference(...)` constructor — both non-exhaustive
    variants can grow a field later (e.g. a wall-clock/UTC anchor) without a
    further breaking change.
  - Documented `DemuxEvent`'s event-order guarantee (observation order per
    emission class, not wire order across classes) and its removal semantics
    (no `Sample` for a removed `track_id` ever follows its `TrackRemoved`;
    removal tracks only the PMT-declared set, never a silence timeout).
- **BREAKING — the rest of the IR surface is `#[non_exhaustive]` too**, applied
  in this same release rather than costing a major bump later (`Media`/`Track`
  were already done): the `DemuxEvent::Sample`,
  `TrackRemoved`, `TrackAbandoned` and `TracksResolved` **variants**, and the
  `Provenance`, `PcrSample`, `SkippedTrack`, `TrackEncryption` and
  `FragmentTrackData` structs. `TracksResolved` took a field this release,
  which is exactly the case this prevents recurring. Every affected type gained
  a constructor so none became unconstructible from outside the crate:
  `DemuxEvent::{sample, track_removed, track_abandoned, tracks_resolved}`,
  `Provenance::new`, `PcrSample::new`, `SkippedTrack::new`,
  `TrackEncryption::new`, `FragmentTrackData::new`. Pattern matches on the four
  variants need a trailing `..`. `EventProvenance` stays `Copy + Eq + Default`.
- **BREAKING — `HlsPackager` omits a timestamp-less track instead of emitting
  `#EXTINF:0.000`.** A section-carried track (SCTE-35 `stream_type` `0x86`,
  DSM-CC, private sections) has `duration: None` on every sample, deliberately
  and never fabricated; summing `unwrap_or(0)` over it rendered a zero
  `EXTINF`, which RFC 8216 §4.3.2.1 defines as a real playback duration a
  player would honour. An HLS media playlist is a timeline of playable
  segments and such a track is not one, so it is left out (its content reaches
  an output through the paths built for it — an inband `emsg`, an
  `EXT-X-DATERANGE`). A `Media` whose tracks are *all* timestamp-less is now a
  named `Error::InvalidInput` rather than an empty playlist.

### Security

Four CENC (ISO/IEC 23001-7) defects, two of them a **total loss of
confidentiality** for content encrypted by this crate. Anything encrypted by
`CencEncryptor` with the affected configurations must be re-encrypted with a
fresh content key — the exposure is in the ciphertext already published, not
only in the code.

**Affected releases: 0.16.0 through 0.19.0** (`CencEncryptor` first shipped in
0.16.0); fixed in 0.20.0. **Affected configurations:** the keystream-reuse
defect requires `CencScheme::Cenc` and a `Media` carrying **two or more
tracks** encrypted in one `encrypt` call — the overwhelmingly common
video+audio case. Single-track output, and all `CencScheme::Cbcs` output, are
unaffected by it. Re-keying alone is not sufficient if the same content is
re-encrypted with colliding IVs; take the 0.20.0 IV semantics below.

- **CRITICAL — BREAKING: AES-CTR keystream reuse across tracks (a two-time
  pad).** `CencEncryptor::encrypt` restarted its per-sample IV counter at
  `base` for *every* track while applying one shared content key, so under
  `cenc` (AES-CTR) video sample *i* and audio sample *i* were encrypted with
  the same key **and** the same counter block. XOR-ing the two ciphertexts
  cancels the keystream and yields the XOR of the two plaintexts — both
  disclosed without the key. ISO/IEC 23001-7 §9.2 requires the IV to be unique
  per *key*; "unique per track" is not sufficient when one key covers every
  track. Measured on the two-track `fixtures/ts/h264_aac.ts`: 75 of 206
  per-sample IVs collided. Every pre-existing test narrowed its fixture to a
  single track, which is why a green suite shipped it. An adversarial review
  of the first fix (below) found it incomplete in two further ways, both
  closed in this same 0.20.0 (never separately released): the duplicate-IV
  backstop ran *after* every track had already been keystreamed in place
  (fixed by validating the full planned IV sequence before ciphering a single
  byte), and IV uniqueness was only ever guaranteed *within* one `encrypt`
  call, not across separate calls sharing a key (fixed by moving the running
  counter onto the encryptor instance). See the two follow-up entries below.
  - `IvGen::Counter { base }`'s sample index now runs continuously across the
    whole `Media` in (track, sample) order, and never resets per track.
  - **BREAKING** — `IvGen::Explicit(ivs)` now requires exactly
    `media.tracks.iter().map(|t| t.samples.len()).sum()` IVs, consumed in
    (track, sample) order. Previously it was validated against *each track's*
    count, so one list was replayed verbatim for every track — the same defect
    by a different route. A caller passing a per-track-sized list now gets
    `Error::InvalidInput` instead of silent keystream reuse.
  - `IvGen::Explicit` also rejects a list containing any **duplicate** IV.
  - All IV validation — including the whole-`Media` duplicate check — now
    happens before the first sample is ciphered, so a rejected configuration
    leaves the `Media` untouched instead of half-encrypted (see the follow-up
    entry immediately below for why this is now actually true, not just
    documented as true).
- **CRITICAL — BREAKING (adversarial-review follow-up, F1): the duplicate-IV
  backstop ran after ciphering, not before.** The check above that rejects a
  duplicate per-sample IV used to run against every track's *already-recorded*
  `Track::encryption` — i.e. **after** `encrypt`'s per-track cipher loop had
  already overwritten every sample via a real AES-CTR/CBC pass. Its whole
  purpose is catching a *reintroduced* per-track-reset bug (the defect above),
  so on the one path it exists to guard, `encrypt` returned `Err` while `media`
  was left irreversibly two-time-padded with the plaintext already gone and no
  rollback — exactly contradicting the CHANGELOG claim above ("a rejected
  configuration leaves the Media untouched"), which was therefore false for
  this one path. `CencEncryptor::encrypt` now resolves the **entire** planned
  (track, sample) → IV mapping up front (`plan_sample_ivs`) and validates the
  whole plan for duplicates (`assert_ivs_unique`) *before* any cipher work
  runs; the cipher loop then consumes that exact, already-validated plan
  (never re-resolving), so there is no window in which what was checked can
  drift from what gets recorded. Verified by reintroducing the historical
  per-track reset into `plan_sample_ivs` (Edit-then-revert): `encrypt` returns
  `Err` and every sample's bytes remain byte-identical to the input.
- **CRITICAL — BREAKING (adversarial-review follow-up, F2): IV uniqueness was
  only guaranteed within one `encrypt` call, not per key for all time.**
  AES-CTR requires IV uniqueness per **key**, for the life of that key — not
  merely within a single `encrypt` invocation. `IvGen::Counter { base: 0 }`
  (the `Default`) restarted its counter at `0` on every call, so two
  invocations sharing a key — a video-only + audio-only split of one asset, or
  successive live segments encrypted under one key period — reproduced the
  exact two-time pad the first fix closed *within* one call. `CencEncryptor`
  is now a **stateful** value constructed with its content key
  (`CencEncryptor::new(key)` / `CencEncryptor::resume(key, next_counter)`),
  owning the running `IvGen::Counter` index itself and advancing it after
  every successful call rather than resetting it — reusing *one* instance
  across every call that shares a key continues the counter instead of
  restarting it. Consequences:
  - **BREAKING** — `Encrypt::encrypt` (the `broadcast-common` hub trait) now
    takes `&mut self`, not `&self` — the only production implementor
    (`CencEncryptor`) needs mutable state to own the counter; the only other
    implementor workspace-wide is a trait-usability test fixture inside
    `broadcast-common`'s own test module, updated identically.
  - **BREAKING** — `EncryptConfig` no longer carries a `key` field (the key
    now lives on the `CencEncryptor` instance, so a per-call key could never
    silently pair one running counter with a different key). `IvGen::Counter`
    is now a unit variant (no `base` field); construct a resumed encryptor
    with `CencEncryptor::resume(key, base)` for the equivalent effect.
  - Verified: two successive `encrypt` calls on one `CencEncryptor` instance
    that would previously collide now produce fully disjoint IV sets.
    Constructing a second, *separate* `CencEncryptor::new(key)` with the same
    key still collides (each starts its counter at `0`) — this is
    structurally undetectable from inside the type (it has no way to know
    another instance ever used `key` before) and is documented on
    `CencEncryptor` as the caller's remaining obligation: reuse one instance
    per key, never construct a fresh one for a key already in use.
- **Minor — cipher-core IV lengths tightened to exactly 8 or 16 bytes.**
  `cenc_crypto`'s shared `apply_ctr`/`resolve_cbcs_iv` (used by both the
  encrypt and decrypt paths, so this also hardens decryption of untrusted
  files) accepted any length `1..=16`, silently zero-padding it to a 16-byte
  counter/CBC-seed block — so two differently-invalid-length IVs whose
  non-zero bytes happened to coincide could zero-pad to the *same* block.
  Only 8 and 16 bytes are valid on the wire (ISO/IEC 23001-7 §9.2/§12.2); any
  other length is now `Error::InvalidValue`.
- **CRITICAL — BREAKING: `IvGen::Constant` + `CencScheme::Cenc` produced
  unreadable output encrypted under an all-zero counter.** The `cenc` cipher is
  never handed the track's `tenc`, so `IvGen::Constant`'s 16-byte seed (which
  lives only in `tenc.default_constant_IV`) never reached it: every sample was
  encrypted with an all-zero counter block — one keystream for the entire
  track, and output no conformant decryptor can read. The combination is now
  rejected with `Error::InvalidInput`; a constant IV is fundamentally
  incompatible with CTR mode. `IvGen::Constant` is documented as `cbcs`-only
  (where it is the standard convention) and is unchanged under `cbcs`.
- **`cenc` decrypt no longer "succeeds" over garbage.** A conformant file whose
  `tenc` declares `default_per_sample_iv_size == 0` with a
  `default_constant_IV` yields empty `senc` IVs; the `cenc` path decrypted
  those against an all-zero counter and returned `Ok(())` over rubbish. An
  empty per-sample IV under `cenc` is now a typed error in both directions.
- **`senc` no longer sizes an allocation from an unbounded wire field (remote
  DoS).** `SampleEncryptionBox::parse_body` sized
  `Vec::with_capacity(sample_count)` from the untrusted 32-bit `sample_count`
  before any bounds check: a 20-byte box carrying `FF FF FF FF` requested a
  single **206 GB** allocation (measured). `sample_count` is now bounded
  against the box body's own length via each entry's minimum on-wire size, and
  a `senc` whose entries would carry no bytes at all (no per-sample IV *and* no
  subsample map — a shape whose count the wire cannot corroborate at any
  length) is rejected. `saio`'s `entry_count * offset_size` is likewise
  `checked_mul`'d so it cannot wrap past its length check on a 32-bit target.

### Fixed (CENC, lower severity)

- **A failed cipher pass no longer commits a half-encrypted payload.**
  `cenc_crypto`'s in-place rewrite committed the buffer even when the cipher
  returned `Err`, so a malformed `senc` that overran on its *second* subsample
  left the first subsample keystreamed and stored that back into
  `Sample::data`. Both cipher entry points now validate the entire subsample
  map up front, after which their block loops cannot fail — so an error leaves
  the sample byte-identical, and never leaves it empty.
- **Subsample maps must now cover the whole sample on decrypt too** (ISO/IEC
  23001-7 §9.3, matching the encrypt side): a map declaring 100 bytes of a
  1000-byte sample used to return `Ok(())`, leaving 900 bytes of ciphertext
  presented as plaintext.
- **BREAKING — `CencDecryptor`'s `Decrypt::decrypt` pairs tracks by `track_id`,
  not by position.** It zipped `Media` tracks to crypto records positionally
  while storing the `track_id` for exactly that purpose, so a
  `select_tracks_by`-narrowed `Media` decrypted (say) audio with the *video*
  track's IVs — and when the two tracks' sample counts coincided, the existing
  count check did not catch it either. A media track with no matching record is
  now `Error::InvalidInput`; unmatched *records* remain fine (the narrowed
  case).
- **`iter_length_prefixed_nals` checks its NAL-length addition.** A 4-byte NAL
  length of `0xFFFFFFFF` wrapped `start + len` on a 32-bit `usize`, defeating
  the overrun guard and panicking on the subsequent slice. Reachable from
  `CencEncryptor`'s subsample-map construction on caller-supplied sample data.
- Added a `transmux_cenc_boxes` fuzz target covering the `senc`/`saiz`/`saio`
  parsers (untrusted third-party media; 7.1 M executions clean).
- **(F4) `CencDecryptor` can now decrypt a legitimately `senc`-less fragment.**
  A constant-IV, whole-sample-protected `cbcs` fragment carries none of
  `senc`/`saiz`/`saio` at all (nothing for them to carry — see
  `movie_fragment.rs`'s `build_cenc_fragment_boxes`, issue R3); the decrypt
  side's per-fragment harvesting only ever populated a track's per-sample
  entries *from* a `senc` box, so this shape's `crypto.samples` silently
  stayed empty and `Decrypt::decrypt` always rejected it with a generic
  "sample count mismatch", despite `tenc.default_constant_IV` alone being
  everything a conformant decryptor needs. `harvest_fragment_senc` now
  synthesizes the placeholder per-sample entries this shape needs (one empty
  IV/subsample-map pair per `trun` sample) when `senc` is legitimately absent
  (`default_per_sample_iv_size == 0`); a genuinely missing `senc` on a
  per-sample-IV track is unaffected (still tolerated, still caught downstream
  by the same count check). Found and fixed while adding end-to-end coverage
  for this branch, which had previously been exercised only by this crate's
  own parser, never a real decryptor.
  - That same new coverage found a real, verified interop limitation in
    Bento4's `mp4decrypt` (1.6.0.0): given this exact, ISO/IEC-23001-7-legitimate
    `senc`-less shape, `mp4decrypt` does not decrypt it at all — the output
    `mdat` comes back byte-for-byte unchanged (still ciphertext), no error
    reported. This is not a defect in this crate's cipher math (independently
    re-verified outside this crate: the real ciphertext, AES-128-CBC-decrypted
    with the real key and `tenc.default_constant_IV`, reproduces the true
    plaintext exactly) or in the `saio` anchor (there is no `senc`/`saio` in
    this shape to be wrong about) — it appears `mp4decrypt` requires *some*
    per-sample aux-info structure present in the `traf` before it will attempt
    to decrypt a track, regardless of `tenc`. Documented on the new
    `tests/cenc_encrypt_e2e.rs` test rather than silently masked; the crate's
    own (now-fixed) self round-trip remains that test's hard gate. Tracked as
    a known third-party limitation, not a defect introduced or fixable by this
    story.

## [0.19.0] - 2026-07-26

### Added

- `StreamingFlvDemux` (issue #738): incremental (event-driven) FLV → samples
  demux for live RTMP ingest, the FLV analogue of `StreamingTsDemux`. Feed
  bytes of any size/alignment via `feed` (down to one byte at a time; feed's
  fallible over a hard structural error — bad signature, an implausible
  header `DataOffset`, or a corrupt codec config), drain `DemuxEvent`s
  (`TrackAdded`/`Sample`) one at a time via `poll_event`, and call `finish` to
  flush each track's trailing pending sample — the exact `feed`/`poll_event`/
  `finish` pull idiom `StreamingTsDemux` uses, so a caller can drive both
  demuxers with one uniform drain loop. Reuses `FlvDemux`'s tag-header and
  codec-config (AVC/AAC) parsing verbatim rather than duplicating it.
  Memory-bounded regardless of stream length: the internal buffer never holds
  more than one in-progress tag, plus one pending sample per track; a header
  `DataOffset` above a sane bound is rejected before buffering rather than
  grown toward, closing a remote OOM/DoS a malicious `DataOffset` could
  otherwise trigger. `AVCDecoderConfigurationRecord::parse` (`avc_config.rs`)
  now also rejects an avcC declaring 0 SPS, closing a remote-crash (index
  panic) hole on this same untrusted-ingest path.
- `dash_parse` (issue #758 T1): a hand-rolled MPD parser (`Mpd::parse`), the
  structural inverse of `dash`'s `DashPackager` writer — `no_std`+`alloc`, no
  external XML dependency. Parses `MPD`/`Period`/`AdaptationSet`/
  `Representation`/`SegmentTemplate`/`SegmentTimeline` (ISO/IEC 23009-1
  §5.3/§5.3.9), resolves `SegmentTemplate` inheritance from `AdaptationSet`
  down to `Representation`, and tolerates unmodeled elements
  (`SegmentList`/`SegmentBase`/`ContentProtection`/…) without choking.
  `SegmentTemplate::resolve` substitutes `$RepresentationID$`/`$Number$`/
  `$Time$`/`$Bandwidth$` (with `%0Nd` width and `$$` escaping) into a
  template; `SegmentTimeline::enumerate` expands `<S t= d= r=>` runs into the
  `(number, time)` sequence for `$Time$` addressing, and
  `SegmentTemplate::number_sequence` does the equivalent for constant-
  `@duration` `$Number$` addressing. Also exposes `parse_iso8601_duration`
  for `xs:duration` attributes. Malformed/truncated XML never panics —
  every failure path returns `DashParseError`.
- `smooth_parse` (issue #759 T1): a hand-rolled MS-SSTR **client manifest**
  parser (`SmoothManifest::parse`), the structural inverse of `smooth`'s
  `SmoothPackager` writer — reuses the shared `xml_parse` tokenizer (no
  second XML parser), `no_std`+`alloc`. Parses `SmoothStreamingMedia`/
  `StreamIndex`/`QualityLevel`/`c` (§2.2.2.x), including the live-only
  `IsLive`/`LookAheadFragmentCount`/`DVRWindowLength` attributes (§2.2.2.1).
  `StreamIndex::enumerate_chunks` expands a `c@r` repeat run into the
  `(t, d)` sequence, capped at `MAX_CHUNK_RUN` (100k, mirroring
  `dash_parse::MAX_TIMELINE_SEGMENTS`) against a hostile Manifest's unbounded
  `<c r="...">`; `hex_decode`-ing a `QualityLevel@CodecPrivateData` value is
  likewise capped at `MAX_CODEC_PRIVATE_DATA_HEX_LEN` before any decode
  allocation. `StreamIndex::resolve_fragment_url` substitutes the
  `{bitrate}`/`{start time}` tokens (§2.2.4.1) into the fragment-URL
  template. Because Smooth has no bootstrapping init segment,
  `track_spec_from_quality_level` synthesizes a `pipeline::TrackSpec` from a
  `QualityLevel`'s `CodecPrivateData` (Annex-B SPS/PPS → `avcC` for
  `FourCC="H264"`, raw `AudioSpecificConfig` → `esds` for `FourCC="AACL"`) —
  feed the result to `pipeline::build_init_segment` so `media::Fmp4Demux` can
  absorb the Smooth fragment stream. Also splits `rtp_sdp::avc_config_from_sprop`/
  `aac_config_from_asc_hex` into byte-level building blocks
  (`avc_config_from_sps_pps`/`aac_config_from_asc_bytes`) that a non-SDP
  caller (this module) can reuse directly, rather than duplicating the SPS
  classification / `avcC`/`esds` construction logic.
- **Shared `xml_parse` tokenizer** (issue #758 T1 + #759 T1): both `dash_parse`
  and `smooth_parse` modules extract and reuse a hand-rolled, no_std-capable
  XML token stream parser (`xml_parse::XmlTokenizer`) that neither depends on
  an external XML library nor allocates during parsing — the tokenizer walks
  wire bytes and yields tokens on demand.

### Fixed

- `dash_parse` (issue #758 T1): two critical remote alloc-DoS vectors in the
  MPD parser capped + end-tag name matching to prevent silent truncation:
  1. `SegmentTimeline::enumerate` now returns `Result` and caps total segment
     enumeration at `MAX_TIMELINE_SEGMENTS` (100k), rejecting hostile MPDs with
     unbounded `<S r="...">` repeats instead of allocating/looping unboundedly.
  2. `SegmentTemplate::resolve` clamps `%0Nd` format width to `MAX_FORMAT_WIDTH`
     (20 digits, the max for u64), defending against a hostile `$Number%9999999999d$`
     template allocating/looping unboundedly.
  3. All element parsing functions now validate closing-tag names — a stray
     `</Period>` no longer silently truncates the Period list. `Mpd::parse` +
     callers now return `DashParseError::MismatchedEndTag` on nesting errors.

## [0.18.1] - 2026-07-21

### Added

- `RtpStreamDepacketiser::push_sender_report`/`push_rtcp` + `sync_start_decode_times`
  (issue #722): RTCP Sender Report (RFC 3550 §6.4.1) NTP-wallclock ↔
  RTP-timestamp correlation for cross-track A/V sync, replacing the module's
  `TODO(P5.3)`. Feeding an SR for at least two tracks lets
  `sync_start_decode_times` compute each anchored track's `start_decode_time`
  on one common wallclock, preserving the real inter-track offset that
  independent per-track rebase-to-0 discards. Strictly additive/opt-in: with
  no Sender Reports fed, `sync_start_decode_times` returns an empty `Vec` and
  existing callers keep the unchanged v1 behaviour.

## [0.18.0] - 2026-07-21

### Changed (BREAKING)
- Renamed `RtpPacketiser`, `RtpDepacketiser`, `RtpStreamDepacketiser`, and the
  free functions `packetise_klv`/`depacketise_klv` to British spelling (issue
  #663; all were previously spelled with a "z"). Pure rename —
  behaviour-preserving, no functional change. RFC 6184's SDP `fmtp`
  `mode`-selection attribute key is an external wire-protocol string and was
  deliberately left spelled exactly as the RFC defines it.

### Added

- `hls::MediaPlaylist::parse` + `hls::MasterPlaylist::parse` (issue #717
  slice 1): the symmetric inverse of the existing `to_m3u8()` renderers,
  parsing an m3u8 string back into the same structs — so an LL-HLS client
  can reuse the origin's wire model rather than growing a second one.
  Recognizes `#EXTM3U`/`#EXT-X-VERSION`/`#EXT-X-TARGETDURATION`/
  `#EXT-X-MEDIA-SEQUENCE`/`#EXT-X-DISCONTINUITY-SEQUENCE`/`#EXTINF`/
  `#EXT-X-ENDLIST`/`#EXT-X-DISCONTINUITY`/`#EXT-X-BYTERANGE`/`#EXT-X-MAP`
  plus the LL-HLS client-relevant tags `#EXT-X-PART-INF`,
  `#EXT-X-SERVER-CONTROL` (`CAN-BLOCK-RELOAD`/`PART-HOLD-BACK`/
  `CAN-SKIP-UNTIL`), `#EXT-X-PART` (`DURATION`/`URI`/`INDEPENDENT`/`GAP`/
  `BYTERANGE`), `#EXT-X-PRELOAD-HINT` (`TYPE`/`URI`/byte-range),
  `#EXT-X-RENDITION-REPORT`, `#EXT-X-SKIP` (delta updates), and
  `#EXT-X-STREAM-INF`/`#EXT-X-I-FRAME-STREAM-INF` on the Multivariant side.
  Unrecognized tags are preserved verbatim into `extra_tags` (never an
  error); a malformed known tag (missing required attribute, unparsable
  value) returns the new `Error::HlsParse { line_no, line, reason }`.
  New public types: `ByteRange`, `MapTag`, `PreloadHintType`,
  `RenditionReport`, `SkipInfo`. `MediaSegment` gained `byte_range: Option<ByteRange>`
  and `map: Option<MapTag>`; `PartSpec` gained `byte_range`/`gap`;
  `LowLatencyConfig` gained `can_skip_until`/`preload_hint_type`/
  `preload_hint_byte_range_start`/`preload_hint_byte_range_length`;
  `MediaPlaylist` gained `rendition_reports`/`skip` — all breaking for any
  external struct-literal construction (all five structs now derive
  `Default`, so existing call sites can add `..Default::default()`).
  `to_m3u8()` gained matching render support for every new field
  (`#EXT-X-MAP` dedup/carry-forward, `#EXT-X-BYTERANGE`,
  `#EXT-X-SKIP`, `#EXT-X-RENDITION-REPORT`, `CAN-SKIP-UNTIL`, part
  `BYTERANGE`/`GAP`, preload-hint `TYPE`/byte-range) so the round trip is
  lossless. `#EXT-X-MEDIA` (Multivariant alternate renditions) remains
  unmodeled on both the render and parse side — a documented gap, not a
  silent drop (nothing to preserve it into on `MasterPlaylist`, which has
  no `extra_tags` field).
  - `hls::OpenSegment` (the in-progress LL-HLS segment builder) gained a
    `map: Option<MapTag>` field and an `OpenSegment::with_map` builder, so a
    muxer assembling an open segment can carry forward the Media
    Initialization Section in effect for it, mirroring `MediaSegment::map` on
    the parse side. `OpenSegment::new` still defaults to no map.
  - **Fix** (found while building the `ll-hls-client` tokio adapter, issue
    #717 slice 5): `LowLatencyConfig` gained `can_block_reload: bool` — the
    `CAN-BLOCK-RELOAD` attribute's actual `YES`/`NO` value was previously
    discarded by `parse` (only the tag's *presence* set `low_latency =
    Some(...)`), so a client had no way to distinguish a genuine
    `CAN-BLOCK-RELOAD=NO` origin from one that supports blocking reload —
    both parsed identically. `parse` now reads the real value, defaulting to
    `false` (RFC 8216bis: absent means not supported) when the attribute (or
    the whole `#EXT-X-SERVER-CONTROL` tag) is missing; `to_m3u8()` renders
    the actual value instead of always emitting `YES`.
    `LowLatencyConfig::default()` still defaults to `true` (matching every
    existing in-repo caller that builds one from scratch via
    `..Default::default()`, all of which do support blocking reload) — only
    the *parser's* default differs, deliberately, since it reflects the wire
    rather than a convenience default.

### Security

- **Bounded RTP/TS reassembly buffers** (issue #663 P5.2, audit-ingest
  #4 — memory-exhaustion hardening): two streaming-reassembly buffers
  previously grew without bound against malformed or hostile input.
  `rtp_stream::RtpStreamDepacketiser`'s per-track in-progress access-unit
  buffer (a dropped/corrupted final FU-A fragment, or a marker bit that
  never arrives, previously accumulated RTP packets for the life of the
  session) is now capped at `MAX_AU_BUFFER_BYTES` (4 MiB); on overflow the
  partial AU is dropped and `push` returns the new recoverable
  `Error::BufferCapExceeded`, with internal state already reset so the next
  packet starts a fresh AU. `ts_demux::StreamingTsDemux`'s per-PID PES
  buffer (a `payload_unit_start_indicator` that never recurs — the
  unbounded-video `PES_packet_length = 0` case on a wedged/lossy stream —
  previously accumulated forever) is now capped at `MAX_PES_BUFFER_BYTES`
  (4 MiB); on overflow the partial PES is dropped and a
  `DemuxEvent::Discontinuity` is raised for the PID. Neither cap changes
  behaviour for any well-formed stream (a real access unit/PES is orders of
  magnitude smaller); PSI/private-section buffering needed no equivalent
  change — `mpeg_ts::ts::SectionReassembler` is already inherently bounded
  by `section_length`'s 12-bit field.

## [0.17.0] - 2026-07-15

### Added

- Streaming, timing- and config-aware RTP depayloader `RtpStreamDepacketizer`
  (RFC 6184 H.264 / RFC 3640 AAC): incremental `push`/`flush`, real per-sample
  duration from RTP-timestamp deltas, `is_sync` from IDR detection. v1 assumes
  low-delay H.264 (no B-frame reorder; `composition_offset = 0`), one AAC access
  unit per packet, and in-arrival-order packet feed. `RtpStreamTrack` is
  `#[non_exhaustive]` — construct via `RtpStreamTrack::new`.
- SDP fmtp/rtpmap → `CodecConfig` helpers in `rtp_sdp`, all re-exported at the
  crate root (issue #702): `fmtp_param` — a proper, anchored (no
  substring-match false positives), charset-safe parser for the `a=fmtp:<pt>
  <params>` `;`-separated `key=value` list (RFC 4566 §5.14); full-fmtp-line
  entry points `avc_config_from_fmtp` (RFC 6184 §8.1
  `sprop-parameter-sets` → avcC) and `aac_config_from_fmtp` (RFC 3640 §4.1
  `config` → esds) built on it; and `rtpmap_clock_rate`, parsing the
  companion `a=rtpmap:<pt> <encoding>/<clock>[/<channels>]` clock rate (RFC
  4566 §6). The prior value-level `aac_config_from_fmtp(config_hex)` is
  renamed `aac_config_from_asc_hex` (breaking) to make room for the new
  full-fmtp-line function of the same codec-pair naming; `avc_config_from_sprop`
  is unchanged. This replaces the fragile hand-rolled substring fmtp parsing
  multimux previously needed to do itself.
- `hls::OpenSegment` + `MediaPlaylist::open_segment` (issue #702): renders
  an in-progress, `#EXTINF`-less LL-HLS segment as trailing `#EXT-X-PART`
  lines at the live edge (RFC 8216bis §4.4.4.9), so a live LL-HLS origin can
  publish its still-open trailing segment through the library instead of
  hand-rolling `#EXT-X-PART` lines. Opt-in and gated the same way as the
  existing closed-segment parts: rendered only when `low_latency` is `Some`.
  `MediaPlaylist` gained the `open_segment: Option<OpenSegment>` field
  (breaking for any external struct-literal construction).

## [0.16.0] - 2026-07-14

### Added

- **`CencEncryptor` — CENC/CBCS encrypt path** (issue #564): a new
  `Encrypt` impl that protects a cleartext `Media` in place, the write-side
  counterpart to the existing `CencDecryptor`. Takes an
  `EncryptConfig { scheme, kid, key, iv, pattern, subsample }`: `scheme`
  selects `cenc` (AES-128-CTR, full-block) or `cbcs` (AES-128-CBC,
  `crypt`:`skip` pattern); `iv` is an `IvGen` (`Counter { base }` — an 8-byte
  per-sample counter; `Explicit(Vec<Vec<u8>>)` — one caller-supplied IV per
  sample; `Constant([u8; 16])` — the standard real-world `cbcs` convention,
  `tenc.default_constant_IV` with no per-sample `senc` IV); `subsample`
  selects the per-codec clear/protected byte-range policy (`SubsamplePolicy`).
  Encrypting a track populates `Track::encryption` (`TrackEncryption`
  carrying the resolved `tenc` + a `SampleEncryptionEntry` per sample) for the
  muxer's box emission and the DASH/HLS signalling below to read.
- **`protect_init_segment` / `protect_media_segment` — CENC/CBCS box
  emission** (issue #564): post-processing passes over an already-muxed CMAF
  init/media segment that splice in the CENC/CBCS boxes from a
  `TrackEncryption`, without CENC plumbing through the lower-level
  `TrackSpec`/pipeline: `protect_init_segment` (`init_segment.rs`) rewrites
  the target track's sample entry to `encv`/`enca` + `sinf`
  (`frma`/`schm`/`schi`/`tenc`), recomputing every ancestor box
  (`stsd`/`stbl`/`minf`/`mdia`/`trak`/`moov`) from its typed children;
  `protect_media_segment` (`movie_fragment.rs`, given a `FragmentProtection`
  per protected `traf`) adds the fragment's `senc`/`saiz`/`saio` (`saio`
  anchored `moof`-relative, verified against Bento4's `mp4decrypt` — see the
  e2e entry below). Every other byte, box, and track round-trips unchanged.
- **DASH/HLS CENC/CBCS DRM signalling** (issue #564): both driven straight off
  `Track::encryption` — no DRM logic in either. **DASH**
  (`DashPackager::package`) auto-derives the generic-CENC identification
  element per `AdaptationSet` — `<ContentProtection
  schemeIdUri="urn:mpeg:dash:mp4protection:2011" value="cenc"|"cbcs"
  cenc:default_KID="...">` (ISO/IEC 23001-7) — from the set's encrypted
  tracks; `ContentProtectionSystem` gained an optional `pssh: Option<Vec<u8>>`
  field so caller-supplied DRM-system entries
  (`schemeIdUri="urn:uuid:..."`, e.g. built with the `drm` module's pssh
  builders) render a base64 `<cenc:pssh>` child. **HLS** — the new
  `cenc_ext_x_key(scheme, kid, key_uri)` renders
  `#EXT-X-KEY:METHOD=SAMPLE-AES,URI="...",KEYFORMAT="urn:mpeg:dash:mp4protection:2011",KEYFORMATVERSIONS="1",KEYID=0x<kid>`
  for `cbcs`, returning `None` for `cenc` (AES-CTR has no valid HLS `METHOD` —
  `cenc`-protected CMAF is signalled on the DASH side only). A new runnable
  example, `examples/cenc_encrypt.rs`, drives the whole path (demux -> encrypt
  -> mux -> protect -> DASH/HLS signalling) against the real
  `fixtures/ts/h264/main.ts` fixture.
- **CENC/CBCS encrypt-path end-to-end proof** (issue #564): new
  `tests/cenc_encrypt_e2e.rs` exercises the full `CencEncryptor::encrypt` ->
  `CmafMux::package` -> `protect_init_segment`/`protect_media_segment`
  pipeline against `fixtures/ts/h264/main.ts`, then verifies the resulting
  fMP4 two independent ways: a self round-trip through `CencDecryptor`, and a
  golden-interop cross-check against Bento4's real `mp4decrypt` CLI. Both
  `cenc` and `cbcs` pass; the `cenc` case confirms the `saio` moof-relative
  anchor decision against real third-party tooling.

### Fixed

- **`cenc_decrypt`: fragmented CMAF support (`moof`/`traf`/`senc`/`saiz`/`saio`) +
  `cbcs` (AES-CBC pattern) decrypt** (issue #564): `CencDecryptor` previously
  only supported progressive fMP4 (single `moov`/`mdat`, sample layout from
  `stsz`/`stsc`/`stco`) — the real-world fragmented CMAF case (`moov` + one or
  more `moof`/`mdat` pairs, each `traf` carrying its own `senc`/`saiz`/`saio`)
  was entirely unsupported. `CencDecryptor::from_fmp4`/`demux` now walk every
  `moof`, matching each `traf` to its `moov`-declared track by `tfhd.track_id`
  and concatenating every fragment's samples in file order, reusing the
  already-typed fragment parsers in `movie_fragment` (`MovieFragmentBox`,
  `TrackFragmentHeaderBox`, `TrackFragmentRunBox`) rather than a second
  `moof`/`traf`/`trun` walker.
  Also implements the `cbcs` (AES-128-CBC pattern cipher) scheme, previously
  unimplemented (`Decrypt::decrypt` unconditionally rejected any non-`cenc`
  scheme): the `default_crypt_byte_block`:`default_skip_byte_block` pattern is
  applied across a sample's protected bytes, chaining across pattern-skip runs
  within one subsample's protected range and resetting to the sample's seed IV
  at the start of every subsample's protected range (see the next entry — the
  cross-subsample reset rule was corrected after this fix originally shipped),
  with the IV resolved from either the per-sample `senc` entry or the track's
  `tenc.default_constant_IV`.
  New fixtures `fixtures/transmux/h264_cenc.mp4` / `h264_cbcs.mp4` (real,
  fragmented, Bento4 `mp4encrypt`-produced) back
  `tests/cenc_fragmented_fixture.rs`, including a golden-interop cross-check
  against Bento4's own `mp4decrypt`.
- **`cbcs`'s CBC pattern chain now resets per subsample, and `cenc_encrypt`
  gained constant-IV/16-byte-IV support** (issue #564): `cenc_crypto.rs`'s
  `cbcs` pattern cipher (shared by `CencEncryptor` and `CencDecryptor`)
  previously carried its running CBC chain over from one subsample's last
  encrypted block into the *next* subsample's first encrypted block; it now
  resets the chain to the sample's resolved seed IV at the **start of every
  subsample's protected range**, while still chaining correctly *within* one
  subsample's own pattern-skip runs (unchanged, and unchanged for `cenc`'s CTR
  counter, which stays continuous across subsamples as before). Triangulated
  against Bento4's `mp4decrypt` and Shaka Packager (ISO/IEC 23001-7 itself is
  unowned/paid, so the reference implementations are the source of truth): the
  old cross-subsample-continuous chain reproduced only the first protected
  subsample of a multi-subsample sample correctly and silently diverged from
  Bento4 on every later subsample's first crypt block, while still
  round-tripping through this crate's own encrypt/decrypt pair
  (self-consistent, not spec/interop-correct) — undetectable without an
  external oracle. `cenc_encrypt.rs`'s `IvGen` gained a `Constant([u8; 16])`
  variant (the standard real-world `cbcs` convention: `tenc.default_constant_IV`
  + `default_per_sample_iv_size = 0`, no per-sample `senc` IV), and
  `default_per_sample_iv_size` is now derived from the chosen `IvGen` instead
  of a hard-coded `8` (which Bento4's `mp4decrypt` silently no-ops on for
  `cbcs`). `tests/cenc_encrypt_e2e.rs`'s `cbcs` case now uses
  `SubsamplePolicy::Video` (a real per-NAL multi-subsample map — the case that
  exposed the bug) and `IvGen::Constant`, proving both the fix and the
  constant-IV wire convention end to end against the real `mp4decrypt` oracle;
  `tests/cenc_fragmented_fixture.rs`'s existing single-subsample-per-sample
  `h264_cbcs.mp4` regression (which the bug never affected, since it never
  crosses a subsample boundary) remains byte-exact green.

### Security

- **CENC encrypt-path input validation hardening** (issue #564 review): the
  encrypt API previously accepted nonsense configuration and silently shipped
  unprotected or corrupt output instead of erroring. `CencEncryptor::encrypt`
  now rejects: a per-sample `IvGen::Explicit` IV whose length isn't exactly 8
  or 16 bytes (an empty IV previously built an all-zero AES-CTR counter — a
  two-time-pad reusing the same keystream across every sample); a `cbcs`
  pattern with `crypt_byte_block == 0` and a nonzero `skip_byte_block` (the
  shared `cenc_crypto::cbcs_sample`, used by both encrypt and decrypt, now
  guards this — previously it left the "protected" range in cleartext while
  `tenc.default_is_protected` still claimed protection); and a `cbcs` pattern
  component (`crypt_byte_block`/`skip_byte_block`) above 15, which would
  otherwise silently truncate to its low 4 bits when packed into `tenc`
  (ISO/IEC 23001-7 §12.2). Also promotes a `debug_assert` in
  `movie_fragment::protect_media_segment`'s `moof`/`saio`-offset consistency
  check to a real `Error` return (release builds no longer risk silently
  shipping a corrupt `moof`), and tightens that function's doc comment to
  state it protects a single-fragment media segment (one `moof`/`mdat`), which
  is its actual (and the normal CMAF) behaviour.

## [0.15.3] - 2026-07-12

### Added

- **`ssai_ad_stitch` example** (issue #664): a runnable, real-fixture
  end-to-end SSAI (server-side ad insertion) walkthrough wiring
  `scte35-splice` (cue parsing), `timed-metadata` (SCTE-35 -> HLS
  `EXT-X-DATERANGE` / DASH `emsg` conversion), and transmux's own
  `splice_insert` + HLS/DASH packaging together: extracts a hand-built,
  spec-correct `splice_insert` cue from a real MPEG-2 TS PID, converts its
  90 kHz PTS to the base track's own timescale, splices in a stand-in ad
  clip, and renders both an HLS media playlist (`#EXT-X-DISCONTINUITY` +
  `#EXT-X-DATERANGE`) and a DASH MPD (`InbandEventStream` + an inband `emsg`
  box) describing the spliced timeline. `cargo run -p transmux --example
  ssai_ad_stitch`; covered by `transmux/tests/ssai_ad_stitch.rs`, which
  `#[path]`-includes the example and asserts on the exact rendered manifest
  text and a full `emsg` -> SCTE-35 round-trip. Dev-dependency only
  (`scte35-splice`, `timed-metadata`) — no change to transmux's own public
  API or its dependency graph.

### Fixed

- **`splice::splice_insert` mis-scaled the ad/resume cut point on every
  non-anchor track whose media timescale differs from the anchor (video)
  track's** — which is virtually always true for real content (e.g. 90 kHz
  video vs. 44.1/48 kHz audio). The video-timescale tick offset used to be
  passed straight to `sample_index_at_offset` for the audio track without
  any unit conversion, so the audio split landed at the wrong wall-clock
  position (and could run past the end of the audio samples, panicking on
  index-out-of-bounds) on any base media with video and audio at different
  timescales. `splice_insert` now rescales the offset into each track's own
  timescale before searching for its split sample. No existing test exercised
  a multi-track (video + audio) `Media` before this fix — none of
  `transmux/tests/splice.rs`'s cases used more than one track; the new
  `ssai_ad_stitch` example/test (issue #664) exercises a real video+audio
  splice and would have caught this immediately.
- **DASH output emitted every Representation's segments as the full
  multi-track CMAF artefact instead of a genuinely single-track one** (#614).
  `OutputFormat::Dash` muxed one multi-track `CmafMux` blob from all tracks
  and cloned it under every `init-stream{id}.m4s`/`chunk-stream{id}-1.m4s`
  name, so each DASH Representation's segments carried every other track's
  samples too, violating ISO/IEC 23009-1 §5.3.9.1 — invisible to the golden
  gate test's own ffprobe-based checks because they only run against a
  dash-demuxer-capable ffprobe build (rare locally, present on CI, where the
  test was failing). Each track's segments are now muxed from a filtered
  single-track `Media` (`Media::select_tracks_by`), and the golden gate
  `ts_to_dash_mpd_validated` test gained its own single-track segment
  assertion (`assert_single_track_matches_source`) to keep catching this
  class of regression instead of loosening the existing multi-track check.

### Changed

- **Internal only, no public API change**: the RTCP control-packet codec
  (`SenderReport`/`ReceiverReport`/`SourceDescription`/`Bye`/`App`/
  `RtcpPacket`/`CompoundPacket` and friends) moved to the new standalone
  [`rtcp-packet`](https://crates.io/crates/rtcp-packet) crate (issue #654,
  part of epic #653 — the same extraction `rtp-packet` went through in
  #646/#650). `transmux::rtcp` is now a thin `pub use rtcp_packet::*;`
  re-export, so every `transmux::rtcp::*` and crate-root `transmux::*` call
  site keeps working unchanged; existing RTCP tests
  (`transmux/tests/rtcp.rs`) pass byte-for-byte unchanged. Not released as
  its own transmux version bump (same precedent as the rtp-packet
  migration).

## [0.15.2] - 2026-07-09

### Fixed

- **DVB `stream_type 0x06`/`0x15` Dolby/DTS audio never classified past
  opaque data** (#641). AC-3/E-AC-3/DTS carried the standard DVB way --
  `stream_type 0x06` (PES private data) or `0x15` (metadata in PES) plus an
  AC-3 (`0x6A`), enhanced AC-3 (`0x7A`), or DTS (`0x7B`) ES_info descriptor,
  per ETSI EN 300 468 -- fell through to opaque `CodecConfig::Data` and was
  silently dropped from HLS/fMP4 output, exactly like the native
  `0x81`/`0x87`/`0x8*` stream_types would have been recognised. The PMT
  parser now consults the ES_info descriptor loop for those two
  `stream_type`s and reclassifies to the matching audio codec, reaching the
  existing `ConfigProbe::Ac3`/`Eac3`/`Dts` syncframe recovery unchanged.

## [0.15.1] - 2026-07-07

### Fixed

- **MPEG audio / ADTS frame splitting never resynced past a bad sync**
  (#638). `split_mpeg_audio_frames` and `split_adts_frames` assumed a PES
  payload always starts exactly on a frame boundary; a real DVB-S broadcast
  multiplexer routinely splits PES payloads without regard to audio frame
  length, so a misaligned payload silently yielded zero frames (a track
  stuck in `Probing` forever if no buffered PES happened to align, or
  silently dropped samples on an already-live track). Both splitters, and
  the MP2/AAC config-probe backlog scans, now resync forward to the next
  valid frame header instead of bailing on the first byte that isn't one.

## [0.15.0] - 2026-07-06

### Added
- **Late-resolving live tracks: `DemuxEvent::TracksResolved` +
  `StreamingTsHlsSegmenter::add_track`** (#624). A live MPEG-TS feed resolves
  `DemuxEvent::TrackAdded` incrementally per PID (`ts_demux.rs`'s
  `Probing`→`Parked`/`Live` lifecycle), and an audio PID's first frame
  commonly parses after the first video keyframe — a consumer that built
  `StreamingTsHlsSegmenter` at the first video keyframe therefore got a
  permanently video-only segmenter with silently no audio, and no way to fix
  it. `StreamingTsDemux` now emits `DemuxEvent::TracksResolved` once every
  currently-known PMT-declared PID has left `Probing` (no PID stuck
  probing), re-arming (and firing again) if a later PMT version bump adds a
  new PID that itself then resolves — de-duplicated against a
  known-PID-count high-water mark so it never fires once per repeated PMT
  section or per packet on an already-stable track set.
  `StreamingTsHlsSegmenter::add_track(spec)` registers a track after
  construction: errors on a `track_id` collision; otherwise, if nothing has
  been cut or buffered yet (`total_segments == 0`, every track's `pending`
  empty) and the newly-added track is AVC while the current anchor isn't, the
  anchor (and its target-duration tick count) is recomputed to the new video
  track — recovering the construction-time "first video, else first track"
  rule for the case this issue targets — otherwise the existing anchor and
  already-cut segments are left untouched and the track simply joins future
  muxing. Segments cut before `add_track` have no PES data for the new track
  (spec-legal — ISO/IEC 13818-1 §2.4.4.8 permits a PMT to declare a track
  with zero samples in a given segment); every segment cut after `add_track`
  carries it correctly in both the PMT and the PES.
- **Streaming Annex B → access-unit splitter** (`au::AccessUnitSplitter`,
  `au::split_access_units`) (#601). An IP-camera SoC encoder emits a continuous
  Annex B byte stream (ITU-T H.264 Annex B) with no TS/PES framing; the on-camera
  LL-HLS origin path needs to cut it into access units incrementally as bytes
  arrive. The new splitter buffers pushed bytes and emits each complete access
  unit at the next AU boundary — an access-unit delimiter (AVC 9 / HEVC `AUD_NUT`
  35 / VVC `AUD_NUT` 20), a VCL NAL that is the first slice of a new picture
  (AVC `first_mb_in_slice`==0 / HEVC `first_slice_segment_in_pic_flag`==1), or a
  non-VCL NAL following a VCL (H.264 §7.4.1.2.4). Codec-aware (AVC/HEVC; VVC on
  AUD/non-VCL boundaries only), `no_std`, and byte-exact: concatenating the
  emitted units reproduces the input from its first start code. Complements the
  existing per-NAL `annexb::iter_annexb_nals` and the private, one-shot AUD-only
  splitter in `ps_demux`.
- **MPEG-H 3D Audio MPEG-2 TS carriage** (#579): `ts_demux.rs` recognises PMT
  `stream_type 0x2D` (ISO/IEC 13818-1 Table 2-34 / ETSI TS 101 154 §6.8) as
  MPEG-H Audio, parses the MHAS elementary-stream packet framing
  (`transmux::mpegh`'s new packet walker — the three-tier "escaped value"
  header coding, empirically verified against a real Fraunhofer
  MPEG-H-in-TS fixture; see `private/specs-verified/mpeg/transmux/codec/mpegh-ts-101154.md`) to
  locate the `PACTYP_MPEGH3DACFG` packet's opaque `mpegh3daConfig()` payload,
  and builds a `CodecConfig::MpegH` track from it — one opaque `Sample` per
  MHAS access unit, `is_sync` set from whether the access unit is a
  random-access point (ETSI TS 101 154 §6.8.4.1). `ts_mux.rs` gains
  `EsKind::MpegH` (stream_type `0x2D`, MHAS passthrough) and synthesizes the
  PMT `MPEG-H_3dAudio_descriptor` (`0x3F` extension descriptor) from the
  track's `mpegh3daProfileLevelIndication`. `referenceChannelLayout` /
  `channel_count` / `sample_rate` are not derivable from TS-layer signalling
  alone (would require decoding the opaque `mpegh3daConfig()` bitstream,
  ISO/IEC 23008-3, paid) and are left as documented `0`/"unspecified"
  placeholders; sample timing is unaffected (durations anchor on the 90 kHz
  TS clock, not an audio sample count). No MPEG-H audio bitstream decode —
  config/sample passthrough only, mirroring the existing AC-3/DTS TS
  carriage and the crate's existing ISOBMFF `mha1`/`mhaC` support. Gated on
  `private/fixtures/ts/mpegh-cicp01-baseline.ts` fixture
  (`transmux/tests/mpegh_ts.rs`, skips cleanly when the private submodule
  isn't checked out).
- **`nal::caption_cc_data`** — extract ATSC A/53 caption SEI (in-band
  CEA-608/708 carriage) from an H.264/HEVC access unit (#599, follow-up to
  #595's SEI machinery). Walks every NAL, finds each
  `user_data_registered_itu_t_t35` SEI message (H.264 type 6 / HEVC
  prefix/suffix types 39/40, `payloadType` 4) matching the ATSC A/53 §6.2.3
  signature (country `0xB5`, provider `0x0031`, `user_identifier` `"GA94"`,
  `user_data_type_code` `0x03`), and returns the concatenated
  `MPEG_cc_data()` bytes (`cc_data()` + trailing `marker_bits`) in AU order —
  the same wire form the PES-carried `cc_data()` path already produces, ready
  for `cc_data::CcData::parse`. Reuses `recovery_point_sei`'s SEI RBSP /
  EBSP-unescape / `payloadType`-varint walk (issue #595). Works on IR sample
  bytes (length-prefixed or Annex B); no `ts_demux.rs` change. Validated
  against a real ATSC A/53 caption SEI captured byte-for-byte from
  `samples.ffmpeg.org/ffmpeg-bugs/trac/ticket2885/transformers_EIA608_H264.ts`
  (fetched on demand into `.test-streams/`, see
  `tools/fetch-test-streams.sh transformers-eia608-h264`) plus a full
  `TsDemux` round trip on the same capture.
- **Player-validated golden gate** (#569): `tests/golden_gate.rs` packages the
  real `fixtures/ts/h264_aac.ts` fixture through `transmux::cli::run_bytes`
  (the same code path the `transmux` binary uses) into CMAF/fMP4, progressive
  MP4, classic TS-HLS (segment + `.m3u8` playlist), and DASH MPD, then hands
  each artefact to an **independent** decoder — `ffprobe` — asserting it
  parses cleanly and reports the same track count / codec / dimensions /
  sample-rate as the source fixture's own `ffprobe` identification. Every
  other transmux test proves round-trip symmetry against the crate's own
  parsers only; this closes that self-referential gap with an external
  oracle. DASH falls back to a structural MPD check + per-segment `ffprobe`
  when the local `ffprobe` build lacks the `dash` demuxer (common — it needs
  libxml2); TS-HLS additionally resolves the whole playlist through
  `ffprobe`'s `hls` demuxer when present. `ffprobe` availability (and
  specific demuxers) is probed at runtime and each case skips cleanly with a
  printed reason when the tool is absent, so `cargo test` stays green without
  ffmpeg installed. A `mutated_cmaf_output_fails_the_gate` self-test proves
  the oracle bites (a truncated artefact must fail `ffprobe`, not pass). New
  non-blocking `golden-gate` CI job (`.github/workflows/ci.yml`) installs
  ffmpeg and runs the harness.

### Fixed
- **Reverted the #629 `#EXT-X-DISCONTINUITY-SEQUENCE` change — the original
  eviction-based bookkeeping was correct; the "fix" was not.** #629 diagnosed
  the header as reflecting the window's leading segment's discontinuity-count
  one cut too late, and changed it to stamp each segment's absolute count at
  cut time. A pre-tag audit re-derived RFC 8216 §6.2.1's definition — a
  segment's Discontinuity Sequence Number is the tag value, zero when there
  is none, plus the count of `EXT-X-DISCONTINUITY` tags that come before the
  segment's URI line in the Playlist — and found the "fix" double-counts: the inline `#EXT-X-
  DISCONTINUITY` tag rendered on a discontinuous segment (while it's still in
  the window) already accounts for that segment's boundary, so advancing the
  header *at the same time* makes every segment still sharing the window with
  it compute a Discontinuity Sequence Number one too high — e.g. window
  `[s2, s3]` with `s2` discontinuous: the "fix" reported both segments' true
  client-computed DSN as `2` instead of `1`. The original eviction-based
  logic (advance the header only once a discontinuous segment rolls *off* the
  window, so its own inline tag stops rendering) is exactly correct per the
  spec's formula and was verified stable at every window state. Restored it.
  The regression test (`transmux/tests/streaming_tshls.rs`) now computes each
  segment's *client-observable* DSN (header + preceding inline tags), not the
  raw header integer in isolation — the isolation-only check is what let the
  wrong "fix" pass its own test. Batch `TsHlsPackager::package` was, and
  remains, unaffected (no rolling window; always emits
  `discontinuity_sequence: 0`).
- **TS mux silently dropped HEVC/MPEG-2-video/MPEG-1/2-audio tracks** (#627).
  `ts_mux::EsKind::from_config` only mapped `CodecConfig::Avc`/`Aac`/`Ac3`/
  `Eac3`/`Dts`/`MpegH`/`Data` to a carriable elementary stream — every other
  codec fell to `None` and `plan_elementary_streams` skipped it ("uncarriable
  codec: skip, never fatal"), so a HEVC/MPEG-2-video/MPEG-1/2-audio track was
  silently absent from TS and TS-HLS output instead of degraded. Added
  `EsKind::Hevc` (stream_type `0x24`), `EsKind::Mpeg2Video` (stream_type
  `0x02`, raw ES passthrough), and `EsKind::MpegAudio` (stream_type `0x03`/
  `0x04` selected from the recovered `esds` `objectTypeIndication`, raw frame
  passthrough) — ISO/IEC 13818-1 Table 2-34. HEVC access units get the same
  independently-decodable guarantee AVC already had: a new
  `build_hevc_annexb_au` (mirroring `build_annexb_au`, HEVC's 2-byte NAL
  header and VPS(32)/SPS(33)/PPS(34) types) prepends the track's VPS/SPS/PPS
  (new `EsPlan::hevc_vps_sps_pps`, recovered from `hvcC` in AU order) to any
  keyframe access unit that does not already carry its own SPS. VVC/AV1/VP9
  are not modeled as `CodecConfig` variants in a way this container layer
  carries into TS today and remain out of scope for this fix (`EsKind` has no
  mapping for them, same as before).
- **Anchor-track selection only recognised AVC as video** (#628).
  `ts_hls::choose_anchor` and `Segmenter::new` both picked the segmentation
  anchor by matching `CodecConfig::Avc` only, so any other video codec (HEVC,
  MPEG-2 video, VVC, AV1, VP9, VP8) was never chosen as the anchor — falling
  back to "first track", which is wrong whenever video isn't track 0. Added
  `CodecConfig::is_video` (mirrors the existing `is_audio`, covering every
  video variant the enum defines) and switched both call sites to it.
  `StreamingTsHlsSegmenter::add_track` (#624) had a *third*, undisclosed
  AVC-only anchor-promotion check that #628 missed — a late-resolving HEVC
  (or any non-AVC video) track added via `add_track` never got promoted to
  anchor, silently reintroducing the audio-anchors-and-video-never-cuts bug
  for exactly the codec #627 exists to carry. Found by a pre-tag audit;
  switched to `is_video()` there too.

## [0.14.0] - 2026-07-04

### Fixed
- **Open-GOP AVC access units now anchor segmentation, not just IDR** (#595).
  Broadcast H.264 is frequently open-GOP — no IDR (NAL type 5) at all; each
  GOP opens instead with SPS(7)/PPS(8) + a non-IDR I-slice, usually announced
  by a `recovery_point` SEI (ITU-T H.264 Annex D.1.7/D.2.7). `is_keyframe_nal`
  only matched IDR, so `TsDemux`/`StreamingTsDemux` set `Sample.is_sync` to
  `false` on every access unit of such a stream, and `Segmenter` never found
  an anchor — it buffered the entire input into one giant segment.
  `transmux::nal` gains `recovery_point_sei` (parses a type-6 SEI NAL's
  `sei_message()` `payloadType`s) and `access_unit_is_rap`, which recognises
  an AVC access unit as a random-access point on IDR **or** a
  `recovery_point` SEI **or** (pragmatic open-GOP fallback) an SPS in the
  access unit; HEVC/VVC keyframe detection is unchanged (their IRAP range
  already covers CRA/BLA). `video_sample_bytes` in `ts_demux.rs` now sets
  `is_sync` via this access-unit-level check for AVC, so both `TsDemux` and
  `StreamingTsDemux` benefit. Segments opened this way are non-IDR — correct
  for open-GOP decode and DASH-IF/CMAF-acceptable, but not a strict
  ISO/IEC 14496-12 "clean" sync sample. `is_keyframe_nal`/
  `access_unit_is_keyframe` keep their strict IDR-only meaning for existing
  callers.

## [0.13.0] - 2026-07-04

### Added
- **DASH MPD generation — `$Time$`/`SegmentTimeline` addressing + live/content
  extensions** (#566), extending the existing `DashPackager`:
  - `Addressing` (`Number` default / `Timeline`) + `DashPackager::segments`
    (`Vec<TrackSegments>`, caller-supplied per-track segment durations, e.g.
    from `Segmenter`): `Addressing::Timeline` emits `$Time$` addressing with
    an explicit `<SegmentTimeline>` of run-length-encoded `<S t= d= r=>`
    entries (ISO/IEC 23009-1 §5.3.9.6); `Addressing::Number` now also accepts
    `segments` to use a real per-segment nominal `@duration` instead of the
    whole-track total, while staying unchanged when `segments` is empty.
  - Live-profile MPD attributes: `DashPackager::publish_time`,
    `time_shift_buffer_depth`, and `suggested_presentation_delay` (alongside
    the existing `availability_start_time`/`minimum_update_period`),
    ISO/IEC 23009-1 §5.3.1.2 Table 3.
  - Every `AdaptationSet` now carries a `Role` (`urn:mpeg:dash:role:2011`,
    `main`, §5.8.5.5) and, when every `Representation` agrees, an inherited
    `@lang` resolved from a TS-sourced audio track's
    `ISO_639_language_descriptor` (ETSI EN 300 468 §6.2.19) in
    `TrackSpec::es_info_descriptors`.
  - `DashPackager::content_protection` (`Vec<ContentProtectionSystem>`) — a
    `<ContentProtection>` hook (§5.8.4.1), optionally carrying
    `cenc:default_KID` (ISO/IEC 23001-7); full CENC `pssh` carriage remains a
    separate epic.
  - `DashPackager::inband_event_streams` (`Vec<InbandEventStream>`) —
    `<InbandEventStream>` (§5.3.3 / §5.10.3.3) on the video `AdaptationSet`
    for an inband `emsg` scheme/value.

## [0.12.0] - 2026-07-04


### Breaking
- `TrackSpec` gains two fields, `source_pid: Option<u16>` and
  `es_info_descriptors: Vec<u8>` (#582) — external struct literals must be
  migrated to the new `TrackSpec::new(track_id, timescale, config)`
  constructor (+ `.with_source(pid, descriptors)` to attach TS provenance).
- `CodecConfig`, `Sample`, and `TrackSpec` are now `#[non_exhaustive]` (#580,
  the crate-wide convention already applied to most other public config/error
  enums). External code can no longer build these with a struct/variant
  literal or exhaustively `match`/destructure without a wildcard arm:
  - `Sample` — construct via `Sample::new(data, duration, is_sync,
    composition_offset)` (the new general-purpose constructor),
    `Sample::from_annexb`, or `Sample::from_raw`, then `.with_source_timing(t)`
    if needed.
  - `TrackSpec` — construct via `TrackSpec::new(...)` /
    `.with_source(...)` (see above).
  - `CodecConfig` — exhaustive external `match`/`if let` sites need a
    trailing `_ =>` (or `other =>`) arm.

### Fixed
- **`avcC` high-profile extension gate + population** (#563, #582): the
  `AVCDecoderConfigurationRecord` extension gate
  (chroma_format/bit_depth_luma_minus8/bit_depth_chroma_minus8) checked
  `profile_idc ∈ {100,110,122,144}`; `144` was a pre-Amendment-3 placeholder,
  finalized by ITU-T H.264 as **profile_idc 244** ("High 4:4:4 Predictive").
  Fixed to the shared `sps::is_high_profile` set. Additionally, `TsDemux` had
  hardcoded those three fields to `None` when recovering `avcC` from a TS AVC
  stream, so High 10/4:2:2/4:4:4 lost chroma/bit-depth end-to-end — now
  populated from the SPS. (Verified against `fixtures/ts/h264/high*.ts`.)

### Added
- **Streaming/incremental classic-HLS segmentation for live input** (#571):
  `TsHlsPackager::package` needs the whole `Media` up front, which does not
  fit an unbounded live feed. `StreamingTsHlsSegmenter` is the incremental
  analogue, mirroring `Segmenter`'s CMAF push/flush model: `push(track_id,
  sample)` buffers one coded sample at a time and returns a finished `.ts`
  `TsSegment` whenever the anchor track crosses a keyframe past the target
  duration (byte-identical to the corresponding `TsHlsPackager::package`
  segment for the same input), `finish()` flushes the trailing partial
  segment, and `playlist()` renders a rolling media playlist over a
  configurable sliding window — advancing `#EXT-X-MEDIA-SEQUENCE` and
  `#EXT-X-DISCONTINUITY-SEQUENCE` as older segments roll off, and omitting
  `#EXT-X-ENDLIST` until `finish` has been called. `mark_discontinuity()`
  marks the next cut as an `#EXT-X-DISCONTINUITY` (e.g. on an upstream
  PID/PCR reset). The batch packager and the streaming segmenter now share
  one anchor-selection/cut-decision/duration implementation so the two paths
  cannot silently drift apart.
- **Origin PID + PMT ES_info descriptors on every TS-demuxed track** (#582):
  a DVB player track-picker can now select/label tracks by PID and by
  ES_info descriptor (ISO-639 language `0x0A`, DVB subtitling `0x59`, E-AC-3
  `0x7A`, …) without running its own parallel PAT/PMT parser.
  - `TrackSpec::source_pid` — the source elementary-stream PID, populated for
    every `StreamingTsDemux`/`TsDemux`-produced track (codec **and** opaque
    `CodecConfig::Data`, not just `Data` as before); `None` for non-TS
    sources (fMP4/FLV/WebM/PS/RTP).
  - `TrackSpec::es_info_descriptors` — the verbatim PMT ES_info
    descriptor-loop bytes (ISO/IEC 13818-1 §2.4.4.8) for that elementary
    stream, for every TS-demuxed track; empty for non-TS sources. transmux
    does not parse these — consumers use `dvb-si`.
  - `TrackSpec::new(track_id, timescale, config)` — the new constructor
    every non-TS demuxer/transform now builds a spec with; `.with_source(pid,
    descriptors)` attaches TS provenance (builder style).
- **Progressive (non-fragmented) MP4 demux** (#561): `ProgressiveDemux`
  (`Unpackage<Input = &[u8]>`) parses a single-file, non-fragmented `.mp4` —
  `moov` sample tables, no `moof` — into the crate's `Media` IR, the
  file-on-disk counterpart to the fragmented `Fmp4Demux` and the demux side
  of the existing `ProgressiveMux`. Reuses `Fmp4Demux`'s `stsd` →
  `CodecConfig` reconstruction verbatim; per-sample decode duration and
  composition offset come from `stts`/`ctts` (ISO/IEC 14496-12:2015
  §8.6.1.2/§8.6.1.3, v0 unsigned / v1 signed), sync flags from `stss`
  (§8.6.2, absent ⇒ all sync), and each sample's coded bytes are sliced
  directly out of the input via `stsc` + `stco`/`co64` chunk offsets
  (§8.7.4/§8.7.5, already file-absolute) and `stsz` sizes (§8.7.3). Verified
  against `fixtures/transmux/h264_aac_prog.mp4` (real interleaved,
  multi-chunk H.264 High + AAC-LC capture) with sample counts/PTS/DTS/sync
  flags cross-checked against `ffprobe -show_packets -ignore_editlist 1`,
  and a demux → `CmafMux` → `Fmp4Demux` round-trip proving byte-identical
  sample data and preserved codec config.

### Internal
- `tests/label_coverage.rs` drift-guard (#580): fails CI if any new public
  spec/field enum in `transmux/src/` lacks a `name()` + `Display` impl (the
  issue #204 convention), mirroring the guard already run in `dvb-si` and
  other crates. `ColourType` (`src/visual_ext.rs`) gained `name()` +
  `Display` as part of closing the existing gap the guard found.
- **H.264/HEVC profile-matrix hardening test** (#563):
  `tests/sps_profile_matrix.rs` — table-driven, ffprobe-oracle-backed
  coverage of `decode_avc_sps`/`decode_hevc_sps` + the `TsDemux` → `CmafMux`
  TS→IR→fMP4 path across Baseline/Main/High/High10/High422/High444/
  High-1080-cropped/interlaced + HEVC Main/Main10 (profile/level/dims/
  chroma/bit-depth/interlace/fps vs real fixtures).

## [0.11.0] - 2026-07-04


### Breaking
- **New public API surface is additive but two changes are source-breaking**
  (0.x minor bump per Cargo SemVer): `CodecConfig::Data` gained a `carriage:
  DataCarriage` field (external construct/match sites must add it), and `Sample`
  gained a `source_timing: Option<SourceTiming>` field (external struct literals
  must set it — use the `Sample::from_*` builders + `with_source_timing`). The
  new `DataCarriage` enum is `#[non_exhaustive]`.

### Added
- **Lossless carriage of ANY MPEG-2 TS elementary stream** (#576): TS→IR→TS
  is no longer limited to a hardcoded stream_type allowlist.
  - `CodecConfig::Data` gains a `carriage: DataCarriage` field
    (`Pes`/`Sections`, with `name()`/`Display`) recording whether the
    elementary stream carries PES packets or PSI/private sections
    (ISO/IEC 13818-1 §2.4.4.8 / Table 2-34).
  - **TS → IR demux**: `Codec::from_stream_type` now returns an opaque
    `CodecConfig::Data` for **every** `stream_type` it does not decode to a
    typed codec (never `None`/dropped). A fixed section-carried set (`0x05`
    private_sections, `0x0A`-`0x0D` DSM-CC, `0x14` DSM-CC synchronized
    download, `0x86` SCTE-35/ANSI-scoped) is reassembled via a
    `mpeg_ts::ts::SectionReassembler` instead of a PES assembler — each
    complete section becomes one `Sample` with no PTS/DTS
    (`source_timing: None`); every other stream_type (including the
    pre-existing `0x06`/`0x15` carriage) is PES-reassembled as before.
  - **IR → TS mux**: `EsKind::Data { stream_type, carriage }` re-emits the
    preserved `stream_type` verbatim; a PES-carried Data track is wrapped in
    a `private_stream_1` (`0xBD`) PES packet, payload pass-through; a
    section-carried Data track's samples are re-emitted directly via
    `mpeg_ts::mux::SectionPacketizer`, never PES-wrapped. `build_pmt_section`
    now writes each ES's preserved `ES_info` descriptor bytes into the PMT
    (previously always empty) so a receiver can identify a carried stream
    (e.g. its DVB subtitling/teletext descriptor); `program_info` stays
    empty. The classic TS-HLS packager (`TsHlsPackager`, built on the same
    `ts_mux` machinery) carries every such stream for free, re-emitting a
    complete PMT (every ES + its descriptors) at the start of every segment.
  - Fixed a latent packet-interleaving bug in `TsMux`/`TsHlsPackager`
    (`ts_mux::mux_tracks_at`) exposed by this change: the global
    packet-interleave sort previously keyed on the on-wire, 33-bit-wrapped
    DTS, which could reorder a single track's own packets against each other
    once its cumulative decode time crossed the wrap point (only reachable
    once an opaque `CodecConfig::Data` track — whose recovered per-sample
    durations are untrusted input — could reach the TS mux path at all). The
    interleave key is now a separate, never-wrapped monotonic value.
  - **fMP4/CMAF mux**: `CodecConfig::Data` tracks have no ISOBMFF sample
    entry, so `build_init_segment` (and therefore `CmafMux`, `ProgressiveMux`,
    `Segmenter`, `LlSegmenter`, `LlHlsSegmenter`) now **skips** them
    gracefully instead of failing the whole mux with `UnsupportedCodec` — a
    TS multiplex mixing carriable and opaque streams now produces a valid
    fMP4/CMAF output for its carriable (video/audio) tracks.
- **DTS Transport-Stream spoke** (#560): DTS is no longer dropped on the TS
  side.
  - **TS → IR demux**: PMT `stream_type` `0x82`/`0x85`/`0x8A` now resolves a
    `CodecConfig::Dts` track instead of being silently skipped. The new
    `dts::DtsCoreFrameInfo::from_es` parses a DTS **core substream** frame
    header (ETSI TS 102 114 §5.3/§5.4, sync `0x7FFE8001`) — sample rate
    (Table 5-5), channel count (Table 5-4 + LFE), samples/frame
    (`32×(NBLKS+1)`) — and `into_ddts()` builds a core-only `ddts`
    `DtsSpecificBox` from it (§E.2.2.3.2, Tables E-2/E-3), mirroring the
    existing AC-3/E-AC-3 recovery path. Each PES access unit is split into
    individual core frames (`dts::split_dts_core_frames`, using each frame's
    own `FSIZE`) and emitted as one `Sample` with interpolated per-frame
    `SourceTiming`, the same pattern as E-AC-3 syncframe splitting (#556).
  - **IR → TS mux**: new `EsKind::Dts` (`stream_type` `0x82`, ETSI TS 101 154
    §G) — a `CodecConfig::Dts` track is now emitted to TS (PES payload
    passthrough) instead of being dropped.
- **Event-driven streaming TS demuxer** (#555): `StreamingTsDemux` is a new
  incremental MPEG-2 TS demux core — `feed()` accepts bytes of any size or
  alignment (down to one byte at a time; resynchronises via
  `mpeg_ts::resync::TsResync`), `poll_event()` drains `DemuxEvent`s
  (`TrackAdded`/`TrackUpdated`/`Sample`/`Pcr`/`Discontinuity`) as they become
  known, and `finish()` flushes trailing partial access units. `TsDemux` is
  now a thin batch wrapper over it (feed the whole buffer, `finish()`, fold
  the event stream into a `Media`) — there is no separate whole-buffer demux
  implementation; every existing `TsDemux` behaviour (per-sample
  `SourceTiming`, AC-3/E-AC-3 syncframe splitting, opaque `Data` tracks, PCR
  collection, 33-bit wrap-unroll) is produced by the streaming core.
  Codec-config recovery is single-shot and incremental (mirrors the old
  whole-file `find_map` scans, applied access-unit-by-access-unit); track IDs
  and `TrackAdded` order still follow PMT declaration order (codec tracks
  first, then data tracks, each group in PMT order), independent of which
  PID's config happens to resolve first. Memory is bounded independent of
  stream length (per-PID PES/PSI reassembly state, one pending sample per
  live video/data track, small per-PID config-recovery backlogs, and a
  FIFO-capped pre-PMT `unattributed`-payload buffer for PIDs whose own packets
  arrive before their PMT registration completes — so a full-multiplex live
  feed with unrelated-service PIDs that never appear in the followed PMT stays
  bounded regardless of stream length; see the `StreamingTsDemux` doc comment
  for details.
- **Per-sample source-container timing** (#556): `Sample` gains
  `source_timing: Option<SourceTiming>` (`SourceTiming { pts, dts }`, the
  33-bit-unwrapped 90 kHz PES clock for TS sources) and a
  `with_source_timing` builder; every in-crate `Sample` constructor/literal
  updated. All mux paths (`build_media_segment`/`CmafMux`) ignore the field —
  fMP4 output timing stays duration-based.
  - `TsDemux` now sets `source_timing` on every video (H.264/HEVC/MPEG-2) and
    audio (AC-3/E-AC-3/AAC/MPEG audio) sample it emits: the first frame taken
    from a PES access unit carries that PES's unwrapped PTS/DTS exactly;
    subsequent frames split out of the same PES payload get interpolated
    timing (`pes_pts + i * samples_per_frame * 90000 / sample_rate`, floored,
    `u128` math).
  - **AC-3 syncframe splitting**: `ts_demux` now splits each PES payload into
    individual AC-3 syncframes (`ac3::split_ac3_syncframes`, using the
    Table 4.13 frame-size table — ETSI TS 102 366 §4.4.1.4 — via the new
    `Ac3SyncframeInfo::frame_len_bytes()`) instead of emitting one
    zero-duration `Sample` per PES access unit. Every syncframe gets
    `duration = AC3_SAMPLES_PER_SYNCFRAME` (1536 = 6 blocks × 256
    samples/block, §4.3.0 `syncframe()`).
  - **E-AC-3 syncframe splitting**: `ac3::split_eac3_syncframes` splits each
    PES payload into access units; a dependent-substream syncframe
    (`strmtyp == 0x1`, Annex E §E.1.2.2 `bsi()`) is concatenated into the
    preceding independent syncframe's access unit. `duration = numblks * 256`
    from the independent frame.
  - A previously TS-sourced AC-3/E-AC-3 track muxed through `CmafMux` no
    longer produces all-zero `trun` sample durations.
- **Opaque PES data tracks** (#557): PMT `stream_type` 0x06 (PES private
  data — DVB subtitles/teletext/SMPTE 2038/etc.) and 0x15 (metadata in PES)
  are now carried into the IR as a new `CodecConfig::Data { stream_type,
  descriptors }` variant (`descriptors` is the raw PMT ES_info
  descriptor-loop bytes) instead of being silently dropped. Mirrors the
  existing `CodecConfig::Vp8`/`Vorbis` WebM-only precedent: carried in the IR
  for inspection / `{TS} → IR → {TS}`, but has no ISOBMFF sample entry, so
  `build_trak`/`CmafMux` reject it with the same `Error::UnsupportedCodec`
  every other site that dispatches exhaustively on `CodecConfig` (`dash.rs`
  RFC 6381 codec string, `flv.rs` codec name, `splice.rs` codec kind) gained
  a matching `Data` arm.
  - `TsDemux` builds one Data track per opaque PES elementary stream: one
    `Sample` per PES access unit (verbatim payload bytes), `timescale =
    90_000`, `is_sync = true`, `composition_offset = 0`, `source_timing` from
    the unwrapped PES PTS/DTS, `duration` = the delta to the next access
    unit's unwrapped PTS (last sample reuses the previous duration). Data
    tracks are ordered after every codec track, in PMT order.
- **PCR timeline** (#557): `Media` gains `pub pcr: Vec<PcrSample>`
  (`PcrSample { pcr_27mhz, pid, packet_index, discontinuity }`, ISO/IEC
  13818-1 §2.4.3.4/§2.4.3.5) and a `with_pcr` builder; empty for every
  demuxer except `TsDemux`, which now collects every PCR observation from
  every TS packet's adaptation field (via `mpeg_ts::ts::TsPacket::
  adaptation_field()`), in packet order.
### Fixed
- `TsDemux`'s 33-bit PES-clock wrap-unroll (`unwrap_ts`/`decode_order`/the
  new `unwrap_all`) could misread a stream's first *genuine* PTS/DTS as a
  spurious backward wrap when an earlier access unit on the same elementary
  stream carried no PES header timing at all (its PTS/DTS default to a
  placeholder `0`) — most commonly hit by opaque PES data streams (#557),
  whose access units are sometimes sparse "heartbeat" PES packets with no
  timing. `push_access_unit` now falls back to the *previous* access unit's
  resolved timestamps (rather than a hardcoded `0`) when a PES carries
  neither PTS nor DTS, and the wrap-unroll itself defers wrap-jump detection
  until each of the PTS/DTS channels has seen its first genuine (non-`0`)
  value.

## [0.10.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.
### Added
- **HEVC SPS VUI timing fields** (#546): `HevcSpsInfo` gains three new fields —
  `num_units_in_tick: Option<u32>`, `time_scale: Option<u32>`, and
  `fps: Option<f32>` — mirroring the AVC equivalents added in #523.
  `decode_hevc_sps` now walks the full HEVC SPS syntax (ITU-T H.265 §7.3.2.2.1)
  past the mandatory fields to parse `vui_parameters()` (§E.2.1) and extract
  `vui_num_units_in_tick`/`vui_time_scale`.  Frame rate is derived as
  `vui_time_scale / vui_num_units_in_tick` (no factor-of-2 — HEVC, unlike H.264,
  expresses the tick rate directly).  All three fields are `None` when
  `vui_parameters_present_flag` or `vui_timing_info_present_flag` is 0, or when
  the SPS is truncated before the VUI.  The `Eq` derive is dropped from
  `HevcSpsInfo` (now `PartialEq` only) to accommodate the `f32` field, matching
  the pattern established for `AvcSpsInfo`.
- **HLS Sample-AES + full-segment AES-128 encryption** (#479): new `sample_aes`
  module (feature `sample-aes`) implementing Apple's HLS-native content
  protection — distinct from CENC — per Apple's "MPEG-2 Stream Encryption Format
  for HTTP Live Streaming" (`private/specs-verified/mpeg/transmux/drm/hls-sample-aes.md`) and RFC 8216
  §4.3.2.4. All crypto stays feature-gated; the default `no_std` core build pulls
  none.
  - **AES-128 full segment** (`METHOD=AES-128`): `aes128_encrypt_segment` /
    `aes128_decrypt_segment` — AES-128-CBC over the whole segment with PKCS#7
    padding.
  - **H.264 SAMPLE-AES**: `h264_encrypt_nal` / `h264_decrypt_nal` — encrypts only
    NAL types 1 and 5 longer than 48 bytes, with a 32-byte clear leader and the
    16-byte-block / ≤144-byte-skip (~10%) pattern; emulation-prevention bytes are
    stripped before encryption and re-inserted after; IV reset per NAL.
  - **AAC / AC-3 / E-AC-3 SAMPLE-AES**: `aac_encrypt_frame`/`aac_decrypt_frame`
    (ADTS header + 16-byte leader clear) and `ac3_encrypt_frame`/
    `ac3_decrypt_frame` (16-byte leader clear), 16-byte CBC blocks, `<16` trailer
    clear.
  - **`EXT-X-KEY` rendering**: `ExtXKey` (`METHOD`/`URI`/`IV`/`KEYFORMAT`/
    `KEYFORMATVERSIONS`) with `HlsEncryptionMethod` (`AES-128` / `SAMPLE-AES`),
    `ExtXKey::fairplay_sample_aes` (`skd://` + `com.apple.streamingkeydelivery`),
    `ExtXKey::aes128`, and `iv_from_sequence_number` (implicit IV = media
    sequence number as a 128-bit big-endian integer).
  - AES-128-CBC pinned by a NIST SP 800-38A F.2 known-answer test; the block
    cipher is the RustCrypto `aes` crate driven by the new `cbc` mode crate (the
    only added dependency).
- **Multi-DRM `pssh` init-data generation** (#480): new `drm` module building
  the system-specific `Data` payloads and convenience `pssh`-box builders on top
  of the existing `ProtectionSystemSpecificHeaderBox` (ISO/IEC 23001-7 §12.1).
  - DRM system-ID UUID consts: `WIDEVINE_SYSTEM_ID`, `PLAYREADY_SYSTEM_ID`,
    `FAIRPLAY_SYSTEM_ID`, `COMMON_SYSTEM_ID`.
  - **PlayReady**: `playready_wrmheader` (WRMHEADER v4.2.0.0 XML, UTF-16LE at
    emit), `playready_pro` (the PlayReady Object: `u32` LE length, `u16` LE
    record count, type-`0x0001` header record), and `playready_pssh`. The
    critical CENC-UUID ↔ PlayReady LE-GUID byte-swap is exposed as
    `cenc_kid_to_playready` / `playready_kid_to_cenc`.
  - **Widevine**: `widevine_pssh_data` (hand-encoded `WidevineCencHeader`
    protobuf — repeated `key_id`, `provider`, `protection_scheme`; minimal
    varint + length-delimited encoding, no protobuf crate) and `widevine_pssh`.
  - **FairPlay**: `fairplay_pssh_data` / `fairplay_pssh` (the `skd://` URI as
    UTF-8 `Data` — packager convention, not a formal spec).
  - `ProtectionSystemSpecificHeaderBox` gains `parse_box` (full-box parse) and
    `to_vec` (whole-box serialize, lengths rebuilt from fields).
  - No new dependency: base64/UTF-16LE/protobuf helpers are hand-rolled.
- **KLV timed metadata + KLV-over-RTP** (#478): a new `klv` module implements
  SMPTE ST 336 KLV framing (via MISB ST 0601 + RFC 6597) and the MISB ST 0601
  UAS Datalink Local Set.
  - **BER length** codec (`encode_ber_length` / `ber_length`): short form
    (`< 128`) and long form (`0x80 | N` + `N` big-endian bytes), round-trippable;
    indefinite form rejected.
  - **BER-OID tag** codec (`encode_ber_oid` / `ber_oid`) for Local Set item keys.
  - **`KlvItem`** — a 16-byte `UniversalLabel` key + value, with `Parse`/
    `Serialize` (the wire length is *computed*, never echoed).
  - **`UasLocalSet`** / **`LocalSetItem`** — the MISB ST 0601 packet (`UAS_LS_KEY`
    Universal Label wrapping BER-OID-tagged items): `precision_timestamp()`
    (tag 2, u64 BE µs since the POSIX epoch), `serialize_with_checksum()` +
    `verify_checksum()` (tag 1 = CRC-16/CCITT, poly `0x1021`, init `0xFFFF`, over
    the whole packet incl. the UL key), and `crc16_ccitt`.
  - **KLV-over-RTP** (`rtp::packetize_klv` / `rtp::depacketize_klv`, RFC 6597,
    `smpte336m`): a KLV unit placed directly after the fixed header (no payload
    header), fragmented across sequential packets sharing one timestamp with the
    marker bit on the final fragment; new `DEFAULT_KLV_PT` / `KLV_ENCODING_NAME`.

## [0.9.0] - 2026-07-03
### Added
- Release-audit fixes: `rtcp` length uses `saturating_sub` (latent underflow);
  `avc1` bare-parse error `need` matches its guard; `cli::Container`/`OutputFormat`
  gain `#[non_exhaustive]`; new `RtmpError::UnknownControlMsgType` (was a misleading
  `BadControlLength{need:0}`); added an `RtmpMux` full-chain IR round-trip test.
- **Trick-play manifest signalling — HLS + DASH** (#477): playlist and MPD
  APIs for signalling an I-frame-only (trick-play / scrubbing) rendition
  derived by `derive_iframe_track`.
  - **HLS `#EXT-X-I-FRAME-STREAM-INF`** (RFC 8216 §4.3.4.2): new
    `IFrameVariant` struct + `MasterPlaylist::iframe_variants: Vec<IFrameVariant>`;
    `to_m3u8` renders each as a single `#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=…,URI="…"`
    tag line (URI is an attribute, not a following line — unlike `EXT-X-STREAM-INF`).
    Zero iframe variants → no tag emitted (strict opt-in).
  - **HLS `#EXT-X-I-FRAMES-ONLY`** (RFC 8216 §4.3.3.6): new
    `MediaPlaylist::iframes_only: bool`; when `true`, emits the tag in the
    header block and bumps the rendered version to ≥ 4 as required by the spec.
    Defaults `false` — existing playlists are byte-for-byte unchanged.
  - **DASH trick-mode `AdaptationSet`** (ISO/IEC 23009-1 §5.8.5.8): new
    `TrickModeAdaptationSet` + `TrickModeRepr` structs, `DashPackager::trick_mode:
    Option<TrickModeAdaptationSet>`. When set, `package()` emits an additional
    `AdaptationSet` with `<SupplementalProperty
    schemeIdUri="urn:mpeg:dash:trickmode:2016" value="<main-id>"/>` and
    `maxPlayoutRate`/`codingDependency="false"`. The scheme URI is the named
    constant `TRICKMODE_SCHEME`. Defaults `None` — existing MPDs unchanged.
  - All changes are additive; no existing public API is modified.
- **HEVC (H.265) elementary streams TS → IR** (#467): `TsDemux` now carries
  `stream_type 0x24` HEVC video into the neutral `Media` IR. The in-band
  VPS/SPS/PPS NAL units are gathered from the Annex-B access units, the SPS is
  decoded (`decode_hevc_sps`) for coded geometry + profile/tier/level/chroma/
  bit-depth, and an `hvcC` `HEVCDecoderConfigurationRecord` is assembled into a
  `hvc1` `CodecConfig::Hevc` track — identical to the config `Fmp4Demux`
  recovers from an fMP4 `hvcC`, so `{HEVC-in-TS} → IR → {any}` composes.
  Per-sample `is_sync` marks IRAP access units (HEVC NAL types 16..=23). Both
  8-bit (Main) and 10-bit (Main 10) streams are supported. DTS-from-TS remains
  unimplemented (no `CodecConfig` DTS-from-ES variant). Additive change.
- **`AvcSpsInfo` VUI timing fields** (#523): `decode_avc_sps` now parses the H.264
  VUI `timing_info` block (ITU-T H.264 §E.1.1) and exposes three new optional
  fields on `AvcSpsInfo` — `num_units_in_tick: Option<u32>`, `time_scale:
  Option<u32>`, and `fps: Option<f32>` (= `time_scale / (2 × num_units_in_tick)`).
  All three are `None` when `vui_parameters_present_flag` or
  `timing_info_present_flag` is 0.  The VUI is walked in syntax order
  (aspect_ratio_info → overscan_info → video_signal_type → chroma_loc_info →
  timing_info) with no new dependencies.  Additive change; existing callers are
  unaffected.
- **`transmux` command-line packager + `cli` feature** (#482): a new opt-in
  `cli` feature (`clap` + `std`) builds a `transmux` binary that wires the
  existing demux and mux spokes into an any-to-any packager — `transmux <in>
  -o <out> -f <format>`. The input container is autodetected from its leading
  bytes (MPEG-TS `0x47`+188, MP4/CMAF `ftyp`/`styp`/`moov`/`moof`, MPEG-PS
  `00 00 01 BA`, WebM/EBML `1A 45 DF A3`, FLV `"FLV"`), demuxed to the neutral
  [`Media`] IR, then packaged into `cmaf` / `hls` / `ts-hls` / `dash` / `ts` /
  `progressive` (selected by `-f/--format` or inferred from the output
  extension). Flags: positional `<IN>` or `-i/--input`, `-o/--output`,
  `-f/--format`, `--segment-duration`, `--ll` (LL-DASH), `--tracks`, and (under
  the `cenc` feature) `--decrypt`/`--key`. Follows `docs/CLI-STANDARD.md` (clap
  derive, named flags, auto `--help`/`--version`). The library itself stays
  `no_std` and gains no dependencies; only the `cli` feature/binary pulls
  `clap`+`std`. New public module [`cli`] with a testable
  [`cli::run_bytes`] core and [`cli::detect_container`].
- **Low-Latency HLS — partial segments + preload hints** (#454, RFC 8216bis):
  a new [`ll_hls`] module with [`LlHlsSegmenter`], a segmenter that emits each
  segment's **partial segments** ("parts", RFC 8216bis §4.4.4.9) — independent
  CMAF `moof`+`mdat` fragments covering a configurable `part_target` sub-duration
  — before the parent segment closes. [`LlHlsSegmenter::with_part_target`]
  configures the part target (ms) alongside the segment target;
  [`LlHlsSegmenter::take_ready_parts`] drains ready [`PartInfo`]s (bytes,
  duration, `independent`, `segment_seq`, `part_index`) distinct from the full
  segments drained by [`LlHlsSegmenter::take_ready_segments`]. A part is flagged
  independent when it begins on a sync sample; a segment's parts concatenate to
  exactly the whole-segment [`build_media_segment`] media. The playlist model
  gains an opt-in [`hls::MediaPlaylist::low_latency`] config
  ([`hls::LowLatencyConfig`]) that renders the LL-HLS directives —
  `#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=<sec>`
  (§4.4.3.8, PART-HOLD-BACK held to ≥ 3× part-target),
  `#EXT-X-PART-INF:PART-TARGET=<sec>` (§4.4.3.7),
  `#EXT-X-PART:DURATION=<sec>,URI="…"[,INDEPENDENT=YES]` (§4.4.4.9,
  per [`hls::PartSpec`]), and `#EXT-X-PRELOAD-HINT:TYPE=PART,URI="…"` (§4.4.5.3).
  A plain playlist (no `low_latency`) renders none of these — LL-HLS is strictly
  opt-in.
- **IR timeline conditioning — PTS/DTS rebase & anchor** (#476): new `rebase`
  module of transforms over the `Media` IR, plus the absolute decode-time anchor
  they operate on. `rebase_to_zero` re-origins each track to decode time 0 (per
  track); `apply_offset(delta_ticks)` shifts every track's anchor by a signed
  delta (saturating at 0 on underflow); `unroll_33bit_wraps` undoes MPEG-2
  Systems 33-bit timestamp wraps (ISO/IEC 13818-1 §2.4.3.6; `MPEG_TS_WRAP` =
  `2^33`) so a timeline crossing the boundary is monotonic; and
  `insert_discontinuity_gap(track, at, gap_ticks)` extends the timeline by a gap
  for splice/gap conditioning. `Fmp4Demux` now populates the anchor from the
  first movie fragment's `tfdt` `baseMediaDecodeTime` (ISO/IEC 14496-12:2015
  §8.8.12) and `TsDemux` from the first sample's DTS (rescaled into each track's
  media timescale); FLV/WebM/MPEG-PS/RTMP/RTP carry no absolute anchor and leave
  it 0. Pairs with #475 (splice/concat) as the next consumer. All four transforms
  and the muxer wiring are re-exported from the crate root.
- **IR timeline splice / concatenation → SSAI** (#475): new `splice` module
  joining two `Media` timelines into one monotonic decode timeline for
  server-side ad insertion. `concat(a, b)` appends `b` after `a` on a shared
  timeline — matching tracks pairwise (by `track_id`, else by index; errors on
  incompatible track sets / codecs / timescales), rebasing each `b` track so its
  first sample's decode time meets `a`'s end decode time
  (`start_decode_time + Σ durations`), contiguous with no gap or overlap, sample
  bytes preserved verbatim. `splice_insert(base, ad, at_ticks)` plays `base` up
  to the splice, inserts `ad`, then resumes the base shifted forward by `ad`'s
  duration. A splice boundary must fall on a random-access point: the inserted
  content's first sample must be a sync sample, and `splice_insert` snaps
  `at_ticks` to the nearest **preceding** sync sample of the base video track via
  the testable `snap_to_preceding_sync` helper. Both return a `SpliceResult`
  (`media` + `discontinuity_points: Vec<SplicePoint>` — track id, sample index,
  and presentation time of each join) so a downstream HLS packager / `Segmenter`
  can emit `#EXT-X-DISCONTINUITY` (RFC 8216 §4.3.4.3) on exactly the join
  segments. Timeline model cites the ISO/IEC 14496-12 §8.8.12 `tfdt`
  `baseMediaDecodeTime`. SCTE-35-driven point *selection* (deciding where to
  splice from cue messages) is a follow-up. `concat`, `splice_insert`,
  `snap_to_preceding_sync`, `SplicePoint`, and `SpliceResult` are re-exported
  from the crate root.
- **`emsg` emission in media segments** (#455): [`build_media_segment_with_events`]
  emits one or more MPEG-DASH Event Message Boxes (`emsg`, ISO/IEC 14496-12 §8.8 /
  ISO/IEC 23009-1 §5.10.3.3) at the start of each media segment, after `styp` and
  before `moof` (DASH-IF IOP Part 10 §6.1 placement). Both version 0
  (`PresentationTime::Delta`, segment-relative) and version 1
  (`PresentationTime::Absolute`, representation-relative) are supported. The
  primary consumer is SCTE 35 in-band splice signalling (`urn:scte:scte35:2013:bin`,
  ANSI/SCTE 214-3). [`EmsgBox`], [`PresentationTime`], and [`EmsgVersion`] from the
  workspace `mp4-emsg` crate are re-exported from the `transmux` crate root so
  callers need no additional dependency. [`build_media_segment`] delegates to the
  new function with an empty event slice (byte-identical output).
- **fMP4/CMAF conformance validator** (#481): new `validate` module — the fMP4
  analogue of a TR 101 290 monitor. `validate_init_segment`,
  `validate_media_segment`, and `validate_cmaf_track` (cross-segment) walk the
  ISOBMFF box tree and return `Vec<ConformanceIssue>` (`Severity::Error` /
  `Warning`, each with a stable dotted `code` + spec-cited message) against
  ISO/IEC 14496-12 (box presence/order, `ftyp`/`moov`/`mvhd`/`trak` tree,
  `mvex`/`trex` fragmentation marker, `styp`/`moof`/`mfhd`/`traf`/`tfhd`/`tfdt`/
  `trun`, moof↔mdat pairing, `trun` sample-size/`data_offset` mdat-bounds,
  zero-duration samples) and ISO/IEC 23000-19 (CMAF — segment brands,
  single-track fragments, required `tfdt`, contiguous decode timeline, strictly
  increasing `mfhd.sequence_number`). Malformed input yields issues, never a
  panic.
- **HEVC SPS decode verified against real fixture** (#516): `decode_hevc_sps`
  proven correct on the committed `hevc_frag.mp4` hvcC record — asserts exact
  ffprobe oracle values (320×240, Main profile idc=1, 4:2:0, 8-bit, level 60).
  Truncated-input negative tests added. `decode_hevc_sps` doc now cites
  ITU-T H.265 §7.3.2.2.1 (syntax) + §7.4.3.2.1 (conformance-window semantics).
- **HLS discontinuity support** (#453): `MediaSegment::discontinuous` flag and
  `MediaPlaylist::discontinuity_sequence` field; `MediaPlaylist::to_m3u8()` emits
  `#EXT-X-DISCONTINUITY` immediately before every flagged segment (RFC 8216 §4.3.4.3)
  and `#EXT-X-DISCONTINUITY-SEQUENCE:<n>` in the playlist header when `n > 0`
  (RFC 8216 §4.3.3.3). `Segmenter::mark_discontinuity()` marks the next segment cut
  as discontinuous (explicit API); `Segmenter::take_ready_with_meta()` returns
  `(Vec<u8>, SegmentMeta)` pairs carrying the discontinuity flag. Auto-detection of
  init-segment changes is available via the new
  `mark_init_discontinuities(entries: &mut [(&[u8], &mut MediaSegment)])` helper,
  which compares consecutive init bytes and sets the flag where they differ.
- **RTMP transport spoke** (#515): `RtmpDemux` (`Unpackage`) / `RtmpMux` (`Package`) ⇄ IR,
  Adobe RTMP 1.0. De/frames the chunk stream (basic + message headers, all four `fmt`
  types incl. 2-/3-byte csid and extended timestamp — §5.3.1), reassembles multi-chunk
  messages honouring Set Chunk Size, and routes Audio (type 8) / Video (type 9) message
  bodies — which ARE FLV tag bodies — through the FLV spoke (`FlvDemux`/`FlvMux`) to the
  IR. Also typed `Handshake0/1/2` (§5.2), `ProtocolControl` (SetChunkSize/Abort/Ack/
  WindowAckSize/SetPeerBandwidth — §5.4), and AMF0 `AmfValue`/`Command` for
  `connect`/`publish`/`play`/`createStream`/`onMetaData` (§7). AMF0 only (AMF3 noted as
  out of scope). `no_std` + `alloc`.
- **I-frame-only trick-play track derivation** (#477): `trickplay::derive_iframe_track(&Track) -> Result<Track>` — retains only sync samples from a video track and folds each kept sample's duration to span the gap to the next keyframe, conserving the total timeline. `append_iframe_track(&mut Media, usize)` is a convenience that appends the derived track to an existing `Media`. Returns `Error::InvalidInput` when the source has no sync samples. Codec/container-agnostic; works with any `CodecConfig`. Downstream signalling (`EXT-X-I-FRAME-STREAM-INF` / DASH trick-mode) is deferred to a follow-up issue.
- **RTCP control packets** (#514): typed `Parse`/`Serialize` for the RFC 3550 §6 set —
  `SenderReport` (PT 200), `ReceiverReport` (201), `SourceDescription` (202, with
  `SdesChunk`/`SdesItem`/`SdesItemType`), `Bye` (203), `App` (204), the shared
  `ReportBlock` (24-bit sign-extended cumulative-lost), `CommonHeader`, and a
  `CompoundPacket` that enforces the §6.1 "first packet must be SR/RR" rule on
  construction, parse, and serialize. Dispatch via `RtcpPacket` / `RtcpPacketType`
  (`name()` + `impl_spec_display!`). RTP companion to `rtp.rs`; not a hub spoke.
- **Public NAL keyframe helper** (#517): `nal_unit_type` / `is_keyframe_nal` /
  `access_unit_is_keyframe` + `NalCodec` (Avc/Hevc/Vvc) — Annex-B and 4-byte
  length-prefixed, spec-cited to H.264/H.265/H.266 §7.3.1. `ts_demux` IDR detection
  now delegates to it (behaviour byte-identical).
- **FLV container spoke** (#513): `FlvDemux` (`Unpackage`) / `FlvMux` (`Package`) ⇄ IR,
  Adobe FLV v10.1 Annex E. H.264 (AVCVIDEOPACKET, avcC seq-header, CompositionTime →
  composition offset) + AAC (AACAUDIODATA, ASC seq-header); reuses `CodecConfig::Avc`/`Aac`.
  ms timescale, lossless timing round-trip. Skips spurious empty sequence-header tags;
  trusts the ASC over contradictory `onMetaData`.

### Fixed
- **HEVC sample-entry visual dimensions** (#467): `HEVCSampleEntry::bare_parse`
  read `width`/`height` (and the following visual fields) from the wrong byte
  offsets, so `Fmp4Demux` recovered `0×0` dimensions for `hvc1`/`hev1` tracks.
  Corrected to the ISO/IEC 14496-12 §12.1.3 `VisualSampleEntry` layout (width at
  `body[24]`), matching the AVC entry and `VisualSampleEntryFields::parse_body`.

### Changed
- **`Track` gains a `start_decode_time: u64` field** (#476): the absolute decode
  time of the track's first sample, in the track's media timescale — the
  fragment `tfdt` `baseMediaDecodeTime` (ISO/IEC 14496-12:2015 §8.8.12) anchor
  that `Sample` relative timing lacked. `Track::new` still defaults it to 0 (all
  existing callers compile); `Track::new_at(spec, samples, start)` and
  `Track::with_start_decode_time(start)` set it. This is an additive struct-field
  change → a **minor** version bump.
- **`CmafMux` now writes `Track::start_decode_time` as the first segment's
  `base_media_decode_time`** (#476), replacing the previously hardcoded `0`. A
  rebase/offset transform is therefore observable in the muxed `tfdt`.

## [0.8.0] — 2026-07-02
### Added
- **Any-to-any hub** (#466): the container-agnostic IR (`Media` / `Track`, thin wrappers
  over `TrackSpec`/`Sample`) + implementations of the new **broadcast-common 8.2.0**
  traits — `CmafMux` / `HlsPackager` (`Package`) and `Fmp4Demux` (`Unpackage`, fMP4 →
  `Media`). Every demux/mux spoke now targets one hub API; `Unpackage`⇄`Package` and
  `Encrypt`⇄`Decrypt` are inverse pairs mirroring `Parse`/`Serialize`. Additive —
  `build_init_segment`/`build_media_segment`/`Segmenter`/`TrackSpec`/`Sample` unchanged.
- Requires broadcast-common ≥ 8.2.0 (the trait definitions).
- **MPEG-H 3D Audio** input (promotion): `Fmp4Demux` now reconstructs
  `CodecConfig::MpegH` from `mha1`/`mha2`/`mhm1`/`mhm2` sample entries (re-parsing
  the `mhaC` record, ISO/IEC 23008-3 §20) — MPEG-H was previously output-only.
  Verified byte-exact against a real Fraunhofer/DASH-IF MPEG-H bitstream. This
  makes the codec set demux+mux complete across the hub.
- **VVC / H.266** (#474): `CodecConfig::Vvc` + `vvc1`/`vvcC` (VvcDecoderConfiguration-
  Record as a FullBox, byte-exact Parse/Serialize) mirroring HEVC. `decode_vvc_sps`
  (H.266 §7.3.2.4/§7.3.3.1) recovers dims/profile/tier/level; `Fmp4Demux` reconstructs
  `Vvc` from `vvc1`/`vvi1`; `CmafMux` emits `vvc1`. Byte-verified against a real
  vvenc+ffmpeg fixture. vvcC layout doc grounded in the FFmpeg reference (§11).
- **VP8 + Vorbis** (WebM): `CodecConfig::Vp8` (dims from the RFC 6386 key-frame
  header) + `CodecConfig::Vorbis` (channels/sample_rate + verbatim `CodecPrivate`
  from the Vorbis I identification header). `WebmDemux` now covers all four WebM
  codecs (VP9/VP8 video, Opus/Vorbis audio). WebM-native (no mp4 mux path).
- **MPEG-2 video (H.262) + MPEG-1/2 audio (MP1/2/3)** codecs: `CodecConfig::Mpeg2Video`
  + `MpegAudio`. `Fmp4Demux` reconstructs `mp4v`/esds (OTI 0x60–0x65) → `Mpeg2Video`
  (dims from the in-band sequence header, ISO 13818-2 §6.2.2.1) and `mp4a` OTI
  0x69/0x6B → `MpegAudio` (layer/rate/channels from the frame header, ISO 11172-3
  §2.4.1.3). `TsDemux` handles `stream_type` 0x02/0x03/0x04 — the classic broadcast
  pair now round-trips through both fMP4 and TS. New `Mp4vSampleEntry` +
  `MpegAudioLayer` enum.
- **`CodecConfig::Hevc`** + **complete `Fmp4Demux` codec-config reconstruction**
  (#467 codec tail): `Fmp4Demux` now reconstructs the IR codec config for every
  codec the crate can output — `hvc1`/`hev1`→`Hevc`, `av01`→`Av1`, `vp09`→`Vp9`,
  `Opus`→`Opus`, `fLaC`→`Flac`, `dac3`→`Ac3`, `dec3`→`Eac3`, `ddts`→`Dts` (plus
  the existing `avc1`/`mp4a`) — was previously deferred to AVC/AAC only. New
  `Hevc` variant muxes to an `hvc1`+`hvcC` sample entry. Every codec round-trips
  byte-identically (config box + coded samples) via fragmented-mp4 fixtures.
  Unknown sample entries skip the track rather than erroring.
- **RTP spoke** (#469): `RtpPacketizer` (`Package`) and `RtpDepacketizer`
  (`Unpackage`) — de/packetize the `Media` IR ⇄ RTP. H.264 single-NAL / STAP-A
  (SPS+PPS) / **FU-A** fragmentation at MTU (RFC 6184), AAC `AAC-hbr` AU-headers
  (RFC 3640), RTP fixed header with marker/seq/90 kHz timestamps (RFC 3550), and
  SDP generation (`rtpmap`/`fmtp` with `sprop-parameter-sets` + AAC `config`,
  RFC 4566). Round-trips byte-identically through the real demuxed NALs; no new
  dependency (hand-rolled base64/hex). New `RtpMediaKind` enum.
- **Microsoft Smooth Streaming output** (#473): `SmoothPackager` implements the hub
  `broadcast_common::Package` trait — `Media` IR → a Smooth client Manifest
  (`SmoothStreamingMedia`>`StreamIndex`>`QualityLevel`+`c`) + Smooth fragment-MP4
  fragments (`moof` with the `tfxd` `uuid` box + `mdat`). FourCC `H264`/`AACL`,
  `CodecPrivateData` = start-code SPS+PPS / raw ASC; TimeScale 10 MHz. New
  `TfxdBox` uuid type + `SmoothStreamType` enum. Fragments round-trip losslessly
  via `Fmp4Demux`. Cites [MS-SSTR] + ISO/IEC 14496-12.
- **Low-latency DASH** (#461): `LlSegmenter` (chunked CMAF — each segment
  subdivided into `moof`+`mdat` chunks, first chunk `styp`-prefixed, contiguous
  `tfdt`/sequence numbers) + `LlDashPackager` (LL-DASH MPD: `type="dynamic"`,
  `SegmentTemplate@availabilityTimeComplete="false"` + `@availabilityTimeOffset`,
  `<ServiceDescription><Latency>`). Both `impl broadcast_common::Package`. Chunks
  concatenate losslessly to a whole segment (verified via `Fmp4Demux`). ISO/IEC
  14496-12 chunk structure + ISO/IEC 23009-1 / DASH-IF LL IOP signalling.
- **WebM / Matroska demuxer** (#471): `WebmDemux` implements the hub
  `broadcast_common::Unpackage` trait — WebM (EBML) → `Media` IR, the fourth hub
  input (TS / fMP4 / MPEG-PS / WebM). Hand-written EBML/VINT tree walker
  (RFC 8794 framing, RFC 9559 element IDs); maps `V_VP9`→`CodecConfig::Vp9`
  (synthesised `vpcC`) and `A_OPUS`→`CodecConfig::Opus` (`dOps` from the CodecPrivate
  `OpusHead`); (Simple)Block timestamps in a millisecond IR timescale, Opus
  pre-skip codec delay applied. Gated against a per-frame **size-column** ffprobe
  oracle + a CMAF output round-trip (vp09/`vpcC` + Opus/`dOps`).
- **CENC decrypt** (#465): `CencDecryptor` implements the hub
  `broadcast_common::Decrypt` trait — unprotect a CENC (`cenc` / AES-128-CTR) fMP4
  given the content key. Reuses the existing `cenc.rs` box parsers
  (`tenc`/`senc`/`saiz`/`saio`/`sinf`/`frma`); subsample-aware (clear ranges
  skipped, CTR streams across protected ranges), IV left-justified to 16
  (ISO/IEC 23001-7 §10.1). AES via RustCrypto `aes`/`ctr` behind an optional
  `cenc` feature (`--no-default-features` drops it). `cbcs` documented
  unsupported. Verified by decrypting a real ffmpeg-encrypted fixture to
  byte-identical cleartext (+ wrong-key negative). New `CencScheme` enum.
- **MPEG-2 Program Stream demuxer** (#470): `PsDemux` implements the hub
  `broadcast_common::Unpackage` trait — MPEG-2 PS (`.ps`/VOB-style) → `Media` IR,
  the third hub input alongside TS and fMP4. Parses packs/system-header via
  `mpeg-ps`, maps elementary streams by `stream_id` (H.264 0xE0–0xEF; AC-3 in
  `private_stream_1` 0xBD), reassembles PES across packs, recovers H.264 `avcC`
  (in-band SPS/PPS) + AC-3 `dac3` (syncframe BSI). Gated against ffprobe timing +
  byte-identical `avcC`/video-NAL oracles (ISO/IEC 13818-1 §2.5).
- **Classic HLS (MPEG-2 TS segments)** (#472): `TsHlsPackager` implements the hub
  `broadcast_common::Package` trait (`Output = TsHlsOutput { segments, playlist }`),
  segmenting the `TsMux` output at keyframe boundaries into independently-decodable
  `.ts` segments (each re-emits PAT+PMT + a keyframe-aligned PES) plus an RFC 8216
  HLS media playlist (`#EXTINF` + `.ts` URIs, no `#EXT-X-MAP`). Per-segment base DTS
  keeps one monotonic timeline across boundaries — the concatenated segments
  round-trip losslessly through `TsDemux`.
- **DASH `.mpd` output** (#464): `DashPackager` implements the hub
  `broadcast_common::Package` trait (`Output = String`), emitting a DASH MPD
  (ISO/IEC 23009-1) alongside the HLS playlists from one CMAF —
  MPD→Period→AdaptationSet(`video/mp4`,`audio/mp4`)→Representation with
  `SegmentTemplate` (`$Number$`/`$RepresentationID$`). `codecs=` from the crate's
  own rfc6381 builders; `@width`/`@height` from the SPS, `@audioSamplingRate` from
  the ASC, integer `@bandwidth`; VOD (`static`) + `dynamic` (live). Dependency-free
  XML writer; integer-only arithmetic (`no_std`-clean).
- **fMP4/CMAF repackage** (#462): `Repackage` + `Media` IR transforms —
  `select_tracks` (track subset), `trim` (half-open presentation window, snapped
  back to the preceding sync sample per CMAF ISO/IEC 23000-19 §7.3.2.3), and
  resegment (via the existing `Segmenter`) to a new target duration. Composes
  demux → transform → mux with no new box parsers; lossless (byte-identical coded
  samples across identity repackage, verified against the `TsDemux` oracle).
- **TS muxer** (#460): `TsMux` implements the hub `broadcast_common::Package`
  trait — `Media` IR → a whole-188-byte-packet MPEG-2 TS, the byte-level inverse
  of `TsDemux`. Emits PAT→PMT (CRC-32/MPEG-2 sections), `stream_type` per codec,
  PCR on the first video PID; per-sample PES (PTS always, DTS when differing),
  video length-prefixed→Annex B with SPS/PPS re-injection on keyframes, AAC
  re-wrapped in ADTS from the `esds` ASC (ISO/IEC 13818-1 §2.4.3/§2.4.4). With
  `TsDemux` this closes the loop: `{fMP4/CMAF} → IR → {TS}` and byte-fidelity
  `TS → IR → TS` round-trips.
- **Progressive MP4 output** (#463): `ProgressiveMux` implements the hub
  `broadcast_common::Package` trait, muxing the `Media` IR into a single-file,
  non-fragmented `.mp4` (ftyp + one moov with full `stbl` sample tables + one
  mdat) — the VOD/download counterpart to `CmafMux`. Builds `stts`/`ctts`/
  `stsc`/`stsz`/`stco`|`co64`/`stss` from the sample stream (ISO/IEC 14496-12
  §8.5–§8.7); `faststart: bool` writes moov-before-mdat via a two-pass
  chunk-offset fixup. Adds typed `co64`/`stss` boxes. Gated against the ffmpeg
  faststart ref mp4 (byte-identical video samples + `avcC`).
- **TS demuxer** (#467, partial — H.264 + AAC): `TsDemux` implements the hub
  `broadcast_common::Unpackage` trait, turning MPEG-2 TS bytes into the `Media`
  IR — the input side of the any-to-any hub, so `{TS} → IR → {any}` works
  in-crate. Follows PAT→PMT, maps `stream_type`→codec, per-PID PES reassembly
  (PTS/DTS 33-bit unwrap), and recovers codec config from in-band parameters
  (H.264 SPS/PPS → `avcC`; AAC ADTS → ASC/`esds`; AC-3/E-AC-3 syncframe →
  `dac3`/`dec3`). Verified against ffprobe timestamp and ffmpeg `-c copy` byte
  oracles. HEVC/DTS are recognised in the PMT but not yet emitted (no IR
  HEVC-video variant / DTS-ES parser) — tracked on #467.
- `mpeg-ts` / `mpeg-pes` are now regular dependencies (were dev-deps).

### Fixed
- **ADTS `channel_configuration` decode** (`aac_asc`): the 3-bit field was split
  wrong (`byte2[0]<<3 | byte3[7:5]`); the correct ISO/IEC 13818-7 §6.2 layout is
  `byte2[0]<<2 | byte3[7:6]`. Build+parse were self-consistent so round-trip
  tests passed, but a real mono ADTS stream was misread as stereo. Both
  directions corrected.

### Fixed
- `TsDemux` now decodes AVC `width`/`height` from the in-band SPS (was left at 0).

## [0.6.0] — 2026-07-02
### Added
- **DTS** fMP4 carriage (#437, ETSI TS 102 114 §E.2): `dtsc`/`dtsh`/`dtsl`/`dtse`
  sample entries + `ddts` (DTSSpecificBox — DTSSamplingFrequency, max/avg bitrate,
  pcmSampleDepth, FrameDuration, StreamConstruction, channel layout, …) + a
  `CodecConfig::Dts` variant + `rfc6381()`. Typed Parse/Serialize with a spec-vector
  byte-exact round-trip + `build_init_segment` moov round-trip (ffmpeg has no `ddts`
  encoder, so the real-fixture gate is deferred).
### Changed
- `hvcC` value-verified against the ISO 14496-15:2017 §8.3.3.1 text (recovered via
  marker OCR of the scanned edition), matching FFmpeg movenc + the byte-exact oracle
  (#394). Docs only.

## [0.5.0] — 2026-07-01
### Added — fMP4 gap tier (real codecs + container completeness)
- **Codec sample entries + config boxes** (container-level; header parse only, samples
  pass through opaque): AV1 (`av01`/`av1C`, #436), VP9 (`vp09`/`vpcC`), Opus (`Opus`/
  `dOps`), FLAC (`fLaC`/`dfLa`) (#437), AC-4 (`ac-4`/`dac4`, #431), MPEG-H 3D Audio
  (`mha1`/`mhm1`/`mhaC`, #433), and HE-AAC SBR/PS AudioSpecificConfig signaling →
  `mp4a.40.5`/`mp4a.40.29` (#432). Each with a `CodecConfig` variant + `rfc6381()`.
- **CENC per-sample encryption** (#429, ISO/IEC 23001-7): `tenc`/`senc`/`saiz`/`saio`/
  `pssh` + `sinf`/`frma`/`schm`/`schi` + `enca`/`encv` sample entries.
- **Subtitle carriage** (#430, ISO/IEC 14496-30): `stpp` (TTML/IMSC) + `wvtt` (WebVTT +
  `vttC`/`vtte`/`vttc`/`payl`/`sttg`/`iden`).
- **Sample-entry extensions** (#434): `colr` (nclx — HDR/wide-gamut), `pasp`, `clap`.
- **Timing / grouping** (#435): `prft` (ProducerReferenceTimeBox), `sgpd`/`sbgp`
  (sample groups incl. `roll`), `subs` (sub-sample info).
- **avcC/hvcC value-verification** (#441/#394): byte-exact round-trip against real
  ffmpeg-muxer boxes; avcC now grounded on the text-layer 14496-15:2012.

All new boxes are typed with symmetric `Parse`/`Serialize` and byte-exact round-trip
tests against real ffmpeg-authored fixtures (config-box oracles = ffmpeg's own muxer
output); MPEG-H uses a spec vector (no redistributable fixture/encoder).

## [0.4.1] — 2026-07-01

Bundles three additive releases that were never separately published under
this name (crates.io jumps 0.1.0 → 0.4.1 directly; 0.2.0/0.3.0/0.4.0 below are
folded in here for a complete record, newest first).

### Changed
- Value-verified the `esds` / `mp4a` descriptor layout against the vendored
  ISO/IEC 14496-1 §7.2.6 (transcribed to `private/specs-verified/mpeg/transmux/codec/es-descriptor-14496-1.md`)
  and added a **byte-exact round-trip test on a real ffmpeg-authored `esds`**
  (AAC-LC, 4-byte-expanded descriptor sizes, real max/avg bitrates). No API change.

### Added (originally drafted as 0.4.0)
- AC-3 / E-AC-3 audio in the fMP4 path (ETSI TS 102 366 Annex F):
  - `Ac3SpecificBox` (`dac3`) + `Ec3SpecificBox` (`dec3`) — typed config boxes with
    Parse + symmetric Serialize + round-trip.
  - AC-3 / E-AC-3 syncframe BSI parsers (`0x0B77` syncword → `syncinfo()`+`bsi()` /
    E-AC-3 syncframe): build a `dac3`/`dec3` from an elementary stream.
  - `CodecConfig::Ac3` / `Eac3` + `Ac3SampleEntry` / `Ec3SampleEntry`
    (`SampleEntryVariant::Ac3`/`Ec3`), wired through `build_init_segment` to emit
    `ac-3` / `ec-3` sample entries.
  - `rfc6381()` → `"ac-3"` / `"ec-3"`.
- Gate `tests/dolby.rs`: parses real ffmpeg-encoded AC-3/E-AC-3 fixtures and asserts
  the built `dac3`/`dec3` bytes match ffmpeg's own MP4-muxer output byte-for-byte.

### Added (originally drafted as 0.3.0)
- SPS/VPS decode + RFC 6381 codec strings, so transmux no longer needs an external
  parser (e.g. `h264_reader`) to learn what it must put in an `avcC`/`hvcC`:
  - `AvcSps::decode() -> AvcSpsInfo` (ITU-T H.264 §7.3.2.1.1): profile_idc,
    constraint byte, level_idc, chroma_format_idc, bit-depths, `frame_mbs_only`,
    and coded width·height after frame cropping (chroma-dependent CropUnit +
    interlaced height factor). Handles the high-profile branch and skips
    SPS-embedded scaling lists.
  - `HevcNalUnit::decode_sps() -> Option<HevcSpsInfo>` (ITU-T H.265 §7.3.2.2 +
    profile_tier_level §7.3.3): general profile/tier/level, compatibility +
    constraint flags, chroma/bit-depth, conformance-window-cropped dimensions.
  - RFC 6381 strings: `AvcSps::rfc6381()` → `avc1.PPCCLL`;
    `HevcNalUnit::rfc6381()` → `hvc1.…`; `AudioSpecificConfig::rfc6381()` →
    `mp4a.40.<AOT>`. Plus a public `bitreader` (Exp-Golomb + emulation-prevention
    unescape) and `sps` module.
- Gate `tests/codec_config.rs`: decodes real ffmpeg-encoded fixtures across the
  full H.264 profile matrix (baseline/main/high/high10/high422/high444 + interlaced
  + 1080-cropped) and HEVC main/main10, asserting every field against a
  `trace_headers` oracle, plus a scaling-list spec vector and an avcC round-trip.

### Added (originally drafted as 0.2.0)
- `Segmenter`: a stateful streaming CMAF segmenter wrapping `build_init_segment` /
  `build_media_segment`. Feed coded samples in decode order (`push`), pull finished
  media segments (`take_ready`), and `flush` the trailing partial segment at
  end-of-stream. Segments are cut on the anchor track (first video track, else the
  first track) at a keyframe once the target duration is reached, so every video
  segment begins on a random-access point and the concatenation of all segments
  carries the full stream with contiguous per-track `tfdt`. This is the streaming
  state machine `build_media_segment` (a batch box builder) deliberately omits;
  it lets a live remuxer produce a CMAF track without hand-rolling segment cutting.
- `Error::InvalidInput(&'static str)` for caller-precondition violations (empty
  track list, non-positive segment duration, duplicate `track_id`, unknown
  `track_id` on `push`).

## [0.1.0] — 2026-07-01
### Added
- End-to-end `tests/ts_to_cmaf.rs`: demux a real H.264+AAC MPEG-TS
  (`fixtures/ts/h264_aac.ts`), synthesize `avcC` from the stream's SPS/PPS and
  `esds` from the AAC ADTS header, build init + media segments, then re-parse —
  asserting **byte-identical** avcC SPS/PPS + esds AudioSpecificConfig fidelity,
  75 video access units, the computed ADTS frame count, and first-sample
  round-trip. Closes the literal "TS in → CMAF out" acceptance (#408).
- HLS playlist generation (RFC 8216): `MediaPlaylist` / `MasterPlaylist` +
  `Variant` / `MediaSegment` with `to_m3u8()` emitters for the CMAF segments
  produced by the remux pipeline (`#EXTM3U` / `EXT-X-VERSION` / `TARGETDURATION` /
  `MEDIA-SEQUENCE` / `EXTINF` / `ENDLIST`; master `EXT-X-STREAM-INF` with
  bandwidth/codecs/resolution; `extra_tags` for `EXT-X-DATERANGE`). Generated
  playlists validate clean through `media-doctor::check_playlist`.
- Segment-level boxes: `FileTypeBox` (`ftyp`), `SegmentTypeBox` (`styp`),
  `MediaDataBox` (`mdat`, 32-bit + 64-bit largesize).
- Typed `MovieExtendsBox` (`mvex`) + `TrackExtendsBox` (`trex`) on `MovieBox`
  (fragmented-init movies); byte-identical round-trip of a real fragmented moov.
- Annex B ↔ length-prefixed NAL conversion (`annexb_to_length_prefixed`,
  `length_prefixed_to_annexb`, iterators).
- Samples-in TS→CMAF remux pipeline: `build_init_segment` (ftyp + fragmented-init
  moov with empty sample tables + mvex/trex) and `build_media_segment`
  (styp + moof{tfhd,tfdt,trun} + mdat) with `data_offset` computed from the
  finished `moof` and signed composition offsets. `CodecConfig` / `TrackSpec` /
  `Sample` / `FragmentTrackData` API.
- Typed init-segment `moov` box tree (`MovieBox`/`mvhd`/`trak`/`tkhd`/`mdia`/
  `mdhd`/`hdlr`/`minf`/`stbl`/`stsd` + sample descriptions) with byte-identical
  round-trip.
- `avcC`/`hvcC` config boxes, `esds`/ES_Descriptor, AAC AudioSpecificConfig +
  ADTS, movie-fragment boxes (`moof`/`mfhd`/`traf`/`tfhd`/`tfdt`/`trun`),
  timing boxes (`stts`/`ctts`/`stsc`/`stsz`/`stco`/`elst`/`sidx`), and generic
  box framing.

_Unreleased — `transmux` has not yet been published to crates.io._
