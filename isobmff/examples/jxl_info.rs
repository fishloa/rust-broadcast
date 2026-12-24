//! Print the boxes of a JPEG XL container, its codestream level and frame
//! index, and the codestream a `jxlp` series joins into.
//!
//! ```bash
//! cargo run -p isobmff --example jxl_info -- fixtures/jxl/idx.jxl
//! ```

use std::path::Path;

use broadcast_common::bounded::{Limit, read_file_bounded};
use broadcast_core::Parse;
use isobmff::jxl::{JxlBox, JxlFile};

const FILE_LIMIT: Limit = Limit::new("JPEG XL file", 64 * 1024 * 1024);

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| {
        eprintln!("usage: jxl_info <FILE>");
        std::process::exit(2);
    });
    let bytes = read_file_bounded(Path::new(&path), FILE_LIMIT).expect("read the input file");
    let file = JxlFile::parse(&bytes).expect("a JPEG XL container");
    for item in file.boxes() {
        match item {
            JxlBox::Part(part) => println!(
                "jxlp part {}{}, {} bytes",
                part.index(),
                if part.is_last() { " (last)" } else { "" },
                part.data().len()
            ),
            JxlBox::Brotli(brob) => println!(
                "brob wrapping {}, {} compressed bytes",
                String::from_utf8_lossy(&brob.inner_type()),
                brob.compressed().len()
            ),
            other => println!("{}", other.name()),
        }
    }
    println!("codestream level {}", file.level());
    if let Some(index) = file.frame_index() {
        println!(
            "frame index: tick {}/{} s, {} frames",
            index.tnum(),
            index.tden(),
            index.entries().len()
        );
    }
    let codestream = file.assemble_codestream();
    println!("codestream: {} bytes", codestream.bytes().len());
    for issue in codestream.issues() {
        println!("issue: {issue}");
    }
}
