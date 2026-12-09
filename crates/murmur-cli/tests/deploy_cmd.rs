// Integration tests for mur deploy run/deploy ls/destroy.
// Tests cover argument validation and state file I/O.
// No real VMs are provisioned.
#![cfg(feature = "beta-mur-deploy")]

use std::fs;

use assert_cmd::Command;
use murmur_artifact::RuntimeManifest;
use tempfile::tempdir;

use crate::common::deployments::{
    deploy_keys_dir, deploy_staging_dir, enable_deploy_beta, read_deployments,
    seed_deployment_dirs, write_deployments,
};

// ─── fixture ids ──────────────────────────────────────────────────────────────

// Shaped like what `mur deploy run` mints: `format!("dep_{}", Uuid::now_v7().simple())`, i.e. the
// `dep_` prefix followed by 32 lowercase hex characters. Tests slice prefixes out of these, so
// the length matters as much as the prefix.
const DEPLOYMENT_ID: &str = "dep_019e9d85f1a37b4e9c0d2f6a8b3c1d5e";

// These two share the first 12 characters ("dep_019e9d87") so a short prefix is ambiguous.
const AMBIGUOUS_ID_A: &str = "dep_019e9d87a1b2c3d4e5f60718293a4b5c";
const AMBIGUOUS_ID_B: &str = "dep_019e9d87f0e1d2c3b4a5968776655443";

// ─── helpers ──────────────────────────────────────────────────────────────────

fn make_manifest(dir: &std::path::Path) -> std::path::PathBuf {
    let p = dir.join("murmur.yaml");
    fs::write(&p, "name: test-agent\nversion: 0.1.0\nruntime: agent\n").unwrap();
    p
}

fn write_deployment(home: &std::path::Path, deployment_id: &str, ip: &str) {
    write_deployments(home, &[(deployment_id, ip)]);
}

// ─── mur deploy ls ────────────────────────────────────────────────────────────

#[test]
fn deploy_ls_empty_home_prints_no_deployments() {
    let dir = tempdir().unwrap();
    enable_deploy_beta(dir.path());
    let out = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", dir.path())
        .args(["deploy", "ls"])
        .output()
        .unwrap();

    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("no deployments"), "got: {stdout}");
}

#[test]
fn deploy_ls_lists_deployment_from_json() {
    let dir = tempdir().unwrap();
    enable_deploy_beta(dir.path());
    write_deployment(dir.path(), DEPLOYMENT_ID, "1.2.3.4");

    // `--no-check` probes nothing, so the listing never reaches 1.2.3.4.
    let out = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", dir.path())
        .args(["deploy", "ls", "--no-check"])
        .output()
        .unwrap();

    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("DEPLOYMENT_ID"), "got: {stdout}");
    assert!(stdout.contains(DEPLOYMENT_ID), "got: {stdout}");
    assert!(stdout.contains("1.2.3.4"), "got: {stdout}");
    assert!(stdout.contains("https://1.2.3.4:8080"), "got: {stdout}");
}

/// `mur ps` lists the capsules running on this machine. It carries no alias to `mur deploy ls`,
/// so a deployment on record must not reach its output even with the deploy beta enabled: the two
/// commands answer different questions, one about this host and one about rented machines.
#[test]
fn ps_lists_local_capsules_and_never_deployments() {
    let dir = tempdir().unwrap();
    enable_deploy_beta(dir.path());
    write_deployment(dir.path(), DEPLOYMENT_ID, "1.2.3.4");

    let out = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", dir.path())
        .arg("ps")
        .output()
        .unwrap();

    assert!(out.status.success());
    // Nothing is running in this scratch home, and a deployment on record is not a capsule
    // running on this machine.
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(stdout.trim(), "no running capsules", "got: {stdout}");
    assert!(
        !stdout.contains(DEPLOYMENT_ID) && !stdout.contains("1.2.3.4"),
        "no deployment may reach `mur ps` output, got: {stdout}"
    );
}

// ─── invocations the parser must reject ───────────────────────────────────────

