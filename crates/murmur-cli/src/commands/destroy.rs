//! `mur destroy`: takes a deployment down on its host, then forgets it.
//!
//! For a `manual` deployment one SSH command runs [`build_teardown_script`] on the host: it stops
//! the capsule's service and removes its unit file, deletes the DNAT rule deploy added for its
//! port, deletes the `ufw` rule, and removes the deployment's directory and its state directory.
//! Nothing of it comes back at the next boot. Shared state stays: `/usr/local/bin/mur`,
//! `/root/.murmur/` and the host-wide `route_localnet` sysctl, which other deployments may need.
//! Only when every step changed its thing or found it already gone is the record removed.

use std::path::Path;

use crate::error::{CliError, E_IO_003};

use super::deploy::{
    deploy_unit_name, dnat_rule, remote_deploy_dir, remote_state_dir, shell_quote, ssh_exec_output,
    unit_file_path, without_ssh_noise, Elevation, STDERR_LINE_CHARS,
};
use super::deploy_state::{
    deploy_keys_dir, deploy_staging_dir, find_deployment, record_port, remove_deployment,
    DeploymentRecord,
};

/// Destroy could not take everything of a deployment down: a teardown step failed on the host, the
/// host could not be reached, or the deployment belongs to a provider this `mur` has no client
/// for. The record is kept unless `--forget` was given.
pub(crate) const E_DEPLOY_013: &str = "E-DEPLOY-013";

/// The most copies of one port's DNAT rule the teardown deletes; a host can hold several, and past
/// this many the rule is reported as not removed.
pub(crate) const MAX_FORWARD_DELETES: u32 = 16;

/// One step of [`build_teardown_script`], in the order it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TeardownStep {
    /// Stop `mur-<deployment id>.service`, disable it and remove its unit file.
    Service,
    /// Delete every copy of the DNAT rule for the deployment's port.
    Forward,
    /// `ufw delete allow <port>/tcp`, when `ufw` is installed.
    Ufw,
    /// Remove the deployment's directory on the host, which holds its `.env`, and its state
    /// directory, which holds its door key.
    Files,
}

impl TeardownStep {
    const ALL: [TeardownStep; 4] = [
        TeardownStep::Service,
        TeardownStep::Forward,
        TeardownStep::Ufw,
        TeardownStep::Files,
    ];

    /// The key that heads the step's `<key>=<status>` line in the script's output.
    fn key(self) -> &'static str {
        match self {
            TeardownStep::Service => "service",
            TeardownStep::Forward => "forward",
            TeardownStep::Ufw => "ufw",
            TeardownStep::Files => "files",
        }
    }
}

/// How one [`TeardownStep`] went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The step changed the host: the service stopped, `n` forwarding rules deleted (`n` is 1 for
    /// every other step).
    Changed(u32),
    /// There was nothing to change: the service was not running and had no unit file, no rule, no
    /// directory.
    Absent,
    /// The service was not running, and its unit file was disabled and removed: an ended or
    /// crash-looped capsule. Only the service step reports it.
    Removed,
    /// `ufw` is not installed on the host. Never printed.
    NotInstalled,
    /// The step could not change its thing; the reason, as the host said it.
    Failed(String),
}

/// What [`build_teardown_script`] did on the host, step by step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Teardown {
    pub service: Outcome,
    pub forward: Outcome,
    pub ufw: Outcome,
    pub files: Outcome,
}

impl Teardown {
    /// Every step failed with `reason`: the script never ran.
    pub(crate) fn all_failed(reason: &str) -> Self {
        let failed = || Outcome::Failed(reason.to_string());
        Teardown {
            service: failed(),
            forward: failed(),
            ufw: failed(),
            files: failed(),
        }
    }

    fn steps(&self) -> [(TeardownStep, &Outcome); 4] {
        [
            (TeardownStep::Service, &self.service),
            (TeardownStep::Forward, &self.forward),
            (TeardownStep::Ufw, &self.ufw),
            (TeardownStep::Files, &self.files),
        ]
    }

