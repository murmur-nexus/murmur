//! A `transport: process` capsule names its process driver under `inference.driver`. The runtime
//! loads the driver with no grants, checks its exports against the transport, asks it to describe
//! itself and checks its required environment.
//!
//! What happens once all of that passes is `tests/process_runner.rs`; this file covers the
//! load-time refusals.
//!
//! Driven through the real `mur` binary against a temp `HOME` local store and a temp project.

use crate::common;

use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use assert_cmd::Command;
use capsule_runtime::process_driver::{describe_process_driver_wasm, InterruptMethod, LoginCheck};
use tempfile::TempDir;

const DRIVER: &str = "local/fixture-process-driver";
const VERSION: &str = "0.1.0";

fn fixture_wasm() -> PathBuf {
    common::fixture_path("process-driver/tool/process-driver.wasm")
}

fn anthropic_wasm() -> PathBuf {
    common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm")
}

/// A driver built against the frozen `@0.1.0` WIT beside it, a version the host does not accept.
fn retired_wasm() -> PathBuf {
    common::fixture_path("process-driver-v1/tool/process-driver-v1.wasm")
}

/// A driver built against the frozen `@0.2.0` WIT beside it.
fn previous_wasm() -> PathBuf {
    common::fixture_path("process-driver-v2/tool/process-driver-v2.wasm")
}

/// A driver built against the frozen `@0.3.0` WIT beside it.
fn v3_wasm() -> PathBuf {
    common::fixture_path("process-driver-v3/tool/process-driver-v3.wasm")
}

/// A driver built against the frozen `@0.4.0` WIT beside it.
fn v4_wasm() -> PathBuf {
    common::fixture_path("process-driver-v4/tool/process-driver-v4.wasm")
}

fn v5_wasm() -> PathBuf {
    common::fixture_path("process-driver-v5/tool/process-driver-v5.wasm")
}

/// A driver built against the frozen `@0.6.0` WIT beside it.
fn v6_wasm() -> PathBuf {
    common::fixture_path("process-driver-v6/tool/process-driver-v6.wasm")
}

/// An http driver built against the retired `murmur:text@0.1.0`, frozen beside its README.
fn text_stream_wasm() -> PathBuf {
    common::fixture_path("streaming-driver-text/tool/streaming-driver.wasm")
}

/// An http driver built against `murmur:stream/events@0.1.0`.
fn stream_events_wasm() -> PathBuf {
    common::fixture_path("streaming-driver/tool/streaming-driver.wasm")
}

/// The manifest entry lines an http driver needs to stage without a credential.
const KEYLESS_GATEWAY: &str =
    "    gateway:\n      endpoint: \"http://127.0.0.1:9\"\n      keyless: true\n";

/// The build whose `describe().reports-usage` is `false` and whose `parse` reads no `usage` line.
fn no_usage_wasm() -> PathBuf {
    common::fixture_path("process-driver/tool/process-driver-no-usage.wasm")
}

/// A published driver artifact and a project holding the manifest that names it.
struct Capsule {
    home: TempDir,
    project: TempDir,
    manifest: PathBuf,
}

impl Capsule {
    /// Publishes `wasm` as `runtime: driver` artifact `name`, a full `local/` name, with no
    /// `inference_auth:`, and writes a manifest declaring it with `entry_extra` appended to its
    /// entry, `top_extra` at the top level, and `inference` as the whole `inference:` block.
    fn new(name: &str, wasm: &Path, entry_extra: &str, top_extra: &str, inference: &str) -> Self {
        let home = TempDir::new().unwrap();
        let artifacts = TempDir::new().unwrap();
        let project = TempDir::new().unwrap();
        let artifact =
            common::create_driver_artifact_with_auth(artifacts.path(), name, VERSION, wasm, "");
        common::publish_local(&home, &artifact).success();
        let manifest = project.path().join("murmur.yaml");
        fs::write(
            &manifest,
            format!(
                "name: process-capsule\nversion: 0.1.0\nartifacts:\n  - name: {name}\n    \
                 version: {VERSION}\n    runtime: driver\n{entry_extra}{top_extra}{inference}"
            ),
        )
        .unwrap();
        Self {
            home,
            project,
            manifest,
        }
    }

