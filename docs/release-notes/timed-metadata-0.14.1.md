# timed-metadata 0.14.1

_Released 2027-01-01._

For code that builds inband SCTE-35 `emsg` boxes: the box for one event can now be built in the carrying track's own timescale (#5314).

## New

- `convert::event_emsg_at`: the `emsg` box for one event, with `presentation_time` and `duration` in the track's timescale; `event_emsg` is that at 90 kHz.

## Upgrading

No API break. See `hls-runtime` 0.18.3 and `media-plane` 0.16.3, which use it to place events correctly on the served timeline.

---

Published from tag `timed-metadata-v0.14.1`.
