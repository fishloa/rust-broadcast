//! `xmllint --schema` oracle for the ISO/IEC 23009-1 ed6 MPD schema.

use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use super::{Scratch, output_bounded, require_tool, scratch_dir, tool};

const SCHEMA_DIR_REL: &str = "specs/iso_iec_23009-1_dash_2026_ed6_schema";
const SCHEMA_FILE: &str = "DASH-MPD.xsd";
const XLINK_FILE: &str = "xlink.xsd";
const XLINK_REMOTE: &str = "http://www.w3.org/XML/2008/06/xlink.xsd";
const XLINK_STUB: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="http://www.w3.org/1999/xlink">
  <xs:attribute name="href" type="xs:anyURI"/>
  <xs:attribute name="actuate" type="xs:string"/>
  <xs:attribute name="type" type="xs:string"/>
  <xs:attribute name="show" type="xs:string"/>
</xs:schema>
"#;
const XMLLINT: &str = "xmllint";
const XMLLINT_VERSION_ARG: &str = "--version";
const DEADLINE: Duration = Duration::from_secs(60);
/// Set (to any value) to make a missing `xmllint` a hard failure of
/// [`dash_mpd_schema`] instead of a loud skip; `tools/run-oracles.sh` sets it.
pub const REQUIRE_XMLLINT: &str = "REQUIRE_XMLLINT";

/// The offline copy of the MPD schema; its scratch directory is removed when
/// this value drops, so keep it alive across every [`validate`] that uses it.
#[derive(Debug)]
pub struct Schema {
    file: PathBuf,
    _dir: Scratch,
}

impl Deref for Schema {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.file
    }
}

fn offline_schema(private_dir: &Path) -> Schema {
    let dir = scratch_dir("dash-xsd");
    for entry in std::fs::read_dir(private_dir)
        .expect("read schema dir")
        .flatten()
    {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "xsd") {
            let text = std::fs::read_to_string(&path).expect("read xsd");
            let text = text.replace(XLINK_REMOTE, XLINK_FILE);
            std::fs::write(dir.join(entry.file_name()), text).expect("write xsd");
        }
    }
    std::fs::write(dir.join(XLINK_FILE), XLINK_STUB).expect("write xlink stub");
    Schema {
        file: dir.join(SCHEMA_FILE),
        _dir: dir,
    }
}

/// The ed6 MPD schema and a usable `xmllint`, or `None` after a loud
/// `SKIPPED` line when either is absent.
///
/// # Panics
/// `xmllint` is absent and [`REQUIRE_XMLLINT`] or
/// [`REQUIRE_EXTERNAL_TOOLS`](super::REQUIRE_EXTERNAL_TOOLS) is set.
#[must_use]
pub fn dash_mpd_schema(who: &str) -> Option<Schema> {
    if !require_tool(XMLLINT, XMLLINT_VERSION_ARG, REQUIRE_XMLLINT) {
        return None;
    }
    let dir = super::super::private_root()?.join(SCHEMA_DIR_REL);
    if !dir.join(SCHEMA_FILE).exists() {
        eprintln!("SKIPPED {who}: private schema not checked out");
        return None;
    }
    Some(offline_schema(&dir))
}

/// Validate `xml` against `schema`; the error carries xmllint's diagnostics.
///
/// # Errors
/// The xmllint stdout/stderr text when the document is rejected or the tool
/// cannot be run.
pub fn validate(schema: &Path, name: &str, xml: &str) -> Result<(), String> {
    let dir = scratch_dir("xsd-validate");
    let tmp = dir.join(format!("{name}.xml"));
    std::fs::write(&tmp, xml).map_err(|e| e.to_string())?;
    let out = output_bounded(
        Command::new(tool(XMLLINT))
            .arg("--noout")
            .arg("--schema")
            .arg(schema)
            .arg(&tmp),
        DEADLINE,
    );
    let out = out.map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}
