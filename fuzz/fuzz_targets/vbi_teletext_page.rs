#![no_main]

use dvb_vbi::teletext::PageAssembler;
use dvb_vbi::{FRAMING_CODE_EBU, LineHeader, TeletextDataField};
use libfuzzer_sys::fuzz_target;

// The EN 300 706 page decode: arbitrary 42-byte blocks through the public
// header parser and the page assembler. Must never panic, whatever the bytes
// claim (a Hamming double-bit error, an unknown national option, a row no
// page carries).
fuzz_target!(|data: &[u8]| {
    if data.len() > test_fixtures::fuzz::INPUT_CAP_256K {
        return;
    }
    let mut assembler = PageAssembler::new(8, 0x88);
    for chunk in data.chunks(dvb_vbi::TXT_DATA_BLOCK_LEN) {
        let mut block = [0u8; dvb_vbi::TXT_DATA_BLOCK_LEN];
        block[..chunk.len()].copy_from_slice(chunk);
        let field = TeletextDataField {
            header: LineHeader::new(true, 0),
            framing_code: FRAMING_CODE_EBU,
            txt_data_block: block,
        };
        let _ = assembler.display_text();
        let _ = assembler.styled_rows();
        if let Some(page) = assembler.push(&field) {
            let _ = page.rows();
            let _ = page.header();
        }
    }
    let _ = assembler.display_text();
    let _ = assembler.styled_rows();
});
