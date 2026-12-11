//! `mur destroy`: takes a deployment down on its host, keeps its session records on this machine,
//! then forgets it.
//!
//! For a `manual` deployment three SSH commands run on the host as root, in this order, all
//! through one SSH connection ([`SshSession`]) that is closed when destroy ends:
//!
//! 1. [`build_stop_script`] stops the capsule's service, then the service of its `mur-roost` when
//!    the capsule spawns, and removes their unit files, so nothing of either comes back at the
//!    next boot.
//! 2. [`build_copy_command`] sends the deployment's session records (each session without its
//!    scratch `home/` and `tmp/`) and the host's record-seal public key as one tar stream, which
//!    [`copy_records`] unpacks into `~/.murmur/records/deployments/<deployment id>/` here, so
//!    `mur trace show` and `mur trace verify --public-key` work once the host is gone. Skipped
//!    with `--discard-records`, and when the stop failed.
//! 3. [`build_remove_script`] removes the port forwarding and the `ufw` rule the deployment added
//!    (both left to the deployment a `--replace` deploy put on the same port), its
//!    directory, its state directory (which holds its door key) and its [`HOST_LEDGER`] entry, the
//!    running-session records its sessions left, its records group, and, when no other deployment
//!    is on the host, what the ledger says deploy created there: `/usr/local/bin/mur`,
//!    `/root/.murmur/`, the earlier `route_localnet` value, and the ledger itself.
//!
//! Nothing is deleted before the copy has landed, and only when every step changed its thing or
//! found it already gone is the record removed.

use std::{
    fs,
    io::Read,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use crate::error::{CliError, E_IO_003};

use super::deploy::{
    deploy_roost_unit_name, deploy_unit_name, dnat_rule, one_line, remote_deploy_dir,
    remote_state_dir, shell_quote, unit_file_path, without_ssh_noise, Elevation, HostDeployment,
    HOST_LEDGER, HOST_MARKER_FILE, REMOTE_MUR, STDERR_LINE_CHARS,
};
use super::deploy_state::{
    deploy_keys_dir, deploy_staging_dir, find_deployment, load_deployments, record_port,
    remove_deployment, save_deployments, DeploymentRecord,
};
use super::host_key::{self, Checked, Presented, Retry, E_DEPLOY_016};
use super::ssh_session::{HostKeyMode, KeyCheck, MasterAttempt, SshSession};

/// Destroy could not take everything of a deployment down: a teardown step failed on the host, the
/// host could not be reached, its records could not be copied to this machine, or the deployment
/// belongs to a provider this `mur` has no client for. The record is kept unless `--forget` was
/// given.
pub(crate) const E_DEPLOY_013: &str = "E-DEPLOY-013";

/// The most copies of one port's DNAT rule the teardown deletes; a host can hold several, and past
/// this many the rule is reported as not removed.
pub(crate) const MAX_FORWARD_DELETES: u32 = 16;

/// The exit status of [`build_copy_command`] when the host holds no records of the deployment.
const NO_RECORDS_EXIT: i32 = 3;

/// The folder under `~/.murmur/records` on this machine that holds each destroyed deployment's
/// records, one `<deployment id>/` each.
const DEPLOYMENTS_RECORDS: &str = "deployments";

/// The records reason [`build_remove_script`] prints when the copy did not land.
const NOT_COPIED: &str = "the records were not copied";

/// One step of a teardown, in the order it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TeardownStep {
    /// Stop `mur-<deployment id>.service`, disable it and remove its unit file
    /// ([`build_stop_script`]).
    Service,
    /// The same for `mur-<deployment id>-roost.service`, the `mur-roost` of a capsule that spawns.
    Roost,
    /// Copy the deployment's session records to this machine ([`copy_records`]).
    Copy,
    /// Delete every copy of the DNAT rule for the deployment's port.
    Forward,
    /// `ufw delete allow <port>/tcp`, when the deployment added that rule.
    Ufw,
    /// Remove the deployment's directory on the host, which holds its `.env`, its state directory,
    /// which holds its door key, and, once every step succeeded, its ledger entry.
    Files,
    /// Remove the running-session records and runtime folders the deployment's sessions left.
    Sessions,
    /// Remove the deployment's records group under `/root/.murmur/records`.
    Records,
    /// Remove what the deployments on the host share, when this one is the last.
    Shared,
}

impl TeardownStep {
    const ALL: [TeardownStep; 9] = [
        TeardownStep::Service,
        TeardownStep::Roost,
        TeardownStep::Copy,
        TeardownStep::Forward,
        TeardownStep::Ufw,
        TeardownStep::Files,
        TeardownStep::Sessions,
        TeardownStep::Records,
        TeardownStep::Shared,
    ];

    /// The steps [`build_remove_script`] prints, in order.
    const REMOVE: [TeardownStep; 6] = [
        TeardownStep::Forward,
        TeardownStep::Ufw,
        TeardownStep::Files,
        TeardownStep::Sessions,
        TeardownStep::Records,
        TeardownStep::Shared,
    ];

    /// The key that heads the step's `<key>=<status>` line in a script's output.
    fn key(self) -> &'static str {
        match self {
            TeardownStep::Service => "service",
            TeardownStep::Roost => "roost",
            TeardownStep::Copy => "copy",
            TeardownStep::Forward => "forward",
            TeardownStep::Ufw => "ufw",
            TeardownStep::Files => "files",
            TeardownStep::Sessions => "sessions",
            TeardownStep::Records => "records",
            TeardownStep::Shared => "shared",
        }
    }
}

/// How one [`TeardownStep`] went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The step changed the host: the service stopped, `n` forwarding rules deleted, `n` sessions'
    /// records copied, `n` leftover running-session records removed (`n` is 1 for every other
    /// step).
    Changed(u32),
    /// The `ufw` rule was removed while `ufw` is inactive, so it had no effect.
    ChangedInactive,
    /// There was nothing to change: the service was not running and had no unit file, no rule, no
    /// directory, no records.
    Absent,
    /// The service was not running, and its unit file was disabled and removed: an ended or
    /// crash-looped capsule. Only the service step reports it.
    Removed,
    /// The step had nothing of this deployment's to act on: no `ufw`, a `ufw` rule the deployment
    /// did not add, no ledger, records not copied by choice, a step not sent. Never printed.
    Untouched,
    /// What the deployments share was kept: the other deployments' paths on the host, as the
    /// script printed them. For the forward and ufw steps: the port's rules were left to the
    /// deployment that uses the port now, its id.
    Kept(String),
    /// What the deployments share was removed: `mur`, `home`, `route_localnet:<value>` and
    /// `ledger`, those that applied, in that order.
    SharedRemoved(Vec<String>),
    /// The step could not change its thing; the reason, as the host said it.
    Failed(String),
}

/// What a teardown did, step by step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Teardown {
    pub service: Outcome,
    pub roost: Outcome,
    pub copy: Outcome,
    pub forward: Outcome,
    pub ufw: Outcome,
    pub files: Outcome,
    pub sessions: Outcome,
    pub records: Outcome,
    pub shared: Outcome,
}

impl Teardown {
    /// Every step failed with `reason`: nothing ran.
    pub(crate) fn all_failed(reason: &str) -> Self {
        let failed = || Outcome::Failed(reason.to_string());
        Teardown {
            service: failed(),
            roost: failed(),
            copy: failed(),
            forward: failed(),
            ufw: failed(),
            files: failed(),
            sessions: failed(),
            records: failed(),
            shared: failed(),
        }
    }

    pub(crate) fn steps(&self) -> [(TeardownStep, &Outcome); 9] {
        [
            (TeardownStep::Service, &self.service),
            (TeardownStep::Roost, &self.roost),
            (TeardownStep::Copy, &self.copy),
            (TeardownStep::Forward, &self.forward),
            (TeardownStep::Ufw, &self.ufw),
            (TeardownStep::Files, &self.files),
            (TeardownStep::Sessions, &self.sessions),
            (TeardownStep::Records, &self.records),
            (TeardownStep::Shared, &self.shared),
        ]
    }

    fn outcome_mut(&mut self, step: TeardownStep) -> &mut Outcome {
        match step {
            TeardownStep::Service => &mut self.service,
            TeardownStep::Roost => &mut self.roost,
            TeardownStep::Copy => &mut self.copy,
            TeardownStep::Forward => &mut self.forward,
            TeardownStep::Ufw => &mut self.ufw,
            TeardownStep::Files => &mut self.files,
            TeardownStep::Sessions => &mut self.sessions,
            TeardownStep::Records => &mut self.records,
            TeardownStep::Shared => &mut self.shared,
        }
    }

