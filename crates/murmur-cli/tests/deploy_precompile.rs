//! `mur deploy run` compiles the WASM artifacts it uploads on the target, with the target's own
//! `mur` and under the target's environment, before it starts the capsule, so the capsule's first
//! launch loads compiled forms.
//!
//! Every deploy here goes to a [`LoopbackTarget`]: the real `mur deploy run` and the real target
//! `mur`, with `ssh` and `scp` shimmed onto a temp dir and the capsule's service run by this user's
//! systemd user manager. The capsule is the [`Deployer`]'s agent capsule.
#![cfg(feature = "beta-mur-deploy")]

use crate::common;

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use assert_cmd::Command;
use common::{
    deployer::{real_mur, Deployed, Deployer, CEILING_ENV, DRIVER, SKILL, TOOL, VERSION},
    loopback_target::{skip_without_user_manager, LoopbackTarget},
};
use tempfile::TempDir;

const RAISED_CEILING: &str = "600000000";

// ─── the target ──────────────────────────────────────────────────────────────

/// Where deploy uploads the payload of the full name `name`, relative to the target's root:
/// `.murmur/artifacts/<scope>/<name>/<version>/<name>-<version>.mur.zip`.
fn remote_payload(name: &str) -> String {
    let bare = murmur_artifact::tool_name_of(name);
    format!(".murmur/artifacts/{name}/{VERSION}/{bare}-{VERSION}.mur.zip")
}

/// The sha256 of the payload deploy uploaded for `name`.
fn uploaded_sha256(target: &LoopbackTarget, name: &str) -> String {
    let zip = target.root().join(remote_payload(name));
    murmur_artifact::sha256_hex(&fs::read(&zip).unwrap())
}

/// The `.cwasm` entries of a compiled-forms listing, by file name.
fn form_names(listing: &str) -> Vec<String> {
    listing
        .lines()
        .filter_map(|line| line.split(' ').next())
        .filter(|name| name.ends_with(".cwasm"))
        .map(str::to_string)
        .collect()
}

/// The engine key of the one form of `sha256` in `listing`.
fn engine_key(listing: &str, sha256: &str) -> String {
    let prefix = format!("{sha256}-");
    let names: Vec<String> = form_names(listing)
        .into_iter()
        .filter(|name| name.starts_with(&prefix))
        .collect();
    let [name] = &names[..] else {
        panic!("expected one form of {sha256} in:\n{listing}");
    };
    let key = name
        .strip_prefix(&prefix)
        .and_then(|rest| rest.strip_suffix(".cwasm"))
        .unwrap();
    assert!(
        key.len() == 16 && key.chars().all(|c| c.is_ascii_hexdigit()),
        "{name}"
    );
    key.to_string()
}

/// Asserts `listing` holds exactly one form and sidecar each for the tool and the driver as
/// uploaded, owner-only in an owner-only directory, and nothing for the skill.
fn assert_forms_of_tool_and_driver(target: &LoopbackTarget, listing: &str) {
    let tool = uploaded_sha256(target, TOOL);
    let driver = uploaded_sha256(target, DRIVER);
    let skill = uploaded_sha256(target, SKILL);
    let mut lines = listing.lines();
    assert_eq!(lines.next(), Some("dir 700"), "{listing}");
    let entries: Vec<(&str, &str)> = lines
        .map(|line| {
            let fields: Vec<&str> = line.split(' ').collect();
            (fields[0], fields[4])
        })
        .collect();
    assert_eq!(entries.len(), 4, "{listing}");
    for sha256 in [&tool, &driver] {
        let key = engine_key(listing, sha256);
        for name in [
            format!("{sha256}-{key}.cwasm"),
            format!("{sha256}-{key}.cwasm.sha256"),
        ] {
            assert!(
                entries.contains(&(name.as_str(), "600")),
                "{name} 600 missing from:\n{listing}"
            );
        }
    }
    assert!(!listing.contains(&skill), "{listing}");
}

