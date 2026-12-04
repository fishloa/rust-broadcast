# dvb-ci-runtime 0.23.0

_Released 2026-12-04._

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