    /// The reason every step failed with, when they all failed with the same one: nothing ran.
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

/// `one`: prints its argument on one line, newlines turned to spaces.
pub(crate) const ONE: &str = "one() { printf '%s' \"$1\" | tr '\\n' ' '; }; ";

/// Sets `$g` to the records group of the deployment directory `$d`, derived on the host, never
/// sent as a literal: `/root/.murmur/records` followed by `$d` made absolute and canonical, as the
/// runtime files a session's records.
///
/// A `realpath` that fails or prints nothing must end the script: `$g` would otherwise be
/// `/root/.murmur/records` itself, every deployment's records.
const GROUP: &str = "rd=$(realpath -m \"$d\") && [ -n \"$rd\" ] \
                     || { echo \"cannot resolve $d with realpath\" >&2; exit 1; }; \
                     g=\"/root/.murmur/records$rd\"; ";

/// The script, run as root on the host, that stops the deployment's service `unit`, then its
/// `mur-roost` service `roost_unit`, and removes their unit files. Prints one `service=` line,
/// then one `roost=` line, and always exits 0. For each unit:
///
/// 1. When its `ActiveState` is `active`, `activating`, `reloading` or `deactivating`,
///    `systemctl stop` it; `systemctl show` itself failing is `failed <text>`, since the state is
///    unknown, and so is a failed stop.
/// 2. Unless step 1 failed, when its unit file ([`unit_file_path`]) exists: `systemctl disable`,
///    remove the file, `systemctl daemon-reload`.
/// 3. `systemctl reset-failed`, silenced, so no failed leftover stays listed.
///
/// The status: `stopped` (it was running), `removed` (not running, unit file removed), `absent`
/// (neither: also every deployment whose unit was transient, and the `mur-roost` of every capsule
/// that spawns nothing), or `failed <text>`. Read by [`read_steps`].
pub(crate) fn build_stop_script(unit: &str, roost_unit: &str) -> String {
    format!(
        "{ONE}stop() {{ u=$1; uf=$2; \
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
         systemctl reset-failed \"$u\" >/dev/null 2>&1; }}; \
         stop {} {}; echo \"service=$ss\"; stop {} {}; echo \"roost=$ss\"; exit 0",
        shell_quote(unit),
        shell_quote(&unit_file_path(unit)),
        shell_quote(roost_unit),
        shell_quote(&unit_file_path(roost_unit)),
    )
}

/// The command, run as root on the host, that writes the records of the deployment whose
/// directory is `dir` to stdout as one tar stream: every entry of its records group but each
/// session's (and each delegated child session's) `home/` and `tmp/`, then the host's
/// `record-seal.pub` when there is one. `--no-wildcards-match-slash` keeps `ses_*` from matching
/// across a `/`, so `out/home` or `blobs/tmp` inside a session are sent. Exits
/// [`NO_RECORDS_EXIT`] when the group does not exist. Nothing secret is sent: no `.env`, no
/// `record-seal.key`, no running-session record or control token.
pub(crate) fn build_copy_command(dir: &str) -> String {
    format!(
        "d={}; {GROUP}[ -d \"$g\" ] || exit {NO_RECORDS_EXIT}; \
         set --; [ -f /root/.murmur/keys/record-seal.pub ] \
         && set -- -C /root/.murmur/keys record-seal.pub; \
         exec tar -cf - -C \"$g\" --no-wildcards-match-slash \
         --exclude='ses_*/home' --exclude='ses_*/tmp' . \"$@\"",
        shell_quote(dir),
    )
}

/// What [`build_remove_script`] is asked to do beyond the steps it always sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RemovePlan {
    /// The service stopped (or was not running, its unit file removed). When false, `sessions`,
    /// `records` and `shared` print `failed <unit> is still running` and change nothing.
    pub stopped: bool,
    /// The records group may go: its copy landed, found nothing, or was declined. When false,
    /// `records` prints `failed the records were not copied`.
    pub remove_records: bool,
    /// Send the `shared` step. `--replace` does not: the deployment it places next needs them.
    pub shared: bool,
}

/// The script, run as root on the host, that removes what the deployment `deployment_id` put on
/// it after its service stopped and its records were copied. It exits 0 and prints one
/// `<key>=<status>` line per step, each on one line, in this order (only a [`GROUP`] that cannot
/// be resolved exits 1, before any step):
///
/// Before either port step, the ledger is searched for another deployment's entry whose
/// [`HOST_MARKER_FILE`] names `port`: a `--replace` deploy that took the port over. When there is
/// one, its id is `<id>` below, and the port's rules are left for it.
///
/// 1. `forward=`: `kept <id>` when another deployment uses the port. Otherwise, while
///    `iptables -C` finds the DNAT rule for `port`, `-D` it, at most
///    [`MAX_FORWARD_DELETES`] times → `removed <n>`, `absent`, or `failed <text>` (a `-D` failed,
///    the rule still checks present after the bound, or `-C` exited with anything but 0 or 1:
///    only 1 means the rule is missing, a lock or permission error exits 4). No `iptables` →
///    `absent`.
/// 2. `ufw=`: when another deployment uses the port, the entry's `ufw-port` moves to that
///    deployment's entry (unless it holds one) → `kept <id>`, `none` for an entry without
///    `ufw-port`, or `failed <text>`; nothing is sent to `ufw`. Otherwise: no `ufw` on the `PATH`,
///    or a ledger entry without `ufw-port` (this deploy added no rule) → `none`. Otherwise `ufw delete allow <port>/tcp` → `removed`, `absent` (ufw's `Could
///    not delete non-existent rule`), or `failed <text>`; a deployment with no ledger entry reads
///    `ufw status` first and prints `removed-inactive` for a rule removed while ufw is not
///    active.
/// 3. `files=`: `rm -rf` of the deployment directory and its state directory
///    ([`remote_state_dir`]) → `removed` when either was there, `absent` when neither was, or
///    `failed <path>: <text>` for each that could not be removed. The line is printed last, since
///    removing the ledger entry (below) can still fail it.
/// 4. `sessions=`: every `/root/.murmur/running/*.json` naming a records directory in the
///    deployment's records group, with its `.control` token, and every
///    `/root/.murmur/sessions/<ses id>/` of a session directly in the group → `removed <n>` (`n`
///    sessions had one or both), `absent`, or `failed <text>`. Only the group's own entries name
///    sessions: the capsule's commands can create any name deeper down, in `home/` and `tmp/`.
/// 5. `records=`: `rm -rf` of the records group, then each emptied parent up to but not
///    including `/root/.murmur/records`, never a `ses_*` one → `removed`, `absent`, or `failed
///    <text>`.
/// 6. `shared=` (only with [`RemovePlan::shared`]): `failed held back: <step> did not finish`
///    when an earlier step failed. Else, when another deployment is on the host (a
///    `/root/mur-<six lowercase hex>` directory, so never a `-state` one, or a `<ledger>/dep_*`
///    entry other than this one's) → `kept <their paths>`; no ledger → `none`; otherwise removes
///    [`REMOTE_MUR`] when the ledger's `host/mur` is there, `/root/.murmur` when
///    `host/murmur-home` is, sets `route_localnet` back to the value in `host/route_localnet`,
///    then removes the ledger → `removed <items>` or `failed <what was removed; what failed>`.
///
/// The deployment's ledger entry is removed only when no step failed. While it stays, a retry
/// leaves a `ufw` rule the deployment did not add, and no other deployment's teardown takes the
/// host to be empty and removes records that were never copied.
///
/// Without a `port` the forward and ufw steps are left out. Read by [`read_steps`].
pub(crate) fn build_remove_script(
    deployment_id: &str,
    port: Option<u16>,
    plan: RemovePlan,
) -> String {
    let mut script = format!(
        "u={}; d={}; sd={}; L={}; e=\"$L\"/{}; {GROUP}{ONE}h=; ",
        shell_quote(&deploy_unit_name(deployment_id)),
        shell_quote(&remote_deploy_dir(deployment_id)),
        shell_quote(&remote_state_dir(deployment_id)),
        shell_quote(HOST_LEDGER),
        shell_quote(deployment_id),
    );
    if let Some(port) = port {
        let rule = dnat_rule(port);
        script.push_str(&format!(
            "k=; for x in \"$L\"/dep_*; do \
             [ -d \"$x\" ] && [ ! -L \"$x\" ] && [ \"$x\" != \"$e\" ] || continue; \
             m=\"$x/{HOST_MARKER_FILE}\"; [ -f \"$m\" ] && [ ! -L \"$m\" ] \
             && grep -qE '\"port\":{port}[,}}]' \"$m\" && {{ k=${{x##*/}}; break; }}; done; \
             if [ -n \"$k\" ]; then echo \"forward=kept $k\"; \
             elif command -v iptables >/dev/null 2>&1; then n=0; f=; \
             while :; do \
             if out=$(iptables -t nat -C PREROUTING {rule} 2>&1); then s=0; else s=$?; fi; \
             [ \"$s\" = 1 ] && break; \
             if [ \"$s\" != 0 ]; then f=\"${{out:-iptables -C exited $s}}\"; break; fi; \
             if [ \"$n\" -ge {MAX_FORWARD_DELETES} ]; then \
             f=\"the rule was still present after {MAX_FORWARD_DELETES} deletions\"; break; fi; \
             if out=$(iptables -t nat -D PREROUTING {rule} 2>&1); then n=$((n+1)); \
             else f=\"${{out:-iptables -D exited non-zero}}\"; break; fi; done; \
             if [ -n \"$f\" ]; then echo \"forward=failed $(one \"$f\")\"; h=${{h:-forward}}; \
             elif [ \"$n\" -gt 0 ]; then echo \"forward=removed $n\"; \
             else echo forward=absent; fi; \
             else echo forward=absent; fi; \
             if [ -n \"$k\" ]; then \
             if [ -f \"$e/ufw-port\" ] && [ ! -L \"$e/ufw-port\" ]; then \
             if [ -e \"$L/$k/ufw-port\" ] \
             || out=$(mv -f \"$e/ufw-port\" \"$L/$k/ufw-port\" 2>&1); then \
             echo \"ufw=kept $k\"; else echo \"ufw=failed $(one \"$out\")\"; h=${{h:-ufw}}; fi; \
             elif [ -d \"$e\" ]; then echo ufw=none; else echo \"ufw=kept $k\"; fi; \
             elif ! command -v ufw >/dev/null 2>&1; then echo ufw=none; \
             elif [ -d \"$e\" ] && [ ! -f \"$e/ufw-port\" ]; then echo ufw=none; \
             else a='Status: active'; \
             [ -d \"$e\" ] || a=$(LC_ALL=C ufw status 2>/dev/null | head -n 1); \
             if out=$(LC_ALL=C ufw delete allow {port}/tcp 2>&1); then s=0; else s=$?; fi; \
             case \"$out\" in *\"Could not delete non-existent rule\"*) echo ufw=absent ;; \
             *) if [ \"$s\" != 0 ]; then echo \"ufw=failed $(one \"$out\")\"; h=${{h:-ufw}}; \
             elif [ \"$a\" = 'Status: active' ]; then echo ufw=removed; \
             else echo ufw=removed-inactive; fi ;; esac; fi; "
        ));
    }
    script.push_str(
        "fr=; ff=; for p in \"$d\" \"$sd\"; do \
         if [ -e \"$p\" ] || [ -L \"$p\" ]; then \
         if out=$(rm -rf \"$p\" 2>&1); then fr=1; \
         else ff=\"${ff:+$ff; }$p: $(one \"$out\")\"; fi; fi; done; \
         if [ -n \"$ff\" ]; then fs=\"failed $ff\"; elif [ -n \"$fr\" ]; then fs=removed; \
         else fs=absent; fi; \
         case \"$fs\" in failed*) h=${h:-files} ;; esac; ",
    );
    if !plan.stopped {
        script.push_str("echo \"files=$fs\"; ");
        script.push_str("echo \"sessions=failed $u is still running\"; ");
        script.push_str("echo \"records=failed $u is still running\"; ");
        if plan.shared {
            script.push_str("echo \"shared=failed $u is still running\"; ");
        }
        script.push_str("exit 0");
        return script;
    }
    script.push_str(
        "n=0; sf=; c=; for j in /root/.murmur/running/*.json; do \
         [ -f \"$j\" ] && grep -qF \"$g/\" \"$j\" || continue; \
         if out=$(rm -f \"$j\" \"${j%.json}.control\" 2>&1); then n=$((n+1)); b=${j##*/}; \
         c=\"$c ${b%.json}\"; else sf=\"$out\"; fi; done; \
         for x in \"$g\"/ses_*; do b=${x##*/}; r=\"/root/.murmur/sessions/$b\"; \
         [ -d \"$x\" ] && [ -e \"$r\" ] || continue; \
         if out=$(rm -rf \"$r\" 2>&1); then \
         case \"$c \" in *\" $b \"*) ;; *) n=$((n+1)) ;; esac; else sf=\"$out\"; fi; done; \
         if [ -n \"$sf\" ]; then echo \"sessions=failed $(one \"$sf\")\"; h=${h:-sessions}; \
         elif [ \"$n\" -gt 0 ]; then echo \"sessions=removed $n\"; \
         else echo sessions=absent; fi; ",
    );
    if plan.remove_records {
        script.push_str(
            "if [ -d \"$g\" ]; then if out=$(rm -rf \"$g\" 2>&1); then echo records=removed; \
             p=${g%/*}; while [ \"${p#/root/.murmur/records/}\" != \"$p\" ]; do \
             case \"${p##*/}\" in ses_*) break ;; esac; \
             rmdir \"$p\" 2>/dev/null || break; p=${p%/*}; done; \
             else echo \"records=failed $(one \"$out\")\"; h=${h:-records}; fi; \
             else echo records=absent; fi; ",
        );
    } else {
        script.push_str(&format!(
            "echo 'records=failed {NOT_COPIED}'; h=${{h:-records}}; "
        ));
    }
    if plan.shared {
        script.push_str(&format!(
            "if [ -n \"$h\" ]; then echo \"shared=failed held back: $h did not finish\"; else \
             o=; for x in /root/mur-*; do [ -d \"$x\" ] && [ \"$x\" != \"$d\" ] || continue; \
             case \"${{x##*/mur-}}\" in \
             [0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]) o=\"$o $x\" ;; esac; done; \
             for x in \"$L\"/dep_*; do [ -d \"$x\" ] && [ \"$x\" != \"$e\" ] && o=\"$o $x\"; done; \
             if [ -n \"$o\" ]; then echo \"shared=kept$o\"; \
             elif [ ! -d \"$L\" ]; then echo shared=none; \
             else r=; sf=; \
             if [ -e \"$L/host/mur\" ] && [ -e {REMOTE_MUR} ]; then \
             if out=$(rm -f {REMOTE_MUR} 2>&1); then r=\"$r mur\"; \
             else sf=\"could not remove {REMOTE_MUR}: $out\"; fi; fi; \
             if [ -z \"$sf\" ] && [ -e \"$L/host/murmur-home\" ] && [ -e /root/.murmur ]; then \
             if out=$(rm -rf /root/.murmur 2>&1); then r=\"$r home\"; \
             else sf=\"could not remove /root/.murmur: $out\"; fi; fi; \
             if [ -z \"$sf\" ] && [ -f \"$L/host/route_localnet\" ]; then \
             v=$(head -n 1 \"$L/host/route_localnet\"); case \"$v\" in ''|*[!0-9]*) ;; \
             *) if out=$(sysctl -w \"net.ipv4.conf.all.route_localnet=$v\" 2>&1); then \
             r=\"$r route_localnet:$v\"; \
             else sf=\"could not set route_localnet back to $v: $out\"; fi ;; esac; fi; \
             if [ -z \"$sf\" ]; then if out=$(rm -rf \"$L\" 2>&1); then r=\"$r ledger\"; \
             else sf=\"could not remove $L: $out\"; fi; fi; \
             if [ -n \"$sf\" ]; then h=shared; \
             echo \"shared=failed $(one \"${{r:+removed$r; }}$sf\")\"; \
             else echo \"shared=removed$r\"; fi; fi; fi; "
        ));
    }
    // Last, so that a retry still reads from the ledger whether the `ufw` rule is this
    // deployment's, and other teardowns count the deployment while anything of it is left.
    script.push_str(
        "if [ -z \"$h\" ] && [ -e \"$e\" ] && ! out=$(rm -rf \"$e\" 2>&1); then \
         fs=\"failed $(one \"$out\")\"; fi; echo \"files=$fs\"; exit 0",
    );
    script
}

