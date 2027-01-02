//! The operator pages, the same files as `multimux/docs/` in the repository,
//! built into the documentation so they read on docs.rs.
//!
//! Each module is one page: [`getting_started`], [`configuration`],
//! [`inputs`], [`outputs`], [`security`], [`admin_api`], [`recording`],
//! [`production`] and [`standards`].

#[doc = include_str!("../docs/rustdoc-links.md")]
#[doc = include_str!("../docs/GETTING-STARTED.md")]
pub mod getting_started {}

#[doc = include_str!("../docs/rustdoc-links.md")]
#[doc = include_str!("../docs/CONFIGURATION.md")]
pub mod configuration {}

#[doc = include_str!("../docs/rustdoc-links.md")]
#[doc = include_str!("../docs/INPUTS.md")]
pub mod inputs {}

#[doc = include_str!("../docs/rustdoc-links.md")]
#[doc = include_str!("../docs/OUTPUTS.md")]
pub mod outputs {}

#[doc = include_str!("../docs/rustdoc-links.md")]
#[doc = include_str!("../docs/SECURITY.md")]
pub mod security {}

#[doc = include_str!("../docs/rustdoc-links.md")]
#[doc = include_str!("../docs/ADMIN-API.md")]
pub mod admin_api {}

#[doc = include_str!("../docs/rustdoc-links.md")]
#[doc = include_str!("../docs/RECORDING.md")]
pub mod recording {}

#[doc = include_str!("../docs/rustdoc-links.md")]
#[doc = include_str!("../docs/PRODUCTION.md")]
pub mod production {}

#[doc = include_str!("../docs/rustdoc-links.md")]
#[doc = include_str!("../docs/STANDARDS.md")]
pub mod standards {}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    /// The names of the metrics this crate records, read from the constants
    /// of `src/prometheus.rs` (`pub(crate) const NAME: &str = "multimux_..."`,
    /// on one line or over two).
    fn metrics() -> Vec<String> {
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

    /// Every metric name on the production page is one the code defines, and
    /// every one the code defines is on the page.
    #[test]
    fn every_metric_of_the_code_is_on_the_production_page() {
        let page = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/PRODUCTION.md"),
        )
        .expect("the production page");
        let defined: BTreeSet<String> = metrics().into_iter().collect();
        assert!(!defined.is_empty(), "no metric was read from prometheus.rs");
        let named: BTreeSet<String> = page
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|word| word.starts_with("multimux_"))
            .map(str::to_string)
            .collect();
        let missing: Vec<&String> = defined.difference(&named).collect();
        let extra: Vec<&String> = named.difference(&defined).collect();
        assert!(
            missing.is_empty(),
            "metrics the code defines that PRODUCTION.md does not name: {missing:?}"
        );
        assert!(
            extra.is_empty(),
            "multimux_ names on PRODUCTION.md that the code does not define: {extra:?}"
        );
    }
}