/// `--host` belongs to `mur deploy run`, not to the `deploy` group, so passing it to the group
/// is an argument error that never reaches the deploy path.
#[test]
fn flat_deploy_form_is_rejected_by_the_parser() {
    let dir = tempdir().unwrap();
    enable_deploy_beta(dir.path());

    let out = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", dir.path())
        .args(["deploy", "--host", "1.2.3.4", "--manifest", "./murmur.yaml"])
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--host") || stderr.contains("subcommand"),
        "expected a parser error about --host or a missing subcommand, got: {stderr}"
    );
    assert!(
        !dir.path().join(".murmur/deployments.json").exists(),
        "a rejected invocation must not record a deployment"
    );
}

/// What `mur deploy` asks the target's `mur` before starting the capsule: `mur run
/// --contained-launch --help` exits 0 on a `mur` that knows the flag, and an unknown flag in the
/// same place exits 2 before `--help` is read, which is what a `mur` predating the flag does.
#[test]
fn the_contained_launch_probe_separates_a_mur_that_knows_the_flag() {
    let dir = tempdir().unwrap();
    let knows = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", dir.path())
        .args(["run", "--contained-launch", "--help"])
        .output()
        .unwrap();
    assert!(
        knows.status.success(),
        "{}",
        String::from_utf8_lossy(&knows.stderr)
    );
    let unknown = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", dir.path())
        .args(["run", "--no-such-launch-flag", "--help"])
        .output()
        .unwrap();
    assert_eq!(unknown.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&unknown.stderr).contains("unexpected argument"),
        "{}",
        String::from_utf8_lossy(&unknown.stderr)
    );
}

// ─── mur destroy ──────────────────────────────────────────────────────────────

/// A prefix matching more than one record is refused outright: nothing is removed from disk and
/// no record is dropped, so the user can retry with a longer prefix.
#[test]
fn destroy_by_ambiguous_prefix_removes_nothing() {
    let dir = tempdir().unwrap();
    enable_deploy_beta(dir.path());
    write_deployments(
        dir.path(),
        &[(AMBIGUOUS_ID_A, "10.0.0.1"), (AMBIGUOUS_ID_B, "10.0.0.2")],
    );
    seed_deployment_dirs(dir.path(), AMBIGUOUS_ID_A);
    seed_deployment_dirs(dir.path(), AMBIGUOUS_ID_B);

    let shared_prefix = &AMBIGUOUS_ID_A[..12];
    assert!(
        AMBIGUOUS_ID_B.starts_with(shared_prefix),
        "fixture ids must share a prefix"
    );

    let out = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", dir.path())
        .args(["destroy", shared_prefix])
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("ambiguous"),
        "expected ambiguity error, got: {stderr}"
    );

    for id in [AMBIGUOUS_ID_A, AMBIGUOUS_ID_B] {
        assert!(
            deploy_keys_dir(dir.path(), id).exists(),
            "{id} key directory was removed"
        );
        assert!(
            deploy_staging_dir(dir.path(), id).exists(),
            "{id} staging directory was removed"
        );
    }
    assert_eq!(
        read_deployments(dir.path()).len(),
        2,
        "a record was dropped"
    );
}

/// An id matching no record is a user error, and the message has to name a command that exists
/// so the user can go look the id up.
#[test]
fn destroy_unknown_id_points_at_deploy_ls() {
    let dir = tempdir().unwrap();
    enable_deploy_beta(dir.path());
    write_deployment(dir.path(), DEPLOYMENT_ID, "1.2.3.4");

    let out = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", dir.path())
        .args(["destroy", "dep_doesnotexist"])
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("mur deploy ls"),
        "error must send the user to a command that exists, got: {stderr}"
    );
}

// ─── beta gating ──────────────────────────────────────────────────────────────

