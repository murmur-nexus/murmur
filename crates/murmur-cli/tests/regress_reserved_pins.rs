//! A capsule's pin under a reserved scope: one a store holds is installed from the store, as the
//! same artifact asked for by name is, and one no store holds is refused as reserved. No source is
//! asked either way.

use crate::common;

use std::{fs, path::Path, time::Duration};

use assert_cmd::{assert::Assert, Command};
use common::github_release::{wasm_tool_zip, write_zip, MockGitHub};
use murmur_artifact::{sha256_hex, ArtifactMeta, ArtifactName, LocalRegistry, RuntimeType};

const VERSION: &str = "0.1.0";

#[test]
fn a_held_pin_under_a_reserved_scope_installs_and_an_unheld_one_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let staging = tempfile::tempdir().unwrap();
    let stub = MockGitHub::start();
    common::write_scopes_config(home.path(), &["*"]);

    let tool = fs::read(wasm_tool_zip(staging.path(), "held-tool", VERSION)).unwrap();
    LocalRegistry::new(home.path().join(".murmur/artifacts"))
        .store_installed_overwrite(
            ArtifactMeta {
                name: ArtifactName::parse("core/held-tool").unwrap(),
                version: VERSION.to_string(),
                runtime: RuntimeType::Wasm,
                artifact_runtime: "tool".to_string(),
                description: None,
                tags: Vec::new(),
                wit_contracts: None,
                owner_id: None,
                built_at_level: None,
            },
            &tool,
            &sha256_hex(&tool),
        )
        .unwrap();

    let install = |capsule: &str, pin: &str| -> Assert {
        let path = staging.path().join(format!("{capsule}-{VERSION}.mur.zip"));
        write_zip(
            &path,
            &format!(
                "name: {capsule}\nversion: {VERSION}\nruntime: capsule\nexecution: static\n\
                 artifacts:\n  - name: {pin}\n    version: {VERSION}\n    runtime: tool\n"
            ),
            &[],
        );
        Command::cargo_bin("mur")
            .unwrap()
            .env("HOME", home.path())
            .env("MUR_GITHUB_API_BASE", &stub.api_base)
            .env_remove("GITHUB_TOKEN")
            .current_dir(cwd.path())
            .timeout(Duration::from_secs(120))
            .args(["install", "-g", "--no-precompile"])
            .arg(&path)
            .assert()
    };
    let stored = |root: &Path, name: &str| root.join(".murmur/artifacts").join(name).is_dir();

    install("holding-capsule", "core/held-tool").success();
    assert!(stored(home.path(), "local/holding-capsule"));

    let refused = install("missing-capsule", "core/missing-tool").failure();
    let stderr = String::from_utf8_lossy(&refused.get_output().stderr).into_owned();
    assert!(
        stderr.contains("error[E-REG-001]") && stderr.contains("reserved scope"),
        "{stderr}"
    );
    assert!(!stored(home.path(), "local/missing-capsule"));

    assert!(stub.paths().is_empty(), "{:?}", stub.paths());
}