    fn outcome_mut(&mut self, step: TeardownStep) -> &mut Outcome {
        match step {
            TeardownStep::Service => &mut self.service,
            TeardownStep::Forward => &mut self.forward,
            TeardownStep::Ufw => &mut self.ufw,
            TeardownStep::Files => &mut self.files,
        }
    }

    /// The reason every step failed with, when they all failed with the same one: the script
    /// never ran.
    pub(crate) fn never_ran(&self) -> Option<&str> {
        let failures = self.failures();
        let (_, first) = *failures.first()?;
        (failures.len() == TeardownStep::ALL.len()
            && failures.iter().all(|(_, reason)| *reason == first))
        .then_some(first)
    }

    /// Each step that failed, with its reason, in order.
    pub(crate) fn failures(&self) -> Vec<(TeardownStep, &str)> {
        self.steps()
            .into_iter()
            .filter_map(|(step, outcome)| match outcome {
                Outcome::Failed(reason) => Some((step, reason.as_str())),
                _ => None,
            })
            .collect()
    }
}

/// The teardown's service step for `unit`, a script run as root that prints one `service=` line
/// and always exits 0.
///
/// 1. When `unit`'s `ActiveState` is `active`, `activating`, `reloading` or `deactivating`,
///    `systemctl stop` it; `systemctl show` itself failing is `failed <text>`, since the state is
///    unknown, and so is a failed stop.
/// 2. Unless step 1 failed, when the unit file ([`unit_file_path`]) exists: `systemctl disable`,
///    remove the file, `systemctl daemon-reload`.
/// 3. `systemctl reset-failed`, silenced, so no failed leftover stays listed.
///
/// The status: `stopped` (it was running), `removed` (not running, unit file removed), `absent`
/// (neither: also every deployment whose unit was transient), or `failed <text>`.
fn build_service_step(unit: &str) -> String {
    format!(
        "one() {{ printf '%s' \"$1\" | tr '\\n' ' '; }}; u={}; uf={}; \
         if st=$(systemctl show -p ActiveState --value \"$u\" 2>/dev/null); then \
         case \"$st\" in active|activating|reloading|deactivating) \
         if out=$(systemctl stop \"$u\" 2>&1); then ss=stopped; \
         else ss=\"failed $(one \"$out\")\"; fi ;; \
         *) ss=absent ;; esac; \
         else out=$(systemctl show -p ActiveState --value \"$u\" 2>&1); \
         ss=\"failed $(one \"${{out:-systemctl show exited non-zero}}\")\"; fi; \
         case \"$ss\" in failed*) ;; *) \
         if [ -e \"$uf\" ] || [ -L \"$uf\" ]; then \
         if out=$(systemctl disable \"$u\" 2>&1) && out=$(rm -f \"$uf\" 2>&1); then \
         if [ \"$ss\" = absent ]; then ss=removed; fi; systemctl daemon-reload >/dev/null 2>&1; \
         else ss=\"failed $(one \"$out\")\"; fi; fi ;; esac; \
         echo \"service=$ss\"; systemctl reset-failed \"$u\" >/dev/null 2>&1; ",
        shell_quote(unit),
        shell_quote(&unit_file_path(unit)),
    )
}

