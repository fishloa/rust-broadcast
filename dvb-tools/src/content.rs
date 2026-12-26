//! One line per typed descriptor content for the human `dump`.
use dvb_si::descriptors::AnyDescriptor;
use dvb_si::descriptors::data_broadcast::{CarouselParameters, DataBroadcastDescriptor, Selector};
use dvb_si::descriptors::data_broadcast_id::{
    DataBroadcastIdDescriptor, IdSelector, data_broadcast_id_name,
};
use dvb_si::descriptors::fmx_buffer_size::FmxBufferSizeDescriptor;
use dvb_si::descriptors::linkage::{LinkageData, LinkageDescriptor};
use dvb_si::descriptors::mpeg4_audio_extension::{AudioConfig, Mpeg4AudioExtensionDescriptor};
use dvb_si::descriptors::muxcode::{MuxCodeTable, MuxcodeDescriptor};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The typed content lines of `d`, empty for a descriptor with none to show.
pub fn lines(d: &AnyDescriptor<'_>) -> Vec<String> {
    match d {
        AnyDescriptor::Linkage(link) => linkage(link),
        AnyDescriptor::DataBroadcast(d) => data_broadcast(d),
        AnyDescriptor::DataBroadcastId(d) => data_broadcast_id(d),
        AnyDescriptor::Muxcode(d) => muxcode(d),
        AnyDescriptor::FmxBufferSize(d) => buffer_sizes(d),
        AnyDescriptor::Mpeg4AudioExtension(d) => mpeg4_audio(d),
        _ => Vec::new(),
    }
}

fn linkage(link: &LinkageDescriptor<'_>) -> Vec<String> {
    let mut out = vec![format!(
        "{} -> tsid 0x{:04X} onid 0x{:04X} service 0x{:04X}",
        link.linkage_type, link.transport_stream_id, link.original_network_id, link.service_id
    )];
    match link.typed_data() {
        LinkageData::SsuService(ssu) => out.extend(
            ssu.ouis
                .iter()
                .map(|o| format!("oui {} selector [{}]", hex(&o.oui), hex(o.selector))),
        ),
        LinkageData::SsuScan(scan) => out.push(format!("table {}", scan.table_type)),
        LinkageData::IpMacNotification(ip) => {
            for p in &ip.platforms {
                out.push(format!("platform_id 0x{:06X}", p.platform_id));
                out.extend(
                    p.names
                        .iter()
                        .map(|n| format!("platform_name [{}] {}", n.language_code, n.name)),
                );
            }
        }
        LinkageData::IpMacScan(scan) => out.push(match scan.bouquet_id {
            Some(id) => format!("table {} bouquet_id 0x{id:04X}", scan.table_type),
            None => format!("table {}", scan.table_type),
        }),
        LinkageData::DownloadableFonts(fonts) => out.extend(fonts.fonts.iter().map(|f| {
            format!(
                "font_id 0x{:02X}{}",
                f.font_id,
                if f.essential { " essential" } else { "" }
            )
        })),
        LinkageData::NativeIpBootstrap(nip) => {
            out.push(format!(
                "provider {} ({})",
                nip.provider_name, nip.bootstrap_type
            ));
        }
        LinkageData::UserDefined(bytes) => out.push(format!("user defined [{}]", hex(bytes))),
        LinkageData::Unparsed { bytes, error } => out.push(not_typed(bytes, &error)),
        _ => {}
    }
    out
}

fn not_typed(bytes: &[u8], error: &dyn std::fmt::Display) -> String {
    format!("not typed [{}]: {error}", hex(bytes))
}

fn broadcast_id(id: u16) -> String {
    match data_broadcast_id_name(id) {
        Some(name) => format!("data_broadcast_id 0x{id:04X} {name}"),
        None => format!("data_broadcast_id 0x{id:04X}"),
    }
}

fn carousel(p: &CarouselParameters) -> String {
    let millis = |v: Option<u32>| v.map_or_else(|| "any".to_string(), |ms| format!("{ms} ms"));
    format!(
        "{}, transaction {}, DSI time-out {}, DII time-out {}, leak rate {} byte/s",
        p.carousel_type,
        p.transaction_id
            .map_or_else(|| "any".to_string(), |id| format!("0x{id:08X}")),
        millis(p.time_out_dsi_ms),
        millis(p.time_out_dii_ms),
        p.leak_rate_bytes_per_second()
    )
}

fn data_broadcast(d: &DataBroadcastDescriptor<'_>) -> Vec<String> {
    let mut out = vec![format!(
        "{} component_tag 0x{:02X} [{}] {}",
        broadcast_id(d.data_broadcast_id),
        d.component_tag,
        d.language_code,
        d.text
    )];
    match d.typed_selector() {
        Selector::MultiprotocolEncapsulation(mpe) => out.push(format!(
            "MAC address bytes {}, IP to MAC mapping {}, alignment {} bits, {} sections per datagram",
            mpe.mac_address_range,
            mpe.mac_ip_mapping,
            mpe.alignment,
            mpe.max_sections_per_datagram
        )),
        Selector::DataCarousel(info) => out.push(carousel(&info.parameters)),
        Selector::ObjectCarousel(info) => {
            out.push(carousel(&info.parameters));
            out.extend(
                info.object_names
                    .iter()
                    .map(|n| format!("object [{}] {}", n.language_code, n.name)),
            );
        }
        Selector::HigherProtocol(info) => out.push(format!(
            "{} private [{}]",
            info.protocol,
            hex(info.private_data)
        )),
        Selector::Applications(apps) => {
            for app in &apps {
                out.push(format!(
                    "application {:08x}.{:04x} {}",
                    app.organization_id, app.application_id, app.application_type
                ));
                out.extend(
                    app.names
                        .iter()
                        .map(|n| format!("name [{}] {}", n.language_code, n.application_name)),
                );
            }
        }
        Selector::Raw([]) => {}
        Selector::Raw(bytes) => out.push(format!("selector [{}]", hex(bytes))),
        Selector::Unparsed { bytes, error } => out.push(not_typed(bytes, &error)),
        _ => {}
    }
    out
}

