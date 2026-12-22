//! A preset is one opaque `.mur.zip` whose `murmur.yaml` declares `runtime: preset`: `mur
//! publish` stores it, `mur index` lists it as `kind: "preset"`, and `mur install` fetches it by
//! name into a clean store without reading or installing anything it holds. An archive holding an
//! entry that escapes its root, a link, two entries naming one path or more bytes than the
//! decompression ceiling is refused by install, publish and index before anything is written.
//!
//! GitHub is the loopback `MockGitHub` reached through `MUR_GITHUB_API_BASE`, with no token in
//! reach.

use crate::common;

use std::{
    fs,
    io::{Cursor, Write},
    path::Path,
    process::Output,
    time::Duration,
};

use assert_cmd::Command;
use common::github_release::{publish_dir, MockGitHub};
use serde_json::{json, Value};
use tempfile::TempDir;
use zip::{write::SimpleFileOptions, ZipWriter};

const REPO: &str = "ana/murmur-artifacts";
const OWNER: u64 = 4242;
const TAG: &str = "v1";
const DRIVER: &str = "ana/driver-anthropic";
const VERSION: &str = "0.1.0";
const ZIP: &str = "preset-review-0.1.0.mur.zip";

/// A scratch `HOME` whose config allows the `ana` scope, with empty stores.
fn scratch_home() -> TempDir {
    let home = tempfile::tempdir().unwrap();
    fs::create_dir_all(home.path().join(".murmur")).unwrap();
    fs::write(
        home.path().join(".murmur/config.yaml"),
        "registry:\n  scopes:\n    allow: [ana]\n",
    )
    .unwrap();
    home
}

/// `mur <args>` in `cwd` under `home`, against `stub` when given, with no GitHub token in reach
/// and `env` set.
fn mur_with(
    home: &Path,
    cwd: &Path,
    stub: Option<&MockGitHub>,
    env: &[(&str, &str)],
    args: &[&str],
) -> Output {
    let mut command = Command::cargo_bin("mur").unwrap();
    command
        .env("HOME", home)
        .env_remove("GITHUB_TOKEN")
        .env_remove("MURMUR_ROOST_URL")
        .current_dir(cwd)
        .timeout(Duration::from_secs(300))
        .args(args);
    if let Some(stub) = stub {
        command.env("MUR_GITHUB_API_BASE", &stub.api_base);
    }
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().unwrap()
}

fn mur(home: &Path, cwd: &Path, stub: Option<&MockGitHub>, args: &[&str]) -> Output {
    mur_with(home, cwd, stub, &[], args)
}

fn assert_exit(output: &Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn assert_code(output: &Output, code: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(&format!("[{code}]")),
        "expected {code}\nstdout:\n{}\nstderr:\n{stderr}",
        String::from_utf8_lossy(&output.stdout)
    );
}

/// This `mur`'s release: its version without pre-release.
fn this_release() -> String {
    let version = semver::Version::parse(env!("CARGO_PKG_VERSION")).unwrap();
    format!("{}.{}.{}", version.major, version.minor, version.patch)
}

type Extra = fn(&mut ZipWriter<Cursor<Vec<u8>>>, SimpleFileOptions);

/// The environment one refusal case runs `mur` with.
type Env = &'static [(&'static str, &'static str)];

/// The `preset-review` archive: a roster folder, a capsule folder pinning [`DRIVER`], an
/// instruction file and a root `junk.wasm` that is not a component, then whatever `extra` adds.
fn preset_bytes(requires_mur: &str, extra: Extra) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    let file = |zip: &mut ZipWriter<Cursor<Vec<u8>>>, name: &str, text: &[u8]| {
        zip.start_file(name, options).unwrap();
        zip.write_all(text).unwrap();
    };
    file(
        &mut zip,
        "murmur.yaml",
        format!(
            "name: preset-review\nversion: {VERSION}\nruntime: preset\ndescription: Sets up a \
             review board.\nrequires:\n  mur: {requires_mur}\n  nexus: 0.9.0\n"
        )
        .as_bytes(),
    );
    for folder in ["rosters/", "rosters/review/", "capsules/", "capsules/lead/"] {
        zip.add_directory(folder, options).unwrap();
    }
    file(
        &mut zip,
        "rosters/review/roster.yaml",
        b"roster_version: 1\nmembers:\n  - name: lead\n    source: ../../capsules/lead\n    entry: true\n",
    );
    file(
        &mut zip,
        "rosters/review/murmur.yaml",
        b"name: review\nversion: 0.1.0\nruntime: roster\n",
    );
    file(
        &mut zip,
        "capsules/lead/murmur.yaml",
        format!(
            "name: lead\nversion: 0.1.0\nruntime: capsule\nexecution: static\nartifacts:\n  - \
             name: {DRIVER}\n    version: {VERSION}\n    runtime: driver\n"
        )
        .as_bytes(),
    );
    file(
        &mut zip,
        "capsules/lead/murmur.lock",
        format!(
            "lock_version: 3\nartifacts:\n- name: {DRIVER}\n  resolved_version: {VERSION}\n  \
             sha256:\n    any: {}\n",
            "ab".repeat(32)
        )
        .as_bytes(),
    );
    file(
        &mut zip,
        "instructions/stage-plan.md",
        b"# Plan\n\nWrite the plan.\n",
    );
    file(&mut zip, "junk.wasm", b"\0asm not a component");
    extra(&mut zip, options);
    zip.finish().unwrap().into_inner()
}

