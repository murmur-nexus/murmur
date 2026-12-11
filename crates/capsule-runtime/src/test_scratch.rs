//! Scratch folders for this crate's tests, placed by where the build actually is rather than by
//! the checkout's layout, and off `/tmp` for tests whose subject is only true there.
//!
//! The runtime refuses host paths under `/tmp` and drops sealed binds under the runtime paths, so
//! a test about either needs a folder elsewhere. The build output folder is the first choice: a
//! developer host keeps it on the filesystem the work happens on, and it exists wherever
//! `CARGO_TARGET_DIR`, `build.target-dir` or a default `target/` put it, including when the
//! checkout itself has no `target/`.

use std::path::{Path, PathBuf};

/// The folder Cargo builds into: the nearest ancestor of the running test binary that holds
/// Cargo's `CACHEDIR.TAG`, or the binary's own folder when no ancestor does. The binary's path is
/// canonicalized first, so a symlinked `target/` resolves to the folder it names.
fn build_output_dir() -> PathBuf {
    let exe = std::env::current_exe().expect("the running test binary has a path");
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    let parent = exe.parent().unwrap_or(Path::new("/"));
    parent
        .ancestors()
        .find(|dir| dir.join("CACHEDIR.TAG").is_file())
        .unwrap_or(parent)
        .to_path_buf()
}

/// A new temporary folder in the first of the build output folder, `$HOME` and `/var/tmp` that
/// resolves to a directory whose canonical path is not under `/tmp` or
/// [`crate::temp_dir::canonical_tmp`] and that takes a new folder.
///
/// When none qualifies, as for a build under `/tmp` run with `HOME` under `/tmp` and `/var/tmp`
/// read-only, the error is one line naming each candidate, why it does not qualify, and the fix.
pub(crate) fn outside_tmp() -> Result<tempfile::TempDir, String> {
    let tmp = [PathBuf::from("/tmp"), crate::temp_dir::canonical_tmp()];
    let home = std::env::var_os("HOME");
    let mut candidates = vec![build_output_dir()];
    candidates.extend(home.as_ref().map(PathBuf::from));
    candidates.push(PathBuf::from("/var/tmp"));
    let mut rejected = Vec::new();
    for candidate in &candidates {
        let reason = match std::fs::canonicalize(candidate) {
            Err(err) => format!("cannot be resolved ({err})"),
            Ok(path) if !path.is_dir() => "is not a directory".to_string(),
            Ok(path) if tmp.iter().any(|tmp| path.starts_with(tmp)) => {
                "lies under /tmp".to_string()
            }
            Ok(path) => match tempfile::tempdir_in(&path) {
                Ok(root) => return Ok(root),
                Err(err) => format!("cannot be written ({err})"),
            },
        };
        rejected.push(format!("{} {reason}", candidate.display()));
    }
    if home.is_none() {
        rejected.push("HOME is not set".to_string());
    }
    Err(format!(
        "this test needs a writable scratch folder outside /tmp, because what it checks is only \
         true off /tmp, and no candidate qualifies ({}), so build outside /tmp (for example with \
         CARGO_TARGET_DIR) or set HOME to a writable folder outside it",
        rejected.join("; ").replace('\n', " ")
    ))
}

/// A new temporary folder: [`outside_tmp`]'s, or one in the build output folder when no
/// candidate qualifies, which may then lie under `/tmp`. For tests whose outcome does not depend
/// on where the folder is; it panics only when the build output folder cannot take a new folder
/// either.
pub(crate) fn beside_build() -> tempfile::TempDir {
    outside_tmp().unwrap_or_else(|_| tempfile::tempdir_in(build_output_dir()).unwrap())
}