/// The script, run as root on the host, that takes down the deployment whose service is `unit`,
/// whose door is on `port`, whose files are in `dir` and whose door key and markers are in
/// `state_dir`. It always exits 0 and prints one `<key>=<status>` line per step, each on one line,
/// in this order:
///
/// 1. `service=`: [`build_service_step`].
/// 2. `forward=`: while `iptables -C` finds the DNAT rule, `-D` it, at most
///    [`MAX_FORWARD_DELETES`] times → `removed <n>`, `absent`, or `failed <text>` (a `-D` failed,
///    the rule still checks present after the bound, or `-C` exited with anything but 0 or 1:
///    only 1 means the rule is missing, a lock or permission error exits 4). No `iptables` →
///    `absent`.
/// 3. `ufw=`: `ufw delete allow <port>/tcp` → `removed`, `absent` (ufw's `Could not delete
///    non-existent rule`), or `failed <text>`; no `ufw` on the `PATH` → `none`.
/// 4. `files=`: removes `dir` and `state_dir` recursively → `removed` when either was there,
///    `absent` when neither was, or `failed <path>: <text>` for each that could not be removed.
///
/// Without a `port` the forward and ufw steps are left out. Read by [`read_teardown_script`].
pub(crate) fn build_teardown_script(
    unit: &str,
    port: Option<u16>,
    dir: &str,
    state_dir: &str,
) -> String {
    let mut script = build_service_step(unit);
    if let Some(port) = port {
        let rule = dnat_rule(port);
        script.push_str(&format!(
            "if command -v iptables >/dev/null 2>&1; then n=0; f=; \
             while :; do \
             if out=$(iptables -t nat -C PREROUTING {rule} 2>&1); then s=0; else s=$?; fi; \
             [ \"$s\" = 1 ] && break; \
             if [ \"$s\" != 0 ]; then f=\"${{out:-iptables -C exited $s}}\"; break; fi; \
             if [ \"$n\" -ge {MAX_FORWARD_DELETES} ]; then \
             f=\"the rule was still present after {MAX_FORWARD_DELETES} deletions\"; break; fi; \
             if out=$(iptables -t nat -D PREROUTING {rule} 2>&1); then n=$((n+1)); \
             else f=\"${{out:-iptables -D exited non-zero}}\"; break; fi; done; \
             if [ -n \"$f\" ]; then echo \"forward=failed $(one \"$f\")\"; \
             elif [ \"$n\" -gt 0 ]; then echo \"forward=removed $n\"; \
             else echo forward=absent; fi; \
             else echo forward=absent; fi; \
             if command -v ufw >/dev/null 2>&1; then \
             if out=$(ufw delete allow {port}/tcp 2>&1); then s=0; else s=$?; fi; \
             case \"$out\" in *\"Could not delete non-existent rule\"*) echo ufw=absent ;; \
             *) if [ \"$s\" = 0 ]; then echo ufw=removed; \
             else echo \"ufw=failed $(one \"$out\")\"; fi ;; esac; \
             else echo ufw=none; fi; "
        ));
    }
    script.push_str(&format!(
        "fr=; ff=; for p in {} {}; do \
         if [ -e \"$p\" ] || [ -L \"$p\" ]; then \
         if out=$(rm -rf \"$p\" 2>&1); then fr=1; \
         else ff=\"${{ff:+$ff; }}$p: $(one \"$out\")\"; fi; fi; done; \
         if [ -n \"$ff\" ]; then echo \"files=failed $ff\"; \
         elif [ -n \"$fr\" ]; then echo files=removed; else echo files=absent; fi; exit 0",
        shell_quote(dir),
        shell_quote(state_dir),
    ));
    script
}

/// `text` cut at a character boundary to [`STDERR_LINE_CHARS`] characters.
pub(crate) fn clip(text: &str) -> String {
    text.chars().take(STDERR_LINE_CHARS).collect()
}

/// The [`Teardown`] [`build_teardown_script`] printed. A step whose line is missing or whose
/// status is not one the script prints failed, quoting what came back in its place: stdout, then
/// `stderr` (where a refusing `sudo` speaks).
pub(crate) fn read_teardown_script(stdout: &str, stderr: &str) -> Teardown {
    let mut teardown = Teardown::all_failed("");
    for step in TeardownStep::ALL {
        let key = step.key();
        let line = stdout
            .lines()
            .map(str::trim)
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('='));
        let outcome = match line {
            Some(status) => read_status(step, status),
            None => Outcome::Failed(missing_line(key, stdout, stderr)),
        };
        *teardown.outcome_mut(step) = outcome;
    }
    teardown
}

