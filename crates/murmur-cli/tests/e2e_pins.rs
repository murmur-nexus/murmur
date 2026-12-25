//! `mur pins`: one row per artifact `murmur.yaml` declares, against what `murmur.lock` pins and
//! what the project store holds. The stores are real, built by `mur build` and `mur install` under
//! a scratch `HOME`; nothing here reaches the network.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Output,
};

use assert_cmd::Command;
use serde_json::Value;
use tempfile::TempDir;

const UNREACHABLE: &str = "http://127.0.0.1:9";
const STORE: &str = ".murmur/artifacts/local";

/// A scratch `HOME` and a project whose store holds `local/counter@0.1.0`, built from the
/// repository's counter tool.
struct Fixture {
    work: TempDir,
}

impl Fixture {
    fn home(&self) -> PathBuf {
        self.work.path().join("home")
    }

    fn proj(&self) -> PathBuf {
        self.work.path().join("proj")
    }

    fn mur(&self, cwd: &Path, args: &[&str]) -> Output {
        Command::cargo_bin("mur")
            .unwrap()
            .env("HOME", self.home())
            .env("HTTPS_PROXY", UNREACHABLE)
            .env("HTTP_PROXY", UNREACHABLE)
            .env("MUR_GITHUB_API_BASE", UNREACHABLE)
            .env_remove("GITHUB_TOKEN")
            .current_dir(cwd)
            .args(args)
            .output()
            .unwrap()
    }

    fn pins(&self, args: &[&str]) -> Output {
        let mut all = vec!["pins"];
        all.extend_from_slice(args);
        self.mur(&self.proj(), &all)
    }

    /// `mur build` of a tool named `name` that requires `requires_mur`, when given.
    fn build(&self, name: &str, requires_mur: Option<&str>) -> PathBuf {
        let src = self.work.path().join("src").join(name);
        fs::create_dir_all(&src).unwrap();
        let wasm = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/counter-tool/tool/counter-tool.wasm");
        fs::copy(wasm, src.join("tool.wasm")).unwrap();
        let requires = requires_mur
            .map(|mur| format!("requires:\n  mur: {mur}\n"))
            .unwrap_or_default();
        fs::write(
            src.join("murmur.yaml"),
            format!(
                "name: {name}\nversion: 0.1.0\nruntime: tool\n{requires}requires_files:\n  - tool.wasm\n"
            ),
        )
        .unwrap();
        let zip = self.work.path().join(format!("{name}.mur.zip"));
        let built = self.mur(
            self.work.path(),
            &["build", src.to_str().unwrap(), "-o", zip.to_str().unwrap()],
        );
        assert!(built.status.success(), "{built:?}");
        zip
    }

    fn entry(&self, name: &str) -> PathBuf {
        self.proj().join(STORE).join(name).join("0.1.0")
    }

    /// Put `zip` in the project store as `name@0.1.0`, its sidecar the counter's with `edit`
    /// applied to the text.
    fn store_as(&self, name: &str, zip: &Path, edit: impl Fn(&str) -> String) {
        let counter = self.entry("counter");
        let dir = self.entry(name);
        fs::create_dir_all(&dir).unwrap();
        fs::copy(zip, dir.join(format!("{name}-0.1.0.mur.zip"))).unwrap();
        fs::write(
            dir.join(format!("{name}-0.1.0.sha256")),
            murmur_artifact::sha256_hex(&fs::read(zip).unwrap()),
        )
        .unwrap();
        let sidecar = fs::read_to_string(counter.join("counter-0.1.0.meta.json")).unwrap();
        fs::write(
            dir.join(format!("{name}-0.1.0.meta.json")),
            edit(&sidecar.replace("local/counter", &format!("local/{name}"))),
        )
        .unwrap();
    }

    fn counter_sha(&self) -> String {
        fs::read_to_string(self.entry("counter").join("counter-0.1.0.sha256"))
            .unwrap()
            .trim()
            .to_string()
    }
}

/// A project declaring only `local/counter@0.1.0`, which the lock pins and the store holds.
fn matching_project() -> Fixture {
    let fixture = Fixture {
        work: tempfile::tempdir().unwrap(),
    };
    fs::create_dir_all(fixture.home().join(".murmur")).unwrap();
    fs::create_dir_all(fixture.proj()).unwrap();
    let proj = fixture.proj();
    fs::write(
        proj.join("murmur.yaml"),
        "name: pins-fixture\nversion: 0.0.1\nartifacts: []\n",
    )
    .unwrap();
    let counter = fixture.build("counter", None);
    let installed = fixture.mur(&proj, &["install", counter.to_str().unwrap()]);
    assert!(installed.status.success(), "{installed:?}");
    fs::write(proj.join("murmur.yaml"), manifest(&[("counter", "0.1.0")])).unwrap();
    fs::write(
        proj.join("murmur.lock"),
        lock(&fixture, &[("counter", "0.1.0")]),
    )
    .unwrap();
    fixture
}