/// The runtime opt-in is checked before clap parses, on the whole `deploy` group and `destroy`, so
/// every subcommand, its `--help` and `mur help <command>` get the same refusal naming the flag,
/// a typo of the command keeps clap's own error, and `mur --help` advertises neither command.
#[test]
fn deploy_group_is_hidden_until_the_beta_is_enabled() {
    let dir = tempdir().unwrap();

    for args in [
        vec!["deploy", "ls"],
        vec!["deploy", "run", "--host", "1.2.3.4"],
        vec!["destroy", "dep_01954a3b"],
        vec!["deploy", "run", "--help"],
        vec!["deploy", "--help"],
        vec!["help", "deploy"],
        vec!["destroy", "--help"],
    ] {
        let out = Command::cargo_bin("mur")
            .unwrap()
            .env("HOME", dir.path())
            .args(&args)
            .output()
            .unwrap();

        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{args:?} got: {stderr}");
        assert!(
            stderr.contains("mur beta enable mur-deploy"),
            "{args:?} got: {stderr}"
        );
        assert!(
            !stderr.contains("unrecognized subcommand"),
            "{args:?} got: {stderr}"
        );
        assert!(
            String::from_utf8_lossy(&out.stdout).is_empty(),
            "{args:?} wrote to stdout"
        );
    }

    let typo = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", dir.path())
        .args(["deplyo", "ls"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&typo.stderr);
    assert_eq!(typo.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("unrecognized subcommand"), "{stderr}");

    let help = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", dir.path())
        .arg("--help")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&help.stdout);
    for hidden in ["deploy", "destroy"] {
        assert!(
            !stdout.lines().any(|l| l.trim_start().starts_with(hidden)),
            "--help lists {hidden}: {stdout}"
        );
    }
}

// ─── argument validation ──────────────────────────────────────────────────────

#[test]
fn missing_manifest_fails_before_connecting() {
    let dir = tempdir().unwrap();
    enable_deploy_beta(dir.path());

    let out = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", dir.path())
        .args([
            "deploy",
            "run",
            "--host",
            "1.2.3.4",
            "--manifest",
            "/nonexistent/path/murmur.yaml",
        ])
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("E-IO-001") || stderr.contains("manifest not found"),
        "expected manifest-not-found error, got: {stderr}"
    );
}

#[test]
fn missing_workdir_fails_before_connecting() {
    let dir = tempdir().unwrap();
    enable_deploy_beta(dir.path());
    let manifest = make_manifest(dir.path());

    let out = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", dir.path())
        .args([
            "deploy",
            "run",
            "--host",
            "1.2.3.4",
            "--manifest",
            manifest.to_str().unwrap(),
            "--workdir",
            "/nonexistent/workdir-xyz",
        ])
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("E-IO-001") || stderr.contains("workdir not found"),
        "expected workdir-not-found error, got: {stderr}"
    );
}

#[test]
fn missing_mur_binary_fails_before_connecting() {
    let dir = tempdir().unwrap();
    enable_deploy_beta(dir.path());
    let manifest = make_manifest(dir.path());

    let out = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", dir.path())
        .args([
            "deploy",
            "run",
            "--host",
            "1.2.3.4",
            "--manifest",
            manifest.to_str().unwrap(),
            "--mur-binary",
            "/nonexistent/mur-linux",
        ])
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("E-IO-001") || stderr.contains("--mur-binary not found"),
        "expected mur-binary-not-found error, got: {stderr}"
    );
}

#[test]
fn invalid_env_var_format_fails_before_connecting() {
    let dir = tempdir().unwrap();
    enable_deploy_beta(dir.path());
    let manifest = make_manifest(dir.path());

    let out = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", dir.path())
        .args([
            "deploy",
            "run",
            "--host",
            "1.2.3.4",
            "--manifest",
            manifest.to_str().unwrap(),
            "--env",
            "MISSING_EQUALS",
        ])
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("KEY=VALUE") || stderr.contains("MISSING_EQUALS"),
        "expected KEY=VALUE format error, got: {stderr}"
    );
}

// ─── artifact staging ─────────────────────────────────────────────────────────

#[test]
fn missing_artifact_fails_before_ssh_attempt() {
    let dir = tempdir().unwrap();

    // Write config with no sources — chain is empty, staging fails immediately without network.
    // Also enable mur-deploy so the binary accepts the deploy subcommand.
    let config_dir = dir.path().join(".murmur");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(
        config_dir.join("config.yaml"),
        "registry:\n  sources: []\nbeta:\n  enabled:\n    - mur-deploy\n",
    )
    .unwrap();

    // Manifest that declares an artifact which cannot be resolved (no sources, no local file)
    let manifest_p = dir.path().join("murmur.yaml");
    fs::write(
        &manifest_p,
        "name: my-agent\nversion: 0.1.0\nartifacts:\n  - name: ana/my-missing-tool\n    version: 9.9.9\n",
    )
    .unwrap();

    let out = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", dir.path())
        .args([
            "deploy",
            "run",
            "--host",
            "192.0.2.1", // TEST-NET; never reached because staging fails first
            "--manifest",
            manifest_p.to_str().unwrap(),
        ])
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("ana/my-missing-tool"),
        "error must name the missing artifact, got: {stderr}"
    );
    assert!(
        !stderr.contains("E-MAN-003"),
        "the name is valid, got: {stderr}"
    );
}

