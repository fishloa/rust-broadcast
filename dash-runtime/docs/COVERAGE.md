# dash-runtime coverage

## Standards supported

| Standard | Edition | Scope | Status | Notes |
|---|---|---|---|---|
| ISO/IEC 23009-1 | 2026 (6th ed.) | 5.3.1-5.3.7 MPD, Period, AdaptationSet, Representation | Full (consumed) | `Preselection`, `EventStream`, `ServiceDescription`, `Resync` are flagged, not modelled |
| | | 5.3.9 Segment information, 5.3.9.4 templates, 5.3.9.5 derivation, 5.3.9.6 timeline | Full | `$Number$` is `startNumber + k - 1` (see DESIGN section 11); `$Time$` uses the raw `S@t` even with a non-zero `@presentationTimeOffset` (documented choice) |
| | | 5.3.9.7 Segment Sequences (`SegmentTemplate@k`, `S@k`, `$SubNumber$`) | Full, real fixture | livesim2 `k-subnumber-number` and `k-subnumber-timeline` snapshots; each Partial Segment gets its own URL, sequence `$Time$` and availability |
| | | 5.3.9.7 case 3: nested `P@ssp` (Segment Sequences of Segment Sequences) | Refused: spec contradiction | 5.3.9.7.1 case 3 against Table 25 (VERIFICATION.md section 4); typed `Unsupported::NestedSegmentSequencePattern`, the Representation is dropped; open upstream as https://github.com/MPEGGroup/DASHSchema/issues/175 |
| | | 5.3.9.7 `S@ssp` with `Pattern`/`P@k`, `@endSubNumber`, `SegmentList@k` | Spec-only | built from the published edition and constructed-MPD tests whose values are derived by hand; the readings are in DESIGN section 13; no real MPD or media file exists |
| | | 5.3.1.4 / 5.3.2.6 `MPD@type="list"` and Linked Periods | Spec-only | sans-IO `FetchImportedMpd` / `on_imported_mpd` action pair, single-period validation, 5.3.2.6.3 merge and failure fallback; authored list MPD in tests imports the real single-period ad fixture, no real list MPD exists |
| | | 5.3.2.1 PeriodStart rules, Period kinds | Full | |
| | | 5.6 BaseURL, 5.6.5 alternates | Full | `@weight` parsed, not used (no random source) |
| | | 5.8.5.7 UTCTiming | Parsed, sampled, used | `direct`, `http-xsdate`, `http-iso`, `http-ntp` and `http-head` (re-issued as `GET` after `405`/`501`) drive the clock; `ntp`/`sntp` are skipped with `Notice::UtcSchemeUnsupported` (no UDP in a sans-IO core); `http-ntp` reads an 8-byte RFC 5905 timestamp |
| | | 5.4 MPD updates, 5.4.2 MPD Reset | Client behaviour | stale `publishTime` ignored, `MPD@id`/`availabilityStartTime` change or the reset descriptor rejoins the live edge |
| | | Annex A.2, A.7, A.11 | Client behaviour | FetchTime at the exchange midpoint; early/expired/missing classification with a clock re-sync and MPD refresh on the first in-window error (at most one re-sync per 30 s); `Location` over redirect over the original URL |
| RFC 8470 | 2018 | 425 Too Early | Used | classified as not-yet-available for a live presentation |
| | | Annex A.3 availability, Annex I.2 URL parameters | Full | `$querypart$` and `$query:<param>$`; livesim2 `urlparam-2014-urlqueryinfo` copies the MPD query into Request URLs |
| | | Annex I.3/I.4 extended parameters | Spec-only | `RequestParam`, `ExtUrlQueryInfo`, `ExtHttpHeaderInfo`, `includeInRequests`, `sameOriginOnly` and the 2025 scheme check, applied to `segment`, `init`, `mpd` and `mpdlink` requests (the only Table I.4 types this client issues): built from the published edition with constructed-MPD tests; `headerParamSource` is parsed but refused as unsupported, no real file carries header output or the 2025 scheme |
| DASH-IF IOP | v4.3 | 4.3.3.2 live timing, 4.7 UTC timing | Full | Table 10 worked example is a test; the last (short) segment follows 5.3.9.5.3, not the IOP's nominal duration |
| ETSI TS 103 285 | 1.4.1 | 10.8.2 BaseURL `@dvb:priority` | Priority, rotation after 2 failures | `@weight` parsed, never used |
| ISO/IEC 23009-1 | 2026 (6th ed.) | 5.3.2.4 continuity, A.9 playback across Periods | Continuity honoured, connectivity treated as a discontinuity | the client; spec notes in `private/specs-verified/dash/23009-1-2026/` |
| ISO/IEC 14496-12:2026 | 2026 | 8.8.4 `moof`/`mdat`, 8.14.3 `sidx` | Used | structural segment check via `container-probe`; `sidx` ranges via `transmux` |
| W3C XML Schema Part 2 | 2004 | 3.2.7 `xs:dateTime` | Accepted subset | `private/specs-verified/dash/docs-specs/xs-datetime-subset.md` |