/// One step's [`Outcome`] from the status after its `<key>=`.
fn read_status(step: TeardownStep, status: &str) -> Outcome {
    if status == "failed" || status.starts_with("failed ") {
        let reason = status["failed".len()..].trim();
        return Outcome::Failed(if reason.is_empty() {
            "(no output)".to_string()
        } else {
            clip(reason)
        });
    }
    match (step, status) {
        (TeardownStep::Service, "stopped") => Outcome::Changed(1),
        (TeardownStep::Service, "removed") => Outcome::Removed,
        (TeardownStep::Ufw | TeardownStep::Files, "removed") => Outcome::Changed(1),
        (TeardownStep::Ufw, "none") => Outcome::NotInstalled,
        (_, "absent") => Outcome::Absent,
        (TeardownStep::Forward, status) => match status
            .strip_prefix("removed ")
            .and_then(|n| n.trim().parse::<u32>().ok())
        {
            Some(n) if n > 0 => Outcome::Changed(n),
            _ => unreadable(step, status),
        },
        (step, status) => unreadable(step, status),
    }
}

fn unreadable(step: TeardownStep, status: &str) -> Outcome {
    Outcome::Failed(clip(&format!("unreadable answer: {}={status}", step.key())))
}

/// The reason of a step whose line the script's output does not hold.
fn missing_line(key: &str, stdout: &str, stderr: &str) -> String {
    let printed: Vec<&str> = stdout
        .lines()
        .chain(stderr.lines())
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if printed.is_empty() {
        format!("no {key} line; the host printed nothing")
    } else {
        clip(&format!(
            "no {key} line; the host printed: {}",
            printed.join(" | ")
        ))
    }
}

/// The last line `ssh` printed on stderr, without its known-hosts notice.
pub(crate) fn last_ssh_error(stderr: &str) -> String {
    without_ssh_noise(stderr)
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(clip)
        .unwrap_or_else(|| "(ssh printed no error)".to_string())
}

/// How root commands run for the login `user`: as given for `root`, through `sudo -n` for any
/// other user, which deploy only accepted with passwordless `sudo`.
fn elevation_for(user: &str) -> Elevation {
    if user == "root" {
        Elevation::None
    } else {
        Elevation::Sudo
    }
}

/// Runs [`build_teardown_script`] for the `manual` deployment `record` on its host in one SSH
/// command, logging in as `user` with `key` (the agent and default keys when `None`). An SSH
/// failure (exit 255) fails every step with the host unreachable; a URL with no port fails the
/// forward and ufw steps without sending them. `Err` only when `ssh` cannot be started.
pub(crate) fn tear_down(
    record: &DeploymentRecord,
    user: &str,
    key: Option<&str>,
) -> Result<Teardown, CliError> {
    let port = record_port(record);
    let script = build_teardown_script(
        &deploy_unit_name(&record.deployment_id),
        port,
        &remote_deploy_dir(&record.deployment_id),
        &remote_state_dir(&record.deployment_id),
    );
    let output = ssh_exec_output(&record.ip, key, user, &elevation_for(user).apply(&script))?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.code() == Some(255) {
        return Ok(Teardown::all_failed(&format!(
            "host unreachable: ssh to {user}@{} failed: {}",
            record.ip,
            last_ssh_error(&stderr)
        )));
    }
    let mut teardown = read_teardown_script(&String::from_utf8_lossy(&output.stdout), &stderr);
    if port.is_none() {
        let reason = format!("the record's URL {} names no port", record.url);
        teardown.forward = Outcome::Failed(reason.clone());
        teardown.ufw = Outcome::Failed(reason);
    }
    Ok(teardown)
}

