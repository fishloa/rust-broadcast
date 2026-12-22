# transmux 0.35.4

_Released 2026-12-22._

A TS to TS remux can now keep the source's elementary PIDs, and keep a service the source declares but is not sending (#5105). Both are opt-in; output is unchanged unless you ask for them.

## Highlights

- **Keep source PIDs**: `with_pid_policy(PidPolicy::Preserve)` on `TsMuxStage` or `StreamingTsHlsSegmenter` muxes each track on its `TrackSpec::source_pid`. Since 0.35.3 a subtitle track joins when its first data arrives, so the default numbering (announce order) could swap two subtitle PIDs of a remuxed channel.
- **Keep idle services**: `with_declared_components(...)`, fed from `DemuxEvent::ProgramDeclared`, lists every component of the source PMT in the output PMT, including one with no data yet. When that track arrives later it takes its declared slot with no PMT version change. This has an effect only together with `PidPolicy::Preserve`.

## Notes on `Preserve`

- A `source_pid` that is reserved, used by the PAT or PMT, or held by another live track cannot be kept. That track is still muxed, on an allocated PID, and reported through `take_damage`.
- Only the TS demuxer sets `source_pid`. A track from any other container is numbered as before.
- A track that names a retired track's `source_pid` takes over that PID, which `PidPolicy::Allocate` never allows. Use `Preserve` for a remux of a real source, not for tracks cloned from one spec.

## Upgrading

No API break. `PidPolicy::Allocate` is the default and numbers PIDs as 0.35.3 did.
