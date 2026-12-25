//! `mur pins set <scope>/<name>@<version>`: picks an exact version of one declared artifact, in
//! `murmur.yaml` and `murmur.lock` together or in neither. The source is the loopback
//! `MockGitHub` reached through `MUR_GITHUB_API_BASE`; nothing here reaches the network.

use crate::common;

use std::{fs, path::PathBuf, process::Output, time::Duration};

use assert_cmd::Command;
use common::github_release::{mur_index, release_assets, write_zip, MockGitHub};
use tempfile::TempDir;

const REPO: &str = "ana/murmur-artifacts";
const OWNER: u64 = 4242;
const TAG: &str = "v1";
const NAME: &str = "ana/counter-tool";
const UNREACHABLE: &str = "http://127.0.0.1:9";

const MANIFEST: &str = "# pins fixture: keep this comment\n\
name: pins-fixture\n\
version: 0.0.1\n\
artifacts:\n  \
# the counter tool\n  \
- name: ana/counter-tool\n    \
version: 0.1.0   # chosen by hand\n    \
runtime: tool\n";

/// The `murmur.lock` that pins `ana/counter-tool@0.1.0`, whose bytes the store does not hold.
const LOCK: &str = "lock_version: 3\n\
artifacts:\n\
- name: ana/counter-tool\n  \
resolved_version: 0.1.0\n  \
sha256:\n    \
any: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n  \
origin: operator\n";

/// A project declaring `ana/counter-tool@0.1.0` and a source publishing the versions asked for.
struct Project {
    home: TempDir,
    proj: TempDir,
    stub: MockGitHub,
}

/// One version the source publishes: its number, the mur it requires and whether the asset's
/// bytes differ from the ones its index lists.
struct Published(&'static str, Option<&'static str>, bool);

impl Project {
    fn new(published: &[Published]) -> Self {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join(".murmur")).unwrap();
        fs::write(
            home.path().join(".murmur/config.yaml"),
            "registry:\n  scopes:\n    allow: [murmur, ana]\n",
        )
        .unwrap();
        let proj = tempfile::tempdir().unwrap();
        fs::write(proj.path().join("murmur.yaml"), MANIFEST).unwrap();
        fs::write(proj.path().join("murmur.lock"), LOCK).unwrap();

        let staging = tempfile::tempdir().unwrap();
        for Published(version, requires, _) in published {
            let requires = requires
                .map(|mur| format!("requires:\n  mur: {mur}\n"))
                .unwrap_or_default();
            write_zip(
                &staging
                    .path()
                    .join(format!("counter-tool-{version}.mur.zip")),
                &format!("name: counter-tool\nversion: {version}\nruntime: tool\n{requires}"),
                &[("tool.wasm", &wat::parse_str("(component)").unwrap())],
            );
        }
        let index = mur_index(staging.path(), REPO, TAG, None);
        let mut assets = release_assets(staging.path());
        for (file, bytes) in &mut assets {
            let tampered = published.iter().any(|Published(version, _, tampered)| {
                *tampered && file.contains(&format!("-{version}."))
            });
            if tampered {
                bytes.push(0);
            }
        }
        assets.push(("artifacts-index.json".to_string(), index));
        let stub = MockGitHub::start();
        stub.repository(REPO, OWNER);
        stub.release(REPO, TAG, assets);
        Self { home, proj, stub }
    }

    fn mur(&self, api_base: &str, args: &[&str]) -> Output {
        Command::cargo_bin("mur")
            .unwrap()
            .env("HOME", self.home.path())
            .env("MUR_GITHUB_API_BASE", api_base)
            .env_remove("GITHUB_TOKEN")
            .env_remove("MURMUR_ROOST_URL")
            .current_dir(self.proj.path())
            .timeout(Duration::from_secs(300))
            .args(args)
            .output()
            .unwrap()
    }

    fn set(&self, reference: &str) -> Output {
        self.mur(&self.stub.api_base, &["pins", "set", reference])
    }

    fn file(&self, name: &str) -> String {
        fs::read_to_string(self.proj.path().join(name)).unwrap()
    }

    fn stored(&self, version: &str) -> PathBuf {
        self.proj
            .path()
            .join(".murmur/artifacts/ana/counter-tool")
            .join(version)
            .join(format!("counter-tool-{version}.mur.zip"))
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn assert_exit(output: &Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout:\n{}\nstderr:\n{}",
        stdout(output),
        stderr(output)
    );
}

/// Both files are what `Project::new` wrote.
fn assert_unchanged(project: &Project) {
    assert_eq!(project.file("murmur.yaml"), MANIFEST);
    assert_eq!(project.file("murmur.lock"), LOCK);
}

