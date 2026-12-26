# Read a DVB stream

[Documentation](../README.md) · Guides: [Camera to browser](camera-to-browser.md) · **Read a DVB stream** · [Repackage a file](repackage-a-file.md) · [Build a player](build-a-player.md)

A digital TV signal, once received, is an *MPEG transport stream*: packets of 188
bytes in which several TV channels travel together. Between the pictures it
carries tables that say what is inside: the channels (called *services*), the
programme guide, and for each channel its video, sound and subtitle streams. This
guide reads them, first with a ready command, then with a program of about a
hundred lines that takes a recording or a live multicast.

You need Rust 1.95.0 or later and a recording. This one is ten seconds of French
terrestrial TV:

```console
$ curl -LO https://raw.githubusercontent.com/fishloa/rust-broadcast/main/fixtures/ts/tnt-5w-12732v-isi6-10s.ts
$ cargo install dvb-tools
```

## With the command

**Which services are there?**

```console
$ dvb-tools services tnt-5w-12732v-isi6-10s.ts
LCN    1  onid=0x20FA tsid=0x0006 service=0x0601  H.264/AVC HD digital television service  "TF1"  running=running
LCN    8  onid=0x20FA tsid=0x0006 service=0x0609  H.264/AVC HD digital television service  "LCP"  running=running
...
-- services=5 with_lcn=5 sdt_collected=1 nit_collected=1
```

LCN is the channel number on the remote control. `service` identifies the channel
inside this stream, `tsid` the stream and `onid` the network it comes from.

**What is on?**

```console
$ dvb-tools epg tnt-5w-12732v-isi6-10s.ts
service 0x0601  TF1
    event_id=0x7857  start=2026-04-11T00:45:00Z  duration=0h32m00s  "50' inside. "Le mag" (55/106)"
    event_id=0x7858  start=2026-04-11T01:15:00Z  duration=0h20m00s  "Plus belle la vie, encore..."
...
```

Times are UTC. The guide is sent in a loop that can take a minute or more, so a
short recording has only a part of it.

**What does a service consist of?** `dump` prints every table once, and again
only when it changes:

```console
$ dvb-tools dump tnt-5w-12732v-isi6-10s.ts
...
pid=0x0064 PROGRAM_MAP v1 sn=0
    es pid=0x0078 stream_type=H.264/AVC
    es pid=0x0082 stream_type=PES Private Data
      desc ISO_639_LANGUAGE
      desc ENHANCED_AC3
...
```

This is the programme map of one service: a video stream and a sound stream, each
with its *PID*, the number on its packets. The lines with `desc` are
*descriptors*, small records that explain the stream they stand under. Add
`--json` to see every field of them. The output is long; write it to a file, because
`dump` stops with an error message when it is cut off with `head`. <!-- #5277 --> Which descriptors exist and what is in them:
[DESCRIPTORS.md](../../dvb-si/docs/DESCRIPTORS.md); the same for tables:
[TABLES.md](../../dvb-si/docs/TABLES.md).

`dvb-tools` reads files only. The program below also listens to the network.

## As a program

It prints each service with its channel number, the languages of its sound (from
the descriptor `ISO_639_LANGUAGE` above) and its events.

```console
$ cargo new tvguide && cd tvguide
$ cargo add broadcast-core dvb-si dvb-stream futures-util
$ cargo add tokio --features fs,macros,rt
```

`src/main.rs`, complete:

