# broadcast-client 0.10.1

_Released 2026-12-09._

## Upgrading

No code changes are needed. Upgrade from 0.10.0 if you play live TS-over-HTTP channels with a read-ahead limit.

## Changes

### Fixed

- TS-over-HTTP read-ahead no longer pauses a live channel at once and forever when a data track carries PTS 0 (#4859). Some DVB services (seen on TF1 and France 2) carry data PIDs whose 1-byte samples the TS demuxer stamps PTS 0, while their video sits tens of thousands of seconds later. When such a sample arrived first it set the read-ahead measure's origin, the measured lead jumped past the time cap, and the session emitted `Action::PauseRead` within a second of connecting. Nothing ahead is dropped before the player reports a position, and the player cannot start while reads are paused, so no `ResumeRead` followed and every reconnect paused again. Only audio and video samples feed the measure now.

### Documentation

- Examples use the `for_profile` preset as it is instead of overriding a bound with `NonZero*::MAX`.