    /// A process capsule naming `name` as its driver, with no `command:`.
    fn process(name: &str, wasm: &Path, env_allow: &[&str]) -> Self {
        Self::new(
            name,
            wasm,
            "",
            &format!(
                "capabilities:\n  env:\n    allow: [{}]\n",
                env_allow.join(", ")
            ),
            &format!("inference:\n  transport: process\n  driver:\n    artifact: {name}\n"),
        )
    }

    /// Combined stdout and stderr of a failed `mur run`.
    fn run_refused(&self) -> String {
        let output = Command::cargo_bin("mur")
            .unwrap()
            .env("HOME", self.home.path())
            .current_dir(self.project.path())
            .args([
                "run",
                "--manifest",
                self.manifest.to_str().unwrap(),
                "--task",
                "hi",
                "--verbose",
            ])
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!output.status.success(), "mur run succeeded:\n{text}");
        text
    }
}

/// Every `*.mur.zip` under `dir`, recursively.
fn find_zips(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            find_zips(&path, found);
        } else if path.to_string_lossy().ends_with(".mur.zip") {
            found.push(path);
        }
    }
}

#[test]
fn fixture_describes_itself() {
    let home = TempDir::new().unwrap();
    let artifacts = TempDir::new().unwrap();
    let artifact = common::create_driver_artifact_with_auth(
        artifacts.path(),
        DRIVER,
        VERSION,
        &fixture_wasm(),
        "",
    );
    common::publish_local(&home, &artifact).success();

    let mut published = Vec::new();
    find_zips(home.path(), &mut published);
    let published = published
        .into_iter()
        .find(|path| path.to_string_lossy().contains(DRIVER))
        .expect("the published driver is in the local store");
    let mut archive = zip::ZipArchive::new(fs::File::open(published).unwrap()).unwrap();
    let mut wasm = Vec::new();
    archive
        .by_name("tool.wasm")
        .unwrap()
        .read_to_end(&mut wasm)
        .unwrap();

    let description = describe_process_driver_wasm(&wasm).unwrap();
    assert_eq!(description.harness, "fixture-harness");
    assert_eq!(description.binary, "fixture-cli");
    assert_eq!(description.version_args, vec!["--version".to_string()]);
    assert_eq!(description.tested_versions, vec!["1.0.0".to_string()]);
    assert!(matches!(
        description.interrupt,
        InterruptMethod::StdinMessage
    ));
    assert_eq!(
        description.required_env,
        vec!["HOME".to_string(), "FIXTURE_HARNESS_PROFILE".to_string()]
    );
    assert!(description.streams_text);
    assert!(description.reports_usage);
    assert!(
        matches!(
            &description.login_check,
            LoginCheck::Command(args) if args == &["auth".to_string(), "status".to_string()]
        ),
        "{:?}",
        description.login_check
    );

    let no_usage = fs::read(no_usage_wasm()).unwrap();
    assert!(
        !describe_process_driver_wasm(&no_usage)
            .unwrap()
            .reports_usage
    );
}

/// Every load-time check passes and the runtime reaches the binary: with no `fixture-cli` on
/// `PATH` the launch stops at `E-RUN-006`, which is the first thing past the checks this file
/// covers.
#[test]
fn a_loadable_driver_reaches_the_binary_it_names() {
    if common::skip_without_host_support("a_loadable_driver_reaches_the_binary_it_names") {
        return;
    }
    let capsule = Capsule::process(
        DRIVER,
        &fixture_wasm(),
        &["HOME", "FIXTURE_HARNESS_PROFILE"],
    );
    let text = capsule.run_refused();
    assert!(text.contains("E-RUN-006"), "{text}");
    assert!(text.contains("fixture-cli"), "{text}");
    assert!(!text.contains("E-RUN-025"), "{text}");
    assert!(!text.contains("E-CAP-019"), "{text}");
}

