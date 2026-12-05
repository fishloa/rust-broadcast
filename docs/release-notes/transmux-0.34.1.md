# transmux 0.34.1

_Released 2026-12-05._

## Upgrading

These changes can stop code that uses the named items from compiling. They ship in a patch release; adjust the call sites listed:

- `TsDemuxLimits::for_profile` accepts real 4K and contribution media on every profile: a per-unit cap is a ceiling, not an allocation, so it is the same on all four. `max_pes_unit_bytes` is 64 MiB everywhere (was Embedded 2 MiB, Device 4 MiB, Server 4 MiB, Headend 4 MiB); `max_probe_backlog_bytes` is 64 MiB everywhere (was 1, 4, 4 and 4 MiB); `max_probe_backlog_total_bytes` is 64 MiB everywhere (was 4, 16, 64 and 64 MiB); `max_pes_total_bytes` holds one unit, Embedded 8 MiB to 64 MiB and Device 32 MiB to 64 MiB. The `transmux` binary's own 64 MiB PES unit ceiling is deleted, since the preset now carries it; its per-PID probe backlog rises from 4 MiB to 64 MiB (#4775).
- `DiscontinuityKind::TimelineReanchored` is a struct variant `TimelineReanchored { step }`; match it with `{ .. }` (#4771).

## Changes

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
