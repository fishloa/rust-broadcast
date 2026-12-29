# ssai-runtime 0.11.0

_Released 2026-12-29._

For systems that render SSAI `EXT-X-DATERANGE` tags from ad-server decisions. `InterstitialDateRange` is now `#[non_exhaustive]` (a breaking change, though its fields stay public), `X-` attributes the crate does not interpret are kept through parse and render, and `max_decision_text_bytes` now counts every identifier it renders.

## Breaking change

`InterstitialDateRange` is `#[non_exhaustive]`: build it with `InterstitialDateRange::from_decision` instead of a struct literal (the fields stay public).

  ```rust
  // before
  let range = InterstitialDateRange { id, start_date, .. };
  // after
  let range = InterstitialDateRange::from_decision(&decision, start_date, duration);
  ```

## What is new

- `InterstitialDateRange::other_attrs` (and `other_attr`): keeps every `X-` attribute the crate does not interpret, so parse then render keeps it instead of dropping it: `X-CONTENT-MAY-VARY`, `X-TIMELINE-OCCUPIES`, `X-TIMELINE-STYLE`, `X-SKIP-CONTROL-OFFSET`, `X-SKIP-CONTROL-DURATION`, `X-SKIP-CONTROL-LABEL-ID` and vendor extensions such as `X-COM-EXAMPLE-BEACON`.

## Fixed

- `SessionLimits::max_decision_text_bytes` now counts the session id and every `X-SNAP` / `X-RESTRICT` identifier as well as the decision `ID` and asset URI, so a hostile ad-server answer can no longer render a multi-megabyte tag line under a small limit (#5216).

## Upgrading

Replace struct literals of `InterstitialDateRange` with `from_decision`, and add `..` to patterns that name its fields; nothing else changes.

---

Published from tag `ssai-runtime-v0.11.0`.
