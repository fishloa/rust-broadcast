//! `dvb-tools dump <file.ts> [--json]` — SI section dump.
//!
//! Drives [`SiDemux`] over an aligned 188-byte `.ts` capture and prints one
//! line per emitted (changed) section. With `--json`, the decoded typed table
//! for each section is pretty-printed via `serde_json`.
use std::process::ExitCode;

use broadcast_bitstream::ac4_dsi::Ac4DsiPresentation;
use broadcast_bitstream::ac4_toc::ChannelMode;
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::descriptors::extension::{Ac4, Ac4Dsi, ExtensionBody};
use dvb_si::descriptors::{
    AnyDescriptor, DescriptorLoop, DescriptorRegistry, PDS_EACEM, PDS_NORDIG,
};
use dvb_si::tables::AnyTableSection;

use crate::content;
use crate::util::PacketReader;

/// Label for an `AnyTableSection` — the macro-generated `name()`, with the
/// `table_id` appended for unknowns.
fn table_name(table: &AnyTableSection<'_>) -> String {
    match table {
        AnyTableSection::Unknown { table_id, .. } => format!("UNKNOWN(0x{table_id:02X})"),
        t => t.name().to_string(),
    }
}

/// The AC-4 descriptor's channel mode and dialogue enhancement, then one line for each
/// presentation of its typed `ac4_dsi`.
fn ac4_lines(ac4: &Ac4<'_>) -> Vec<String> {
    let mut lines = Vec::new();
    if let (Some(mode), Some(de)) = (ac4.ac4_channel_mode, ac4.ac4_dialog_enhancement_enabled) {
        lines.push(format!("channel_mode {mode}, dialogue_enhancement {de}"));
    }
    match ac4.dsi() {
        Ac4Dsi::Typed(dsi) => lines.extend(dsi.presentations().iter().enumerate().map(
            |(index, presentation)| {
                format!("presentation {index}: {}", ac4_presentation(presentation))
            },
        )),
        Ac4Dsi::Unparsed { bytes, error } => {
            lines.push(format!(
                "ac4_dsi not typed ({} bytes): {error}",
                bytes.len()
            ));
        }
        _ => {}
    }
    lines
}

fn ac4_presentation(presentation: &Ac4DsiPresentation) -> String {
    let Ac4DsiPresentation::V1(presentation) = presentation else {
        return "of a version that is not typed".into();
    };
    let layout = match presentation.channel() {
        Some(channel) => ChannelMode::from_ch_mode(channel.ch_mode()).map_or_else(
            || format!("ch_mode {}", channel.ch_mode()),
            |m| m.to_string(),
        ),
        None => "objects".into(),
    };
    let mut languages: Vec<String> = Vec::new();
    for tag in presentation
        .substream_groups()
        .iter()
        .flat_map(|group| group.substreams())
        .filter_map(|substream| substream.content_type())
        .map(|content| content.language_tag().escape_ascii().to_string())
    {
        if !tag.is_empty() && !languages.contains(&tag) {
            languages.push(tag);
        }
    }
    let mut text = layout;
    if !languages.is_empty() {
        text.push_str(&format!(", language {}", languages.join(" ")));
    }
    if presentation.de_indicator() == Some(true) {
        text.push_str(", dialogue enhancement");
    }
    text
}

/// Print one indented line per descriptor in `loop_`, decoded through `reg`
/// (so PDS-scoped private tags — e.g. the 0x83 logical_channel under an
/// EACEM/NorDig `private_data_specifier` — resolve instead of showing as
/// `UNKNOWN`). `Other` (runtime-registered) and `Unknown` carry their raw tag.
fn print_descriptors(loop_: &DescriptorLoop<'_>, reg: &DescriptorRegistry, indent: &str) {
    for item in loop_.iter_with(reg) {
        match item {
            Ok(d) => {
                let label = match &d {
                    AnyDescriptor::Unknown { tag, .. } => format!("UNKNOWN(0x{tag:02X})"),
                    AnyDescriptor::Other { tag, .. } => format!("{}(0x{tag:02X})", d.name()),
                    _ => d.name().to_string(),
                };
                println!("{indent}desc {label}");
                for line in content::lines(&d) {
                    println!("{indent}  {line}");
                }
                if let AnyDescriptor::Extension(ext) = &d
                    && let ExtensionBody::Ac4(ac4) = &ext.body
                {
                    for line in ac4_lines(ac4) {
                        println!("{indent}  {line}");
                    }
                }
            }
            Err(e) => println!("{indent}desc <parse error: {e}>"),
        }
    }
}