/// The steps [`build_remove_script`] sends, in order, for a deployment with `port` and a teardown
/// with or without the `shared` step: without a port the forward and ufw steps are not sent.
fn remove_steps(port: Option<u16>, shared: bool) -> Vec<TeardownStep> {
    TeardownStep::REMOVE
        .into_iter()
        .filter(|step| match step {
            TeardownStep::Forward | TeardownStep::Ufw => port.is_some(),
            TeardownStep::Shared => shared,
            _ => true,
        })
        .collect()
}

/// `text` cut at a character boundary to [`STDERR_LINE_CHARS`] characters.
pub(crate) fn clip(text: &str) -> String {
    text.chars().take(STDERR_LINE_CHARS).collect()
}

/// Sets each of `steps` in `teardown` from its `<key>=<status>` line in `stdout`. A step whose
/// line is missing or whose status is not one the scripts print failed, quoting what came back in
/// its place: stdout, then `stderr` (where a refusing `sudo` speaks).
fn read_steps(stdout: &str, stderr: &str, steps: &[TeardownStep], teardown: &mut Teardown) {
    for &step in steps {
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
}

/// One step's [`Outcome`] from the status after its `<key>=`.
fn read_status(step: TeardownStep, status: &str) -> Outcome {
    use TeardownStep::{Files, Forward, Records, Roost, Service, Sessions, Shared, Ufw};
    if status == "failed" || status.starts_with("failed ") {
        let reason = status["failed".len()..].trim();
        return Outcome::Failed(if reason.is_empty() {
            "(no output)".to_string()
        } else {
            clip(reason)
        });
    }
    let count = |status: &str| {
        status
            .strip_prefix("removed ")
            .and_then(|n| n.trim().parse::<u32>().ok())
            .filter(|n| *n > 0)
    };
    match (step, status) {
        (Service | Roost, "stopped") => Outcome::Changed(1),
        (Service | Roost, "removed") => Outcome::Removed,
        (Ufw | Files | Records, "removed") => Outcome::Changed(1),
        (Ufw, "removed-inactive") => Outcome::ChangedInactive,
        (Ufw | Shared, "none") => Outcome::Untouched,
        (Forward | Ufw, status) if status.starts_with("kept ") => {
            let id = status["kept ".len()..].trim();
            if id.is_empty() {
                unreadable(step, status)
            } else {
                Outcome::Kept(clip(id))
            }
        }
        (Service | Roost | Forward | Ufw | Files | Sessions | Records, "absent") => Outcome::Absent,
        (Forward | Sessions, status) => {
            count(status).map_or_else(|| unreadable(step, status), Outcome::Changed)
        }
        (Shared, status) => {
            if let Some(paths) = status.strip_prefix("kept ").map(str::trim) {
                if !paths.is_empty() {
                    return Outcome::Kept(paths.to_string());
                }
            }
            let items: Vec<String> = status
                .strip_prefix("removed ")
                .unwrap_or_default()
                .split_whitespace()
                .map(str::to_string)
                .collect();
            let known = |item: &String| {
                matches!(item.as_str(), "mur" | "home" | "ledger")
                    || item
                        .strip_prefix("route_localnet:")
                        .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
            };
            if !items.is_empty() && items.iter().all(known) {
                Outcome::SharedRemoved(items)
            } else {
                unreadable(step, status)
            }
        }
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

/// How a teardown reaches the host: its address, the login, the [`SshSession`] every command
/// goes through, and how root commands run for that login.
#[derive(Clone, Copy)]
pub(crate) struct Login<'a> {
    pub host: &'a str,
    pub user: &'a str,
    pub session: &'a SshSession,
    pub elevation: Elevation,
}

impl Login<'_> {
    /// The reason of every step an `ssh` that exited 255 could not run.
    fn unreachable(&self, stderr: &[u8]) -> String {
        format!(
            "host unreachable: ssh to {}@{} failed: {}",
            self.user,
            self.host,
            last_ssh_error(&String::from_utf8_lossy(stderr))
        )
    }
}

/// What a teardown does beyond stopping the service and removing the deployment's own things.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TeardownPlan {
    /// Copy the records to this machine before they are removed; false removes them uncopied
    /// (`--discard-records`).
    pub copy_records: bool,
    /// Remove what the deployments on the host share when this one is the last.
    pub shared: bool,
}

/// `~/.murmur/records/deployments/<deployment_id>`, where [`copy_records`] puts a deployment's
/// records on this machine.
pub(crate) fn local_records_dir(deployment_id: &str) -> Result<PathBuf, CliError> {
    Ok(capsule_runtime::records_dir_root()?
        .join(DEPLOYMENTS_RECORDS)
        .join(deployment_id))
}

/// The records group of the deployment `deployment_id` on a host, as a person finds it there.
pub(crate) fn remote_records_group(deployment_id: &str) -> String {
    format!("/root/.murmur/records{}", remote_deploy_dir(deployment_id))
}

