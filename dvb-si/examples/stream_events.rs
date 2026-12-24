//! Read DSM-CC stream events and NPT references (`table_id` 0x3D) out of a
//! transport stream.
//!
//! Run with: `cargo run -p dvb-si --example stream_events`
//!
//! A "do it now" event is how a broadcaster tells a receiver to fire an HbbTV
//! or MHP application event; the descriptor list of the section is walked in
//! its own tag space, so a tag that means something else in DVB SI is never
//! misread. The capture is a three-section stream built for the tests.

use std::num::NonZeroUsize;

use broadcast_core::Parse;
use dvb_si::descriptors::stream::{AnyStreamDescriptor, StreamDescriptorSelector};
use dvb_si::tables::dsmcc::DsmccSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::reader::PacketReader;
use mpeg_ts::resync::{LOCK_CONFIRMATIONS, PacketStride, ResyncConfig, Unlocked};
use mpeg_ts::ts::{SectionReassembler, TsPacket};

const STREAM_PID: Pid = Pid::from_const(0x0589);
const READ_CHUNK_LEN: NonZeroUsize = NonZeroUsize::MIN.saturating_add((1 << 16) - 1);
const RESYNC: ResyncConfig = ResyncConfig::standard()
    .with_confirmations(NonZeroUsize::MIN.saturating_add(LOCK_CONFIRMATIONS - 1))
    .with_strides(&PacketStride::ALL)
    .with_unlocked(Unlocked::KeepWindow);

fn show(bytes: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    let section = DsmccSection::parse(bytes)?;
    let (Some(selector), Some(list)) = (
        section.stream_descriptor_selector(),
        section.stream_descriptors(),
    ) else {
        return Ok(());
    };
    println!("section {selector} (version {})", section.version_number);
    if let StreamDescriptorSelector::DoItNowEvent { event_id } = selector {
        println!("  do it now event {event_id:#06X}");
    }
    for descriptor in list.iter() {
        match descriptor? {
            AnyStreamDescriptor::StreamEvent(e) => println!(
                "  event {:#06X} at NPT {} private data {:02X?}",
                e.event_id, e.event_npt, e.private_data
            ),
            AnyStreamDescriptor::NptReference(n) => println!(
                "  NPT reference: time base {} STC {} -> NPT {}, scale {}/{}",
                n.content_id,
                n.stc_reference,
                n.npt_reference,
                n.scale_numerator,
                n.scale_denominator
            ),
            other => println!("  {}", other.name()),
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let file = std::fs::File::open(test_fixtures::path("si/dsmcc-stream/stream-descriptors.ts"))?;
    let mut sections = SectionReassembler::default();
    for packet in PacketReader::new(file, READ_CHUNK_LEN, RESYNC) {
        let packet = packet?;
        let packet = TsPacket::parse(&packet)?;
        if packet.header.pid != STREAM_PID {
            continue;
        }
        let Some(payload) = packet.payload else {
            continue;
        };
        sections.feed(payload, packet.header.pusi);
        while let Some(section) = sections.pop_section() {
            show(&section)?;
        }
    }
    Ok(())
}
