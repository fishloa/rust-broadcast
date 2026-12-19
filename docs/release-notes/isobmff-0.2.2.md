# isobmff 0.2.2

_Released 2026-12-19._

The last layouts that were written from drafts are grounded on evidence, and the docs say exactly what each was verified against (#4548).

## Highlights

- **stpp / wvtt and the WebVTT cue boxes**: verified against the MPEG conformance files `16_vtt.mp4` and `19_ttml.mp4` and GPAC 26.07; `vlab` has one source and is carried opaque.
- **MPEG-H `mhaC` and its sample entries**: verified against a real fragmented MP4 and `MP4Box -diso`, both directions.
- **Uncompressed video** (`uncv`, `uncC`, `cmpd` and five more): still typed, documented as resting on GPAC alone (#5086 tracks a second source).
- **MIAF brands** from the MP4 Registration Authority and real Apple HEIF files; **V3C** identifiers only.

## Upgrading

Technically breaking, shipped as a patch under the rule for items first published in December 2026: `registered::Brand` drops `MiHD`, `MiHR`, `MiHH` and `MiHX`, four MIAF brands only a draft named. Those four-CCs now read as `Brand::Other`; match on `Brand::Other` if you relied on them.
