//! Data for the `scratch` guard: the one file allowed to name the system
//! temporary directory, the guard's own files, the roots outside the
//! workspace that are scanned too, and the members that are skipped.

pub const HELPER_FILE: &str = "test-fixtures/src/scratch.rs";

pub const SELF_FILES: &[&str] = &[
    "workspace-guards/tests/guards/scratch.rs",
    "workspace-guards/tests/guards/scratch_data.rs",
];

pub const EXTRA_ROOTS: &[&str] = &["demo", "fuzz", "tools/differential-sweep"];

/// `(workspace member, reason)`: a member skipped by the guard.
pub const EXEMPT: &[(&str, &str)] = &[];
