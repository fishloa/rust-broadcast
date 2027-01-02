# API conventions

Binding for every public API in the workspace. New code follows them; a lane that settles a new convention adds it here in the same PR.

## Time

- Wall-clock instant: `jiff::Timestamp`. No chrono.
- Monotonic "now" in sans-IO engines: `broadcast_core::stage::Instant` (nanoseconds; every constructor and accessor names its unit), passed by the caller; engines never read a clock. An engine that keeps its own microsecond clock rounds a deadline up to the whole microsecond, so a timer never fires before it.
- Spans and timeouts: `std::time::Duration`; all timeouts through `broadcast_net::timeouts::Timeouts`. No `*_ms`/`*_us` integers in public signatures or config.
- Deadlines are `Instant::checked_add(Duration)`; `None` means the timer never fires; never `saturating_add` a deadline (`saturating_*` only clamps a "now" reading).
- A sans-IO engine's clock argument is a `broadcast_core::stage::Instant` (never a `now_us`/`now_ms` integer, never a `Duration` since an origin), including `buffering-runtime`, whose C-ABI event records carry spans while its clock inputs carry instants. An engine that keeps a microsecond clock inside converts at its public boundary (`Instant::as_micros` in, `Instant::from_micros` out). Wire-unit fields that mirror a specification (an SRT ACK's RTT in microseconds, a Smooth `d` in timescale ticks) and a replay log's microsecond columns keep their stated unit.
- Media time: a timestamp travels with its timescale; zero timescale is an error. 33-bit PTS/DTS and 27 MHz PCR arithmetic only via `broadcast_common::clock33`; any other counter wrap (16-bit RTP sequence numbers, 32-bit RTP/FLV timestamps) only via `broadcast_common::modular`.

## Types

- No raw bytes or bare integers for structured data: `Pid`, track/stream ids, sequence numbers use their types; constructors check ranges and never silently mask. A track is `broadcast_core::ids::TrackId` in every crate.
- Byte ranges: an absolute range of the input is `broadcast_core::range::ByteRange` (its end is checked); an HTTP `Range` header is rendered from it by `broadcast_net::range::range_header`, which refuses an empty range; never `(u64, u64)`.
- URLs as `url::Url`; HTTP method/headers as `http` types.
- Units of one quantity are the same across crates.

## Engine verbs

One name per job across `hls-runtime`, `dash-runtime`, `smooth-runtime`, `rtsp-runtime`, `rtmp-runtime`, `srt-runtime`, `webrtc-runtime` and `broadcast-client`, as `Stage` names them:

- Deadline query: `next_deadline(&self) -> Option<Instant>` (`None`: nothing is waiting). Deadline input: `on_deadline(now)`. Not `next_wake`, `poll_timeout`, `handle_timeout`, `next_timeout` or a `_us` integer. `hls-runtime`'s `next_wait` is the queued wait as a `Duration`, a different job, and stays.
- Event inputs take the clock **last**: `on_data(conn, bytes, now)`, `on_mpd(bytes, now)`, `on_failure(id, failure, now)`, `select_variant(index, now)`. The clock is never the first argument of an input. A query (`utc_at(now)`, `poll(now)`) has one argument and is unaffected.
- Failure input: `on_failure` for the engine's main fetch; `on_<kind>_failure` where a kind has its own bookkeeping or verdict (`on_mpd_failure`, `on_utc_failure`, `on_key_failure`). `on_abandoned` ends a fetch's bookkeeping without counting a failure; `on_closed` / `on_eof` report a transport ending.
- Output drain: one item at a time is `poll` (an action for the host to perform), `next_output` (a media or manifest output) or `next_event` (a status event); a whole queue at once is `take_*` (`take_sent`, `take_damage`). `poll_event` stays the name of `transmux`'s demux stages, which are `Stage`s.

One type per concept:

