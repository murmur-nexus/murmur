//! The `dev_version_script` tests, run where git cannot be started: as a child of this test
//! binary whose whole `PATH` holds one `git` that is not executable. With `CI=true` every one of
//! them must fail, so a runner that lost git never reports them as passed.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use tempfile::TempDir;

#[test]
fn on_ci_a_git_that_cannot_run_fails_every_dev_version_test() {
    let dir = TempDir::new().unwrap();
    let git = dir.path().join("git");
    fs::write(&git, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o644)).unwrap();

    let output = Command::new(std::env::current_exe().unwrap())
        .args(["dev_version_script::", "--nocapture", "--test-threads=1"])
        .env("PATH", dir.path())
        .env("CI", "true")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(101), "{output:?}");
    assert!(
        stdout.contains("test result: FAILED. 0 passed; 7 failed"),
        "{stdout}"
    );
}
