use crate::common;

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;
use zip::{
    write::{FileOptions, SimpleFileOptions},
    CompressionMethod, ZipWriter,
};

fn create_artifact_fixture(dir: &Path, name: &str, version: &str) -> PathBuf {
    let artifact_path = dir.join(format!("{name}-{version}.mur.zip"));
    let file = fs::File::create(&artifact_path).unwrap();
    let mut zip = ZipWriter::new(file);
    let options: SimpleFileOptions =
        FileOptions::default().compression_method(CompressionMethod::Deflated);

    zip.start_file("murmur.yaml", options).unwrap();
    writeln!(zip, "name: {name}").unwrap();
    writeln!(zip, "version: {version}").unwrap();
    writeln!(zip, "runtime: wasm").unwrap();

    zip.start_file("payload.txt", options).unwrap();
    writeln!(zip, "hello from fixture").unwrap();

    zip.finish().unwrap();
    artifact_path
}

fn run_publish_local(artifact_path: &Path, home: &TempDir) -> assert_cmd::assert::Assert {
    let mut cmd = Command::cargo_bin("mur").unwrap();
    cmd.env("HOME", home.path())
        .args(["publish", artifact_path.to_str().unwrap()])
        .assert()
}

/// The `.meta.json` sidecar beside a stored zip, parsed.
fn read_meta(path: &Path) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn run_install_local(artifact_ref: &str, home: &TempDir) -> assert_cmd::assert::Assert {
    let mut cmd = Command::cargo_bin("mur").unwrap();
    cmd.env("HOME", home.path())
        .args(["install", "-g", artifact_ref])
        .assert()
}

#[test]
fn local_publish_writes_zip_and_sha_sidecar_without_http() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let artifact = create_artifact_fixture(work.path(), "local-only", "0.0.2");

    run_publish_local(&artifact, &home)
        .success()
        .stdout(predicate::str::contains("Published local/local-only@0.0.2"));

    // Filed under the `local` scope, the file names carrying the bare name.
    let version_dir = home.path().join(".murmur/artifacts/local/local-only/0.0.2");
    assert!(version_dir.join("local-only-0.0.2.mur.zip").exists());
    assert!(version_dir.join("local-only-0.0.2.sha256").exists());
    let meta = read_meta(&version_dir.join("local-only-0.0.2.meta.json"));
    assert_eq!(meta["meta"]["name"], "local/local-only", "{meta}");
    assert!(
        !home.path().join(".murmur/artifacts/local-only").exists(),
        "nothing is filed at the old flat path"
    );
}

#[test]
fn local_install_is_idempotent_and_repeatable() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let artifact = create_artifact_fixture(work.path(), "local-install", "0.0.2");

    run_publish_local(&artifact, &home).success();

    run_install_local("local/local-install@0.0.2", &home)
        .success()
        .stdout(predicate::str::contains(
            "Installed local/local-install@0.0.2",
        ));

    run_install_local("local/local-install@0.0.2", &home)
        .success()
        .stdout(predicate::str::contains(
            "Installed local/local-install@0.0.2",
        ));
}

#[test]
fn local_publish_rejects_duplicate_but_install_overwrites() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let artifact = create_artifact_fixture(work.path(), "asymmetry", "0.0.2");

    run_publish_local(&artifact, &home).success();

    run_publish_local(&artifact, &home)
        .failure()
        .stderr(predicate::str::contains("error[E-REG-003]:"))
        .stderr(predicate::str::contains(
            "artifact local/asymmetry@0.0.2 already exists in the store",
        ));

    run_install_local("local/asymmetry@0.0.2", &home)
        .success()
        .stdout(predicate::str::contains("Installed local/asymmetry@0.0.2"));
}

