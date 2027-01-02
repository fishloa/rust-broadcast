# dvr-runtime: the on-disk format

[dvr-runtime README][crate-readme] · [docs.rs](https://docs.rs/dvr-runtime) · Other pages: [fs][fs] · [reader][reader] · [writer][writer]

One directory per archive, one period per media file:

```text
<archive_root>/<archive_name>/
  pN.m4s | pN.ts   period media file
  pN.m3u8          period playlist (the index)
```

The playlist is a standard HLS Media Playlist (RFC 8216 / RFC 8216bis):
`PLAYLIST-TYPE:EVENT`, one segment record appended at a time, closed with
`#EXT-X-ENDLIST`, every segment an `EXT-X-BYTERANGE` into the period's single
media file. The fMP4 init is the media file's head, so a raw `pN.m4s`/`pN.ts`
is playable on its own. Two vendor tags carry the archive's own facts:

| Tag | Level | Attributes |
|---|---|---|
| `#EXT-X-RUSTBROADCAST-ARCHIVE` | playlist | `VERSION=2,CONTAINER=FMP4\|TS,PERIOD=<N>,DISCONTINUITIES=<count>` |
| `#EXT-X-RUSTBROADCAST-TIMING` | segment | `SEQ=<s>,DTS=<t>,DUR=<d>,TIMESCALE=<ts>` |

RFC 8216bis §4.1 makes every `#EXT` line a tag and §6.3.1 requires clients to
ignore unknown tags, so a standard player skips both. Programme identity is an
`EXT-X-DATERANGE` (§4.4.5.1) with `CLASS="io.github.fishloa.rust-broadcast.programme"`
and the `X-DVB-*` attributes.

Every line is produced and read by `broadcast-hls`; this crate never
assembles tag text by hand.

[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/README.md
[fs]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/docs/FS.md
[reader]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/docs/READER.md
[writer]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/docs/WRITER.md
