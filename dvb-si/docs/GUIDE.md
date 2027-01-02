# dvb-si guide: which API to use

[dvb-si on docs.rs](https://docs.rs/dvb-si) · [README][crate-readme] · [Index][index] · [Guide][guide] · [Design][design]

### Pump a whole capture: services, PMT streams, descriptors

```rust
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::descriptors::AnyDescriptor;
use dvb_si::tables::AnyTableSection;

use mpeg_ts::reader::PacketReader;
use mpeg_ts::resync::ResyncConfig;
use std::fs::File;
use std::num::NonZeroUsize;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The capture is streamed in 1 MiB reads, never held whole; `PacketReader`
    // frames it into aligned 188-byte packets.
    let file = File::open(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../fixtures/ts/tnt-5w-12732v-isi6-10s.ts"
    ))?;
    let read_chunk = NonZeroUsize::new(1 << 20).unwrap();

    // Follows the PAT to every PMT PID; emits each *changed* CRC-valid section once.
    let config = SiDemuxConfig::for_profile(broadcast_core::Profile::Server);
    let mut demux = SiDemux::new(config);
    let mut services = Vec::new();
    for packet in PacketReader::new(file, read_chunk, ResyncConfig::standard()) {
        for event in demux.feed(&packet?) {
            match event.table_section()? {
                AnyTableSection::SdtSection(sdt) => {
                    for service in &sdt.services {
                        for d in service.descriptors.iter().flatten() {
                            if let AnyDescriptor::Service(svc) = d {
                                // Annex A text decodes on demand.
                                services.push(svc.service_name.decode().into_owned());
                            }
                        }
                    }
                }
                AnyTableSection::PmtSection(pmt) => {
                    for stream in &pmt.streams {
                        let tags: Vec<&str> =
                            stream.es_info.iter().flatten().map(|d| d.name()).collect();
                        println!("PID {} {} {:?}", stream.elementary_pid, stream.stream_type, tags);
                    }
                }
                _ => {}
            }
        }
    }
    assert!(!services.is_empty());
    println!("services: {services:?}");
    Ok(())
}
```

More: [`examples/build_and_parse_pat.rs`](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/examples/build_and_parse_pat.rs),
[`examples/list_services.rs`](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/examples/list_services.rs),
[`examples/service_list.rs`](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/examples/service_list.rs) (channel list with LCNs),
[`examples/epg_now_next.rs`](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/examples/epg_now_next.rs),
[`examples/si_mux.rs`](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/examples/si_mux.rs),
[`examples/carousel_module.rs`](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/examples/carousel_module.rs),
[`examples/private_descriptor.rs`](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/examples/private_descriptor.rs)
(`cargo run -p dvb-si --example <name>`), and the [`dvb-tools`](https://crates.io/crates/dvb-tools) CLI
(`dvb-tools dump file.ts --json`) for a complete analyser built on this crate.

## Which API do I use?

| You have … | Use | Notes |
|---|---|---|
| a TS file / UDP feed / tuner | [`demux::SiDemux`](https://docs.rs/dvb-si/latest/dvb_si/demux/struct.SiDemux.html) → `SectionEvent::table_section()` | feature `ts`; CRC-checked, version-gated, follows the PAT |
| complete section bytes of unknown type | `tables::AnyTableSection::parse` | `AnyTableSection::parse_with(bytes, &TableRegistry)` adds private table_ids |
| complete section bytes of a known type | `tables::<table>::<Name>Section::parse` | e.g. `tables::sdt::SdtSection::parse` |
| a table that spans several sections | `collect::SectionSetCollector` (`.nit()`, `.bat()`, `.sdt()`, `.eit()`, `.table::<T>()`) | `collect::EitCollector` for EIT schedules (spans table_ids) |
| a programme guide to query | `epg::EpgStore` (`now_and_next`, `schedule`) | feature `jiff` |
| follow one service's present programme and be told at each boundary | `epg::PresentEventTracker` (`on_section`, or `feed_ts` with feature `ts` plus `poll_change`; yields `PresentEventChange::Baseline`/`Transition`, bounded by the caller's `queue_cap`) | feature `jiff` |
| a descriptor loop (`DescriptorLoop`) | `.iter()` → `AnyDescriptor` | unknown tags surface as `AnyDescriptor::Unknown`, never panic |
| private / regional descriptors | `descriptors::DescriptorRegistry` + `.iter_with(&reg)` | PDS-/registration-scoped: NorDig LCN, EACEM LCN, AVS2/AVS3, China captions, ATSC captions (0x86, via `with_atsc_caption_service`), your own |
| private extension descriptors (0x7F) | `descriptors::ExtensionRegistry` + `.iter_with_extensions` | |
| an AIT | `tables::ait::AitSection` + `descriptors::ait::parse_ait_loop` | the AIT has its own descriptor namespace |
| a DSM-CC carousel | `carousel::{Dsi, Dii, DownloadDataBlock, ModuleReassembler}` → `carousel::CarouselFs` | `flate2` feature for compressed modules |
| a value to emit | build the struct (`new(..)`), then `Serialize::serialize_into` | then [`mpeg-ts`](https://crates.io/crates/mpeg-ts) packetises it |
| a PAT or CAT too long for one section | `tables::psi_split::split_psi_loop` | the minimal in-cap section sequence, numbered; PAT/CAT/TSDT/PMT serializers refuse a section over the 1021-byte cap with `Error::LimitExceeded` |
| JSON for a UI / log | the `serde` feature (`serde_json::to_string(&section)`) | serialize-only: re-parse from wire bytes, never from JSON |
| a parsed view to keep (cache, other thread) | `owned::Owned<T>` | feature `yoke`; no re-parse, `Send + Sync + 'static` |

### Private descriptors in their scope

```rust
use dvb_si::descriptors::nordig::NordigLogicalChannelV1;
use dvb_si::descriptors::{AnyDescriptor, DescriptorLoop, DescriptorRegistry};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // private_data_specifier = 0x00000029 (NorDig), then a NorDig LCD v1 (tag 0x83):
    // service 0x0001, visible, LCN 5 (NorDig Unified Requirements v3.2.2 Table 12.12).
    let loop_bytes = [0x5F, 0x04, 0x00, 0x00, 0x00, 0x29, 0x83, 0x04, 0x00, 0x01, 0xC0, 0x05];
    let descriptors = DescriptorLoop::new(&loop_bytes);

    // Without opting in, tag 0x83 stays Unknown (it is private) …
    let plain: Vec<_> = descriptors.iter().collect::<Result<_, _>>()?;
    assert!(matches!(plain[1], AnyDescriptor::Unknown { tag: 0x83, .. }));

    // … with the NorDig registry it decodes, because the PDS in front scopes it.
    let mut registry = DescriptorRegistry::new();
    registry.with_nordig_lcn();
    for d in descriptors.iter_with(&registry) {
        if let AnyDescriptor::Other { value, .. } = d? {
            let lcd = value.downcast_ref::<NordigLogicalChannelV1>().ok_or("not NorDig")?;
            assert_eq!(lcd.entries[0].logical_channel_number, 5);
        }
    }
    Ok(())
}
```

[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/README.md
[design]: https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/DESIGN.md
[guide]: https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/GUIDE.md
[index]: https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/TYPES.md