fn manifest(artifacts: &[(&str, &str)]) -> String {
    let mut text = "name: pins-fixture\nversion: 0.0.1\nartifacts:\n".to_string();
    for (name, version) in artifacts {
        text.push_str(&format!(
            "  - name: local/{name}\n    version: {version}\n    runtime: tool\n"
        ));
    }
    text
}

/// A `murmur.lock` pinning each `(name, version)` at the counter's hash.
fn lock(fixture: &Fixture, pins: &[(&str, &str)]) -> String {
    let sha = fixture.counter_sha();
    let mut text = "lock_version: 3\nartifacts:\n".to_string();
    for (name, version) in pins {
        text.push_str(&format!(
            "- name: local/{name}\n  resolved_version: {version}\n  sha256:\n    any: {sha}\n  origin: operator\n"
        ));
    }
    text
}

/// The matching project, widened to one artifact for each status but `ok`.
fn mixed_project() -> Fixture {
    let fixture = matching_project();
    let proj = fixture.proj();
    let later = fixture.build("later", Some("999.0.0"));
    fixture.store_as("later", &later, str::to_string);
    let counter = fixture.entry("counter").join("counter-0.1.0.mur.zip");
    fixture.store_as("stale", &counter, |sidecar| {
        sidecar.replace("murmur:tool/run@0.2.0", "murmur:tool/run@0.0.7")
    });
    fs::write(
        proj.join("murmur.yaml"),
        manifest(&[
            ("counter", "0.1.0"),
            ("alpha", "0.1.0"),
            ("beta", "0.3.0"),
            ("later", "0.1.0"),
            ("stale", "0.1.0"),
            ("ghost", "0.1.0"),
        ]),
    )
    .unwrap();
    fs::write(
        proj.join("murmur.lock"),
        lock(
            &fixture,
            &[
                ("counter", "0.1.0"),
                ("beta", "0.1.0"),
                ("later", "0.1.0"),
                ("stale", "0.1.0"),
                ("ghost", "0.1.0"),
            ],
        ),
    )
    .unwrap();
    fixture
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

fn code(output: &Output) -> i32 {
    output.status.code().unwrap()
}

fn line_of<'a>(text: &'a str, name: &str) -> &'a str {
    text.lines()
        .find(|line| line.contains(name))
        .unwrap_or_else(|| panic!("no line for {name}: {text}"))
}

/// This mur's release: `mur --version` without the program name and without a pre-release.
fn running_release() -> String {
    let output = Command::cargo_bin("mur")
        .unwrap()
        .arg("--version")
        .output()
        .unwrap();
    let text = stdout(&output);
    let version = text.trim().trim_start_matches("murmur-cli ").to_string();
    version.split('-').next().unwrap().to_string()
}

/// Every file under `root` with its size, mode, modification time and bytes.
fn snapshot(root: &Path) -> Vec<String> {
    use std::os::unix::fs::MetadataExt;
    let mut rows = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(path) = stack.pop() {
        let meta = fs::symlink_metadata(&path).unwrap();
        let content = if meta.is_file() {
            murmur_artifact::sha256_hex(&fs::read(&path).unwrap())
        } else {
            String::new()
        };
        rows.push(format!(
            "{} {} {} {}.{} {content}",
            path.display(),
            meta.size(),
            meta.mode(),
            meta.mtime(),
            meta.mtime_nsec()
        ));
        if meta.is_dir() {
            for entry in fs::read_dir(&path).unwrap() {
                stack.push(entry.unwrap().path());
            }
        }
    }
    rows.sort();
    rows
}

#[test]
fn a_matching_project_shows_every_row_ok_and_exits_0() {
    let fixture = matching_project();
    let output = fixture.pins(&[]);
    assert_eq!(code(&output), 0, "{output:?}");
    let out = stdout(&output);
    let row = line_of(&out, "local/counter");
    assert!(row.contains("0.1.0") && row.contains("ok"), "{row}");
    for status in [
        "not pinned",
        "lock differs",
        "does not fit",
        "not installed",
    ] {
        assert!(!out.contains(status), "{out}");
    }
}

#[test]
fn an_unpinned_artifact_and_a_pin_of_another_version_are_named_and_exit_1() {
    let fixture = mixed_project();
    let output = fixture.pins(&[]);
    assert_eq!(code(&output), 1, "{output:?}");
    let out = stdout(&output);
    assert!(line_of(&out, "local/alpha").contains("not pinned"), "{out}");
    let beta = line_of(&out, "local/beta");
    assert!(beta.contains("lock differs"), "{beta}");
    assert!(beta.contains("0.3.0") && beta.contains("0.1.0"), "{beta}");
    assert!(line_of(&out, "local/counter").contains("ok"), "{out}");
}

