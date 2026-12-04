# broadcast-codec 0.1.0

_Released 2026-12-04._

This is the first release of `broadcast-codec`, the codec seam a muxing pipeline or application plugs an outside codec library into. It defines a raw frame vocabulary and object-safe, sans-IO `Decoder`/`Encoder` traits, plus a provider registry the application builds as a value: no adapter and no static registry ships here. There is no earlier published version to migrate from, and this release is non-breaking for a new caller. The first version is 0.x and expected to change; it is `no_std` + `alloc` and depends only on `broadcast-core`.

## Highlights

- `CodecId`, `CodecParameters`, `Packet`, `AudioFrame`, `VideoFrame`, `Frame` and `CodecError` are the vocabulary exchanged with an adapter. Frame fields are private and reached through checked constructors and accessors.
- `CodecProvider` is the trait one adapter implements: name, `info`, descriptors, `make_decoder`/`make_encoder`, and an opt-in `probe`. `CodecDescriptor::profiles` states which `CodecProfile` variants an implementation handles; an empty list states nothing, a stated list excludes other profiles.
- `Registry` is a value built with `with`, `prefer`, `fallback` and `select_with`. `candidates_for` and `encoder_candidates_for` apply the profile clause; `rejected_for` and `encoder_rejected_for` say why a candidate was removed. A selector that names a removed candidate is an error, never a silent switch.
- `Preference` has a text form with an optional profile (`h264/high10=libav`, `dec:aac/he=oxideav:fdk`) and `parse_preferences` reads a comma-separated list. `Fallback::{Strict, NextCandidate}` chooses what happens when a preferred implementation is unavailable.
- `CodecProfile` keys a stream, an encoder request and a descriptor to the same spec-named variant, with `h264/high10` and `aac/lc` text forms. No profile identifier number lives here; mapping one is the bitstream parser's or adapter's job.
- `CodecParameters::initial_padding`/`trailing_padding` carry a lossy audio stream's gapless trim, and `pre_roll` states the decoder fill a seek or splice needs. `Packet` and `AudioFrame` carry per-packet `trim_start`/`trim_end`; `TrimStage` applies each trim once and adjusts timestamps.
- `DecoderDelay`/`DecoderTrim` let a descriptor state whether an implementation applies the container's trim itself and what output delay it has; `Registry::trimmed_decoder` wraps it only when needed. `Decoder::output_delay`, `discontinuity` and `reconfigure` cover the rest of the lifecycle.
- `ConfigurationRecord::{Absent, OutOfBand, InBand}` and `CodecId::requires_configuration_record` say where an encoder writes its configuration record, so empty extradata is not confused with in-band configuration.
- `ProviderInfo`, `Availability`, `Probe`, `InventoryEntry` and `render_inventory` give a run-time inventory with adapter and library versions and the library's own licence. `Registry::inventory` never probes unless asked, because opening a hardware codec has a cost.
- `pcm_passthrough`, `drain_contract` and `registry` examples show the traits and the selection rules.

```rust
use broadcast_codec::parse_preferences;

let preferences = parse_preferences("enc:h264/high10=beta:h264_hw, dec:aac=alpha")?;
```

## Breaking changes and migration

No published version of this crate exists; the entries below describe changes made while shaping the first release, not an upgrade from an earlier tag.

- `broadcast_codec::Timescale`, a re-export of `broadcast_core::timescale::Timescale`, is deleted: import it from `broadcast_core`.
- `CodecDescriptor::profiles` is `&[CodecProfile]` rather than `&[String]`; `with_profiles` takes an iterator and returns `Result<Self, ProfileError>` so a descriptor cannot name another codec's profile.
- `CodecDescriptor` has one typed `trim` field instead of the `trims` flag: `DecoderTrim::Caller(DecoderDelay)` or `DecoderTrim::Implementation`; `with_trim`/`trim` replace `with_trims`/`applies_trim`. `Decoder` gained `output_delay` and `discontinuity`; `render_inventory` gained a delay column.
- `CodecProvider` has a required `info` method; every adapter must say who it is and under what terms. `probe` defaults to `Availability::Unknown`.
- `CodecError`'s message-bearing payloads are `Cow<'static, str>` rather than `&'static str`, so it is no longer `Copy` and its `refused`/`failed`/`unsupported` constructors are no longer `const`. Struct-like variants are `#[non_exhaustive]`: match with `..` and build through the type's constructors.
- `Registry::prefer` replaces an earlier preference for the same codec, profile and direction, so a profiled preference and a bare one for the same codec now coexist. The selection rule gained a profile clause ahead of the fallback rules (rule 4); `candidates` keeps its signature and reports order alone.
- `CodecId::Vp8` is new on the `#[non_exhaustive]` enum, with a `vpcC` configuration record and no named profile. `CodecId::Other` gained the `other:<8 hex digits>` text form for a format the enum does not name.

## Fixed

No fixes were recorded for this release; the entries above are the seam, registry and trim work.

## Full changelog

