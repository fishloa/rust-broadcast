# ts-remux 0.2.1

_Released 2026-12-17._

Multi-section PATs and CATs are now collected and regenerated as complete section sets, so a large programme list or a split CAT keeps every programme and EMM PID and a repeated cycle no longer bumps the output version; a `max_programmes` above 253 is therefore no longer a configuration error, and `ConfigError::Programmes` is removed (technically breaking, a 0.x patch under the workspace policy). An unflagged backward PCR step of 100 ms or less is reported as an unflagged jump (#4902, through `mpeg-ts` 0.12.1).

## Changes in detail

### Changed

- Technically breaking: `ConfigError::Programmes(usize)` is removed. A large `max_programmes` is no longer a configuration error because regenerated PATs may span sections.

### Fixed

- An unflagged backward PCR step of 100 ms or less is now counted and reported as an unflagged PCR jump (#4902), like a larger one; the timeline already took any non-forward step as a re-anchor candidate. Requires `mpeg-ts` 0.12.1, which carries the signed 2.3b predicate.
- A CAT whose bytes change without a version bump is accepted: the collector restarts for that section set instead of ignoring the conflicting section.
- Multi-section input PATs are collected as complete section sets too: a version change swaps the programme map only when all sections arrive, so no programme is briefly removed or remapped.
- Input CATs are collected as complete section sets before routing or regeneration, so a multi-section CAT keeps every descriptor/EMM PID and a repeated cycle no longer bumps the output version. When a split CAT disappears, every old section is removed.
- Regenerated PATs and CATs longer than one section are split at program/descriptor boundaries, numbered as one sub-table and all scheduled; a `max_programmes` above 253 is no longer a configuration error. A PMT over the H.222.0 cap remains a typed `Unbuildable`.

---

Published from tag `ts-remux-v0.2.1`.