/// The line per changed thing and per thing already gone, for `record` after `teardown`, in step
/// order. Failed steps and a missing `ufw` print nothing here.
pub(crate) fn teardown_lines(record: &DeploymentRecord, teardown: &Teardown) -> Vec<String> {
    let unit = deploy_unit_name(&record.deployment_id);
    let dir = remote_deploy_dir(&record.deployment_id);
    let state = remote_state_dir(&record.deployment_id);
    let host = &record.ip;
    let port = record_port(record).map_or_else(|| "?".to_string(), |p| p.to_string());
    teardown
        .steps()
        .into_iter()
        .filter_map(|(step, outcome)| {
            let line = match (step, outcome) {
                (_, Outcome::Failed(_) | Outcome::NotInstalled) => return None,
                (TeardownStep::Service, Outcome::Changed(_)) => format!("stopped {unit} on {host}"),
                (_, Outcome::Removed) => format!("removed the stopped service {unit} on {host}"),
                (TeardownStep::Service, Outcome::Absent) => {
                    format!("{unit} was not running on {host}")
                }
                (TeardownStep::Forward, Outcome::Changed(n)) => format!(
                    "removed {n} port forwarding rule{} for port {port}",
                    if *n == 1 { "" } else { "s" }
                ),
                (TeardownStep::Forward, Outcome::Absent) => {
                    format!("no port forwarding for port {port}")
                }
                (TeardownStep::Ufw, Outcome::Changed(_)) => {
                    format!("removed the ufw rule allowing {port}/tcp")
                }
                (TeardownStep::Ufw, Outcome::Absent) => format!("no ufw rule allowing {port}/tcp"),
                (TeardownStep::Files, Outcome::Changed(_)) => format!(
                    "removed {dir} and {state} on {host} (the deployment's files, .env and door \
                     key)"
                ),
                (TeardownStep::Files, Outcome::Absent) => {
                    format!("{dir} and {state} on {host} were already gone")
                }
            };
            Some(line)
        })
        .collect()
}

/// What could not be changed, one line per failed step, or one line when every step failed for
/// the same reason (the script never ran).
fn failure_lines(record: &DeploymentRecord, teardown: &Teardown) -> Vec<String> {
    if let Some(reason) = teardown.never_ran() {
        return vec![format!("nothing was changed on {}: {reason}", record.ip)];
    }
    let port = record_port(record).map_or_else(|| "?".to_string(), |p| p.to_string());
    teardown
        .failures()
        .into_iter()
        .map(|(step, reason)| {
            let what = match step {
                TeardownStep::Service => deploy_unit_name(&record.deployment_id),
                TeardownStep::Forward => format!("the port forwarding for port {port}"),
                TeardownStep::Ufw => format!("the ufw rule allowing {port}/tcp"),
                TeardownStep::Files => format!(
                    "{} and {}",
                    remote_deploy_dir(&record.deployment_id),
                    remote_state_dir(&record.deployment_id)
                ),
            };
            format!("could not remove {what}: {reason}")
        })
        .collect()
}

/// The `E-DEPLOY-013` of a teardown of `record` that left something on its host.
pub(crate) fn teardown_failure_error(record: &DeploymentRecord, teardown: &Teardown) -> CliError {
    let id = &record.deployment_id;
    let mut message = format!("could not tear down deployment {id} on {}:", record.ip);
    for line in failure_lines(record, teardown) {
        message.push_str("\n  ");
        message.push_str(&line);
    }
    message.push_str(&format!(
        "\n  the record was kept: fix the cause and run `mur destroy {id}` again, or \
         `mur destroy {id} --forget` to remove the record without cleaning the host"
    ));
    CliError::new(E_DEPLOY_013, message)
}

/// The `E-DEPLOY-013` of a deployment whose provider is not `manual`: no client exists for it.
pub(crate) fn provider_error(record: &DeploymentRecord) -> CliError {
    let id = &record.deployment_id;
    let provider = &record.provider;
    CliError::new(
        E_DEPLOY_013,
        format!(
            "deployment {id} runs on {provider} VM {vm}, and this mur has no {provider} client, \
             so the VM was not terminated and nothing was sent to it\n  delete VM {vm} in \
             {provider}'s console\n  the record was kept; `mur destroy {id} --forget` removes it",
            vm = record.provider_vm_id
        ),
    )
}

