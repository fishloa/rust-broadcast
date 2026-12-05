# broadcast-auth 0.10.1

_Released 2026-12-05._

## Upgrading

These changes can stop code that uses the named items from compiling. They ship in a patch release; adjust the call sites listed:

- `HttpAuthError` keeps its diagnostic string private: build it with `HttpAuthError::new` and read it with `get` (#4800).

## Changes

### Added

- `AuthLimits::for_profile` and `DigestLimits::for_profile` size the cookie jar and Digest replay table for the four deployment profiles (#4766).

### Changed

- `AuthLimits::for_profile` per-header caps are their old Headend values on every profile: cookie 32 KiB, path 8 KiB, header 256 KiB (was 4/8/16/32 KiB, 512 B/1/4/8 KiB and 8/16/64/256 KiB) (#4809). Counts still scale by profile.
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: `HttpAuthError` keeps its diagnostic string private: build it with `HttpAuthError::new` and read it with `get` (#4800).
