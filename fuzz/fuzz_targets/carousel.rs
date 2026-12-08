#![no_main]

use broadcast_core::Parse;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Try to parse the DSM-CC section first.
    let section = match dvb_si::tables::dsmcc::DsmccSection::parse(data) {
        Ok(s) => s,
        Err(_) => return,
    };

    let payload = section.payload;

    // Try parsing payload as an UnMessage (DSI or DII).
    if let Ok(un) = dvb_si::carousel::messages::UnMessage::parse(payload) {
        let mut reassembler = dvb_si::carousel::ModuleReassembler::new(
            dvb_si::carousel::ReassemblerLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_module_size(64 * 1024 * 1024)
                .with_max_total_bytes(256 * 1024 * 1024)
                .with_max_slots(16 * 1024)
                .with_max_idle(u64::MAX),
        );
        if let dvb_si::carousel::messages::UnMessage::Dii(dii) = un {
            reassembler.note_dii(&dii);
        }
    }

    // Try parsing payload as a DownloadDataBlock.
    if let Ok(ddb) = dvb_si::carousel::messages::DownloadDataBlock::parse(payload) {
        let mut reassembler = dvb_si::carousel::ModuleReassembler::new(
            dvb_si::carousel::ReassemblerLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_module_size(64 * 1024 * 1024)
                .with_max_total_bytes(256 * 1024 * 1024)
                .with_max_slots(16 * 1024)
                .with_max_idle(u64::MAX),
        );
        let _ = reassembler.feed_ddb(&ddb);
    }
});