/// A `local/` artifact comes only from its `.mur.zip` file, so a store miss asks no source and
/// names the file install instead.
#[test]
fn local_install_missing_artifact_returns_not_found_error() {
    let home = tempfile::tempdir().unwrap();
    common::write_no_source_config(home.path());

    run_install_local("local/missing-local@0.0.2", &home)
        .failure()
        .stderr(predicate::str::contains("error[E-REG-001]:"))
        .stderr(predicate::str::contains(
            "artifact local/missing-local@0.0.2 is not in the store, and no source serves the \
             'local' scope",
        ))
        .stderr(predicate::str::contains(
            "a local/ artifact is installed from its .mur.zip file: mur install \
             ./missing-local-0.0.2.mur.zip",
        ));
}

/// A reference on the command line names its scope; a bare one is refused with the scoped forms.
#[test]
fn install_refuses_a_bare_name_naming_the_scoped_forms() {
    let home = tempfile::tempdir().unwrap();
    common::write_no_source_config(home.path());

    run_install_local("missing-local@0.0.2", &home)
        .failure()
        .stderr(predicate::str::contains("error[E-REG-007]:"))
        .stderr(predicate::str::contains(
            "'missing-local' is not a full artifact name: an artifact is named <scope>/<name>",
        ))
        .stderr(predicate::str::contains(
            "'local/missing-local' for one installed from a .mur.zip file",
        ));
}

#[test]
fn reserved_versions_are_rejected_locally() {
    for reserved in ["latest", "stable", "edge"] {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let artifact = create_artifact_fixture(work.path(), "reserved", reserved);

        run_publish_local(&artifact, &home)
            .failure()
            .stderr(predicate::str::contains("error[E-REG-004]:"))
            .stderr(predicate::str::contains(format!(
                "version '{reserved}' is reserved and cannot be published"
            )));
    }
}

#[test]
fn local_install_of_tampered_artifact_aborts_with_integrity_error() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let artifact = create_artifact_fixture(work.path(), "tamper-local", "0.0.2");

    run_publish_local(&artifact, &home).success();

    // Overwrite the stored zip with corrupt bytes while the sha256 sidecar still
    // holds the original hash — simulates on-disk tampering.
    let stored_zip = home
        .path()
        .join(".murmur/artifacts/local/tamper-local/0.0.2/tamper-local-0.0.2.mur.zip");
    fs::write(&stored_zip, b"this-is-not-a-valid-zip").unwrap();

    run_install_local("local/tamper-local@0.0.2", &home)
        .failure()
        .stderr(predicate::str::contains(
            "artifact integrity check failed for local/tamper-local@0.0.2",
        ));
}

/// `mur install ./x.mur.zip` in a project files the artifact as `local/<packed name>` in the
/// project store, with both sidecars, and pins that full name in `murmur.lock`.
#[test]
fn installing_a_file_into_a_project_files_and_locks_it_as_local() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        project.path().join("murmur.yaml"),
        "name: file-install\nversion: 0.1.0\nartifacts: []\n",
    )
    .unwrap();
    let artifact = create_artifact_fixture(work.path(), "from-file", "0.1.0");

    common::install_artifact_to_project_with_home(project.path(), &home, &artifact, &[])
        .success()
        .stdout(predicate::str::contains(format!(
            "Installed local/from-file@0.1.0 from {}",
            artifact.display()
        )));

    let version_dir = project
        .path()
        .join(".murmur/artifacts/local/from-file/0.1.0");
    assert!(version_dir.join("from-file-0.1.0.mur.zip").is_file());
    assert!(version_dir.join("from-file-0.1.0.sha256").is_file());
    let meta = read_meta(&version_dir.join("from-file-0.1.0.meta.json"));
    assert_eq!(meta["meta"]["name"], "local/from-file", "{meta}");

    let lock = murmur_artifact::read_lockfile(&project.path().join("murmur.lock")).unwrap();
    assert_eq!(lock.lock_version, murmur_artifact::LOCK_VERSION);
    assert_eq!(lock.lock_version, 3);
    let names: Vec<&str> = lock.artifacts.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["local/from-file"]);
    assert_eq!(lock.artifacts[0].resolved_version, "0.1.0");
    assert_eq!(
        lock.artifacts[0].origin,
        murmur_artifact::LockOrigin::Operator
    );
}

