# dvb-ci-runtime 0.23.1

_Released 2026-12-05._

## Upgrading

These changes can stop code that uses the named items from compiling. They ship in a patch release; adjust the call sites listed:

- Callers of `dvb_ci::ResourceId` and `dvb_ci::tpdu::SbValue` use `new`/`from_byte` and `get` instead of tuple literals and `.0` (#4800).
- `Driver::new`, `CiStack::new` and `resource::DateTime::new` take a stateful caller clock (`resource::WallClock = Arc<dyn Fn() -> Option<jiff::Timestamp> + Send + Sync>`). The Date-Time resource no longer reads `SystemTime::now()`; a host supplies its own clock, and `DateTime::default` is deleted. Pre-1970 UTC instants now encode as 16-bit MJD rather than being refused. `DateTime::with_clock` remains for a caller that already has the encoded `UTC_time` (#4801).

## Changes

### Added

- Named device constructors `TransportBounds::en50221_host()`, `StackBounds::en50221_host()`, `DriverBounds::en50221_host()` and `CiDataTimings::linux_dvb_ci()` carry the values already used by `ci-probe` (100 ms poll, 1000 ms reply, 5 setup attempts, 2 MiB reassembly, 64 outbound blocks, 32 sessions, 1024 notifications, 12 s slot grace, 250 ms slot retry, 50 ms write stall, 2 s torn packet). The Linux-only `CXD2099_RESET_SETTLE` names the 3000 ms a CXD2099 bridge needs after `CA_RESET`. The in-crate test values, crate-root example and the three CI examples now call those constructors instead of restating the literals. These are device facts, not `broadcast_core::Profile` presets (#4766, #4560).

### Changed

- Technically breaking: Callers of `dvb_ci::ResourceId` and `dvb_ci::tpdu::SbValue` use `new`/`from_byte` and `get` instead of tuple literals and `.0` (#4800).
- Technically breaking: `Driver::new`, `CiStack::new` and `resource::DateTime::new` take a stateful caller clock (`resource::WallClock = Arc<dyn Fn() -> Option<jiff::Timestamp> + Send + Sync>`). The Date-Time resource no longer reads `SystemTime::now()`; a host supplies its own clock, and `DateTime::default` is deleted. Pre-1970 UTC instants now encode as 16-bit MJD rather than being refused. `DateTime::with_clock` remains for a caller that already has the encoded `UTC_time` (#4801).

### Fixed

- A slot read of "absent" inside the settle window after the driver's own `CA_RESET` is the reset settling, not a removal, until the module first reads present or the window ends: no `HotPlug::CamRemoved`, no re-`Init`, no restart of the settle window, so `Create_T_C` is written only after the window instead of failing with `EINVAL` and forcing a reconnect. An absent read after the window is still a hot-unplug (#4767).
