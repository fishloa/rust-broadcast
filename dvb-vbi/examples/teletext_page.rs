//! Compose an EBU Teletext subtitle page from the fields of a committed
//! fixture with `PageAssembler` and print the text after each field.
//!
//! Run with: `cargo run -p dvb-vbi --example teletext_page`

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use dvb_vbi::TeletextDataField;
use dvb_vbi::teletext::PageAssembler;

const FIXTURE_LIMIT: Limit = Limit::new("teletext fixture", 64 * 1024);
const SUBTITLE_MAGAZINE: u8 = 8;
const SUBTITLE_PAGE: u8 = 0x88;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = test_fixtures::path("subtitles/teletext-subtitle-synthetic.txt");
    let listing = read_file_bounded_string(&path, FIXTURE_LIMIT)?;

    let mut assembler = PageAssembler::new(SUBTITLE_MAGAZINE, SUBTITLE_PAGE);
    for line in listing.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut columns = line.split_whitespace();
        let (Some(pts), Some(hex)) = (columns.next(), columns.next()) else {
            return Err(format!("malformed fixture line: {line}").into());
        };
        let field = TeletextDataField::parse(&test_fixtures::hex_bytes(hex))?;
        assembler.push(&field);
        println!("pts {pts}: {:?}", assembler.display_text());
    }
    Ok(())
}
