# Build a player

[Documentation](../README.md) · Guides: [Camera to browser](camera-to-browser.md) · [Read a DVB stream](read-a-dvb-stream.md) · [Repackage a file](repackage-a-file.md) · **Build a player**

`broadcast-client` is the part of a player between the network and the decoder.
You give it a URL; it finds out what the source consists of, decides what to load
next, and hands you tracks and *samples*: one coded picture or one short piece of
coded sound each, with its time. It logs in, follows redirects, buffers and
reconnects.

Two things it leaves to you:

- **The network.** It asks for a request or a connection; your program carries it
  out, with the library you like. This guide uses `reqwest`.
- **Decoding and showing.** No decoder comes with these crates. You bring one: the
  system's own (VideoToolbox, MediaCodec, V4L2), or ffmpeg or GStreamer.

The program below plays HLS, DASH, Smooth Streaming and transport streams over
HTTP, up to the point where a decoder would take over.

## 1. Make a project

You need Rust 1.95.0 or later.

```console
$ cargo new player && cd player
$ cargo add broadcast-client broadcast-common broadcast-core broadcast-net url
$ cargo add reqwest --features blocking
```

## 2. Write the program

`src/main.rs`, complete:

```rust,no_run
use std::collections::HashMap;
use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::thread;
use std::time::{Duration, Instant as HostInstant};

use broadcast_client::events::BufferEvent;
use broadcast_client::{Action, Config, ConnId, Event, Session, SourceKind, TransportError};
use broadcast_common::clock33::Clock27;
use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use reqwest::blocking::Client;
use url::Url;

const TICK: Duration = Duration::from_millis(20);
const READ_BYTES: usize = 16 * 1024;
const QUEUED_READS: usize = 64;
const TICKS_PER_MICROSECOND: u64 = 27;

const READING: u8 = 0;
const PAUSED: u8 = 1;
const CLOSED: u8 = 2;

enum Net {
    Head(ConnId, reqwest::StatusCode, reqwest::header::HeaderMap),
    Data(ConnId, Vec<u8>),
    Closed(ConnId, Option<TransportError>),
}

fn fetch(http: &Client, action: Action, state: &AtomicU8, net: &SyncSender<Net>) {
    let Action::HttpRequest {
        conn,
        method,
        url,
        headers,
        byte_range,
        ..
    } = action
    else {
        return;
    };
    let mut request = http.request(method, url).headers(headers);
    if let Some(range) = byte_range.and_then(|range| broadcast_net::range::range_header(range).ok())
    {
        request = request.header("Range", range);
    }
    let end = match request.send() {
        Ok(mut response) => {
            let head = Net::Head(conn, response.status(), response.headers().clone());
            if net.send(head).is_err() {
                return;
            }
            let mut buffer = [0; READ_BYTES];
            loop {
                while state.load(Ordering::Relaxed) == PAUSED {
                    thread::sleep(TICK);
                }
                if state.load(Ordering::Relaxed) == CLOSED {
                    return;
                }
                match response.read(&mut buffer) {
                    Ok(0) => break None,
                    Ok(n) if net.send(Net::Data(conn, buffer[..n].to_vec())).is_err() => return,
                    Ok(_) => {}
                    Err(error) => break Some(TransportError::other(error.to_string())),
                }
            }
        }
        Err(error) => Some(TransportError::other(error.to_string())),
    };
    let _ = net.send(Net::Closed(conn, end));
}

fn set(open: &HashMap<ConnId, Arc<AtomicU8>>, conn: ConnId, state: u8) {
    if let Some(connection) = open.get(&conn) {
        connection.store(state, Ordering::Relaxed);
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = Url::parse(&std::env::args().nth(1).ok_or("usage: player <url>")?)?;
    let http = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(None)
        .build()?;
    let (net, inbox) = mpsc::sync_channel(QUEUED_READS);

    let started = HostInstant::now();
    let now = || Instant::ZERO.saturating_add(started.elapsed());
    let config = Config::for_profile(Profile::Device, SourceKind::Auto);
    let mut session = Session::open(url, config, now())?;

    let mut open: HashMap<ConnId, Arc<AtomicU8>> = HashMap::new();
    let mut wakes: Vec<Instant> = Vec::new();
    let mut playing: Option<(u64, HostInstant)> = None;
    let mut received: HashMap<u32, u64> = HashMap::new();

    loop {
        wakes.retain(|at| *at > now());
        while let Some(action) = session.poll(now()) {
            match action {
                Action::HttpRequest { conn, .. } => {
                    let state = Arc::new(AtomicU8::new(READING));
                    open.insert(conn, Arc::clone(&state));
                    let (http, net) = (http.clone(), net.clone());
                    thread::spawn(move || fetch(&http, action, &state, &net));
                }
                Action::PauseRead { conn } => set(&open, conn, PAUSED),
                Action::ResumeRead { conn } => set(&open, conn, READING),
                Action::Close { conn } => {
                    set(&open, conn, CLOSED);
                    open.remove(&conn);
                }
                Action::WakeAt(at) => wakes.push(at),
                other => println!("this player has no socket for {other:?}"),
            }
        }

        while let Some(event) = session.next_event() {
            match event {
                Event::Tracks(tracks) => {
                    for track in &tracks {
                        println!("track {}: {}", track.track_id, track.config.name());
                    }
                }
                Event::Sample {
                    track,
                    sample,
                    join,
                } => {
                    if join.is_some_and(|decision| !decision.is_keep()) {
                        continue;
                    }
                    // Your decoder goes here: `sample.data` is one coded picture or audio frame.
                    *received.entry(track.value()).or_default() += sample.data.len() as u64;
                }
                Event::Buffer(
                    BufferEvent::Start { at_27mhz } | BufferEvent::Resume { at_27mhz },
                ) => {
                    println!("play, {received:?} bytes so far");
                    playing = Some((at_27mhz, HostInstant::now()));
                }
                Event::Buffer(BufferEvent::Pause { reason, .. }) => {
                    println!("pause: {reason}");
                    playing = None;
                }
                Event::Discontinuity => println!("a new timeline starts: flush the decoder"),
                Event::Status(status) => println!("status: {status}"),
                Event::Error { kind, fatal } => {
                    println!("error: {kind}");
                    if fatal {
                        return Ok(());
                    }
                }
                _ => {}
            }
        }

        let position = playing.map(|(at, since)| {
            Clock27::from_27mhz_wrapping(
                at + since.elapsed().as_micros() as u64 * TICKS_PER_MICROSECOND,
            )
        });
        session.on_playback_position(position, now());

        let sleep = wakes
            .iter()
            .min()
            .map_or(TICK, |at| at.saturating_duration_since(now()).min(TICK));
        if let Ok(first) = inbox.recv_timeout(sleep) {
            for message in std::iter::once(first).chain(inbox.try_iter()) {
                match message {
                    Net::Head(conn, status, headers) => {
                        session.on_response(conn, status, &headers, now());
                    }
                    Net::Data(conn, bytes) => session.on_data(conn, &bytes, now()),
                    Net::Closed(conn, error) => {
                        open.remove(&conn);
                        session.on_closed(conn, error, now());
                    }
                }
            }
        }
    }
}
```

