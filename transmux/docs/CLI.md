[transmux: command-line packager][cli] · [transmux README][crate-readme] · [docs.rs](https://docs.rs/transmux) · Other pages: [transcoding (the codec feature)][codec] · [standards, containers and codecs][coverage]

```console
$ cargo install transmux --features cli
$ transmux in.ts -o out.cmaf                                  # TS to CMAF, format inferred
$ transmux in.mp4 -o out.m3u8 -f hls --segment-duration 4     # MP4 to CMAF-HLS, 4 s segments
$ transmux in.ps -o out.mpd -f dash --ll                      # PS to low-latency DASH
$ transmux enc.mp4 -o dec.mp4 -f progressive --decrypt --key <KID>:<KEY>
$ transmux in.mp4 -o enc.mpd -f dash --encrypt cbcs --key-env CONTENT_KEY   # CONTENT_KEY=<KID>:<KEY>
$ cat in.ts | transmux - -o out.cmaf -f cmaf             # a forward-only stdin source streams
```

`transmux --help` (abridged):

```text
Usage: transmux [OPTIONS] --output <PATH> [IN]

  -i, --input <PATH>          Input media file (alternative to the positional <IN>; `-` reads stdin)
  -o, --output <PATH>         Output path (file, or the playlist/manifest path for HLS/DASH)
  -f, --format <FORMAT>       cmaf | hls | ts-hls | ll-hls | dash | ts | progressive | mkv | flv | smooth
                              (inferred from the extension: .m3u8 hls, .mpd dash, .ts ts,
                              .cmaf cmaf, .mp4 progressive, .mkv mkv, .flv flv, .ismc smooth;
                              ll-hls only with -f)
      --segment-duration <SECS>  Target segment duration in seconds [default: 6]
      --ll                    Low-latency variant where supported (LL-DASH)
      --utc-timing-url <URL>  DASH only: advertise MPD/UTCTiming with this URL
      --tracks <IDS>          Restrict to these track IDs (comma-separated)
      --data-identity <TRACK=SPEC>  Map a data track's identity (ts:<type>[:<desc-hex>], mp4:<handler>:<entry-hex>, matroska:<id>[:<private-hex>]); repeatable
      --decrypt               Decrypt CENC input (requires the cenc feature)
      --encrypt <SCHEME>      Encrypt with cenc or cbcs (cmaf, hls, ll-hls, dash outputs only), one key
      --key <KID>:<KEY>       16-byte KID and key as 32 hex digits each, repeatable, with --decrypt or --encrypt
      --key-file <PATH>       File of keys, one <KID>:<KEY> per line (blank and # lines skipped), repeatable
      --key-env <VAR>         Environment variable holding <KID>:<KEY>[,<KID>:<KEY>...], repeatable
      --damaged-units <POLICY>  TS units that lost packets or ended short: drop (default) or deliver-flagged
```

Every input is streamed: the CLI drives the container's streaming demux stage and writes each muxer output unit as it is produced, so neither the source nor the output has to fit in memory. `--format cmaf` cuts a fragment at the first anchor keyframe at or after `--segment-duration`, so a large file converts in bounded memory; an input shorter than one segment is one fragment, as before. `-` reads standard input and `-o -` writes the single binary formats to standard output; progressive MP4 needs a seekable input and output.

An opaque data track crosses container families only when mapped: `--data-identity <track>=ts:<stream_type>[:<descriptors-hex>]` (or `mp4:<handler>:<sample-entry-hex>`, `matroska:<codec_id>[:<codec-private-hex>]`) builds the `DataIdentityMap` a `DataIdentityStage` applies before the muxer; without it, a muxer of another family refuses the track with `DataIdentityMismatch` instead of dropping it silently.

Input detection uses `container-probe`, which scores structural evidence over the leading bytes (MPEG-TS including 192-byte M2TS and mid-packet captures, ISOBMFF, MPEG-PS, WebM and Matroska, FLV). A container it recognises but this CLI has no demuxer for (MXF, WAV, Ogg, ADTS, MP3, Annex B) is reported as unsupported, and an inconclusive probe asks for the format to be given explicitly.

The per-area implementation inventory, including validation evidence and the CMAF oracle results, is in [`docs/COVERAGE.md`][coverage].

[cli]: https://github.com/fishloa/rust-broadcast/blob/main/transmux/docs/CLI.md
[codec]: https://github.com/fishloa/rust-broadcast/blob/main/transmux/docs/CODEC.md
[coverage]: https://github.com/fishloa/rust-broadcast/blob/main/transmux/docs/COVERAGE.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/transmux/README.md