/// `commands` with the target's own path `t` (in the staging directory it printed), the deploy's
/// `/root/mur-<6 hex>`, its deployment ID's `dep_<32 hex>` (in its unit's name, the unit file's
/// `Description=` and its ledger entry), its staging directory's `.mur-deploy-<10 random>` and the
/// capsule port of `url` replaced by placeholders.
fn normalised(commands: &[String], url: &str, t: &Path) -> Vec<String> {
    let t = t.display().to_string();
    let port = url.rsplit(':').next().unwrap();
    let placeholder = |text: &str, marker: &str, len: usize| {
        let mut out = String::new();
        let mut rest = text;
        while let Some(at) = rest.find(marker) {
            let (head, tail) = rest.split_at(at + marker.len());
            out.push_str(head);
            out.push_str("<id>");
            rest = &tail[tail.len().min(len)..];
        }
        out.push_str(rest);
        out
    };
    commands
        .iter()
        .map(|command| {
            let out = command.replace(&t, "<T>");
            let out = placeholder(&out, "/root/mur-", 6);
            let out = placeholder(&out, ".mur-deploy-", 10);
            let out = placeholder(&out, "/usr/local/bin/.mur-", 6);
            placeholder(&out, "dep_", 32).replace(port, "<port>")
        })
        .collect()
}

fn position(commands: &[String], what: &str, matches: impl Fn(&str) -> bool) -> usize {
    let found: Vec<usize> = commands
        .iter()
        .enumerate()
        .filter(|(_, command)| matches(command))
        .map(|(i, _)| i)
        .collect();
    let [index] = found[..] else {
        panic!("expected exactly one {what} command, found {found:?} in {commands:#?}");
    };
    index
}

/// The command that places the staged uploads, the deploy's `.env` among them.
fn is_place(command: &str) -> bool {
    command.starts_with("set -e; mkdir -p -m 0700 /root/.murmur-deploy ")
        && command.contains("mkdir -p -m 0755 /usr/local/bin; ")
        && command.contains("/.env; fi; ")
}

/// The command that writes the first unit file and starts it. `mur run --contained-launch --help`,
/// the probe sent before it, and the command that rewrites the unit file into its durable form
/// and enables it are not one.
fn is_start(command: &str) -> bool {
    command.contains("/usr/local/bin/mur run --manifest ")
        && command.contains("systemctl start mur-")
}

fn is_contained_launch_probe(command: &str) -> bool {
    command.starts_with("/usr/local/bin/mur run --contained-launch --help ")
}

fn is_precompile(command: &str) -> bool {
    command.contains("/usr/local/bin/mur precompile ")
}

/// The one `mur run --workdir` of the start script: `/root/mur-<6 hex>`.
fn remote_deploy_dir(commands: &[String]) -> String {
    let start = &commands[position(commands, "start", is_start)];
    let dir = start
        .split(" --workdir ")
        .nth(1)
        .and_then(|rest| rest.split(' ').next())
        .unwrap()
        .to_string();
    let id = dir.strip_prefix("/root/mur-").unwrap();
    assert!(
        id.len() == 6 && id.chars().all(|c| c.is_ascii_hexdigit()),
        "{dir}"
    );
    dir
}

// ─── a default deploy ────────────────────────────────────────────────────────

#[test]
fn a_deploy_compiles_on_the_target_and_the_first_launch_loads_the_forms() {
    if capsule_runtime::skip_without_egress_namespace(
        "a_deploy_compiles_on_the_target_and_the_first_launch_loads_the_forms",
    ) {
        return;
    }
    if skip_without_user_manager(
        "a_deploy_compiles_on_the_target_and_the_first_launch_loads_the_forms",
    ) {
        return;
    }
    let deployer = Deployer::new();
    let target = LoopbackTarget::new();
    let deployed = deployer.deploy(&target, &real_mur(), &[], None);

    let commands = target.commands();
    let precompile = position(&commands, "precompile", is_precompile);
    assert!(position(&commands, "place", is_place) < precompile);
    let start = position(&commands, "start", is_start);
    assert!(precompile < start);
    assert!(position(&commands, "probe", is_contained_launch_probe) < start);
    assert!(
        commands[start].contains(" --json --contained-launch'"),
        "a target mur that knows the flag is started contained: {}",
        commands[start]
    );
    let dir = remote_deploy_dir(&commands);
    let command = &commands[precompile];
    assert!(command.contains(" precompile --json "), "{command}");
    assert!(command.contains(&format!(" --workdir {dir} ")), "{command}");
    for name in [DRIVER, TOOL, SKILL] {
        let path = format!(" /root/{}", remote_payload(name));
        assert!(command.contains(&path), "{path} missing from {command}");
    }

    let before = target.compiled_before_start();
    assert_forms_of_tool_and_driver(&target, &before);

    deployer.serve_one_task(&deployed.url, 0);
    assert_eq!(
        target.compiled_listing(),
        before,
        "the launch compiled or rewrote a form instead of loading the stored one"
    );
    assert!(
        deployed.warnings("W-DEPLOY-001").is_empty(),
        "{}",
        deployed.stderr
    );
    assert!(
        deployed.warnings("W-DEPLOY-002").is_empty(),
        "{}",
        deployed.stderr
    );
    assert_eq!(
        deployed.warnings("W-DEPLOY-003").len(),
        1,
        "a manifest without lifecycle: warns once and still serves: {}",
        deployed.stderr
    );
    target.stop_capsules();
}