/// A capsule whose lifecycle ends it on its own is warned about once, before staging and SSH, and
/// the warning is silenced by a queue+sleep lifecycle or by `--allow-exit`.
#[test]
fn lifecycle_warning_prints_before_staging_unless_the_capsule_serves_or_may_exit() {
    let cases: [(&str, &str, &[&str], usize); 3] = [
        ("no lifecycle block", "", &[], 1),
        (
            "queue+sleep",
            "lifecycle:\n  task_acceptance: queue\n  after_task: sleep\n",
            &[],
            0,
        ),
        ("--allow-exit", "", &["--allow-exit"], 0),
    ];
    for (case, lifecycle, extra_args, expected_warnings) in cases {
        let dir = tempdir().unwrap();
        let config_dir = dir.path().join(".murmur");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(
            config_dir.join("config.yaml"),
            "registry:\n  sources: []\nbeta:\n  enabled:\n    - mur-deploy\n",
        )
        .unwrap();
        let manifest_p = dir.path().join("murmur.yaml");
        fs::write(
            &manifest_p,
            format!(
                "name: my-agent\nversion: 0.1.0\nartifacts:\n  - name: ana/missing-driver\n    \
                 version: 9.9.9\n    runtime: driver\n    gateway:\n      endpoint: \
                 https://api.example.com\n      api_key: k\ninference:\n  transport: http\n  model: m\n  \
                 driver:\n    artifact: ana/missing-driver\n{lifecycle}"
            ),
        )
        .unwrap();

        let out = Command::cargo_bin("mur")
            .unwrap()
            .env("HOME", dir.path())
            .args([
                "deploy",
                "run",
                "--host",
                "192.0.2.1", // TEST-NET; never reached because staging fails first
                "--manifest",
                manifest_p.to_str().unwrap(),
            ])
            .args(extra_args)
            .output()
            .unwrap();

        assert!(!out.status.success(), "{case}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("error[E-REG-") && stderr.contains("ana/missing-driver"),
            "{case}: the deploy must fail staging the missing artifact, got: {stderr}"
        );
        let warnings = stderr
            .lines()
            .filter(|line| line.contains("warning[W-DEPLOY-003]"))
            .count();
        assert_eq!(warnings, expected_warnings, "{case}: {stderr}");
    }
}

/// A `local/` artifact comes only from a `.mur.zip` file, so a store miss is refused naming that
/// file without asking any source, even with the built-in source configured.
#[test]
fn missing_local_artifact_fails_without_asking_a_source() {
    let dir = tempdir().unwrap();
    enable_deploy_beta(dir.path());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let api_base = format!("http://{}", listener.local_addr().unwrap());

    let manifest_p = dir.path().join("murmur.yaml");
    fs::write(
        &manifest_p,
        "name: my-agent\nversion: 0.1.0\nartifacts:\n  - name: local/my-tool\n    \
         version: 1.0.0\n",
    )
    .unwrap();

    let out = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", dir.path())
        .env("MUR_GITHUB_API_BASE", &api_base)
        .env_remove("GITHUB_TOKEN")
        .args([
            "deploy",
            "run",
            "--host",
            "192.0.2.1", // TEST-NET; never reached because staging fails first
            "--manifest",
            manifest_p.to_str().unwrap(),
        ])
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    for needle in [
        "artifact local/my-tool@1.0.0 is not in the store, and no source serves the 'local' scope",
        "mur install ./my-tool-1.0.0.mur.zip",
    ] {
        assert!(stderr.contains(needle), "{needle} missing from: {stderr}");
    }
    listener.set_nonblocking(true).unwrap();
    assert!(listener.accept().is_err(), "a local/ miss asked a source");
}

// ─── E-DEPLOY-006: the mur binary to upload ─────────────────────────────────

/// A loopback GitHub API answering every request with `reply` (status line, header lines, body),
/// recording each request's path.
fn github_stub(
    reply: (&'static str, Vec<String>, &'static str),
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let api_base = format!("http://{}", listener.local_addr().unwrap());
    let paths = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = std::sync::Arc::clone(&paths);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let Ok(clone) = stream.try_clone() else {
                continue;
            };
            let mut reader = BufReader::new(clone);
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).is_err() {
                continue;
            }
            loop {
                let mut header = String::new();
                match reader.read_line(&mut header) {
                    Ok(0) | Err(_) => break,
                    Ok(_) if header.trim().is_empty() => break,
                    Ok(_) => {}
                }
            }
            let path = request_line.split_whitespace().nth(1).unwrap_or("/");
            seen.lock().unwrap().push(path.to_string());
            let (status, headers, body) = &reply;
            let mut head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                 Connection: close\r\n",
                body.len()
            );
            for header in headers {
                head.push_str(header);
                head.push_str("\r\n");
            }
            head.push_str("\r\n");
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body.as_bytes());
            let _ = stream.flush();
        }
    });
    (api_base, paths)
}

