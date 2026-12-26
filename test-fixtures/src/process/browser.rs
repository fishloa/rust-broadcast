//! The one gate for tests that drive a real browser through Playwright.

use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use super::output_bounded;

/// Set to `1` on a runner that must open a browser: a missing `node`,
/// Playwright package, Chromium or harness file is then a hard failure, never
/// a loud skip. It also lifts [`SOAK`] for the real-browser tests.
pub const REQUIRE_BROWSER_TESTS: &str = "REQUIRE_BROWSER_TESTS";

/// Opt-in switch for the minutes-long soak runs.
pub const SOAK: &str = "RUST_BROADCAST_SOAK";

const LAUNCH_DEADLINE: Duration = Duration::from_secs(60);

const LAUNCH_SCRIPT: &str = "import { chromium } from 'playwright'; \
     const browser = await chromium.launch(); await browser.close();";

fn is_one(name: &str) -> bool {
    std::env::var_os(name).as_deref() == Some(std::ffi::OsStr::new("1"))
}

/// Whether `REQUIRE_BROWSER_TESTS=1`.
#[must_use]
pub fn required() -> bool {
    is_one(REQUIRE_BROWSER_TESTS)
}

/// Whether a test of several minutes runs: under [`SOAK`]`=1` or when a browser is required.
#[must_use]
pub fn long_runs_enabled() -> bool {
    is_one(SOAK) || required()
}

fn launch_failure(assets: &Path) -> Option<String> {
    static LAUNCH: OnceLock<Option<String>> = OnceLock::new();
    LAUNCH
        .get_or_init(|| {
            if !super::tool_available("node", "--version") {
                return Some("`node` is not on PATH".to_string());
            }
            if !assets.join("node_modules/playwright").is_dir() {
                return Some(format!(
                    "{}/node_modules/playwright is missing: run `bun install --frozen-lockfile` there",
                    assets.display()
                ));
            }
            let mut command = Command::new("node");
            command
                .args(["--input-type=module", "-e", LAUNCH_SCRIPT])
                .current_dir(assets);
            match output_bounded(&mut command, LAUNCH_DEADLINE) {
                Ok(out) if out.status.success() => None,
                Ok(out) => Some(format!(
                    "Playwright cannot launch Chromium (run `bunx playwright install chromium`): {}",
                    String::from_utf8_lossy(&out.stderr)
                        .lines()
                        .rfind(|line| !line.trim().is_empty())
                        .unwrap_or_default()
                )),
                Err(e) => Some(format!("the Chromium launch probe did not finish: {e}")),
            }
        })
        .clone()
}

/// Whether `test` can open a browser: `node`, Playwright in `assets`, a Chromium
/// that launches, and every file of `needs` (relative to `assets`).
///
/// Returns `false` after printing why when the test must skip. Under
/// [`REQUIRE_BROWSER_TESTS`]`=1` it panics instead.
///
/// # Panics
/// If something is missing and `REQUIRE_BROWSER_TESTS=1`.
#[must_use]
pub fn ready(test: &str, assets: &Path, needs: &[&str]) -> bool {
    let missing = launch_failure(assets).or_else(|| {
        needs
            .iter()
            .find(|file| !assets.join(file).is_file())
            .map(|file| format!("{} is missing", assets.join(file).display()))
    });
    let Some(why) = missing else {
        return true;
    };
    assert!(
        !required(),
        "{REQUIRE_BROWSER_TESTS}=1 but {test} cannot open a browser: {why}"
    );
    eprintln!(
        "SKIP {test}: {why} (set {REQUIRE_BROWSER_TESTS}=1 to fail instead): this browser test did NOT run"
    );
    false
}
