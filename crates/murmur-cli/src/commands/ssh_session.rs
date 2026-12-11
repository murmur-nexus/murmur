//! The one SSH connection a `mur deploy run` or `mur destroy` sends everything through.
//!
//! [`SshSession`] opens an OpenSSH control master (`ssh -f -N -o ControlMaster=yes`) to the
//! login, its socket in a private `0700` directory under the temp dir, and builds every later
//! `ssh` and `scp` of the command as a client of that master (`ControlMaster=no`, the same
//! `ControlPath`). Opening the master is the SSH readiness probe, and the host key is checked on
//! it exactly as [`host_key::check_host_key`] checks it: a refused key is `E-DEPLOY-016` before
//! any command goes through the master. The master is closed, and the directory removed, when
//! the session closes or drops.
//!
//! A client whose master is gone connects on its own, with the same strict host-key options.

use std::cell::{Cell, RefCell};
use std::fs::{File, OpenOptions};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

use capsule_runtime::formation_launch::caught_signal;

use super::deploy::E_DEPLOY_003;
use super::host_key::{self, Checked, Presented, ProbeReading, Retry};
use crate::error::{CliError, E_IO_003};

/// How long a master lives without clients once `mur` is gone without closing it (a `SIGKILL`).
const CONTROL_PERSIST_SECS: u32 = 120;
/// How long [`SshSession::close`] waits for the master to remove its socket after `-O exit`.
const CLOSE_BOUND: Duration = Duration::from_secs(5);
/// How often a wait in this module looks again.
const POLL: Duration = Duration::from_millis(20);
/// The longest a readiness back-off sleeps before it looks for a caught signal.
const SLEEP_SLICE: Duration = Duration::from_millis(250);
/// The longest temp dir a session's directory goes in. `ssh` binds `<temp>/mur-ssh-XXXXXX/m` with
/// 17 more bytes of its own on the end, and macOS holds a Unix socket path in 104 bytes, the NUL
/// included.
const MAX_TEMP_DIR_BYTES: usize = 69;

/// One run of the SSH readiness probe: `ssh`'s exit status (`None` when a signal ended it), stdout
/// and stderr.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SshAttempt {
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// How the master checks the host's key, decided before it connects ([`host_key_mode`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostKeyMode {
    /// [`host_key::check_host_key`]'s probe runs first; the master then checks strictly.
    ProbeFirst,
    /// Nothing pins a key for the host: the master accepts a new key into a scratch file
    /// (`accept-new`), which is then pinned as the probe pins it.
    FirstContact,
    /// `~/.murmur/known_hosts` pins the key the record holds: the master checks strictly.
    Pinned,
}

/// Which [`HostKeyMode`] a session opens with. `pinned` holds the fingerprint of each line of
/// `~/.murmur/known_hosts` for the host's known-hosts name (`None` for a line whose key cannot be
/// read), `expected` the fingerprints this machine's deployment records hold for the host, and
/// `accept` whether `--accept-host-key` was given.
pub(crate) fn host_key_mode(
    pinned: &[Option<String>],
    expected: &[String],
    accept: bool,
) -> HostKeyMode {
    if accept {
        return HostKeyMode::ProbeFirst;
    }
    if pinned.is_empty() && expected.is_empty() {
        return HostKeyMode::FirstContact;
    }
    let agree = |line: &Option<String>| {
        line.as_deref()
            .is_some_and(|fp| expected.iter().all(|record| record == fp))
    };
    if !pinned.is_empty() && pinned.iter().all(agree) {
        HostKeyMode::Pinned
    } else {
        HostKeyMode::ProbeFirst
    }
}

/// What the master's host-key check is held to: the fingerprints deployment records hold for the
/// host, the fingerprint `--accept-host-key` named, and the command a refusal gives.
#[derive(Debug, Clone, Copy)]
pub(crate) struct KeyCheck<'a> {
    pub expected: &'a [String],
    pub accept: Option<&'a str>,
    pub retry: Retry<'a>,
}

