//! Per-crate data for the `label` guard (#204): each crate's SKIP list verbatim
//! with its reasons, the matcher/scope variant it was already using, and its
//! pinned set of spec/field enums where it had one. Add a line for a new crate.

use crate::label::{Crate, Matcher, Scope};

/// Members with no `src/lib.rs` (pure binaries: `dvb-tools`) or no
/// public enums in `src/` (`dvb-stream`: async stream adapters + a stats struct;
/// `test-alloc`, `test-fixtures`: shared test helpers).
pub const EXEMPT: &[&str] = &[
    "dvb-tools",
    "dvb-stream",
    "isobmff-tokio",
    // A worked example of extending `isobmff` from outside: two private wire
    // types (a `udta` FullBox and a `meta` sample entry), no public enums.
    "examples/isobmff-private-format",
    "test-alloc",
    "test-fixtures",
    "test-harness",
    // tombstone: no code
    "tombstones/mp4-emsg",
    "tombstones/rtcp-packet",
    "tombstones/tshttp-runtime",
];

pub const TABLE: &[Crate] = &[
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // `atsc3-route` defines three public spec/field label enums — [`Codepoint`],
    // [`FormatId`], [`FragMode`] (all in `codepoint.rs`) — each carrying
    // `name()` + `impl_spec_display!`.
    //
    // `Error` is skipped (structured error, no spec label). `RouteFecPayloadId`
    // (`fec.rs`) is also skipped: it is a **dispatch enum** selecting between
    // two disjoint wire layouts by an out-of-band bit (the packet's LCT SPI),
    // not itself a spec/field token — the same category as the workspace's
    // `Any*` tag-dispatch enums. See its module doc comment for the full
    // rationale.
    //
    // Checked **per file**, not over the whole crate concatenated, so a future
    // module reusing a variant/enum name cannot let one module's
    // `impl_spec_display!` silently satisfy the check for a different enum of
    // the same name declared elsewhere.
    //
    // [`Codepoint`]: atsc3_route::Codepoint
    // [`FormatId`]: atsc3_route::FormatId
    // [`FragMode`]: atsc3_route::FragMode
    Crate {
        name: "atsc3-route",
        scope: Scope::PerFile,
        matcher: Matcher::Loose,
        skip: &["Error", "RouteFecPayloadId"],
        expected: Some(&["Codepoint", "FormatId", "FragMode"]),
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written
    // `Display` impl.
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display`
    // impl. A present `Display` delegates to an inherent `name()`, so this one
    // check transitively enforces the whole convention.
    //
    // Skip list:
    // - `Error` — error enum, not a spec/field label per the convention.
    // - `Credentials` — a data-carrying ADT (each variant holds distinct
    // caller-supplied secrets: username/password/token), not a spec-defined
    // field enum with a fixed label set. It has no wire "value" to render as a
    // short label — `Display`-ing it risks reads-like-it-shows-a-secret
    // confusion, so it deliberately has no `Display` impl at all.
    // - `AuthResult` — a binary pass/fail verification outcome (`Ok`/
    // `Unauthorized`), not a spec-defined wire field with its own label set.
    Crate {
        name: "broadcast-auth",
        scope: Scope::Crate,
        matcher: Matcher::Strict,
        skip: &[
            "Error",
            "Credentials",
            "AuthResult",
            "AuthDecision",
            "AuthEvent",
            "TrustedProxyFailure",
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display`
    // impl. A present `Display` delegates to an inherent `name()`, so this one
    // check transitively enforces the whole convention.
    //
    // Skip list:
    // - `Error` (`client::error`) — structured `thiserror` error, not a spec/
    // field label.
    // - `TokioError` (`client::tokio_client`) — same: a structured IO-adapter
    // error.
    // - `Output` (`client::output`) — a data-carrying ADT (`Init(Vec<u8>)`,
    // `Samples { track_id, samples }`, …); callers match the typed variant,
    // a static label would be lossy.
    // - `Action` (`client::action`) — data-carrying dispatch ADT (`FetchPlaylist
    // { url, blocking, skip }`, …), same reasoning as `Output`.
    // - `ResourceId` (`client::action`) — data-carrying identity ADT (`Part {
    // msn, part }`, …), not a fixed spec label set.
    // - `HlsRequest` (`server::engine`) — data-carrying dispatch ADT
    // (`Playlist { track_id, query }`, `Resource { name }`), same reasoning
    // as `Action`/`ResourceId` (plan step 4).
    // - `HlsBody` (`server::engine`) — data-carrying outcome ADT
    // (`Playlist(String)`, `Resource(Bytes)`), same reasoning as `Output`
    // (plan step 4).
    // - `HlsOriginBuildError` (`server::engine`) — structured `thiserror` error
    // (issue #873's `HlsOriginBuilder::build`), not a spec/field label.
    // - `HlsMasterError` (`server::engine`) — structured `thiserror` error
    // (`HlsOrigin::master_playlist`), not a spec/field label.
    Crate {
        name: "broadcast-client",
        scope: Scope::Crate,
        matcher: Matcher::Strict,
        skip: &[
            "Action",
            "Event",
            "Error",
            "AuthDecision",
            // `thiserror` error: `#[error]` text carries the host's reason.
            "TransportError",
            // The sans-IO MP4 range driver: `RangeError` is a structured error
            // and `RangeAction` is a data-carrying step ADT, not spec codes.
            "RangeError",
            "RangeAction",
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display`
    // impl. A present `Display` delegates to an inherent `name()`, so this one
    // check transitively enforces the whole convention (issue #806).
    //
    // Skip list:
    // SKIP is empty: both public enums (`BitError`, `ber::KlvError`) already
    // carry a hand-written `Display` impl (a structured error message), which
    // this guard's `has_impl` check recognizes directly.
    Crate {
        name: "broadcast-core",
        scope: Scope::Crate,
        matcher: Matcher::Strict,
        // `BitError` is a structured error (hand-written `Display`), not a
        // spec/field label; `WireError` is the enum of the shared
        // error kinds (hand-written `Display` delegating to each kind, no single static token per
        // variant). `stage::Demand` is a data-carrying request (an offset and
        // length, or a size hint), not a label. `CencScheme`, `Rounding`,
        // `DamageKind`, `Severity`, `Disposition` and `Profile` carry `name()` +
        // `impl_spec_display!`, so the set is pinned below.
        skip: &["BitError", "WireError", "Demand"],
        expected: Some(&[
            "CencScheme",
            "Rounding",
            "DamageKind",
            "Severity",
            "Disposition",
            "Profile",
        ]),
        min_enums: Some(6),
    },
    Crate {
        name: "broadcast-bitstream",
        scope: Scope::Crate,
        matcher: Matcher::Strict,
        // `Error` is a structured error. The NAL unit-type enums, `NalCodec`
        // and the coded-fact tables moved from `transmux`'s display module are
        // the spec labels, pinned. `AvcPicture` is a data-carrying
        // classification ADT (`Field(AvcFieldInfo)`), not a spec-token label;
        // nor is `SyncParse`, an audio-frame header walk's outcome, nor
        // `AnnexBConfig`, which holds one codec's configuration box.
        skip: &[
            "Error",
            "AvcPicture",
            "SyncParse",
            "PictureMessage",
            "AnnexBConfig",
            // Data-carrying DSI record sum: `ac4_presentation_v1_dsi()` vs
            // an opaque other-version body (Annex E §E.6.1), not a spec label.
            "Ac4DsiPresentation",
            // Data-carrying ADT: one substream's channel-coded, A-JOC or
            // object syntax (TS 103 190-2 §6.2.1.6), not a spec label.
            "Ac4SubstreamKind",
            // Data-carrying ADTs of the same TOC: which speakers or objects a
            // substream carries (§6.2.1.10, §6.2.1.11), a trim configuration
            // and a downmix path with its gain (§6.2.8), not spec labels.
            "Ac4BedObjectAssignment",
            "Ac4BedAssignment",
            "Ac4ObjectAssignment",
            "Ac4TrimConfig",
            "Ac4DownmixGain",
            // Data-carrying ADT: one AV1 `OBU_METADATA` payload as the
            // CLL, MDCV or ITU-T T.35 body it carries (AV1 §5.8.1), not a
            // spec label.
            "MetadataObu",
        ],
        expected: Some(&[
            "Ac4BitRateMode",
            "Ac4DsiSfMultiplier",
            "ActiveFormatDescription",
            "ChannelMode",
            "FrameType",
            "InterpolationFilter",
            "MetadataType",
            "ObuType",
            "AfdSignal",
            "AspectRatioIdc",
            "AudioObjectType",
            "AvcNalUnitType",
            "ChannelConfiguration",
            "ColourPrimaries",
            "HeAacProfile",
            "HevcNalUnitType",
            "MatrixCoefficients",
            "MpegAudioLayer",
            "MpegAudioVersion",
            "NalCodec",
            "OverlapProcessOption",
            "ParseFinding",
            "PicStruct",
            "RapKind",
            "SamplingFrequencyIndex",
            "SourceScanType",
            "TransferCharacteristics",
            "VideoFormat",
            "VideoScan",
            "CentreMixLevel",
            "ChromaFormat",
            "CountingType",
            "CtType",
            "DolbySurroundMode",
            "DownmixLevel",
            "DownmixMode",
            "DtsHdCodingMode",
            "Mpeg2Level",
            "Mpeg2Profile",
            "PictureCodingType",
            "PictureStructure",
            "SurroundMixLevel",
        ]),
        min_enums: Some(25),
    },
    Crate {
        name: "broadcast-codec",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // `CodecError`, `PaddingError`, `PreferenceError`, `ProfileError` and
        // `RegistryError` are structured errors; `Frame`, `AudioSamples` and
        // `VideoStorage` are data-carrying ADTs. The label enums are pinned.
        skip: &[
            "CodecError",
            "PaddingError",
            "PreferenceError",
            "ProfileError",
            "RegistryError",
            "Frame",
            "AudioSamples",
            "VideoStorage",
        ],
        expected: Some(&[
            "Availability",
            "ChannelLayout",
            "CodecId",
            "CodecProfile",
            "ConfigurationRecord",
            "DecoderDelay",
            "DecoderTrim",
            "Direction",
            "Fallback",
            "PixelFormat",
            "SampleFormat",
            "SampleLayout",
        ]),
        min_enums: Some(12),
    },
    Crate {
        name: "broadcast-common",
        scope: Scope::Crate,
        matcher: Matcher::Strict,
        // `BitError`, `KlvError`, `XmlError` and `XmlCharError`: structured
        // errors with a message-bearing or descriptive variant set, not spec
        // labels.
        // `BerLength`: a serialization-form choice (`Minimal` vs a preserved
        // on-wire `Fixed` width), not a wire field. `Frame`: the XML reader's
        // own traversal stack, not a label.
        skip: &[
            "BitError",
            "KlvError",
            "XmlError",
            "XmlCharError",
            "BerLength",
            "Frame",
            // `thiserror` error whose `#[error]` text carries the offending
            // input; `name()` is the reason without it.
            "HexDecodeError",
            "Base64DecodeError",
            // Why a whole-document read was refused (too large, an I/O fault,
            // not UTF-8), not a spec label.
            "BoundedReadError",
        ],
        expected: None,
        min_enums: None,
    },
    Crate {
        name: "broadcast-net",
        scope: Scope::Crate,
        matcher: Matcher::Strict,
        // `MulticastInterface` and `JoinMismatch`: how a UDP socket's multicast
        // join is chosen and why one is refused (a config selector and an
        // error), not spec labels. `InvalidBackoff`: why a retry schedule's
        // bounds are refused (an error), not a spec label. `RangeStatus` and
        // `Selection`: how an HTTP adapter answers a byte-range request (a
        // status class and the span it selects), not a wire field.
        // `HttpDateError` and `InterfaceError`: `thiserror` errors whose
        // `#[error]` text carries the offending input; `name()` is the reason
        // without it. `Step` and `DriverError`: the driver's outcomes and
        // errors, not wire fields. `Phase`: where an engine's connection is in
        // its life, state and not a label.
        skip: &[
            "HttpDateError",
            "MulticastInterface",
            "JoinMismatch",
            "SendInterfaceError",
            "InvalidBackoff",
            "RangeStatus",
            "Selection",
            "InterfaceError",
            "Step",
            "DriverError",
            "Phase",
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // `broadcast-dash` labels every spec/field enum it defines (`PresentationType`,
    // `Limit`, `Unsupported`, `Role`, `TemplateFault`, `UrlType`, `Actuate`,
    // `UtcScheme`, `TemplateError`'s sibling enums); its structured errors
    // (`MpdError`, `DashParseError`, `DateTimeError`, `TemplateError`) are
    // skipped, as is `TemplateUse` (a set of booleans, not a wire value).
    Crate {
        name: "broadcast-dash",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        skip: &[
            "MpdError",
            "DashParseError",
            "DateTimeError",
            "TemplateError",
            "InheritError",
            "SegmentInfo",
        ],
        expected: None,
        min_enums: None,
    },
    // `broadcast-cpix` labels its one spec/field enum (`Playlist`, the CPIX
    // `cpix:PlaylistType` token) with `name()` + `impl_spec_display!`. `Profile`
    // selects a deployment preset and has no wire token, `SecretValue` is a
    // data-shape enum, and `Error`/`FieldDetail`/`Base64Kind`/`WriteKind` are
    // structured errors; all are skipped. `Ns` is private to `parse.rs`.
    Crate {
        name: "broadcast-cpix",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        skip: &[
            "Ns",
            "Profile",
            "SecretValue",
            "Error",
            "FieldDetail",
            "Base64Kind",
            "WriteKind",
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (errors only — all other public enums in broadcast-hls are
    // spec/field label enums), and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    // A present `Display` delegates to an inherent `name()`, so it transitively
    // guarantees `name()` exists — this one check enforces the whole convention
    // and catches a new `pub enum` that nobody labelled.
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // One spec/field enum — `StreamType` (`StreamIndex@Type`) — carries
    // `name()` + `impl_spec_display!`. `SmoothParseError` is a structured
    // error (skipped).
    Crate {
        name: "broadcast-smooth",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        skip: &["SmoothParseError"],
        expected: Some(&["FourCc", "StreamType"]),
        min_enums: None,
    },
    // The spec enum views (`TrackType`, `LacingKind`, the colour/projection
    // codes, …) carry `name()` + `impl_spec_display!`. `ElementKind` is the
    // EBML type vocabulary (RFC 8794 §7). The rest are data-carrying ADTs or
    // width/error values, not a flat spec token: `Element` (a typed tree),
    // `VintSize` (a known length or the unknown size plus its width),
    // `FloatWidth` (0/4/8 octets), `EbmlHeaderChild` (the header's children),
    // `Lacing` (frames in one of four forms), and `Error` (thiserror's
    // Display).
    Crate {
        name: "broadcast-matroska",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        skip: &[
            "Error",
            "Element",
            "VintSize",
            "FloatWidth",
            "EbmlHeaderChild",
            "Lacing",
            // Reader/writer state-machine values, not spec/field tokens: the
            // steps carry byte ranges, typed track tables and block facts; the
            // writes carry bytes; the advance is the driver's owned form of a
            // step; the error is thiserror's Display.
            "Step",
            "Advance",
            "DriverStep",
            "Write",
            "DriverError",
        ],
        expected: None,
        min_enums: None,
    },
    Crate {
        name: "broadcast-hls",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        skip: &[
            "Error",
            "Define",
            "SessionDataContent",
            "InstreamId",
            "ClosedCaptionsRef",
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (error / dispatch-wrapper enums that carry no spec label), and
    // fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    Crate {
        name: "broadcast-loudness",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels.
        skip: &["Error", "RtpSendError", "ClockError"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (error / dispatch-wrapper enums that carry no spec label), and
    // fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    Crate {
        name: "buffering-runtime",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels.
        skip: &["Error", "RtpSendError", "ClockError"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (error enums that carry no spec label), and fails if any
    // remaining enum has neither `broadcast_core::impl_spec_display!(Name)`
    // nor a hand-written `Display` impl.
    //
    // Because the project-wide `Display` impl delegates to an inherent
    // `name() -> &'static str`, a present `Display` transitively guarantees
    // `name()` exists (it would not compile otherwise) — so this single coverage
    // check enforces the whole convention and catches the one thing the compiler
    // cannot: a brand-new `pub enum` that nobody labelled.
    //
    // `caption-convert` defines four label enums, three in `matrix.rs` and `Feature` in `report.rs`:
    // `SourceFormat`, `TargetFormat`, and `Support` (this crate's own
    // conversion-matrix vocabulary, not a wire spec, but labelled the same
    // way per project convention). `Error` is the documented skip (a
    // structured error type, no spec label), as are its `WebVttError`/
    // `SrtError` error-kind payloads (structured errors, no spec label).
    // `MatrixEntry` is a struct, not an enum, and is not scanned here.
    Crate {
        name: "caption-convert",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels: the structured
        // error type and its error-kind payloads have no spec label.
        skip: &["Error", "SrtError", "WebVttError"],
        expected: Some(&["Feature", "SourceFormat", "Support", "TargetFormat"]),
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    //
    // Because the project-wide `Display` impl delegates to an inherent
    // `name() -> &'static str`, a present `Display` transitively guarantees
    // `name()` exists (it would not compile otherwise) — so this single coverage
    // check enforces the whole convention and catches the one thing the compiler
    // cannot: a brand-new `pub enum` that nobody labelled.
    //
    // Public enums in cc-data and their status:
    // - `CcType` — spec/field label → has `name()` + `impl_spec_display!`
    // - `Cea608Mode` — spec/field label → has `name()` + `impl_spec_display!`
    // - `Cea608Channel` — spec/field label → has `name()` + `impl_spec_display!`
    // - `Cea608Color` — spec/field label (CTA-608-E Tables 51/53) → has `name()` + `impl_spec_display!`
    // - `WindowState` — spec/field label → has `name()` + `impl_spec_display!`
    // - `AnchorPoint` — spec/field label (CTA-708-E §8.4.6) → has `name()` + `impl_spec_display!`
    // - `Opacity` — spec/field label → has `name()` + `impl_spec_display!`
    // - `EdgeType` — spec/field label → has `name()` + `impl_spec_display!`
    // - `PenSize` — spec/field label → has `name()` + `impl_spec_display!`
    // - `PenOffset` — spec/field label → has `name()` + `impl_spec_display!`
    // - `FontStyle` — spec/field label → has `name()` + `impl_spec_display!`
    // - `Justify` — spec/field label → has `name()` + `impl_spec_display!`
    // - `PrintDirection` — spec/field label → has `name()` + `impl_spec_display!`
    // - `ScrollDirection` — spec/field label → has `name()` + `impl_spec_display!`
    //
    // SKIP list:
    // - `Error` — structured error ADT, not a spec/field label.
    // - `WindowMapOp` — internal operation discriminant, not a public wire field.
    Crate {
        name: "cc-data",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels. Each is one of:
        // a structured error, an internal operation discriminant, or a data-carrying
        // ADT whose variants hold payloads.
        skip: &[
            // structured error
            "Error",
            // internal window-map operation discriminant — not pub, not a wire field
            "WindowMapOp",
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // This crate has exactly one public enum today, [`compliance_probe::Scte35Sanity`]
    // (`src/scte35.rs`) — this crate's own future-vs-past cue classification,
    // not a wire-format token, but carrying `name()` + `impl_spec_display!` like
    // every other labelled enum in the workspace per convention. Copied
    // per-file (not per-crate-concatenated) from `webrtc-runtime`'s variant —
    // see the label guard (`workspace-guards/tests/guards/label.rs`) for why per-file scope is the
    // semantically correct one (`impl_spec_display!` resolves in the module it
    // is invoked from).
    Crate {
        name: "compliance-probe",
        scope: Scope::PerFile,
        matcher: Matcher::Loose,
        skip: &[],
        expected: Some(&["Scte35Sanity"]),
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display`
    // impl. A present `Display` delegates to an inherent `name()`, so this one
    // check transitively enforces the whole convention (issue #806).
    //
    // The SKIP list is empty: every `pub enum` here carries `name()` + a `Display`.
    // `Probe`, `Detail`, `IsobmffLayout`, `DocType` and `Format` all implement
    // `impl_spec_display!` (or, for the data-bearing `Detail`, a lossless
    // hand-written `Display` that delegates to `name()`); `Candidate` is a struct,
    // not an enum, so it never reaches this scan.
    Crate {
        name: "container-probe",
        scope: Scope::Crate,
        matcher: Matcher::Strict,
        skip: &[],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204): every
    // public enum has `impl_spec_display!` (delegating to a hand-written
    // `name()`) or a hand-written `Display`, unless it is in the skip list.
    //
    // Skip list (structured errors and data-carrying ADTs a static label would
    // make lossy):
    // - `MpdError`, `AddressError`, `PlanError`, `TimingError`, `DateTimeError`,
    // `InheritError`: `thiserror` errors, not spec labels.
    // - `OfferOutcome`: wraps an `AdoptReason` or a `RejectReason`, both labelled.
    // - `SegmentInfo`: data-carrying (`Template`/`List`/`Base`) resolution result.
    // - `client::Error`: `thiserror` error. `Action`, `ResourceId`, `Output`,
    // `Failure`, `FailureClass`: data-carrying protocol messages of the client,
    // whose payload a static label would drop (their label-bearing parts,
    // `FailureKind`, `Rejection`, `FatalKind`, `DropCause`, `Notice`, are covered).
    // `SmoothError`, `SmoothOriginError`: `thiserror` errors. `Action`, `Output`,
    // `Dropped`, `SmoothRequest`, `SmoothBody`: data-carrying protocol messages of
    // the engine and of the origin, whose payload a static label would drop;
    // `ManifestFault` is the label-bearing part.
    Crate {
        name: "smooth-runtime",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        skip: &[
            "SmoothError",
            "Action",
            "Output",
            "Dropped",
            "SmoothOriginError",
            "SmoothRequest",
            "SmoothBody",
        ],
        expected: Some(&["ManifestFault", "Retry"]),
        min_enums: None,
    },
    // `ConfigError`, `ArchiveError`, `PlaylistError`, `ReadError`, `FsError`:
    // thiserror errors. `WriterEvent`, `Step`, `StoreOp`, `PlanOutcome`,
    // `StoreFailure`, `RecoveredBox`, `RecoverError`, `InitRef`, `ArchiveFile`,
    // `ScanStep`: data-carrying protocol messages whose payload a static label
    // would drop. `ProgramArchive`: the directory a program records into, a
    // host naming choice rather than a wire field.
    Crate {
        name: "dvr-runtime",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        skip: &[
            "ConfigError",
            "ArchiveError",
            "PlaylistError",
            "ReadError",
            "FsError",
            "WriterEvent",
            "Step",
            "StoreOp",
            "PlanOutcome",
            "StoreFailure",
            "RecoveredBox",
            "RecoverError",
            "InitRef",
            "ArchiveFile",
            "ScanStep",
            "ProgramArchive",
            "FamilyError",
            "CatchupKind",
            // A caller-built retention choice, not a wire field; the cap is
            // written as a typed value, never a spec label.
            "RetentionCap",
        ],
        expected: Some(&[
            "ArchiveContainer",
            "FloorBasis",
            "FlushCause",
            "LifecycleEvent",
            "RollReason",
            "StoreOpKind",
            "UnsupportedTag",
            "Verdict",
        ]),
        min_enums: None,
    },
    Crate {
        name: "dash-runtime",
        scope: Scope::Crate,
        matcher: Matcher::Dash,
        skip: &[
            "AltEventError",
            "CmcdError",
            "CmcdKeyName",
            "NonLinearError",
            "ProcessingInfoError",
            "EpochError",
            "MpdError",
            "IngestError",
            "SessionError",
            "AddressError",
            "PlanError",
            "TimingError",
            "DateTimeError",
            "DurationError",
            "InheritError",
            "Offer",
            "OfferOutcome",
            "SegmentInfo",
            "HttpDateError",
            "Error",
            "Action",
            "ResourceId",
            "Output",
            "Failure",
            "FailureClass",
            "ResolvedRef",
            "ResolveError",
            // Interface-2 (#4538): errors and data-carrying outcomes, not labels.
            "Admission",
            "GiveUpCause",
            "ReceiverConfigError",
            "Refusal",
            "SenderConfigError",
            "SenderEvent",
            "ReadSource",
            "CmafSourceEvent",
            "Followed",
            "CmafSenderConfigError",
            "CmafSenderEvent",
        ],
        expected: None,
        min_enums: Some(15),
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (error / iterator / dispatch-wrapper enums that carry no spec
    // label), and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    //
    // Because the project-wide `Display` impl delegates to an inherent
    // `name() -> &'static str`, a present `Display` transitively guarantees
    // `name()` exists (it would not compile otherwise) — so this single coverage
    // check enforces the whole convention and catches the one thing the compiler
    // cannot: a brand-new `pub enum` that nobody labelled.
    Crate {
        name: "dvb-bbframe",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels: structured errors,
        // iterators, and dispatch/wrapper enums.
        skip: &["Error", "UpIter"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display`
    // impl. A present `Display` delegates to an inherent `name()`, so this one
    // check transitively enforces the whole convention (issue #806).
    //
    // Skip list:
    // - `CaError` (`managed`), `TransportError` (`transport`) — structured
    // `thiserror` errors, not spec/field labels.
    // - `DeviceOp`, `LinkEvent` (`device`), `Event`, `HostRequest`, `Action`,
    // `Notification`, `MmiEvent`, `HostControlEvent` (`event`) — data-carrying
    // dispatch/event ADTs (`Write(Vec<u8>)`, `Readable(&'a [u8])`,
    // `Tune { network_id, .. }`, …); callers match the typed variant, a
    // static label would be lossy.
    // - `TcState` (`transport`) — an internal transport-connection
    // state-machine discriminant (`Idle`/`Creating`/`Active`/…), not itself a
    // wire-format field.
    Crate {
        name: "dvb-ci-runtime",
        scope: Scope::Crate,
        matcher: Matcher::Strict,
        skip: &[
            "CaError",
            "TransportError",
            "DeviceOp",
            "LinkEvent",
            "Event",
            "HostRequest",
            "Action",
            "Notification",
            "MmiEvent",
            "HostControlEvent",
            "TcState",
            "SlotMuxError",
            "WriteOutcome",
            // #5106: data-carrying results of the prepare/commit API (each
            // carries a PreparedCaPmt token and/or ca_pmt bytes), not a
            // wire-format field label.
            "AddOutcome",
            "RemoveOutcome",
            "ChangeOutcome",
            "PreparedOutcome",
            "CommitOutcome",
            // #5110: data-carrying quarantine-release report types and API
            // outcome enums (what a prepare reprogramme does to the target, why
            // a quarantine entry timed out), not wire-format field labels.
            "QuarantineKey",
            "TargetChange",
            "TimeoutCause",
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display`
    // impl. A present `Display` delegates to an inherent `name()`, so this one
    // check transitively enforces the whole convention (issue #806).
    //
    // This guard checks **per file**, not over the whole crate concatenated.
    // `AckCode` is declared independently by both `ci_plus::file_retrieval` and
    // `ci_ext::application_mmi` (different variant sets), and `ActivationState`
    // is declared independently by both `ci_ext::power_manager` and
    // `ci_ext::status_query` — a whole-crate scan would let one module's
    // `impl_spec_display!` satisfy the check for both same-named enums, so
    // dropping either impl would go unnoticed. `impl_spec_display!(Name)`
    // resolves `Name` in the module it is invoked from, so per-file is also the
    // semantically correct scope.
    //
    // Skip list:
    // - `Error` (`error`) — structured `thiserror` error, not a spec/field label.
    // - `AnyApdu` (`any`) — the `declare_apdus!`-generated top dispatch enum
    // (this crate's `AnyDescriptor` analogue), same reasoning as dvb-si's own
    // `AnyDescriptor`/`AnyTableSection` SKIP entries.
    // - Every per-resource `*Apdu` enum (`ApplicationInfoV2Apdu`,
    // `ApplicationMmiApdu`, `BroadcastServiceGatewayApdu`, `CaPipelineApdu`,
    // `CaSupportApdu`, `CiExtApdu`, `CiPlusApdu`, `CicamPlayerApdu`,
    // `ContentControlApdu`, `CopyProtectionApdu`, `DownloadApdu`,
    // `EventManagerApdu`, `FileRetrievalApdu`, `LscV4Apdu`,
    // `MultistreamApdu`, `MultistreamHostControlApdu`, `PowerManagerApdu`,
    // `ResourceManagerV2Apdu`, `SampleDecryptionApdu`, `ServiceGatewayApdu`,
    // `StatusQueryApdu`, `StreamInputApdu`) — a per-resource dispatch/wrapper
    // ADT, each variant wrapping a distinct typed APDU struct (e.g.
    // `Request(CaPipelineRequest<'a>)`); same reasoning as `AnyApdu`.
    // - `ControlCommand`, `EmiData`, `CommsCmdParams`, `DisplayReplyBody`,
    // `SamplePayload` — data-carrying ADTs whose variants hold a differently
    // shaped payload (bitfields, nested structs, or byte vectors); a static
    // label would be lossy and add nothing over the typed variant.
    Crate {
        name: "dvb-ci",
        scope: Scope::PerFile,
        matcher: Matcher::Loose,
        skip: &[
            "Error",
            "AnyApdu",
            "ApplicationInfoV2Apdu",
            "ApplicationMmiApdu",
            "BroadcastServiceGatewayApdu",
            "CaPipelineApdu",
            "CaSupportApdu",
            "CiExtApdu",
            "CiPlusApdu",
            "CicamPlayerApdu",
            "ContentControlApdu",
            "CopyProtectionApdu",
            "DownloadApdu",
            "EventManagerApdu",
            "FileRetrievalApdu",
            "LscV4Apdu",
            "MultistreamApdu",
            "MultistreamHostControlApdu",
            "PowerManagerApdu",
            "ResourceManagerV2Apdu",
            "SampleDecryptionApdu",
            "ServiceGatewayApdu",
            "StatusQueryApdu",
            "StreamInputApdu",
            "ControlCommand",
            "EmiData",
            "CommsCmdParams",
            "DisplayReplyBody",
            "SamplePayload",
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (errors + `Any*` dispatch wrappers), and fails if any remaining
    // enum has neither `broadcast_core::impl_spec_display!(Name)` nor a hand-written
    // `Display` impl. A present `Display` delegates to an inherent `name()`, so it
    // transitively guarantees `name()` exists — this one check enforces the whole
    // convention and catches a new `pub enum` that nobody labelled.
    Crate {
        name: "dvb-conformance",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // `CcVerdict` (`rules`) has `name()`, and its `Display` spells the
        // finding a caller reads ("expected CC=1, got CC=5"): that wording is
        // asserted by media-doctor's caller tests, so `Display` is not the
        // bare label. Every other enum in the crate uses `impl_spec_display!`.
        skip: &["CcVerdict"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // dvb-csa's one spec/field enum is `ts::KeyParity` (which of control word
    // (de)scrambles TS packet, ETSI TS 100 289 V1.1.1 §5.1 Table 1) — it has
    // `name()` + a hand-written `Display` (this crate does not depend on
    // `broadcast-common`, so `impl_spec_display!` isn't used). `Error` is
    // always skipped. This test ensures any future pub enum gets the same
    // treatment or is recorded in SKIP.
    Crate {
        name: "dvb-csa",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        skip: &["Error"],
        expected: Some(&["KeyParity"]),
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display`
    // impl. A present `Display` delegates to an inherent `name()`, so this one
    // check transitively enforces the whole convention (issue #806).
    //
    // Skip list:
    // - `Error` — structured `thiserror` error, not a spec/field label.
    Crate {
        name: "dvb-mabr",
        scope: Scope::Crate,
        matcher: Matcher::Strict,
        skip: &["Error"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    //
    // Because the project-wide `Display` impl delegates to an inherent
    // `name() -> &'static str`, a present `Display` transitively guarantees
    // `name()` exists (it would not compile otherwise) — so this single coverage
    // check enforces the whole convention and catches the one thing the compiler
    // cannot: a brand-new `pub enum` that nobody labelled.
    //
    // This guard checks **per file**, not over the whole crate concatenated.
    // `ReferenceType` is declared independently by both `tables::protection_message`
    // and `descriptors::announcement_support` (different variant sets), and
    // `LinkType` is declared independently by both `tables::rct` and
    // `descriptors::linkage` — a whole-crate scan would let one module's
    // `impl_spec_display!` satisfy the check for both same-named enums, so
    // dropping either impl would go unnoticed. `impl_spec_display!(Name)`
    // resolves `Name` in the module it is invoked from, so per-file is also the
    // semantically correct scope.
    Crate {
        name: "dvb-si",
        scope: Scope::PerFile,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels. Each is one of:
        // a structured error; a dispatch/registry wrapper or tag enum (the `declare_*`
        // system, `Any*`); a section-kind discriminant; or a data-carrying ADT whose
        // variants hold payloads (a static label would be lossy and add nothing — use
        // the typed variant instead).
        skip: &[
            // errors + dispatch wrappers / tag enums
            "Error",
            "Ac4Dsi",
            "AnyDescriptor",
            "AnyAitDescriptor",
            "AnyIntDescriptor",
            "AnyUntDescriptor",
            "AnyRntDescriptor",
            "GenericStreamSelector",
            "PhyStreamId",
            "AnyCarouselDescriptor",
            "AnyTableSection",
            "SatTableId",
            // data-carrying / wrapper / body ADTs
            // `PresentEventChange` carries a `PresentEvent` (service id + decoded
            // event) in either variant; callers match the typed variant, a static
            // label would be lossy.
            "PresentEventChange",
            "BiopMessage",
            "CarouselObject",
            "TaggedProfile",
            "ObjectKind",
            "UnMessage",
            "CollectError",
            "CompletedEit",
            "SatBody",
            "ProtectionMessageBody",
            "FontInfo",
            "StereoscopicVideoView",
            "HevcTileSubstreamDetail",
            "DvbLocatorService",
            "DvbLocatorIdentifier",
            "ExtIterItem",
            "RegisteredExtension",
            "ExtensionBody",
            "TargetId",
            "LinkageData",
            "FormatSpecifier",
            "IdSelector",
            // Typed content or the bytes that do not parse, of the Muxcode and
            // MPEG-4 audio extension descriptors.
            "MuxCodeTable",
            "AudioConfig",
            // The selector of a `data_broadcast_descriptor`, one payload type
            // per `data_broadcast_id`.
            "Selector",
            "CridLocation",
            "DepthRangeBody",
            "ImageIconBody",
            "IconLocation",
            "RegionCodes",
            "CellLinkage",
            "VbiService",
            "ShModulationMode",
            "ShInterleaver",
            "PositionSystem",
            "BeamhoppingMode",
            "DecoderConfig",
            // internal section-kind discriminants + config (not wire-field labels)
            "EitKind",
            "NitKind",
            "SdtKind",
            "PacketStride",
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (error / dispatch-wrapper enums that carry no spec label), and
    // fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    //
    // Because the project-wide `Display` impl delegates to an inherent
    // `name() -> &'static str`, a present `Display` transitively guarantees
    // `name()` exists (it would not compile otherwise) — so this single coverage
    // check enforces the whole convention and catches the one thing the compiler
    // cannot: a brand-new `pub enum` that nobody labelled.
    Crate {
        name: "dvb-simulcrypt",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels: structured errors.
        skip: &["Error"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display`
    // impl. A present `Display` delegates to an inherent `name()`, so this one
    // check transitively enforces the whole convention (issue #806).
    //
    // Skip list:
    // - `Error` — structured `thiserror` error, not a spec/field label.
    // - `AnySegment` — the top dispatch enum over segment types (this crate's
    // `AnyDescriptor` analogue), same reasoning as dvb-si's own
    // `AnyDescriptor`/`AnyTableSection` SKIP entries.
    // - `ObjectDataPayload` (`segments::object_data`) — a data-carrying ADT
    // (`InterlacedPixels(..)`, `Characters { number_of_codes, .. }`); callers
    // match the typed variant, a static label would be lossy.
    Crate {
        name: "dvb-subtitle",
        scope: Scope::Crate,
        matcher: Matcher::Strict,
        skip: &["Error", "AnySegment", "ObjectDataPayload"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (error / data-carrying ADTs that carry no spec label), and
    // fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    Crate {
        name: "broadcast-subtitle",
        scope: Scope::Crate,
        matcher: Matcher::Strict,
        // - `Error` — structured `thiserror` error, not a spec/field label.
        // - `SubtitleSource` — a data-carrying ADT (Dvb { .. } / Teletext { .. });
        //   callers match the variant, a static label would be lossy.
        // - `SubtitleEvent` — a data-carrying ADT (Show { .. } / Clear { .. }),
        //   the crate's event vocabulary, not a spec value.
        // - `Item` — a data-carrying ADT (Bitmap { .. } / TextRow { .. }).
        skip: &["Error", "SubtitleSource", "SubtitleEvent", "Item"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (error / dispatch-wrapper enums that carry no spec label), and
    // fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    //
    // Because the project-wide `Display` impl delegates to an inherent
    // `name() -> &'static str`, a present `Display` transitively guarantees
    // `name()` exists (it would not compile otherwise) — so this single coverage
    // check enforces the whole convention and catches the one thing the compiler
    // cannot: a brand-new `pub enum` that nobody labelled.
    Crate {
        name: "dvb-t2mi",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels: structured errors
        // and the `AnyPayload` dispatch wrapper.
        skip: &["Error", "AnyPayload"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (error / dispatch-wrapper enums that carry no spec label), and
    // fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    //
    // Because the project-wide `Display` impl delegates to an inherent
    // `name() -> &'static str`, a present `Display` transitively guarantees
    // `name()` exists (it would not compile otherwise) — so this single coverage
    // check enforces the whole convention and catches the one thing the compiler
    // cannot: a brand-new `pub enum` that nobody labelled.
    Crate {
        name: "dvb-vbi",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels:
        // - `Error` — structured error type, not a spec value label.
        // - `DataUnitPayload` — data-carrying dispatch ADT (carries typed payload
        // structs, not a flat spec value); not a spec/field label enum.
        // - `StyledCell` — data-carrying ADT (a G0 character or a typed G1
        // mosaics cell), not a flat spec value.
        skip: &["Error", "DataUnitPayload", "StyledCell"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display`
    // impl. A present `Display` delegates to an inherent `name()`, so this one
    // check transitively enforces the whole convention.
    //
    // Skip list:
    // - `Error` (`client::error`) — structured `thiserror` error, not a spec/
    // field label.
    // - `TokioError` (`client::tokio_client`) — same: a structured IO-adapter
    // error.
    // - `Output` (`client::output`) — a data-carrying ADT (`Init(Vec<u8>)`,
    // `Samples { track_id, samples }`, …); callers match the typed variant,
    // a static label would be lossy.
    // - `Action` (`client::action`) — data-carrying dispatch ADT (`FetchPlaylist
    // { url, blocking, skip }`, …), same reasoning as `Output`.
    // - `ResourceId` (`client::action`) — data-carrying identity ADT (`Part {
    // msn, part }`, …), not a fixed spec label set.
    // - `HlsRequest` (`server::engine`) — data-carrying dispatch ADT
    // (`Playlist { track_id, query }`, `Resource { name }`), same reasoning
    // as `Action`/`ResourceId` (plan step 4).
    // - `HlsBody` (`server::engine`) — data-carrying outcome ADT
    // (`Playlist(String)`, `Resource(Bytes)`), same reasoning as `Output`
    // (plan step 4).
    // - `HlsOriginBuildError` (`server::engine`) — structured `thiserror` error
    // (issue #873's `HlsOriginBuilder::build`), not a spec/field label.
    // - `HlsMasterError` (`server::engine`) — structured `thiserror` error
    // (`HlsOrigin::master_playlist`), not a spec/field label.
    Crate {
        name: "hls-runtime",
        scope: Scope::Crate,
        matcher: Matcher::Strict,
        skip: &[
            "ContinuationError",
            "Error",
            "TokioError",
            "Output",
            "Action",
            "ResourceId",
            "HlsRequest",
            "HlsBody",
            "HlsOriginBuildError",
            "HlsMasterError",
            // `ResourceFile` and `InitFile`: which resource a wire *name*
            // addresses (a data-carrying dispatch over the filename grammar),
            // not a field value the protocol defines.
            "ResourceFile",
            "InitFile",
            // `AudioMode`: whose hand picks the audio rendition (the master's or the host's),
            // not a field value the protocol defines.
            "AudioMode",
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    Crate {
        name: "media-doctor",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are not spec/field labels (errors, dispatch wrappers, CLI args).
        skip: &[
            "CheckArgs",      // clap argument struct
            "Cli",            // clap CLI dispatch enum
            "StreamLocator", // where a finding was raised (PID, track or none), rendered as the bare number a report prints, not a spec label
            "TrackFactValue", // the typed payload of a track fact (numbers and names for JSON), serialized with a kind tag, not a spec label
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display`
    // impl.
    //
    // # Why this crate's skip-list is almost everything
    //
    // The #204 convention exists for enums that decode an *externally-cited
    // spec's* coded field (a `table_id`, a `tag`, a `stream_type`) into a
    // stable, spec-grounded token. `media-plane` is not a wire-decode crate —
    // it is the ingress/byte-layer/Trunk/egress integration layer sitting
    // *above* the demuxers (`transmux`, `dvb-si`, …) that already do that
    // decoding. Its public enums are this crate's own control-flow, lifecycle,
    // and outcome types: `thiserror` errors, data-carrying ADTs (a poll result,
    // a driven-session event, a health state — each variant carries its own
    // payload, so a static label would be lossy and callers already match the
    // typed variant instead), and a handful of bare status/policy enums that
    // are this crate's *own* invented vocabulary, not a token from a cited
    // spec. [`crate::egress::CachePolicy`] is the one enum in this crate that
    // *does* carry the label pair (it doubles as an HTTP `Cache-Control` /
    // metrics token) and is deliberately not in this list.
    //
    // Because the project-wide `Display` impl delegates to an inherent
    // `name() -> &'static str`, a present `Display` transitively guarantees
    // `name()` exists (it would not compile otherwise) — so this single
    // coverage check enforces the whole convention and catches the one thing
    // the compiler cannot: a brand-new `pub enum` that nobody labelled or
    // triaged into this skip-list.
    Crate {
        name: "media-plane",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels — see the module
        // doc for the two categories ("error" / "data-carrying ADT") and the third,
        // crate-specific one ("bare internal status/policy enum with no cited-spec
        // token").
        skip: &[
            // --- byte_merge.rs ---
            // Behaviour policy ADT: `Failover` carries `primary`/`secondary`/
            // `silence_timeout` fields, so a static label would drop them. Not a
            // spec-cited token — this crate's own merge-policy vocabulary.
            "MergePolicy",
            // Structured `thiserror` error enum — no spec label.
            "MergeError",
            // Reason enum for ByteMerge construction-time config errors.
            "MergeConfigError",
            // Structured `thiserror` error for retention windows.
            "RetentionConfigError",
            // Structured `thiserror` error for tap construction.
            "TapError",
            // --- publish_queue.rs ---
            // Data-carrying ADT: each variant holds the entry it queues.
            "PendingPublish",
            // --- file_source.rs ---
            // Structured `thiserror` error for file probe/demux/playout failures.
            "FileReaderError",
            // --- byte_tap.rs ---
            // Bare enum, but purely descriptive metadata about *this crate's own*
            // pipeline position (wire vs. post-transform), not a token from any
            // cited spec.
            "TapPoint",
            // Data-carrying ADT: `Data(Bytes, Timestamp)` / `Lagged { skipped }`
            // carry a payload each.
            "TapItem",
            // --- egress.rs ---
            // (`CachePolicy` already has `name()` + `impl_spec_display!` — not
            // listed here.)
            // Data-carrying ADT, generic over the response body type `B`
            // (`Ready { body, cache }` / `Await { .. }` / `BadRequest { reason }`).
            "EgressResponse",
            // Data-carrying ADT, generic over the caller's error type `E`
            // (`Accepted(TrackSelection)` / `Refused { reason }` / `Error(E)`).
            "NegotiationOutcome",
            // --- ingress.rs ---
            // Data-carrying ADT (`NewProgram { program, tracks }` / `Sample { .. }`)
            // — see the type's own doc for why it deliberately carries no label.
            "SessionEvent",
            // Data-carrying ADT, generic over the session's error type `E`
            // (`Failed(E)` / `HandshakeTimedOut { deadline }`).
            "HealthState",
            // Data-carrying ADT, generic over both the session type `S` and error
            // type `E` (a dial attempt's outcome, carrying the session or error).
            "DialAttempt",
            // Data-carrying ADT, generic over the listener's error type `E`
            // (`Admitted(SessionId)` / `Error(E)`).
            "AcceptOutcome",
            // --- retention.rs ---
            // Bare enum (`Taken`/`Busy`), but a sink hand-off status this crate
            // invented, not a token from any cited spec.
            "SinkOutcome",
            // Data-carrying ADT: `Tiered` carries a `cold_window`/sink
            // configuration, not a bare label.
            "Retention",
            // Bare enum (`Hot`/`Cold`/`Evicted`), but this crate's own
            // catch-up-locate status, not a cited-spec token.
            "SegmentLocation",
            // --- trunk.rs ---
            // Bare enum (`Timed`/`Sparse`), but this crate's own retention-ring
            // classification, not a cited-spec token.
            "RetentionClass",
            // Bare enum (`Gap`/`StallIngest`/`Terminate`), but a caller-chosen
            // trade this crate's own DVR design invented, not a cited-spec token.
            "ArchiveOverrun",
            // Data-carrying ADT (the event log's absolute/segment-relative anchor
            // choice, each variant carrying its own timestamp/segment data).
            "EventAnchor",
            // Data-carrying ADT (`Timed { track_id, sample }` /
            // `Sparse { .. }` / `Lagged { skipped }`).
            "SampleCursorItem",
            // Data-carrying ADT (a finished segment's fields, or `Gap`/`Terminated`
            // with their own data).
            "SegmentCursorItem",
            // Data-carrying ADT (a timed-metadata event plus its anchor, or a
            // `Lagged`/gap variant with its own data).
            "EventCursorItem",
            // Structured `thiserror` error enum — no spec label.
            "TryPublishSegmentError",
            // Data-carrying event ADT returned by the segmenter (issue #2554);
            // callers match the typed variant rather than a static label.
            "SegmenterEvent",
            // --- push_session.rs ---
            // (`PushErrorClass` carries the label pair — not listed here.)
            // Data-carrying ADT over the egress's error type (`MuxDropped(E::Error)`,
            // `Reconnect { egress, cause }`, `Stop { egress }`, …); callers match
            // the typed variant, and a static label would drop the payload.
            "PushDecision",
            // Data-carrying ADT over the egress's error type, one variant per
            // reconnect cause; a static label would drop the error.
            "ReconnectCause",
            // Bare enum, but this crate's own flush-outcome vocabulary from the
            // sans-IO push decision core, not a token from a cited spec.
            "FlushResult",
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display`
    // impl. A present `Display` delegates to an inherent `name()`, so this one
    // check transitively enforces the whole convention (issue #806).
    //
    // Skip list:
    // - `Error` — structured `thiserror` error, not a spec/field label.
    // - `TrickMode` (`packet`) — each `trick_mode_control` value (ISO/IEC
    // 13818-1 §2.4.3.6) carries its own bitfield payload (`FastForward
    // { field_id, .. }`, `SlowMotion { .. }`, …); a static label would drop
    // those fields, matching dvb-si's `DecoderConfig`/`BeamhoppingMode`
    // precedent for bitfield-carrying spec enums.
    Crate {
        name: "mpeg-pes",
        scope: Scope::Crate,
        matcher: Matcher::Strict,
        skip: &["Error", "TrickMode"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display`
    // impl. A present `Display` delegates to an inherent `name()`, so this one
    // check transitively enforces the whole convention (issue #806).
    //
    // Skip list:
    // - `Error` — structured `thiserror` error, not a spec/field label.
    Crate {
        name: "mpeg-ps",
        scope: Scope::Crate,
        matcher: Matcher::Strict,
        // `PsEvent` is the scanner's structural-event ADT (it *carries* the
        // spec values in its variants, and is not itself a spec/field label).
        skip: &["Error", "PsEvent"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (error / dispatch-wrapper enums that carry no spec label), and
    // fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    //
    // Because the project-wide `Display` impl delegates to an inherent
    // `name() -> &'static str`, a present `Display` transitively guarantees
    // `name()` exists (it would not compile otherwise) — so this single coverage
    // check enforces the whole convention and catches the one thing the compiler
    // cannot: a brand-new `pub enum` that nobody labelled.
    Crate {
        name: "mpeg-ts",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels.
        //
        // - `Error`, `ParsePidError` — structured error enums, not spec/field labels.
        // - `pcr::Placement` — what `PcrTimeline::place` did with a PCR (anchored,
        //   followed, re-anchored), a result ADT, not a spec/field label.
        //
        // # Coded `u8` fields vs. public enums
        //
        // This guard checks that every `pub enum` in `src/` has a `Display` impl
        // (via `broadcast_core::impl_spec_display!`). It does **not** check raw `u8`
        // fields that encode spec values without a typed enum accessor — those
        // require manual review.
        //
        // Audited coded-u8 fields in `mpeg-ts`:
        // - `TsHeader::scrambling` (2-bit) → typed accessor `scrambling_control()` →
        // `ScramblingControl` (covered by guard above)
        // - `TsHeader::continuity_counter` (4-bit) → counter, not a spec label, no enum needed
        // - `TsHeader::pid` (13-bit) → see `pid::Pid`; raw u16 on `TsHeader` by design
        skip: &["Error", "ParsePidError", "Placement"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display`
    // impl. A present `Display` delegates to an inherent `name()`, so this one
    // check transitively enforces the whole convention (issue #806).
    //
    // This guard checks **per file**, not over the whole crate concatenated.
    // `StreamStatus` is declared independently by both `source::srt` and
    // `source::ts_http` (it is in SKIP below, so it's a latent risk rather than a
    // live gap, but the same hazard applies to any future same-named pair) — a
    // whole-crate scan would let one module's `impl_spec_display!` satisfy the
    // check for both same-named enums, so dropping either impl would go
    // unnoticed. `impl_spec_display!(Name)` resolves `Name` in the module it is
    // invoked from, so per-file is also the semantically correct scope.
    //
    // Skip list:
    // - `MultimuxError` (`error`) — structured `thiserror` error, not a spec/
    // field label.
    // - `FileReaderError` (`source::file_reader`) — structured `thiserror` error
    // for the file-reader task's read/probe/demux failures; not a spec/field
    // label.
    // - `RtmpPushError` (`push::rtmp`) — thiserror error for the RTMP push
    // transport's connect/protocol/IO failures; not a spec/field label.
    // - `RtspPushError` (`push::rtsp`) — thiserror error for the RTSP push
    // transport's connect/protocol/IO failures; not a spec/field label.
    // - `SendMediaError` (`push`) — thiserror error for
    // a push send (issue #934): mux failure vs. transport
    // send failure; not a spec/field label.
    // - `MuxError` (`push`) — the typed muxer failure `SendMediaError::Mux`
    // now carries (issue #2695): the muxer's own error or an uncarriable
    // batch, not a spec/field label.
    // - `InputSpec`, `AuthSpec`, `OutputAuthSpec` (`config`) — data-carrying
    // config ADTs (`Rtsp { url, .. }`, `Password { .. }`, `Basic { .. }`, …);
    // callers match the typed variant, a static label would be lossy.
    // - `DashInput`, `FetchTarget` (`source::dash_pull`) — data-carrying
    // dispatch/identity ADTs (`Resource { id, body }`, `Utc(UtcId)`), same
    // reasoning as `InputSpec`.
    // - `HlsFetchId` (`source::hls_pull`) — data-carrying dispatch ADT
    // (`Resource(ResourceId)`), same reasoning.
    // - `SmoothResourceId`, `SmoothAction` (`source::smooth_pull`) — data-carrying
    // dispatch/identity ADTs (`Fragment(StreamIdx, u64)`, `FetchManifest { .. }`),
    // same reasoning.
    // - `StreamStatus` (`source::srt`, `source::ts_http`) — an internal
    // read-loop outcome discriminant (`Fed`/`Ended`), not itself a wire-format
    // field.
    // - `ReconnectState` (`push`) — the push reconnect FSM's state discriminant
    // (`Ready`/`Backoff`/`Failed`), an internal driver enum whose three states
    // carry no wire token; a static label would add nothing.
    // - `Budget` (`origin::limit`) — the request-concurrency budget
    // classification (`Exempt`/`BlockingReload`/`Ordinary`); its `label()` is a
    // Prometheus `kind` label, not a spec/field wire token, and it is
    // `#[doc(hidden)]` (an implementation detail of the origin's router).
    Crate {
        name: "multimux",
        scope: Scope::PerFile,
        matcher: Matcher::Loose,
        skip: &[
            "MultimuxError",
            "IngestError",
            "SessionError",
            "AddSegmentError",
            "RtmpPushError",
            "RtspPushError",
            "UdpPushError",
            "PacerError",
            "WriteOutcome",
            "SendMediaError",
            "MuxError",
            "RtmpConnectError",
            "RtmpProtocolError",
            "RtspConnectError",
            "RtspProtocolError",
            "ProtocolFailure",
            "InputSpec",
            "AuthSpec",
            "OutputAuthSpec",
            "DashInput",
            "FetchTarget",
            "HlsFetchId",
            "SmoothInput",
            "StreamStatus",
            "ReconnectState",
            "Budget",
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // `Error` is the crate's error enum (data-carrying variants, not a spec
    // label) — SKIPped, same convention `ssai-runtime`'s own
    // the label guard documents for its `Error`.
    //
    // `EntryKind` (`schedule.rs`) and `BreakEdge` (`scte35.rs`) ARE this
    // crate's own field/token enums (no external wire spec backs them — issue
    // #748's design decision is that the schedule format is ours to define —
    // but the #204 convention applies uniformly to every public token enum
    // regardless of whether an external spec assigns the token) and carry
    // `name()` + `impl_spec_display!` like any other.
    Crate {
        name: "playout-runtime",
        scope: Scope::PerFile,
        matcher: Matcher::Loose,
        skip: &["Error"],
        expected: Some(&["BreakEdge", "EntryKind"]),
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written
    // `Display` impl.
    //
    // `rdd29` has eight spec/field enums, each carrying `name()` +
    // `impl_spec_display!(...)`: [`rdd29::ElementId`] (Table 1),
    // [`rdd29::SampleRate`] (Table 2), [`rdd29::BitDepth`] (Table 3),
    // [`rdd29::FrameRate`] (Table 4), [`rdd29::ChannelId`] (Table 6),
    // [`rdd29::ZoneGain`] (Table 9), [`rdd29::ZoneId`] (Table 8 — an index
    // label, not itself a wire field, but still spec-cited and labelled),
    // [`rdd29::ObjectSpreadMode`] (Table 10), and [`rdd29::DecorCoefPrefix`]
    // (Table 11). [`rdd29::AnyElement`] is a tag-dispatch enum (like
    // `dvb_si::AnyDescriptor`), not a spec/field label, and is skipped.
    Crate {
        name: "rdd29",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels: the structured
        // error type has no spec label, and `AnyElement` is a tag-dispatch enum
        // over the three concrete element types (see this crate's module docs).
        skip: &["Error", "AnyElement"],
        expected: Some(&[
            "BitDepth",
            "ChannelId",
            "DecorCoefPrefix",
            "ElementId",
            "FrameRate",
            "ObjectSpreadMode",
            "SampleRate",
            "ZoneGain",
            "ZoneId",
        ]),
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written
    // `Display` impl.
    //
    // `rist-runtime`'s spec/field enums: [`rist_runtime::RttEchoKind`]
    // (TR-06-1 §5.2.6), [`rist_runtime::ReportPart`] (the SR/RR that opens a
    // compound, RFC 3550 §6.1), the TR-06-2 tunnel fields (`RistVersion`,
    // `PskKeyLength`, `ProtocolType`, `PassphraseSlot`, `PskHeaderError`) and
    // the engine labels (`Role`, `TunnelState`, `DiscardReason`,
    // `KeyStanding`, `PskRefusal`). [`rist_runtime::Error`]
    // is a structured error type; `TunnelPayload`, `VsfPacket` and
    // `TunnelEvent` are data-carrying ADTs (a decoded message or event), not
    // labels; all are skipped.
    Crate {
        name: "rist-runtime",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        skip: &["Error", "TunnelPayload", "VsfPacket", "TunnelEvent"],
        expected: Some(&[
            "DiscardReason",
            "KeyStanding",
            "PassphraseSlot",
            "ProtocolType",
            "PskHeaderError",
            "PskKeyLength",
            "PskRefusal",
            "ReportPart",
            "RistVersion",
            "Role",
            "RttEchoKind",
            "TunnelState",
        ]),
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    //
    // Because the project-wide `Display` impl delegates to an inherent
    // `name() -> &'static str`, a present `Display` transitively guarantees
    // `name()` exists (it would not compile otherwise) — so this single coverage
    // check enforces the whole convention and catches the one thing the compiler
    // cannot: a brand-new `pub enum` that nobody labelled.
    Crate {
        name: "rmt-flute",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels.
        skip: &[
            // structured error type
            "Error",
            // data-carrying ADT (per-sub-type NORM_CMD fixed body), not a spec/field
            // label — `NormCmdType` (its discriminant) already carries the label.
            "NormCmdBody",
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (error / dispatch-wrapper enums that carry no spec label), and
    // fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    //
    // Because the project-wide `Display` impl delegates to an inherent
    // `name() -> &'static str`, a present `Display` transitively guarantees
    // `name()` exists (it would not compile otherwise) — so this single coverage
    // check enforces the whole convention and catches the one thing the compiler
    // cannot: a brand-new `pub enum` that nobody labelled.
    //
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (error / data-carrying ADT / wire-variant enums that carry no
    // spec label), and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display`
    // impl.
    //
    // Because the project-wide `Display` impl delegates to an inherent
    // `name() -> &'static str`, a present `Display` transitively guarantees
    // `name()` exists (it would not compile otherwise) — so this single coverage
    // check enforces the whole convention and catches the one thing the compiler
    // cannot: a brand-new `pub enum` that nobody labelled.
    Crate {
        name: "rtmp-runtime",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels.
        skip: &[
            // Structured `thiserror` error enum — no spec label.
            "RtmpError",
            // Structured `thiserror` URL-rejection enum for `target::RtmpTarget` — no spec label.
            "RtmpUrlError",
            // The engine contract's structured error and data-carrying event ADT.
            "EngineError",
            "Event",
            // The URL's scheme: a data-carrying discriminant (`Rtmp`, `Rtmps`,
            // `Other(String)` kept verbatim), not a fixed spec label set; the
            // error that carries it (`RtmpUrlError`) is skipped above.
            "Scheme",
            // What an incremental FLV caller should do with its buffer: a
            // control-flow answer, not a spec field with token labels.
            "ResyncDecision",
            // Data-carrying ADTs of an E-RTMP v2 message body ("Enhanced Video",
            // "Multitrack"): each variant holds the command or the tracks, and
            // `ExTracks` is generic over the track type.
            "ExTracks",
            "ExVideoBody",
            // E-RTMP v2 connect codec key: the wildcard or a FourCC the
            // variant holds, written with `to_text`; not a fixed label set.
            "CodecKey",
            // Data-carrying ADT (RTMP §7.1.4/§7.1.5, FLV §E.4.3.2/§E.4.2.2): each
            // variant holds that track's configuration (avcC, ASC, channel count).
            "PublishTrack",
            // Data-carrying ADT (RTMP §7.1.2, §7.1.4, §7.1.5): each variant holds
            // the message's bytes, so a static label would be lossy.
            "PublishMessage",
            // Data-carrying ADT (§8.2 AMF0 value types): each variant holds its own
            // payload (Number(f64), Utf8String<'a>, Object(..), ...), so a static
            // label would be lossy — callers match the typed variant instead. See
            // the doc comment on `Amf0Value` in amf0.rs for the full rationale.
            "Amf0Value",
            // Wire-variant ADT (§5.3.1.2 Chunk Message Header Type 0/1/2/3): each
            // variant holds a different set of resolved header fields, not a bare
            // spec label — `Fmt` (the 2-bit format selector) is the labelled
            // counterpart already carrying `name()`/`impl_spec_display!`.
            "MessageHeader",
            // Data-carrying event ADT `ServerSession::handle_data` surfaces to the
            // caller (Connected{app}/Publish{..}/Media{flv}/Eof) — not a spec label.
            "ServerEvent",
            // Data-carrying event ADT `ClientSession::handle_data` surfaces to the
            // caller (Connected/StreamCreated/Publishing/Error/Closed) — not a spec label.
            "ClientEvent",
            // Internal client state machine discriminant, not a spec label.
            "ClientState",
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (error / dispatch-wrapper enums that carry no spec label), and
    // fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    //
    // Because the project-wide `Display` impl delegates to an inherent
    // `name() -> &'static str`, a present `Display` transitively guarantees
    // `name()` exists (it would not compile otherwise) — so this single coverage
    // check enforces the whole convention and catches the one thing the compiler
    // cannot: a brand-new `pub enum` that nobody labelled.
    //
    // `rtp-packet`'s RFC 3550 core defines no spec/field enums (the wire format
    // is all struct fields — see `RtpPacket`/`HeaderExtension`). The optional
    // `rfc8285` feature adds one `pub enum`, `ExtensionElements` — a
    // data-carrying `profile_id` dispatch wrapper (one-byte vs. two-byte form),
    // in the same spirit as this workspace's `AnyTableSection`/`AnyDescriptor`
    // dispatch enums, not a spec/field label — so it is on the SKIP list below.
    // This test scans `src/` as plain text, so it covers `rfc8285.rs` even when
    // the feature is off.
    Crate {
        name: "rtp-packet",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels: the structured
        // error type has no spec label, and dispatch wrappers (like the `rfc8285`
        // feature's `ExtensionElements`, which dispatches on `profile_id` between
        // the RFC 8285 one-byte/two-byte forms) belong here. The `rtcp` module's
        // `RtcpPacketType`, `SdesItemType` and `RtcpPacket` enums all carry
        // `impl_spec_display!`; its `Error` is skipped by the same name.
        // `payload::st2110_20::Packing` is the packetiser's argument (General
        // carries the caller's payload budget), not a spec label; the §6.3
        // `PM` token is `fmtp::PackingMode`, which is labelled. `source::Verdict`
        // is the selector's decision and carries the packets that were held.
        skip: &["Error", "ExtensionElements", "Packing", "Verdict"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204), local
    // variant.
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has no `Display` impl. A present
    // `Display` here delegates to an inherent `name() -> &'static str` (it would
    // not compile otherwise), so this single check enforces the whole convention.
    //
    // `rtsp-runtime` is a standalone RTSP crate with no DVB dependency, so it does
    // **not** pull `broadcast_core::impl_spec_display!`; the spec/field enums
    // (`SessionState`, `LowerTransport`, `Delivery`) carry hand-written `name()` +
    // `Display` instead. This guard accepts either form.
    Crate {
        name: "rtsp-runtime",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels: the structured error
        // and the two data-carrying event ADTs whose variants hold payloads (a static
        // label would be lossy — callers match the typed variant instead).
        skip: &[
            "Error",       // structured thiserror error
            "EngineError", // the v1 engine contract's structured error
            "ClientEvent", // data-carrying ADT (Response/AuthRetry/MediaData)
            "ServerEvent", // data-carrying ADT (RequestAccepted/MethodNotValid/SessionSetup)
            // Reason enums for stringly-typed protocol errors (issue #2659).
            "TransportParseError",
            "HeaderSerializeError",
            "SessionParseError",
            "FrameError",
            // RTSP 2.0 server: what the host does or answers, and the errors.
            "ServerAction",
            "ServerAnswer",
            "MediaExtent", // holds the Media-Range; `name()` without a Display that would lose it
            "AnswerError",
            "ServerError",
            // A request of `v2::Server` that cannot be built, and `text/parameters` that cannot be read:
            // structured thiserror errors.
            "ServerRequestError",
            // The automatic version client's events and the error its constructor returns:
            // data-carrying ADT and a structured thiserror error.
            "AutoEvent",
            "AutoError",
            "DriveError",
            "ParameterError",
            "ParameterFault",
            "SdpParseError",
            // The typed RTSP message-parse failure `Error::MessageParse` carries (#2695).
            "MessageParseError",
            // The `Session` id source a `ServerSession` draws from (#2698): a
            // config choice, not a protocol token — its labels are `name()`-less
            // by design (a seed is not a spec field).
            "SessionIdSource",
            // `v2`: a structured thiserror reason, and the two ends of a range (a
            // generic data-carrying ADT; its `name()` labels only the form).
            "HeaderFault",
            "Interval",
            // `v2::Client`: what the host does and what happened, both data-carrying,
            // and a structured thiserror error.
            "Action",
            "Event",
            "ClientError",
            // `v2::Probe` and `v2::Router`: what the host does, what the router saw and what the
            // probe found, all data-carrying, and two structured thiserror errors.
            "ProbeAction",
            "ProbeError",
            "ProbeOutcome",
            "RouterAction",
            "RouterError",
            "RouterEvent",
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display`
    // impl. A present `Display` delegates to an inherent `name()`, so this one
    // check transitively enforces the whole convention (issue #806).
    //
    // Skip list:
    // - `Error` — structured `thiserror` error, not a spec/field label.
    // - `AnyOperation`, `AnySingleOperation` (`operations`) — the
    // `declare_operations!`-generated dispatch enums (this crate's
    // `AnyDescriptor` analogue), same reasoning as dvb-si's own
    // `AnyDescriptor`/`AnyTableSection` SKIP entries.
    // - `Timestamp` (`time`) — a data-carrying ADT (`Utc(UtcTimestamp)`,
    // `SmpteVitc(SmpteVitcTimestamp)`, …); callers match the typed variant, a
    // static label would be lossy.
    Crate {
        name: "scte104",
        scope: Scope::Crate,
        matcher: Matcher::Strict,
        skip: &["Error", "AnyOperation", "AnySingleOperation", "Timestamp"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (errors + `Any*` dispatch wrappers), and fails if any remaining
    // enum has neither `broadcast_core::impl_spec_display!(Name)` nor a hand-written
    // `Display` impl. A present `Display` delegates to an inherent `name()`, so it
    // transitively guarantees `name()` exists — this one check enforces the whole
    // convention and catches a new `pub enum` that nobody labelled.
    Crate {
        name: "scte35-splice",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        skip: &[
            "Error",
            "AnySpliceDescriptor",
            "AnyCommand",
            // DVB-TA (TS 103 752-1) carriage/dispatch ADTs, not spec/field-label enums:
            // they select between sub-structures rather than labelling a coded byte.
            "CompactScte35",
            "Scte35Carriage",
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has no `Display` impl. Every
    // non-skipped enum here gets its `Display` from
    // `broadcast_core::impl_spec_display!`, which requires an inherent
    // `name()` — so a present `Display` implies the whole convention is
    // satisfied.
    Crate {
        name: "srt-runtime",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels:
        skip: &[
            "Error",           // structured thiserror error
            "SrtPacket",       // data-carrying ADT (Data/Control payload)
            "ControlPacket",   // data-carrying ADT (one variant per control packet struct)
            "AckCif",          // data-carrying ADT (Full/Small/Light field sets)
            "LossListEntry",   // data-carrying ADT (Single/Range sequence numbers)
            "HandshakeOutput", // data-carrying ADT (handshake SM event, not a wire label)
            // Why an srt:// URL was rejected — a parse-error classification
            // (authority, latency, mode), not a spec token.
            "UrlRejection",
            // The connection's output channel: a payload or a damage report,
            // a data-carrying ADT, not a wire token.
            "SrtEvent",
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // `AssetSource` is a data-carrying dispatch enum (its variants hold a
    // `String` URI, not an enumerated wire token) — the same shape as
    // `timed-metadata::event::SourcePayload`, which the project also treats as
    // not a label. It is SKIPped for that reason, documented here rather than
    // rediscovered.
    //
    // `SnapMode`, `RestrictMode` (both `decision.rs`) and `SnapDirection`
    // (`splice.rs`) ARE spec/field-style token enums (`X-SNAP`/`X-RESTRICT`
    // wire tokens, and this crate's own splice-conditioning result
    // classification) and carry `name()` + `impl_spec_display!` like any other.
    Crate {
        name: "ssai-runtime",
        scope: Scope::PerFile,
        matcher: Matcher::Loose,
        skip: &["Error", "AssetSource"],
        expected: Some(&["SnapMode", "RestrictMode", "SnapDirection"]),
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (error / dispatch-wrapper enums that carry no spec label), and
    // fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    //
    // `st12-1` defines two public spec/field enums today: [`st12_1::FrameRate`]
    // (ST 12-1 Table 3's three flag-bit-position columns) and
    // [`st12_1::BinaryGroupUsage`] (Table 1's binary-group-usage
    // classification) — both carry `name()` + `impl_spec_display!`.
    Crate {
        name: "st12-1",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels: the structured
        // error type has no spec label.
        skip: &["Error"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written
    // `Display` impl.
    Crate {
        name: "st2022",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // `MergeError` is an error; `MergeOutput` is the merger's
        // data-carrying output ADT, not a label.
        skip: &["Error", "ExtensionItem", "MergeError", "MergeOutput"],
        expected: Some(&[
            "ClockFrequency",
            "FecUsage",
            "FrameRate",
            "FrameStructure",
            "MapStructure",
            "ReceiverClass",
            "SampleStructure",
            "Scrambling",
            "StreamClass",
            "TimestampRef",
            "VideoSourceId",
        ]),
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (error / dispatch-wrapper enums that carry no spec label), and
    // fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    //
    // Because the project-wide `Display` impl delegates to an inherent
    // `name() -> &'static str`, a present `Display` transitively guarantees
    // `name()` exists (it would not compile otherwise) — so this single coverage
    // check enforces the whole convention and catches the one thing the compiler
    // cannot: a brand-new `pub enum` that nobody labelled.
    Crate {
        name: "st291",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels: the structured
        // error type has no spec label, and any future dispatch wrappers belong here.
        skip: &["Error"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (error enums that carry no spec label), and fails if any
    // remaining enum has neither `broadcast_core::impl_spec_display!(Name)`
    // nor a hand-written `Display` impl.
    //
    // Because the project-wide `Display` impl delegates to an inherent
    // `name() -> &'static str`, a present `Display` transitively guarantees
    // `name()` exists (it would not compile otherwise) — so this single coverage
    // check enforces the whole convention and catches the one thing the compiler
    // cannot: a brand-new `pub enum` that nobody labelled.
    //
    // `st337` defines exactly one spec/field `pub enum`, [`st337::DataMode`]
    // (SMPTE ST 337 §7.2.4.3 Table 8), which carries `name()` +
    // `impl_spec_display!(DataMode)`. `data_type` is deliberately **not** an
    // enum (see `private/specs-verified/smpte/st337/st337.md` scope decision 3 — the type -> codec mapping is
    // registered in SMPTE ST 338, not independently verified here), so this
    // test also guards against a future contributor introducing an unlabelled
    // `data_type` enum without reading that decision first.
    Crate {
        name: "st337",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels: the structured
        // error type has no spec label.
        skip: &["Error"],
        expected: Some(&["DataMode"]),
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (error enums that carry no spec label), and fails if any
    // remaining enum has neither `broadcast_core::impl_spec_display!(Name)`
    // nor a hand-written `Display` impl.
    //
    // `st377-1` defines five public spec/field enums today:
    // [`st377_1::PartitionKind`], [`st377_1::PartitionStatus`] (Table 4),
    // [`st377_1::ItemLengthMode`] (§9.3 Note 1), [`st377_1::ReleaseType`]
    // (§4.3's `ProductVersion.release` enumeration), and
    // [`st377_1::StructuralSetKind`] (Table 17 — hand-written `Display` since
    // its `Unknown` catch-all carries a 2-byte payload the
    // `impl_spec_display!` macro's single-byte-payload form doesn't fit).
    // [`st377_1::BerLength`] (issue #1047) is a sixth public enum but is on
    // `SKIP` below — see its comment.
    Crate {
        name: "st377-1",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels: the structured
        // error type has no spec label. `BerLength` (issue #1047) is a
        // serialization-*form* control (a data-carrying ADT — one variant carries
        // the on-wire width), not a spec-defined named vocabulary.
        skip: &["Error", "BerLength"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    // A present `Display` delegates to an inherent `name()`, so it transitively
    // guarantees `name()` exists — this one check enforces the whole convention
    // and catches a new `pub enum` that nobody labelled.
    //
    // SKIP list rationale:
    // - `Error` — thiserror error enum, not a spec/field label enum.
    // - `SourcePayload` — data-carrying ADT (holds typed payload values, not a
    // spec field code), analogous to `Any*` enums in other crates.
    Crate {
        name: "timed-metadata",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        skip: &[
            "Error",         // thiserror error enum — not a spec/field label
            "SourcePayload", // data-carrying ADT — not a spec/field label
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204),
    // introduced in `transmux` by issue #580.
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    //
    // Because the project-wide `Display` impl delegates to an inherent
    // `name() -> &'static str`, a present `Display` transitively guarantees
    // `name()` exists (it would not compile otherwise) — so this single coverage
    // check enforces the whole convention and catches the one thing the compiler
    // cannot: a brand-new `pub enum` that nobody labelled.
    Crate {
        name: "transmux",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels. Each is one of:
        // a structured error; a dispatch/tag enum whose variants wrap full
        // structured payloads (not a flat spec code); a `clap` CLI argument enum; or
        // a data-carrying ADT whose variants hold arbitrary payloads (a static label
        // would be lossy and add nothing — use the typed variant instead).
        skip: &[
            // `segment_demux::TrackChange`: a data-carrying ADT (a track spec, or an
            // abandoned track and its reason), the fold of the stage's events, not a spec code.
            "TrackChange",
            // `mp4_demux::Mp4Input`: a data-carrying input ADT (`At { offset, bytes }`,
            // `Next(&[u8])`, `Eof`), the stage's own drive vocabulary, not a spec code.
            "Mp4Input",
            // `matroska_demux::MatroskaInput`: the same data-carrying input ADT
            // (`At { offset, bytes }`, `Next(&[u8])`, `Eof`) for the Matroska stage.
            "MatroskaInput",
            // `mux_stage::{MuxInput, MuxOutput}`: data-carrying ADTs (a track spec, a sample,
            // bytes, a segment), the muxer stages' drive vocabulary, not spec codes.
            "MuxInput",
            "MuxOutput",
            // `media::FragmentCut`: the caller-chosen fragment-close policy (a
            // data-carrying ADT, `AnchorKeyframe { track, target }`), a muxer
            // policy, not a spec-token label.
            "FragmentCut",
            // `rtp_align::AlignOut` (#2380): a data-carrying ADT (`Sample(TrackId, Sample)`),
            // the result of placing one sample, not a spec code.
            "AlignOut",
            // `display_track::ActivationOutcome` (display-geometry Phase 2): what one
            // access unit did to the tracker (a data-carrying ADT, `Changed { .. }`);
            // not a spec code and never rendered to a user.
            "ActivationOutcome",
            // `ts_hls::UpdateTrackOutcome` (issue #1425): a data-carrying ADT for
            // the result of `update_track` (Changed/Unchanged), not a spec code.
            "UpdateTrackOutcome",
            // `mpeg2_display::Mpeg2Outcome` (display-geometry Phase 3b): the same
            // shape for MPEG-2 (a data-carrying ADT), not a spec code.
            "Mpeg2Outcome",
            // `display_track::TrackCodec` (display-geometry Phase 2): which
            // parameter-set syntax a demuxer's tracker follows (AVC / HEVC), a
            // routing choice, not a wire label.
            "TrackCodec",
            // `validate::SegmentOrigin` (#2721): where a segment's timing came
            // from (this crate's IR or elsewhere), a provenance choice, not a
            // wire label.
            "SegmentOrigin",
            // `live_join::JoinDecision`/`JoinState` (issue #1162 R4): data-carrying
            // state ADTs (`Drop(DropReason)`, `JoinPoint(RapKind)`, `Joined { .. }`),
            // not spec-token labels; their leaf enums `DropReason`/`RapKind` carry
            // `name()` + `impl_spec_display!`.
            "JoinDecision",
            "JoinState",
            // `ir::SubtitleSampleEntry` (issue #1186): a data-carrying ADT holding the
            // whole parsed `stpp`/`wvtt` sample entry; its format label is
            // `SubtitleFormat` (which carries `name()` + `impl_spec_display!`).
            "SubtitleSampleEntry",
            // errors (Display comes from `thiserror`'s derive or a hand-written
            // human-readable message, not a spec-token label)
            "Error",
            "FlvError",
            "RtmpFlvError",
            "CliError",
            // `dash_parse::DashParseError`: the only variant left is
            // `InvalidDuration`, a structured parse error labelled via a
            // hand-written `Display` impl (matching `FlvError`), not the
            // spec-token convention.
            "DashParseError",
            // `smooth_parse::SmoothParseError` (issue #759 T1): a structured parse
            // error, labelled via a hand-written `Display` impl (matching
            // `FlvError`), not the spec-token convention — already satisfied by that
            // `Display` impl, listed here for the same documentation reason.
            "SmoothParseError",
            // clap CLI argument enum (labels are the `--format` strings, owned by
            // `clap::ValueEnum`, not this convention)
            "FormatArg",
            "EncryptSchemeArg",
            // data-carrying ADTs: every variant wraps a distinct structured payload
            // (a full sample-entry/box/config/value type), so a flat label would be
            // lossy — the typed variant *is* the label.
            "CodecConfig",
            "DemuxEvent",
            // `ir::SampleTiming` (#2688): a data-carrying ADT (`Timed { dts, pts,
            // duration }` / `DurationOnly { duration }`), not a spec-token label.
            "SampleTiming",
            // `rtp_stream::RtpLossEvent` (issue #779): a data-carrying ADT, same
            // shape as `DemuxEvent` above — each variant wraps distinct structured
            // fields (track/ssrc/sequence numbers), not a flat spec-defined code.
            "RtpLossEvent",
            // `rtp::RtpTimingWarning` (audit r04-W29): the same shape — a variant
            // carries the stream index and the two timestamps that disagreed, which a
            // flat label could not express.
            "RtpTimingWarning",
            // `LlHlsSegmenter`'s `Stage::Out` (media plane step 2e-2): a dispatch
            // enum wrapping two full structured payloads (`PartInfo`/`SegmentInfo`),
            // same shape as `DemuxEvent` above — not a spec-defined flat code.
            "LlHlsStageOutput",
            "Output",
            "ProtocolControl",
            "AmfValue",
            // `cenc_encrypt` (#564) config enums: `IvGen` carries either a scalar
            // counter base or a full caller-supplied IV list (data-carrying ADT, like
            // `CodecConfig` above); `SubsamplePolicy` is a plain behaviour switch, not
            // a spec-defined wire code, so a `name()`/`Display` label would be
            // fabricated rather than transcribed from a spec table.
            "IvGen",
            "SubsamplePolicy",
            // `payload::PayloadScalar`: a data-carrying value ADT (text, integer,
            // bytes, …) a payload plug-in reads out of a sample; a flat spec token
            // would be lossy and the typed variant *is* the label.
            "PayloadScalar",
        ],
        expected: None,
        min_enums: None,
    },
    Crate {
        name: "isobmff",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        skip: &[
            // errors: Display comes from thiserror, not a spec-token label.
            "Error",
            // data-carrying ADTs (a full box body or a subsample descriptor in a
            // variant), not flat spec codes.
            "SgpdEntry",
            // `NaluGroupChild` (#5307): dispatch enum over the child boxes of
            // a primary `scif`/`mvif` entry, each variant wrapping a full
            // structured box or raw bytes, not a flat spec code.
            "NaluGroupChild",
            // `TrackFragment`: a track's samples or an empty time, each variant a
            // whole struct, not a spec code.
            "TrackFragment",
            "SubsV2Source",
            "TrafChild",
            "MoofChild",
            // `DataEntry` (#1908): dispatch enum over the `dref` entry boxes
            // (`url `, `urn `, `imdt`, `snim`), each variant wrapping a full
            // structured box, not a flat spec code.
            "DataEntry",
            // `WvttSampleBox`: a data-carrying ADT of the boxes of a `wvtt` media
            // sample (`vttc` / `vtte` / `vtta` / other), not a spec label.
            "WvttSampleBox",
            // A descriptor or object-descriptor member: every variant wraps a
            // distinct structured descriptor, not a flat spec code (its
            // `DescriptorTag` names the code).
            "Descriptor",
            "ObjectDescriptorMember",
            // An `alac` entry or `wave` child: every variant wraps a distinct
            // box (the cookie's full box, the `wave` atom, an opaque box).
            "AlacChild",
            // A `stsd` entry or `stbl` child: every variant wraps a distinct
            // structured box, so the typed variant *is* the label.
            "SampleEntryChild",
            "SampleEntryVariant",
            "StblChild",
            // `QuickTimeSound`: a data-carrying ADT over the version 1 and
            // version 2 sound-description extensions, not a flat spec code.
            "QuickTimeSound",
            // `writer::SampleEntry`: a typed sample entry or a raw entry's
            // box bytes, a data-carrying ADT in the writer's input, not a
            // spec/field value decoded from the wire.
            "SampleEntry",
            // Reader configuration choices (`SampleOrder`, `Source`, `Mode`)
            // and the reader's data-carrying step ADT (`Step`), not wire codes.
            "SampleOrder",
            "Source",
            "Mode",
            "Step",
            // Progressive writer policy and data: `Interleave` and `Sink` are
            // caller choices (a chunk length or a buffer cap), not spec codes;
            // `SampleSizes` is a data-carrying ADT over the three `stsz`/`stz2`
            // wire forms.
            "Interleave",
            "Sink",
            "SampleSizes",
            // Blocking driver errors and steps: a structured error (Display
            // from thiserror) and a data-carrying step ADT, not spec codes.
            "Advance",
            "DriverError",
            "DriverStep",
            // The MP4RA coverage selector: a category of registered code
            // (box, sample entry, brand, handler, ...), not a four-CC or a
            // field value decoded from the wire.
            "TypedKind",
            // `TransformBase`: which base class a protected or incomplete
            // sample entry extends (plain `SampleEntry` vs the volumetric
            // visual variant), a structural choice, not a wire token.
            "TransformBase",
            // Typed metadata ADTs: every variant wraps a distinct structured
            // value (a text value and its locale, a chapter list, an unknown
            // box), so the variant *is* the label; `MetaFlavor` is a
            // detection result (ISO full box vs QuickTime bare `meta`), not a
            // spec/field code. `ItemKey` has no `name()` (a keyed item's label
            // is a runtime string), so its `Display` prints the key itself
            // instead of a static token.
            "ItemKey",
            "TextLocale",
            "MetadataItem",
            "IlstItemChild",
            "MetaChild",
            "MetaFlavor",
            "UdtaChild",
            // The still-image item layer: `ItemProperty` and `DerivedImage`
            // are data-carrying ADTs over structured boxes/bodies, and
            // `ItemStep`/`ReemitOp` are the reader's step and the writer's
            // re-emit run, not spec/field codes.
            // The tier 3/4 containers and step views: every variant wraps a
            // distinct structured box (or a borrowed typed entry), so the
            // variant *is* the label; none is a flat spec/field code.
            "AudioElementChild",
            "MediaInformationHeader",
            "MetadataKeyChild",
            "TimedMetadataEntry",
            "ItemProperty",
            "DerivedImage",
            "ItemStep",
            "ReemitOp",
            "MetaChild",
            // The 2025 still-image additions: a data-carrying ADT over a
            // quaternion or an opaque rotation struct, the region geometry
            // variants, the typed group bodies and the integrity box variants
            // are structured values, not flat spec/field codes.
            "CameraOrientation",
            "RegionGeometry",
            "ImageGroupBody",
            "IntegrityBox",
            // The tier 5 hint-track and file-delivery containers: every
            // variant wraps a structured box (or holds constructor bytes),
            // so the variant *is* the label; none is a flat spec token.
            "HintInformationChild",
            "HintStatisticsChild",
            "RtpEntryChild",
            "Mpeg2TsEntryChild",
            "FdHintEntryChild",
            "SrtpProcessChild",
            "HintSampleEntry",
            "RtpConstructor",
            "FdConstructor",
            "FiinChild",
            "PartitionEntryChild",
            "LctHeaderExtension",
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display`
    // impl. A present `Display` delegates to an inherent `name()`, so this one
    // check transitively enforces the whole convention (issue #806).
    //
    // Skip list:
    // - `Error` — structured `thiserror` error, not a spec/field label.
    // - `PcrRestamp` (`ops::pcr_restamp`), `PidFilter` (`ops::pid_filter`),
    // `Stuffing` (`ops::stuffing`) — data-carrying operation-config ADTs
    // (`FromBitrate { bitrate }`, `Keep { pids }`, `PadTo { rate }`, …)
    // selecting which conditioning op runs and its parameters; not a
    // spec/field value decoded from the wire, so a static label would add
    // nothing over the typed variant.
    Crate {
        name: "ts-fix",
        scope: Scope::Crate,
        matcher: Matcher::Strict,
        skip: &[
            "Error",
            "PcrRestamp",
            "PidFilter",
            "Stuffing",
            "ForeignPtsEvent",
        ],
        expected: None,
        min_enums: None,
    },
    Crate {
        name: "ts-remux",
        scope: Scope::Crate,
        matcher: Matcher::Strict,
        skip: &["Error", "ConfigError"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display`
    // impl. A present `Display` delegates to an inherent `name()`, so this one
    // check transitively enforces the whole convention.
    //
    // Skip list:
    // - `Error` (`client::error`) — structured `thiserror` error, not a spec/
    // field label.
    // - `TokioError` (`client::tokio_client`) — same: a structured IO-adapter
    // error.
    // - `Output` (`client::output`) — a data-carrying ADT (`Init(Vec<u8>)`,
    // `Samples { track_id, samples }`, …); callers match the typed variant,
    // a static label would be lossy.
    // - `Action` (`client::action`) — data-carrying dispatch ADT (`FetchPlaylist
    // { url, blocking, skip }`, …), same reasoning as `Output`.
    // - `ResourceId` (`client::action`) — data-carrying identity ADT (`Part {
    // msn, part }`, …), not a fixed spec label set.
    // - `HlsRequest` (`server::engine`) — data-carrying dispatch ADT
    // (`Playlist { track_id, query }`, `Resource { name }`), same reasoning
    // as `Action`/`ResourceId` (plan step 4).
    // - `HlsBody` (`server::engine`) — data-carrying outcome ADT
    // (`Playlist(String)`, `Resource(Bytes)`), same reasoning as `Output`
    // (plan step 4).
    // - `HlsOriginBuildError` (`server::engine`) — structured `thiserror` error
    // (issue #873's `HlsOriginBuilder::build`), not a spec/field label.
    // - `HlsMasterError` (`server::engine`) — structured `thiserror` error
    // (`HlsOrigin::master_playlist`), not a spec/field label.
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list, and fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display`
    // impl. A present `Display` delegates to an inherent `name()`, so this one
    // check transitively enforces the whole convention (issue #806).
    //
    // Skip list:
    // - `Error` — structured `thiserror` error, not a spec/field label.
    // - `InlineContent` — a data-carrying ADT with typed variants (Text, Span, Br);
    // callers match the typed variant; a static label would be lossy.
    // - `AnimationChild` — a data-carrying ADT with typed variants.
    // - `MetadataChild` — a data-carrying ADT with typed variants.
    // - `TimeExpression` — a data-carrying ADT with different time forms;
    // callers match the variant; a static label would be lossy.
    // - `WallclockForm` — a data-carrying ADT with typed variants.
    // - `UnknownNode` — a data-carrying ADT (element child vs text node) inside
    // an [`UnknownElement`] subtree; callers match the variant; a static label
    // would be lossy (#1110/TT-W1).
    Crate {
        name: "ttml-subtitle",
        scope: Scope::Crate,
        matcher: Matcher::Strict,
        skip: &[
            "Error",
            "InlineContent",
            "AnimationChild",
            "MetadataChild",
            "TimeExpression",
            "WallclockForm",
            "UnknownNode",
        ],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // Scans this crate's `src/` for every `pub enum`, subtracts a documented
    // skip-list (error / dispatch-wrapper enums that carry no spec label), and
    // fails if any remaining enum has neither
    // `broadcast_core::impl_spec_display!(Name)` nor a hand-written `Display` impl.
    //
    // Because the project-wide `Display` impl delegates to an inherent
    // `name() -> &'static str`, a present `Display` transitively guarantees
    // `name()` exists (it would not compile otherwise) — so this single coverage
    // check enforces the whole convention and catches the one thing the compiler
    // cannot: a brand-new `pub enum` that nobody labelled.
    Crate {
        name: "ule",
        scope: Scope::Crate,
        matcher: Matcher::Loose,
        // Enums that are intentionally **not** spec/field labels: structured errors.
        skip: &["Error"],
        expected: None,
        min_enums: None,
    },
    // Drift-guard for the spec/field-enum label convention (issue #204).
    //
    // webrtc-runtime's public enums are state-machine types (State, Event) and a
    // structured error — those are skipped from the label convention, as are the uninhabited `Whip`/`Whep` direction markers of the shared session engine. The HTTP
    // `Method` the WHIP/WHEP state machines used to declare themselves is now
    // `http::Method` (re-exported), so no wire-token enum of that kind is left in
    // this crate.
    //
    // This guard checks **per file**, not over the whole crate concatenated:
    // `impl_spec_display!(Name)` resolves `Name` in the module it is invoked from,
    // so per-file is the semantically correct scope.
    //
    // `media::transport::MediaEvent` (feature `media`) is likewise skipped: it is
    // a data-carrying dispatch enum (some variants hold a whole `DecryptedRtp` or
    // `rtp_packet::rtcp::CompoundPacket`), the same shape as WHIP/WHEP's own `Event` —
    // not a spec/field label. `media::transport::SetupRole` is NOT skipped: its
    // three variants are the literal SDP `a=setup` tokens (RFC 8842 §4.1), so it
    // carries `name()` + `impl_spec_display!`. Likewise `sdp::Direction` (the
    // `a=recvonly`/`a=sendonly` tokens) and `sdp::CodecAttributeName` (the
    // `a=rtpmap`/`a=fmtp`/`a=rtcp-fb` attribute names).
    Crate {
        name: "webrtc-runtime",
        scope: Scope::PerFile,
        matcher: Matcher::Loose,
        skip: &[
            "Error",
            "Event",
            "State",
            "MediaEvent",
            "Whip",
            "Whep",
            "MediaError",
            // The token-free session driver's dispatch types (src/session_driver.rs):
            // what the driver reports and asks of its handler, not spec tokens.
            "EndReason",
            "Trigger",
            "LivenessRule",
            "IceOp",
            "ControlCommand",
        ],
        expected: Some(&[
            "SetupRole",
            "Direction",
            "CodecAttributeName",
            "IceConnectionState",
            "AuthFailure",
        ]),
        min_enums: None,
    },
];
