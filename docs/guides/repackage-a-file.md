# Repackage a file

[Documentation](../README.md) · Guides: [Camera to browser](camera-to-browser.md) · [Read a DVB stream](read-a-dvb-stream.md) · **Repackage a file** · [Build a player](build-a-player.md)

The same coded pictures and sound can sit in different containers: an MP4 file, a
transport stream, or the many small files that HLS and DASH players load over
HTTP. Changing the container is fast and loses nothing, because nothing is decoded
or encoded. This guide does it with the `transmux` command, checks the result with
`media-doctor`, and ends with a program that also encrypts. <!-- #5277 -->

You need Rust 1.95.0 or later and a file. This one is 48 seconds long:

```console
$ cargo install transmux --features cli
$ cargo install media-doctor --features cli
$ curl -LO https://raw.githubusercontent.com/fishloa/rust-broadcast/main/fixtures/ts/h264-aac-40s.ts
```

## Convert

The input format is found by looking into the file; the output format follows from
the name you give.

```console
$ transmux h264-aac-40s.ts -o movie.mp4
transmux: mpeg-ts → progressive
$ transmux movie.mp4 -o hls/index.m3u8
transmux: mp4 → hls
$ transmux movie.mp4 -o dash/manifest.mpd
transmux: mp4 → dash
```

The playlist or manifest gets its segments beside it, about six seconds each
(`--segment-duration` changes that). A segment can only begin at a key frame, so
their length follows the film:

```console
$ ls hls
index.m3u8  init.mp4  seg0.m4s  seg1.m4s  ...  seg7.m4s
$ cat hls/index.m3u8
#EXTM3U
#EXT-X-VERSION:7
#EXT-X-TARGETDURATION:8
#EXT-X-MEDIA-SEQUENCE:0
#EXT-X-MAP:URI="init.mp4"
#EXTINF:7.083622222222222,
seg0.m4s
#EXTINF:6.083622222222222,
seg1.m4s
...
#EXT-X-ENDLIST
```

Any web server can deliver such a directory. For players that want transport
stream segments, say `-f ts-hls`; `transmux --help` lists all formats.

## And back

A transport stream from the MP4 file:

```console
$ transmux movie.mp4 -o movie.ts
transmux: mp4 → ts
```

`transmux` does not read playlists. The segments of one stream, behind their
`init.mp4` and in order, are one file:

```console
$ cat hls/init.mp4 hls/seg?.m4s > joined.cmaf
$ transmux joined.cmaf -o joined.mp4
transmux: mp4 → progressive
```

(`seg?.m4s` finds up to ten segments; with more, take care that `seg10` follows
`seg9`.) The coded pictures and sound have not changed on the way. `ffmpeg` can
show it, if you have it, by a checksum of each stream:

```console
$ ffmpeg -v error -i movie.mp4 -map 0 -c copy -f streamhash -
0,v,SHA256=2d226a6f2b98b4cc0d516c4adb695db41ef262894ebe08cbbf2131df327e0bfd
1,a,SHA256=ca749f43e254e499c3da60b87b485f97d2ec7b1120520a3bb5fb3ade43c365c1
$ ffmpeg -v error -i joined.mp4 -map 0 -c copy -f streamhash -
0,v,SHA256=2d226a6f2b98b4cc0d516c4adb695db41ef262894ebe08cbbf2131df327e0bfd
1,a,SHA256=ca749f43e254e499c3da60b87b485f97d2ec7b1120520a3bb5fb3ade43c365c1
```

## Check

`media-doctor` reads files, playlists and manifests and names what a player may
stumble over:

```console
$ media-doctor check -i movie.mp4
No issues found.
$ media-doctor check-hls -i hls/index.m3u8
No issues found.
$ media-doctor check-dash -i dash/manifest.mpd
No issues found.
```

The recording we started from is not that clean. Its clock is sent too rarely in a
few places:

```console
$ media-doctor check -i h264-aac-40s.ts
Findings: 15 error(s), 0 warning(s), 0 info(s)
   1. [error] [pcr-discontinuity] packet=438 pid=0x0100 PCR delta 121 ms on PID 0x0100, outside the 0..100 ms range ...
...
```

`movie.ts` from above has none of these: `transmux` wrote a new clock. With
`--json` the report is made for programs. <!-- #5277 --> The exit code does not
tell you about findings; read the report.

## Encrypt, with a program

Paid content is encrypted once and unlocked by different systems (Widevine,
PlayReady, FairPlay). The method they share is called Common Encryption. <!-- #5277 -->
The `transmux` command decrypts it; to encrypt, use the library. The program below
does what the command does, with one stage put in between: `CencEncryptStage`.

```console
$ cargo new protect && cd protect
$ cargo add broadcast-core
$ cargo add transmux --features cli
```

`src/main.rs`, complete:

