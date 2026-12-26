# From a camera to a browser

[Documentation](../README.md) · Guides: **Camera to browser** · [Read a DVB stream](read-a-dvb-stream.md) · [Repackage a file](repackage-a-file.md) · [Build a player](build-a-player.md)

An IP camera speaks RTSP; a browser does not. This guide puts the `multimux`
server between them: it takes the camera's stream and serves it over HTTP as HLS,
which browsers play. The picture is not re-encoded, so one small machine is
enough. At the end you have a live picture in a page of your own, and a
recording you can go back in.

You need Rust 1.95.0 or later, and a camera or `ffmpeg`.

## 1. Install

```console
$ cargo install multimux
$ multimux --version
```

This installs a command named `multimux`.

## 2. Start it

**With a camera.** You need its RTSP address; the manual or the camera's web page
has it. It usually contains a user name and a password.

```console
$ multimux --rtsp rtsp://user:password@192.168.1.20/stream1 --name cam1 --bind 127.0.0.1:8080
INFO multimux::origin: multimux origin starting bind=127.0.0.1:8080 routes=1
INFO route{route=cam1}: multimux::origin::supervisor: connecting
INFO route{route=cam1}: media_plane::segmenter::program: start gate opened on first video sync sample
...
```

The camera can send H.264 or H.265 video and AAC audio; look for "codec" or "encoding" in its
settings. A browser plays H.264 here; H.265 plays only in browsers that support HEVC (Safari on
Apple devices) and not on `ts_hls`, which refuses it. `--bind 127.0.0.1:8080` keeps the server on your own
machine for now. Without it, everyone in your network can watch.

**Without a camera**, let `ffmpeg` make a test picture with a tone. It publishes
over RTMP, as streaming software does, so the server has to listen for it. Put
this in `cameras.json`:

```json
{
  "bind": "127.0.0.1:8080",
  "routes": [
    {
      "name": "cam1",
      "input": { "type": "rtmp", "listen": "127.0.0.1:1935", "app": "live" },
      "outputs": ["llhls"]
    }
  ]
}
```

Start the server, then `ffmpeg` in a second terminal:

```console
$ multimux --config cameras.json
```

```console
$ ffmpeg -re -f lavfi -i testsrc2=size=1280x720:rate=25 -f lavfi -i sine=frequency=440 \
    -c:v libx264 -preset veryfast -tune zerolatency -g 50 -pix_fmt yuv420p -c:a aac \
    -f flv rtmp://127.0.0.1:1935/live/cam1
```

**With a file**, the input is `{ "type": "file", "path": "film.mp4" }`. It is
played in a loop, at normal speed.

## 3. Play it

After a few seconds this address answers with a playlist:

```console
$ curl http://127.0.0.1:8080/cam1/master.m3u8
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=4080294,AVERAGE-BANDWIDTH=4078459,CODECS="avc1.64001F,mp4a.40.2",RESOLUTION=1280x720,...
media.m3u8
```

- **Safari** on the same Mac: open the address itself. An iPhone or iPad plays it the
  same way once it can reach the server (step 5).
- **Chrome, Edge, Firefox**: use the small page below with
  [hls.js](https://github.com/video-dev/hls.js).
- **A desktop player**: `ffplay http://127.0.0.1:8080/cam1/master.m3u8`.

Save this as `player.html` and open it, by double click if you like:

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

The sound starts muted because browsers refuse to start a page with sound.

This is Low-Latency HLS: the stream is offered in parts of half a second, and a
player that knows them stays a few seconds behind the camera. If yours stays
further behind, look at the camera first: a player can only begin at a complete
picture (a key frame). Set the camera to send one every second or two.

**DASH** is there for players that want it: add `"dash"` or `"ll_dash"` to
`outputs`, and give dash.js the address `cam1/manifest.mpd` or
`cam1/manifest-ll.mpd`. Browsers play a DASH stream with sound too (dash.js 5.2 and
Shaka Player 4.16 were tested, with audio and video).

## 4. Record, and go back in time

For several cameras or a recording you need the configuration file. This route
keeps what it receives on disk and offers it as a second output, `catchup`:

```json
{
  "bind": "127.0.0.1:8080",
  "routes": [
    {
      "name": "cam1",
      "input": { "type": "rtsp", "url": "rtsp://user:password@192.168.1.20/stream1" },
      "outputs": ["llhls", "catchup"],
      "dvr": { "enabled": true, "archive_root": "recordings", "retention_periods": 8 }
    }
  ]
}
```

```console
$ multimux --config cameras.json
...
INFO multimux::route: DVR recording started route="cam1"
INFO multimux::route: DVR period opened route="cam1" period=0 reason=first
$ ls recordings/cam1
p0.m3u8  p0.m4s
```

A new file starts every three hours; with `"retention_periods": 8` the last eight
are kept, so about a day. Limit the disk space instead, or as well, with
`"retention_bytes"`. One of the two is required.

Play it by changing the address in `player.html`:

- `cam1/catchup.m3u8`: from the start of the recording up to now;
- `cam1/catchup.m3u8?window_secs=3600`: the last hour.

`p0.m4s` is an ordinary MP4 file. To cut or convert it, see
[Repackage a file](repackage-a-file.md).

## 5. Before others may watch

As it stands, anyone who reaches the port can watch every camera, over plain
HTTP. Before you change `bind` to an address that others can reach:

1. Ask viewers to log in: `output_auth`, see
   [output_auth](../../multimux/docs/SECURITY.md#one-credential-for-every-output).
2. Put a web server with a certificate (Caddy, nginx) in front, because
   `multimux` itself serves HTTP only. How to share the login with it is in
   [the reverse proxy](../../multimux/docs/SECURITY.md#reverse-proxy).
3. Read [Who can watch](../../multimux/docs/SECURITY.md#who-can-watch) and
   [Open ingest](../../multimux/docs/SECURITY.md#open-ingest): limits per viewer, and
   why an RTMP input on a public address needs a `stream_key`.
4. The configuration file holds the camera's password. Let only the server's user
   read it.

## When nothing plays

Work from the camera towards the browser.

| What you see | What it means |
|---|---|
| `error: failed to parse config file ...` | A mistake in the file. The message names the key and the line. |
| The log repeats `failed to connect` and `reconnecting after backoff` | The server cannot get the stream. Try the same address with `ffplay`: `401` is a wrong password, `404` or `400` a wrong path, no answer a wrong address or a firewall. |
| `master.m3u8` answers `503 not serving yet` | No picture has arrived yet. If it stays so, look at the log for the line above. |
| `404` | The name in the address is not the `name` of a route, or that output is not in `outputs`. |
| The playlist is there, the page stays black | Open the browser's console. A message about a codec means that the browser cannot decode what the camera sends. |
| It plays with `ffplay` but not in the page | The page was opened over `https` and the stream is `http`: browsers block that. |

Two addresses for scripts: `/healthz` answers `200` when the server runs, and
`/readyz` when at least one camera is live (`503` before). `/metrics` has numbers
for Prometheus, among them `multimux_route_up` and
`multimux_source_reconnects_total` for each route. For more log lines start with
`RUST_LOG=multimux=debug`.

## Where to go next

- [multimux](../../multimux/README.md): all inputs, outputs and settings.
- [PROTOCOLS.md](../PROTOCOLS.md): what else it can receive and send, and with what
  it was tested.
- [Build a player](build-a-player.md), if a web page is not what you want.