/// With no `--mur-binary` and nothing cached, a development version is refused before GitHub is
/// asked, and it and an unpublished version lead with `--mur-binary`; only an answer classified
/// as a rate limit names `GITHUB_TOKEN`.
#[test]
fn a_mur_binary_that_cannot_be_downloaded_names_the_fix_that_applies() {
    let reset = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 600;
    let rate_limited = (
        "403 Forbidden",
        vec![
            "x-ratelimit-limit: 60".to_string(),
            "x-ratelimit-remaining: 0".to_string(),
            format!("x-ratelimit-reset: {reset}"),
        ],
        "{\"message\":\"API rate limit exceeded for 127.0.0.1.\"}",
    );
    let not_found = ("404 Not Found", Vec::new(), "{\"message\":\"Not Found\"}");
    // (deploy.mur_version, the stub's answer, whether a request may arrive, a rate limit)
    let cases = [
        ("0.14.0-dev", not_found.clone(), false, false),
        ("0.14.0", not_found, true, false),
        ("0.14.0", rate_limited, true, true),
    ];
    for (version, reply, asks, limited) in cases {
        let home = tempdir().unwrap();
        fs::create_dir_all(home.path().join(".murmur")).unwrap();
        fs::write(
            home.path().join(".murmur").join("config.yaml"),
            "beta:\n  enabled:\n    - mur-deploy\nregistry:\n  sources: []\n",
        )
        .unwrap();
        let manifest = home.path().join("murmur.yaml");
        fs::write(
            &manifest,
            format!(
                "name: test-agent\nversion: 0.1.0\nruntime: agent\ndeploy:\n  \
                 mur_version: \"{version}\"\n"
            ),
        )
        .unwrap();
        let (api_base, paths) = github_stub(reply);

        let out = Command::cargo_bin("mur")
            .unwrap()
            .env("HOME", home.path())
            .env("MUR_GITHUB_API_BASE", &api_base)
            .env_remove("GITHUB_TOKEN")
            .env_remove("GH_TOKEN")
            .args([
                "deploy",
                "run",
                "--host",
                "192.0.2.1", // TEST-NET; never reached because the binary is resolved first
                "--manifest",
                manifest.to_str().unwrap(),
            ])
            .output()
            .unwrap();

        let label = format!("mur_version {version}, rate limited: {limited}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{label}: {stderr}");
        assert!(stderr.contains("E-DEPLOY-006"), "{label}: {stderr}");
        assert!(!stderr.contains("SSH"), "{label} reached SSH: {stderr}");
        let requests = paths.lock().unwrap().clone();
        assert_eq!(!requests.is_empty(), asks, "{label}: requests {requests:?}");
        let hint = stderr
            .lines()
            .find(|line| line.trim_start().starts_with("hint:"))
            .unwrap_or_else(|| panic!("{label}: no hint in {stderr}"));
        if limited {
            assert!(stderr.contains("rate limit"), "{label}: {stderr}");
            assert!(hint.contains("GITHUB_TOKEN"), "{label}: {hint}");
        } else {
            assert!(!stderr.contains("GITHUB_TOKEN"), "{label}: {stderr}");
            let first_flag = hint.find("--").map(|at| &hint[at..]);
            assert!(
                first_flag.is_some_and(|flag| flag.starts_with("--mur-binary")),
                "{label}: the hint does not lead with --mur-binary: {hint}"
            );
        }
    }
}

