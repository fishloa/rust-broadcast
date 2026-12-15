use std::env;
use std::path::PathBuf;

use broadcast_common::bounded::{Limit, read_file_bounded};
use broadcast_cpix::{Limits, Profile, parse, parse_str};

const EXAMPLE_CPIX: &str = r#"<CPIX xmlns="urn:dashif:org:cpix" xmlns:pskc="urn:ietf:params:xml:ns:keyprov:pskc" version="2.3">
  <ContentKeyList>
    <ContentKey kid="bd5adf51-cf04-410f-aac3-ec63a69e929e">
      <Data><pskc:Secret><pskc:PlainValue>3rWoHYasQubO6HbJGrGtLw==</pskc:PlainValue></pskc:Secret></Data>
    </ContentKey>
  </ContentKeyList>
</CPIX>"#;

fn main() -> Result<(), Box<dyn std::error::Error>> {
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
    let doc = match env::args().nth(1) {
        Some(path) => {
            let bytes = read_file_bounded(
                &PathBuf::from(path),
                Limit::new("CPIX document", 32 * 1024 * 1024),
            )?;
            parse(&bytes, &limits)?
        }
        None => parse_str(EXAMPLE_CPIX, &limits)?,
    };
    for key in doc.content_keys() {
        println!("{}", key.kid);
    }
    Ok(())
}