## 3. Run it

Any HLS or DASH address will do. For one of your own, follow
[Camera to browser](camera-to-browser.md) up to step 2.

```console
$ cargo run -- http://127.0.0.1:8080/cam1/master.m3u8
status: establishing
track 1: AVC
track 2: AAC
status: live
play, {1: 1989305, 2: 34771} bytes so far
```

Now stop the server, wait a little and start it again:

```console
pause: data arriving
status: reconnecting
status: reconnecting
a new timeline starts: flush the decoder
track 1: AVC
track 2: AAC
play, {1: 11556160, 2: 197591} bytes so far
```

There is no line in the program for this. The session noticed that nothing more
came, told the player to pause, tried again with growing pauses, and said when to
go on.

With a film instead of a live stream, `status: ended` appears when the last sample
has been delivered. The buffer still has to play out.

## How it works

The loop repeats four steps:

1. **Do what the session asks.** `poll` returns the next `Action`. A request runs
   in a thread of its own, so a slow server does not hold up the rest. `WakeAt`
   means "call me again at this time, even if nothing happens".
2. **Read what it found out.** `next_event` returns tracks, samples and changes of
   state.
3. **Say where the picture is.** `on_playback_position` drives the buffering. The
   program pretends to play by looking at the clock; a real player reports the time
   of the picture on the screen.
4. **Hand in what arrived**: the head of an answer, its bytes, its end.

The session itself opens no socket and reads no clock, which is why every call
takes the time as an argument. [Architecture](../ARCHITECTURE.md) explains the
reasons.

**Buffering.** `Start` comes when enough has been loaded for every track, `Pause`
when the buffer runs dry, `Resume` when it has filled again. `Start` and `Resume`
carry the position to play from, in ticks of 27 MHz. The profile sets the amounts;
`Profile::Device` loads up to 30 seconds ahead. `PauseRead` tells you to stop
reading a connection because that is reached.

**Reconnecting.** Waiting times and the number of attempts come from the profile
too. Each value has a `with_...` method on
[`Config`](https://docs.rs/broadcast-client/latest/broadcast_client/events/struct.Config.html).
After `Event::Error` with `fatal` nothing more comes; show the user the message.

## Plugging in a decoder

In the arm `Event::Sample`:

- Create one decoder for each track when `Event::Tracks` arrives. `track.config`
  names the codec and holds what a decoder needs before the first picture, for
  H.264 the parameter sets.
- `sample.data` is what goes in. H.264 and H.265 come as in an MP4 file, with a
  length in front of each unit; some decoders want start codes instead, and
  [`broadcast-bitstream`](../../broadcast-bitstream/README.md) converts them
  (module `annexb`).
- `sample.timing` says when to decode and when to show, in units of
  `track.timescale` per second.
- The program skips samples that `join` marks as undecodable: after switching into
  a running stream, everything before the first full picture.
- On `Event::Discontinuity` empty the decoder. The times start anew.

If you want to be able to exchange decoders, implement the `Decoder` trait of
[`broadcast-codec`](../../broadcast-codec/README.md). It is a common interface with
a registry to choose from, and holds no decoder itself.

## Other sources

`Session` also plays RTSP, RTMP, SRT and UDP. The loop stays the same; the program
needs more kinds of connection:

| URL | Action to carry out |
|---|---|
| `rtsp://`, `rtmp://` | `TcpConnect`: connect, report `on_connected`, write what `Send` brings |
| `rtsps://`, `rtmps://` | the same, with `tls: true`: your program does the encryption |
| `udp://`, `rtp://` | `UdpBind`: `broadcast_net::udp_bind::bind_udp` opens the socket and joins the multicast group; one `on_data` per packet |
| `srt://` | `UdpConnect` and `Send`; the configuration also needs a random seed (`SrtEntropySeed`) |

For a password handle `Event::AuthRequired` and call `set_credentials`. For live
DASH call `set_wall_clock` once after `open`, for servers that do not give the time
themselves.

## Where to go next

- The [examples of `broadcast-client`](../../broadcast-client/examples/): login,
  choosing a quality, damage reports, UDP.
- Its [README](../../broadcast-client/README.md): the exact rules for a host, source
  by source.
- [PROTOCOLS.md](../PROTOCOLS.md#one-client-for-many-sources): what it plays, and with
  what it was tested.