// ─── deploy.mur_version ──────────────────────────────────────────────────────

#[test]
fn deploy_mur_version_parses_from_manifest_yaml() {
    let manifest = RuntimeManifest::from_yaml_str(
        "name: cap\nversion: 0.1.0\nartifacts: []\ndeploy:\n  mur_version: \"0.4.5\"\n",
    )
    .unwrap();
    assert_eq!(manifest.deploy_mur_version(), Some("0.4.5"));
}

#[test]
fn deploy_mur_version_absent_is_none() {
    let manifest =
        RuntimeManifest::from_yaml_str("name: cap\nversion: 0.1.0\nartifacts: []\n").unwrap();
    assert_eq!(manifest.deploy_mur_version(), None);
}

/// `mur deploy run` is the command the pin is for, so its refusal of the top-level key carries the
/// same code and hint as `mur run`'s, before any SSH attempt.
#[test]
fn deploy_refuses_a_top_level_mur_version_with_a_hint_naming_deploy_mur_version() {
    let dir = tempdir().unwrap();
    let config_dir = dir.path().join(".murmur");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(
        config_dir.join("config.yaml"),
        "registry:\n  sources: []\nbeta:\n  enabled:\n    - mur-deploy\n",
    )
    .unwrap();
    let manifest_p = dir.path().join("murmur.yaml");
    fs::write(
        &manifest_p,
        "name: my-agent\nversion: 0.1.0\nmur_version: \"0.4.5\"\n",
    )
    .unwrap();

    let out = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", dir.path())
        .args([
            "deploy",
            "run",
            "--host",
            "192.0.2.1", // TEST-NET; never reached because the manifest is refused first
            "--manifest",
            manifest_p.to_str().unwrap(),
        ])
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("error[E-MAN-003]"), "{stderr}");
    assert!(
        stderr.contains("'mur_version' is not a top-level key"),
        "{stderr}"
    );
    assert!(
        stderr
            .lines()
            .any(|line| line.contains("hint:") && line.contains("deploy.mur_version")),
        "{stderr}"
    );
    assert!(!stderr.contains("SSH"), "{stderr}");
}

// ─── manifest-referenced file upload ─────────────────────────────────────────

#[test]
fn missing_system_prompt_file_fails_before_ssh_attempt() {
    let dir = tempdir().unwrap();

    // Write config with no sources so artifact staging is a no-op (fast fail path).
    // Also enable mur-deploy so the binary accepts the deploy subcommand.
    let config_dir = dir.path().join(".murmur");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(
        config_dir.join("config.yaml"),
        "registry:\n  sources: []\nbeta:\n  enabled:\n    - mur-deploy\n",
    )
    .unwrap();

    // Manifest that references instructions.md via system_prompt_file — do NOT create the file.
    let manifest_p = dir.path().join("murmur.yaml");
    fs::write(
        &manifest_p,
        "name: my-agent\nversion: 0.1.0\n\
         artifacts:\n  - name: murmur/driver-openai\n    version: 0.1.0\n    runtime: driver\n    \
         gateway:\n      endpoint: http://localhost:8080\n      keyless: true\n\
         inference:\n  model: gpt-4\n  \
         system_prompt_file: instructions.md\n  \
         driver:\n    artifact: murmur/driver-openai\n",
    )
    .unwrap();

    let out = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", dir.path())
        .args([
            "deploy",
            "run",
            "--host",
            "192.0.2.1", // TEST-NET; never reached because file check fails first
            "--manifest",
            manifest_p.to_str().unwrap(),
        ])
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("instructions.md"),
        "error must mention the missing file, got: {stderr}"
    );
}

// ─── deployments.json schema ──────────────────────────────────────────────────

#[test]
fn deployments_json_schema_has_required_fields() {
    let dir = tempdir().unwrap();
    write_deployment(dir.path(), DEPLOYMENT_ID, "9.9.9.9");

    let arr = read_deployments(dir.path());
    let r = &arr[0];

    for field in &[
        "deployment_id",
        "provider",
        "provider_vm_id",
        "provider_key_id",
        "region",
        "ip",
        "url",
        "manifest_path",
        "started_at",
        "status",
    ] {
        assert!(
            r.get(field).is_some(),
            "deployments.json missing field: {field}"
        );
    }
}