```rust,no_run
use std::error::Error;
use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::path::PathBuf;

use broadcast_core::cenc::CencScheme;
use transmux::cli::{
    CliError, CliResult, Emit, Opts, OutputFormat, detect_container, run_seekable_with,
};
use transmux::{CencEncryptStage, EncryptConfig, IvGen, SubsamplePolicy};

const PROBE_BYTES: u64 = 256 * 1024;
const HELD_UNTIL_TRACKS_ARE_KNOWN: u64 = 16 * 1024 * 1024;

const KEY_ID: [u8; 16] = *b"0123456789abcdef";
const KEY: [u8; 16] = *b"not a secret key";
const IV: [u8; 16] = *b"nor a random one";

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(input), Some(output)) = (args.next(), args.next()) else {
        return Err("usage: protect <input> <output.mpd | output.cmaf>".into());
    };

    let mut file = File::open(input)?;
    let mut start = Vec::new();
    Read::by_ref(&mut file)
        .take(PROBE_BYTES)
        .read_to_end(&mut start)?;
    let container = detect_container(&start)?;
    file.rewind()?;
    let length = file.metadata()?.len();

    let encryption = EncryptConfig::new(
        CencScheme::Cbcs,
        KEY_ID,
        SubsamplePolicy::Video,
        IvGen::Constant(IV),
    );
    let options = Opts {
        format: if output.ends_with(".mpd") {
            OutputFormat::Dash
        } else {
            OutputFormat::Cmaf
        },
        ..Opts::default()
    };
    let mut files = Files {
        main: output.into(),
    };
    run_seekable_with(
        &mut file,
        container,
        Some(length),
        &options,
        &mut files,
        CencEncryptStage::new(KEY, encryption)?,
        HELD_UNTIL_TRACKS_ARE_KNOWN,
    )?;
    Ok(())
}

struct Files {
    main: PathBuf,
}

impl Emit for Files {
    fn append(&mut self, bytes: &[u8]) -> CliResult<()> {
        let mut file = File::options().create(true).append(true).open(&self.main)?;
        Ok(file.write_all(bytes)?)
    }

    fn text(&mut self, manifest: &str) -> CliResult<()> {
        Ok(fs::write(&self.main, manifest)?)
    }

    fn side(&mut self, name: &str, bytes: &[u8]) -> CliResult<()> {
        Ok(fs::write(self.main.with_file_name(name), bytes)?)
    }

    fn rename_side(&mut self, from: &str, to: &str) -> CliResult<()> {
        Ok(fs::rename(
            self.main.with_file_name(from),
            self.main.with_file_name(to),
        )?)
    }

    fn patch(&mut self, _offset: u64, _bytes: &[u8]) -> CliResult<()> {
        Err(CliError::ProgressiveNeedsSeekableOutput)
    }

    fn seekable(&self) -> bool {
        false
    }
}
```

```console
$ mkdir ../protected
$ cargo run -- ../movie.mp4 ../protected/manifest.mpd
$ cargo run -- ../movie.mp4 ../protected.cmaf
$ cd ..
```

What happens here:

- `run_seekable_with` is the command's own machinery: it reads the input piece by
  piece, finds the tracks, cuts the segments and writes the manifest. The film is
  never in memory as a whole. Leave the stage out by calling `run_seekable`, and
  you have the plain conversion.
- Every sample passes through `CencEncryptStage`. `Cbcs` is the scheme that
  most current devices play.
- `Files` decides where the output goes. Write to an object store instead by
  changing these methods.

The key, its id and the initialisation vector stand in the program so that you can
follow along. In earnest, take them from a key server or a random source, and
never write a key next to the film.

**Check it.** The manifest now names the scheme and the id of the key, but not the
key:

```console
$ media-doctor check-dash -i protected/manifest.mpd
No issues found.
$ grep -m1 ContentProtection protected/manifest.mpd
      <ContentProtection schemeIdUri="urn:mpeg:dash:mp4protection:2011" value="cbcs" cenc:default_KID="30313233-3435-3637-3839-616263646566"/>
```

**Play it.** Save this as `protected/play.html`. Key id and key are the ones from
the program, in hexadecimal:

```html
<!doctype html>
<title>protected</title>
<video id="video" controls muted autoplay playsinline width="640"></video>
<script src="https://cdn.jsdelivr.net/npm/shaka-player@4/dist/shaka-player.compiled.js"></script>
<script type="module">
  const player = new shaka.Player();
  await player.attach(document.getElementById("video"));
  player.configure({
    drm: {
      clearKeys: { "30313233343536373839616263646566": "6e6f74206120736563726574206b6579" },
    },
  });
  await player.load("manifest.mpd");
</script>
```

```console
$ python3 -m http.server --bind 127.0.0.1 --directory protected
```

Open <http://localhost:8000/play.html> in Chrome. Take out the `player.configure`
call, and it stays black. A service does not put keys in a page, of course: there
the player asks a licence server, which `transmux` does not include.

**Decrypt it** with the command, given the key id and the key. <!-- #5277 -->
`--decrypt` does not write `.mp4` yet, so the output is `.cmaf`, a fragmented MP4
file; a second `transmux clear.cmaf -o clear.mp4` converts it. The coded pictures
and sound are those we started with, as `streamhash` shows:

```console
$ transmux protected.cmaf --decrypt \
    --key 30313233343536373839616263646566:6e6f74206120736563726574206b6579 -o clear.cmaf
transmux: mp4 → cmaf
$ ffmpeg -v error -i clear.cmaf -map 0 -c copy -f streamhash -
0,v,SHA256=2d226a6f2b98b4cc0d516c4adb695db41ef262894ebe08cbbf2131df327e0bfd
1,a,SHA256=ca749f43e254e499c3da60b87b485f97d2ec7b1120520a3bb5fb3ade43c365c1
```

## Where to go next

- [`transmux`](../../transmux/README.md): the stages one by one, when you want to
  put them together yourself.
- [Camera to browser](camera-to-browser.md): the same for a live stream.
- [`broadcast-cpix`](../../broadcast-cpix/README.md): the document in which packagers
  and key servers exchange keys.
