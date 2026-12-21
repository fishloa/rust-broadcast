# dvb-ci-runtime 0.29.0

_Released 2026-12-21._

An additive release for the CI-slot multiplexer, and the end of a line of work
that did not survive its own verification.

**What you get:** the drain accounting can no longer be pushed past what a slot
PID actually issued, so a module that returns more packets than it was given
cannot release a quarantine early (#5117). **What you do not get, and should
not expect:** detection of a packet the module substituted for one of yours.
The mux is explicit about that now.

## The clamp (#5117)

The CI specs do not promise a one-for-one, in-order return of a slot PID's
packets. Base EN 50221 states no packet order, and TS 103 205 §5.2 permits a
watermarking or transcoding CICAM to "insert new TS packets, delete some of the
input packets and/or change the contents of the input TS packets".

0.28.0 counted every read-back as a delivery. A module returning *more* packets
than it was given therefore advanced the drain past packets still in flight,
released a quarantine early, and re-opened the cross-owner misdelivery that
#5110 and #5115 closed — a late packet of the slot PID's previous owner handed
to its next owner as that owner's elementary stream.

A read-back the slot PID has no outstanding write for is now an anomaly,
`ReadBack::Overcount { slot_pid }`: delivered to no service, advancing nothing,
never releasing a quarantine. `ReadBack::Undelivered` still names a slot PID
nothing was ever written to. The safe direction is unchanged — a module
returning *fewer* packets under-counts the drain, and the quarantine waits out
its timeout, which was always the behaviour.

`ReadBack` is `#[non_exhaustive]`, so the new variant is additive. A host that
does its own read-back through `read_back_into` should treat `Overcount` the
way it treats `Stale`: do not deliver it as the current owner's data.
`read_back` and `read_back_with` already drop both.

## What the mux detects, stated plainly

Count and credit anomalies. Not packet substitution.

A module that duplicates one packet and drops another returns one read-back per
write. The count stays equal, so counting cannot distinguish that substitution
from a conforming return, and the mux accepts it as one. This is a real
residual and it is now written into the module documentation rather than left
to inference.

## The read-back identity check: developed, then removed (#5122, #5123, #5124, #5126)

Between 0.28.0 and this release the crate grew a check that closed exactly that
residual: per slot PID it learned the packet it had **written** at each drain
position and compared each read-back against it, reporting a difference as
`ReadBack::Identity`. It is not in this release, and it was never published —
crates.io 0.28.0 does not contain it, so nothing here breaks.

It was removed because verification showed it reports *conforming* hardware as
faulty. Five transformations a conforming CICAM may perform each produced a
fault report, every one of them now a passing test of the opposite:

1. restamping a PCR onto a new time base sets `discontinuity_indicator` —
   which ISO/IEC 13818-1 §2.4.3.5 **requires** on a time-base change;
2. that restamp may have to create an adaptation field, changing
   `adaptation_field_control`;
3. inserting private data sets `transport_private_data_flag`;
4. moving a PCR off a packet clears `random_access_indicator`;
5. §2.4.3.5 licenses a continuity-counter jump whenever the discontinuity
   state is true.

Three further defects decided it:

- `transport_priority` was in the compared set on the strength of its name.
  §2.4.3.3 says the field "may be changed by channel-specific encoders or
  decoders" — it was never identity.
- The `PID` compared on the read-back side was the already-rewritten slot PID
  recorded on the write side: the two could not disagree. A dead field.
- A mismatch was **sticky**. The verdict returned without advancing the drain
  position, so every later read-back on that slot PID was compared against the
  same write and dropped until the quarantine timed out. On conforming
  hardware the failure mode was a sustained PID outage, not a log line. And the
  verdict carried only continuity counters as its `expected`/`got`, so four of
  the five classes above were reported with `expected == got`: a diagnostic
  naming a field that matched.

After removing the dead field and the licensed one, what remained was
`payload_unit_start_indicator` — which moves when a transcoding CICAM
re-packetises, under the same §5.2 licence — and the continuity counter, which
is legally discontinuous whenever the module sets a bit the module itself
writes. A check whose suppressor is controlled by the thing it is checking is
not a check.

The honest position is the one this release ships: close the misdelivery hazard
in the safe direction with counting invariants that assume nothing about packet
content, and say what is not covered.

## Also in this release

- The drain model test no longer inherits the implementation's premises
  (#5119). A model written from the same beliefs as the code stays green while
  both are wrong — the root cause of #5110, #5115, #5121 and #5122. The model
  is now derived from the host-facing contract instead.
- A multi-packet write sequence (the synthesised CAT set) is consumed one
  packet per read-back, in order, and drains when its last packet arrives.

## Upgrading

Nothing to change. `ReadBack` gained a variant and is `#[non_exhaustive]`; if
you match it exhaustively through a wildcard arm, consider handling
`Overcount` explicitly so an over-returning module is visible to your host
rather than silently ignored.