#[test]
fn a_pinned_artifact_needing_a_later_mur_names_both_releases() {
    let fixture = mixed_project();
    let out = stdout(&fixture.pins(&[]));
    let row = line_of(&out, "local/later");
    assert!(row.contains("does not fit"), "{row}");
    assert!(
        row.contains("999.0.0") && row.contains(&running_release()),
        "{row}"
    );
}

#[test]
fn a_pinned_artifact_with_an_unserved_interface_names_its_package_and_the_served_version() {
    let fixture = mixed_project();
    let out = stdout(&fixture.pins(&[]));
    let row = line_of(&out, "local/stale");
    assert!(row.contains("does not fit"), "{row}");
    assert!(
        row.contains("murmur:tool") && row.contains("0.2.0"),
        "{row}"
    );
    assert!(row.contains("0.0.7"), "{row}");
}

#[test]
fn a_pin_the_project_store_does_not_hold_is_not_installed() {
    let fixture = mixed_project();
    let out = stdout(&fixture.pins(&[]));
    assert!(
        line_of(&out, "local/ghost").contains("not installed"),
        "{out}"
    );
}

#[test]
fn json_has_the_same_rows_statuses_and_reasons_and_exits_1() {
    let fixture = mixed_project();
    let output = fixture.pins(&["--json"]);
    assert_eq!(code(&output), 1, "{output:?}");
    let report: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(report["exit_code"], 1);
    let rows = report["artifacts"].as_array().unwrap();
    let row = |name: &str| -> &Value {
        rows.iter()
            .find(|row| row["name"] == name)
            .unwrap_or_else(|| panic!("no row {name}: {report}"))
    };
    for (name, status) in [
        ("local/counter", "ok"),
        ("local/alpha", "not pinned"),
        ("local/beta", "lock differs"),
        ("local/later", "does not fit"),
        ("local/stale", "does not fit"),
        ("local/ghost", "not installed"),
    ] {
        assert_eq!(row(name)["status"], status, "{name}");
    }
    assert_eq!(row("local/beta")["declared_version"], "0.3.0");
    assert_eq!(row("local/beta")["pinned_version"], "0.1.0");
    assert_eq!(row("local/alpha")["pinned_version"], Value::Null);
    let later = row("local/later");
    assert_eq!(later["required_mur"], "999.0.0");
    assert_eq!(later["running_mur"], running_release());
    let stale = &row("local/stale")["unserved"][0];
    assert_eq!(stale["package"], "murmur:tool");
    assert_eq!(stale["version_found"], "0.0.7");
    assert_eq!(stale["version_served"], "0.2.0");
}

#[test]
fn a_run_changes_nothing_in_the_project_folder() {
    let fixture = mixed_project();
    let before = snapshot(&fixture.proj());
    assert_eq!(code(&fixture.pins(&[])), 1);
    assert_eq!(code(&fixture.pins(&["--json"])), 1);
    assert_eq!(snapshot(&fixture.proj()), before);
}

#[test]
fn a_project_with_no_lock_shows_every_artifact_not_pinned_and_exits_1() {
    let fixture = matching_project();
    fs::remove_file(fixture.proj().join("murmur.lock")).unwrap();
    let output = fixture.pins(&[]);
    assert_eq!(code(&output), 1, "{output:?}");
    assert!(line_of(&stdout(&output), "local/counter").contains("not pinned"));
    assert!(!fixture.proj().join("murmur.lock").exists());
}

#[test]
fn a_lock_that_cannot_be_read_exits_2_naming_it() {
    let fixture = matching_project();
    fs::write(fixture.proj().join("murmur.lock"), "lock_version: [\n").unwrap();
    let output = fixture.pins(&[]);
    assert_eq!(code(&output), 2, "{output:?}");
    assert!(stderr(&output).contains("murmur.lock"), "{output:?}");
    assert_eq!(stdout(&output), "");
}

#[test]
fn a_manifest_that_cannot_be_read_exits_2_naming_it() {
    let fixture = matching_project();
    fs::write(fixture.proj().join("murmur.yaml"), "artifacts: [\n").unwrap();
    for args in [&[][..], &["--json"][..]] {
        let output = fixture.pins(args);
        assert_eq!(code(&output), 2, "{output:?}");
        assert!(stderr(&output).contains("murmur.yaml"), "{output:?}");
        assert_eq!(stdout(&output), "");
    }
}

#[test]
fn help_lists_pins_with_a_description() {
    let output = Command::cargo_bin("mur")
        .unwrap()
        .arg("--help")
        .output()
        .unwrap();
    let help = stdout(&output);
    let lines: Vec<_> = help
        .lines()
        .filter(|line| {
            line.starts_with("  pins ") && !line.trim_start_matches("  pins").trim().is_empty()
        })
        .collect();
    assert_eq!(lines.len(), 1, "{help}");
}