/// `mur install` in a project writes the shared token table; installing again leaves the file as
/// it was.
#[test]
fn install_writes_the_shared_token_table() {
    use std::os::unix::fs::MetadataExt;
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        project.path().join("murmur.yaml"),
        "name: table-install\nversion: 0.1.0\nartifacts: []\n",
    )
    .unwrap();
    let artifact = create_artifact_fixture(work.path(), "table-file", "0.1.0");

    common::install_artifact_to_project_with_home(project.path(), &home, &artifact, &[])
        .success()
        .stderr(predicate::str::contains("token table").not());
    let table = common::assert_verified_token_table(home.path());
    let stamp = |path: &Path| {
        let metadata = fs::metadata(path).unwrap();
        (metadata.ino(), metadata.modified().unwrap())
    };
    let first = stamp(&table);

    common::install_artifact_to_project_with_home(project.path(), &home, &artifact, &[]).success();
    assert_eq!(stamp(&table), first);
}

/// `mur install --no-precompile` writes no token table, as it compiles nothing.
#[test]
fn install_no_precompile_writes_no_token_table() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        project.path().join("murmur.yaml"),
        "name: table-skip\nversion: 0.1.0\nartifacts: []\n",
    )
    .unwrap();
    let artifact = create_artifact_fixture(work.path(), "table-skip-file", "0.1.0");

    common::install_artifact_to_project_with_home(
        project.path(),
        &home,
        &artifact,
        &["--no-precompile"],
    )
    .success();
    assert!(!home.path().join(".murmur/token_tables").exists());
}

/// `mur install -g ./x.mur.zip` files the artifact as `local/<packed name>` in the global store.
#[test]
fn installing_a_file_globally_files_it_as_local() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let artifact = create_artifact_fixture(work.path(), "global-file", "0.1.0");

    run_install_local(artifact.to_str().unwrap(), &home)
        .success()
        .stdout(predicate::str::contains(
            "Installed local/global-file@0.1.0 from",
        ));

    let version_dir = home
        .path()
        .join(".murmur/artifacts/local/global-file/0.1.0");
    assert!(version_dir.join("global-file-0.1.0.mur.zip").is_file());
    assert!(version_dir.join("global-file-0.1.0.sha256").is_file());
    let meta = read_meta(&version_dir.join("global-file-0.1.0.meta.json"));
    assert_eq!(meta["meta"]["name"], "local/global-file", "{meta}");
}

/// The `upstream_auth:` block `mur build` wants beside an `api_key` or `oauth2` method.
const UPSTREAM_AUTH: &str = "upstream_auth:\n  header: Authorization\n  value: \"Bearer {key}\"\n";

/// A tool manifest named `name` packing one `tool.wasm`, with `block` appended.
fn tool_manifest(name: &str, block: &str) -> String {
    format!("name: {name}\nversion: 0.1.0\nruntime: tool\nrequires_files:\n  - tool.wasm\n{block}")
}

/// Writes `tool_manifest(name, block)` and its `tool.wasm` into `<work>/<name>/`, returning that
/// folder.
fn tool_source(work: &Path, name: &str, block: &str) -> PathBuf {
    let dir = work.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("murmur.yaml"), tool_manifest(name, block)).unwrap();
    fs::write(dir.join("tool.wasm"), b"\0asm").unwrap();
    dir
}

/// `mur build` of `tool_source(work, name, block)`, returning `<work>/<name>.mur.zip`.
fn build_tool(work: &Path, name: &str, block: &str) -> PathBuf {
    let dir = tool_source(work, name, block);
    let zip = work.join(format!("{name}.mur.zip"));
    Command::cargo_bin("mur")
        .unwrap()
        .args([
            "build",
            dir.to_str().unwrap(),
            "--output",
            zip.to_str().unwrap(),
        ])
        .assert()
        .success();
    zip
}

/// `mur install -g --no-precompile <zips>…` under `home`.
fn install_globally(home: &Path, zips: &[&Path]) -> assert_cmd::assert::Assert {
    Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home)
        .args(["install", "-g", "--no-precompile"])
        .args(zips)
        .assert()
}