/// One try at opening the master.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MasterAttempt {
    /// The master is up and the host key was checked on it.
    Up,
    /// `ssh` failed before or at the login: its exit status and what it printed at `LogLevel`
    /// `INFO`, for [`super::deploy`]'s readiness classes.
    Failed(SshAttempt),
}

/// The `-o` options and key every client `ssh` and `scp` of deploy and destroy passes: a strict
/// host-key check ([`host_key::strict_options`]), `log_level`, a 10 s connect bound, `BatchMode`
/// (no command stops at a password or passphrase prompt) and `-i <key>` when given.
pub(crate) fn ssh_options(key: Option<&str>, log_level: &str) -> Vec<String> {
    let mut args: Vec<String> = host_key::strict_options().to_vec();
    args.extend(
        [
            format!("LogLevel={log_level}"),
            "ConnectTimeout=10".to_string(),
            "BatchMode=yes".to_string(),
        ]
        .into_iter()
        .flat_map(|option| ["-o".to_string(), option]),
    );
    if let Some(key) = key {
        args.push("-i".into());
        args.push(key.to_string());
    }
    args
}

/// The arguments of one `ssh` that runs `command` as `user@host` with no master and no session:
/// [`ssh_options`] at `LogLevel=ERROR` (the strict host-key check against the known-hosts files,
/// `BatchMode`, the 10 s connect bound, `-i <key>`), `ControlMaster=no` and `ControlPath=none`, so
/// it neither opens nor joins a master, even one this machine's SSH config names, and
/// `UpdateHostKeys=no`, so it never writes a known-hosts file. For a read that needs no
/// [`SshSession`], such as `mur deploy ls` asking whether a capsule ended.
pub(crate) fn one_shot_args(
    host: &str,
    user: &str,
    key: Option<&str>,
    command: &str,
) -> Vec<String> {
    let mut args = ssh_options(key, "ERROR");
    for option in ["ControlMaster=no", "ControlPath=none", "UpdateHostKeys=no"] {
        args.push("-o".to_string());
        args.push(option.to_string());
    }
    args.push(format!("{user}@{host}"));
    args.push(command.to_string());
    args
}

/// A [`one_shot_args`] `ssh`, stdin closed.
pub(crate) fn one_shot_command(
    host: &str,
    user: &str,
    key: Option<&str>,
    command: &str,
) -> Command {
    let mut ssh = Command::new("ssh");
    ssh.args(one_shot_args(host, user, key, command))
        .stdin(Stdio::null());
    ssh
}

/// `log` without OpenSSH's `debug1:`–`debug3:` lines: what the same `ssh` prints at `LogLevel`
/// `INFO`.
pub(crate) fn without_debug(log: &str) -> String {
    log.lines()
        .filter(|line| {
            !["debug1:", "debug2:", "debug3:"]
                .iter()
                .any(|prefix| line.starts_with(prefix))
        })
        .map(|line| format!("{line}\n"))
        .collect()
}

/// Where a session's directory is made: `temp`, or `/tmp` when `ssh` cannot take a socket under
/// `temp`: a path too long to bind, or one with a character `-o ControlPath=` reads as syntax.
fn control_parent(temp: &Path) -> &Path {
    let usable = temp.to_str().is_some_and(|path| {
        path.len() <= MAX_TEMP_DIR_BYTES
            && !path.contains(|c: char| c.is_whitespace() || "%$\"'\\".contains(c))
    });
    if usable {
        temp
    } else {
        Path::new("/tmp")
    }
}

/// The connection to one login on one host that every `ssh` and `scp` of a deploy or destroy goes
/// through. It owns the private directory that holds the master's socket (`m`), its log
/// (`master.log`) and a first contact's scratch known-hosts file.
pub(crate) struct SshSession {
    dir: tempfile::TempDir,
    host: String,
    user: String,
    key: Option<String>,
    mode: Cell<HostKeyMode>,
    presented: RefCell<Option<Presented>>,
    note: RefCell<Option<String>>,
    /// Whether a caught signal ends `mur` by that signal after the client in flight returns.
    raise_on_signal: Cell<bool>,
    closed: Cell<bool>,
}