fn data_broadcast_id(d: &DataBroadcastIdDescriptor<'_>) -> Vec<String> {
    let mut out = vec![broadcast_id(d.data_broadcast_id)];
    match d.typed_selector() {
        IdSelector::Ssu(ssu) => out.extend(ssu.oui_entries.iter().map(|e| {
            let version = if e.update_versioning_flag {
                format!(" version {}", e.update_version)
            } else {
                String::new()
            };
            format!(
                "oui {} {}{version} selector [{}]",
                hex(&e.oui),
                e.update_type,
                hex(e.selector)
            )
        })),
        IdSelector::IpMacNotification(info) => out.extend(info.sub_tables.iter().map(|t| {
            let version = if t.versioned {
                format!(" version {}", t.version)
            } else {
                String::new()
            };
            format!(
                "platform_id 0x{:06X} {}{version}",
                t.platform_id, t.action_type
            )
        })),
        IdSelector::ApplicationTypes(types) => out.extend(
            types
                .iter()
                .map(|t| format!("application_type {}", t.application_type)),
        ),
        IdSelector::Raw([]) => {}
        IdSelector::Raw(bytes) => out.push(format!("selector [{}]", hex(bytes))),
        IdSelector::Unparsed { bytes, error } => out.push(not_typed(bytes, &error)),
        _ => {}
    }
    out
}

fn muxcode(d: &MuxcodeDescriptor<'_>) -> Vec<String> {
    match d.typed_entries() {
        MuxCodeTable::Entries(entries) => entries
            .iter()
            .flat_map(|e| {
                let head = format!("MuxCode {} version {}", e.mux_code, e.version);
                let rows = e.substructures.iter().map(|s| {
                    let slots: Vec<String> = s
                        .slots
                        .iter()
                        .map(|t| format!("channel {} {} bytes", t.channel, t.number_of_bytes))
                        .collect();
                    format!("  repeat {} [{}]", s.repetition_count, slots.join(", "))
                });
                std::iter::once(head).chain(rows).collect::<Vec<_>>()
            })
            .collect(),
        MuxCodeTable::Unparsed { bytes, error } => vec![not_typed(bytes, &error)],
        _ => Vec::new(),
    }
}

fn buffer_sizes(d: &FmxBufferSizeDescriptor<'_>) -> Vec<String> {
    let Ok(sizes) = d.typed_buffers() else {
        return Vec::new();
    };
    let default = format!("default buffer {} bytes", sizes.default_buffer_size);
    std::iter::once(default)
        .chain(
            sizes
                .channels
                .iter()
                .map(|c| format!("channel {} buffer {} bytes", c.channel, c.buffer_size)),
        )
        .collect()
}

fn mpeg4_audio(d: &Mpeg4AudioExtensionDescriptor) -> Vec<String> {
    match d.typed_audio_specific_config() {
        AudioConfig::Typed(asc) => vec![format!(
            "audioSpecificConfig {} {} channels {}",
            asc.audio_object_type(),
            asc.effective_sampling_frequency()
                .map_or_else(|| "reserved rate".to_string(), |hz| format!("{hz} Hz")),
            asc.channel_configuration()
        )],
        AudioConfig::Unparsed { bytes, error } => vec![not_typed(bytes, &error)],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::lines;
    use dvb_si::descriptors::parse_loop;

    fn shown(descriptor: &[u8]) -> Vec<String> {
        lines(&parse_loop(descriptor).next().unwrap().unwrap())
    }

    #[test]
    fn mpeg4_descriptors_show_their_typed_content() {
        assert_eq!(
            shown(&[0x21, 8, 7, 0x41, 1, 0x17, 0xF0, 0x10, 0x01, 0xFD]),
            [
                "MuxCode 4 version 1",
                "  repeat 7 [channel 240 16 bytes, channel 1 253 bytes]"
            ]
        );
        assert_eq!(
            shown(&[0x22, 7, 0, 0x10, 0, 17, 1, 0, 0]),
            ["default buffer 4096 bytes", "channel 17 buffer 65536 bytes"]
        );
        let audio = shown(&[0x2E, 5, 0xF1, 0x29, 2, 0x12, 0x10]);
        assert_eq!(audio.len(), 1);
        assert!(audio[0].contains("44100 Hz"), "{audio:?}");
    }

    #[test]
    fn content_that_does_not_parse_shows_its_bytes() {
        let link = shown(&[0x4A, 9, 0, 1, 0, 2, 0, 3, 0x0B, 9, 0xAB]);
        assert_eq!(link.len(), 2);
        assert!(link[1].starts_with("not typed [09ab]: "), "{link:?}");
        let id = shown(&[0x66, 3, 0, 0xF0, 1]);
        assert!(id[1].starts_with("not typed [01]: "), "{id:?}");
    }
}