This crate has never been published: there is no earlier release to migrate from, so nothing here is a breaking change for a caller, and the entries record how the first release came to be what it is.

### Added

- `CodecParameters::pre_roll`/`with_pre_roll`: the samples a decoder must
  consume after a seek or a splice before its output is correct, carried as a
  decoder requirement rather than a trim.
- `TrimStage::with_decoder_delay`: the front becomes the container's initial
  padding plus the decoder's declared delay, and the tail shrinks by the same
  amount. `Registry::trimmed_decoder` applies its descriptor's declaration, and
  the wrapper drops the decoder's settling output for `pre_roll` after a reset,
  a reconfiguration or a `discontinuity`.
- `Decoder::reconfigure`, which adopts new `CodecParameters` mid-stream after
  the caller has drained: a decoder that still holds a frame refuses with
  `CodecError::Full`, and one that cannot adopt the new parameters returns
  `CodecError::CannotReconfigure` so the caller can build a fresh decoder. The
  default implementation is that refusal, so existing implementations keep
  compiling. `CodecError` gains the `CannotReconfigure` variant with a
  `cannot_reconfigure` constructor, and `TrimStage`'s wrapper forwards the call
  and rebuilds its trim from the new parameters.
- `CodecParameters::configuration_record` and `ConfigurationRecord`
  (`Absent`/`OutOfBand`/`InBand`), with `with_in_band_configuration`: an
  encoder that writes its configuration record inside its first access unit
  says so instead of reporting empty extradata. `with_extradata` now states
  `OutOfBand`, `with_no_configuration_record` clears it again, and
  `CodecId::requires_configuration_record` says which codecs need one at all
  (MPEG-2 video, MPEG audio, PCM and an unnamed format do not). The
  per-`CodecId` form of the record is documented on `CodecParameters` and on
  `Encoder::parameters`.
- `CodecParameters::initial_padding`/`with_initial_padding` and
  `trailing_padding`/`with_trailing_padding`: a lossy audio stream's gapless
  trim, in samples per channel. `initial_padding` is 0 when there is none or the
  container does not say; `trailing_padding` is `None` when the container does
  not say. Both builders refuse video parameters with `PaddingError::Video`.
- `Packet::trim_start`/`trim_end` and `AudioFrame::trim_start`/`trim_end` with
  their builders and accessors: per-packet gapless trim, and its provenance on
  the frame the packet decoded to.
- `CodecDescriptor::with_trim`/`trim`: whether an implementation applies the
  container's trim itself, and its own output delay when it does not. A decoder
  returns every decoded sample, untrimmed, unless its descriptor names
  `DecoderTrim::Implementation`; the rule is stated at the crate root and on
  `Decoder::receive`.
- `TrimStage`, which applies a stream's initial and trailing padding and each
  frame's own trim once, for every adapter and caller; it adjusts each frame's
  timestamp by the samples removed from its front, drops frames that become
  empty, and holds back at most the trailing padding plus one frame until
  `finish`. `Registry::trimmed_decoder` returns the selected decoder unchanged
  when its descriptor trims, and otherwise wraps it so `receive` goes through a
  `TrimStage`.
- `EncoderConfig::pixel_format`/`with_pixel_format` and
  `sample_format`/`sample_layout`/`with_sample_format`: the storage a caller
  asks an encoder to produce (a picture's pixel format, or an audio frame's
  sample format and layout). `None` leaves the choice to the provider, which
  states the format it produces.
- Initial contents: `CodecId`, `CodecParameters`, `AudioParameters`,
  `VideoParameters`, `Packet`, `AudioFrame`, `AudioSamples`, `ChannelLayout`,
  `SampleLayout`, `Frame`, `VideoFrame`, `VideoPlane`, `VideoStorage`,
  `PixelFormat`, `ColourDescription`, `CodecError`, the object-safe sans-IO
  `Decoder`/`Encoder` traits, and a `Timescale` re-export so an adapter builds
  `CodecParameters` without a separate `broadcast-core` dependency.
- `PixelFormat` variants for 12-bit 4:2:0/4:2:2/4:4:4 and 10/12-bit monochrome,
  with their plane geometry.
- `ContentLightLevel`, `MasteringDisplay` and `ItuT35` metadata, carried by
  `VideoFrame` through `with_content_light`, `with_mastering_display` and
  `with_itu_t35`.
- `pcm_passthrough`, `drain_contract` and `registry` examples.
- Providers and the registry: `CodecProvider` (the object-safe trait one
  adapter implements), `CodecDescriptor`, `CodecId`, `Direction`,
  `SampleFormat`, `EncoderConfig` (typed settings plus ordered
  provider-specific options), `Registry` (a value the application builds, with
  `prefer`, `fallback` and `select_with`), `Preference` applied to one or both
  directions, `Fallback::{Strict, NextCandidate}`, and the text form
  `Preference: FromStr`/`Display` with `parse_preferences` for a
  comma-separated list. The whole selection rule is stated at the crate root
  and pinned by one test per clause.