impl SshSession {
    /// A session for `user@host` with `key` (the agent and default keys when `None`), its private
    /// directory made, no connection yet. The master checks the host key strictly until
    /// [`Self::choose_mode`] says otherwise. A caught signal ends `mur` until
    /// [`Self::hand_signals_to_caller`].
    pub(crate) fn new(host: &str, user: &str, key: Option<&str>) -> Result<Self, CliError> {
        let temp = std::env::temp_dir();
        let parent = control_parent(&temp);
        let dir = tempfile::Builder::new()
            .prefix("mur-ssh-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in(parent)
            .map_err(|e| {
                CliError::new(
                    E_IO_003,
                    format!(
                        "failed to create a private directory in {}: {e}",
                        parent.display()
                    ),
                )
            })?;
        Ok(Self {
            dir,
            host: host.to_string(),
            user: user.to_string(),
            key: key.map(str::to_string),
            mode: Cell::new(HostKeyMode::Pinned),
            presented: RefCell::new(None),
            note: RefCell::new(None),
            raise_on_signal: Cell::new(true),
            closed: Cell::new(false),
        })
    }

    pub(crate) fn host(&self) -> &str {
        &self.host
    }

    pub(crate) fn user(&self) -> &str {
        &self.user
    }

    fn login(&self) -> String {
        format!("{}@{}", self.user, self.host)
    }

    /// `<dir>/m`, the master's socket: short, so the path stays under macOS's 104-byte limit.
    fn socket(&self) -> PathBuf {
        self.dir.path().join("m")
    }

    fn log_path(&self) -> PathBuf {
        self.dir.path().join("master.log")
    }

    fn scratch(&self) -> PathBuf {
        self.dir.path().join("known_hosts.new")
    }

    fn control_options(&self) -> [String; 4] {
        [
            "-o".to_string(),
            "ControlMaster=no".to_string(),
            "-o".to_string(),
            format!("ControlPath={}", self.socket().display()),
        ]
    }

    /// The master's arguments in the current [`HostKeyMode`]: backgrounded once logged in (`-f`),
    /// no command (`-N`), at `LogLevel=DEBUG1` so its log names the key the host presented.
    pub(crate) fn master_args(&self) -> Vec<String> {
        let mut options = vec![
            "ControlMaster=yes".to_string(),
            format!("ControlPath={}", self.socket().display()),
            format!("ControlPersist={CONTROL_PERSIST_SECS}"),
            // Ctrl-C cannot end a hung connection, so the master gives one up itself, and with
            // it every client.
            "ServerAliveInterval=15".to_string(),
            "LogLevel=DEBUG1".to_string(),
        ];
        if self.mode.get() == HostKeyMode::FirstContact {
            let mut files = vec![self.scratch()];
            files.extend(host_key::known_hosts_files());
            options.extend([
                "StrictHostKeyChecking=accept-new".to_string(),
                "HashKnownHosts=no".to_string(),
                host_key::known_hosts_option(&files),
            ]);
        } else {
            options.extend([
                "StrictHostKeyChecking=yes".to_string(),
                host_key::known_hosts_option(&host_key::known_hosts_files()),
            ]);
        }
        options.extend(["ConnectTimeout=10".to_string(), "BatchMode=yes".to_string()]);
        let mut args = vec!["-f".to_string(), "-N".to_string()];
        args.extend(
            options
                .into_iter()
                .flat_map(|option| ["-o".to_string(), option]),
        );
        if let Some(key) = &self.key {
            args.push("-i".into());
            args.push(key.clone());
        }
        args.push(self.login());
        args
    }

    /// The arguments of a client `ssh` that runs `command` through the master.
    pub(crate) fn client_args(&self, command: &str) -> Vec<String> {
        let mut args = ssh_options(self.key.as_deref(), "ERROR");
        args.extend(self.control_options());
        args.push(self.login());
        args.push(command.to_string());
        args
    }

    /// The arguments of a client `scp` that copies `local` to `remote` through the master, `-r`
    /// when `recursive`.
    pub(crate) fn scp_args(&self, local: &str, remote: &str, recursive: bool) -> Vec<String> {
        let mut args = ssh_options(self.key.as_deref(), "ERROR");
        args.extend(self.control_options());
        if recursive {
            args.push("-r".to_string());
        }
        args.push(local.to_string());
        args.push(format!("{}:{remote}", self.login()));
        args
    }

    /// The client `ssh` that runs `command` on the host, stdin closed.
    pub(crate) fn command(&self, command: &str) -> Command {
        let mut ssh = Command::new("ssh");
        ssh.args(self.client_args(command)).stdin(Stdio::null());
        ssh
    }

    /// Runs `command` on the host and hands back its status, stdout and stderr whatever the
    /// status. Fails only when `ssh` cannot be started.
    pub(crate) fn output(&self, command: &str) -> Result<Output, CliError> {
        self.run(self.command(command))
    }

    /// [`Self::output`] with the client in a process group of its own, so a terminal's Ctrl-C
    /// does not end it: a killed client leaves its command running on the host.
    pub(crate) fn output_to_completion(&self, command: &str) -> Result<Output, CliError> {
        let mut ssh = self.command(command);
        ssh.process_group(0);
        self.run(ssh)
    }

    fn run(&self, mut ssh: Command) -> Result<Output, CliError> {
        let output = ssh
            .output()
            .map_err(|e| CliError::new(E_IO_003, format!("ssh exec: {e}")));
        self.die_if_interrupted();
        output
    }

    /// Copies `local` to `remote` as the login user, `-r` when `recursive`. A non-zero exit is
    /// `E-DEPLOY-003` quoting `scp`'s stderr, or `E-DEPLOY-016` when its host-key check failed.
    pub(crate) fn upload(
        &self,
        local: &Path,
        remote: &str,
        recursive: bool,
    ) -> Result<(), CliError> {
        let output = Command::new("scp")
            .args(self.scp_args(&local.to_string_lossy(), remote, recursive))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| CliError::new(E_IO_003, format!("scp: {e}")));
        self.die_if_interrupted();
        let output = output?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if host_key::verification_failed(&stderr) {
                return Err(host_key::verification_failed_error(&stderr));
            }
            return Err(CliError::new(
                E_DEPLOY_003,
                format!(
                    "scp upload to {}:{remote} failed: {}",
                    self.login(),
                    stderr.trim()
                ),
            ));
        }
        Ok(())
    }

    /// The name `ssh` looks the host up by in known-hosts files, as `ssh -G` resolves it for this
    /// login and these options: `hostkeyalias` when set, else `hostname`, as `[name]:port` for a
    /// port other than 22. `None` when `ssh -G` fails or names no host.
    fn known_hosts_name(&self) -> Option<String> {
        let output = Command::new("ssh")
            .arg("-G")
            .args(ssh_options(self.key.as_deref(), "ERROR"))
            .arg(self.login())
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        self.die_if_interrupted();
        let output = output.ok().filter(|output| output.status.success())?;
        let text = String::from_utf8_lossy(&output.stdout);
        let value = |key: &str| {
            text.lines().find_map(|line| {
                let (k, v) = line.split_once(' ')?;
                (k == key).then(|| v.trim().to_string())
            })
        };
        let name = value("hostkeyalias")
            .filter(|alias| !alias.is_empty() && alias != "none")
            .or_else(|| value("hostname"))?;
        Some(match value("port").as_deref() {
            None | Some("22") => name,
            Some(port) => format!("[{name}]:{port}"),
        })
    }

    /// Decides, from `~/.murmur/known_hosts` and the records' fingerprints, how the master checks
    /// the host key ([`host_key_mode`]), and sets it. With [`HostKeyMode::ProbeFirst`] the caller
    /// runs [`host_key::check_host_key`] before opening the master.
    pub(crate) fn choose_mode(
        &self,
        expected: &[String],
        accept: bool,
    ) -> Result<HostKeyMode, CliError> {
        let mode = if accept {
            HostKeyMode::ProbeFirst
        } else {
            match self.known_hosts_name() {
                Some(name) => {
                    host_key_mode(&host_key::pinned_fingerprints(&name)?, expected, false)
                }
                None => HostKeyMode::ProbeFirst,
            }
        };
        self.mode.set(mode);
        Ok(mode)
    }

    /// The key the host presented on the master, once it is up.
    pub(crate) fn presented(&self) -> Option<Presented> {
        self.presented.borrow().clone()
    }

    /// The stderr line about a key the master's check pinned (a first contact), once.
    pub(crate) fn take_note(&self) -> Option<String> {
        self.note.borrow_mut().take()
    }

    /// Opens the master once. Before any command goes through it, the host key it saw is held to
    /// `check` by [`host_key::conclude`]: a refusal closes it and is `E-DEPLOY-016`; a first
    /// contact pins the key and leaves its line for [`Self::take_note`]. A master that is already
    /// up is closed first.
    pub(crate) fn try_open(&self, check: &KeyCheck<'_>) -> Result<MasterAttempt, CliError> {
        self.close_master();
        let log = open_private(&self.log_path())?;
        let mode = self.mode.get();
        if mode == HostKeyMode::FirstContact {
            open_private(&self.scratch())?;
        }
        let stderr = log
            .try_clone()
            .map_err(|e| CliError::new(E_IO_003, format!("master.log: {e}")))?;
        let mut ssh = Command::new("ssh");
        ssh.args(self.master_args())
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(stderr))
            // The backgrounded master holds none of `mur`'s descriptors, and a terminal's Ctrl-C
            // does not reach it: `mur` ends it.
            .process_group(0);
        let status = ssh.spawn().and_then(|child| self.await_login(child));
        self.die_if_interrupted();
        let status = status
            .map_err(|e| CliError::new(E_IO_003, format!("ssh: {e}")))?
            .code();
        let text = std::fs::read_to_string(self.log_path()).map_err(|e| {
            CliError::new(
                E_IO_003,
                format!("failed to read {}: {e}", self.log_path().display()),
            )
        })?;
        let failed = || {
            MasterAttempt::Failed(SshAttempt {
                status,
                stdout: String::new(),
                stderr: without_debug(&text),
            })
        };
        let reading = host_key::read_probe(status, &text);
        if matches!(reading, ProbeReading::Unreachable { .. }) {
            self.close_master();
            return Ok(failed());
        }
        let added = if mode == HostKeyMode::FirstContact {
            host_key::scratch_lines(&self.scratch())?
        } else {
            Vec::new()
        };
        let checked = host_key::conclude(
            &self.host,
            reading,
            status,
            &added,
            check.expected,
            check.accept,
            check.retry,
        );
        let presented = match checked {
            Ok(Checked::Trusted { presented, note }) => {
                if note.is_some() {
                    *self.note.borrow_mut() = note;
                }
                presented
            }
            Ok(Checked::Unreachable { .. }) => {
                self.close_master();
                return Ok(failed());
            }
            Err(error) => {
                self.close_master();
                return Err(error);
            }
        };
        if mode == HostKeyMode::FirstContact {
            // Pinned now: a later attempt checks strictly.
            self.mode.set(HostKeyMode::Pinned);
        }
        *self.presented.borrow_mut() = Some(presented);
        if status == Some(0) {
            Ok(MasterAttempt::Up)
        } else {
            self.close_master();
            Ok(failed())
        }
    }

    /// Waits for the `ssh -f` that opens the master to exit. A caught signal the session acts on
    /// kills it and ends `mur`: it can sit in a login for as long as the host or the SSH agent
    /// does not answer, and no Ctrl-C reaches it.
    fn await_login(&self, mut child: Child) -> std::io::Result<ExitStatus> {
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(status);
            }
            if self.raise_on_signal.get() && caught_signal().is_some() {
                let _ = child.kill();
                let _ = child.wait();
                self.die_if_interrupted();
            }
            std::thread::sleep(POLL);
        }
    }

    /// The readiness attempt of a master that is up: `command` run through it. Its stderr is led
    /// by what the master printed at `LogLevel=INFO` before the login (a server's `Banner`), as a
    /// single `ssh` at that level would have printed it.
    pub(crate) fn ready_attempt(&self, command: &str) -> Result<SshAttempt, CliError> {
        let output = self.output(command)?;
        let log = std::fs::read_to_string(self.log_path()).unwrap_or_default();
        let banner: String = without_debug(&log)
            .lines()
            .filter(|line| !line.starts_with("Authenticated to "))
            .map(|line| format!("{line}\n"))
            .collect();
        Ok(SshAttempt {
            status: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: banner + &String::from_utf8_lossy(&output.stderr),
        })
    }

    /// Sleeps `duration` in slices of at most [`SLEEP_SLICE`], acting on a caught signal after
    /// each.
    pub(crate) fn sleep(&self, duration: Duration) {
        let end = Instant::now() + duration;
        loop {
            self.die_if_interrupted();
            let now = Instant::now();
            if now >= end {
                return;
            }
            std::thread::sleep((end - now).min(SLEEP_SLICE));
        }
    }

    /// From now on a caught signal is the caller's to act on (deploy's `E-DEPLOY-014` and
    /// cleanup); the session no longer ends `mur` by it.
    pub(crate) fn hand_signals_to_caller(&self) {
        self.die_if_interrupted();
        self.raise_on_signal.set(false);
    }

    /// When a signal was caught and the session still acts on signals: closes the session and
    /// ends `mur` by that signal, printing nothing, as the signal's default action would have.
    pub(crate) fn die_if_interrupted(&self) {
        if !self.raise_on_signal.get() {
            return;
        }
        let Some(signal) = caught_signal() else {
            return;
        };
        self.close();
        // SAFETY: `signal` and `raise` take integers and dereference nothing. The disposition is
        // restored to the default first, so the raised signal ends the process.
        unsafe {
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
        std::process::exit(128 + signal);
    }

    /// Ends the master, if one is up: `ssh -O exit`, then waits up to [`CLOSE_BOUND`] for its
    /// socket to go, else kills the pid `ssh -O check` reports.
    fn close_master(&self) {
        let socket = self.socket();
        if !socket.exists() {
            return;
        }
        let control = |op: &str| {
            Command::new("ssh")
                .args(["-O", op, "-o"])
                .arg(format!("ControlPath={}", socket.display()))
                .arg(self.login())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .output()
        };
        let _ = control("exit");
        let deadline = Instant::now() + CLOSE_BOUND;
        while socket.exists() && Instant::now() < deadline {
            std::thread::sleep(POLL);
        }
        if socket.exists() {
            if let Some(pid) = control("check")
                .ok()
                .and_then(|output| master_pid(&String::from_utf8_lossy(&output.stderr)))
            {
                // SAFETY: `kill` takes integers and dereferences nothing; `pid` is the master
                // `ssh -O check` named, never 0 or negative.
                unsafe {
                    libc::kill(pid, libc::SIGTERM);
                }
            }
            let _ = std::fs::remove_file(&socket);
        }
    }

    /// Ends the master and removes the session's directory. Idempotent; [`Drop`] calls it.
    pub(crate) fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        self.close_master();
        let _ = std::fs::remove_dir_all(self.dir.path());
    }
}