/// Removes `deployment_id`'s record, then its key and staging directories on this machine.
pub(crate) fn forget_deployment(deployment_id: &str) -> Result<(), CliError> {
    remove_deployment(deployment_id)?;
    if let Ok(key_dir) = deploy_keys_dir(deployment_id) {
        let _ = std::fs::remove_dir_all(key_dir);
    }
    if let Ok(staging_dir) = deploy_staging_dir(deployment_id) {
        let _ = std::fs::remove_dir_all(staging_dir);
    }
    Ok(())
}

/// `mur destroy <id or prefix>`. The record is looked up first, so an unknown or ambiguous id
/// fails before anything is sent. A `manual` deployment is torn down on its host as `ssh_user`
/// (else the record's login) with `ssh_key` (else the record's key, else the agent and default
/// keys); its record goes only when nothing failed, or with `forget`. A provider deployment is
/// refused with `E-DEPLOY-013`, sending nothing, unless `forget`.
pub(crate) fn run_destroy(
    id_or_prefix: &str,
    ssh_user: Option<&str>,
    ssh_key: Option<&Path>,
    forget: bool,
) -> Result<(), CliError> {
    let record = find_deployment(id_or_prefix)?.ok_or_else(|| {
        CliError::new(
            E_IO_003,
            format!("no deployment found with id '{id_or_prefix}'; check `mur deploy ls`"),
        )
    })?;
    // Everything below uses the record's *full* id, never the argument: a prefix names no
    // directory, unit or record.
    let id = &record.deployment_id;

    if record.provider != "manual" {
        if !forget {
            return Err(provider_error(&record));
        }
        forget_deployment(id)?;
        capsule_runtime::report_println!(
            "removed record {id}; {} VM {} was not terminated: delete it in {}'s console",
            record.provider,
            record.provider_vm_id,
            record.provider
        );
        return Ok(());
    }

    let user = ssh_user.unwrap_or(&record.ssh_user);
    let key = ssh_key
        .map(|path| path.to_string_lossy().into_owned())
        .or_else(|| record.ssh_key.clone());
    let teardown = tear_down(&record, user, key.as_deref())?;
    for line in teardown_lines(&record, &teardown) {
        capsule_runtime::report_println!("{line}");
    }
    if teardown.failures().is_empty() {
        forget_deployment(id)?;
        capsule_runtime::report_println!("removed record {id}");
        return Ok(());
    }
    if !forget {
        return Err(teardown_failure_error(&record, &teardown));
    }
    for line in failure_lines(&record, &teardown) {
        capsule_runtime::report_println!("{line}");
    }
    forget_deployment(id)?;
    capsule_runtime::report_println!(
        "removed record {id} (--forget); {} was not fully cleaned",
        record.ip
    );
    Ok(())
}

