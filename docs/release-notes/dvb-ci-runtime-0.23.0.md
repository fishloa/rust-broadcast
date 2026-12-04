---
status: DRAFT
---

# dvb-ci-runtime 0.23.0

_Released 2026-12-04._

This release follows 0.22.x. Every timing, window and queue depth in the driver is now supplied by the caller: EN 50221 §A.4 says the host must poll regularly but fixes no numbers, so the library no longer does so either. The whole-crate `dvb-ci` re-export and the local `TS_PACKET_LEN` are deleted in favour of depending on the owners. This release is breaking for every `Default` construction and for callers of the Linux device constructors; the `ci-probe` binary holds the numbers it always used, so its behaviour is unchanged.

## Highlights

- **Caller-owned driver bounds.** `Driver::new(device, DriverBounds)`, `CiStack::new(StackBounds)`, `Transport::new(tcid, TransportBounds)`, `SessionLayer::new(max_sessions)` and `CaDescrambler::new(driver, ci, max_stalled_writes)` replace the removed defaults and constants. `TransportError::{ReassemblyOverflow, OutboundQueueFull}` carry the cap that was reached.
- **Linux timings are explicit.** `LinuxCaDevice::{open, from_file}` take the post-`CA_RESET` settle duration, and `LinuxCiDataDevice::{open, open_split, from_file, from_split}` take `CiDataTimings` for write-stall and torn-packet waits. The previously built-in 3 s, 50 ms and 2 s values live in `ci-probe`.
- **No re-export of another crate.** Depend on `dvb-ci` directly and import `mpeg_ts::ts::TS_PACKET_SIZE`; the local re-export and packet-length constant are gone.
- **Shared descriptor parsing.** The managed CAS layer reads `CA_PID` through `dvb_si::descriptors::ca::CaDescriptor`, so the local mask and offset constants are gone (#4400).

```rust
use dvb_ci_runtime::session::SessionLayer;

let sessions = SessionLayer::new(4);
```

## Breaking changes and migration

### Constructors take bounds

Pass a `DriverBounds` to `Driver::new`, a `StackBounds` to `CiStack::new`, a `TransportBounds` to `Transport::new`, the maximum session count to `SessionLayer::new` and the maximum stalled writes to `CaDescrambler::new`. `Transport::with_timing` is gone, and `CiStack` and `Transport` no longer implement `Default`. The removed constants are `MAX_PENDING_NOTIFICATIONS`, `SLOT_READY_GRACE`, `SLOT_RETRY`, `DEFAULT_POLL_INTERVAL`, `DEFAULT_REPLY_TIMEOUT`, `MAX_SETUP_ATTEMPTS`, `MAX_REASSEMBLY_LEN`, `MAX_OUTBOUND_QUEUE`, `MAX_SESSIONS` and `MAX_STALLED_WRITES`; move the previous effective values into your application's config.

On Linux, add the settle duration or `CiDataTimings` to the device constructors. `ci-probe` demonstrates the values this application used before.

### Removed re-exports and wire contract

Import `mpeg_ts::ts::TS_PACKET_SIZE` and add a direct `dvb-ci` dependency. `Parse`, `Serialize` and the other wire modules come from `broadcast-core` rather than through `broadcast-common`. Struct-like error variants are `#[non_exhaustive]`, so a pattern needs `..`.

## Fixed

### No functional output change

- CA_PID handling in the managed CAS layer uses the typed `dvb-si` descriptor parser instead of local bit constants (#4400).

## Full changelog

## [0.23.0] - 2026-12-04
### Breaking

- `TS_PACKET_LEN` and the whole-crate `dvb_ci` re-export are deleted: use `mpeg_ts::ts::TS_PACKET_SIZE` and depend on `dvb-ci` directly.
- Every limit and timing is the caller's (audit 25): `Driver::new(device, DriverBounds)`, `CiStack::new(StackBounds)`, `Transport::new(tcid, TransportBounds)`, `SessionLayer::new(max_sessions)` and `CaDescrambler::new(driver, ci, max_stalled_writes)` replace the `Default`s and constants (`MAX_PENDING_NOTIFICATIONS`, `SLOT_READY_GRACE`, `SLOT_RETRY`, `DEFAULT_POLL_INTERVAL`, `DEFAULT_REPLY_TIMEOUT`, `MAX_SETUP_ATTEMPTS`, `MAX_REASSEMBLY_LEN`, `MAX_OUTBOUND_QUEUE`, `MAX_SESSIONS`, `MAX_STALLED_WRITES`); `Transport::with_timing` is gone and `CiStack`/`Transport` no longer implement `Default`. `TransportError::{ReassemblyOverflow, OutboundQueueFull}` carry the cap that was reached. EN 50221 §A.4 fixes none of the values (it says only that the host polls regularly).
- On Linux, `LinuxCaDevice::{open, from_file}` take the post-`CA_RESET` settle and `LinuxCiDataDevice::{open, open_split, from_file, from_split}` take `CiDataTimings` (write-stall and torn-packet waits) instead of the built-in 3 s, 50 ms and 2 s. The `ci-probe` binary holds the numbers it always used.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.

### Changed

- the managed CAS layer reads `CA_PID` through `dvb_si::descriptors::ca::CaDescriptor`; the local mask and offset constants are gone (#4400).

---

Published from tag `dvb-ci-runtime-v0.23.0`.
