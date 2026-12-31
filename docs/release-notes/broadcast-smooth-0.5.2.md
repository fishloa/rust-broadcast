# broadcast-smooth 0.5.2

_Released 2026-12-30._

For code that reads or writes Smooth Streaming manifests: attributes the model used to drop are now kept, `@LookaheadCount` is read as the specification names it, and a long namespace URI no longer costs memory.

## Security

**Bounded namespace text.** A long namespace URI in a manifest is no longer copied for every element and prefixed attribute below it (#5214).

## New

- The attributes of MS-SSTR §2.2.2 the model dropped: `ProtectionHeader@SystemID` (`Protection::system_id`, `Protection::further_headers`), `StreamIndex@MaxWidth`/`MaxHeight`/`DisplayWidth`/`DisplayHeight`/`ParentStreamIndex`/`ManifestOutput`, and `QualityLevel@NALUnitLengthField`. An unprefixed attribute the specification does not define (`VendorExtensionAttribute`) on `SmoothStreamingMedia`, `StreamIndex` or `QualityLevel` is kept in `extra_attributes` and written back; foreign-namespace attributes are still dropped (#5284).

## Fixed

- `SmoothStreamingMedia@LookaheadCount` is read as well as `LookAheadFragmentCount`; the writer keeps `LookAheadFragmentCount` (#5284).

## Changed

- Documentation: the standards table says what of each standard can be used, whether that part is read or written, and what is still missing (#5269).

## Upgrading

No API break.

---

Published from tag `broadcast-smooth-v0.5.2`.
