//! `mur cgroup sweep --parent <path>` on plain directories, driven through the real binary: it
//! removes the empty `murmur-<pid>-p` trees of gone processes, counts the ones named for a live
//! process, ignores every other name, and refuses a parent that is missing or owned by another
//! uid. Needs no cgroup: outside cgroupfs `rmdir` behaves alike on empty directories.

#![cfg(target_os = "linux")]

use std::fs;
use std::path::Path;
use std::process::Output;

use assert_cmd::Command;
use tempfile::TempDir;

/// A pid no process has: a short child spawned and reaped.
fn dead_pid() -> u32 {
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    pid
}

/// `mur cgroup sweep --parent <parent>` with `HOME` a scratch directory.
fn sweep(parent: &Path) -> Output {
    let home = TempDir::new().unwrap();
    Command::cargo_bin("mur")
        .unwrap()
        .args(["cgroup", "sweep", "--parent"])
        .arg(parent)
        .env("HOME", home.path())
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn the_sweep_removes_only_the_tree_of_a_gone_launch() {
    let parent = TempDir::new().unwrap();
    let root = parent.path();
    let dead = dead_pid();
    let live = std::process::id();
    fs::create_dir_all(root.join(format!("murmur-{dead}-p/murmur-supervisor"))).unwrap();
    fs::create_dir_all(root.join(format!("murmur-{live}-p"))).unwrap();
    fs::create_dir_all(root.join("other")).unwrap();

    let output = sweep(root);

    let stdout = text(&output.stdout);
    assert!(output.status.success(), "{stdout}{}", text(&output.stderr));
    assert_eq!(
        stdout,
        format!(
            "swept {}\n  removed  murmur-{dead}-p\nremoved 1, running 1, left 0\n",
            root.display()
        )
    );
    assert!(!root.join(format!("murmur-{dead}-p")).exists());
    assert!(root.join(format!("murmur-{live}-p")).is_dir());
    assert!(root.join("other").is_dir());
}

#[test]
fn a_missing_parent_is_refused_with_e_io_001() {
    let parent = TempDir::new().unwrap();
    let missing = parent.path().join("missing");

    let output = sweep(&missing);

    let stderr = text(&output.stderr);
    assert!(!output.status.success(), "{}", text(&output.stdout));
    assert!(stderr.contains("E-IO-001"), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "{} does not exist or is not a directory",
            missing.display()
        )),
        "{stderr}"
    );
}

#[test]
fn a_parent_owned_by_another_uid_is_refused_with_e_io_002() {
    if euid_is_root() {
        eprintln!("[SKIP-HOST] a_parent_owned_by_another_uid_is_refused_with_e_io_002: runs as root, who owns /");
        return;
    }
    let before: Vec<_> = fs::read_dir("/")
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name())
        .collect();

    let output = sweep(Path::new("/"));

    let stderr = text(&output.stderr);
    assert!(!output.status.success(), "{}", text(&output.stdout));
    assert!(stderr.contains("E-IO-002"), "{stderr}");
    assert!(
        stderr.contains("/ is not owned by this uid (owner 0)"),
        "{stderr}"
    );
    let after: Vec<_> = fs::read_dir("/")
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
    assert_eq!(before, after);
}

/// Whether this process runs as uid 0, read from `/proc/self/status`.
fn euid_is_root() -> bool {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find_map(|line| line.strip_prefix("Uid:"))
                .and_then(|uids| uids.split_whitespace().nth(1).map(|euid| euid == "0"))
        })
        .unwrap_or(false)
}