/// Copies the records of the deployment `deployment_id` from its host into
/// [`local_records_dir`]: [`build_copy_command`]'s tar stream, never held in memory, is unpacked
/// by this machine's `tar` into `deployments/.<id>.partial`. When both exit 0, every entry that is
/// neither a regular file nor a directory is deleted, folders are made `0700` and files `0600`, and
/// the partial copy is renamed over an earlier copy. Otherwise the partial copy is removed and an
/// earlier copy kept. [`Outcome::Changed`] with the number of sessions copied, [`Outcome::Absent`]
/// when the host holds none, or [`Outcome::Failed`]; [`Unreachable`] when `ssh` exited 255.
pub(crate) fn copy_records(login: &Login<'_>, deployment_id: &str) -> Result<Outcome, Unreachable> {
    match copy_records_inner(login, deployment_id) {
        Ok(outcome) => Ok(outcome),
        Err(CopyError::Failed(reason)) => Ok(Outcome::Failed(clip(&reason))),
        Err(CopyError::Unreachable(reason)) => Err(Unreachable(reason)),
    }
}

/// The host could not be reached: `ssh` exited 255. The reason every step not yet done fails
/// with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unreachable(pub(crate) String);

/// Why [`copy_records_inner`] landed no copy.
enum CopyError {
    /// `ssh` exited 255.
    Unreachable(String),
    /// Anything else, on either machine.
    Failed(String),
}

impl From<String> for CopyError {
    fn from(reason: String) -> Self {
        CopyError::Failed(reason)
    }
}

fn copy_records_inner(login: &Login<'_>, deployment_id: &str) -> Result<Outcome, CopyError> {
    let dest = local_records_dir(deployment_id).map_err(|e| e.message)?;
    let deployments = dest.parent().map(Path::to_path_buf).unwrap_or_default();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&deployments)
        .map_err(|e| format!("cannot create {}: {e}", deployments.display()))?;
    let partial = deployments.join(format!(".{deployment_id}.partial"));
    remove_tree(&partial)?;
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&partial)
        .map_err(|e| format!("cannot create {}: {e}", partial.display()))?;

    let unpacked = stream_into(login, deployment_id, &partial);
    let outcome = match unpacked {
        Ok(Streamed::NoRecords) => Ok(Outcome::Absent),
        Ok(Streamed::Unpacked) => settle_copy(&partial, &dest)
            .map(Outcome::Changed)
            .map_err(CopyError::Failed),
        Err(error) => Err(error),
    };
    if partial.exists() {
        let _ = remove_tree(&partial);
    }
    outcome
}

enum Streamed {
    NoRecords,
    Unpacked,
}

/// Runs [`build_copy_command`] on the host and pipes its stdout into `tar -xf - -C <partial>`.
fn stream_into(
    login: &Login<'_>,
    deployment_id: &str,
    partial: &Path,
) -> Result<Streamed, CopyError> {
    let command = login
        .elevation
        .apply(&build_copy_command(&remote_deploy_dir(deployment_id)));
    let mut ssh = login
        .session
        .command(&command)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start ssh: {e}"))?;
    let ssh_stdout = ssh.stdout.take().expect("piped stdout");
    let mut ssh_stderr = ssh.stderr.take().expect("piped stderr");
    let stderr_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = ssh_stderr.read_to_end(&mut buf);
        buf
    });
    let tar = Command::new("tar")
        .arg("-xf")
        .arg("-")
        .arg("-C")
        .arg(partial)
        .stdin(Stdio::from(ssh_stdout))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn();
    let tar = match tar {
        Ok(tar) => tar.wait_with_output(),
        Err(e) => {
            let _ = ssh.kill();
            let _ = ssh.wait();
            let _ = stderr_reader.join();
            return Err(format!("cannot start tar on this machine: {e}").into());
        }
    };
    let ssh_status = ssh.wait().map_err(|e| format!("ssh: {e}"));
    login.session.die_if_interrupted();
    let ssh_status = ssh_status?;
    let ssh_stderr = stderr_reader.join().unwrap_or_default();
    let tar = tar.map_err(|e| format!("tar on this machine: {e}"))?;
    match ssh_status.code() {
        Some(255) => return Err(CopyError::Unreachable(login.unreachable(&ssh_stderr))),
        Some(NO_RECORDS_EXIT) => return Ok(Streamed::NoRecords),
        Some(0) => {}
        other => {
            return Err(format!(
                "the host's tar exited {}: {}",
                other.map_or_else(|| "on a signal".to_string(), |code| code.to_string()),
                quoted(&String::from_utf8_lossy(&ssh_stderr))
            )
            .into())
        }
    }
    if !tar.status.success() {
        return Err(format!(
            "tar on this machine exited {}: {}",
            tar.status
                .code()
                .map_or_else(|| "on a signal".to_string(), |code| code.to_string()),
            quoted(&String::from_utf8_lossy(&tar.stderr))
        )
        .into());
    }
    Ok(Streamed::Unpacked)
}

/// [`one_line`] of `text` without `ssh`'s known-hosts notice, or `(no output)`.
fn quoted(text: &str) -> String {
    let joined = one_line(&without_ssh_noise(text).collect::<Vec<_>>().join("\n"));
    if joined.is_empty() {
        "(no output)".to_string()
    } else {
        joined
    }
}

/// Makes the unpacked `partial` copy safe to keep and puts it at `dest`; the number of sessions
/// it holds.
fn settle_copy(partial: &Path, dest: &Path) -> Result<u32, String> {
    let mut pending = vec![partial.to_path_buf()];
    while let Some(dir) = pending.pop() {
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("cannot set the mode of {}: {e}", dir.display()))?;
        let entries =
            fs::read_dir(&dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
            let path = entry.path();
            let kind = entry
                .file_type()
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() {
                fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
                    .map_err(|e| format!("cannot set the mode of {}: {e}", path.display()))?;
            } else {
                fs::remove_file(&path)
                    .map_err(|e| format!("cannot remove {}: {e}", path.display()))?;
            }
        }
    }
    let sessions = fs::read_dir(partial)
        .map_err(|e| format!("cannot read {}: {e}", partial.display()))?
        .flatten()
        .filter(|entry| {
            entry.file_name().to_string_lossy().starts_with("ses_")
                && entry.file_type().is_ok_and(|kind| kind.is_dir())
        })
        .count();
    remove_tree(dest)?;
    fs::rename(partial, dest).map_err(|e| {
        format!(
            "cannot rename {} to {}: {e}",
            partial.display(),
            dest.display()
        )
    })?;
    Ok(u32::try_from(sessions).unwrap_or(u32::MAX))
}

/// Removes the folder `path` and everything in it; nothing to do when it does not exist.
fn remove_tree(path: &Path) -> Result<(), String> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("cannot remove {}: {e}", path.display())),
    }
}

/// Takes the deployment `deployment_id`, whose door is on `port`, down on the host `login`
/// reaches, in three SSH commands: [`build_stop_script`], then (unless the stop failed or
/// `plan.copy_records` is false) [`copy_records`], then [`build_remove_script`]. An `ssh` that
/// exits 255 on any of the three fails every step not yet done with the host unreachable and
/// sends nothing more. A step [`remove_steps`] does not send (forward and ufw without a `port`,
/// shared without `plan.shared`) is [`Outcome::Untouched`]. `Err` only when `ssh` cannot be
/// started.
pub(crate) fn tear_down_on(
    login: &Login<'_>,
    deployment_id: &str,
    port: Option<u16>,
    plan: TeardownPlan,
) -> Result<Teardown, CliError> {
    let run = |script: &str| login.session.output(&login.elevation.apply(script));
    let stop = run(&build_stop_script(
        &deploy_unit_name(deployment_id),
        &deploy_roost_unit_name(deployment_id),
    ))?;
    if stop.status.code() == Some(255) {
        return Ok(Teardown::all_failed(&login.unreachable(&stop.stderr)));
    }
    let mut teardown = Teardown::all_failed("");
    read_steps(
        &String::from_utf8_lossy(&stop.stdout),
        &String::from_utf8_lossy(&stop.stderr),
        &[TeardownStep::Service, TeardownStep::Roost],
        &mut teardown,
    );
    let stopped = matches!(
        teardown.service,
        Outcome::Changed(_) | Outcome::Removed | Outcome::Absent
    );
    let steps = remove_steps(port, plan.shared);
    for step in TeardownStep::REMOVE {
        if !steps.contains(&step) {
            *teardown.outcome_mut(step) = Outcome::Untouched;
        }
    }
    // The remove steps, none of which ran, fail with the unreachable host.
    let unreachable = |teardown: &mut Teardown, reason: &str| {
        for &step in &steps {
            *teardown.outcome_mut(step) = Outcome::Failed(reason.to_string());
        }
    };
    teardown.copy = if stopped && plan.copy_records {
        match copy_records(login, deployment_id) {
            Ok(outcome) => outcome,
            Err(Unreachable(reason)) => {
                unreachable(&mut teardown, &reason);
                teardown.copy = Outcome::Failed(reason);
                return Ok(teardown);
            }
        }
    } else {
        Outcome::Untouched
    };
    let remove_plan = RemovePlan {
        stopped,
        remove_records: !plan.copy_records
            || matches!(teardown.copy, Outcome::Changed(_) | Outcome::Absent),
        shared: plan.shared,
    };
    let remove = run(&build_remove_script(deployment_id, port, remove_plan))?;
    if remove.status.code() == Some(255) {
        unreachable(&mut teardown, &login.unreachable(&remove.stderr));
    } else {
        read_steps(
            &String::from_utf8_lossy(&remove.stdout),
            &String::from_utf8_lossy(&remove.stderr),
            &steps,
            &mut teardown,
        );
    }
    Ok(teardown)
}

/// [`tear_down_on`] for the `manual` deployment `record` over `login`. A URL with no port fails
/// the forward and ufw steps without sending them.
pub(crate) fn tear_down(
    record: &DeploymentRecord,
    login: &Login<'_>,
    plan: TeardownPlan,
) -> Result<Teardown, CliError> {
    let port = record_port(record);
    let mut teardown = tear_down_on(login, &record.deployment_id, port, plan)?;
    if port.is_none() && teardown.never_ran().is_none() {
        let reason = format!("the record's URL {} names no port", record.url);
        teardown.forward = Outcome::Failed(reason.clone());
        teardown.ufw = Outcome::Failed(reason);
    }
    Ok(teardown)
}

/// What a teardown's lines are about: the deployment, its host and port, and whether its records
/// were removed without a copy.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Subject<'a> {
    pub id: &'a str,
    pub host: &'a str,
    pub port: Option<u16>,
    pub discard_records: bool,
}

