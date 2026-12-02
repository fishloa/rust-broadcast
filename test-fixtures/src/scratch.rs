//! The one scratch-directory mechanism for every test, bench, example run and
//! tool in the workspace.
//!
//! [`scratch_dir`] returns a [`Scratch`] guard whose `Drop` removes the
//! directory tree, so scratch disappears when the test ends, including when it
//! panics. Nothing else in the workspace may ask the system for a temporary
//! directory: the `scratch` family of `workspace-guards` fails on
//! `std::env::temp_dir()`, a `/tmp` literal and `tempfile::` everywhere except
//! this file.
//!
//! # Root
//! [`ROOT_ENV`] (`RUST_BROADCAST_SCRATCH`) names the root when set and
//! non-empty; otherwise the root is `std::env::temp_dir()`, which honours
//! `TMPDIR` on Unix and `TMP`/`TEMP` on Windows.
//!
//! # Keeping a directory for debugging
//! With [`KEEP_ENV`] (`RUST_BROADCAST_KEEP_SCRATCH=1`) a guard leaves its
//! directory in place and prints the path to stderr when it is dropped.
//!
//! # A long-lived tool inside the directory
//! A test that hands the path to a child process which outlives a statement
//! (a server, a packager, a media server) must declare the child's
//! [`KillOnDrop`](crate::process::KillOnDrop) AFTER the [`Scratch`], because
//! locals drop in reverse declaration order and the child has to be dead
//! before the tree is removed; in a struct, declare the `KillOnDrop` field
//! BEFORE the `Scratch` field, because fields drop in declaration order.

use std::fmt;
use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const ROOT_ENV: &str = "RUST_BROADCAST_SCRATCH";
pub const KEEP_ENV: &str = "RUST_BROADCAST_KEEP_SCRATCH";

static CALL_COUNTER: AtomicU64 = AtomicU64::new(0);

fn flag_enabled(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| !v.is_empty() && v != "0")
}

/// The directory every scratch directory is created under.
#[must_use]
pub fn scratch_root() -> PathBuf {
    match std::env::var_os(ROOT_ENV) {
        Some(root) if !root.is_empty() => PathBuf::from(root),
        _ => std::env::temp_dir(),
    }
}

/// An owned scratch directory, removed with its contents on drop.
pub struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    /// The directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.dir
    }
}

impl Deref for Scratch {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.dir
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        &self.dir
    }
}

impl AsRef<std::ffi::OsStr> for Scratch {
    fn as_ref(&self) -> &std::ffi::OsStr {
        self.dir.as_os_str()
    }
}

impl fmt::Debug for Scratch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Scratch").field(&self.dir).finish()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if flag_enabled(std::env::var_os(KEEP_ENV).as_deref()) {
            eprintln!("{KEEP_ENV}: kept scratch directory {}", self.dir.display());
            return;
        }
        remove_tree(&self.dir);
    }
}

fn remove_tree(path: &Path) {
    if fs::remove_dir_all(path).is_ok() || !path.exists() {
        return;
    }
    if path.is_file() {
        let _ = fs::remove_file(path);
        return;
    }
    restore_access(path);
    let _ = fs::remove_dir_all(path);
}

#[cfg(unix)]
fn restore_access(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    const OWNER_RWX: u32 = 0o700;
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if !meta.is_dir() {
        return;
    }
    let mode = meta.permissions().mode() | OWNER_RWX;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            restore_access(&entry.path());
        }
    }
}

#[cfg(not(unix))]
fn restore_access(_path: &Path) {}

/// A fresh, empty scratch directory named after `tag`, unique to this process
/// AND to this call, under [`scratch_root`].
///
/// Two suites running at once, or two nextest processes, never collide: the
/// name carries the process id and a per-call counter. See the module
/// documentation for the drop order a test with a long-lived child needs.
///
/// # Panics
/// If the directory cannot be created.
#[must_use]
pub fn scratch_dir(tag: &str) -> Scratch {
    let call = CALL_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = scratch_root().join(format!("{tag}-{}-{call}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create scratch dir");
    Scratch { dir }
}

/// One file path inside its own scratch directory, for a test that needs a
/// file name to hand to a tool rather than a directory. The path dereferences
/// to the (not yet written) file; the directory goes when this drops.
#[derive(Debug)]
pub struct ScratchFile {
    path: PathBuf,
    _dir: Scratch,
}

impl Deref for ScratchFile {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for ScratchFile {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<std::ffi::OsStr> for ScratchFile {
    fn as_ref(&self) -> &std::ffi::OsStr {
        self.path.as_os_str()
    }
}

/// A [`ScratchFile`] named `name`, in a fresh scratch directory named after
/// `tag`.
///
/// # Panics
/// If the directory cannot be created.
#[must_use]
pub fn scratch_file(tag: &str, name: &str) -> ScratchFile {
    let dir = scratch_dir(tag);
    ScratchFile {
        path: dir.join(name),
        _dir: dir,
    }
}

#[cfg(test)]
mod tests {
    use super::{Scratch, flag_enabled, scratch_dir, scratch_file};
    use std::ffi::OsStr;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::path::PathBuf;

    #[test]
    fn two_scratch_dirs_with_one_tag_never_share_a_path() {
        let first = scratch_dir("shared-tag");
        let second = scratch_dir("shared-tag");
        assert_ne!(first.path(), second.path());
        assert!(first.is_dir() && second.is_dir());
    }

    #[test]
    fn the_directory_and_its_contents_go_on_normal_exit() {
        let dir: PathBuf;
        {
            let scratch = scratch_dir("normal-exit");
            dir = scratch.path().to_path_buf();
            std::fs::create_dir_all(scratch.join("nested/deeper")).expect("nested");
            std::fs::write(scratch.join("nested/deeper/file.bin"), b"x").expect("file");
            assert!(dir.is_dir());
        }
        assert!(!dir.exists(), "{} survived", dir.display());
    }

    #[test]
    fn the_directory_goes_when_the_test_panics() {
        let mut seen: Option<PathBuf> = None;
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            let scratch: Scratch = scratch_dir("panic-exit");
            seen = Some(scratch.path().to_path_buf());
            std::fs::write(scratch.join("file.bin"), b"x").expect("file");
            panic!("the test body fails");
        }));
        assert!(outcome.is_err());
        let dir = seen.expect("scratch was created");
        assert!(!dir.exists(), "{} survived a panic", dir.display());
    }

    #[test]
    fn a_scratch_file_path_lives_in_a_directory_that_goes_with_it() {
        let file = scratch_file("file-guard", "out.bin");
        let dir = file.parent().expect("parent").to_path_buf();
        std::fs::write(&file, b"x").expect("write");
        assert!(file.is_file());
        drop(file);
        assert!(!dir.exists());
    }

    #[test]
    fn a_keep_flag_is_set_by_any_value_but_empty_or_zero() {
        assert!(flag_enabled(Some(OsStr::new("1"))));
        assert!(!flag_enabled(Some(OsStr::new("0"))));
        assert!(!flag_enabled(Some(OsStr::new(""))));
        assert!(!flag_enabled(None));
    }
}
