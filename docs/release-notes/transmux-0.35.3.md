# transmux 0.35.3

_Released 2026-12-19._

An idle DVB subtitle or teletext PID no longer delays `TracksResolved`, and the TS demuxer now publishes what each PMT declares (#5078).

## Highlights

- **Subtitle PIDs join late** (#5078): a data PID whose PMT ES_info loop carries a `subtitling_descriptor`, `teletext_descriptor` or `VBI_data_descriptor` no longer holds `TracksResolved` back until the 4 MiB step-over horizon. On `france2.ts` at 64-packet chunks it now fires at 372,992 bytes instead of 4,187,136 (about 13 s of live stream). When the PID's first access unit arrives it joins through `TrackAdded` and `TracksResolved` fires again.
- **`DemuxEvent::ProgramDeclared`** (#5078): once per applied PMT version, the program number and every component the PMT lists (PID, `stream_type`, ES_info descriptors, with typed accessors for the subtitling, teletext and language entries), before that PMT's track events, so a player can offer a subtitle language before its first page arrives.

## Upgrading

No API break. `DemuxEvent` gains a variant (it is `#[non_exhaustive]`). Track ids of late-joining subtitle PIDs move after the media tracks; the TSDuck rows of `fixtures/golden/mp4/track-ids.txt` are re-pinned.