impl Drop for SshSession {
    fn drop(&mut self) {
        self.close();
    }
}

/// The pid in `ssh -O check`'s `Master running (pid=N)`.
fn master_pid(text: &str) -> Option<libc::pid_t> {
    let rest = &text[text.find("(pid=")? + 5..];
    let pid: libc::pid_t = rest[..rest.find(')')?].parse().ok()?;
    (pid > 0).then_some(pid)
}

/// Creates or empties `path`, `0600`.
fn open_private(path: &Path) -> Result<File, CliError> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| {
            CliError::new(
                E_IO_003,
                format!("failed to create {}: {e}", path.display()),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FP_A: &str = "SHA256:kzr/y9EcuycCNU29fZzIaBMOyFCYpURfcG/V8p92o8k";
    const FP_B: &str = "SHA256:TN555rQ53BTzdLQziEYXbxwz3tKuKPjYOJ1gIgqZ8ao";

    /// The four rows of the decision taken before connecting.
    #[test]
    fn the_host_key_mode_follows_the_pins_the_record_and_the_accept_flag() {
        let a = || Some(FP_A.to_string());
        // (row, pinned fingerprints, record fingerprints, --accept-host-key, mode)
        type Row = (
            &'static str,
            Vec<Option<String>>,
            Vec<String>,
            bool,
            HostKeyMode,
        );
        let rows: Vec<Row> = vec![
            (
                "accept",
                vec![a()],
                vec![FP_A.into()],
                true,
                HostKeyMode::ProbeFirst,
            ),
            (
                "accept, nothing pinned",
                vec![],
                vec![],
                true,
                HostKeyMode::ProbeFirst,
            ),
            (
                "first contact",
                vec![],
                vec![],
                false,
                HostKeyMode::FirstContact,
            ),
            (
                "pinned, no record",
                vec![a()],
                vec![],
                false,
                HostKeyMode::Pinned,
            ),
            (
                "pinned, record agrees",
                vec![a(), a()],
                vec![FP_A.into()],
                false,
                HostKeyMode::Pinned,
            ),
            (
                "record, no pin",
                vec![],
                vec![FP_A.into()],
                false,
                HostKeyMode::ProbeFirst,
            ),
            (
                "pin differs from record",
                vec![a()],
                vec![FP_B.into()],
                false,
                HostKeyMode::ProbeFirst,
            ),
            (
                "pins of two key types, no record",
                vec![a(), Some(FP_B.into())],
                vec![],
                false,
                HostKeyMode::Pinned,
            ),
            (
                "one of two pins differs from the record",
                vec![a(), Some(FP_B.into())],
                vec![FP_A.into()],
                false,
                HostKeyMode::ProbeFirst,
            ),
            (
                "unreadable pin",
                vec![None],
                vec![],
                false,
                HostKeyMode::ProbeFirst,
            ),
        ];
        for (row, pinned, expected, accept, mode) in rows {
            assert_eq!(host_key_mode(&pinned, &expected, accept), mode, "{row}");
        }
    }

    /// The master opens the shared connection with the row's host-key options; every client goes
    /// through its socket and never opens a master of its own; nothing turns the check off.
    #[test]
    fn master_and_client_arguments_are_pinned() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().join("my home");
        std::fs::create_dir(&home).unwrap();
        let _guard = crate::config::test_env::EnvGuard::set_up(&home, &std::env::temp_dir());
        let h = home.display();
        let known = format!(
            "UserKnownHostsFile=\"{h}/.murmur/known_hosts\" \"{h}/.ssh/known_hosts\" \
             \"{h}/.ssh/known_hosts2\""
        );
        let session = SshSession::new("203.0.113.9", "ubuntu", Some("/k")).unwrap();
        let dir = session.dir.path().to_path_buf();
        assert!(dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("mur-ssh-"));
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let control_path = format!("ControlPath={}/m", dir.display());
        let has = |args: &[String], option: &str| args.iter().any(|a| a == option);

        let strict = session.master_args();
        session.mode.set(HostKeyMode::FirstContact);
        let first = session.master_args();
        for args in [&strict, &first] {
            assert_eq!(&args[..2], ["-f", "-N"], "{args:?}");
            for option in [
                "ControlMaster=yes",
                control_path.as_str(),
                "ControlPersist=120",
                "ServerAliveInterval=15",
                "LogLevel=DEBUG1",
                "ConnectTimeout=10",
                "BatchMode=yes",
            ] {
                assert!(has(args, option), "{option}: {args:?}");
            }
            assert_eq!(args.last().map(String::as_str), Some("ubuntu@203.0.113.9"));
            assert!(args.windows(2).any(|w| w == ["-i", "/k"]), "{args:?}");
        }
        assert!(has(&strict, "StrictHostKeyChecking=yes"), "{strict:?}");
        assert!(has(&strict, &known), "{strict:?}");
        assert!(has(&first, "StrictHostKeyChecking=accept-new"), "{first:?}");
        assert!(has(&first, "HashKnownHosts=no"), "{first:?}");
        assert!(
            has(
                &first,
                &format!(
                    "UserKnownHostsFile={}/known_hosts.new {}",
                    dir.display(),
                    known.trim_start_matches("UserKnownHostsFile=")
                )
            ),
            "{first:?}"
        );

        let ssh = session.client_args("true");
        let scp = session.scp_args("/l", "/r", true);
        for args in [&ssh, &scp] {
            for option in [
                "ControlMaster=no",
                control_path.as_str(),
                "StrictHostKeyChecking=yes",
                known.as_str(),
                "LogLevel=ERROR",
                "BatchMode=yes",
            ] {
                assert!(has(args, option), "{option}: {args:?}");
            }
            for absent in ["-f", "-N", "-M"] {
                assert!(!has(args, absent), "{absent}: {args:?}");
            }
            assert!(
                !args.iter().any(|a| a.starts_with("ControlPersist")),
                "{args:?}"
            );
        }
        assert_eq!(&ssh[ssh.len() - 2..], ["ubuntu@203.0.113.9", "true"]);
        assert!(has(&scp, "-r"), "{scp:?}");
        assert_eq!(
            scp.last().map(String::as_str),
            Some("ubuntu@203.0.113.9:/r")
        );

        // The host-key probe: no authentication, no shared connection, a scratch file first.
        let scratch = home.join(".murmur/.known_hosts-probe-x");
        let host_key_probe = host_key::probe_args("ubuntu", "203.0.113.9", &scratch, false);
        let accept_probe = host_key::probe_args("ubuntu", "203.0.113.9", &scratch, true);
        assert!(
            has(
                &host_key_probe,
                &format!(
                    "UserKnownHostsFile=\"{}\" {}",
                    scratch.display(),
                    known.trim_start_matches("UserKnownHostsFile=")
                )
            ),
            "{host_key_probe:?}"
        );
        assert!(
            has(
                &accept_probe,
                &format!("GlobalKnownHostsFile=\"{}\"", scratch.display())
            ),
            "{accept_probe:?}"
        );
        for probe in [&host_key_probe, &accept_probe] {
            for option in [
                "StrictHostKeyChecking=accept-new",
                "PubkeyAuthentication=no",
                "PasswordAuthentication=no",
                "KbdInteractiveAuthentication=no",
                "HostbasedAuthentication=no",
                "GSSAPIAuthentication=no",
                "LogLevel=DEBUG1",
                "ControlMaster=no",
                "ControlPath=none",
            ] {
                assert!(has(probe, option), "{option}: {probe:?}");
            }
            assert!(!has(probe, "-i"), "{probe:?}");
        }
        for args in [&strict, &first, &ssh, &scp, &host_key_probe, &accept_probe] {
            // Every host-key check is `yes` or `accept-new`; no known-hosts file is the null device.
            assert!(
                args.iter()
                    .all(|a| match a.strip_prefix("StrictHostKeyChecking=") {
                        Some(value) => value == "yes" || value == "accept-new",
                        None => !a.contains("/dev/null"),
                    }),
                "{args:?}"
            );
        }
        session.close();
        assert!(!dir.exists());

        // The socket stays under `$TMPDIR` only where `ssh` can bind and name it there.
        let longest = format!("/{}", "t".repeat(MAX_TEMP_DIR_BYTES - 1));
        for temp in ["/tmp", "/var/folders/ab/cdef/T/", longest.as_str()] {
            assert_eq!(control_parent(Path::new(temp)), Path::new(temp), "{temp}");
        }
        let too_long = format!("{longest}t");
        for temp in [
            too_long.as_str(),
            "/home/u/my tmp",
            "/tmp/50%",
            "/tmp/$x",
            "/tmp/\"q",
        ] {
            assert_eq!(control_parent(Path::new(temp)), Path::new("/tmp"), "{temp}");
        }
    }
}
