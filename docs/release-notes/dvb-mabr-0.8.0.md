# dvb-mabr 0.8.0

_Released 2026-12-04._

### Breaking

- `Error::XmlParse` carries the reader's message as a `String` instead of a `quick_xml::Error`, so a quick-xml release is no longer a release of this crate; no third-party type is in the public API.
- `MulticastServerConfiguration::parse_str` and `MulticastGatewayConfiguration::parse_str` take the caller's `XmlLimits`; `parse_str_with_limits` and `default_limits` are deleted (#4489).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `Error::TooLarge` carries `broadcast_core::error::LimitExceeded` (`what` is the bound name) instead of `{ limit: XmlLimit, max }`.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

---

Published from tag `dvb-mabr-v0.8.0`.