// ─── --no-precompile ─────────────────────────────────────────────────────────

#[test]
fn no_precompile_sends_every_command_but_the_compile() {
    if capsule_runtime::skip_without_egress_namespace(
        "no_precompile_sends_every_command_but_the_compile",
    ) {
        return;
    }
    if skip_without_user_manager("no_precompile_sends_every_command_but_the_compile") {
        return;
    }
    let deployer = Deployer::new();

    let compiled = LoopbackTarget::new();
    let compiled_url = deployer.deploy(&compiled, &real_mur(), &[], None).url;
    compiled.stop_capsules();
    deployer.forget_records();

    let target = LoopbackTarget::new();
    let deployed = deployer.deploy(&target, &real_mur(), &["--no-precompile"], None);

    let mut expected = compiled.commands();
    expected.remove(position(&expected, "precompile", is_precompile));
    assert_eq!(
        normalised(&target.commands(), &deployed.url, target.path()),
        normalised(&expected, &compiled_url, compiled.path())
    );
    assert_eq!(target.compiled_before_start(), "absent\n");

    deployer.serve_one_task(&deployed.url, 0);
    assert_forms_of_tool_and_driver(&target, &target.compiled_listing());
    assert!(
        deployed.warnings("W-DEPLOY-001").is_empty(),
        "{}",
        deployed.stderr
    );
    assert!(
        deployed.warnings("W-DEPLOY-002").is_empty(),
        "{}",
        deployed.stderr
    );
    target.stop_capsules();

    let help = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", deployer.home.path())
        .args(["deploy", "run", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("--no-precompile"));
}

// ─── the decompression ceiling ───────────────────────────────────────────────

/// Deploys under the given ceilings, serves one task, and returns the deploy and the listing the
/// capsule started with, having checked the launch loaded every form in it. Each call deploys to a
/// fresh target, so the records of earlier calls are forgotten first.
fn deploy_under_ceilings(
    deployer: &Deployer,
    target: &LoopbackTarget,
    deployer_ceiling: Option<&str>,
    target_ceiling: Option<&str>,
) -> (Deployed, String) {
    let env = target_ceiling.map(|ceiling| format!("{CEILING_ENV}={ceiling}"));
    let extra: Vec<&str> = match &env {
        Some(env) => vec!["--env", env],
        None => Vec::new(),
    };
    deployer.forget_records();
    let deployed = deployer.deploy(target, &real_mur(), &extra, deployer_ceiling);
    let before = target.compiled_before_start();
    assert_forms_of_tool_and_driver(target, &before);
    deployer.serve_one_task(&deployed.url, 0);
    assert_eq!(target.compiled_listing(), before);
    target.stop_capsules();
    (deployed, before)
}

#[test]
fn a_ceiling_set_only_for_the_target_warns_and_the_launch_is_warm() {
    if capsule_runtime::skip_without_egress_namespace(
        "a_ceiling_set_only_for_the_target_warns_and_the_launch_is_warm",
    ) {
        return;
    }
    if skip_without_user_manager("a_ceiling_set_only_for_the_target_warns_and_the_launch_is_warm") {
        return;
    }
    let deployer = Deployer::new();
    let target = LoopbackTarget::new();
    let (deployed, listing) = deploy_under_ceilings(&deployer, &target, None, Some(RAISED_CEILING));
    assert_eq!(
        deployed.warnings("W-DEPLOY-002"),
        [
            "warning[W-DEPLOY-002]: the artifact decompression ceiling is 524288000 bytes on this \
          machine and 600000000 bytes on the target; the capsule runs, warm, under the target's \
          value. To align them, pass --env MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES=524288000"
        ],
        "{}",
        deployed.stderr
    );
    assert!(deployed.warnings("W-DEPLOY-001").is_empty());

    let default = LoopbackTarget::new();
    let (_, default_listing) = deploy_under_ceilings(&deployer, &default, None, None);
    let tool = uploaded_sha256(&target, TOOL);
    assert_ne!(
        engine_key(&listing, &tool),
        engine_key(&default_listing, &tool),
        "a raised ceiling keys its own forms"
    );
}

#[test]
fn a_ceiling_set_only_on_this_machine_warns_and_the_launch_is_warm() {
    if capsule_runtime::skip_without_egress_namespace(
        "a_ceiling_set_only_on_this_machine_warns_and_the_launch_is_warm",
    ) {
        return;
    }
    if skip_without_user_manager("a_ceiling_set_only_on_this_machine_warns_and_the_launch_is_warm")
    {
        return;
    }
    let deployer = Deployer::new();
    let target = LoopbackTarget::new();
    let (deployed, _) = deploy_under_ceilings(&deployer, &target, Some(RAISED_CEILING), None);
    assert_eq!(
        deployed.warnings("W-DEPLOY-002"),
        [
            "warning[W-DEPLOY-002]: the artifact decompression ceiling is 600000000 bytes on this \
          machine and 524288000 bytes on the target; the capsule runs, warm, under the target's \
          value. To align them, pass --env MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES=600000000"
        ],
        "{}",
        deployed.stderr
    );
}

#[test]
fn an_aligned_ceiling_warns_nothing_and_the_launch_is_warm() {
    if capsule_runtime::skip_without_egress_namespace(
        "an_aligned_ceiling_warns_nothing_and_the_launch_is_warm",
    ) {
        return;
    }
    if skip_without_user_manager("an_aligned_ceiling_warns_nothing_and_the_launch_is_warm") {
        return;
    }
    let deployer = Deployer::new();
    let target = LoopbackTarget::new();
    let (deployed, _) = deploy_under_ceilings(
        &deployer,
        &target,
        Some(RAISED_CEILING),
        Some(RAISED_CEILING),
    );
    assert!(
        deployed.warnings("W-DEPLOY-001").is_empty(),
        "{}",
        deployed.stderr
    );
    assert!(
        deployed.warnings("W-DEPLOY-002").is_empty(),
        "{}",
        deployed.stderr
    );
}

// ─── a target mur without precompile ─────────────────────────────────────────

#[test]
fn a_target_mur_without_precompile_warns_and_the_capsule_still_serves() {
    if capsule_runtime::skip_without_egress_namespace(
        "a_target_mur_without_precompile_warns_and_the_capsule_still_serves",
    ) {
        return;
    }
    if skip_without_user_manager(
        "a_target_mur_without_precompile_warns_and_the_capsule_still_serves",
    ) {
        return;
    }
    let deployer = Deployer::new();
    let scripts = TempDir::new().unwrap();
    let old_mur = scripts.path().join("mur");
    fs::write(
        &old_mur,
        format!(
            "#!/bin/sh\nif [ \"$1\" = precompile ]; then\n  \
             printf \"error: unrecognized subcommand 'precompile'\\n\\nUsage: mur <COMMAND>\\n\\n\
             For more information, try '--help'.\\n\" >&2\n  exit 2\nfi\nexec '{}' \"$@\"\n",
            real_mur().display()
        ),
    )
    .unwrap();
    fs::set_permissions(&old_mur, fs::Permissions::from_mode(0o755)).unwrap();

    let target = LoopbackTarget::new();
    let deployed = deployer.deploy(&target, &old_mur, &[], None);
    assert_eq!(
        deployed.warnings("W-DEPLOY-001"),
        [
            "warning[W-DEPLOY-001]: the target did not precompile (error: unrecognized subcommand \
          'precompile'); the capsule compiles its artifacts on its first launch"
        ],
        "{}",
        deployed.stderr
    );
    assert!(deployed.warnings("W-DEPLOY-002").is_empty());
    assert_eq!(target.compiled_before_start(), "absent\n");

    deployer.serve_one_task(&deployed.url, 0);
    assert_forms_of_tool_and_driver(&target, &target.compiled_listing());
    target.stop_capsules();
}

/// A target `mur` from before `--contained-launch` rejects it as clap does. `mur deploy` asks
/// first, so the start script leaves the flag out and the capsule still starts and serves.
#[test]
fn a_target_mur_without_contained_launch_still_starts_the_capsule() {
    if capsule_runtime::skip_without_egress_namespace(
        "a_target_mur_without_contained_launch_still_starts_the_capsule",
    ) {
        return;
    }
    if skip_without_user_manager("a_target_mur_without_contained_launch_still_starts_the_capsule") {
        return;
    }
    let deployer = Deployer::new();
    let scripts = TempDir::new().unwrap();
    let old_mur = scripts.path().join("mur");
    fs::write(
        &old_mur,
        format!(
            "#!/bin/sh\nfor arg in \"$@\"; do\n  if [ \"$arg\" = --contained-launch ]; then\n    \
             printf \"error: unexpected argument '--contained-launch' found\\n\" >&2\n    \
             exit 2\n  fi\ndone\nexec '{}' \"$@\"\n",
            real_mur().display()
        ),
    )
    .unwrap();
    fs::set_permissions(&old_mur, fs::Permissions::from_mode(0o755)).unwrap();

    let target = LoopbackTarget::new();
    let deployed = deployer.deploy(&target, &old_mur, &[], None);
    let commands = target.commands();
    let start = position(&commands, "start", is_start);
    assert!(position(&commands, "probe", is_contained_launch_probe) < start);
    assert!(
        !commands[start].contains("--contained-launch"),
        "{}",
        commands[start]
    );

    deployer.serve_one_task(&deployed.url, 0);
    target.stop_capsules();
}

/// `ssh` fails on the probe alone, as a dropped connection would. The deploy stops there with
/// `E-DEPLOY-003` and never sends the start script: a target `mur` whose answer is unknown might
/// know the flag, and starting it without `--contained-launch` would let the target's global
/// config run the capsule unconfined.
#[test]
fn a_probe_ssh_cannot_deliver_stops_the_deploy_before_the_start() {
    let deployer = Deployer::new();
    let target = LoopbackTarget::new();
    let wrapper = TempDir::new().unwrap();
    let ssh = wrapper.path().join("ssh");
    fs::write(
        &ssh,
        format!(
            "#!/bin/sh\ncase \"$*\" in\n  *'mur run --contained-launch --help'*)\n    \
             echo 'Connection to 127.0.0.1 closed by remote host.' >&2\n    exit 255 ;;\n\
             esac\nexec '{}' \"$@\"\n",
            target.path().join("shim/ssh").display()
        ),
    )
    .unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();

    let path_env = format!("{}:{}", wrapper.path().display(), target.path_env());
    let output = deployer
        .deploy_command(&path_env, &real_mur(), &[])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("E-DEPLOY-003"), "{stderr}");
    let commands = target.commands();
    assert!(
        commands.iter().any(|command| is_precompile(command)),
        "the deploy reached the step before the probe: {commands:#?}"
    );
    assert!(
        !commands.iter().any(|command| is_start(command)),
        "{commands:#?}"
    );
}