#[test]
fn missing_required_env_is_refused() {
    if common::skip_without_host_support("missing_required_env_is_refused") {
        return;
    }
    let capsule = Capsule::process(DRIVER, &fixture_wasm(), &["HOME"]);
    let text = capsule.run_refused();
    assert!(text.contains("E-CAP-019"), "{text}");
    assert!(text.contains("FIXTURE_HARNESS_PROFILE"), "{text}");
    assert!(text.contains("fixture-process-driver"), "{text}");
    assert!(!text.contains("E-RUN-006"), "{text}");
}

#[test]
fn http_driver_under_process_is_refused() {
    if common::skip_without_host_support("http_driver_under_process_is_refused") {
        return;
    }
    let name = "local/murmur-driver-anthropic";
    let capsule = Capsule::process(name, &anthropic_wasm(), &["HOME"]);
    let text = capsule.run_refused();
    assert!(text.contains("E-RUN-029"), "{text}");
    assert!(text.contains(&format!("'{name}@0.1.0'")), "{text}");
    assert!(text.contains("murmur:driver/process@0.7.0"), "{text}");
}

/// The host accepts exactly one version of the interface, so a driver built against the retired
/// `@0.1.0` is refused by name rather than shimmed. Its component is committed alongside the WIT
/// it was built from, so this stays testable after every later bump.
#[test]
fn a_driver_built_against_the_retired_version_is_refused() {
    if common::skip_without_host_support("a_driver_built_against_the_retired_version_is_refused") {
        return;
    }
    let name = "local/retired-process-driver";
    let capsule = Capsule::process(name, &retired_wasm(), &["HOME"]);
    let text = capsule.run_refused();
    assert!(text.contains("error[E-WIT-LEVEL-001]"), "{text}");
    assert!(!text.contains("E-RUN-029"), "{text}");
    assert!(text.contains("does not fit WIT level 9"), "{text}");
    assert!(text.contains("level 9 has murmur:driver@0.7.0"), "{text}");
    assert!(text.contains("murmur:driver/process@0.1.0"), "{text}");
    assert!(text.contains("rebuild"), "{text}");
}

/// An installed driver built against `@0.2.0` is refused at launch, and the hint names the fix: a
/// release built against the version the host accepts, installed with `mur install`.
#[test]
fn a_driver_built_against_0_2_0_is_refused_with_the_install_that_fixes_it() {
    if common::skip_without_host_support(
        "a_driver_built_against_0_2_0_is_refused_with_the_install_that_fixes_it",
    ) {
        return;
    }
    let name = "local/previous-process-driver";
    let capsule = Capsule::process(name, &previous_wasm(), &["HOME"]);
    let text = capsule.run_refused();
    println!("{text}");
    assert!(text.contains("error[E-WIT-LEVEL-001]"), "{text}");
    assert!(!text.contains("E-RUN-029"), "{text}");
    assert!(text.contains("does not fit WIT level 9"), "{text}");
    assert!(text.contains(&format!("'{name}@{VERSION}'")), "{text}");
    assert!(text.contains("murmur:driver/process@0.2.0"), "{text}");
    assert!(text.contains("level 9 has murmur:driver@0.7.0"), "{text}");
    assert!(text.contains("mur install"), "{text}");
}

/// An installed driver built against `@0.3.0`, the version every process driver was built
/// against before `@0.4.0`, is refused at launch naming WIT level 9 and `murmur:driver@0.7.0`,
/// with the install that fixes it. Its component is the frozen copy under `process-driver-v3/`.
#[test]
fn a_driver_built_against_0_3_0_is_refused_with_the_install_that_fixes_it() {
    if common::skip_without_host_support(
        "a_driver_built_against_0_3_0_is_refused_with_the_install_that_fixes_it",
    ) {
        return;
    }
    let name = "local/v3-process-driver";
    let capsule = Capsule::process(name, &v3_wasm(), &["HOME"]);
    let text = capsule.run_refused();
    println!("{text}");
    assert!(text.contains("error[E-WIT-LEVEL-001]"), "{text}");
    assert!(!text.contains("E-RUN-029"), "{text}");
    assert!(
        text.contains(&format!(
            "artifact '{name}@{VERSION}' does not fit WIT level 9, the level this mur serves: it \
             exports murmur:driver/process@0.3.0, and level 9 has murmur:driver@0.7.0"
        )),
        "{text}"
    );
    assert!(text.contains("mur install"), "{text}");
}

