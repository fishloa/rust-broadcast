# buffering-runtime 0.7.2

_Released 2026-12-30._

For the buffering controller that decides when a stream starts and how far it buffers. Low bit rate streams that arrive in bursts and streams whose PCRs pause now start and keep playing, a stale first timestamp no longer becomes the origin, and a jump without PCRs is no longer missed while a track is waited for.

## Behaviour changes

- A source whose PCRs are more than `jitter.discontinuity` apart plays when it arrives in bursts: a step of at most twice the smaller of the last two is taken as clock spacing, not a jump (#5245). `BufferController::on_chunk` now asks for every PCR of a chunk, not only the last.
- A stale or corrupt first media end no longer becomes the fill origin: a first end more than `granularity_hold` from the PCR gives way to its track's first end near it. A PCR restart from 7200 s to 0 followed by one late PES paused playout for about an hour; now about 360 ms (#5215).
- A track that ended gives its slot back at `max_tracks`; a source that keeps changing track ids is no longer starved at the 17th (#5215).
- The target falls again when the PCRs stop, following the stall memory's decay (#5215).
- A jump of a stream without PCRs is no longer missed while a registered track is waited for, or while the followed track has reported once (#5254).

## Upgrading

No API break. The documentation of `LEARN_STEPS` now matches the design and the code; behaviour there is unchanged.

---

Published from tag `buffering-runtime-v0.7.2`.
