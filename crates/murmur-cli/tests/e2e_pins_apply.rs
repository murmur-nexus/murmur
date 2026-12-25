//! `mur pins apply`: moves every pin that does not fit to a version that does, in `murmur.yaml`
//! and `murmur.lock` together or in neither. The source is the loopback `MockGitHub` reached
//! through `MUR_GITHUB_API_BASE`; nothing here reaches the network.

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

const MANIFEST: &str = "# apply fixture: keep this comment\n\
name: apply-fixture\n\
version: 0.0.1\n\
artifacts:\n  \
# the counter tool\n  \
- name: ana/counter-tool\n    \
version: 0.3.0   # chosen by hand\n    \
runtime: tool\n";

/// A project declaring `ana/counter-tool@0.3.0`, with no `murmur.lock`, and a source publishing the
/// versions asked for.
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

    fn apply(&self) -> Output {
        self.mur(&self.stub.api_base, &["pins", "apply"])
    }

    fn file(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.proj.path().join(name)).ok()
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

/// `murmur.yaml` is what `Project::new` wrote and no `murmur.lock` exists.
fn assert_unchanged(project: &Project) {
    assert_eq!(project.file("murmur.yaml").as_deref(), Some(MANIFEST));
    assert_eq!(project.file("murmur.lock"), None);
}

#[test]
fn a_version_from_the_source_is_fetched_and_pinned_with_the_yaml_layout_kept() {
    let project = Project::new(&[
        Published("0.2.0", None, false),
        Published("0.3.0", Some("999.0.0"), false),
        Published("0.4.0", Some("999.0.0"), false),
    ]);
    let output = project.apply();
    assert_exit(&output, 0);
    assert!(
        stdout(&output).contains("ana/counter-tool not pinned -> 0.2.0"),
        "{}",
        stdout(&output)
    );
    assert_eq!(
        project.file("murmur.yaml").unwrap(),
        MANIFEST.replace("version: 0.3.0   # chosen", "version: 0.2.0   # chosen")
    );
    let lock = project.file("murmur.lock").unwrap();
    assert!(lock.contains("resolved_version: 0.2.0"), "{lock}");
    assert!(project.stored("0.2.0").exists());
    assert!(!project.stored("0.4.0").exists());

    let pins = project.mur(&project.stub.api_base, &["pins"]);
    assert_exit(&pins, 0);
    let table = stdout(&pins);
    let row = table.lines().find(|l| l.contains(NAME)).unwrap();
    assert!(row.contains("0.2.0") && row.contains("ok"), "{table}");
}

#[test]
fn a_declared_version_that_fits_is_pinned_and_not_replaced_by_a_newer_one() {
    let project = Project::new(&[
        Published("0.3.0", None, false),
        Published("0.4.0", None, false),
    ]);
    let output = project.apply();
    assert_exit(&output, 0);
    assert_eq!(project.file("murmur.yaml").as_deref(), Some(MANIFEST));
    let lock = project.file("murmur.lock").unwrap();
    assert!(lock.contains("resolved_version: 0.3.0"), "{lock}");
    assert!(!project.stored("0.4.0").exists());
}

#[test]
fn a_second_apply_touches_nothing_when_every_pin_is_ok() {
    let project = Project::new(&[
        Published("0.2.0", None, false),
        Published("0.5.0", None, false),
    ]);
    assert_exit(&project.apply(), 0);
    let (yaml, lock) = (project.file("murmur.yaml"), project.file("murmur.lock"));
    let output = project.apply();
    assert_exit(&output, 0);
    assert!(
        stdout(&output).contains("no pin needs a change"),
        "{}",
        stdout(&output)
    );
    assert_eq!(project.file("murmur.yaml"), yaml);
    assert_eq!(project.file("murmur.lock"), lock);
}

#[test]
fn a_pin_with_no_fitting_version_is_reported_and_left_and_exits_1() {
    let project = Project::new(&[Published("0.3.0", Some("999.0.0"), false)]);
    let output = project.apply();
    assert_exit(&output, 1);
    let out = stdout(&output);
    let line = out.lines().find(|l| l.contains(NAME)).unwrap();
    assert!(line.contains("999.0.0"), "{out}");
    assert!(
        line.contains(env!("CARGO_PKG_VERSION").split('-').next().unwrap()),
        "{out}"
    );
    assert_unchanged(&project);
}

#[test]
fn a_version_whose_bytes_differ_from_the_index_sha256_exits_2_and_both_files_stay() {
    let project = Project::new(&[
        Published("0.2.0", None, true),
        Published("0.3.0", Some("999.0.0"), false),
    ]);
    let output = project.apply();
    assert_exit(&output, 2);
    let err = stderr(&output);
    assert!(err.contains("0.2.0") && err.contains("sha256"), "{err}");
    assert_unchanged(&project);
    assert!(!project.stored("0.2.0").exists());
}

#[test]
fn a_failing_second_write_puts_the_first_file_back_and_exits_2() {
    let project = Project::new(&[
        Published("0.2.0", None, false),
        Published("0.3.0", Some("999.0.0"), false),
    ]);
    // The lock is written second, through a sibling of this name; a folder there cannot be.
    fs::create_dir(project.proj.path().join(".murmur.lock.pins-set.tmp")).unwrap();
    let output = project.apply();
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
fn a_source_that_does_not_answer_exits_2_naming_the_artifact_and_writes_nothing() {
    let project = Project::new(&[Published("0.2.0", None, false)]);
    let output = project.mur(UNREACHABLE, &["pins", "apply"]);
    assert_exit(&output, 2);
    assert!(stderr(&output).contains(NAME), "{}", stderr(&output));
    assert_unchanged(&project);
}

#[test]
fn apply_takes_no_json_flag_and_is_listed_in_pins_help() {
    let project = Project::new(&[Published("0.2.0", None, false)]);
    let output = project.mur(&project.stub.api_base, &["pins", "apply", "--json"]);
    assert_exit(&output, 2);
    assert!(
        stderr(&output).contains("unexpected argument"),
        "{}",
        stderr(&output)
    );
    assert_unchanged(&project);

    let help = project.mur(&project.stub.api_base, &["pins", "--help"]);
    assert!(
        stdout(&help)
            .lines()
            .any(|line| line.trim_start().starts_with("apply ")),
        "{}",
        stdout(&help)
    );
}

#[test]
fn an_entry_declared_from_a_local_source_path_is_skipped_and_the_other_pin_moves() {
    let project = Project::new(&[
        Published("0.2.0", None, false),
        Published("0.3.0", Some("999.0.0"), false),
    ]);
    let skill = project.proj.path().join("sk");
    fs::create_dir(&skill).unwrap();
    fs::write(skill.join("SKILL.md"), "---\nname: sk\n---\nA skill.\n").unwrap();
    let declared =
        format!("{MANIFEST}  - name: sk\n    version: 0.1.0\n    runtime: skill\n    source: sk\n");
    fs::write(project.proj.path().join("murmur.yaml"), &declared).unwrap();

    let output = project.apply();
    assert_exit(&output, 0);
    let out = stdout(&output);
    assert!(
        out.contains("ana/counter-tool not pinned -> 0.2.0"),
        "{out}"
    );
    assert!(!out.contains("sk"), "{out}");
    assert_eq!(
        project.file("murmur.yaml").unwrap(),
        declared.replace("version: 0.3.0   # chosen", "version: 0.2.0   # chosen")
    );
    let lock = project.file("murmur.lock").unwrap();
    assert!(!lock.contains("name: sk"), "{lock}");
}
