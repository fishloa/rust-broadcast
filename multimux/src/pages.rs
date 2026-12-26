//! The operator pages, the same files as `multimux/docs/` in the repository,
//! built into the documentation so they read on docs.rs.
//!
//! Each module is one page: [`getting_started`], [`configuration`],
//! [`inputs`], [`outputs`], [`security`], [`admin_api`], [`recording`],
//! [`production`] and [`standards`].
//!
//! `keys()` and `metrics()` are for the test that keeps the pages equal to
//! the code.

#[doc = include_str!("../docs/GETTING-STARTED.md")]
pub mod getting_started {}

#[doc = include_str!("../docs/CONFIGURATION.md")]
pub mod configuration {}

#[doc = include_str!("../docs/INPUTS.md")]
pub mod inputs {}

#[doc = include_str!("../docs/OUTPUTS.md")]
pub mod outputs {}

#[doc = include_str!("../docs/SECURITY.md")]
pub mod security {}

#[doc = include_str!("../docs/ADMIN-API.md")]
pub mod admin_api {}

#[doc = include_str!("../docs/RECORDING.md")]
pub mod recording {}

#[doc = include_str!("../docs/PRODUCTION.md")]
pub mod production {}

#[doc = include_str!("../docs/STANDARDS.md")]
pub mod standards {}

/// Every option of the configuration, as `config::keys::dump` writes it: one
/// line `<owner> <name> <variant> <tag> <place>` per key and owner.
#[doc(hidden)]
pub fn keys() -> String {
    crate::config::keys::dump()
}

/// The names of the metrics this crate records, read from the constants of
/// `src/prometheus.rs` (`pub(crate) const NAME: &str = "multimux_..."`, on
/// one line or over two).
#[doc(hidden)]
pub fn metrics() -> Vec<String> {
    let source = include_str!("prometheus.rs");
    let lines: Vec<&str> = source.lines().collect();
    let mut names = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if !line.starts_with("pub(crate) const ") {
            continue;
        }
        let text = if line.contains('"') {
            line.to_string()
        } else {
            format!("{line}\n{}", lines.get(index + 1).copied().unwrap_or(""))
        };
        let Some((_, rest)) = text.split_once('"') else {
            continue;
        };
        let Some((name, _)) = rest.split_once('"') else {
            continue;
        };
        if name.starts_with("multimux_") && name.len() > "multimux_".len() {
            names.push(name.to_string());
        }
    }
    names.sort_unstable();
    names.dedup();
    names
}