impl<'a> Subject<'a> {
    fn of(record: &'a DeploymentRecord, discard_records: bool) -> Self {
        Subject {
            id: &record.deployment_id,
            host: &record.ip,
            port: record_port(record),
            discard_records,
        }
    }

    fn port(&self) -> String {
        self.port.map_or_else(|| "?".to_string(), |p| p.to_string())
    }

    fn local_dir(&self) -> String {
        local_records_dir(self.id).map_or_else(
            |_| format!("~/.murmur/records/{DEPLOYMENTS_RECORDS}/{}", self.id),
            |dir| dir.display().to_string(),
        )
    }
}

/// The line per changed thing and per thing already gone, for `subject` after `teardown`, in step
/// order. Failed and untouched steps print nothing here.
pub(crate) fn teardown_lines(subject: &Subject<'_>, teardown: &Teardown) -> Vec<String> {
    teardown
        .steps()
        .into_iter()
        .flat_map(|(step, outcome)| step_lines(subject, step, outcome))
        .collect()
}

/// [`teardown_lines`] for one step.
pub(crate) fn step_lines(
    subject: &Subject<'_>,
    step: TeardownStep,
    outcome: &Outcome,
) -> Vec<String> {
    use TeardownStep as S;
    let unit = deploy_unit_name(subject.id);
    let dir = remote_deploy_dir(subject.id);
    let state = remote_state_dir(subject.id);
    let host = subject.host;
    let port = subject.port();
    let line = match (step, outcome) {
        (_, Outcome::Failed(_) | Outcome::Untouched) => return Vec::new(),
        (S::Service, Outcome::Changed(_)) => format!("stopped {unit} on {host}"),
        (S::Service, Outcome::Removed) => format!("removed the stopped service {unit} on {host}"),
        (S::Service, Outcome::Absent) => format!("{unit} was not running on {host}"),
        (S::Roost, Outcome::Changed(_)) => format!(
            "stopped {} on {host} (the deployment's mur-roost)",
            deploy_roost_unit_name(subject.id)
        ),
        (S::Roost, Outcome::Removed) => format!(
            "removed the stopped service {} on {host} (the deployment's mur-roost)",
            deploy_roost_unit_name(subject.id)
        ),
        (S::Copy, Outcome::Changed(n)) => format!(
            "copied the records of {n} session{} to {}",
            if *n == 1 { "" } else { "s" },
            subject.local_dir()
        ),
        (S::Copy, Outcome::Absent) => format!("no session records on {host}"),
        (S::Forward, Outcome::Changed(n)) => format!(
            "removed {n} port forwarding rule{} for port {port}",
            if *n == 1 { "" } else { "s" }
        ),
        (S::Forward, Outcome::Absent) => format!("no port forwarding for port {port}"),
        (S::Forward, Outcome::Kept(id)) => {
            format!("kept the port forwarding for port {port}: {id} uses that port now")
        }
        (S::Ufw, Outcome::Kept(id)) => {
            format!("kept the ufw rule allowing {port}/tcp: {id} uses that port now")
        }
        (S::Ufw, Outcome::Changed(_)) => format!("removed the ufw rule allowing {port}/tcp"),
        (S::Ufw, Outcome::ChangedInactive) => format!(
            "removed the ufw rule allowing {port}/tcp (ufw is inactive; the rule had no effect)"
        ),
        (S::Ufw, Outcome::Absent) => format!("no ufw rule allowing {port}/tcp"),
        (S::Files, Outcome::Changed(_)) => format!(
            "removed {dir} and {state} on {host} (the deployment's files, .env and door key)"
        ),
        (S::Files, Outcome::Absent) => format!("{dir} and {state} on {host} were already gone"),
        (S::Sessions, Outcome::Changed(n)) => format!(
            "removed {n} leftover running-session record{} on {host}",
            if *n == 1 { "" } else { "s" }
        ),
        (S::Records, Outcome::Changed(_)) if subject.discard_records => format!(
            "removed {} on {host} without copying it (--discard-records)",
            remote_records_group(subject.id)
        ),
        (S::Records, Outcome::Changed(_)) => format!(
            "removed {} on {host} (the deployment's session records)",
            remote_records_group(subject.id)
        ),
        (S::Shared, Outcome::Kept(paths)) => format!(
            "kept {REMOTE_MUR} and /root/.murmur on {host}: other deployments are there ({paths})"
        ),
        (S::Shared, Outcome::SharedRemoved(items)) => {
            return items
                .iter()
                .filter_map(|item| match item.as_str() {
                    "mur" => Some(format!("removed {REMOTE_MUR} on {host}")),
                    "home" => Some(format!(
                        "removed /root/.murmur on {host} (installed artifacts, compiled forms, \
                         the record-seal key)"
                    )),
                    "ledger" => Some(format!(
                        "removed {HOST_LEDGER} on {host} (deploy's notes on what it created)"
                    )),
                    other => other.strip_prefix("route_localnet:").map(|value| {
                        format!("set net.ipv4.conf.all.route_localnet back to {value} on {host}")
                    }),
                })
                .collect();
        }
        // Nothing to say: no leftover sessions, no records (the copy said so), or an outcome the
        // step does not have.
        _ => return Vec::new(),
    };
    vec![line]
}

/// What could not be changed, one line per failed step, or one line when every step failed for
/// the same reason (nothing ran).
pub(crate) fn failure_lines(subject: &Subject<'_>, teardown: &Teardown) -> Vec<String> {
    if let Some(reason) = teardown.never_ran() {
        return vec![format!("nothing was changed on {}: {reason}", subject.host)];
    }
    let port = subject.port();
    let host = subject.host;
    teardown
        .failures()
        .into_iter()
        .map(|(step, reason)| {
            let what = match step {
                TeardownStep::Copy => {
                    return format!(
                        "could not copy the deployment's records to {}: {reason}; they stay on \
                         {host}. Run mur destroy again, or add --discard-records to remove them \
                         without a copy",
                        subject.local_dir()
                    )
                }
                TeardownStep::Service => deploy_unit_name(subject.id),
                TeardownStep::Roost => deploy_roost_unit_name(subject.id),
                TeardownStep::Forward => format!("the port forwarding for port {port}"),
                TeardownStep::Ufw => format!("the ufw rule allowing {port}/tcp"),
                TeardownStep::Files => format!(
                    "{} and {}",
                    remote_deploy_dir(subject.id),
                    remote_state_dir(subject.id)
                ),
                TeardownStep::Sessions => format!("the leftover running-session records on {host}"),
                TeardownStep::Records => remote_records_group(subject.id),
                TeardownStep::Shared => format!(
                    "what the deployments on {host} share ({REMOTE_MUR}, /root/.murmur, \
                     route_localnet, {HOST_LEDGER})"
                ),
            };
            format!("could not remove {what}: {reason}")
        })
        .collect()
}

