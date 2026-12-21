//! The `version_cmd` tests that read the checkout's commit, run where git cannot answer: as a
//! child of this test binary, with a `PATH` whose `git` cannot run or knows no history. With
//! `CI=true` they must fail, so a runner that lost git never reports them as passed. The test
//! that reads no commit still runs there and skips nothing.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::TempDir;

const READS_THE_COMMIT: &str =
    "version_cmd::version_prints_the_mur_version_the_served_level_and_its_packages";
const READS_NO_COMMIT: &str = "version_cmd::dash_dash_version_is_unchanged";

/// A folder holding only a `git` with `mode`; as the whole `PATH`, or ahead of it.
fn git_folder(script: &str, mode: u32) -> TempDir {
    let dir = TempDir::new().unwrap();
    let git = dir.path().join("git");
    fs::write(&git, script).unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(mode)).unwrap();
    dir
}

/// A `git` that exists but cannot be started: `Permission denied`.
fn unrunnable_git() -> TempDir {
    git_folder("#!/bin/sh\nexit 0\n", 0o644)
}

/// A `git` that runs and answers as it does in a copy of the sources without `.git`.
fn git_without_history() -> TempDir {
    git_folder(
        "#!/bin/sh\ncase \"$1\" in --version) echo 'git version 2.43.0' ;; \
         *) echo 'fatal: not a git repository (or any of the parent directories): .git' >&2; \
         exit 128 ;; esac\n",
        0o755,
    )
}

/// One test of this binary, run alone in a child with `path` as its `PATH` and `ci` as `CI`.
fn run_one(test: &str, path: &str, ci: Option<&str>) -> Output {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([test, "--exact", "--nocapture", "--test-threads=1"])
        .env("PATH", path);
    match ci {
        Some(value) => command.env("CI", value),
        None => command.env_remove("CI"),
    };
    command.output().unwrap()
}

fn path_with(dir: &Path, rest: Option<String>) -> String {
    match rest {
        Some(rest) => format!("{}:{rest}", dir.display()),
        None => dir.display().to_string(),
    }
}

fn assert_failed_once(output: &Output) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(101), "{output:?}");
    assert!(
        stdout.contains("test result: FAILED. 0 passed; 1 failed"),
        "{stdout}"
    );
}

#[test]
fn on_ci_a_git_that_cannot_run_fails_the_commit_test() {
    let git = unrunnable_git();
    let output = run_one(READS_THE_COMMIT, &path_with(git.path(), None), Some("true"));
    assert_failed_once(&output);
}

#[test]
fn on_ci_a_checkout_without_history_fails_the_commit_test() {
    let git = git_without_history();
    let rest = std::env::var("PATH").ok();
    let output = run_one(READS_THE_COMMIT, &path_with(git.path(), rest), Some("true"));
    assert_failed_once(&output);
}

#[test]
fn a_test_that_reads_no_commit_runs_without_git() {
    let git = unrunnable_git();
    let output = run_one(READS_NO_COMMIT, &path_with(git.path(), None), None);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{output:?}");
    assert!(stdout.contains("test result: ok. 1 passed"), "{stdout}");
    assert!(
        !stdout.contains("[SKIP]") && !stderr.contains("[SKIP]"),
        "{stdout}{stderr}"
    );
}
