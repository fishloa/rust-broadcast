# rtmp-runtime 0.13.1

_Released 2026-12-05._

## Upgrading

These changes can stop code that uses the named items from compiling. They ship in a patch release; adjust the call sites listed:

- `flv::PublishTarget` is deleted. Parse publish URLs with `target::RtmpTarget::parse` (the one URL split, with the query and percent-decoded path); callers that need app/key separately use `RtmpTarget::from_parts` (#4783).

## Changes

### Added

- `ChunkLimits`, `Amf0Limits`, `ClientLimits`, `ServerLimits`, `server::RtmpServerConfig` and `client::RtmpClientConfig` carry `for_profile(broadcast_core::Profile)` presets with typed `with_*` setters (#4766, #4775). Every profile accepts any Set Chunk Size up to 16 MiB, a 16 MiB message and a 64 KiB command body: a per-unit cap is a ceiling, not an allocation, so it is the same on all four and a 4K keyframe is never dropped.

### Changed

- `RtmpTarget::parse` uses one nginx-rtmp rule for publish and play: the first path segment is the app, every later non-empty segment is part of the stream key (decoded individually and joined with `/`), and the query is appended as written (`rtmp://h/app/inst/key` names app `app`, key `inst/key`; `rtmp://h/live/a/b%20c?token=x` names app `live`, key `a/b c?token=x`). `RtmpTarget::parse_app` returns the app without requiring a key (#4783).
- Serialising an AVC or AAC tag body without its packet-type byte is `RtmpError::Malformed` instead of writing bytes that parse back with a different header and shorter data (#4782).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: `flv::PublishTarget` is deleted. Parse publish URLs with `target::RtmpTarget::parse` (the one URL split, with the query and percent-decoded path); callers that need app/key separately use `RtmpTarget::from_parts` (#4783).

### Documentation

- Corrected the crate summary to state both ends: a server-side publish session and a client play mode (#4797).
