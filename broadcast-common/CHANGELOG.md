# Changelog

## [Unreleased]

### Added

- `spec_enum!`: declares a spec enum from the table of the standard, one row per code with its label (`pub enum X: u8 & MASK { 1 => Name "label", _ => Reserved }`). It generates the enum, the lossless `const fn` `from_u8` / `to_u8`, `name()` and `Display`; a code listed twice fails the build.
- `cli_pipe` (feature `std`): `quiet_on_closed_pipe`, a panic hook that ends a command-line tool quietly with success when a `print!` fails on a closed pipe, `is_closed_pipe` and `CLOSED_PIPE_EXIT_STATUS`. Every command-line tool of the workspace calls it first thing in `main` (#5277).

### Changed
- Dependencies: `quick-xml` 0.42 to 0.43. The XML readers report a quick-xml fault with its full description again (`xml_error::describe_reader`, `xml_error::describe_write`), since quick-xml 0.43 prints only "ill-formed XML" or "syntax error"; limits, DOCTYPE refusal, entity handling, duplicate attributes and error positions are unchanged (tests added for the behaviours 0.43 changed).

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

### Security

- `xml::read_tree` no longer costs the length of a namespace URI times the number of names in its scope: 128 KB with one 64 KB `xmlns:x` value and 10 000 small elements held 685 MB, now 2 MB. Each declaration is normalized and checked once, and the `ns_uri` copies a tree keeps are bounded by `XmlLimits::max_namespace_ratio`, refused with `LimitExceeded` naming `namespace_bytes` (#5214).

### Added

- `xml_reader::ScopedReader` (feature `xml`): the pull reader under the tree and the pull parsers. It resolves each namespace declaration once and shares it (`ScopedAttribute::namespace`, `PrefixBinding`) instead of copying it for every name, as `xml_chars::{namespace_of, read_event, read_attributes}` do; those keep their signatures and now document that cost.
- `XmlLimits::max_namespace_ratio` and `with_max_namespace_ratio`: the most namespace text copied into a result, as a multiple of the document's length (32 for `Embedded`, 64 for the others). `XmlLimits::namespace_floor_bytes` and `with_namespace_floor_bytes`: what is allowed however short the document (1 MiB for `Embedded`, 4 MiB for the others), so a short document with many vendor namespaces is read in full. `XmlLimit::NamespaceBytes`, `XmlBudget::for_document` and `XmlBudget::admit_namespace` enforce it.
- `xml::Namespace::keeps_uri` (default `true`): an owner that never reads the URI of a namespace it recognises returns `false`, and `ns_uri` is then `None` and costs nothing.

## [15.3.0] - 2026-12-17
### Added

- `xml::Elem::ns_uri` and `xml::Attr::ns_uri` keep the namespace URI each element and attribute resolved to, so an owner can re-emit an element of a namespace its `Namespace` classifier does not name (CPIX `xs:any` usage-rule filters). Both structs are `#[non_exhaustive]`, so the new fields are additive (minor). Existing readers see the same tree as before.
- `crc32_mpeg2::{INIT, update, finish}` stream the same CRC over pieces without copying; `update(state, bytes)` continues a register and `finish` is the identity.

### Changed

- `xml_chars::namespace_of` (and so every namespace the `xml` tree reports) returns the normalized value of the declaring attribute (Namespaces in XML 1.0 §3): references in a namespace declaration are resolved instead of kept escaped, and a declaration holding a character outside the XML 1.0 `Char` production is `XmlCharError::BadChar`. A document whose namespace declarations contain no reference reads as before.
- `crc32_mpeg2::compute` folds eight bytes per step with const-generated tables: 80% faster at 188 bytes, 79% at 4096 bytes and 78% at 65536 bytes, with identical CRCs.

## [15.2.0] - 2026-12-08
### Changed

- Technically breaking: `XmlLimits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- `XmlLimits` is `Copy`.

## [15.1.0] - 2026-12-05

### Added

- `XmlLimits::for_profile` sizes the document, depth, element and attribute caps for the four deployment profiles (#4766).

### Changed

- `XmlLimits::for_profile` document cap is 128 MiB on every profile (was 256 KiB/4 MiB/32 MiB/128 MiB) and attribute cap is 4 MiB (was 4 KiB/64 KiB/1 MiB/4 MiB). The shared `broadcast_core::units::UNIT_BYTES_4K` is the one media ceiling (#4809).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

## [15.0.0] - 2026-12-04
### Breaking

- `sdp::SdpMediaType::Other` holds the new `sdp::OtherMediaType`, which only `SdpMediaType::parse` builds, and `From<&str> for SdpMediaType` is replaced by `SdpMediaType::parse(&str) -> Result<_, InvalidSdpToken>`: a registered token is always its variant (`Other("video")` was a second value for `Video`), and a text with a space, control character or other non-`token` byte is refused instead of being written into an `m=` line. The module and `SdpMedia` docs state which lines of a section the model keeps (#4702, R6-9, R6-12).
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `xml_chars::XmlLimits` has no `Default`, is no longer `#[non_exhaustive]` (build it as a literal) and the `MAX_XML_*` constants are deleted: every XML bound is the caller's (#4489).
- The runtime and HTTP modules move to the new `broadcast-net` crate (#4403); import them from `broadcast_net` (there is no re-export here): `abr`, `backoff`, `net`, `timeouts`, `range`, `range_request`, `content_range`, `failures` (from `broadcast-client`), `weighted_queue`, `http_date` (feature `http-date`), `url_ref` (feature `url`) and `time::MonoUtc` (now `broadcast_net::mono_utc::MonoUtc`; its `WallClock` and `Anchor` aliases are deleted).
- The `http-date` and `url` features and the `headers`, `http` and `url` dependencies are removed with them. `lang` stays: it serves `transmux`'s DASH renderer.
- The `stage` and `units` modules and the root `Stage`/`Demand`/`Timestamp` re-exports are deleted: import `Stage`, `Demand` and `Instant` from `broadcast_core::stage` and the ratios from `broadcast_core::units` (`Timestamp` is now `Instant`) (#4485).
- `pusi` (`PusiAccumulator`, `DEFAULT_MAX_UNIT_SIZE`) is deleted: its one live user is `mpeg_pes::PesAssembler`, which now owns the rule with a caller-supplied cap (#4383).
- `xml_chars::LimitExceeded` is deleted: `XmlBudget` and `XmlError::Limit` carry `broadcast_core::error::LimitExceeded` (`what` is the `XmlLimit` name, `limit` the ceiling, `value` the count that tripped it).
- `seq` (`SeqSpace`, `seq_space!`, `InvalidSeqSpace`, `MAX_SEQ_BITS`) is deleted; sequence-number spaces are `modular::Modulus` values (`Modulus::new::<16>()`, signed distance `signed(from, to)`), with the boundary tests moved to `tests/it/modular_sequences.rs`.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- `klv::KlvItem::parse_prefix` is the `broadcast_core::ParsePrefix`
  implementation (bring the trait into scope to call it).
- The `traits` (`Parse`, `Serialize`), `len`, `bits`, `error`, `reserved`, `timescale` and `cenc` modules and the `impl_spec_display!` macro moved to the new `broadcast-core` crate; this crate re-exports nothing from them. Import them from `broadcast_core::…`.
- The `wire` module (the big-endian field readers) moved to `broadcast_core::wire`; this crate no longer has it, and nothing is re-exported. Import `broadcast_core::wire::…`, or take the frozen `broadcast-core` contract directly.
- The `mux` module and its four container-mux traits (`Unpackage`, `Package`, `Encrypt`, `Decrypt`) are deleted. No production type implemented any of them: every demuxer, muxer, segmenter and protection pass is a `stage::Stage`, and the streaming demux stages are the only demuxers.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `sdp`: the media-section model of an SDP document (`SdpMedia`, `SdpMediaType`, `SdpAttribute`), the vocabulary the RTP crates exchange so that no SDP library's type is in a public API.
- `crc32_mpeg2::{seal, verify, verify_trailer, TRAILER_LEN}`: the one CRC-32 trailer seal and check that `scte35-splice` and `dvb-t2mi` repeated beside the primitive (#4408).
- `clock33::PTS_SPACE` is public: the one 33-bit `Modulus` a stateful `modular::Unwrapper` over PTS/DTS is built on (#4417).
- `clock33::Clock33::from_ticks_wrapping`: the 33-bit field position a raw clock sample names (`ticks mod 2^33`), so a muxer stamping a value from an unrolled timeline writes the same field a reader on the wire sees.
- `stage::Demand::at(offset, want_bytes)` and its `Demand::offset` field name the absolute input offset a stage wants next, so one driver loop can serve a seekable stage that asks for a range as well as a forward-only one.
- `bounded` (feature `std`): `read_bounded`, `read_file_bounded` and `read_file_bounded_string` read one whole document (a config, a playlist, an MPD, a key file) under a named `Limit` and fail with a typed `BoundedReadError::TooLarge { limit_name, limit_bytes }` rather than allocating past it.
- The length constants the public signatures already name are now public and documented: `cenc::FOURCC_LEN` (ISOBMFF `schm.scheme_type` four-CC, ISO/IEC 23001-7 §4), `clock33::MARKED_FIELD_LEN` (the 5-byte marker-bit PTS/DTS field, ISO/IEC 13818-1 §2.4.3.7), and `time::MJD_BCD_LEN` / `time::BCD_DURATION_LEN` (the DVB UTC-time and BCD-duration widths, EN 300 468 Annex C), so rustdoc shows the width a caller must supply instead of an unresolved private name.
- `modular`: wrap-safe arithmetic on 1..=63-bit counters (`Modulus`: `forward`, `signed` with the half-range rule and a forward tie, `add`, `add_signed`, the ordering predicates, `in_closed_range`, `extend_near`; `Unwrapper`: `new`, `seeded`, `position`, `unwrap`). `clock33`'s 33-bit functions are built on it, with unchanged results for in-range values; `clock33::unwrap_delta` now reduces its raw inputs modulo 2^33 first.
- `clock33::pcr_ticks_from_duration` and `PCR_TICKS_PER_MICRO`: a `Duration` as 27 MHz ticks (whole microseconds, saturating), the one home of the conversion `broadcast-client` carried twice.

## [14.0.0] - 2026-11-22
### Breaking

- **BREAKING:** `jiff` 0.2 -> 1.0. The `jiff::Timestamp` faces of the `jiff` and `http-date` features (`time::decode_mjd_bcd_utc`, `encode_mjd_bcd_utc`, `encode_seconds_since_2000_utc`, `MonoUtc`, `http_date::parse_http_date`, `date_to_epoch_us`) are now jiff 1.x types. Migration: depend on `jiff` 1.x, which spells what these values carry the same way (`jiff::Timestamp::from_second`, `as_microsecond`, `jiff::SignedDuration::from_secs`); a `jiff` 0.2 item no longer unifies, so every crate at this epoch moves together.
- `base64::base64_decode_strict`, `base64_decode_lenient` and `base64_url_decode_nopad` return broadcast-common's own `base64::Base64DecodeError` (`thiserror`, with `name()`) instead of the `base64` crate's `DecodeError`, so a `base64` major bump no longer breaks this crate's public API; nothing public names the `base64` crate (#3993).

### Added

- `bits::BitReader::starting_at` / `bits::BitWriter::starting_at` (resume at a bit offset) and `bits::BitBuf`, a growable owning MSB-first bit writer built on `BitWriter`, so callers with their own bit cursors (`dvb-si`, `transmux`) use the one implementation (#3961).
- `hex::hex_decode_into` (exact-length hex decode into a caller buffer; a typed `hex::HexDecodeError` naming the length mismatch or the first non-digit's offset, and `text` is validated in full first so `out` is never left partly written, #3994), `base64::{base64_url_encode_nopad, base64_url_decode_nopad}` (RFC 4648 §5, no padding) so consumers route hex and base64 through this crate instead of depending on the codec crates directly (#3957).
- `wire_enum!` (exported macro): a `#[repr]` spec enum declared together with its checked `TryFrom<repr>` and `From<Self> for repr` from one variant table, taking the consumer's own error type, so `dvb-si`, `dvb-t2mi` and `dvb-bbframe` no longer keep three copies of the macro (#3989).

### Changed

- Internal: the shared error kinds and `BitError`, `KlvError`, `InvalidBackoff`, `InterfaceError`, `ClockOutOfRange`, `InvalidSeqSpace` and `XmlCharError` derive `thiserror::Error` (messages unchanged); `thiserror` is now a non-optional `no_std` dependency, and `InterfaceError` implements `core::error::Error` without `std` (#3962).
- README corrected: `thiserror` is named as an unconditional dependency, and the `bits`, `hex` and `base64` rows list `BitBuf`/`starting_at`, `hex_decode_into` with `HexDecodeError`, and the URL-safe base64 helpers with `Base64DecodeError` (#4013).

### Fixed

- `backoff::RetrySchedule` applies the drawn jitter term itself, not that term raised to the attempt index. Raising it collapsed every retry from the fifth attempt on to exactly `5/6` of the raw delay (only a term of exactly one escaped), so during the long outage the cap exists for, a fleet of clients retried on one shared instant: the lockstep the schedule and its `with_offset` are meant to prevent. The delay now stays inside `[raw * 5/6, raw]` with the sequence's own spread at every attempt (#2920).

### Tests

- Audit 21 (#2921): `decode_mjd_bcd` refuses a BCD time of day past its field (12:60:00, 12:30:60, 24:00:00) and accepts 23:59:59, the calendar gate keeps refusing 31 February, month 13 and day 0, the whole representable `jiff::Timestamp` range encodes through `encode_seconds_since_2000_utc`, and `MonoUtc::utc_at` moves by exactly the elapsed read and saturates at `jiff::Timestamp::MIN`/`MAX`.
- Audit 21 (#2922): `SeqSpace`'s `lt`/`leq`/`gt`/`geq` and `is_tie` at equal values, exactly half the space apart (all four answers false, both orders) and across the wrap, plus `in_closed_range` over a one-element range, a `last` that precedes `first` and a range that wraps.
- Audit 21 (#2923): `read_tree` enforces the attribute-count and attribute-value-size bounds at exactly the configured cap (the cap is allowed, one past it is `XmlError::Limit`), `Elem`'s `child`/`children_named`/`has_child`/`attr_in` match on namespace and name together, and `xml_chars::read_attributes` resolves each prefix, skips the namespace declarations and reports a value outside the `Char` production.
- Audit 21 (#2924): `PusiAccumulator` keeps a PUSI payload of exactly `max_unit_size` bytes and drops one past it, and `len`/`is_empty`/`is_started` report the in-progress unit's state.
- Audit 21 (#2925): exact-boundary tests for `BitReader::skip_bits` (the whole remainder succeeds, one past it fails at the end), the 16-nibble BCD carrier, the 127/128 BER short/long-form split and a truncated long form, a `Content-Range` ending on the entity's last byte, the saturating `rescale_i64`/`rescale_u64`, `Timestamp::as_nanos`' own ceiling, `bcp47_language`'s subtag guard, `MulticastInterface::parse`'s index-versus-address error, `KlvItem` equality and `walk_klv_items`' byte offsets.
- Audit 21 (#2926): the formatting and conversion faces of the shared value types are asserted exactly — `Clock27::seconds`, `Clock33`'s `TryFrom<i64>` (including a negative sample's magnitude) and its `Display`/`Debug`, `Timescale`'s `Display`/transparent `Debug` and its `u32`/`u64`/`i128`/`usize` conversions, and the `Display` of `InvalidBackoff`, `GrowthFactor`, `BitError`, `KlvError`, `InterfaceError` and `JoinMismatch`.

## [13.1.0] - 2026-11-17
### Added
- `xml_chars::WriteRefusal::InvalidChar`, and `xml_chars::{open_element, empty_element, write_text, text_element}` refuse an attribute value or a text node holding a character outside the XML 1.0 §2.2 `Char` production. `quick-xml` escapes only the markup characters, so U+0000-U+0008, U+000B, U+000C, U+000E-U+001F, U+FFFE and U+FFFF used to reach the document verbatim and every reader rejects it; every writer built on these helpers now fails with `InvalidChar` instead (#2843).
- `url_ref::resolve_http`: [`resolve`](url_ref::resolve) followed by a scheme requirement, `http` or `https`, with an `https`-to-`http` downgrade refused as the new `url_ref::Error::ForbiddenScheme`. A manifest is remote input, so a playlist, key, init or Smooth fragment reference naming `file:`, `ftp:` or downgrading the connection must not become a fetch the caller performs (#2853, audit 20 finding 42).

## [13.0.0] - 2026-11-15
### Changed
- BREAKING: `http_date::parse_http_date` and `http_date::date_to_epoch_us` return a `jiff::Timestamp` (the workspace wall-clock instant) instead of Unix microseconds as a raw `i64`; `date_to_epoch_us` still refuses a `Date` before 1970 and now reports a value outside the `jiff` range as `HttpDateError::HttpDate`. Migration: `parse_http_date(t)?.as_microsecond()` for a numeric count, or drop the conversion where a wall-clock instant was wanted (#2731).
- BREAKING: `time::MonoUtc` (and its `WallClock`/`Anchor` aliases) holds typed instants — `mono: stage::Timestamp` and `utc: jiff::Timestamp` — instead of the raw `mono_us: u64`/`utc_us: i128` microsecond fields, and its mapping methods take and return the same types (`utc_at(now: Timestamp) -> jiff::Timestamp` saturating at the wall-clock range, `mono_for_utc(utc: jiff::Timestamp) -> Timestamp` saturating at `0..=u64::MAX`); the raw-count aliases `unix_at`/`mono_for_unix` are gone, and the type is behind the `jiff` feature. Migration: build with `MonoUtc::new(Timestamp::from_micros(m), jiff::Timestamp::from_microsecond(u)?)` and take the typed result of `utc_at`/`mono_for_utc` rather than re-wrapping a microsecond count (#2731).
- BREAKING: `backoff::InvalidBackoff` no longer implements `Eq`, and its growth-factor failure is the new `backoff::InvalidBackoff::GrowthFactor { factor: backoff::GrowthFactor }` (`GrowthFactor::Nan` or `GrowthFactor::Below(f64)`) instead of `GrowthBelowOne { factor: f64 }`: a NaN factor made the error unequal to its own copy, so the `Eq` claim was false. `InvalidBackoff::reason()` (a `String`-producing error API) is gone; `Display` is the message and `core::error::Error` is still implemented (`GrowthFactor::name()` carries the description, the workspace's label convention for a public enum) (#2725). Migration: match `GrowthFactor` variants rather than the raw `f64`, and render the message with `to_string()` instead of `reason()`.

### Added
- `backoff::RetrySchedule::no_delay(seed)`: the schedule no bound can refuse (a zero cap with no step table, every attempt waiting nothing), the value `from_steps(&[], Duration::ZERO, seed)` yields, named so a caller that must hold a schedule in a field it cannot build fallibly does not rebuild it by hand (#2727).
- `reserved::{Reserved, ReservedOnes, ReservedZero}`: the workspace's one typed run of `reserved` / `reserved_future_use` bits in a fixed-width field, moved here from `dvb-ci` so a CAM object and a DVB descriptor use the same type. The width is a `const` (1..=64), so a value wider than the field is unrepresentable and a serializer never re-masks one (it now also carries the 12-bit `cable_delivery_system` run); `Default` is the spec fill and it serializes as the bare number. `dvb_ci::reserved` re-exports these names (#2738).
- `backoff::ReconnectPolicy`: the workspace's one reconnect/backoff policy (a `BackoffSteps` schedule plus an `Option<NonZeroU32>` attempt bound), `ReconnectPolicy::doubling` (an exponential schedule from two bounds), and `ReconnectPolicy::exhausted` (#2690).
- `clock33::Clock27::from_27mhz_wrapping`: the infallible position a raw 27 MHz count names, reduced modulo `PCR_WRAP_27MHZ` when it is past the wrap (a counter that has run over it), unchanged below it; `from_27mhz` stays the checked one (#2687).
- `range::ByteSpan`: the one byte-range type the pull clients carry (`offset` + non-zero `len`), rendering the `Range: bytes=<first>-<last>` field value via `range_header()`; `broadcast-hls`/`broadcast-dash` convert their own `ByteRange` to and from it at the parser edge (#2655 C1). Needs `serde` for its optional derive.
- `timescale::Timescale`: `Display`, a transparent `Debug` (the bare number), `serde::Serialize` (transparent, `serde` feature), `Timescale::NANOS`, and `clock33::PTS_TIMESCALE` / `clock33::PCR_TIMESCALE` (the 90 kHz and 27 MHz clocks as `Timescale`s) (#2657).
- `clock33::Clock33` and `clock33::Clock27` with `clock33::ClockOutOfRange`: the workspace's validated clock values. `Clock33` is a 33-bit 90 kHz sample (PTS/DTS/SCTE-35 `pts_time`) that cannot hold a value at or above 2^33; `Clock27` is a 27 MHz `base * 300 + ext` (PCR, ESCR, program-stream SCR) whose base is a `Clock33` and whose extension is below 300, with `from_parts`/`from_27mhz` (validating), `ticks`, `seconds` and `signed_distance_to`. `mpeg-ts`'s `Pcr` and `mpeg-ps`'s `Scr` are these values rather than unchecked copies. Constructing is strict, parsing is lossless: `Clock27::from_wire_parts(base, ext)` keeps the two parts a wire field carried (a 9-bit PCR/ESCR/SCR extension may be 300..=511, off the clock), `to_clock27()` is the checked view that reports such a value as `ClockOutOfRange`, `is_valid()` answers the question directly, and `ClockOutOfRange::base(value)` reports an over-wide base for a type that kept wire parts (#2656).
- `http_date::date_to_epoch_us` converts the typed `headers::Date` an HTTP client holds to Unix microseconds, refusing a value before 1970 or outside the microsecond range; the `http-date` feature now pulls in `headers` and `http` (#2692).
- `net` module: `UdpOptions` (the one UDP bind/join option set: `recv_buffer_bytes`, `reuse_address`, `reuse_port`, `multicast`), `MulticastJoin` (`group` + `interface` + optional source-specific `source`) and `MulticastInterface` (`Any` / `V4(Ipv4Addr)` / `V6Index(u32)` / `Name(String)`, `parse`/`as_str`), plus `UdpOptions::validate` and `JoinMismatch`. Plain `core::net` data, `no_std`, so a sans-IO engine can carry it in an action (#2663).
- `backoff::MAX_FLOOR` (the largest floor a schedule may be built with, the largest whole second both `Duration` and `f64` hold) and `backoff::InvalidBackoff` (`CapBelowFloor`, `FloorAboveCeiling`, `GrowthBelowOne`; `reason()` renders the message `Display` and `core::error::Error` carry); `RetrySchedule::peek_delay_for_attempt` reads the delay the schedule would compute for its current jitter term without advancing it (#2701).
### Changed
- BREAKING: `stage::Timestamp` no longer has a public inner field. `Timestamp(raw_micros)` built a reading beside `from_micros`/`from_nanos`/`from_millis` while skipping their round-toward-the-later-instant rule, so two spellings of one thing disagreed by a microsecond; the field is private and `as_micros()` is the way out. The module docs now say what the type does: its arithmetic clamps a *reading* (`saturating_*`) while a *deadline* is `checked_add`, where `None` means "never fires" (`docs/API-CONVENTIONS.md`). Users that made a never-firing deadline with `Timestamp(u64::MAX)` now keep `Option<Timestamp>`.
- BREAKING: `timescale::Timescale` has no panicking constructor: its field is private, and the only infallible builder, `Timescale::from_nonzero(n: NonZeroU32)`, takes the proof as a `NonZeroU32` and so has no path to a panic at all. A literal (or a named constant) goes through the new exported `broadcast_common::timescale!(LIT)` macro, whose `match` runs inside an inline `const { }` block: `timescale!(0)` is a compile error even inside a function, and there is no runtime path that reaches its `panic!`. Runtime values stay on `new`/`try_new`/`TryFrom<u32>`. Migration: `Timescale::from_nonzero(90_000)` (which panicked on a runtime zero) becomes `broadcast_common::timescale!(90_000)`; `Timescale::from_nonzero(nonzero)` now takes the `NonZeroU32` (#2687).
- BREAKING: `timescale::Timescale::new` is gone. It returned `Option<Self>` beside `try_new`'s `Result<_, InvalidValue>` for the same job, so one zero reached the caller as `None` or as a typed error depending on which spelling it used. Runtime values go through `Timescale::try_new` (or `TryFrom<u32>`, which is it), literals through `broadcast_common::timescale!(LIT)`. Migration: `Timescale::new(v)` becomes `Timescale::try_new(v)` (`.ok()` where a match arm wants the `Option`), and `Timescale::new(LIT).unwrap()`/`.expect(..)` becomes `timescale!(LIT)` (#2732).
- BREAKING: `seq::SeqSpace::new` is gone, and `len::fit_bits` no longer asserts. `SeqSpace::new` asserted a runtime width, so a config value of `0` or above 31 panicked; `SeqSpace::try_new` returns the new `seq::InvalidSeqSpace { bits }` instead, and a literal width goes through the new exported `broadcast_common::seq_space!(LIT)`, whose check is a compile-time `const` (a `SeqSpace` from a width already proven is `SeqSpace::from_valid_bits`, and `bits()` reads the width back). `fit_bits` answered a width of `0` or above 64 with a `panic!`; it now returns the same `FieldOverflow` it returns for an over-wide value, so no public constructor in this crate panics. Migration: `SeqSpace::new(n)` becomes `SeqSpace::try_new(n)` (or `seq_space!(LIT)`), and a caller that relied on `fit_bits` panicking on a bad width now gets `Err` (#2733).
- BREAKING: `xml_chars::char_data`, `namespace_of` and `read_event` fail with the new typed `xml_chars::XmlCharError` (`BadChar`, `UndefinedEntity { name }`, `UnknownPrefix { prefix }`, `Reader { message }`) instead of a `String`, so a caller matches the failure kind instead of the text; the `Display` of each variant is the description the old `String` carried, and `broadcast-dash`/`broadcast-smooth` gain a `From<XmlCharError>` for their error enums (the pull readers in `dvb-mabr`/`ttml-subtitle` carry `Result<Option<String>, XmlCharError>` for an element's namespace, still reporting it through their own `XmlParse` with the byte position) (#2646).
- BREAKING: `net::UdpOptions::recv_buffer_bytes` is `Option<core::num::NonZeroU32>` (was `Option<usize>`). A zero-byte receive-buffer request could not be told apart from `None` (the kernel keeps the OS default either way), so it is now unrepresentable; `UdpOptions::with_recv_buffer_bytes` takes a `NonZeroU32`. Migration: `with_recv_buffer_bytes(n)` becomes `with_recv_buffer_bytes(NonZeroU32::new(n).unwrap())` (or `?`, or a literal `NonZeroU32::new(n)` the caller already has), and `options.recv_buffer_bytes` reads as `Option<NonZeroU32>` (`bytes.get()` for the `usize`/`u32` a socket call wants) (#2654 B5).
- BREAKING: the `chrono` feature is replaced by `jiff` (no alias): `time::decode_mjd_bcd_utc`, `encode_mjd_bcd_utc`, `decode_seconds_since_2000_utc` and `encode_seconds_since_2000_utc` take and return `jiff::Timestamp` instead of `chrono::DateTime<Utc>`, with the same MJD + BCD semantics; `chrono` is no longer a dependency. `decode_seconds_since_2000_utc` returns `None` for `subsec_nanos` of a whole second or more (chrono accepted 1–2 s as a leap second). `jiff` stays `no_std`-compatible (#2635).
- `time::mjd_to_ymd` and `time::ymd_to_mjd` no longer need a feature (#2635).
- BREAKING: `backoff::RetrySchedule::new`, `seeded`, `from_steps` and `BackoffSteps::schedule` return `Result<_, InvalidBackoff>` instead of silently repairing a bad schedule: a cap under the floor, a floor above `MAX_FLOOR`, and a growth factor under one or NaN are each their own variant (a factor of one, a flat series, is still accepted), so no schedule is ever a different one than the caller asked for. `raw_delay_for_attempt` and `delay_for_attempt` compute a product only when `Duration` can hold it (a visit beyond `MAX_FLOOR` is the cap), so no bound can panic them. Migration: `RetrySchedule::new(..)` becomes `RetrySchedule::new(..)?` (or `.expect(..)` for a hard-coded schedule), and a caller that relied on `max < min` being raised to `min` now gets `InvalidBackoff::CapBelowFloor` and must choose the cap it wants (#2701).

## [12.0.0] - 2026-11-14
### Removed
- BREAKING: `ts_dup` module moved to `mpeg-ts` (legal duplicate TS packet detection, H.222.0 §2.4.3.3); import from `mpeg_ts::ts_dup` instead (#2466).

### Added
- `units`: the decimal time-unit ratios (`MILLIS_PER_SEC`, `MICROS_PER_MILLI`, `MICROS_PER_SEC`, `NANOS_PER_MICRO`, `NANOS_PER_MILLI`, `NANOS_PER_SEC`, all `u64`) declared once; about 40 per-file copies in broadcast-client, broadcast-auth, broadcast-dash, dash-runtime, hls-runtime, smooth-runtime, dvb-conformance, transmux and multimux are gone (#2591).
- `content_range::ContentRange::parse`: the one RFC 9110 §14.4 `Content-Range` parser (`bytes first-last/length-or-*`; `*` valid, last-pos at or past a known length invalid, first > last invalid, one space after the unit and none around `-`/`/`), `no_std` (#2586).
- `timeouts::Timeouts`: the `{connect, handshake, read_idle, write}` bounds of an adapter's awaited I/O, one type for the RTSP, RTMP and SRT adapters instead of three copies (#2514).
- `impl From<BitError> for BufferTooShort`: the one conversion from a bit-level failure to the workspace's byte-counted buffer error, so a bit reader's short input is reported in the same unit everywhere. `need`/`have` are whole bytes (a partial byte rounds up in `need`, down in `have`), read the same way whether an adapter reports the bits needed or the absolute position. It also fixes `BitReader::skip_bits` leaving the cursor past the end on a failed skip, so `bits_remaining` stays a real count (issue #2461).
- `backoff` module: `RetrySchedule`, the one capped retry schedule the workspace's clients and servers pace a reconnect from (issue #2471). Pure policy with no clock and no allocation: `raw_delay_for_attempt` is the deterministic series and `delay_for_attempt` the retry actually waited. A schedule is either exponential (`min * factor^attempt`, capped) or a literal step table (`from_steps`); jitter is equal-jitter from a fixed term sequence (`with_offset` starts a caller further into it), so the first retry is exactly the configured step, no delay ever exceeds it, the capped band stays jittered, and a fleet spread over the retry interval stays spread. `mix_seed` folds a caller's own entropy into a seed without reading a clock.
- `PusiAccumulator::len`/`is_empty`/`is_started` accessors; `PesAssembler` mirrors them.
- `http_date` module (`std` feature): `parse_http_date` (RFC 9110 §5.6.7), moved from `dash-runtime`.
- `url_ref` module (`url` feature): guarded RFC 3986 reference resolution wrapping `url::Url::join`, rejecting ASCII control characters before joining (issue #2458).
- `time::MonoUtc`: the pure monotonic-microseconds to UTC-microseconds mapping (`utc_at`, `mono_for_utc`), built from one anchor pair a caller supplies. It never reads a clock, so a sans-IO engine can map instants without touching the host's clocks. `time::WallClock` and `time::Anchor` name the same type for the two callers that use those names.
- `lang` module (`lang` feature): `bcp47_language`, ISO 639-2 -> BCP 47 (RFC 5646) language canonicalisation shared by HLS and DASH, backed by the `iso-639` crate. `lang::language_matches(preferred, language)`: BCP 47 prefix match, ASCII case-insensitive (HLS and DASH rendition selection).
- `base64` module (`base64` feature, `no_std`+`alloc`): `base64_encode`, `base64_decode_strict` (canonical padding) and `base64_decode_lenient` (padding optional, trailing bits tolerated), wrapping the `base64` crate; the workspace's one base64 codec (#2463).
- `hex::hex_encode_upper`: upper-case hex rendering (#2463).
- `xml` module (`xml` feature): `read_tree`, the bounded namespace-aware quick-xml reader that builds a small `xml::Elem` tree under a caller-supplied `xml::Namespace`, moved from `dash-runtime` so the Smooth Streaming manifest reader (#2356) can share it. It refuses DOCTYPE declarations and every entity they would declare, validates text against the XML 1.0 `Char` production, and enforces `XmlLimits` through `XmlBudget`; `xml::XmlError` reports the four ways it stops, and every bound stays the one `xml_chars::XmlLimit` names (#2355).
- `klv` and `ber` modules: the SMPTE ST 336 KLV triplet (`KlvItem<'a>` with a 16-byte `UniversalLabel` key), `walk_klv_items`/`collect_klv_items`, and the BER length codec (`decode_ber_length`, `encode_ber_length`, `ber_length_size`, `BerLength` which keeps the on-wire length width so a parsed item re-serializes byte-identically), with `KlvError`. Moved from st377-1 so st377-1 (MXF) and transmux (MISB KLV) share one implementation (#2341).

### Changed
- BREAKING: `stage::Timestamp` stores microseconds, not nanoseconds: `Timestamp(pub u64)` is a raw
  microsecond count, `from_micros`/`as_micros` are the lossless pair, `from_nanos` truncates to the
  microsecond it is in, `from_millis` multiplies by 1 000, `as_nanos`/`as_millis` scale out, and
  `saturating_add`/`saturating_add_nanos` round a span up to the microsecond its end falls in (so a
  100 ms timeout added to microsecond `t` is the first instant at which `now - t >= 100 ms` holds);
  `saturating_sub` and `from_instant` are exact to the microsecond. A host's monotonic "now" and the
  wall clock read beside it never need sub-microsecond resolution (media clocks are
  `clock33::Clock33`/`Clock27`, which are untouched); and it is what `media-plane`, `smooth-runtime`
  and every sans-IO engine already count in, so one clock reaches the whole workspace without a
  lossy conversion at each boundary.

### Added
- `backoff::BackoffSteps` (`steps: Vec<Duration>`, `cap: Duration`) and `BackoffSteps::schedule(seed)`: the plain, `Clone`-faithful retry-configuration shape (the `serde` derive is behind the `serde` feature), where `RetrySchedule` is runtime state holding a jitter cursor and cannot be a config field. The three config structs that carried `(backoff_ms: Vec<u64>, backoff_cap_ms: u64)` now hold one of these.
- `stage::Timestamp::from_micros`, `from_millis`, `as_micros` and `as_millis`: the lossless conversions between the one host clock and the units a host may already have.

### Removed
- BREAKING: `RetrySchedule::seeded(min, max, factor, entropy)`, a second constructor differing from `new` only in that it applied `mix_seed`; write `RetrySchedule::new(min, max, factor, mix_seed(entropy))`.

### Fixed
- `ber::encode_ber_length` / `encode_ber_length_as` write their length byte through `len::fit_u8` instead of `u8::try_from(..).unwrap_or(u8::MAX)`, so an over-range value is reported as a `KlvError` rather than silently clamped into the wire (unreachable today: the short-form range is checked first). The `truncation` workspace guard now covers `broadcast-common`, including that clamp idiom.
- `xml::read_tree` now rejects CDATA sections and non-XML-S whitespace outside the root element; `Elem::text` docs clarify it holds only direct text, not descendants.

## [11.0.1] - 2026-11-10
### Fixed
- `clock33::unwrap_delta` resolves a step of exactly half the range forward (`+2^32`), inside its documented `(-2^32, 2^32]` and agreeing with `signed_distance` (#1940).
- `seq::SeqSpace` ordering is antisymmetric at exactly half the space: `gt`/`geq` now answer `false` there like `lt`/`leq`; new `SeqSpace::is_tie`; `diff` still reports `+half` for both orders (#1941).

## [11.0.0] - 2026-11-07
### Removed
- BREAKING: `Timestamp::checked_add_nanos` (deprecated since 9.5.0): use `saturating_add_nanos`.
### Added
- `xml_chars::{XmlWriter, new_writer, write_declaration, start_tag, open_element, empty_element, close_element, write_text, text_element, finish_document}`: the indenting quick-xml writer plumbing `transmux` and `dvb-mabr` each carried a copy of.
- `xml_chars::{XmlLimits, XmlLimit, LimitExceeded, XmlBudget}` and the `MAX_XML_*` defaults: the shared hostile-input bounds (size, depth, element count, attribute size and count) for the `quick-xml` pull parsers; `dash-runtime` and `transmux` use the same ceilings (#1708).
- `error` module: the common failure kinds defined once as `Copy` structs that a crate's own error enum wraps with `#[error(transparent)] Kind(#[from] broadcast_common::error::Kind)`: `BufferTooShort`, `OutputBufferTooSmall`, `FieldOverflow` (moved from `len`, which re-exports them, so no path changes), plus new `CrcMismatch { what, computed, expected }`, `InvalidSync { what, expected, found }`, `ReservedBits { field, expected, found }`, `InvalidValue { field, value, reason }`, `InvalidField { field, reason }`, `UnsupportedVersion { what, found }`, `LengthMismatch { what, declared, actual }` (shared-errors E0).
- `timescale::{MICROS_PER_SECOND, to_micros, from_micros}`: tick/microsecond conversion with an explicit `Rounding`, replacing the private `ticks_to_us` / `us_to_ticks_ceil` wrappers in `broadcast-client`, `multimux`, `dash-runtime` (c6 F7).
- `len::{BufferTooShort, OutputBufferTooSmall, need_in, need_out}`: the shared parse-side and serialize-side length pre-checks, returning structs identical to the `BufferTooShort { need, have, what }` / `OutputBufferTooSmall { need, have }` error variants so each crate maps them with one `From` impl (c3 S1).
- `timescale::Rounding::Ceil` and `timescale::cmp_ticks` (exact cross-timescale comparison, 0 counts as 1) for the call sites that still rescaled or compared ticks by hand (c3 L1).
- `xml_chars::{TagAttribute, read_attributes, read_attributes_checked, read_event, message_at}`: the start-tag attribute loop (xmlns skipping, normalization, `Char` validation, namespace resolution) and the event-read / error-position helpers that `dvb-mabr`, `ttml-subtitle` and `dash-runtime` each carried a copy of (c2 H8).
- `timescale` module: `rescale`, `rescale_i64`, `rescale_u64` with an explicit `Rounding` (`Floor`, `Nearest`, `TowardZero`), saturating arithmetic and one zero-timescale rule (0 counts as 1); replaces about fifteen divergent private copies in `transmux`, `multimux`, `dash-runtime` and `broadcast-client` (c2 H6).
- `erased::declare_object_trait!`: the type-erased registry object trait, blanket impl, `downcast_ref`/`is` helpers and `serialize_erased` shared by the `dvb-si` and `dvb-t2mi` registries; the `serde` feature now owns the `erased-serde` dependency (c2 H1).
- `xml` feature (implies `std`, pulls `quick-xml`) and `xml_chars` module: `is_xml_char`, `char_data`, `namespace_of`, `BAD_CHAR` - the XML 1.0 character-data core previously copied into four crates (dedupe D5).
- `Demand::saturated_if(bool)`: `Demand::saturated()` when full, else the default (dedupe C3).

### Changed
- `Stage::next_deadline`, `Stage::on_deadline` and `Stage::demand` have default bodies (no deadline, nothing to do, `Demand::default()`), so a stage that only reacts to `feed`/`finish` omits them; the trivial overrides in `transmux` are gone (c3 d:G1).

## [10.0.0] - 2026-10-17
### Documentation
- README rewritten to the workspace crate-README standard: what the crate does and does not do, a standards table (edition, scope, status), feature flags, a doctested quick start, the implemented API surface, design notes and related crates. Where the crate has a library target the crate-root docs are now `include_str!("../README.md")`, so docs.rs and crates.io show the same text.

### Fixed (BREAKING-class behaviour, adversarial review of #1268)
- `time`: the MJD to calendar conversion (`decode_mjd_bcd`, `encode_mjd_bcd`, `mjd_to_ymd`, `ymd_to_mjd`, the chrono wrappers) is now integer proleptic-Gregorian arithmetic valid over the whole v1.20.1 range (MJD 32768 ..= 98303, 1948-08-05 ..= 2128-01-09). It still used the EN 300 468 Annex C closed-form formula, which that Annex's NOTE 2 limits to 1900-03-01 ..= 2100-02-28: wire values `0x5840 ..= 0x7FFF` decoded one day early (`58 40` gave the non-existent 2100-02-29 instead of 2100-03-01, `7F FF` gave 2128-01-08), and the encoder accepted 2100-02-29. Tests walk every 16-bit wire value in MJD order (consecutive-day check + byte-exact round trip) and pin 2000-02-29, 2038-04-22/23, 2100-02-28/03-01 and 2128-01-09. The `libm` dependency is dropped (no `floor` any more).

### Changed (BREAKING, #1222)
- `time`: the DVB 16-bit MJD field follows the EN 300 468 v1.20.1 2038 wrap rule (msb 0 => MJD = 0x10000 + field). `decode_mjd_bcd`/`mjd_to_ymd`/`decode_mjd_bcd_utc` and their encoders now cover 1948-08-05 ..= 2128-01-09; earlier dates no longer encode/decode.

### Added
- `len::fit_mask(value, mask, field)`: checked replacement for the `(value & MASK)` idiom in serializers; returns `FieldOverflow` when a set bit lies outside `mask` (#1197).
- `clock33`: the 27 MHz PCR clock in one place - `PTS_HZ`, `PCR_HZ`, `PCR_EXT_MODULUS`, `PCR_WRAP_27MHZ` (`2^33 * 300`), `pcr_from_parts` / `pcr_split` (`base * 300 + extension`), `pcr_forward_distance` and `pcr_signed_distance` (the modular PCR delta; `wrapping_sub(..) % PCR_WRAP_27MHZ` is wrong across a wrap because the modulus is not a power of two). Replaces five hand-rolled copies in `dvb-conformance`, `media-doctor`, `compliance-probe`, `dvb-tools`, `ts-fix` and the `base * 300 + ext` arithmetic of `mpeg-ts` `Pcr`, `mpeg-pes` `Escr`, `mpeg-ps` `Scr` (#1206).
- `clock33::{Marked, MARKERS_ALL_SET, unpack_marked, pack_marked, pack_marked_with}`: the 5-byte marker-bit timestamp field (`prefix(4) ts[32:30](3) 1 ts[29:15](15) 1 ts[14:0](15) 1` - PES PTS/DTS, the seamless-splice `DTS_next_AU`, ST 2038 PTS) in one place, decoded without failing so each caller keeps its own prefix/marker validation and error type. Pinned by a REAL capture PTS field (`29 FD 91 D2 29` = 5 358 512 404, decoded independently) plus every boundary / marker combination (#1208).
- `parity` module: `has_odd_parity`, `set_odd_parity`, `strip_parity` - the odd-parity protected byte shared by CEA-608 line-21 data and EBU Teletext `txt_data_block` bytes (ETSI EN 300 706 section 8.1), detect-only by design. Replaces four hand-rolled copies in `timed-metadata`, `cc-data` and `caption-convert` (#1212).

### Removed (BREAKING)
- `Serialize::to_bytes()`, the default method that panicked when `serialize_into` failed, is removed (umbrella #1143 / T15). `Serialize::try_to_bytes() -> Result<Vec<u8>, Self::Error>` is the only allocate-and-serialize entry point; production code propagates the error, tests use `.try_to_bytes().unwrap()`. No infallible replacement is provided (no `Infallible` marker): a panic-free default cannot be offered for a trait whose implementers may fail. Guarded by `tests/no_panicking_to_bytes_guard.rs`. Inherent `to_bytes` methods on concrete types (fixed-size arrays, `Result`-returning ones) are unaffected. Major bump of `broadcast-common`; every dependent crate's `broadcast-common` caret moves with it.

### Fixed
- `time::encode_mjd_bcd` rejects calendar-impossible days (31 Feb, 31 Apr, 29 Feb in a non-leap year): they used to encode silently as a later day that decode would not return (audit r01-W16, #1073).
### Added
- `Timestamp::saturating_add_nanos`; `checked_add_nanos` (which always saturated, never checked) is deprecated in its favour (audit r01-O8).

### Changed
- Docs only: crate-level "Reserved-bit and trailing-byte policy" section stating the workspace rule (tolerant parse, spec-value serialize, preserve-on-parse exceptions, explicit reserved writes) (#1139).
- Docs only: `Serialize::to_bytes` no longer claims it can fail only for hand-constructed values; it can also fail for values a lenient decoder assembled from damaged wire data (transmux #1171). Use `try_to_bytes` for anything derived from untrusted input.

## [9.4.0] - 2026-10-05
### Added
- **`seq`** — `SeqSpace`: wrap-safe modular sequence-number arithmetic (`add`/`diff`/`lt`/`leq`/`gt`/`geq`/`in_closed_range`) over a `bits`-wide space, the one algorithm behind `rist-runtime` (16-bit) and `srt-runtime` (31-bit) `arq::seq` (audit r08-RIST-O1, #1141).
- **`pusi::PusiAccumulator`** (+ `DEFAULT_MAX_UNIT_SIZE`, 16 MiB) — the one PUSI-delimited unit-accumulation rule (ISO/IEC 13818-1 §2.4.3.2: ignore payload before the first PUSI, a PUSI closes the in-progress unit, a capped unit is discarded until the next PUSI), shared by `mpeg-pes::PesAssembler` and `mpeg-ts::PusiReassembler` instead of two diverged copies (audit r01-W13, #1074).
- **`len`** — `FieldOverflow` + the `fit_bits`/`fit_u8`/`fit_u16`/`fit_u24`/
  `fit_u32` helpers, for serializers to reject, not truncate, oversized
  length/count fields: the comparison happens before any narrowing, so a
  value an `as u16` would silently wrap (e.g. 65 540 → 4) is returned as a
  `FieldOverflow { field, value, max }` the caller maps into its own error
  type instead of emitting a corrupt frame; see #1129.
- **`Serialize::try_to_bytes`** — allocates and serializes like `to_bytes`
  but returns the serializer's error instead of panicking, truncating to the
  byte count actually written; prefer it for hand-built values that can
  violate a wire constraint (#1143).
- **`clock33::{add, add_signed, signed_distance}`** — modular arithmetic on
  the 33-bit PTS/DTS clock: `(a + b) mod 2^33` (e.g. SCTE-35 `pts_time` +
  `pts_adjustment`), a signed-delta variant always landing in `[0, 2^33)`,
  and the shortest signed distance between two samples in `(-2^32, 2^32]`;
  inputs at or above the modulus are reduced first (#1137).

### Fixed
- **`time::encode_mjd_bcd`** — now rejects `hour > 23` / `minute > 59` /
  `second > 59` (matching the ranges `decode_mjd_bcd` enforces); previously
  it only bottomed out at `to_bcd_byte`'s `<= 99` check, so it could encode
  a value `decode_mjd_bcd` then refused to decode back (#1073).
- **`time`** — the MJD↔calendar conversion algorithm (EN 300 468 Annex C)
  existed as two independent hand-copies (the dependency-free `_nogate`
  helpers and the `chrono`-gated public functions); both now share one
  `mjd_to_ymd_core`/`ymd_to_mjd_core` implementation so the two can no
  longer silently drift apart (#1073).
- **`ts_dup::is_legal_duplicate_pair`** — the PCR exemption now requires
  `adaptation_field_length >= 7` (flags byte + 6-byte PCR), not just that
  the packet buffer is long enough; a packet whose adaptation field claims
  `PCR_flag` but declares too little length no longer has trailing payload
  bytes wrongly treated as the exempt PCR field (#1073).

### Changed
- `hex::hex_encode` now delegates to the `hex` crate (`no_std` + `alloc`); output and signature unchanged. No API change.

## [9.3.0] - 2026-08-11

### Added
- **`ts_dup`** — the ITU-T H.222.0 (08/2023) / ISO/IEC 13818-1 §2.4.3.3
  "legal duplicate transport-stream-packet" check: `is_legal_duplicate_pair`
  (byte-for-byte identity between two raw TS packets, with the 6-byte PCR
  field the sole exception, and `adaptation_field_control` required to be
  `01`/`11`) and `check_duplicate` (folds in the spec's "two, and only two
  consecutive" cardinality rule via a caller-tracked `dup_already_used`
  flag, returning a `DuplicateVerdict`). Consolidates three independent,
  disagreeing hand-rolled copies of this rule: `dvb-conformance`'s
  `canonical_packet_for_dup_check` (fixed for property 1 only in #956),
  `media-doctor`'s `cc_anomaly` (payload-only comparison — too lenient on
  property 1, and never enforced property 3 at all), and `ts-fix`'s test
  and production duplicate-detection hashes. `no_std`, no allocation.
- **`clock33`** — generic 33-bit wrapping-clock helpers: `unwrap_delta`
  (bidirectional wrap-corrected unroll of a repeating 90 kHz counter into an
  ever-growing accumulator) and `wrapping_forward_distance` (stateless
  modular forward-distance for a wrap-vs-past comparison), plus the
  `WRAP_33BIT`/`WRAP_33BIT_HALF` constants. Consolidates four independent
  hand-rolled copies of this math (`timed-metadata::Timeline`,
  `transmux::ts_demux`, `media-doctor::pts_check`,
  `compliance-probe::scte35`) into one owner — a duplication-audit finding.
  `transmux` cannot depend on `timed-metadata` (a signalling-conversion
  crate several layers up the stack) without an inverted, heavy edge, so the
  primitive lives here instead, in the crate every one of the four already
  depends on. Also fixes a latent correctness gap the consolidation
  surfaced: `timed-metadata`'s previous forward-only epoch counter
  misclassified a small backward reorder that straddles the wrap origin as
  a huge forward jump; `unwrap_delta`'s bidirectional correction (already
  used by `transmux`) gets this right.

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
## [9.2.0] - 2026-08-02

### Added
- **`cenc::CencScheme`** — the Common Encryption scheme identity
  (`schm.scheme_type`, ISO/IEC 23001-7 §4: `cenc` / `cbcs`), with `name()`,
  `to_four_cc()`, `from_four_cc()`, `Display`, and the `SCHEME_CENC` /
  `SCHEME_CBCS` four-CC constants. Re-exported at the crate root as
  `broadcast_common::CencScheme`.

  It moved here from `transmux::cenc` (issue #878) because two sibling crates
  now need it and cannot share it any other way: `transmux` (which owns the
  ISOBMFF `schm`/`tenc`/`senc` boxes that carry it) and `broadcast-hls` (which
  renders the HLS `#EXT-X-KEY` tag from it). CENC is *Common* Encryption — a
  container-independent identity — so it belongs below both, alongside the
  `Encrypt`/`Decrypt` traits it parameterises. Issue #564 had already
  consolidated three copies into one; this preserves that across the crate
  split instead of reintroducing a second definition.
- **`hex::hex_encode`** — lowercase hex encoding of a byte slice, shared by
  every wire format here that renders an opaque byte field as text (HLS
  `KEYID=0x…`, SDP `fmtp`, Smooth `CodecPrivateData`). Moved from
  `transmux::rtp`, which now re-exports it. Only the *encoder* is shared;
  decoders stay with their callers, each reporting through its own error type.
- **`serde` feature** (off by default) — derives `serde::Serialize` on the
  shared spec types (currently `CencScheme`). Pulls no dependency unless
  enabled.

Both additions are purely additive — no existing item changed — so every
`broadcast-common = "9"` consumer is unaffected. Crates using the new items
floor at `9.2`.

## [9.1.0] - 2026-07-30

Lockstep release with dvb-conformance 9.1.0; no functional changes.

### Added
- `tests/label_coverage.rs` drift guard (issue #806).
- `tests/workspace_drift_guard_coverage.rs`: a workspace-level guard asserting
  every library crate carries both the `label_coverage.rs` and
  `non_exhaustive_coverage.rs` drift guards (or a recorded exemption), so a
  newly added crate cannot silently skip either convention (issue #806).
  No public API or behaviour change.

## [9.0.0] - 2026-07-27
### Changed (Breaking)
- **`Encrypt::encrypt` now takes `&mut self`, not `&self`.** Needed so a
  stateful implementor (e.g. `transmux`'s `CencEncryptor`) can own a running
  per-key IV counter and advance it across calls instead of restarting it
  every time — the fix for a duplicate-IV/two-time-pad defect (see
  `transmux` 0.20.0's CHANGELOG for the full incident). **Any external
  `impl Encrypt` must change its `encrypt` method signature from
  `fn encrypt(&self, …)` to `fn encrypt(&mut self, …)`; any caller holding
  `&dyn Encrypt` (or generic `E: Encrypt`) must obtain/hold a mutable
  reference/binding instead of a shared one.** This is why the lockstep six
  move to 9.0.0 rather than the 8.7.0 this change first landed under
  (never published — crates.io was still at 8.6.0 when this was corrected).
  Retitled from the unpublished `[8.7.0]` entry below; its `Added` content
  is preserved as-is.

### Added
- `stage` module: the `Stage` incremental-drive trait (`feed`/`poll`/`finish`/
  `next_deadline`/`on_deadline`/`demand`) unifying the drive shape of every
  streaming stage in the workspace, plus its supporting types —
  `Timestamp` (a `no_std`-safe monotonic-nanosecond newtype standing in for
  `std::time::Instant`, with saturating arithmetic and a `std`-only
  `from_instant` convenience), `Demand` (an advisory backpressure hint), and
  `type In<'a>` (the associated input type, added in step 2 to support borrowed
  packet arrays without lifetime explosion across demux variants).
  Media-plane migration step 1 (additive, zero cascade to the ~30 workspace
  dependents pinned on `version = "8"`).

### Changed
- `mux` module docs: scope `Package`/`Unpackage`/`Encrypt`/`Decrypt` explicitly
  as the *batch / whole-file* container-mux contract, distinct from `stage`'s
  new *incremental* contract. Documentation only, no behaviour change.

## [8.5.0] - 2026-07-21
### Changed
- Lockstep minor release riding the `mpeg-ts` 0.3.0 compatibility cycle
  (issue #663). No functional or API change to `broadcast-common`.

## [8.4.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.

## [8.3.0] - 2026-07-03
### Changed
- Lockstep release with the DVB core crates; no functional changes to `broadcast-common`.

## [8.2.1] — 2026-07-02

### Documentation
- Document the `mux` container-mux traits (`Unpackage`/`Package`/`Encrypt`/`Decrypt`)
  in the crate-root docs and README. The 8.2.0 release shipped the `mux` module
  but its published docs did not describe it; this fixes that on the next release.

## [8.2.0] — 2026-07-02

### Added
- `mux` module with four abstract container-mux traits: `Unpackage` / `Package`
  (demux ⇄ mux between a packaged container and an in-memory media IR) and
  `Decrypt` / `Encrypt` (in-place sample (un)protection). Each is generic over
  its input/output/media/config/key associated types plus `type Error`,
  mirroring the `Parse` / `Serialize` style; no concrete media or codec types
  appear here. Re-exported at the crate root.

## [8.1.0] — 2026-06-29

### Changed
- Renamed from `dvb-common` (same API, same content). `dvb-common` continues as a deprecated re-export shim.

## [8.0.0] — 2026-06-27

### Changed
- Lockstep major release; parity bump. No functional changes to this crate.

## [7.9.0] — 2026-06-22

### Changed

- Lockstep release; no functional changes to this crate.

## [7.8.0] — 2026-06-21

### Changed

- Lockstep release; no functional changes to this crate.

## [7.7.1] — 2026-06-21

### Changed
- Lockstep release; no functional changes to this crate.

## [7.7.0] — 2026-06-20

### Changed
- Lockstep release; no functional changes to this crate.

## [7.6.0] — 2026-06-20

### Changed
- Lockstep release; no functional changes to this crate.

## [7.5.0] — 2026-06-19

### Added
- `examples/`: `crc_and_bcd` (CRC-32/MPEG-2 + BCD coding) and
  `implement_parse_serialize` (implementing the symmetric `Parse`/`Serialize`
  contract for your own wire type).

## [7.4.0] — 2026-06-18

Lockstep release; no functional changes.

## [7.3.0] — 2026-06-17

### Changed
- Lockstep release; no functional changes to this crate.

## [7.2.0] — 2026-06-16

### Changed
- Lockstep release; no functional changes to this crate.

## [7.1.0] — 2026-06-15

### Changed
- Internal: byte-readers hardened with bounds-checked `split_first_chunk` /
  `split_last_chunk` / `first_chunk`, folding manual length checks into the read.
  No API or behaviour change (#207).

## [7.0.0] — 2026-06-14

**BREAKING (MSRV 1.75 → 1.81).**

### Added
- **no_std + alloc support** (#63). `#![no_std]` when the new default `std`
  feature is off; only `alloc` is required. `BitError` now impls
  `core::error::Error`. The MJD↔calendar codec uses `libm::floor` (bit-identical
  to `f64::floor`, which is std-only) so it is no_std. chrono is configured
  no_std+alloc (clock/std gated behind `std`).

### Changed
- MSRV is now **1.81** (for `core::error::Error`).

## [6.7.0] — 2026-06-14

### Added
- `impl_spec_display!` — exported declarative macro that generates a `Display`
  impl for a spec/field enum, delegating to its inherent `name()` and preserving
  the byte on `Reserved(u8)`-style arms as `"{name}(0x{:02X})"` (#204).

## [6.6.0] — 2026-06-14

### Added
- **`bits` module** — `BitReader` / `BitWriter`, an MSB-first (DVB/MPEG bit
  order) reader/writer for dense sub-byte wire fields. Reads/writes 0..=64 bits
  per call with `BufferTooShort`-style `BitError` context; the writer sets *and*
  clears each target bit (no pre-zeroing needed). Foundational for the
  EN 302 755 §7.2 L1 signalling parser (#54).
- Criterion benchmark suite (`benches/crc32.rs`) measuring `crc32_mpeg2::compute`
  throughput at 188 B / 4096 B / 65536 B payload sizes — dev-only, no API change (#62).

## [6.5.0] — 2026-06-13

### Added
- **`time::SECS_2000_EPOCH`** — Unix timestamp (946 684 800) of the T2-MI / DVB
  time-of-day epoch 2000-01-01T00:00:00 UTC (#47).
- **`time::decode_seconds_since_2000_utc()`** (feature `chrono`) — decodes a
  `seconds_since_2000` + subsecond-nanos pair + `utco` offset to a `DateTime<Utc>`.
- **`time::encode_seconds_since_2000_utc()`** (feature `chrono`) — inverse encoder.

## [6.4.0] — 2026-06-13

Version-lockstep release with the workspace (#158 spec-table drift-guards + spec-fidelity audit; dvb-si PMT section/last-section fields; dvb-bbframe DVB-S2 BUFSTAT ISSY decode). No changes to this crate.

## [6.3.0] — 2026-06-13

Version-lockstep release with the workspace (new `dvb-scte35` crate; dvb-si `TsResync` byte-stream resync helper). No changes to this crate.

## [6.2.0] — 2026-06-13

Version-lockstep release with the workspace (new `dvb-tools` and
`dvb-conformance` crates; dvb-t2mi per-PLP inner-TS filter). No changes to this
crate.

## [6.1.0] — 2026-06-12

Version-lockstep release with the workspace (dvb-si SI output half + correctness
pass + pre-release audit; dvb-bbframe chain conveniences). No changes to this crate.

## [6.0.0] — 2026-06-11

Lockstep major with the workspace (the dvb-si/dvb-t2mi "decode completeness"
release — typed enums for every spec-enumerated wire code). No changes to this
crate.

## [5.0.0] — 2026-06-11

Lockstep major across the workspace (the `dvb-si` 5.0 "type everything +
harden" release). One small breaking change to this crate.

### Changed
- **`crc32_mpeg2::TABLE` is now `pub(crate)`** (was `pub`). The 256-entry
  lookup table is an internal implementation detail; only `compute()` and
  `POLY` remain public. (Breaking only if you referenced the table directly.)

## [4.3.0] — 2026-06-10

Version-lockstep release with the workspace (dvb-si epg / resync /
adaptation-field+PCR, dvb-t2mi decoded timestamps, dvb-bbframe buffer-reusing
extractor); no changes to this crate.

## [4.2.0] — 2026-06-09

Version-lockstep release with the workspace (dvb-si DSM-CC `ModuleReassembler`
hardening, #42 / #43); no changes to this crate.

## [4.1.0] — 2026-06-09

### Added
- `bcd` module — binary-coded-decimal codec (`from_bcd_byte` / `to_bcd_byte`,
  `bcd_to_decimal` / `decimal_to_bcd`), dependency-free.
- `time` module — BCD `HHMMSS` duration codec (`decode_bcd_duration` /
  `encode_bcd_duration`, dependency-free) plus a MJD↔calendar UTC codec
  (`mjd_to_ymd` / `ymd_to_mjd`, `decode_mjd_bcd_utc` / `encode_mjd_bcd_utc`;
  EN 300 468 Annex C) behind a new optional **`chrono`** feature. The default
  build stays dependency-free. These de-dup the MJD/BCD logic previously copied
  in `dvb-si`.

## [4.0.0] — 2026-06-08

Version-lockstep release with the workspace (the `dvb-si` 4.0 section/table
split — `*Section` parsers and the new `collect` module); no changes to this
crate.

## [3.1.2] — 2026-06-07

Version-lockstep release with the workspace (dvb-si spanning-into-PUSI section fix); no changes to this crate.

## [3.1.1] — 2026-06-07

Version-lockstep release with the workspace (dvb-si `SectionReassembler`
concatenated-section fix); no changes to this crate.

All notable changes to the `broadcast_common` crate are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [3.1.0] — 2026-06-05

Lockstep release with the `dvb-si` 3.x line. The workspace-wide move to
Serialize-only serde does not affect this crate — its `Parse` / `Serialize`
traits are first-party (not serde) and it never carried any serde `Deserialize`.
The `yoke` feature added downstream needs nothing here: `broadcast-common` exposes no
borrowing view types (only the `Parse<'a>` trait). No functional changes.

## [2.1.0] — 2026-06-05

Version-lockstep release with the workspace (Any* `name()` additions in
dvb-si / dvb-t2mi); no functional changes.

## [2.0.0] — 2026-06-05

Version-lockstep release with the workspace (dvb-si 2.0 typed client API);
no functional changes.

## [1.1.0] — 2026-06-04

Version-lockstep release with the workspace (dvb-si: complete EN 300 468
Table 12 descriptor coverage); no functional changes.

## [1.0.1] — 2026-06-04

Version-lockstep release with the workspace (dvb-si README overhaul);
no code changes.

## [1.0.0] — 2026-06-04

Initial release. Shared `Parse<'a>` / `Serialize` traits and `crc32_mpeg2`
(CRC-32 per ETSI EN 300 468 Annex C / ETSI TS 102 773 Annex A) used by the
`dvb_si`, `dvb_t2mi`, and `dvb_bbframe` family. Zero runtime dependencies.
