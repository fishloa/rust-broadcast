//! CMCD oracle: the SVTA Common Media Library's `@svta/cml-cmcd` (Apache-2.0),
//! run with `bun`, decodes every CTA-5004-B section 8.1 raw key list and
//! re-encodes it as raw keys, query argument and headers; ours must agree on
//! every one, and on the payloads the DASH client builds itself.
//!
//! Gate: skips loudly without `bun` or the package, fails instead under
//! `REQUIRE_BUN=1` or `REQUIRE_EXTERNAL_TOOLS=1`. The package comes from
//! `RUST_BROADCAST_CML_CMCD_DIR` (a directory holding
//! `node_modules/@svta/cml-cmcd`) or is installed into a scratch directory
//! with `bun install --frozen-lockfile` from the committed
//! `tests/oracle/cmcd/{package.json,bun.lock}`, whose integrity hashes pin
//! the package and its two peers.

use std::process::Command;
use std::time::Duration;

use dash_runtime::cmcd::{CmcdKey, CmcdPayload, CmcdValue};
use test_fixtures::process::{REQUIRE_EXTERNAL_TOOLS, output_bounded, require_tool, scratch_dir};

const REQUIRE: &str = "REQUIRE_BUN";
const PACKAGE: &str = "@svta/cml-cmcd@2.8.4";
const PACKAGE_DIR_ENV: &str = "RUST_BROADCAST_CML_CMCD_DIR";
const DEADLINE: Duration = Duration::from_secs(120);
/// The install refuses anything the committed `bun.lock` does not pin.
const INSTALL_ARGS: [&str; 2] = ["install", "--frozen-lockfile"];

fn pinned_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/oracle/cmcd")
}

const SCRIPT: &str = r#"
import { decodeCmcd, encodeCmcd, toCmcdQuery, toCmcdHeaders } from "@svta/cml-cmcd";
const lines = (await Bun.file(process.argv[2]).text()).split("\n").filter((l) => l.length > 0);
const order = ["CMCD-Request", "CMCD-Object", "CMCD-Status", "CMCD-Session"];
for (const raw of lines) {
  const d = decodeCmcd(raw);
  const h = toCmcdHeaders(d);
  const headers = order.filter((n) => h[n] !== undefined).map((n) => `${n}: ${h[n]}`);
  console.log([encodeCmcd(d), toCmcdQuery(d), ...headers].join("\t"));
}
"#;

fn ours(p: &CmcdPayload) -> String {
    let mut fields = vec![p.to_string(), p.to_query()];
    for (name, value) in p.to_headers().expect("headers") {
        fields.push(format!("{name}: {value}"));
    }
    fields.join("\t")
}

fn skip_or_fail(why: &str) {
    assert!(
        std::env::var_os(REQUIRE).is_none() && std::env::var_os(REQUIRE_EXTERNAL_TOOLS).is_none(),
        "{why}, and {REQUIRE} or {REQUIRE_EXTERNAL_TOOLS} is set"
    );
    eprintln!("SKIP: cmcd oracle: {why}");
}

fn client_payloads() -> Vec<CmcdPayload> {
    let mut a = CmcdPayload::new();
    a.insert(CmcdKey::Ot, CmcdValue::token("i"));
    a.insert(CmcdKey::Br, CmcdValue::list(vec![(2500, Some("v"))]));
    a.insert(CmcdKey::Sf, CmcdValue::token("d"));
    a.insert(CmcdKey::St, CmcdValue::token("ll"));
    a.insert(CmcdKey::Pr, CmcdValue::decimal_thousandths(1250));
    a.insert(CmcdKey::V, CmcdValue::integer(2));
    a.insert(CmcdKey::Cid, CmcdValue::string("a \"quoted\" \\ id"));
    a.insert(
        CmcdKey::Nor,
        CmcdValue::string_list(vec!["../v/2.m4s".to_owned()]),
    );
    vec![a]
}

#[test]
fn cml_cmcd_agrees_with_every_example_and_client_payload() {
    if !require_tool("bun", "--version", REQUIRE) {
        return;
    }
    let Some(examples) = super::cmcd_spec_examples::request_mode_examples() else {
        return;
    };
    let mut payloads: Vec<CmcdPayload> = examples
        .iter()
        .map(|e| CmcdPayload::parse(&e.raw).expect("example parses"))
        .collect();
    payloads.extend(client_payloads());

    let work = scratch_dir("cmcd-oracle");
    let package_root = match std::env::var_os(PACKAGE_DIR_ENV) {
        Some(dir) => std::path::PathBuf::from(dir),
        None => {
            for file in ["package.json", "bun.lock"] {
                std::fs::copy(pinned_dir().join(file), work.join(file)).expect("copy lockfile");
            }
            let out = output_bounded(
                Command::new("bun").args(INSTALL_ARGS).current_dir(&*work),
                DEADLINE,
            );
            if !out.as_ref().is_ok_and(|o| o.status.success()) {
                skip_or_fail(&format!("`bun install --frozen-lockfile` failed: {out:?}"));
                return;
            }
            work.to_path_buf()
        }
    };
    let script = package_root.join("cmcd-oracle.ts");
    std::fs::write(&script, SCRIPT).expect("script");
    let input = work.join("payloads.txt");
    let lines: Vec<String> = payloads.iter().map(ToString::to_string).collect();
    std::fs::write(&input, lines.join("\n")).expect("input");
    let out = output_bounded(
        Command::new("bun")
            .arg(&script)
            .arg(&input)
            .current_dir(&package_root),
        DEADLINE,
    )
    .expect("run bun");
    let _ = std::fs::remove_file(&script);
    assert!(
        out.status.success(),
        "bun: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let theirs: Vec<String> = String::from_utf8(out.stdout)
        .expect("utf-8")
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(theirs.len(), payloads.len());
    for (p, t) in payloads.iter().zip(&theirs) {
        assert_eq!(&ours(p), t, "payload {p}");
    }
    eprintln!(
        "cmcd oracle: {} payloads agree with {PACKAGE}",
        payloads.len()
    );
}

/// The oracle installs exactly the committed lockfile: every package pinned
/// with an integrity hash, and the install refuses to resolve anything else.
#[test]
fn the_oracle_installs_from_the_committed_lockfile() {
    assert_eq!(INSTALL_ARGS, ["install", "--frozen-lockfile"]);
    let lock = std::fs::read_to_string(pinned_dir().join("bun.lock")).expect("bun.lock");
    for package in [
        "@svta/cml-cmcd@2.8.4",
        "@svta/cml-structured-field-values@",
        "@svta/cml-utils@",
    ] {
        let line = lock
            .lines()
            .find(|l| l.contains(&format!("[\"{package}")))
            .unwrap_or_else(|| panic!("{package} not pinned"));
        assert!(line.contains("sha512-"), "{package} has no integrity hash");
    }
}