// ─── measured, run by hand ───────────────────────────────────────────────────

struct Sample {
    first_launch: Duration,
    warm_launch: Duration,
    precompile: Option<Duration>,
    deploy_wall: Duration,
}

fn ns(from: u128, to: u128) -> Duration {
    Duration::from_nanos(u64::try_from(to.saturating_sub(from)).unwrap())
}

/// One fresh target: deploy, first launch to the first upstream request; then the capsule is
/// stopped, the logged start script is run again through the shim, and the same measurement is
/// the warm launch.
fn measure(deployer: &Deployer, mur: &Path, no_precompile: bool) -> Sample {
    let target = LoopbackTarget::new();
    let extra: &[&str] = if no_precompile {
        &["--no-precompile"]
    } else {
        &[]
    };
    let seen = deployer.arrivals().len();
    let deployed = deployer.deploy(&target, mur, extra, None);
    let first_arrival = deployer.serve_one_task(&deployed.url, seen);
    let first_launch = ns(target.start_times()[0], first_arrival);
    target.stop_capsules();

    let start = target
        .commands()
        .into_iter()
        .find(|command| is_start(command))
        .unwrap();
    // The unit writes its stdout without truncating it: the warm start's line must be the first.
    let stdout = target
        .root()
        .join(remote_deploy_dir(&target.commands()).trim_start_matches("/root/"))
        .join("capsule.stdout");
    fs::remove_file(&stdout).unwrap();
    let output = target.ssh(&start);
    assert!(output.status.success(), "{output:?}");
    let deadline = Instant::now() + Duration::from_secs(120);
    let line = loop {
        let text = fs::read_to_string(&stdout).unwrap_or_default();
        if let Some((line, _)) = text.split_once('\n') {
            break line.to_string();
        }
        assert!(Instant::now() < deadline, "the warm start printed no line");
        std::thread::sleep(Duration::from_millis(5));
    };
    let ready: serde_json::Value =
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("warm start printed {line:?}: {e}"));
    let port = ready["url"].as_str().unwrap().rsplit(':').next().unwrap();
    let warm_arrival = deployer.serve_one_task(&format!("http://127.0.0.1:{port}"), seen + 1);
    let warm_launch = ns(target.start_times()[1], warm_arrival);
    target.stop_capsules();

    Sample {
        first_launch,
        warm_launch,
        precompile: target
            .precompile_times()
            .first()
            .map(|&(from, to)| ns(from, to)),
        deploy_wall: deployed.wall,
    }
}