/// An installed driver built against `@0.4.0`, the version every process driver was built
/// against before `@0.5.0` added the login check, is refused at launch naming WIT level 9 and
/// `murmur:driver@0.7.0`, with the install that fixes it. Its component is the frozen copy under
/// `process-driver-v4/`.
#[test]
fn a_driver_built_against_0_4_0_is_refused_with_the_install_that_fixes_it() {
    if common::skip_without_host_support(
        "a_driver_built_against_0_4_0_is_refused_with_the_install_that_fixes_it",
    ) {
        return;
    }
    let name = "local/v4-process-driver";
    let capsule = Capsule::process(name, &v4_wasm(), &["HOME"]);
    let text = capsule.run_refused();
    println!("{text}");
    assert!(text.contains("error[E-WIT-LEVEL-001]"), "{text}");
    assert!(!text.contains("E-RUN-029"), "{text}");
    assert!(
        text.contains(&format!(
            "artifact '{name}@{VERSION}' does not fit WIT level 9, the level this mur serves: it \
             exports murmur:driver/process@0.4.0, and level 9 has murmur:driver@0.7.0"
        )),
        "{text}"
    );
    assert!(text.contains("mur install"), "{text}");
}

/// An installed driver built against `@0.5.0`, the version every process driver was built against
/// before `@0.6.0` added the harness's declared needs, is refused at launch naming WIT level 9 and
/// `murmur:driver@0.7.0`, with the install that fixes it. Its component is the frozen copy under
/// `process-driver-v5/`.
#[test]
fn a_driver_built_against_0_5_0_is_refused_with_the_install_that_fixes_it() {
    if common::skip_without_host_support(
        "a_driver_built_against_0_5_0_is_refused_with_the_install_that_fixes_it",
    ) {
        return;
    }
    let name = "local/v5-process-driver";
    let capsule = Capsule::process(name, &v5_wasm(), &["HOME"]);
    let text = capsule.run_refused();
    println!("{text}");
    assert!(text.contains("error[E-WIT-LEVEL-001]"), "{text}");
    assert!(!text.contains("E-RUN-029"), "{text}");
    assert!(
        text.contains(&format!(
            "artifact '{name}@{VERSION}' does not fit WIT level 9, the level this mur serves: it \
             exports murmur:driver/process@0.5.0, and level 9 has murmur:driver@0.7.0"
        )),
        "{text}"
    );
    assert!(text.contains("mur install"), "{text}");
}

/// An installed driver built against `@0.6.0`, the version every process driver was built against
/// before `@0.7.0` added the manifest's effort and thinking to the launch request, is refused at
/// launch naming WIT level 9 and `murmur:driver@0.7.0`, with the install that fixes it. Its
/// component is the frozen copy under `process-driver-v6/`.
#[test]
fn a_driver_built_against_0_6_0_is_refused_with_the_install_that_fixes_it() {
    if common::skip_without_host_support(
        "a_driver_built_against_0_6_0_is_refused_with_the_install_that_fixes_it",
    ) {
        return;
    }
    let name = "local/v6-process-driver";
    let capsule = Capsule::process(name, &v6_wasm(), &["HOME"]);
    let text = capsule.run_refused();
    println!("{text}");
    assert!(text.contains("error[E-WIT-LEVEL-001]"), "{text}");
    assert!(!text.contains("E-RUN-029"), "{text}");
    assert!(
        text.contains(&format!(
            "artifact '{name}@{VERSION}' does not fit WIT level 9, the level this mur serves: it \
             exports murmur:driver/process@0.6.0, and level 9 has murmur:driver@0.7.0"
        )),
        "{text}"
    );
    assert!(text.contains("mur install"), "{text}");
}