/// The credential blocks that end `stdout`, in order, each without its leading empty line: the
/// trailing run of groups that are an empty line, a header starting with `label_prefix`, and the
/// lines up to the next empty line.
fn trailing_blocks(stdout: &str, label_prefix: &str) -> Vec<Vec<String>> {
    let lines: Vec<&str> = stdout.lines().collect();
    let mut blocks: Vec<Vec<String>> = Vec::new();
    let mut i = lines.len();
    // Walk back over `<empty line><header><method lines>` groups whose header names an artifact.
    while i > 0 {
        let Some(empty) = lines[..i].iter().rposition(|line| line.is_empty()) else {
            break;
        };
        if empty + 1 >= i || !lines[empty + 1].starts_with(label_prefix) {
            break;
        }
        blocks.push(lines[empty + 1..i].iter().map(|l| l.to_string()).collect());
        i = empty;
    }
    blocks.reverse();
    blocks
}

/// After `mur install` stores an artifact whose packed `auth:` block needs a credential, the last
/// stdout lines name it: the requirement, each method's credential and endpoint in block order,
/// the `mur config set` command where there is one, and the note. No credential value is read.
#[test]
fn install_prints_the_credential_an_artifact_declares() {
    const CONFIG_SENTINEL: &str = "sk-config-sentinel-5c1e";
    const ENV_SENTINEL: &str = "sk-env-sentinel-9a7d";
    let method = |kind: &str, credential: &str, extra: &str| {
        format!("    - kind: {kind}\n      credential: {credential}\n{extra}")
    };
    let block = |requirement: &str, methods: &[String]| {
        format!(
            "auth:\n  requirement: {requirement}\n  methods:\n{}{UPSTREAM_AUTH}",
            methods.concat()
        )
    };
    // (name, block, for each block line the texts it holds, texts on no block line)
    type Row<'a> = (&'a str, String, &'a [&'a [&'a str]], &'a [&'a str]);
    let rows: [Row; 7] = [
        (
            "tavily",
            block(
                "required",
                &[method(
                    "api_key",
                    "TAVILY_API_KEY",
                    "      endpoint: https://api.tavily.com\n",
                )],
            ),
            &[
                &["local/tavily@0.1.0", "(required)"],
                &["TAVILY_API_KEY", "https://api.tavily.com"],
                &["mur config set -g credentials.TAVILY_API_KEY <key>"],
            ],
            &["any one"],
        ),
        (
            "controller-oauth",
            block(
                "required",
                &[method(
                    "oauth2",
                    "GITHUB_TOKEN",
                    "      supplied_by: controller\n      scopes: [repo]\n",
                )],
            ),
            &[
                &["local/controller-oauth@0.1.0", "(required)"],
                &["GITHUB_TOKEN"],
                &["GITHUB_TOKEN"],
            ],
            &["mur config set", "repo"],
        ),
        (
            "gateway-oauth",
            block(
                "required",
                &[method(
                    "oauth2",
                    "GOOGLE_CALENDAR_TOKEN",
                    "      endpoint: https://www.googleapis.com\n      \
                     scopes: [https://www.googleapis.com/auth/calendar.readonly]\n      \
                     supplied_by: gateway\n      \
                     authorize_url: https://accounts.google.com/o/oauth2/v2/auth\n      \
                     token_url: https://oauth2.googleapis.com/token\n      \
                     authorize_params:\n        access_type: offline\n        prompt: consent\n",
                )],
            ),
            &[
                &["local/gateway-oauth@0.1.0", "(required)"],
                &[
                    "OAuth token",
                    "GOOGLE_CALENDAR_TOKEN",
                    "https://www.googleapis.com",
                ],
                &[
                    "Sign in:",
                    "mur auth login GOOGLE_CALENDAR_TOKEN",
                    "--artifact local/gateway-oauth",
                    "--client-id <client id>",
                ],
                &["registering an app", "accounts.google.com"],
            ],
            &["mur config set", "oauth2.googleapis.com", "offline"],
        ),
        (
            "own-token",
            block(
                "required",
                &[method(
                    "env_token",
                    "OWN_TOKEN",
                    "      note: reads ~/.own/token itself\n",
                )],
            ),
            &[
                &["local/own-token@0.1.0", "(required)"],
                &["OWN_TOKEN"],
                &[],
                &["reads ~/.own/token itself"],
            ],
            &["mur config set"],
        ),
        (
            "anonymous-token",
            "auth:\n  requirement: required\n  methods:\n    - kind: env_token\n".to_string(),
            &[&["local/anonymous-token@0.1.0", "(required)"], &[], &[]],
            &["mur config set"],
        ),
        (
            "exa",
            block("optional", &[method("api_key", "EXA_API_KEY", "")]),
            &[
                &["local/exa@0.1.0", "(optional)"],
                &["EXA_API_KEY"],
                &["mur config set -g credentials.EXA_API_KEY <key>"],
            ],
            &[],
        ),
        (
            "multi",
            block(
                "required",
                &[
                    method("api_key", "FIRST_KEY", ""),
                    method(
                        "oauth2",
                        "SECOND_TOKEN",
                        "      endpoint: https://auth.example.com\n",
                    ),
                ],
            ),
            &[
                &["local/multi@0.1.0", "(required); any one of these works:"],
                &["FIRST_KEY"],
                &["mur config set -g credentials.FIRST_KEY <key>"],
                &["SECOND_TOKEN", "https://auth.example.com"],
                &["mur config set -g credentials.SECOND_TOKEN <key>"],
            ],
            &[],
        ),
    ];
    for (name, block, expected, absent) in rows {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join(".murmur")).unwrap();
        fs::write(
            home.path().join(".murmur/config.yaml"),
            format!("credentials:\n  TAVILY_API_KEY: {CONFIG_SENTINEL}\n"),
        )
        .unwrap();
        let zip = build_tool(work.path(), name, &block);

        let output = Command::cargo_bin("mur")
            .unwrap()
            .env("HOME", home.path())
            .env("TAVILY_API_KEY", ENV_SENTINEL)
            .args(["install", "-g", "--no-precompile", zip.to_str().unwrap()])
            .output()
            .unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{name}: {stdout}\n{stderr}");
        for sentinel in [CONFIG_SENTINEL, ENV_SENTINEL] {
            assert!(!stdout.contains(sentinel), "{name}: {stdout}");
            assert!(!stderr.contains(sentinel), "{name}: {stderr}");
        }

        // The `Installed` line, one empty line, then the block as the last lines.
        let lines: Vec<&str> = stdout.lines().collect();
        assert!(
            lines[0].starts_with(&format!("Installed local/{name}@0.1.0 from")),
            "{name}: {stdout}"
        );
        assert_eq!(lines[1], "", "{name}: {stdout}");
        let block = &lines[2..];
        assert_eq!(block.len(), expected.len(), "{name}: {stdout}");
        for (line, texts) in block.iter().zip(expected) {
            for text in *texts {
                assert!(
                    line.contains(text),
                    "{name}: {text:?} not in {line:?}: {stdout}"
                );
            }
        }
        for text in absent {
            assert!(
                !block.iter().any(|line| line.contains(text)),
                "{name}: {text:?} in {stdout}"
            );
        }
    }
}

/// An artifact without an `auth:` block, with `requirement: none`, or with a block `mur build`
/// refuses changes nothing: install exits 0, prints its one `Installed` line and nothing on
/// standard error, so a control character in a refused block reaches neither stream.
#[test]
fn install_prints_nothing_for_an_artifact_that_declares_no_credential() {
    let work = tempfile::tempdir().unwrap();
    let escaped = format!(
        "auth:\n  requirement: required\n  methods:\n    - kind: api_key\n      \
         credential: ESC_KEY\n      note: \"clears\\e[2J the screen\"\n{UPSTREAM_AUTH}"
    );
    // `mur build` refuses the escaped note, so its artifact is packed by hand.
    let refused = tool_source(work.path(), "escaped", &escaped);
    Command::cargo_bin("mur")
        .unwrap()
        .args([
            "build",
            refused.to_str().unwrap(),
            "--output",
            work.path().join("refused.mur.zip").to_str().unwrap(),
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("E-BLD-010"));
    let escaped_zip = work.path().join("escaped.mur.zip");
    let mut zip = ZipWriter::new(fs::File::create(&escaped_zip).unwrap());
    let options: SimpleFileOptions =
        FileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file("murmur.yaml", options).unwrap();
    zip.write_all(tool_manifest("escaped", &escaped).as_bytes())
        .unwrap();
    zip.start_file("tool.wasm", options).unwrap();
    zip.write_all(b"\0asm").unwrap();
    zip.finish().unwrap();

    for (name, zip) in [
        ("plain", build_tool(work.path(), "plain", "")),
        (
            "keyless",
            build_tool(work.path(), "keyless", "auth:\n  requirement: none\n"),
        ),
        ("escaped", escaped_zip),
    ] {
        let home = tempfile::tempdir().unwrap();
        let output = install_globally(home.path(), &[&zip]).success();
        let output = output.get_output();
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            format!("Installed local/{name}@0.1.0 from {}\n", zip.display()),
            "{name}"
        );
        assert_eq!(String::from_utf8_lossy(&output.stderr), "", "{name}");
    }
}

/// One block per stored artifact that needs a credential, after every other line, in install
/// order: argument order for `mur install <ref>…`, manifest order for `mur install`.
#[test]
fn an_install_prints_one_block_per_artifact_in_install_order() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    common::write_no_source_config(home.path());
    let needs = |credential: &str| {
        format!(
            "auth:\n  requirement: required\n  methods:\n    - kind: api_key\n      \
             credential: {credential}\n{UPSTREAM_AUTH}"
        )
    };
    let alpha = build_tool(work.path(), "alpha", &needs("ALPHA_KEY"));
    let plain = build_tool(work.path(), "plain", "");
    let gamma = build_tool(work.path(), "gamma", &needs("GAMMA_KEY"));

    let assert = install_globally(home.path(), &[&alpha, &plain, &gamma]).success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).into_owned();
    let blocks = trailing_blocks(&stdout, "local/");
    let headers: Vec<&str> = blocks.iter().map(|block| block[0].as_str()).collect();
    assert_eq!(headers.len(), 2, "{stdout}");
    assert!(headers[0].starts_with("local/alpha@0.1.0"), "{stdout}");
    assert!(headers[1].starts_with("local/gamma@0.1.0"), "{stdout}");
    assert!(
        blocks[0].iter().any(|line| line.contains("ALPHA_KEY")),
        "{stdout}"
    );
    assert!(
        blocks[1].iter().any(|line| line.contains("GAMMA_KEY")),
        "{stdout}"
    );
    let installed = stdout
        .lines()
        .filter(|line| line.starts_with("Installed "))
        .count();
    assert_eq!(installed, 3, "{stdout}");
    assert_eq!(
        stdout
            .lines()
            .take(3)
            .filter(|l| l.starts_with("Installed "))
            .count(),
        3,
        "every Installed line comes first: {stdout}"
    );

    let project = tempfile::tempdir().unwrap();
    let mut manifest = String::from("name: order-project\nversion: 0.0.1\nartifacts:\n");
    for name in ["gamma", "plain", "alpha"] {
        manifest.push_str(&format!(
            "  - name: local/{name}\n    version: 0.1.0\n    runtime: tool\n"
        ));
    }
    fs::write(project.path().join("murmur.yaml"), manifest).unwrap();
    let assert = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .current_dir(project.path())
        .args(["install", "--no-precompile"])
        .assert()
        .success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).into_owned();
    let headers: Vec<String> = trailing_blocks(&stdout, "local/")
        .into_iter()
        .map(|block| block[0].clone())
        .collect();
    assert_eq!(headers.len(), 2, "{stdout}");
    assert!(headers[0].starts_with("local/gamma@0.1.0"), "{stdout}");
    assert!(headers[1].starts_with("local/alpha@0.1.0"), "{stdout}");
}