/// `dvb-tools dump <FILE> [--json]` — returns success on a clean run.
pub fn run(path: &str, json: bool) -> ExitCode {
    let mut packets = match PacketReader::open(path, "dvb-tools dump") {
        Ok(p) => p,
        Err(code) => return code,
    };

    // Registry for the human-mode descriptor walk: enable the PDS-scoped 0x83
    // logical_channel built-in for the common EACEM/NorDig private_data_specifiers
    // so LCNs decode instead of showing as UNKNOWN (mirrors the `services` walk).
    let mut reg = DescriptorRegistry::new();
    reg.with_logical_channel_for_pds(PDS_EACEM)
        .with_logical_channel_for_pds(PDS_NORDIG);

    let mut demux = SiDemux::new(
        SiDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_gate_capacity(crate::util::SI_GATE_CAPACITY),
    );
    for packet in packets.by_ref() {
        for event in demux.feed(&packet) {
            match event.table_section() {
                Ok(table) => {
                    if json {
                        match serde_json::to_string_pretty(&table) {
                            Ok(s) => println!("{s}"),
                            Err(e) => {
                                eprintln!("dvb-tools dump: serialize {}: {e}", event.pid());
                            }
                        }
                    } else {
                        let name = table_name(&table);
                        match event.version() {
                            Some(v) => println!(
                                "pid={} {name} v{v} sn={}",
                                event.pid(),
                                event.section_number().unwrap_or(0)
                            ),
                            None => println!("pid={} {name}", event.pid()),
                        }
                        match &table {
                            AnyTableSection::PmtSection(pmt) => {
                                print_descriptors(&pmt.program_info, &reg, "    ");
                                for st in &pmt.streams {
                                    println!(
                                        "    es pid=0x{:04X} stream_type={}",
                                        st.elementary_pid,
                                        st.stream_type.name()
                                    );
                                    print_descriptors(&st.es_info, &reg, "      ");
                                }
                            }
                            AnyTableSection::SdtSection(sdt) => {
                                for s in &sdt.services {
                                    println!(
                                        "    service 0x{:04X} running_status={}",
                                        s.service_id,
                                        s.running_status.name()
                                    );
                                    print_descriptors(&s.descriptors, &reg, "      ");
                                }
                            }
                            AnyTableSection::NitSection(nit) => {
                                print_descriptors(&nit.network_descriptors, &reg, "    ");
                                for ts in &nit.transport_streams {
                                    println!(
                                        "    ts 0x{:04X} onid=0x{:04X}",
                                        ts.transport_stream_id, ts.original_network_id
                                    );
                                    print_descriptors(&ts.descriptors, &reg, "      ");
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Err(e) => eprintln!("pid={} parse error: {e}", event.pid()),
            }
        }
    }

    if let Err(code) = packets.finish() {
        return code;
    }

    let s = demux.stats();
    eprintln!(
        "-- packets={} sections={} emitted={} suppressed={} crc_failures={} malformed={}",
        s.packets,
        s.sections_completed,
        s.emitted,
        s.suppressed,
        s.crc_failures,
        s.malformed_packets
    );
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `dac4` record GPAC writes for the committed AC-4 stream.
    const GPAC_DAC4: &str = "209a01600000001fffffffe0010ef9000009000011ca02000011c080";

    fn lines(dsi: Option<&[u8]>) -> Vec<String> {
        let mode = dvb_si::descriptors::extension::Ac4ChannelMode::Multichannel;
        ac4_lines(&Ac4::new(
            true,
            dsi.is_some(),
            Some(true),
            Some(mode),
            dsi,
            &[],
        ))
    }

    #[test]
    fn a_real_record_shows_the_layout_of_its_presentation() {
        let lines = lines(Some(&test_fixtures::hex_bytes(GPAC_DAC4)));
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].ends_with("dialogue_enhancement true"), "{lines:?}");
        assert_eq!(lines[1], "presentation 0: 5.1, dialogue enhancement");
    }

    #[test]
    fn a_record_that_does_not_parse_says_so_and_an_absent_one_nothing() {
        assert!(lines(Some(&[0x20]))[1].starts_with("ac4_dsi not typed (1 bytes)"));
        assert_eq!(lines(None).len(), 1);
    }
}