- `CodecId::from_name`, the textual inverse of `CodecId::name`: `h264` and
  `H.264` name the same codec.
- A run-time inventory: `ProviderInfo` (the adapter's name and version, the
  underlying library and its version, the library's licence as the library or
  its manifest states it, and free-text notes) returned by
  `CodecProvider::info`, and `Registry::providers` for every provider in
  registration order; `CodecDescriptor::profiles` for the codec variants an
  implementation handles; `Availability` and `Probe` for whether an
  implementation opens here, `CodecProvider::probe` (defaulting to unknown)
  and `Registry::inventory`, which never probes unless asked; `InventoryEntry`
  with its one-line `Display`; and `render_inventory`, which renders a whole
  inventory as a plain table. The `registry` example prints it.
- `CodecId::Other` now has a text form, `other:<8 hex digits>` (lower case),
  accepted by `CodecId::from_name` and written by the preference text form, so
  a format the enum does not name can be preferred and listed. `other` alone is
  still an unknown codec.
- `CodecProfile`, the typed codec-variant key the stream and the implementation
  share: H.264, HEVC, VVC, AV1, VP9, MPEG-2 video and AAC profiles named as
  their specifications name them, plus `Other { codec, tag }`. `codec()` says
  which codec a profile belongs to, `token()`/`from_token` are the text form
  (`h264/high10`, `aac/lc`, `other:00000007/deadbeef`) and `profile_token()` is
  the profile half for a table that already names the codec. No profile
  identifier number is in this crate: mapping one to a variant is the bitstream
  parser's and the adapter's job.
- `CodecParameters::profile`/`with_profile` and
  `EncoderConfig::profile`/`with_profile`: the profile a stream is in and the
  profile an encoder is asked to produce, refused with `ProfileError` when the
  profile belongs to another codec.
- `CodecProvider::profiles` (defaulting to the union over the provider's
  descriptors, first-seen order, no duplicates) and `Registry::profiles`, which
  attributes each profile to the providers that state it.
- `Registry::candidates_for` and `Registry::encoder_candidates_for`, which
  apply the new profile clause, and `Registry::rejected_for` and
  `Registry::encoder_rejected_for`, which report each removed candidate and why
  (`ProfileRejection`).
- The preference text form gained an optional profile: `h264/high10=libav`,
  `dec:aac/he=oxideav:fdk`. `Preference::with_profile` builds one, and
  `PreferenceError::UnknownProfile` names a profile token that names none of
  the codec's profiles. A profiled preference applies only to streams of that
  profile and outranks one for the bare codec.

### Changed

- `broadcast_codec::Timescale` (a re-export of `broadcast_core::timescale::Timescale`) is deleted: import it from `broadcast_core`.
- `CodecId::Vp8` is new (`#[non_exhaustive]` enum): `name()` is `VP8`, its configuration record is a `vpcC` box body, and it carries no named profile.
- `CodecDescriptor` states one typed `trim` field instead of the `trims` flag:
  `DecoderTrim::Caller(DecoderDelay)` means the caller applies the container's
  gapless trim and also discards the implementation's own output delay;
  `DecoderTrim::Implementation` means the implementation has already applied
  the container's trim. `with_trim`/`trim` replace
  `with_trims`/`applies_trim`. `DecoderDelay` states the delay as
  `Declared(n)` (zero means the implementation compensates), `PerStream` or
  `Unknown`; `Decoder` gains `output_delay` (a defaulting accessor for the
  instance's delay) and `discontinuity` (a defaulting notification that the
  timeline broke).
- `render_inventory` gains a delay column, so the pinned table grows by one
  column.
- `CodecDescriptor::profiles` is `&[CodecProfile]` rather than `&[String]`, and
  `with_profiles` takes an iterator and returns `Result<Self, ProfileError>`, so
  a descriptor cannot state a profile another codec owns. Empty still means
  "not stated", not "all".
- The selection rule gained a clause (now rule 4, ahead of the fallback rules):
  a candidate that states profiles without the stream's profile is removed, and
  the remaining rules number 5 to 7. `Registry::candidates` keeps its signature
  and reports the order alone; `candidates_for`/`encoder_candidates_for` apply
  the clause. A selector or preference that picks a removed candidate is an
  error naming it, never a silent switch to another.
- `Registry::prefer` replaces an earlier preference for the same codec, profile
  and direction, so a profiled preference and a bare one for the same codec now
  coexist instead of replacing each other.
- `CodecProvider` gained a required `info` method: every adapter must say who
  it is and under what terms. `CodecProvider::probe` has a default answer of
  `Availability::Unknown`, so probing is opt-in.
- `CodecError`'s message-bearing payloads are `Cow<'static, str>` rather than
  `&'static str`, so the registry can name the provider, implementation or
  codec it refused at run time. `CodecError` is no longer `Copy`; the
  `refused`/`failed`/`unsupported` constructors take `impl Into<Cow<'static,
  str>>` and are no longer `const`.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

---

Published from tag `broadcast-codec-v0.1.0`.
