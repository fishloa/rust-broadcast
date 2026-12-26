# multimux: getting started

[multimux README](https://github.com/fishloa/rust-broadcast/blob/main/multimux/README.md) · [docs.rs](https://docs.rs/multimux) · Other pages: **Getting started** · [Configuration](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/CONFIGURATION.md) · [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md) · [Outputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/OUTPUTS.md) · [Security](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/SECURITY.md) · [Admin API](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/ADMIN-API.md) · [Recording](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/RECORDING.md) · [Production](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/PRODUCTION.md) · [Standards](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/STANDARDS.md)

After this page you can install `multimux`, serve one camera (or a file) through it, open the
stream in a browser, and stop it. Picture and sound are not changed: the streams are
repackaged, not re-encoded.

## Install

You need Rust 1.95.0 or later.

```console
$ cargo install multimux
```

This installs a command named `multimux`. If `multimux-cli` is installed from an earlier version,
run `cargo uninstall multimux-cli` first: cargo does not replace a program of another package.

```console
$ multimux --version
```

## One camera from the command line

You need the camera's RTSP address; the manual or the camera's web page has it.

```console
$ multimux --rtsp rtsp://user:password@192.168.1.20/stream1 --name cam1 --bind 127.0.0.1:8080
2026-12-26T19:47:22.909435Z  INFO multimux::origin: multimux origin starting bind=127.0.0.1:8080 routes=1
2026-12-26T19:47:23.110200Z  INFO route{route=cam1}: multimux::origin::supervisor: connecting
2026-12-26T19:47:23.454929Z  INFO route{route=cam1}: media_plane::segmenter::program: start gate opened on first video sync sample program=0 dropped=19 video_dropped=7
```

The camera must send H.264 or H.265 video. If its sound is AAC it is passed on; other sound, such as
G.711, is left out, and the picture plays without it. A browser plays H.264 in HLS and DASH; H.265 plays in browsers that support HEVC (Safari on Apple devices), not in `ts_hls`
(HEVC is refused there). `--bind 127.0.0.1:8080` keeps the server on this machine only; without
it, everyone who can reach the machine can watch.

## Open it

A few seconds after the camera sends, the master playlist answers:

```console
$ curl -s http://127.0.0.1:8080/cam1/master.m3u8
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=1203052,AVERAGE-BANDWIDTH=1198126,CODECS="avc1.64001E,mp4a.40.2",RESOLUTION=640x360,FRAME-RATE=25.000,CLOSED-CAPTIONS=NONE
media.m3u8
#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=27252,AVERAGE-BANDWIDTH=26675,CODECS="avc1.64001E",RESOLUTION=640x360,URI="iframe.m3u8"
```

(A test camera made this stream with `ffmpeg`; a real camera's `CODECS`, `RESOLUTION` and
`BANDWIDTH` will differ.)

- **Safari** on macOS: open `http://127.0.0.1:8080/cam1/master.m3u8` itself.
- **Chrome, Edge, Firefox**: save this as `player.html` and open it:

```html
<!doctype html>
<title>cam1</title>
<video id="video" controls muted autoplay playsinline width="960"></video>
<script src="https://cdn.jsdelivr.net/npm/hls.js@1"></script>
<script>
  const video = document.getElementById("video");
  const url = "http://localhost:8080/cam1/master.m3u8";
  if (Hls.isSupported()) {
    const hls = new Hls();
    hls.loadSource(url);
    hls.attachMedia(video);
  } else {
    video.src = url;
  }
</script>
```

- **A desktop player**: `ffplay http://127.0.0.1:8080/cam1/master.m3u8`.

The sound starts muted because browsers refuse to start a page with sound.

A player can only begin at a complete picture (a key frame). Set the camera to send one every
second or two. The stream is Low-Latency HLS: parts of half a second, so a player that knows
them stays a few seconds behind the camera.

## Without a camera

A file is a source too. It loops by default and is played at normal speed. Save this as
`slate.json`, in the root of the repository:

```json
{
  "bind": "127.0.0.1:18080",
  "routes": [
    {
      "name": "slate",
      "input": { "type": "file", "path": "fixtures/ts/h264-aac.ts" },
      "outputs": ["llhls", "dash"]
    }
  ]
}
```

```console
$ multimux --config slate.json
$ curl -s -o /dev/null -w "%{http_code}\n" http://127.0.0.1:18080/healthz
200
$ curl -s -o /dev/null -w "%{http_code}\n" http://127.0.0.1:18080/slate/manifest.mpd
200
```

The file may be MPEG-TS, MP4, fragmented MP4, Matroska, WebM, MPEG-PS or FLV. The DASH manifest is
at `slate/manifest.mpd`. All outputs read the same segments; each is described in
[Outputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/OUTPUTS.md).

## Stop

Press Ctrl-C, or send `SIGTERM`. `multimux` stops accepting requests, finishes the requests and
sources in progress, and exits.

## When nothing plays

| What you see | What it means |
|---|---|
| `error: failed to parse config file ...` | A mistake in the file. The message names the key and its place. |
| the log repeats `failed to connect` and `reconnecting after backoff` | The server cannot get the stream. Try the address with `ffplay`: `401` is a wrong password, `404` or `400` a wrong path, no answer a wrong address or a firewall. |
| `master.m3u8` answers `503 not serving yet` | No picture has arrived yet. Look in the log for the line above. |
| `404` | The name in the address is not the `name` of a route, or that output is not in `outputs`. |
| the playlist is there, the picture stays black | Open the browser's console. A message about a codec means the browser cannot decode what the camera sends. |
| it plays with `ffplay` but not in the page | The page was opened over `https` and the stream is `http`: browsers block that. |

Two addresses for scripts: `/healthz` answers `200` when the server runs, and `/readyz` when at
least one route is live (`503` before). More log lines: `RUST_LOG=multimux=debug`.

## Next

- [Configuration](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/CONFIGURATION.md): the file, all routes and defaults.
- [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md) and [Outputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/OUTPUTS.md): every source and every delivery.
- [Security](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/SECURITY.md): before others may watch.
- [Recording](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/RECORDING.md): keep what is received and offer it again.