- A resolved byte range, of the input or of an HTTP resource, is `broadcast_core::range::ByteRange` (it may be empty; a site that needs a non-empty range returns a typed error for the empty one). `broadcast_hls::SubRange` (`<n>[@<o>]`, the offset optional) and `broadcast_dash::ByteRangeSpec` (`first-last`, open-ended allowed) are manifest grammars it cannot hold; `ByteRangeSpec` resolves at the parser edge through `broadcast_net::range_conv::byte_range_from_spec`, an HLS `SubRange` inside `hls-runtime` (it owns the omitted-offset continuation), and neither is used by an engine beyond that.
- `media_plane::ingress::SessionId` is a numeric ingest session; `rtsp_runtime::SessionId` is the RTSP `Session` protocol token. They are different concepts and are not merged; no consumer imports both unqualified.
- A newtype over a wire number or byte string keeps its field private and has `new` (or the type's existing named constructor) and `get`; key material (`dvb_csa::ControlWord`) has a constructor and no accessor and prints no bytes in `Debug`.

## Wire formats

- The symmetric `Parse<'a>` / `ParsePrefix<'a>` / `ParseWith<'a>` / `Serialize` contract, the streaming `Stage` contract and its `Instant`, the shared error kinds (and `WireError`, all of them as one enum), the checked field-width helpers, the bit I/O, the wire field I/O, the media `timescale`, the decimal `units`, the typed reserved-bit fields and the CENC scheme identity live in `broadcast_core` (the frozen floor, versioned apart from the DVB lockstep). A wire crate implements them from there; it depends on `broadcast-common` only for the codec, clock, modular-arithmetic and XML pieces, which sit above the contract.
- **`Parse` or `ParseWith`, never both for the limit.** A type implements `Parse` when its work and allocation are bounded by `bytes.len()` and its recursion depth is fixed by the format. A type whose work, nesting or allocation the caller must bound implements `ParseWith<'a>` (`type Limits`, `fn parse_with(bytes, &Self::Limits)`) and not `Parse`; the limits are a `*Limits` value the caller builds (its preset and `with_*` setters) and passes by reference. A library never derives a limit from the slice length or a constant to give such a type a `Parse` impl, and a function that has no limits value takes one from its caller, up to an application crate or a test. The context a dispatcher needs (a `TableRegistry`) travels the same way. Text formats read from a `&str` keep an inherent `parse(xml, XmlLimits)`; the trait is over `&[u8]`. `Serialize::serialize_append` extends a `Vec<u8>` and leaves it unchanged on error.
- **`Parse` or `ParseWith`, never both for the limit.** A type implements `Parse` when its work and allocation are bounded by `bytes.len()` and its recursion depth is fixed by the format. A type whose work, nesting or allocation the caller must bound implements `ParseWith<'a>` (`type Limits`, `fn parse_with(bytes, &Self::Limits)`) and not `Parse`; the limits are a `*Limits` value the caller builds (its preset and `with_*` setters) and passes by reference. A library never derives a limit from the slice length or a constant to give such a type a `Parse` impl, and a function that has no limits value takes one from its caller, up to an application crate or a test. The context a dispatcher needs (a `TableRegistry`) travels the same way. Text formats read from a `&str` keep an inherent `parse(xml, XmlLimits)`; the trait is over `&[u8]`. `Serialize::serialize_append` extends a `Vec<u8>` and leaves it unchanged on error.
- Every wire read and write is checked: `broadcast_core::wire::Reader` (a cursor: big-endian, little-endian, signed and 24/48-bit forms), `Writer` (the output cursor) and `field::<N>` (a fixed array at an offset). A short input is a `BufferTooShort` naming the field, a short output an `OutputBufferTooSmall`. No new code calls the panicking `wire::*_at` readers; they are removed crate by crate.
- A bit-field crate converts a `BitError` through `BitError::into_error()` (lossless: a read past the end is `BufferTooShort`, a write past the end `OutputBufferTooSmall`) and writes named fields with `BitWriter::write_field` / `BitBuf::write_field`, never through a local mapping.
- A shared error kind is built with its `const fn new` (the kinds are `#[non_exhaustive]`), matched with `..`, and never carries owned data. A crate error wraps either the leaf kinds (`#[error(transparent)] Kind(#[from] Kind)`, the usual form) or `WireError`, never both, so one failure has one arm.
- `Stage::on_deadline` returns the stage's error like `feed`; `Demand::At { offset, len }` binds the driver, every other `Demand` is advisory.

## Construction

- **Adding a field never breaks a caller.** Every public struct a caller builds is `#[non_exhaustive]`, and a field added later takes its value from the type's preset or documented default. A caller never writes a struct literal for one of these types and never calls a constructor that takes policy values positionally, so neither form can break when the type grows.
- Config: a `#[non_exhaustive]` struct built with `new(required..)` and `with_*` setters, where `new` takes only the identity values a configuration cannot exist without (a URL, an address, a key, a path, a trunk). Identity never has a default. `Default` only where no field is a limit, a timing or a bound. A configuration with no identity is built from its `for_profile` preset.
- **Every limit is the caller's, through a preset.** A hostile-input cap (bytes, counts, depth), a buffering hold and a timing are chosen by the caller: the caller starts from `for_profile(Profile)`, the deployment class's preset whose every value is a documented constant, and changes any value with its `with_*` setter. A `*Limits` type in a library crate has no `Default` and no field uses `Option` to mean "unlimited". A cap on one element (a sample, a box, a nesting depth) describes what real files need and is the same on every profile; a cap on how many things are held at once is a memory budget and grows with the profile; a protocol or hardware timing is the same on every profile, and a type whose numbers do not depend on the deployment class has one named preset instead (`TransportBounds::en50221_host`). Exceeding a limit is `broadcast_core::error::LimitExceeded` (checked with `len::check_limit` before anything is allocated). The application crates (`multimux`, the CLIs in `transmux::cli`, `media-doctor`'s CLI, `dvb-tools`, `ts-fix`, `demo`) keep their own documented numbers and pass them in.
- The rule is enforced by the `no_library_limits` guard family in `workspace-guards`: in a library crate's non-test source it rejects a `Default` for a `*Limits`/`*Bounds`/`*Timings`/`*Tuning`/`*Budget` type (or for a `*Config`/`*Policy`/`*Options` that fills in a number), a `DEFAULT_*`/`MAX_*`/`*_LIMIT`/`*_CAP`/`*_TIMEOUT*`/`*_INTERVAL*`/`*_RETRIES` constant whose doc cites no specification, `usize::MAX`/`u64::MAX`/`u32::MAX` used as a value, an `Option` limit field, a `Duration::from_*(<literal>)` or `unwrap_or(<literal>)` outside a cited constant, a `*Limits`/`*Timings`/`*Bounds` struct with a public field and no `#[non_exhaustive]`, and a named `Profile` variant (library code passes the caller's profile through; a per-profile preset constant `*_EMBEDDED`/`*_DEVICE`/`*_SERVER`/`*_HEADEND` may start from that same profile's preset of another type). A protocol-derived value carries the specification citation in its own doc comment; a number the library cannot justify that way becomes a documented preset constant or the caller's. A genuine exception is an exact-line, reasoned entry in `no_library_limits_data.rs`; the list only shrinks and a stale entry fails.
- The caller's numbers travel in value structs named `*Limits` (hostile-input caps), `*Timings` (durations) and `*Bounds` (buffering holds): public fields, `#[non_exhaustive]`, a `const fn for_profile` (or one named preset) and a `const fn with_*` per field, passed to `new` (`RemuxLimits`, `PsLimits`, `InterleaveLimits`, `SessionLimits`/`SessionTimings`, `RtspLimits`, `DigestLimits`, `XmlLimits`). A type that applies another type's bounds holds that type as one field (`broadcast_dash::limits::Limits::xml`, `RemuxLimits::si_mux`) rather than copying its fields, so a bound the inner type gains reaches it with the caller's profile. Examples, READMEs and doc snippets spell their own values with `with_*` and never call a `test_harness` or `test_fixtures` helper for them; tests may.
- One constructor per role (client/server/listener) taking that config.
- One shared type per concept across crates (timeouts, backoff, UDP options).
- A caller-owned stage inserted into an existing assembly is a **per-call parameter**, not a builder field (`Repackage::run_transformed(fmp4, transform)`, `cli::run_seekable_with(reader, container, total_len, opts, emit, transform, hold_limit)`), so the configured driver keeps `Clone` and one instance serves several inputs. The bound on what the stage may hold is the caller's (`*_limit`), never a library-chosen number.

## Best-effort reading

- A reader parses as well as it can and continues. It skips broken metadata and broken frames, and
  refuses only when what is missing makes playback impossible. **A silent skip is a defect**: whenever
  the reader leaves content out, alters it, resynchronises past it, truncates, repairs a timeline or
  drops a track, it publishes a `broadcast_core::damage::Damage`.
- The report is plain data: `DamageKind` (what happened to the content, not which box), `Severity`
  (`Informational`/`Degraded`; a fatal failure is an error, never a report), `DamageLocation` (the input
  byte range, the track, the media time range in a stated timescale and the unit ordinal — each only when
  the reader observed it), `what` (the structure in the format's own terms, plus a four-character code for
  box formats), `cause` (a `broadcast_core::error::WireError` where a shared kind applies) and
  `recoverable_bytes` (whether the skipped bytes are still available verbatim).
- The channel is the reader's existing output enum, which gains one variant carrying the `Damage`
  (`DemuxEvent::Damage`, `SessionEvent::Damage`, `Event::Damage`). No callback is stored in a reader.
- The caller decides what a report means: `DamagePolicy` maps each `Severity` (and optionally each
  `DamageKind`) to `Disposition::Report` (the default for everything) or `Disposition::Fail`. A reader
  calls `DamagePolicy::admit(damage)`: `Ok(damage)` publishes it and continues, `Err(DamageError)` stops
  with the same report inside the error. There is no silent setting.
- A crate that keeps its own report enum must convert it into `broadcast_core::damage::Damage` (an
  `impl From` into `Damage` or `DamageKind`); the `damage_report` workspace guard fails otherwise.
- **Best effort is the reader's default, never an opt-in.** A reader that has a strict mode defaults to
  the tolerant one; a caller that validates (a conformance checker, `media-doctor`) asks for strictness
  explicitly. A caller-supplied hostile-input cap binds in both modes — a limit hit is an error, not a
  report — and a limit is always the caller's number, never a policy the library picks.
- **Validator findings are not damage.** A conformance finding (`media-doctor`'s report, `dvb-conformance`'s
  TR 101 290 indicators, a strict-mode brand finding) states that the input breaks a rule; `Damage` states
  that a reader left content out or altered it. A validator keeps its own finding type and does not convert
  it into `Damage`.
- Every crate that publishes reports states, in its crate documentation (README or module docs), a
  short "what this session reports" list: what a reader reports and what it deliberately leaves an
  error, with the reason. The list is the crate's contract, so a later change that silences a skip is
  a change to that list, not a local decision. `broadcast-core`'s `damage` module states the shared
  vocabulary; each reader states its own use of it.
- A loss a reader already announces in-band (a cursor's `Lagged { skipped }`, a notice that names the
  structure) is also available as a `Damage`, never *instead* of the in-band signal: the in-band item
  keeps its exact count and the report adds the severity, the location and the caller's policy. One
  loss is one report — a drop that a lower layer already reported is not reported again.

## Sources

- A layout, value or rule is taken from the **final published edition** of its specification (cite `private/specs-verified/...` and the clause). The named exceptions, each with its status recorded in `docs/STANDARDS.md`, are documents that are a draft or have no final edition and carry an owner-approved exception: RFC 8216bis (HLS) as a whole, WHEP (draft-ietf-wish-whep), SRT (draft-sharabayko-srt), WebVTT, and Opus in ISOBMFF (the Opus project's encapsulation document that defines `dOps` and the `Opus` sample entry). Opus and AV1 carriage in MPEG-2 TS rest only on drafts and are not excepted: they are refused. JPEG XL container boxes (ISO/IEC 18181-2, text not held) are a further owner-requested exception: the layouts rest on one project, libjxl (BSD-3-Clause), read and written by its own tools, with real files from `cjxl` 0.12.0; the evidence note and the module `isobmff::jxl` say so, and a box with one source and no real file (`jhgm`) stays untyped.
- Code first written from a draft stays, and is re-grounded on the final edition when it is obtained: the citation, the transcription and the tests move to the final text in one change, and a difference is a finding.
- A **de facto** layout (a widely written tag or box with no published specification) is supported when two independent sources agree and a real file carries it; the module documents that basis and no implementation's source code is named as the source (a tool may serve as an output oracle, a real file as evidence).
- Never encode a value from memory: no source is a gap, recorded as one.

## Errors

- Typed `thiserror` enums with context fields. No `String` errors, no `Box<dyn Error>` in public APIs.
- Callers decide on variants, never on message text.
- No panics reachable from input; no panicking twin beside a fallible function; constructors validate and return `Result`.

## Third-party types in a public API

A publishable crate's public API (signatures, public fields, trait bounds, associated types, error variant payloads, `pub use`) names no type from a third-party crate, because that crate's next breaking release would force a breaking release of ours and of every crate that re-exposes it. Pre-1.0 dependencies (`rtsp-types`, `sdp-types`, `quick-xml`, `headers`, `rustls`) are the worst. Wrap the type (`broadcast_common::sdp::SdpMedia`, `rtsp_runtime::{Method, StatusCode}`) or take a plain value (`jiff::Timestamp`, `&str`), and use the library inside; an error keeps the library's error as a `dyn Error` source or its message, never as a payload type. A crate also does not re-export a sibling's type (`pub use other_crate::X`): callers import it from the owner. A `pub use` of a sibling stays only as a documented facade, recorded in the guard table with its reason: `broadcast_client::rtsp_version` re-exports the RTSP version policy types of `rtsp_runtime::auto::version` unchanged, the RTSP source's view of the owner's API; `dash_runtime::mpd::urls::append_query` re-exports `broadcast_common::url::append_query` under its old path so existing callers keep working.

The exceptions, each with its reason, are the `GLOBAL_EXCEPTIONS` of `workspace-guards/tests/guards/foreign_types_data.rs`:

| crate | why it may appear |
|---|---|
| `std`, `core`, `alloc` | the language's own types |
| `serde` | `Serialize`/`Deserialize` behind the `serde` feature; 1.x |
| `bytes` | `Bytes` is the suite's one shared payload type (`transmux::Sample::data` and the rings built on it); 1.x |
| `jiff` | wall-clock instants and spans, as the Time section names; 1.x |
| `url` | `url::Url` and its parse error, as the Types section names; 2.x |
| `http` | `Method`, `StatusCode` and `HeaderMap`, as the Types section names; 1.x |
| `tokio` | the explicitly async adapter APIs are about tokio's types; 1.x |
| `thiserror` | a derive macro; its name never appears in a signature |

A per-crate entry in the same file is a reasoned exception for one dependency in one crate (an adapter whose purpose is the dependency, such as `dvb-stream`'s `futures_core::Stream`); the open ones name the audit item that removes them, and a stale entry fails the guard. `transmux` has a type-scoped one for `motion-imagery-metadata::St0601Packet` only: the owner-decided typed KLV read-out (`Sample::misb()`, #4266) is that packet borrowing the sample's bytes, with no rust-broadcast twin to wrap it; no other type from that crate is allowed in its public API. `rtsp-runtime` has some for `rustls::crypto::CryptoProvider`, `rustls::client::danger::ServerCertVerifier` and `rustls::Error` only: the hidden `tls_provider::{crypto_provider, platform_verifier}` are the workspace's one rustls provider (#5317) and one platform certificate check (#5370), shared with `multimux` and the tests.

## Surface


- Public enums/structs that can grow are `#[non_exhaustive]`; spec enums carry `name()` + `Display`, declared with `broadcast_core::spec_enum!` where the codes come from a table.
- A dispatch trait (`TableDef`, `ApduDef`, `CommandDef` and the like: constants that tie a type to a wire identity for a `declare_*!` list) is sealed with a `sealed::Sealed` supertrait unless an outside crate is meant to implement it. An outside crate is meant to when the crate ships a registry that takes the trait as its bound (`DescriptorDef` and `TableDef` through dvb-si's `DescriptorRegistry`/`TableRegistry`, `ExtensionBodyDef` through `ExtensionRegistry`, `PayloadDef` through dvb-t2mi's `PayloadRegistry`, `isobmff::BoxDef` through `BoxRegistry`); that trait stays open and its documentation says so, and a new item on it always has a default. `webrtc-runtime::Profile` is the model for a sealed one. A helper trait whose only users are inside the crate is `pub(crate)`.
- A library limit, count or window is a required value the caller supplies. "Retry forever" and "never pace" are named choices of an enum the caller picks a variant of (`RetryLimit::Forever`, `ReadAhead::Unlimited`, `TracksHold::Off`), never `None` and never a default.
- `pub` only what consumers need, and nothing that exists for a test (a test seam is crate-private and `#[cfg(test)]`); no re-export aliases for removed names (delete, don't deprecate).
- One implementation per job; a lint is suppressed only by `#[expect(lint, reason = "…")]` on one item, never at crate or module level, never `warnings`, `unused`, `dead_code` or a group; `deprecated` needs a tracking issue in the reason; `unsafe_code` is pinned with `SAFETY`.

## Source layout

- Group a file's items by concept, not by kind: one concept's constants, types and functions sit together.
- Within a group the order is constants, then types, then functions. A constant never follows the function that uses it.
- Tests come last in the file.

## Enforcement

Mechanical rules are `workspace-guards` families; each convention's guard lands with the lane that finishes its migration. The rest is checked in review ([CRATE-ACCEPTANCE.md](CRATE-ACCEPTANCE.md), [RELEASE-AUDIT.md](RELEASE-AUDIT.md) §3).
