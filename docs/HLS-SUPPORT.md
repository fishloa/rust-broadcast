# HLS support

What this workspace implements of HTTP Live Streaming (HLS), and what it does not.
The written basis is the second edition of the standard,
`draft-pantos-hls-rfc8216bis-22` of 1 May 2026, which replaces RFC 8216.

## Which crate does what

| Crate | Does |
|---|---|
| [`broadcast-hls`](../broadcast-hls/) | Reads and writes playlists. Works without the standard library. |
| [`hls-runtime`](../hls-runtime/) | Runs the protocol: a client, and a server (feature `server`). It opens no sockets. |
| [`transmux`](../transmux/) | Cuts the segments a playlist lists, as fragmented MP4 or MPEG transport stream, and encrypts them. |
| [`broadcast-client`](../broadcast-client/) | A player session on top of the client: choice of quality and sound track, login, buffering, reconnecting. |
| [`multimux`](../multimux/) | A live server on top of the server side: outputs `llhls`, `ts_hls` and `catchup`. |
| [`media-doctor`](../media-doctor/) | Checks a playlist against the rules. |

## Playlists

All 32 tags of section 4.4 are read and written, 30 of them as typed fields and two
(`EXT-X-KEY` and `EXT-X-DATERANGE`) as lines that keep their place and can be opened
as typed values. A test names every tag, so a new one in the standard shows up as
a failing test. Attributes and tags that the crate does not know are kept and
written back.

**`EXT-X-VERSION`** is not a setting. It is computed from what the playlist
contains, by the table in section 8, and left out where the standard needs none. A
number that is too high would make older players refuse a stream they can play.
The result is compared with the numbers the authors of the standard put in their
own examples.

## Server

| | classic | low latency |
|---|---|---|
| **Fragmented MP4** | yes | yes; `llhls` in `multimux` |
| **MPEG transport stream** | yes; `ts_hls` in `multimux` | yes, in `hls-runtime` only |

For low latency the server holds a request until the next part exists (blocking
reload), announces the part after it, sends playlists that hold only what changed
(`_HLS_skip`), and reports the state of the other renditions. Every address in a
playlist can be fetched from the same server.

Fragmented MP4 segments come with their `EXT-X-MAP`. Transport stream segments do
not need one, because each starts with its own tables (PAT and PMT).

A key-frame playlist for fast forward and rewind is served beside `llhls`.

## Client

It plays both kinds of segments, live and on demand, with and without low latency,
and decrypts AES-128 segments. It follows one media playlist; `broadcast-client`
adds the choice between several.

## How it is tested

- Every playlist in the test set is read, written and read again, among them real
  Apple streams and the examples of the standard.
- `media-doctor` checks the output of the servers.
- Apple's own `mediastreamvalidator` does so too. It knows nothing of our code and
  so finds what we misread in the standard. It runs on macOS only: by hand, or in CI
  on a [machine of our own](CONTRIBUTING.md#ci-machine-for-apples-validator).

## Not there

- **Content steering**: the tags are read and written; nothing switches between
  servers.
- **SAMPLE-AES and DRM** are not decrypted by the client. `transmux` can encrypt with
  SAMPLE-AES and Common Encryption; handing out and changing keys is yours.
- **Automatic change of quality** while playing: a variant is chosen at the start and
  when your program asks for another.
- **Rules that span several tags or files** are not enforced when reading; that is
  the task of `media-doctor`.
- **Subtitle renditions** are listed by `broadcast-client` but not loaded.
