# media-doctor 0.21.0

_Released 2026-12-29._

For operators and scripts that run `media-doctor`. Two behaviour changes first: `check`, `check-hls` and `check-dash` now exit 1 when the report holds an error, and a closed output pipe no longer panics. The reports gain header facts (HDR, profile and level, field order, time code, dialogue level, HRD bit rate) and a new `--warnings-as-errors` flag.

## Behaviour changes

- **Scripts see a change**: `media-doctor check`, `check-hls` and `check-dash` now exit 1 when the report holds an error, `--json` included (the report is still printed in full first); they exited 0 whatever they found (#5277). A tool failure (unreadable input) still exits 1 with an `error:` line on stderr. `watch` and its exporter are unchanged.
- `check_dash_mpd` reports `dash-period-id-duplicate` (Error) for two Periods with the same `@id`; it used to be a `dash-parse-error` and the rest of the MPD was not checked (#5258).
- A closed output pipe ends the tool quietly with success instead of panicking (#5277).
- Dependencies: `metrics` 0.25 and `metrics-exporter-prometheus` 0.19. A host that installs its own `metrics` recorder needs `metrics` 0.25; metric names, labels and values are unchanged.

## What is new

- `--warnings-as-errors` on `check`, `check-hls` and `check-dash`: a warning fails the run too. `Report::count(Severity)` and `Report::fails(warnings_as_errors)` count findings folded into a summary as well (#5277).
- `TrackFactsCheck` and `check_mp4_file` report the header facts a track states as `Info` findings and as typed fields in the JSON `facts` (`TrackFact`, `TrackFactValue`): HDR (HLG, HDR10, HDR10+), video profile and level, field order, time code, AC-3/E-AC-3 dialogue level, HRD bit rate and buffer size (#5283).
- `DtsHdFact`: the DTS Specific box's sampling rate, sample depth, stream construction and whether the XLL lossless extension is present (#5283).

## Upgrading

Fix any script that relied on exit code 0 with errors in the report; use `--warnings-as-errors` where warnings should fail too. If you embed the crate with your own `metrics` recorder, move it to `metrics` 0.25.

---

Published from tag `media-doctor-v0.21.0`.