#[test]
fn process_driver_under_http_is_refused() {
    let capsule = Capsule::new(
        DRIVER,
        &fixture_wasm(),
        "    gateway:\n      endpoint: \"http://127.0.0.1:9\"\n      keyless: true\n",
        "",
        &format!(
            "inference:\n  transport: http\n  model: test-model\n  driver:\n    artifact: {DRIVER}\n"
        ),
    );
    let text = capsule.run_refused();
    assert!(text.contains("E-RUN-030"), "{text}");
    assert!(text.contains("fixture-process-driver"), "{text}");
    assert!(!text.contains("E-RUN-025"), "{text}");
}

/// The `inference:` block of an http capsule whose driver is `name`.
fn http_inference(name: &str) -> String {
    format!("inference:\n  transport: http\n  model: test-model\n  driver:\n    artifact: {name}\n")
}

/// An installed http driver built against `murmur:text`, which this host no longer serves, is
/// refused at launch rather than failing on its first turn, and the hint names the fix.
#[test]
fn a_driver_built_against_murmur_text_is_refused_with_the_install_that_fixes_it() {
    let name = "local/text-streaming-driver";
    let capsule = Capsule::new(
        name,
        &text_stream_wasm(),
        KEYLESS_GATEWAY,
        "",
        &http_inference(name),
    );
    let text = capsule.run_refused();
    println!("{text}");
    assert!(text.contains("error[E-WIT-LEVEL-001]"), "{text}");
    assert!(!text.contains("E-RUN-029"), "{text}");
    assert!(text.contains("does not fit WIT level 9"), "{text}");
    assert!(text.contains(&format!("'{name}@{VERSION}'")), "{text}");
    assert!(text.contains("murmur:text/chunks@0.1.0"), "{text}");
    assert!(
        text.contains(
            "imports murmur:text/chunks@0.1.0, and level 9 has no version of murmur:text"
        ),
        "{text}"
    );
    assert!(text.contains("mur install"), "{text}");
}

/// Every declared driver is checked, not only the inference driver: a `switch_driver` target is
/// dispatched through the same linker.
#[test]
fn a_declared_driver_that_is_not_the_inference_driver_is_refused_too() {
    let inference_driver = "local/streaming-driver";
    let second = "local/text-streaming-driver";
    let capsule = Capsule::new(
        inference_driver,
        &stream_events_wasm(),
        &format!(
            "{KEYLESS_GATEWAY}  - name: {second}\n    version: {VERSION}\n    runtime: driver\n"
        ),
        "",
        &http_inference(inference_driver),
    );
    let artifacts = TempDir::new().unwrap();
    let artifact = common::create_driver_artifact_with_auth(
        artifacts.path(),
        second,
        VERSION,
        &text_stream_wasm(),
        "",
    );
    common::publish_local(&capsule.home, &artifact).success();
    let text = capsule.run_refused();
    println!("{text}");
    assert!(text.contains("error[E-WIT-LEVEL-001]"), "{text}");
    assert!(!text.contains("E-RUN-029"), "{text}");
    assert!(text.contains("does not fit WIT level 9"), "{text}");
    assert!(text.contains(&format!("'{second}@{VERSION}'")), "{text}");
    assert!(!text.contains(&format!("'{inference_driver}@")), "{text}");
    assert!(text.contains("murmur:text/chunks@0.1.0"), "{text}");
    assert!(
        text.contains(
            "imports murmur:text/chunks@0.1.0, and level 9 has no version of murmur:text"
        ),
        "{text}"
    );
    assert!(text.contains("mur install"), "{text}");
}

/// `mur install` never reads `inference_auth:`, so a process driver, which declares none,
/// installs like any other artifact.
#[test]
fn install_accepts_process_driver_without_inference_auth() {
    let home = TempDir::new().unwrap();
    let artifacts = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    let artifact = common::create_driver_artifact_with_auth(
        artifacts.path(),
        DRIVER,
        VERSION,
        &fixture_wasm(),
        "",
    );
    fs::write(
        project.path().join("murmur.yaml"),
        "name: install-capsule\nversion: 0.1.0\nartifacts: []\n",
    )
    .unwrap();
    Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .current_dir(project.path())
        .args(["install", artifact.to_str().unwrap()])
        .assert()
        .success();
}
