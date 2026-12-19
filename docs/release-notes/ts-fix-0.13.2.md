# ts-fix 0.13.2

_Released 2026-12-19._

`ForeignPtsRestamp` re-authors subtitle, teletext, VBI and private-data PES PTS whose inserter runs on its own clock (#5083). Live RAI 1 teletext sits a constant +36111.04 s (mod 2^33) ahead of its programme PCR, so no player can present it.

## Highlights

- **Per-packet, sans-IO**: `observe(&[u8; 188]) -> Option<PtsRewrite>` never mutates, so a host with shared immutable buffers copies only the packets that change; `PtsRewrite::apply` rewrites the 5 PTS bytes (and DTS) with markers preserved; `process` does both. Also `TsFixBuilder::restamp_foreign_pts`.
- **Only what is wrong is touched**: eligible PIDs come from the PMT (subtitling, teletext, VBI descriptors; `stream_type` 0x1D), judged against the PCR of their own programme; video, audio and plausible PIDs pass byte-identical.
- **Stable offset**: one learned offset per PID keeps the inserter's own spacing; `relearn_after` consecutive out-of-drift PES are needed to confirm a new one (their median), and a PCR discontinuity releases and re-locks, extrapolating from the first new PCR at the last measured rate.
- **Events to log**: `Locked`, `Relearned`, `Released`, `Unrewritable`.

Every bound (`ForeignPtsBounds`: plausibility, lead, drift, PCR jump, `relearn_after`) is the caller's; set plausibility well above legitimate subtitle lead (DVB subtitles are often sent 1-3 s early).

## Upgrading

No API break; additions only.