/// Tears down every deployment in `records` (those on the host a `--replace` deploy targets) as
/// [`run_destroy`] does, logging in as `user` with `key`, and forgets each once nothing of it is
/// left. `print` receives the same lines `mur destroy` prints. The first deployment that cannot be
/// taken down entirely stops it with that `E-DEPLOY-013`.
pub(crate) fn replace_deployments(
    records: &[DeploymentRecord],
    user: &str,
    key: Option<&str>,
    mut print: impl FnMut(&str),
) -> Result<(), CliError> {
    for record in records {
        if record.provider != "manual" {
            return Err(provider_error(record));
        }
        let teardown = tear_down(record, user, key)?;
        for line in teardown_lines(record, &teardown) {
            print(&line);
        }
        if !teardown.failures().is_empty() {
            let mut error = teardown_failure_error(record, &teardown);
            error
                .message
                .push_str("\n  the deploy stopped before uploading anything");
            return Err(error);
        }
        forget_deployment(&record.deployment_id)?;
        print(&format!("removed record {}", record.deployment_id));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_teardown_script_is_pinned() {
        let service = concat!(
            "one() { printf '%s' \"$1\" | tr '\\n' ' '; }; ",
            "u='mur-dep_0193ab00000000000000000000000000.service'; ",
            "uf='/etc/systemd/system/mur-dep_0193ab00000000000000000000000000.service'; ",
            "if st=$(systemctl show -p ActiveState --value \"$u\" 2>/dev/null); then ",
            "case \"$st\" in active|activating|reloading|deactivating) ",
            "if out=$(systemctl stop \"$u\" 2>&1); then ss=stopped; ",
            "else ss=\"failed $(one \"$out\")\"; fi ;; ",
            "*) ss=absent ;; esac; ",
            "else out=$(systemctl show -p ActiveState --value \"$u\" 2>&1); ",
            "ss=\"failed $(one \"${out:-systemctl show exited non-zero}\")\"; fi; ",
            "case \"$ss\" in failed*) ;; *) ",
            "if [ -e \"$uf\" ] || [ -L \"$uf\" ]; then ",
            "if out=$(systemctl disable \"$u\" 2>&1) && out=$(rm -f \"$uf\" 2>&1); then ",
            "if [ \"$ss\" = absent ]; then ss=removed; fi; systemctl daemon-reload >/dev/null 2>&1; ",
            "else ss=\"failed $(one \"$out\")\"; fi; fi ;; esac; ",
            "echo \"service=$ss\"; systemctl reset-failed \"$u\" >/dev/null 2>&1; ",
        );
        assert_eq!(
            build_service_step("mur-dep_0193ab00000000000000000000000000.service"),
            service
        );
        let script = build_teardown_script(
            "mur-dep_0193ab00000000000000000000000000.service",
            Some(9000),
            "/root/mur-0193ab",
            "/root/mur-0193ab-state",
        );
        let rest = concat!(
            "if command -v iptables >/dev/null 2>&1; then n=0; f=; ",
            "while :; do ",
            "if out=$(iptables -t nat -C PREROUTING -p tcp --dport 9000 -j DNAT ",
            "--to-destination 127.0.0.1:9000 2>&1); then s=0; else s=$?; fi; ",
            "[ \"$s\" = 1 ] && break; ",
            "if [ \"$s\" != 0 ]; then f=\"${out:-iptables -C exited $s}\"; break; fi; ",
            "if [ \"$n\" -ge 16 ]; then ",
            "f=\"the rule was still present after 16 deletions\"; break; fi; ",
            "if out=$(iptables -t nat -D PREROUTING -p tcp --dport 9000 -j DNAT ",
            "--to-destination 127.0.0.1:9000 2>&1); then n=$((n+1)); ",
            "else f=\"${out:-iptables -D exited non-zero}\"; break; fi; done; ",
            "if [ -n \"$f\" ]; then echo \"forward=failed $(one \"$f\")\"; ",
            "elif [ \"$n\" -gt 0 ]; then echo \"forward=removed $n\"; ",
            "else echo forward=absent; fi; ",
            "else echo forward=absent; fi; ",
            "if command -v ufw >/dev/null 2>&1; then ",
            "if out=$(ufw delete allow 9000/tcp 2>&1); then s=0; else s=$?; fi; ",
            "case \"$out\" in *\"Could not delete non-existent rule\"*) echo ufw=absent ;; ",
            "*) if [ \"$s\" = 0 ]; then echo ufw=removed; ",
            "else echo \"ufw=failed $(one \"$out\")\"; fi ;; esac; ",
            "else echo ufw=none; fi; ",
            "fr=; ff=; for p in '/root/mur-0193ab' '/root/mur-0193ab-state'; do ",
            "if [ -e \"$p\" ] || [ -L \"$p\" ]; then ",
            "if out=$(rm -rf \"$p\" 2>&1); then fr=1; ",
            "else ff=\"${ff:+$ff; }$p: $(one \"$out\")\"; fi; fi; done; ",
            "if [ -n \"$ff\" ]; then echo \"files=failed $ff\"; ",
            "elif [ -n \"$fr\" ]; then echo files=removed; else echo files=absent; fi; exit 0",
        );
        assert_eq!(script, format!("{service}{rest}"));
        assert_eq!(MAX_FORWARD_DELETES, 16);

        // Without a port the script sends no forward or ufw step.
        let portless = build_teardown_script(
            "mur-dep_x.service",
            None,
            "/root/mur-x",
            "/root/mur-x-state",
        );
        assert!(!portless.contains("iptables") && !portless.contains("ufw"));
        assert!(portless.contains("service=") && portless.contains("files="));
    }

    #[test]
    fn the_teardown_reader_maps_every_status() {
        use Outcome::{Absent, Changed, Failed, NotInstalled, Removed};
        let all = |stdout: &str| read_teardown_script(stdout, "");
        let failed = |text: &str| Failed(text.to_string());
        let cases: Vec<(&str, &str, Teardown)> = vec![
            (
                "everything changed",
                "service=stopped\nforward=removed 2\nufw=removed\nfiles=removed\n",
                Teardown {
                    service: Changed(1),
                    forward: Changed(2),
                    ufw: Changed(1),
                    files: Changed(1),
                },
            ),
            (
                "an ended capsule: its unit file removed",
                "service=removed\nforward=removed 1\nufw=removed\nfiles=removed\n",
                Teardown {
                    service: Removed,
                    forward: Changed(1),
                    ufw: Changed(1),
                    files: Changed(1),
                },
            ),
            (
                "everything already gone, no ufw, motd before",
                "Welcome\nservice=absent\nforward=absent\nufw=none\nfiles=absent\n",
                Teardown {
                    service: Absent,
                    forward: Absent,
                    ufw: NotInstalled,
                    files: Absent,
                },
            ),
            (
                "ufw absent, failures quoted",
                "service=failed Failed to stop: denied \nforward=failed sentinel: D refused\n\
                 ufw=absent\nfiles=failed\n",
                Teardown {
                    service: failed("Failed to stop: denied"),
                    forward: failed("sentinel: D refused"),
                    ufw: Absent,
                    files: failed("(no output)"),
                },
            ),
            (
                "garbled statuses",
                "service=maybe\nforward=removed 0\nufw=none-ish\nfiles=removed 3\n",
                Teardown {
                    service: failed("unreadable answer: service=maybe"),
                    forward: failed("unreadable answer: forward=removed 0"),
                    ufw: failed("unreadable answer: ufw=none-ish"),
                    files: failed("unreadable answer: files=removed 3"),
                },
            ),
            (
                "only the service step reports a removed unit",
                "service=stopped\nforward=removed\nufw=removed\nfiles=absent\n",
                Teardown {
                    service: Changed(1),
                    forward: failed("unreadable answer: forward=removed"),
                    ufw: Changed(1),
                    files: Absent,
                },
            ),
            (
                "output cut off after the first line",
                "service=stopped\n",
                Teardown {
                    service: Changed(1),
                    forward: failed("no forward line; the host printed: service=stopped"),
                    ufw: failed("no ufw line; the host printed: service=stopped"),
                    files: failed("no files line; the host printed: service=stopped"),
                },
            ),
            ("nothing at all", "", Teardown::all_failed("")),
        ];
        for (name, stdout, mut expected) in cases {
            if name == "nothing at all" {
                for step in TeardownStep::ALL {
                    *expected.outcome_mut(step) =
                        failed(&format!("no {} line; the host printed nothing", step.key()));
                }
            }
            assert_eq!(all(stdout), expected, "{name}");
        }

        // A refusing sudo prints on stderr only; every step quotes it.
        let refused = read_teardown_script("", "sudo: a password is required\n");
        assert_eq!(
            refused.service,
            failed("no service line; the host printed: sudo: a password is required")
        );
        assert_eq!(refused.failures().len(), 4);
    }
}