#[test]
fn a_version_from_the_source_is_fetched_and_pinned_with_the_yaml_layout_kept() {
    let project = Project::new(&[Published("0.2.0", None, false)]);
    let output = project.set("ana/counter-tool@0.2.0");
    assert_exit(&output, 0);
    assert_eq!(
        project.file("murmur.yaml"),
        MANIFEST.replace("version: 0.1.0   # chosen", "version: 0.2.0   # chosen")
    );
    let lock = project.file("murmur.lock");
    assert!(lock.contains("resolved_version: 0.2.0"), "{lock}");
    assert!(lock.contains("origin: operator"), "{lock}");
    assert!(!lock.contains("aaaaaaaa"), "{lock}");
    assert!(project.stored("0.2.0").exists());

    let pins = project.mur(&project.stub.api_base, &["pins"]);
    assert_exit(&pins, 0);
    let table = stdout(&pins);
    let row = table.lines().find(|l| l.contains(NAME)).unwrap();
    assert!(row.contains("0.2.0") && row.contains("ok"), "{table}");
}

#[test]
fn a_version_whose_bytes_differ_from_the_index_sha256_is_refused_and_both_files_stay() {
    let project = Project::new(&[
        Published("0.2.0", None, false),
        Published("0.4.0", None, true),
    ]);
    assert_exit(&project.set("ana/counter-tool@0.2.0"), 0);
    let (yaml, lock) = (project.file("murmur.yaml"), project.file("murmur.lock"));
    assert!(project.stored("0.2.0").exists());

    let output = project.set("ana/counter-tool@0.4.0");
    assert_exit(&output, 2);
    let err = stderr(&output);
    assert!(err.contains("0.4.0") && err.contains("sha256"), "{err}");
    assert_eq!(project.file("murmur.yaml"), yaml);
    assert_eq!(project.file("murmur.lock"), lock);
    assert!(!project.stored("0.4.0").exists());
}

#[test]
fn a_failing_second_write_puts_the_first_file_back() {
    let project = Project::new(&[Published("0.2.0", None, false)]);
    // The lock is written second, through a sibling of this name; a folder there cannot be.
    fs::create_dir(project.proj.path().join(".murmur.lock.pins-set.tmp")).unwrap();
    let output = project.set("ana/counter-tool@0.2.0");
    assert_exit(&output, 2);
    let err = stderr(&output);
    assert!(err.contains("murmur.lock"), "{err}");
    assert_unchanged(&project);
    assert!(!project
        .proj
        .path()
        .join(".murmur.yaml.pins-set.tmp")
        .exists());
}

#[test]
fn a_version_needing_a_later_mur_is_refused_naming_both_releases() {
    let project = Project::new(&[Published("0.3.0", Some("999.0.0"), false)]);
    let output = project.set("ana/counter-tool@0.3.0");
    assert_exit(&output, 2);
    let err = stderr(&output);
    assert!(err.contains("999.0.0"), "{err}");
    assert!(
        err.contains(env!("CARGO_PKG_VERSION").split('-').next().unwrap()),
        "{err}"
    );
    assert_unchanged(&project);
    assert!(!project.stored("0.3.0").exists());
}

#[test]
fn a_version_the_source_does_not_list_and_a_source_that_does_not_answer_are_refused() {
    let project = Project::new(&[Published("0.2.0", None, false)]);
    let output = project.set("ana/counter-tool@0.9.0");
    assert_exit(&output, 2);
    assert!(stderr(&output).contains("0.9.0"), "{}", stderr(&output));
    assert_unchanged(&project);

    let output = project.mur(UNREACHABLE, &["pins", "set", "ana/counter-tool@0.2.0"]);
    assert_exit(&output, 2);
    assert!(stderr(&output).contains(NAME), "{}", stderr(&output));
    assert_unchanged(&project);
}

#[test]
fn an_undeclared_artifact_and_a_version_that_is_not_exact_are_refused() {
    let project = Project::new(&[Published("0.2.0", None, false)]);
    let output = project.set("ana/other@0.2.0");
    assert_exit(&output, 2);
    assert!(stderr(&output).contains("ana/other"), "{}", stderr(&output));
    for reference in [
        "ana/counter-tool",
        "ana/counter-tool@latest",
        "ana/counter-tool@^0.2.0",
        "ana/counter-tool@0.2",
        "ana/counter-tool@",
    ] {
        let output = project.set(reference);
        assert_exit(&output, 2);
        let err = stderr(&output);
        assert!(
            !err.is_empty() && !err.contains("unexpected argument"),
            "{reference}: {err}"
        );
    }
    assert_unchanged(&project);
}

#[test]
fn setting_the_version_already_set_says_nothing_changed() {
    let project = Project::new(&[Published("0.2.0", None, false)]);
    assert_exit(&project.set("ana/counter-tool@0.2.0"), 0);
    let (yaml, lock) = (project.file("murmur.yaml"), project.file("murmur.lock"));
    let output = project.set("ana/counter-tool@0.2.0");
    assert_exit(&output, 0);
    assert!(
        stdout(&output).contains("nothing changed"),
        "{}",
        stdout(&output)
    );
    assert_eq!(project.file("murmur.yaml"), yaml);
    assert_eq!(project.file("murmur.lock"), lock);
}
