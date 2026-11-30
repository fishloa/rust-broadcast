//! Normal dependencies that no source under `src/` names but are needed anyway.

/// `(member, dependency, reason)`.
pub const EXEMPT: &[(&str, &str, &str)] = &[(
    "broadcast-auth",
    "md-5",
    "the library name is `md5`, which this lexical guard does not derive from the package name",
)];
