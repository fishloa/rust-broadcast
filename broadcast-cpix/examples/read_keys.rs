use std::env;
use std::path::PathBuf;

use broadcast_common::bounded::{Limit, read_file_bounded};
use broadcast_cpix::{Limits, Profile, parse};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = PathBuf::from(env::args().nth(1).ok_or("usage: read_keys <CPIX file>")?);
    let bytes = read_file_bounded(&path, Limit::new("CPIX document", 32 * 1024 * 1024))?;
    let limits = Limits::for_profile(Profile::Embedded)
        .with_xml(
            broadcast_common::xml_chars::XmlLimits::for_profile(broadcast_core::Profile::Embedded)
                .with_max_bytes(32 * 1024 * 1024),
        )
        .with_max_keys(4_096)
        .with_max_drm_systems(4_096)
        .with_max_rules(4_096)
        .with_max_recipients(256)
        .with_max_signatures(256);
    let doc = parse(&bytes, &limits)?;
    for key in doc.content_keys() {
        println!("{}", key.kid);
    }
    Ok(())
}