/// Where the store under `home` keeps `scope/preset-review@0.1.0`.
fn stored(home: &Path, scope: &str) -> std::path::PathBuf {
    home.join(".murmur/artifacts")
        .join(scope)
        .join("preset-review")
        .join(VERSION)
        .join(ZIP)
}

#[test]
fn a_preset_is_published_indexed_installed_on_a_clean_store_and_found_by_name_and_version() {
    let staging = tempfile::tempdir().unwrap();
    let preset = preset_bytes(&this_release(), |_, _| {});
    fs::write(staging.path().join(ZIP), &preset).unwrap();

    // Home A publishes the archive as it is.
    let home_a = scratch_home();
    let output = mur(
        home_a.path(),
        staging.path(),
        None,
        &["publish", &format!("./{ZIP}")],
    );
    assert_exit(&output, 0);
    assert_eq!(fs::read(stored(home_a.path(), "local")).unwrap(), preset);

    // The source's index lists it as a preset, with no interfaces and both requirements.
    common::create_driver_artifact(
        staging.path(),
        DRIVER,
        VERSION,
        &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
    );
    let stub = MockGitHub::start();
    stub.repository(REPO, OWNER);
    let index: Value = serde_json::from_slice(&publish_dir(&stub, REPO, TAG, staging.path()))
        .expect("the index is JSON");
    let entry = index["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|artifact| artifact["name"] == "preset-review")
        .unwrap_or_else(|| panic!("no preset-review in {index:#}"));
    assert_eq!(entry["kind"], "preset", "{entry:#}");
    assert_eq!(entry["exports"], json!([]), "{entry:#}");
    assert_eq!(entry["imports"], json!([]), "{entry:#}");
    assert_eq!(
        entry["requires"],
        json!({"mur": this_release(), "nexus": "0.9.0"}),
        "{entry:#}"
    );

    // A clean home B installs it by name, and only it.
    let home_b = scratch_home();
    let cwd = tempfile::tempdir().unwrap();
    let output = mur(
        home_b.path(),
        cwd.path(),
        Some(&stub),
        &["install", "-g", "ana/preset-review@0.1.0", "--json"],
    );
    assert_exit(&output, 0);
    let report = common::json_document(&output);
    assert_eq!(
        report["installed"],
        json!([{"name": "ana/preset-review", "version": VERSION}]),
        "{report:#}"
    );
    assert_eq!(report["failed"], json!([]), "{report:#}");
    let scope_entries: Vec<String> = fs::read_dir(home_b.path().join(".murmur/artifacts/ana"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(scope_entries, ["preset-review"]);
    let driver_asset = stub.asset_path(REPO, TAG, "driver-anthropic-0.1.0.mur.zip");
    assert!(!stub.paths().contains(&driver_asset), "{:#?}", stub.paths());

    // It is found at the documented path, beside its SHA-256.
    let path = stored(home_b.path(), "ana");
    assert_eq!(fs::read(&path).unwrap(), preset);
    let sha256 = fs::read_to_string(path.with_file_name("preset-review-0.1.0.sha256")).unwrap();
    assert_eq!(sha256.trim(), murmur_artifact::sha256_hex(&preset));

    let output = mur(home_b.path(), cwd.path(), None, &["list", "-g", "--json"]);
    assert_exit(&output, 0);
    let listing = common::json_document(&output);
    let row = listing["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "ana/preset-review")
        .unwrap_or_else(|| panic!("no ana/preset-review in {listing:#}"));
    assert_eq!(row["runtime"], "preset", "{row:#}");
    assert_eq!(row["store"], "global", "{row:#}");
}

#[test]
fn a_preset_holding_an_unsafe_entry_is_refused_and_nothing_is_stored() {
    let variants: [(&str, Extra, Env); 5] = [
        (
            "an entry with a .. component",
            |zip, options| {
                zip.start_file("../escape.txt", options).unwrap();
                zip.write_all(b"out").unwrap();
            },
            &[],
        ),
        (
            "an entry named from /",
            |zip, options| {
                zip.start_file("/etc/escape.txt", options).unwrap();
                zip.write_all(b"out").unwrap();
            },
            &[],
        ),
        (
            "a symlink entry",
            |zip, options| {
                zip.add_symlink("capsules/lead/link", "/etc/passwd", options)
                    .unwrap();
            },
            &[],
        ),
        (
            "a second spelling of one entry",
            |zip, options| {
                zip.start_file("./instructions/stage-plan.md", options)
                    .unwrap();
                zip.write_all(b"other plan").unwrap();
            },
            &[],
        ),
        (
            "entries past the decompression ceiling",
            |zip, options| {
                zip.start_file("instructions/big.md", options).unwrap();
                zip.write_all(&[b'x'; 4096]).unwrap();
            },
            &[("MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES", "2048")],
        ),
    ];
    // The zip writer refuses a name it already wrote, so the exact duplicate is a second name of
    // the same length renamed in place: local header and central directory both.
    let mut exact_duplicate = preset_bytes(&this_release(), |zip, options| {
        zip.start_file("instructions/stage-plaN.md", options)
            .unwrap();
        zip.write_all(b"other plan").unwrap();
    });
    let (from, to) = (b"instructions/stage-plaN.md", b"instructions/stage-plan.md");
    let mut at = 0;
    while let Some(found) = exact_duplicate[at..]
        .windows(from.len())
        .position(|window| window == from)
    {
        exact_duplicate[at + found..at + found + to.len()].copy_from_slice(to);
        at += found + to.len();
    }
    assert!(at > 0, "the second name was renamed");

    let cases: Vec<(&str, Vec<u8>, Env)> = variants
        .iter()
        .map(|(label, extra, env)| (*label, preset_bytes(&this_release(), *extra), *env))
        .chain([("one exact name twice", exact_duplicate, &[] as Env)])
        .collect();

    let home = scratch_home();
    let local = home.path().join(".murmur/artifacts/local/preset-review");
    for (label, bytes, env) in &cases {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(ZIP), bytes).unwrap();

        let output = mur_with(
            home.path(),
            dir.path(),
            None,
            env,
            &["install", "-g", &format!("./{ZIP}"), "--json"],
        );
        assert_exit(&output, 1);
        let report = common::json_document(&output);
        assert_eq!(
            report["failed"][0]["code"], "E-REG-021",
            "{label}: {report:#}"
        );
        assert_eq!(report["installed"], json!([]), "{label}: {report:#}");
        assert!(!local.exists(), "{label}: install stored it");

        let output = mur_with(
            home.path(),
            dir.path(),
            None,
            env,
            &["publish", &format!("./{ZIP}")],
        );
        assert_exit(&output, 1);
        assert_code(&output, "E-REG-021");
        assert!(!local.exists(), "{label}: publish stored it");

        let out = tempfile::tempdir().unwrap();
        let index = out.path().join("artifacts-index.json");
        let output = mur_with(
            home.path(),
            dir.path(),
            None,
            env,
            &[
                "index",
                dir.path().to_str().unwrap(),
                "--repo",
                REPO,
                "--release",
                TAG,
                "-o",
                index.to_str().unwrap(),
            ],
        );
        assert_ne!(output.status.code(), Some(0), "{label}: index exited 0");
        assert_code(&output, "E-IDX-001");
        assert!(!index.exists(), "{label}: index was written");
    }

    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join(ZIP),
        preset_bytes(&this_release(), |_, _| {}),
    )
    .unwrap();
    let output = mur(
        home.path(),
        dir.path(),
        None,
        &["install", "-g", &format!("./{ZIP}"), "--json"],
    );
    assert_exit(&output, 0);
    assert!(local.join(VERSION).join(ZIP).exists());
}