```rust,no_run
use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::num::NonZeroUsize;
use std::time::Duration;

use broadcast_core::Profile;
use dvb_si::collect::SectionSetCollector;
use dvb_si::demux::{SectionEvent, SiDemuxConfig};
use dvb_si::descriptors::AnyDescriptor;
use dvb_si::epg::EpgStore;
use dvb_si::services::{ServiceList, ServiceListLimits, logical_channel_registry};
use dvb_si::tables::AnyTableSection;
use dvb_stream::{SectionStream, UdpSectionStream};
use futures_util::{Stream, StreamExt};

const LISTEN_FOR: Duration = Duration::from_secs(10);
const TABLES_IN_PROGRESS: NonZeroUsize = NonZeroUsize::new(256).unwrap();

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let source = std::env::args()
        .nth(1)
        .ok_or("usage: tvguide <file.ts | udp://group:port>")?;
    let limits = SiDemuxConfig::for_profile(Profile::Device);

    let mut guide = Guide::new();
    if let Some(address) = source.strip_prefix("udp://") {
        let group: SocketAddrV4 = address.parse()?;
        let local = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, group.port());
        let sections = UdpSectionStream::bind_multicast(local, *group.ip(), limits).await?;
        let _ = tokio::time::timeout(LISTEN_FOR, guide.read(sections)).await;
    } else {
        let file = tokio::fs::File::open(source).await?;
        guide.read(SectionStream::new(file, limits)).await;
    }
    guide.print();
    Ok(())
}

struct Guide {
    services: ServiceList,
    events: EpgStore,
    sound: BTreeMap<u16, Vec<String>>,
}

impl Guide {
    fn new() -> Self {
        Self {
            services: ServiceList::new(ServiceListLimits::for_profile(Profile::Device)),
            events: EpgStore::for_profile(Profile::Device),
            sound: BTreeMap::new(),
        }
    }

    async fn read(&mut self, mut sections: impl Stream<Item = SectionEvent> + Unpin) {
        let mut collector = SectionSetCollector::new(TABLES_IN_PROGRESS);
        let channel_numbers = logical_channel_registry();
        while let Some(section) = sections.next().await {
            self.services.feed_section(
                &mut collector,
                &channel_numbers,
                section.pid(),
                section.bytes(),
            );
            match section.table_section() {
                Ok(AnyTableSection::EitSection(_)) => {
                    if let Err(error) = self.events.feed(section.bytes()) {
                        eprintln!("programme guide section skipped: {error}");
                    }
                }
                Ok(AnyTableSection::PmtSection(programme)) => {
                    let languages = programme
                        .streams
                        .iter()
                        .flat_map(|stream| stream.es_info.iter())
                        .filter_map(|descriptor| match descriptor {
                            Ok(AnyDescriptor::Iso639Language(found)) => Some(found.entries),
                            _ => None,
                        })
                        .flatten()
                        .map(|entry| format!("{} ({})", entry.language_code, entry.audio_type))
                        .collect();
                    self.sound.insert(programme.program_number, languages);
                }
                _ => {}
            }
        }
    }

    fn print(&self) {
        for service in self.services.sorted() {
            let number = service.logical_channel_number.unwrap_or_default();
            let name = service.service_name.unwrap_or_default();
            println!("{number:>3}  {name}");
            if let Some(languages) = self.sound.get(&service.key.service_id) {
                println!("     sound: {}", languages.join(", "));
            }
            for event in self.events.events(service.key).unwrap_or_default() {
                let start = event.start_time.map(|t| t.to_string()).unwrap_or_default();
                println!(
                    "     {start}  {}",
                    event.event_name.as_deref().unwrap_or("?")
                );
            }
        }
    }
}
```

```console
$ cargo run -- ../tnt-5w-12732v-isi6-10s.ts
  1  TF1
     sound: fra (undefined), qaa (undefined), qad (undefined)
     2026-04-11T00:45:00Z  50' inside. "Le mag" (55/106)
     2026-04-11T01:15:00Z  Plus belle la vie, encore...
  8  LCP
     sound: fra (undefined)
     2026-04-11T00:01:00Z  Questions au gouvernement
     2026-04-11T00:57:00Z  La politique et moi
...
```

`qaa` and `qad` are not languages of the standard list but codes left to each
country; in France they mark the original version and the audio description.

What happens here:

- `SectionStream` and `UdpSectionStream` find the packets, put the tables
  together and check them. You get a `SectionEvent` for each table section that is
  new or changed, whatever the source.
- `ServiceList` joins two tables: names come from the SDT, channel numbers from the
  NIT. `EpgStore` collects the programme guide, whose tables are cut into many
  sections. `Profile::Device` limits how much both may hold.
- `section.table_section()` parses the section. `AnyTableSection` has one variant
  for each table type and `AnyDescriptor` one for each descriptor type; to read
  something else, match another variant.

## From multicast

In a head-end, and behind many satellite and IPTV receivers, the stream arrives as
UDP packets to a *multicast* group, an address that any number of machines can
listen to. Give the program the group and the port; it listens for ten seconds:

```console
$ cargo run -- udp://239.255.0.1:5000
```

To try it without a head-end, start the program and send the recording from a
second terminal. This Python script stays on your own machine:

```python
import socket, time

out = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
out.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_TTL, 0)
out.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_LOOP, 1)
with open("tnt-5w-12732v-isi6-10s.ts", "rb") as recording:
    while packets := recording.read(7 * 188):
        out.sendto(packets, ("239.255.0.1", 5000))
        time.sleep(0.002)
```

If nothing arrives from a real network, the machine may listen on the wrong
interface. `UdpSectionStream::bind` takes a `MulticastJoin` (from the crate
`broadcast-net`) that names the interface. A sender that uses RTP instead of plain
UDP needs no change.

## Where to go next

- The examples of [`dvb-si`](../../dvb-si/examples/): what is on now and next,
  private descriptors, building tables and sending them.
- [Repackage a file](repackage-a-file.md): take one of the channels to MP4 or HLS.
- [WHAT-TO-USE.md](../WHAT-TO-USE.md): checking a stream against the measurement
  guidelines, repairing it, T2-MI, scrambling.