fn median(mut values: Vec<Duration>) -> Duration {
    values.sort();
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]) / 2
    }
}

/// The 1, 5 and 15 minute load averages.
fn load_average() -> String {
    fs::read_to_string("/proc/loadavg")
        .unwrap_or_default()
        .split(' ')
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
}

fn host_line(path: &str, key: &str) -> String {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .find(|line| line.starts_with(key))
        .and_then(|line| line.split_once(':'))
        .map(|(_, value)| value.trim().to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

/// The first-launch and warm-launch times of five fresh targets per arm, alternating the default
/// deploy and `--no-precompile`. `MURMUR_BENCH_TARGET_MUR` names the target `mur` to measure (a
/// release build, for figures a user would see); the test's own debug `mur` otherwise.
#[test]
#[ignore = "measurement, run by hand with --ignored --nocapture"]
fn measured_first_launch_after_a_deploy() {
    if capsule_runtime::skip_without_egress_namespace("measured_first_launch_after_a_deploy") {
        return;
    }
    if skip_without_user_manager("measured_first_launch_after_a_deploy") {
        return;
    }
    const TARGETS_PER_ARM: usize = 5;
    let mur = std::env::var_os("MURMUR_BENCH_TARGET_MUR")
        .map(PathBuf::from)
        .unwrap_or_else(real_mur);
    let deployer = Deployer::new();
    let load_before = load_average();
    let mut default = Vec::new();
    let mut skipped = Vec::new();
    for _ in 0..TARGETS_PER_ARM {
        default.push(measure(&deployer, &mur, false));
        skipped.push(measure(&deployer, &mur, true));
    }

    let ms = |d: Duration| format!("{:.0} ms", d.as_secs_f64() * 1000.0);
    println!("target mur: {}", mur.display());
    println!(
        "host: {} · {} logical CPUs · load average before {load_before}",
        host_line("/proc/cpuinfo", "model name"),
        std::thread::available_parallelism().map_or(0, |n| n.get()),
    );
    println!("| arm | target | first launch | warm launch | precompile step | deploy wall time |");
    println!("|---|---|---|---|---|---|");
    for (arm, samples) in [("default", &default), ("--no-precompile", &skipped)] {
        for (i, sample) in samples.iter().enumerate() {
            println!(
                "| {arm} | {} | {} | {} | {} | {} |",
                i + 1,
                ms(sample.first_launch),
                ms(sample.warm_launch),
                sample.precompile.map_or("—".to_string(), ms),
                ms(sample.deploy_wall)
            );
        }
    }
    let first_default = median(default.iter().map(|s| s.first_launch).collect());
    let first_skipped = median(skipped.iter().map(|s| s.first_launch).collect());
    let warm = median(
        default
            .iter()
            .chain(&skipped)
            .map(|s| s.warm_launch)
            .collect(),
    );
    let precompile = median(default.iter().filter_map(|s| s.precompile).collect());
    let wall_default = median(default.iter().map(|s| s.deploy_wall).collect());
    let wall_skipped = median(skipped.iter().map(|s| s.deploy_wall).collect());
    let ratio_default = first_default.as_secs_f64() / warm.as_secs_f64();
    let ratio_skipped = first_skipped.as_secs_f64() / warm.as_secs_f64();
    println!("median first launch, default: {}", ms(first_default));
    println!(
        "median first launch, --no-precompile: {}",
        ms(first_skipped)
    );
    println!("median warm launch: {}", ms(warm));
    println!("median precompile step (default): {}", ms(precompile));
    println!(
        "median deploy wall time: default {}, --no-precompile {}",
        ms(wall_default),
        ms(wall_skipped)
    );
    println!("first(default) / warm = {ratio_default:.2} (pass ≤ 1.25)");
    println!("first(--no-precompile) / warm = {ratio_skipped:.2} (pass ≥ 2)");
    println!("load average after: {}", load_average());
    assert!(
        ratio_default <= 1.25,
        "first(default)/warm = {ratio_default:.2}"
    );
    assert!(
        ratio_skipped >= 2.0,
        "first(--no-precompile)/warm = {ratio_skipped:.2}"
    );
}