/// The `E-DEPLOY-013` of a teardown of `subject` that left something on its host.
pub(crate) fn teardown_failure_error(subject: &Subject<'_>, teardown: &Teardown) -> CliError {
    let id = subject.id;
    let mut message = format!("could not tear down deployment {id} on {}:", subject.host);
    for line in failure_lines(subject, teardown) {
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
/// keys), its records copied to this machine first unless `discard_records`; its record goes only
/// when nothing failed, or with `forget`. A provider deployment is refused with `E-DEPLOY-013`,
/// sending nothing, unless `forget`.
pub(crate) fn run_destroy(
    id_or_prefix: &str,
    ssh_user: Option<&str>,
    ssh_key: Option<&Path>,
    forget: bool,
    discard_records: bool,
    accept_host_key: Option<&str>,
) -> Result<(), CliError> {
    let mut record = find_deployment(id_or_prefix)?.ok_or_else(|| {
        CliError::new(
            E_IO_003,
            format!("no deployment found with id '{id_or_prefix}'; check `mur deploy ls`"),
        )
    })?;
    // Everything below uses the record's *full* id, never the argument: a prefix names no
    // directory, unit or record.
    let id = record.deployment_id.clone();
    let id = &id;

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

    let user = ssh_user.unwrap_or(&record.ssh_user).to_string();
    let user = user.as_str();
    let key = ssh_key
        .map(|path| path.to_string_lossy().into_owned())
        .or_else(|| record.ssh_key.clone());

    // One SSH connection carries the whole teardown, its host key checked before any command. A
    // refused key sends nothing; an unreachable host fails every step, which the lines below
    // report. Until destroy returns, a caught signal ends `mur` by that signal once the `ssh` in
    // flight returns, the connection closed first.
    capsule_runtime::formation_launch::catch_launcher_signals().map_err(|error| {
        CliError::new(
            E_IO_003,
            format!("failed to catch SIGINT, SIGTERM and SIGHUP for the destroy: {error}"),
        )
    })?;
    let session = SshSession::new(&record.ip, user, key.as_deref())?;
    let login = Login {
        host: &record.ip,
        user,
        session: &session,
        elevation: elevation_for(user),
    };
    let expected: Vec<String> = record.host_key_fingerprint.iter().cloned().collect();
    let check = KeyCheck {
        expected: &expected,
        accept: accept_host_key,
        retry: Retry::Destroy { id },
    };
    let reached = match reach(&session, &check) {
        Ok(reached) => reached,
        Err(error) if error.code == E_DEPLOY_016 && forget => {
            forget_deployment(id)?;
            capsule_runtime::report_println!(
                "removed record {id} (--forget); its host presented another SSH host key, so \
                 nothing on {} was touched",
                record.ip
            );
            return Ok(());
        }
        Err(error) => return Err(error),
    };

    let plan = TeardownPlan {
        copy_records: !discard_records,
        shared: true,
    };
    let teardown = match reached {
        Reached::Up(presented) => {
            if record.host_key_fingerprint.is_none() || accept_host_key.is_some() {
                record.host_key_fingerprint = Some(presented.fingerprint);
                save_host_key_fingerprint(&record)?;
            }
            tear_down(&record, &login, plan)?
        }
        Reached::Unreachable(stderr) => Teardown::all_failed(&login.unreachable(stderr.as_bytes())),
    };
    let subject = Subject::of(&record, discard_records);
    for line in teardown_lines(&subject, &teardown) {
        capsule_runtime::report_println!("{line}");
    }
    if teardown.failures().is_empty() {
        forget_deployment(id)?;
        capsule_runtime::report_println!("removed record {id}");
        return Ok(());
    }
    if !forget {
        return Err(teardown_failure_error(&subject, &teardown));
    }
    for line in failure_lines(&subject, &teardown) {
        capsule_runtime::report_println!("{line}");
    }
    forget_deployment(id)?;
    capsule_runtime::report_println!(
        "removed record {id} (--forget); {} was not fully cleaned",
        record.ip
    );
    Ok(())
}

/// Whether destroy's connection to the host is up.
enum Reached {
    /// The master is up; the host presented this key, which the check accepted.
    Up(Presented),
    /// No connection: `ssh`'s stderr, as one `ssh` at `LogLevel=INFO` printed it.
    Unreachable(String),
}

/// Opens `session`'s connection once, the host key checked as `check` says: by the host-key probe
/// first when [`SshSession::choose_mode`] asks for it, then on the master. Prints the line about a
/// key the check pinned. A refused key is `E-DEPLOY-016`, nothing sent.
fn reach(session: &SshSession, check: &KeyCheck<'_>) -> Result<Reached, CliError> {
    if session.choose_mode(check.expected, check.accept.is_some())? == HostKeyMode::ProbeFirst {
        let checked = host_key::check_host_key(
            session.host(),
            session.user(),
            check.expected,
            check.accept,
            check.retry,
        );
        session.die_if_interrupted();
        match checked? {
            Checked::Trusted { note, .. } => {
                if let Some(note) = note {
                    capsule_runtime::report_eprintln!("{note}");
                }
            }
            Checked::Unreachable { last_line, .. } => return Ok(Reached::Unreachable(last_line)),
        }
    }
    let opened = session.try_open(check);
    if let Some(note) = session.take_note() {
        capsule_runtime::report_eprintln!("{note}");
    }
    match opened? {
        MasterAttempt::Up => Ok(session
            .presented()
            .map(Reached::Up)
            .unwrap_or_else(|| Reached::Unreachable(String::new()))),
        MasterAttempt::Failed(attempt) => Ok(Reached::Unreachable(attempt.stderr)),
    }
}

/// Writes `record`'s `host_key_fingerprint` into its entry in `deployments.json`.
fn save_host_key_fingerprint(record: &DeploymentRecord) -> Result<(), CliError> {
    let mut records = load_deployments()?;
    for entry in records
        .iter_mut()
        .filter(|entry| entry.deployment_id == record.deployment_id)
    {
        entry.host_key_fingerprint = record.host_key_fingerprint.clone();
    }
    save_deployments(&records)
}

/// One deployment a `--replace` deploy takes down ([`deployments_to_replace`]).
#[derive(Debug, Clone)]
pub(crate) struct Replaced {
    pub deployment_id: String,
    /// The port its forward and ufw steps act on: this machine's record's, else the one the host
    /// reported from root-written files; `None` sends neither step.
    pub port: Option<u16>,
    /// This machine's record of it, under whatever `--host` it was deployed.
    pub record: Option<DeploymentRecord>,
}

/// What a `--replace` deploy tears down, one per deployment id, in this order: this machine's
/// records on the literal `--host` (`on_host`), then each deployment the host itself reported
/// (`on_target`) that `on_host` does not hold. `records` are all of this machine's, so a
/// deployment recorded here under another `--host` brings its record, and with it its port.
pub(crate) fn deployments_to_replace(
    on_host: &[DeploymentRecord],
    on_target: &[HostDeployment],
    records: &[DeploymentRecord],
) -> Vec<Replaced> {
    let mut replaced: Vec<Replaced> = on_host
        .iter()
        .map(|record| Replaced {
            deployment_id: record.deployment_id.clone(),
            port: record_port(record).or_else(|| {
                on_target
                    .iter()
                    .find(|found| found.deployment_id == record.deployment_id)
                    .and_then(|found| found.port)
            }),
            record: Some(record.clone()),
        })
        .collect();
    for found in on_target {
        let id = &found.deployment_id;
        if replaced.iter().any(|r| &r.deployment_id == id) {
            continue;
        }
        let record = records.iter().find(|record| &record.deployment_id == id);
        replaced.push(Replaced {
            deployment_id: id.clone(),
            port: record.and_then(record_port).or(found.port),
            record: record.cloned(),
        });
    }
    replaced
}

/// Refuses, with [`provider_error`], a `--replace` deploy that would take over a deployment
/// recorded here under a provider other than `manual`: no client exists to take it down. Called
/// before the deploy changes anything on the host.
pub(crate) fn refuse_unmanaged(replaced: &[Replaced]) -> Result<(), CliError> {
    match replaced
        .iter()
        .filter_map(|deployment| deployment.record.as_ref())
        .find(|record| record.provider != "manual")
    {
        Some(record) => Err(provider_error(record)),
        None => Ok(()),
    }
}

/// Tears down every deployment in `replaced` on the host `login` reaches (the login a `--replace`
/// deploy checked, whatever host name or login a record holds) as [`run_destroy`] does, records
/// copied first to `~/.murmur/records/deployments/<id>/`, but keeps what the deployments on the
/// host share: the deployment that replaced them runs on it. Called once that deployment is
/// recorded, serving on `new_port`. A port it now uses keeps its rules ([`build_remove_script`]).
/// A deployment with no known port has its forward and ufw steps left out, and `print` is told no
/// firewall rule was touched. Each one recorded here is forgotten once nothing of it is left.
/// `print` receives the same lines `mur destroy` prints. The first deployment that cannot be taken
/// down entirely, its records copy included, stops it with `E-DEPLOY-013`, saying what is left and
/// how to remove it (by hand, for one this machine has no record of, with its firewall rules
/// unless its port is `new_port`); [`refuse_unmanaged`] has refused every record of another
/// provider before.
pub(crate) fn replace_deployments(
    login: &Login<'_>,
    replaced: &[Replaced],
    new_port: u16,
    mut print: impl FnMut(&str),
) -> Result<(), CliError> {
    let plan = TeardownPlan {
        copy_records: true,
        shared: false,
    };
    for deployment in replaced {
        let id = deployment.deployment_id.as_str();
        let teardown = tear_down_on(login, id, deployment.port, plan)?;
        let subject = Subject {
            id,
            host: login.host,
            port: deployment.port,
            discard_records: false,
        };
        for line in teardown_lines(&subject, &teardown) {
            print(&line);
        }
        if deployment.port.is_none() && teardown.never_ran().is_none() {
            print(&format!(
                "the port of {id} is unknown, so no port forwarding or ufw rule on {} was touched",
                login.host
            ));
        }
        if !teardown.failures().is_empty() {
            let copy_failed =
                matches!(teardown.copy, Outcome::Failed(_)) && teardown.never_ran().is_none();
            let error = match &deployment.record {
                Some(_) => {
                    let mut error = teardown_failure_error(&subject, &teardown);
                    if copy_failed {
                        error.message.push_str(&format!(
                            "\n  to remove it without keeping its records, run `mur destroy \
                             {id} --discard-records`"
                        ));
                    }
                    error
                }
                None => {
                    let mut message =
                        format!("could not tear down deployment {id} on {}:", login.host);
                    // `mur destroy` cannot name a deployment this machine has no record of.
                    let lines = match (&teardown.copy, copy_failed) {
                        (Outcome::Failed(reason), true) => {
                            let mut lines = vec![format!(
                                "could not copy the deployment's records to {}: {reason}; they \
                                 stay on {}",
                                subject.local_dir(),
                                login.host
                            )];
                            let mut rest = teardown.clone();
                            rest.copy = Outcome::Untouched;
                            lines.extend(failure_lines(&subject, &rest));
                            lines
                        }
                        _ => failure_lines(&subject, &teardown),
                    };
                    for line in lines {
                        message.push_str("\n  ");
                        message.push_str(&line);
                    }
                    message.push_str(
                        "\n  this machine holds no record of it, so `mur destroy` cannot name it; \
                         remove what is left by hand:",
                    );
                    let rules_port = deployment.port.filter(|port| *port != new_port);
                    for command in manual_teardown_commands(login, id, rules_port) {
                        message.push_str("\n    ");
                        message.push_str(&command);
                    }
                    CliError::new(E_DEPLOY_013, message)
                }
            };
            return Err(error);
        }
        if deployment.record.is_some() {
            forget_deployment(id)?;
            print(&format!("removed record {id}"));
        }
    }
    Ok(())
}

/// The commands a person runs to take down by hand the deployment `id` on the host `login`
/// reaches: what [`tear_down_on`] does but the records copy, so its records go uncopied (copy them
/// first with `scp` when they matter). With `port`, they first delete its DNAT rule and the `ufw`
/// rule its ledger entry says it added; without, they leave every firewall rule (a port another
/// deployment now uses, or one not known).
fn manual_teardown_commands(login: &Login<'_>, id: &str, port: Option<u16>) -> Vec<String> {
    let ssh = format!(
        "ssh {}@{} {}",
        login.user,
        login.host,
        login.elevation.person_prefix()
    );
    let unit = deploy_unit_name(id);
    let roost = deploy_roost_unit_name(id);
    let mut commands = vec![format!("{ssh}systemctl disable --now {unit} {roost}")];
    if let Some(port) = port {
        commands.push(format!(
            "{ssh}iptables -t nat -D PREROUTING {}",
            dnat_rule(port)
        ));
        // One double-quoted argument: `ssh` joins its arguments with spaces, so single quotes
        // alone are gone before the host's shell reads the `||`, which then runs `ufw` whatever
        // the test said, and without `sudo`.
        commands.push(format!(
            "ssh {}@{} \"{}sh -c 'test ! -f {HOST_LEDGER}/{id}/ufw-port || ufw delete allow \
             {port}/tcp'\"",
            login.user,
            login.host,
            login.elevation.person_prefix()
        ));
    }
    commands.extend([
        format!(
            "{ssh}rm -f {} {}",
            unit_file_path(&unit),
            unit_file_path(&roost)
        ),
        format!(
            "{ssh}rm -rf {} {} {} {HOST_LEDGER}/{id}",
            remote_deploy_dir(id),
            remote_state_dir(id),
            remote_records_group(id)
        ),
    ]);
    commands
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "dep_0193ab00000000000000000000c0ffee";

    /// The [`Teardown`] that [`build_stop_script`] and [`build_remove_script`] printed, both read
    /// from `stdout`; the copy, which is no script line, is [`Outcome::Untouched`].
    fn read_teardown_script(stdout: &str, stderr: &str) -> Teardown {
        let mut teardown = Teardown::all_failed("");
        teardown.copy = Outcome::Untouched;
        let mut steps = vec![TeardownStep::Service, TeardownStep::Roost];
        steps.extend(TeardownStep::REMOVE);
        read_steps(stdout, stderr, &steps, &mut teardown);
        teardown
    }

    #[test]
    fn the_teardown_script_is_pinned() {
        assert_eq!(
            build_stop_script(&deploy_unit_name(ID), &deploy_roost_unit_name(ID)),
            concat!(
                "one() { printf '%s' \"$1\" | tr '\\n' ' '; }; ",
                "stop() { u=$1; uf=$2; ",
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
                "if [ \"$ss\" = absent ]; then ss=removed; fi; ",
                "systemctl daemon-reload >/dev/null 2>&1; ",
                "else ss=\"failed $(one \"$out\")\"; fi; fi ;; esac; ",
                "systemctl reset-failed \"$u\" >/dev/null 2>&1; }; ",
                "stop 'mur-dep_0193ab00000000000000000000c0ffee.service' ",
                "'/etc/systemd/system/mur-dep_0193ab00000000000000000000c0ffee.service'; ",
                "echo \"service=$ss\"; ",
                "stop 'mur-dep_0193ab00000000000000000000c0ffee-roost.service' ",
                "'/etc/systemd/system/mur-dep_0193ab00000000000000000000c0ffee-roost.service'; ",
                "echo \"roost=$ss\"; exit 0",
            )
        );
        assert_eq!(
            build_copy_command(&remote_deploy_dir(ID)),
            concat!(
                "d='/root/mur-c0ffee'; rd=$(realpath -m \"$d\") && [ -n \"$rd\" ] ",
                "|| { echo \"cannot resolve $d with realpath\" >&2; exit 1; }; ",
                "g=\"/root/.murmur/records$rd\"; ",
                "[ -d \"$g\" ] || exit 3; ",
                "set --; [ -f /root/.murmur/keys/record-seal.pub ] ",
                "&& set -- -C /root/.murmur/keys record-seal.pub; ",
                "exec tar -cf - -C \"$g\" --no-wildcards-match-slash ",
                "--exclude='ses_*/home' --exclude='ses_*/tmp' . \"$@\"",
            )
        );
        let all = RemovePlan {
            stopped: true,
            remove_records: true,
            shared: true,
        };
        assert_eq!(
            build_remove_script(ID, Some(9000), all),
            concat!(
                "u='mur-dep_0193ab00000000000000000000c0ffee.service'; d='/root/mur-c0ffee'; ",
                "sd='/root/mur-c0ffee-state'; L='/root/.murmur-deploy'; e=\"$L\"/'dep_0193ab00000000000000000000c0ffee'; ",
                "rd=$(realpath -m \"$d\") && [ -n \"$rd\" ] ",
                "|| { echo \"cannot resolve $d with realpath\" >&2; exit 1; }; ",
                "g=\"/root/.murmur/records$rd\"; ",
                "one() { printf '%s' \"$1\" | tr '\\n' ' '; }; h=; ",
                // another deployment's port
                "k=; for x in \"$L\"/dep_*; do ",
                "[ -d \"$x\" ] && [ ! -L \"$x\" ] && [ \"$x\" != \"$e\" ] || continue; ",
                "m=\"$x/deployment.json\"; [ -f \"$m\" ] && [ ! -L \"$m\" ] ",
                "&& grep -qE '\"port\":9000[,}]' \"$m\" && { k=${x##*/}; break; }; done; ",
                // forward
                "if [ -n \"$k\" ]; then echo \"forward=kept $k\"; ",
                "elif command -v iptables >/dev/null 2>&1; then n=0; f=; ",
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
                "if [ -n \"$f\" ]; then echo \"forward=failed $(one \"$f\")\"; h=${h:-forward}; ",
                "elif [ \"$n\" -gt 0 ]; then echo \"forward=removed $n\"; ",
                "else echo forward=absent; fi; ",
                "else echo forward=absent; fi; ",
                // ufw
                "if [ -n \"$k\" ]; then ",
                "if [ -f \"$e/ufw-port\" ] && [ ! -L \"$e/ufw-port\" ]; then ",
                "if [ -e \"$L/$k/ufw-port\" ] ",
                "|| out=$(mv -f \"$e/ufw-port\" \"$L/$k/ufw-port\" 2>&1); then ",
                "echo \"ufw=kept $k\"; else echo \"ufw=failed $(one \"$out\")\"; h=${h:-ufw}; fi; ",
                "elif [ -d \"$e\" ]; then echo ufw=none; else echo \"ufw=kept $k\"; fi; ",
                "elif ! command -v ufw >/dev/null 2>&1; then echo ufw=none; ",
                "elif [ -d \"$e\" ] && [ ! -f \"$e/ufw-port\" ]; then echo ufw=none; ",
                "else a='Status: active'; ",
                "[ -d \"$e\" ] || a=$(LC_ALL=C ufw status 2>/dev/null | head -n 1); ",
                "if out=$(LC_ALL=C ufw delete allow 9000/tcp 2>&1); then s=0; else s=$?; fi; ",
                "case \"$out\" in *\"Could not delete non-existent rule\"*) echo ufw=absent ;; ",
                "*) if [ \"$s\" != 0 ]; then echo \"ufw=failed $(one \"$out\")\"; h=${h:-ufw}; ",
                "elif [ \"$a\" = 'Status: active' ]; then echo ufw=removed; ",
                "else echo ufw=removed-inactive; fi ;; esac; fi; ",
                // files
                "fr=; ff=; for p in \"$d\" \"$sd\"; do ",
                "if [ -e \"$p\" ] || [ -L \"$p\" ]; then ",
                "if out=$(rm -rf \"$p\" 2>&1); then fr=1; ",
                "else ff=\"${ff:+$ff; }$p: $(one \"$out\")\"; fi; fi; done; ",
                "if [ -n \"$ff\" ]; then fs=\"failed $ff\"; elif [ -n \"$fr\" ]; then fs=removed; ",
                "else fs=absent; fi; ",
                "case \"$fs\" in failed*) h=${h:-files} ;; esac; ",
                // sessions
                "n=0; sf=; c=; for j in /root/.murmur/running/*.json; do ",
                "[ -f \"$j\" ] && grep -qF \"$g/\" \"$j\" || continue; ",
                "if out=$(rm -f \"$j\" \"${j%.json}.control\" 2>&1); then n=$((n+1)); b=${j##*/}; ",
                "c=\"$c ${b%.json}\"; else sf=\"$out\"; fi; done; ",
                "for x in \"$g\"/ses_*; do b=${x##*/}; r=\"/root/.murmur/sessions/$b\"; ",
                "[ -d \"$x\" ] && [ -e \"$r\" ] || continue; ",
                "if out=$(rm -rf \"$r\" 2>&1); then ",
                "case \"$c \" in *\" $b \"*) ;; *) n=$((n+1)) ;; esac; else sf=\"$out\"; fi; done; ",
                "if [ -n \"$sf\" ]; then echo \"sessions=failed $(one \"$sf\")\"; ",
                "h=${h:-sessions}; ",
                "elif [ \"$n\" -gt 0 ]; then echo \"sessions=removed $n\"; ",
                "else echo sessions=absent; fi; ",
                // records
                "if [ -d \"$g\" ]; then if out=$(rm -rf \"$g\" 2>&1); then echo records=removed; ",
                "p=${g%/*}; while [ \"${p#/root/.murmur/records/}\" != \"$p\" ]; do ",
                "case \"${p##*/}\" in ses_*) break ;; esac; ",
                "rmdir \"$p\" 2>/dev/null || break; p=${p%/*}; done; ",
                "else echo \"records=failed $(one \"$out\")\"; h=${h:-records}; fi; ",
                "else echo records=absent; fi; ",
                // shared
                "if [ -n \"$h\" ]; then echo \"shared=failed held back: $h did not finish\"; ",
                "else o=; for x in /root/mur-*; do ",
                "[ -d \"$x\" ] && [ \"$x\" != \"$d\" ] || continue; ",
                "case \"${x##*/mur-}\" in ",
                "[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]) o=\"$o $x\" ;; esac; done; ",
                "for x in \"$L\"/dep_*; do ",
                "[ -d \"$x\" ] && [ \"$x\" != \"$e\" ] && o=\"$o $x\"; done; ",
                "if [ -n \"$o\" ]; then echo \"shared=kept$o\"; ",
                "elif [ ! -d \"$L\" ]; then echo shared=none; ",
                "else r=; sf=; ",
                "if [ -e \"$L/host/mur\" ] && [ -e /usr/local/bin/mur ]; then ",
                "if out=$(rm -f /usr/local/bin/mur 2>&1); then r=\"$r mur\"; ",
                "else sf=\"could not remove /usr/local/bin/mur: $out\"; fi; fi; ",
                "if [ -z \"$sf\" ] && [ -e \"$L/host/murmur-home\" ] && [ -e /root/.murmur ]; ",
                "then if out=$(rm -rf /root/.murmur 2>&1); then r=\"$r home\"; ",
                "else sf=\"could not remove /root/.murmur: $out\"; fi; fi; ",
                "if [ -z \"$sf\" ] && [ -f \"$L/host/route_localnet\" ]; then ",
                "v=$(head -n 1 \"$L/host/route_localnet\"); case \"$v\" in ''|*[!0-9]*) ;; ",
                "*) if out=$(sysctl -w \"net.ipv4.conf.all.route_localnet=$v\" 2>&1); then ",
                "r=\"$r route_localnet:$v\"; ",
                "else sf=\"could not set route_localnet back to $v: $out\"; fi ;; esac; fi; ",
                "if [ -z \"$sf\" ]; then if out=$(rm -rf \"$L\" 2>&1); then r=\"$r ledger\"; ",
                "else sf=\"could not remove $L: $out\"; fi; fi; ",
                "if [ -n \"$sf\" ]; then h=shared; ",
                "echo \"shared=failed $(one \"${r:+removed$r; }$sf\")\"; ",
                "else echo \"shared=removed$r\"; fi; fi; fi; ",
                // the ledger entry, then the files line
                "if [ -z \"$h\" ] && [ -e \"$e\" ] && ! out=$(rm -rf \"$e\" 2>&1); then ",
                "fs=\"failed $(one \"$out\")\"; fi; echo \"files=$fs\"; exit 0",
            )
        );
        assert_eq!(MAX_FORWARD_DELETES, 16);

        // Without a port the script sends no forward or ufw step.
        let portless = build_remove_script(ID, None, all);
        assert!(!portless.contains("iptables") && !portless.contains("ufw"));
        assert!(portless.contains("files=") && portless.contains("shared="));
        // ...so the teardown reads only the steps it sent, and a port-unknown --replace that
        // removed everything else fails nothing.
        use TeardownStep::{Files, Forward, Records, Sessions, Shared, Ufw};
        assert_eq!(remove_steps(None, false), [Files, Sessions, Records]);
        assert_eq!(remove_steps(None, true), [Files, Sessions, Records, Shared]);
        assert_eq!(remove_steps(Some(9000), true), TeardownStep::REMOVE);
        assert_eq!(
            remove_steps(Some(9000), false),
            [Forward, Ufw, Files, Sessions, Records]
        );
        let mut teardown = Teardown::all_failed("");
        teardown.service = Outcome::Changed(1);
        teardown.roost = Outcome::Absent;
        teardown.copy = Outcome::Absent;
        for step in [Forward, Ufw, Shared] {
            *teardown.outcome_mut(step) = Outcome::Untouched;
        }
        read_steps(
            "files=removed\nsessions=absent\nrecords=absent\n",
            "",
            &remove_steps(None, false),
            &mut teardown,
        );
        assert_eq!(teardown.failures(), []);

        // A service still running: nothing of its sessions, records or shared things is touched.
        let running = build_remove_script(
            ID,
            Some(9000),
            RemovePlan {
                stopped: false,
                ..all
            },
        );
        assert!(running.ends_with(concat!(
            "case \"$fs\" in failed*) h=${h:-files} ;; esac; echo \"files=$fs\"; ",
            "echo \"sessions=failed $u is still running\"; ",
            "echo \"records=failed $u is still running\"; ",
            "echo \"shared=failed $u is still running\"; exit 0",
        )));

        // Records not copied: the group stays, and shared is held back by it.
        let uncopied = build_remove_script(
            ID,
            Some(9000),
            RemovePlan {
                remove_records: false,
                ..all
            },
        );
        assert!(!uncopied.contains("rm -rf \"$g\""));
        assert!(uncopied.contains(
            "echo 'records=failed the records were not copied'; h=${h:-records}; \
             if [ -n \"$h\" ]; then echo \"shared=failed held back"
        ));

        // --replace: no shared step.
        let replace = build_remove_script(
            ID,
            Some(9000),
            RemovePlan {
                shared: false,
                ..all
            },
        );
        assert!(!replace.contains("shared=") && !replace.contains("/usr/local/bin/mur"));
        assert!(replace.ends_with(concat!(
            "else echo records=absent; fi; ",
            "if [ -z \"$h\" ] && [ -e \"$e\" ] && ! out=$(rm -rf \"$e\" 2>&1); then ",
            "fs=\"failed $(one \"$out\")\"; fi; echo \"files=$fs\"; exit 0",
        )));
    }

    #[test]
    fn the_teardown_reader_maps_every_status() {
        use Outcome::{
            Absent, Changed, ChangedInactive, Failed, Kept, Removed, SharedRemoved, Untouched,
        };
        let all = |stdout: &str| read_teardown_script(stdout, "");
        let failed = |text: &str| Failed(text.to_string());
        let removed = |items: &[&str]| SharedRemoved(items.iter().map(|i| i.to_string()).collect());
        let cases: Vec<(&str, &str, Teardown)> = vec![
            (
                "everything changed, the last deployment out",
                "service=stopped\nroost=stopped\nforward=removed 2\nufw=removed\nfiles=removed\n\
                 sessions=removed 3\nrecords=removed\n\
                 shared=removed mur home route_localnet:0 ledger\n",
                Teardown {
                    service: Changed(1),
                    roost: Changed(1),
                    copy: Untouched,
                    forward: Changed(2),
                    ufw: Changed(1),
                    files: Changed(1),
                    sessions: Changed(3),
                    records: Changed(1),
                    shared: removed(&["mur", "home", "route_localnet:0", "ledger"]),
                },
            ),
            (
                "everything already gone, no ufw, no ledger, motd before",
                "Welcome\nservice=absent\nroost=absent\nforward=absent\nufw=none\nfiles=absent\n\
                 sessions=absent\nrecords=absent\nshared=none\n",
                Teardown {
                    service: Absent,
                    roost: Absent,
                    copy: Untouched,
                    forward: Absent,
                    ufw: Untouched,
                    files: Absent,
                    sessions: Absent,
                    records: Absent,
                    shared: Untouched,
                },
            ),
            (
                "an ended capsule: its unit file removed",
                "service=removed\nroost=removed\nforward=removed 1\nufw=none\nfiles=removed\n\
                 sessions=removed 1\nrecords=removed\nshared=removed mur home ledger\n",
                Teardown {
                    service: Removed,
                    roost: Removed,
                    copy: Untouched,
                    forward: Changed(1),
                    ufw: Untouched,
                    files: Changed(1),
                    sessions: Changed(1),
                    records: Changed(1),
                    shared: removed(&["mur", "home", "ledger"]),
                },
            ),
            (
                "an inactive ufw, other deployments on the host",
                "service=stopped\nroost=absent\nforward=removed 1\nufw=removed-inactive\nfiles=removed\n\
                 sessions=absent\nrecords=removed\n\
                 shared=kept /root/mur-abc123 /root/.murmur-deploy/dep_x\n",
                Teardown {
                    service: Changed(1),
                    roost: Absent,
                    copy: Untouched,
                    forward: Changed(1),
                    ufw: ChangedInactive,
                    files: Changed(1),
                    sessions: Absent,
                    records: Changed(1),
                    shared: Kept("/root/mur-abc123 /root/.murmur-deploy/dep_x".to_string()),
                },
            ),
            (
                "ufw absent, failures quoted",
                "service=failed Failed to stop: denied \nroost=failed Unit stuck\nforward=failed sentinel: D refused\n\
                 ufw=absent\nfiles=failed\nsessions=failed rm: denied\n\
                 records=failed the records were not copied\n\
                 shared=failed held back: forward did not finish\n",
                Teardown {
                    service: failed("Failed to stop: denied"),
                    roost: failed("Unit stuck"),
                    copy: Untouched,
                    forward: failed("sentinel: D refused"),
                    ufw: Absent,
                    files: failed("(no output)"),
                    sessions: failed("rm: denied"),
                    records: failed("the records were not copied"),
                    shared: failed("held back: forward did not finish"),
                },
            ),
            (
                "garbled statuses",
                "service=maybe\nroost=gone\nforward=removed 0\nufw=none-ish\nfiles=removed 3\n\
                 sessions=removed 0\nrecords=kept\nshared=removed mur everything\n",
                Teardown {
                    service: failed("unreadable answer: service=maybe"),
                    roost: failed("unreadable answer: roost=gone"),
                    copy: Untouched,
                    forward: failed("unreadable answer: forward=removed 0"),
                    ufw: failed("unreadable answer: ufw=none-ish"),
                    files: failed("unreadable answer: files=removed 3"),
                    sessions: failed("unreadable answer: sessions=removed 0"),
                    records: failed("unreadable answer: records=kept"),
                    shared: failed("unreadable answer: shared=removed mur everything"),
                },
            ),
            (
                "statuses another step prints",
                "service=removed-inactive\nroost=none\nforward=none\nufw=stopped\nfiles=removed-inactive\n\
                 sessions=none\nrecords=none\nshared=kept\n",
                Teardown {
                    service: failed("unreadable answer: service=removed-inactive"),
                    roost: failed("unreadable answer: roost=none"),
                    copy: Untouched,
                    forward: failed("unreadable answer: forward=none"),
                    ufw: failed("unreadable answer: ufw=stopped"),
                    files: failed("unreadable answer: files=removed-inactive"),
                    sessions: failed("unreadable answer: sessions=none"),
                    records: failed("unreadable answer: records=none"),
                    shared: failed("unreadable answer: shared=kept"),
                },
            ),
            (
                "output cut off after the first line",
                "service=stopped\n",
                Teardown {
                    service: Changed(1),
                    roost: failed("no roost line; the host printed: service=stopped"),
                    copy: Untouched,
                    forward: failed("no forward line; the host printed: service=stopped"),
                    ufw: failed("no ufw line; the host printed: service=stopped"),
                    files: failed("no files line; the host printed: service=stopped"),
                    sessions: failed("no sessions line; the host printed: service=stopped"),
                    records: failed("no records line; the host printed: service=stopped"),
                    shared: failed("no shared line; the host printed: service=stopped"),
                },
            ),
        ];
        for (name, stdout, expected) in cases {
            assert_eq!(all(stdout), expected, "{name}");
        }

        // Nothing at all: every script step names its missing line; the copy is no script line.
        let nothing = all("");
        for (step, outcome) in nothing.steps() {
            let expected = match step {
                TeardownStep::Copy => Untouched,
                step => failed(&format!("no {} line; the host printed nothing", step.key())),
            };
            assert_eq!(*outcome, expected, "{step:?}");
        }

        // A refusing sudo prints on stderr only; every script step quotes it.
        let refused = read_teardown_script("", "sudo: a password is required\n");
        assert_eq!(
            refused.service,
            failed("no service line; the host printed: sudo: a password is required")
        );
        assert_eq!(refused.failures().len(), 8);
    }
}
