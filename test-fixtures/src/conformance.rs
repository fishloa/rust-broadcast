//! The third fixture tier: MPEG's file-format conformance suite, a read-only
//! submodule whose media is never copied into either fixture repository.

use std::io::Read;
use std::path::{Path, PathBuf};

use crate::{flag_set, main_checkout, workspace};

/// Environment variable that points at a checkout of the suite (the directory
/// that contains `data/`), for a worktree whose own submodule is not populated.
pub const CONFORMANCE_ENV: &str = "MPEG_FF_CONFORMANCE";

/// Environment variable CI sets to `1`: the suite being absent or unfetched is
/// then a hard failure, never a (vacuous) skip.
pub const REQUIRE_CONFORMANCE_ENV: &str = "REQUIRE_MPEG_CONFORMANCE";

/// Where the submodule sits, relative to the workspace root.
pub const CONFORMANCE_SUBMODULE: &str = "third_party/mpeg-ff-conformance";

/// The first line of every Git LFS pointer file.
pub const LFS_POINTER_PREFIX: &[u8] = b"version https://git-lfs.github.com/spec/v1";

const DATA_DIR: &str = "data";

/// Whether `file` is a Git LFS pointer (an unsmudged placeholder) rather than
/// the media it stands for.
#[must_use]
pub fn is_lfs_pointer(file: &Path) -> bool {
    let Ok(mut open) = std::fs::File::open(file) else {
        return false;
    };
    let mut head = vec![0u8; LFS_POINTER_PREFIX.len()];
    open.read_exact(&mut head).is_ok() && head == LFS_POINTER_PREFIX
}

fn has_data(root: &Path) -> bool {
    root.join(DATA_DIR).is_dir()
}

/// The suite checkout, if one is populated: `$MPEG_FF_CONFORMANCE`,
/// `<workspace>/third_party/mpeg-ff-conformance`, then the same path in the
/// main checkout a linked worktree belongs to.
#[must_use]
pub fn conformance_root() -> Option<PathBuf> {
    if let Some(v) = std::env::var_os(CONFORMANCE_ENV) {
        let p = PathBuf::from(v);
        if has_data(&p) {
            return Some(p);
        }
    }
    let own = workspace().join(CONFORMANCE_SUBMODULE);
    if has_data(&own) {
        return Some(own);
    }
    let main = main_checkout()?.join(CONFORMANCE_SUBMODULE);
    has_data(&main).then_some(main)
}

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files_under(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn first_pointer(dir: &Path) -> Option<PathBuf> {
    let mut files = Vec::new();
    files_under(dir, &mut files);
    files.sort();
    files.into_iter().find(|f| is_lfs_pointer(f))
}

/// The suite root for a test that reads it: `Some(root)` when it is checked
/// out with its media fetched, `None` after a loud `SKIPPED` line otherwise.
///
/// # Panics
/// When [`REQUIRE_CONFORMANCE_ENV`] is `1` and the suite is absent, or still
/// holds an LFS pointer (CI checks it out with LFS, so a skip there would hide
/// the test).
#[must_use]
pub fn conformance(who: &str) -> Option<PathBuf> {
    let problem = match conformance_root() {
        None => format!(
            "the MPEG file-format conformance suite is not checked out (git submodule update \
             --init {CONFORMANCE_SUBMODULE} && git -C {CONFORMANCE_SUBMODULE} lfs pull, or set \
             {CONFORMANCE_ENV})"
        ),
        Some(root) => match first_pointer(&root.join(DATA_DIR)) {
            None => return Some(root),
            Some(pointer) => format!(
                "{} is a Git LFS pointer, not the media: run `git -C {} lfs pull`",
                pointer.display(),
                root.display()
            ),
        },
    };
    assert!(
        !flag_set(std::env::var_os(REQUIRE_CONFORMANCE_ENV).as_deref()),
        "{who}: {problem}, but {REQUIRE_CONFORMANCE_ENV}=1"
    );
    eprintln!("{who}: SKIPPED - {problem}");
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pointer_file_is_not_media() {
        let dir = std::env::temp_dir().join("test_fixtures_lfs_pointer");
        std::fs::create_dir_all(&dir).expect("dir");
        let pointer = dir.join("pointer.mp4");
        std::fs::write(
            &pointer,
            b"version https://git-lfs.github.com/spec/v1\noid sha256:00\nsize 1\n",
        )
        .expect("write");
        let media = dir.join("media.mp4");
        std::fs::write(&media, b"\0\0\0\x18ftypmp42 and then some more bytes").expect("write");
        assert!(is_lfs_pointer(&pointer));
        assert!(!is_lfs_pointer(&media));
        assert!(!is_lfs_pointer(&dir.join("absent.mp4")));
        assert_eq!(first_pointer(&dir), Some(pointer));
    }
}
