//! The SSH host key of a deploy or destroy target: pinned on first contact, refused when it
//! changes.
//!
//! Every `ssh` and `scp` that `mur deploy run` and `mur destroy` run checks the host key strictly
//! against three files ([`known_hosts_option`]): `~/.murmur/known_hosts`, which only mur writes,
//! and the user's own `~/.ssh/known_hosts` and `known_hosts2`, which mur reads and never writes.
//! Before those, [`check_host_key`] runs one `ssh` that offers no key or password
//! ([`probe_args`]), so nothing runs on the host, and reads from its stderr which key the host
//! presented and what `ssh` made of it ([`read_probe`]). `ssh` itself applies the user's ssh
//! config and chooses the known-hosts name (`host` or `[host]:port`); mur learns that name from
//! the line `ssh` writes to a scratch file, never by computing it.
//!
//! A changed key is `E-DEPLOY-016`, refused before any login. `--accept-host-key SHA256:<fp>`
//! replaces the pin with the key the host presents, only when that is the fingerprint given.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use base64::Engine as _;
use sha2::{Digest, Sha256};

use crate::error::{CliError, E_IO_003};

/// The host presented an SSH host key other than the one this machine trusts for it (pinned in a
/// known-hosts file or held by a deployment record), or not the one `--accept-host-key` named.
pub(crate) const E_DEPLOY_016: &str = "E-DEPLOY-016";

/// The line `ssh` prints when its host-key check refused the connection.
const VERIFICATION_FAILED: &str = "Host key verification failed.";
/// The `debug1` line that names the key the host presented, followed by its type and fingerprint.
const SERVER_HOST_KEY: &str = "debug1: Server host key: ";
/// The `HostKeyAlgorithms` that make a host present its key of one type.
const KEY_TYPE_ALGORITHMS: [&str; 3] = [
    "ssh-ed25519",
    "ecdsa-sha2-nistp256,ecdsa-sha2-nistp384,ecdsa-sha2-nistp521",
    "rsa-sha2-512,rsa-sha2-256",
];

/// `$HOME`, as `murmur_home()` reads it, so a test's own `HOME` holds its known-hosts files.
fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

/// `~/.murmur/known_hosts`, the only known-hosts file mur writes. Without `HOME` it is the
/// literal `~/.murmur/known_hosts`, which `ssh` expands to the account's home.
pub(crate) fn mur_known_hosts() -> PathBuf {
    home()
        .unwrap_or_else(|| PathBuf::from("~"))
        .join(".murmur/known_hosts")
}

/// The known-hosts files every strict `ssh` reads, in order: [`mur_known_hosts`], then the user's
/// `~/.ssh/known_hosts` and `~/.ssh/known_hosts2`.
pub(crate) fn known_hosts_files() -> [PathBuf; 3] {
    let home = home().unwrap_or_else(|| PathBuf::from("~"));
    [
        mur_known_hosts(),
        home.join(".ssh/known_hosts"),
        home.join(".ssh/known_hosts2"),
    ]
}

/// `UserKnownHostsFile=<files>`, whitespace-separated as OpenSSH splits it, a path holding
/// whitespace in double quotes.
pub(crate) fn known_hosts_option(files: &[PathBuf]) -> String {
    let listed: Vec<String> = files
        .iter()
        .map(|file| {
            let text = file.to_string_lossy();
            if text.chars().any(char::is_whitespace) {
                format!("\"{text}\"")
            } else {
                text.into_owned()
            }
        })
        .collect();
    format!("UserKnownHostsFile={}", listed.join(" "))
}

/// The `-o` options that make an `ssh` or `scp` check the host key against [`known_hosts_files`]
/// and refuse a host none of them holds or that presents another key.
pub(crate) fn strict_options() -> [String; 4] {
    [
        "-o".to_string(),
        "StrictHostKeyChecking=yes".to_string(),
        "-o".to_string(),
        known_hosts_option(&known_hosts_files()),
    ]
}

/// The arguments of the host-key probe for `user@host`. `ssh` writes a host it finds in no listed
/// file to `scratch`, the first file listed. No authentication method is enabled, so the login is
/// always refused and the command `true` never runs. `accepting` lists only `scratch`, as user and
/// global file, so `ssh` treats every key as new and writes it there.
///
/// Connection sharing is off: over a `ControlMaster` connection the user's ssh config left open,
/// `ssh` runs the command without a key exchange, and no host key is checked.
pub(crate) fn probe_args(user: &str, host: &str, scratch: &Path, accepting: bool) -> Vec<String> {
    let mut options = vec![
        "BatchMode=yes".to_string(),
        "ConnectTimeout=10".to_string(),
        "ControlMaster=no".to_string(),
        "ControlPath=none".to_string(),
        "LogLevel=DEBUG1".to_string(),
        "StrictHostKeyChecking=accept-new".to_string(),
        "HashKnownHosts=no".to_string(),
        "PubkeyAuthentication=no".to_string(),
        "PasswordAuthentication=no".to_string(),
        "KbdInteractiveAuthentication=no".to_string(),
        "HostbasedAuthentication=no".to_string(),
        "GSSAPIAuthentication=no".to_string(),
    ];
    let scratch = scratch.to_path_buf();
    if accepting {
        options.push(known_hosts_option(std::slice::from_ref(&scratch)));
        options.push(known_hosts_option(std::slice::from_ref(&scratch)).replacen(
            "UserKnownHostsFile=",
            "GlobalKnownHostsFile=",
            1,
        ));
    } else {
        let mut files = vec![scratch];
        files.extend(known_hosts_files());
        options.push(known_hosts_option(&files));
    }
    let mut args: Vec<String> = options
        .into_iter()
        .flat_map(|option| ["-o".to_string(), option])
        .collect();
    args.push(format!("{user}@{host}"));
    args.push("true".to_string());
    args
}

/// A host key the probe saw: its type as `ssh` names it (`ssh-ed25519`) and its fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Presented {
    pub key_type: String,
    pub fingerprint: String,
}

/// What one probe's exit status and stderr say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProbeReading {
    /// The host presented a key `ssh` accepted: found in a listed file, or new and written to the
    /// scratch file.
    Trusted(Presented),
    /// `ssh` refused the key (`Host key verification failed.`). `offending` is the file and line
    /// number `ssh` named as holding the key it expected; `remove_name` the name its
    /// `ssh-keygen -R` hint gives.
    Refused {
        presented: Option<Presented>,
        offending: Option<(PathBuf, usize)>,
        remove_name: Option<String>,
    },
    /// No verdict on the key: no connection, or one that ended before a refusal or a login prompt.
    /// `last_line` is `ssh`'s last stderr line that is neither `debug…:` nor its known-hosts notice.
    Unreachable { last_line: String },
}

/// Whether `stderr` holds `ssh`'s host-key refusal.
pub(crate) fn verification_failed(stderr: &str) -> bool {
    stderr
        .lines()
        .any(|line| line.trim() == VERIFICATION_FAILED)
}

/// Sorts one probe by its exit `status` and `stderr`. The presented key is the one on the last
/// `debug1: Server host key:` line: a `ProxyJump` connection prints its jump host's line first.
/// Without a presented key the reading is never trusted.
pub(crate) fn read_probe(status: Option<i32>, stderr: &str) -> ProbeReading {
    let presented = stderr.lines().rev().find_map(|line| {
        let rest = line.trim_end().strip_prefix(SERVER_HOST_KEY)?;
        let mut fields = rest.split_whitespace();
        let key_type = fields.next()?.to_string();
        let fingerprint = fields.next().filter(|fp| fp.starts_with("SHA256:"))?;
        Some(Presented {
            key_type,
            fingerprint: fingerprint.to_string(),
        })
    });
    if verification_failed(stderr) {
        let offending = stderr.lines().find_map(|line| {
            let rest = line.trim().strip_prefix("Offending ")?;
            let (_, at) = rest.split_once(" key in ")?;
            let (path, number) = at.rsplit_once(':')?;
            Some((PathBuf::from(path), number.parse().ok()?))
        });
        let remove_name = stderr.lines().find_map(|line| {
            let line = line.trim();
            let rest = line.strip_prefix("ssh-keygen ")?;
            let name = &rest[rest.find(" -R '")? + 5..];
            Some(name.strip_suffix('\'')?.to_string())
        });
        return ProbeReading::Refused {
            presented,
            offending,
            remove_name,
        };
    }
    let login_refused = stderr
        .lines()
        .filter(|line| !line.starts_with("debug"))
        .any(|line| line.contains("Permission denied"));
    match presented {
        Some(presented) if login_refused || status == Some(0) => ProbeReading::Trusted(presented),
        _ => ProbeReading::Unreachable {
            last_line: last_ssh_line(stderr),
        },
    }
}

/// `ssh`'s last stderr line that is neither a `debug…:` line nor its known-hosts notice.
fn last_ssh_line(stderr: &str) -> String {
    super::deploy::without_ssh_noise(stderr)
        .map(str::trim)
        .rfind(|line| !line.is_empty() && !line.starts_with("debug"))
        .unwrap_or("(ssh printed no error)")
        .to_string()
}

/// The comma-separated names of a known-hosts line's first field, a leading `@marker` aside;
/// `None` for a blank or comment line.
fn names_of(line: &str) -> Option<Vec<&str>> {
    let mut fields = line.split_whitespace();
    let mut first = fields.next()?;
    if first.starts_with('#') {
        return None;
    }
    if first.starts_with('@') {
        first = fields.next()?;
    }
    Some(first.split(',').collect())
}

/// Whether two known-hosts lines name a host in common.
fn shares_name(line: &str, other: &str) -> bool {
    match (names_of(line), names_of(other)) {
        (Some(names), Some(others)) => names.iter().any(|name| others.contains(name)),
        _ => false,
    }
}

/// The OpenSSH fingerprint of a base64 key blob: `SHA256:` and the unpadded base64 of the SHA-256
/// of the decoded blob, as `ssh-keygen -lf` prints it.
pub(crate) fn fingerprint_of_blob(blob: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(blob)
        .ok()?;
    let digest = Sha256::digest(&bytes);
    Some(format!(
        "SHA256:{}",
        base64::engine::general_purpose::STANDARD_NO_PAD.encode(digest)
    ))
}

/// The fingerprint of the key on a known-hosts line: plain, hashed (`|1|…`) or marked
/// (`@cert-authority`, `@revoked`). `None` for a blank or comment line, or one with no key.
pub(crate) fn fingerprint_of_line(line: &str) -> Option<String> {
    names_of(line)?;
    let mut fields = line.split_whitespace();
    if fields.next()?.starts_with('@') {
        fields.next()?;
    }
    let _key_type = fields.next()?;
    fingerprint_of_blob(fields.next()?)
}

/// `existing` known-hosts text with `new_line` pinned: every line sharing a name with it dropped,
/// every other line kept byte for byte, `new_line` appended.
pub(crate) fn merge_pin(existing: &str, new_line: &str) -> String {
    let mut merged = String::with_capacity(existing.len() + new_line.len() + 1);
    for line in existing.split_inclusive('\n') {
        if !shares_name(line, new_line) {
            merged.push_str(line);
        }
    }
    if !merged.is_empty() && !merged.ends_with('\n') {
        merged.push('\n');
    }
    merged.push_str(new_line.trim_end());
    merged.push('\n');
    merged
}

/// The command a refusal tells the user to run to accept a host's new key.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Retry<'a> {
    /// `mur deploy run --host <host> … --accept-host-key <fp>`.
    Deploy { host: &'a str },
    /// `mur destroy <id> --accept-host-key <fp>`.
    Destroy { id: &'a str },
}

impl Retry<'_> {
    fn command(&self, fingerprint: &str) -> String {
        match self {
            Retry::Deploy { host } => {
                format!("mur deploy run --host {host} … --accept-host-key {fingerprint}")
            }
            Retry::Destroy { id } => format!("mur destroy {id} --accept-host-key {fingerprint}"),
        }
    }
}

/// Where the key this machine trusts for a host is pinned.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PinnedIn {
    /// A line of a known-hosts file: mur's own, or one of the user's.
    File { path: PathBuf, line: usize },
    /// A deployment record's `host_key_fingerprint`, by the record's id when known.
    Record(Option<String>),
    /// Nowhere this check can name.
    Unknown,
}

/// What a refused host key is told with.
struct Refusal<'a> {
    host: &'a str,
    trusted: Option<String>,
    pinned_in: PinnedIn,
    presented: Option<&'a Presented>,
    /// Whether deploy had already logged in, and run read-only commands, when it refused.
    logged_in: bool,
    /// The name `ssh-keygen -R` removes from a user's file.
    remove_name: Option<String>,
    retry: Retry<'a>,
}

/// The `ssh-keygen -lf` command that prints, on the host, the fingerprint of its key of
/// `key_type`.
fn check_on_host(key_type: Option<&str>) -> String {
    let file = match key_type.unwrap_or("ssh-ed25519") {
        t if t.starts_with("ecdsa-") => "ssh_host_ecdsa_key.pub",
        t if t == "ssh-rsa" || t.starts_with("rsa-") => "ssh_host_rsa_key.pub",
        _ => "ssh_host_ed25519_key.pub",
    };
    format!("ssh-keygen -lf /etc/ssh/{file}")
}

impl Refusal<'_> {
    fn into_error(self) -> CliError {
        let host = self.host;
        let trusted = self.trusted.as_deref().unwrap_or("unknown");
        let presented = self.presented.map(|p| p.fingerprint.as_str());
        let mur_file = mur_known_hosts();
        let pinned = match &self.pinned_in {
            PinnedIn::File { path, line } => format!("pinned in {}:{line}", path.display()),
            PinnedIn::Record(None) => "held by this machine's deployment record".to_string(),
            PinnedIn::Record(Some(id)) => {
                format!("held by this machine's record of deployment {id}")
            }
            PinnedIn::Unknown => "pinned in no file this check could read".to_string(),
        };
        let mut message = format!(
            "{host} presented an SSH host key other than the one this machine trusts for it\n  \
             trusted:   {trusted} ({pinned})\n  presented: {}\n  \
             someone may be intercepting the connection, or the host was rebuilt with a new key\n  \
             check the key on the host itself, for example from the cloud console: {}",
            presented.unwrap_or("unknown"),
            check_on_host(self.presented.map(|p| p.key_type.as_str())),
        );
        match presented {
            Some(fingerprint) => message.push_str(&format!(
                "\n  if it prints {fingerprint}, accept it with: {}",
                self.retry.command(fingerprint)
            )),
            None => message.push_str(&format!(
                "\n  then accept it with: {}",
                self.retry.command("SHA256:<the fingerprint it prints>")
            )),
        }
        if let PinnedIn::File { path, .. } = &self.pinned_in {
            if *path != mur_file {
                let name = self.remove_name.as_deref().unwrap_or(host);
                message.push_str(&format!(
                    "\n  your own ssh keeps refusing {name} until `ssh-keygen -R {name} -f {}` \
                     removes the old key; mur never edits that file",
                    path.display()
                ));
            }
        }
        message.push_str(&if self.logged_in {
            format!("\n  nothing was uploaded to {host} or changed on it")
        } else {
            format!("\n  nothing was sent to {host}")
        });
        CliError::new(E_DEPLOY_016, message)
    }
}

/// What [`check_host_key`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Checked {
    /// The host presented a trusted key, now pinned when it was not before. `note` is the line to
    /// print on stderr when this check pinned a key: a first contact or an accepted key.
    Trusted {
        presented: Presented,
        note: Option<String>,
    },
    /// The probe reached no verdict on the key; the caller decides whether to retry.
    Unreachable {
        status: Option<i32>,
        last_line: String,
    },
}

/// Checks the SSH host key `host` presents to `user`, before any login.
///
/// `expected` holds the fingerprints this machine's deployment records hold for the host.
/// Without `accept`, the key must be the one a known-hosts file holds for the host, or be new to
/// all of them; a new key must not differ from `expected`, and must not sit beside a pin of
/// another type in `~/.murmur/known_hosts`. A new key is pinned there (a first contact). With
/// `accept`, the host must hold a key with that fingerprint, which replaces every pin of the
/// host's name there. Every refusal is `E-DEPLOY-016`, sends nothing to the host and changes no
/// file.
pub(crate) fn check_host_key(
    host: &str,
    user: &str,
    expected: &[String],
    accept: Option<&str>,
    retry: Retry<'_>,
) -> Result<Checked, CliError> {
    let murmur_dir = hold_murmur_dir()?;
    let mut probe = run_probe(host, user, &murmur_dir, accept.is_some(), None)?;
    // A host with keys of several types presents the one `ssh` prefers. With no pin to prefer
    // (an accept lists none), that need not be the type the refusal named, so ask for each type.
    if let Some(accepted) = accept {
        let presents_another = |reading: &ProbeReading| matches!(reading, ProbeReading::Trusted(key) if key.fingerprint != accepted);
        if presents_another(&probe.reading) {
            for algorithms in KEY_TYPE_ALGORITHMS {
                let other = run_probe(host, user, &murmur_dir, true, Some(algorithms))?;
                if matches!(&other.reading, ProbeReading::Trusted(key) if key.fingerprint == accepted)
                {
                    probe = other;
                    break;
                }
            }
        }
    }
    conclude(
        host,
        probe.reading,
        probe.status,
        &probe.added,
        expected,
        accept,
        retry,
    )
}

/// `~/.murmur`, held owner-only (`0700`), created when missing.
fn hold_murmur_dir() -> Result<PathBuf, CliError> {
    let murmur_dir = mur_known_hosts()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    capsule_runtime::murmur_home::hold_private_dir(&murmur_dir).map_err(|reason| {
        CliError::new(
            E_IO_003,
            format!(
                "failed to hold {} owner-only: {reason}",
                murmur_dir.display()
            ),
        )
    })?;
    Ok(murmur_dir)
}

/// [`check_host_key`]'s verdict on one `ssh` that reached the host: its exit `status`, what its
/// stderr says ([`read_probe`]) and the known-hosts lines it wrote to its scratch file (`added`,
/// empty for an `ssh` that lists none). The probe and deploy's shared connection
/// ([`super::ssh_session`]) both end here, so a key is refused, pinned and reported in one way.
/// A key this verdict pins is written to `~/.murmur/known_hosts`.
pub(crate) fn conclude(
    host: &str,
    reading: ProbeReading,
    status: Option<i32>,
    added: &[String],
    expected: &[String],
    accept: Option<&str>,
    retry: Retry<'_>,
) -> Result<Checked, CliError> {
    let mur_file = mur_known_hosts();
    let pinned_text = read_known_hosts(&mur_file)?;
    match decide(
        host,
        reading,
        status,
        added,
        &pinned_text,
        expected,
        accept,
        retry,
    )? {
        Decision::Pin {
            pinned,
            presented,
            note,
        } => {
            hold_murmur_dir()?;
            write_known_hosts(&mur_file, &pinned)?;
            Ok(Checked::Trusted {
                presented,
                note: Some(note),
            })
        }
        Decision::Done(checked) => Ok(checked),
    }
}

/// The known-hosts lines of the scratch file at `path`, blank and comment lines left out.
pub(crate) fn scratch_lines(path: &Path) -> Result<Vec<String>, CliError> {
    Ok(read_known_hosts(path)?
        .lines()
        .filter(|line| names_of(line).is_some())
        .map(str::to_string)
        .collect())
}

/// The fingerprint of each line of `~/.murmur/known_hosts` that lists `name` (`host`, or
/// `[host]:port`) among its names, in file order; `None` for a line whose key cannot be read.
pub(crate) fn pinned_fingerprints(name: &str) -> Result<Vec<Option<String>>, CliError> {
    Ok(read_known_hosts(&mur_known_hosts())?
        .lines()
        .filter(|line| names_of(line).is_some_and(|names| names.contains(&name)))
        .map(fingerprint_of_line)
        .collect())
}

/// One run of the host-key probe.
struct Probe {
    status: Option<i32>,
    reading: ProbeReading,
    /// The known-hosts lines `ssh` wrote to the scratch file.
    added: Vec<String>,
}

/// Runs [`probe_args`] once with a scratch file in `murmur_dir`, restricted to `algorithms` when
/// given.
fn run_probe(
    host: &str,
    user: &str,
    murmur_dir: &Path,
    accepting: bool,
    algorithms: Option<&str>,
) -> Result<Probe, CliError> {
    let scratch = tempfile::Builder::new()
        .prefix(".known_hosts-probe-")
        .tempfile_in(murmur_dir)
        .map_err(|e| {
            CliError::new(
                E_IO_003,
                format!("failed to create a file in {}: {e}", murmur_dir.display()),
            )
        })?;
    let mut ssh = Command::new("ssh");
    if let Some(algorithms) = algorithms {
        ssh.arg("-o").arg(format!("HostKeyAlgorithms={algorithms}"));
    }
    let output = ssh
        .args(probe_args(user, host, scratch.path(), accepting))
        .stdin(Stdio::null())
        .output()
        .map_err(|e| CliError::new(E_IO_003, format!("ssh: {e}")))?;
    let added = scratch_lines(scratch.path())?;
    Ok(Probe {
        status: output.status.code(),
        reading: read_probe(
            output.status.code(),
            &String::from_utf8_lossy(&output.stderr),
        ),
        added,
    })
}

/// `path`'s text; empty when it does not exist.
fn read_known_hosts(path: &Path) -> Result<String, CliError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(CliError::new(
            E_IO_003,
            format!("failed to read {}: {e}", path.display()),
        )),
    }
}

/// Replaces `path` with `text` atomically, `0600`.
fn write_known_hosts(path: &Path, text: &str) -> Result<(), CliError> {
    capsule_runtime::murmur_home::write_private_file(path, text.as_bytes()).map_err(|reason| {
        CliError::new(
            E_IO_003,
            format!("failed to write {}: {reason}", path.display()),
        )
    })
}

/// What [`decide`] asks [`check_host_key`] to do.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Decision {
    /// Write `pinned` to `~/.murmur/known_hosts`, then report the key trusted with `note`.
    Pin {
        pinned: String,
        presented: Presented,
        note: String,
    },
    /// Report this, writing nothing.
    Done(Checked),
}

/// The fingerprint on line `line` (1-based) of `path`, when it can be read.
fn fingerprint_at(path: &Path, line: usize) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    fingerprint_of_line(text.lines().nth(line.checked_sub(1)?)?)
}

/// The first name of a known-hosts line, for the lines printed on stderr.
fn first_name(line: &str) -> Option<&str> {
    names_of(line)?.first().copied()
}

/// [`check_host_key`]'s decision over the probe's `reading` and exit `status`, the lines `ssh`
/// wrote to the scratch file (`added`), and the text of `~/.murmur/known_hosts` (`pinned_text`).
#[allow(clippy::too_many_arguments)]
fn decide(
    host: &str,
    reading: ProbeReading,
    status: Option<i32>,
    added: &[String],
    pinned_text: &str,
    expected: &[String],
    accept: Option<&str>,
    retry: Retry<'_>,
) -> Result<Decision, CliError> {
    let mur_file = mur_known_hosts();
    let presented = match reading {
        ProbeReading::Unreachable { last_line } => {
            return Ok(Decision::Done(Checked::Unreachable { status, last_line }))
        }
        ProbeReading::Refused {
            presented,
            offending,
            remove_name,
        } => {
            let (trusted, pinned_in) = match offending {
                Some((path, line)) => (
                    fingerprint_at(&path, line).or_else(|| expected.first().cloned()),
                    PinnedIn::File { path, line },
                ),
                None if !expected.is_empty() => (expected.first().cloned(), PinnedIn::Record(None)),
                None => (None, PinnedIn::Unknown),
            };
            return Err(Refusal {
                host,
                trusted,
                pinned_in,
                presented: presented.as_ref(),
                logged_in: false,
                remove_name,
                retry,
            }
            .into_error());
        }
        ProbeReading::Trusted(presented) => presented,
    };
    let name = added
        .first()
        .and_then(|line| first_name(line))
        .unwrap_or(host)
        .to_string();

    if let Some(accepted) = accept {
        if presented.fingerprint != accepted {
            return Err(CliError::new(
                E_DEPLOY_016,
                format!(
                    "{host} presents the SSH host key {}, not the {accepted} you accepted\n  \
                     check the key on the host itself, for example from the cloud console: {}\n  \
                     nothing was changed, and nothing was sent to {host}",
                    presented.fingerprint,
                    check_on_host(Some(&presented.key_type)),
                ),
            ));
        }
        // The pin already holds what `ssh` wrote: accepting a pinned key changes nothing.
        if added
            .iter()
            .all(|new| pinned_text.lines().any(|line| line == new))
        {
            return Ok(Decision::Done(Checked::Trusted {
                presented,
                note: None,
            }));
        }
        let old = pinned_text
            .lines()
            .filter(|line| added.iter().any(|new| shares_name(line, new)))
            .filter_map(fingerprint_of_line)
            .chain(expected.iter().cloned())
            .find(|old| *old != presented.fingerprint);
        let pinned = added
            .iter()
            .fold(pinned_text.to_string(), |text, line| merge_pin(&text, line));
        let note = match old {
            Some(old) => format!(
                "accepted the SSH host key of {name}: {} replaces {old} in {}",
                presented.fingerprint,
                mur_file.display()
            ),
            None => format!(
                "accepted the SSH host key of {name}: {} pinned in {}",
                presented.fingerprint,
                mur_file.display()
            ),
        };
        return Ok(Decision::Pin {
            pinned,
            presented,
            note,
        });
    }

    if !added.is_empty() {
        // `accept-new` adds a key of another type beside a pin of the host's name.
        let beside = pinned_text
            .lines()
            .enumerate()
            .find(|(_, line)| added.iter().any(|new| shares_name(line, new)));
        if let Some((index, line)) = beside {
            return Err(Refusal {
                host,
                trusted: fingerprint_of_line(line),
                pinned_in: PinnedIn::File {
                    path: mur_file,
                    line: index + 1,
                },
                presented: Some(&presented),
                logged_in: false,
                remove_name: None,
                retry,
            }
            .into_error());
        }
    }
    if let Some(record) = expected.iter().find(|fp| **fp != presented.fingerprint) {
        return Err(Refusal {
            host,
            trusted: Some(record.clone()),
            pinned_in: PinnedIn::Record(None),
            presented: Some(&presented),
            logged_in: false,
            remove_name: None,
            retry,
        }
        .into_error());
    }
    if added.is_empty() {
        return Ok(Decision::Done(Checked::Trusted {
            presented,
            note: None,
        }));
    }
    let pinned = added
        .iter()
        .fold(pinned_text.to_string(), |text, line| merge_pin(&text, line));
    let note = format!(
        "first contact with {name}: pinned its SSH host key {} in {}",
        presented.fingerprint,
        mur_file.display()
    );
    Ok(Decision::Pin {
        pinned,
        presented,
        note,
    })
}

/// The `E-DEPLOY-016` of a host that presented `presented`, where this machine's record of the
/// deployment `id` holds the fingerprint `trusted` for it. `--replace` finds this once it has
/// logged in and asked the host which deployments it holds.
pub(crate) fn record_mismatch_error(
    host: &str,
    id: &str,
    trusted: &str,
    presented: &Presented,
    retry: Retry<'_>,
) -> CliError {
    Refusal {
        host,
        trusted: Some(trusted.to_string()),
        pinned_in: PinnedIn::Record(Some(id.to_string())),
        presented: Some(presented),
        logged_in: true,
        remove_name: None,
        retry,
    }
    .into_error()
}

/// The `E-DEPLOY-016` of an `ssh` that deploy or destroy ran after the check and whose host-key
/// check failed: the host changed its key since, or another name reached another host. Quotes
/// `ssh`'s lines from its `Host key for …` line on.
pub(crate) fn verification_failed_error(stderr: &str) -> CliError {
    let lines: Vec<&str> = super::deploy::without_ssh_noise(stderr)
        .map(str::trim)
        .filter(|line| {
            line.starts_with("Host key for ")
                || line.starts_with("No ")
                || line.starts_with("Offending ")
                || *line == VERIFICATION_FAILED
        })
        .collect();
    CliError::new(
        E_DEPLOY_016,
        format!(
            "ssh refused the host's SSH host key, so the command was not run: {}",
            lines.join(" ")
        ),
    )
}

/// The clap value parser of `--accept-host-key`: exactly `SHA256:` and 43 characters of
/// `[A-Za-z0-9+/]`, as `ssh-keygen -lf` prints an OpenSSH fingerprint.
pub(crate) fn parse_fingerprint(value: &str) -> Result<String, String> {
    let valid = value.strip_prefix("SHA256:").is_some_and(|rest| {
        rest.len() == 43
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/')
    });
    if valid {
        Ok(value.to_string())
    } else {
        Err("expected SHA256: followed by 43 characters, as `ssh-keygen -lf` prints it".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_A: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIDPffA0QjabJt3n6WVyRDur5dxRrwnMSPYnMy7jKaRhS";
    const KEY_A_FP: &str = "SHA256:kzr/y9EcuycCNU29fZzIaBMOyFCYpURfcG/V8p92o8k";
    const KEY_B: &str = "AAAAC3NzaC1lZDI1NTE5AAAAINzS1WC9gXDiIEdJ6qt2joi3DCWdm91WiQ2S1fiIhyyF";
    const ECDSA: &str = "AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBJ6emf+o6wM9CGixO23WurZScNn38F5zadMXgNvOm5qtWp3Ps5hMj1XIRGXevsLdpMSYL9Ci7nyJkpQR4/uhgzA=";
    const ECDSA_FP: &str = "SHA256:VqxIPr1p/AWFNJScVmf2/8xzerdgxkEIb7tnZCKT34g";

    // `ssh` stderr from probes of an `sshd` on port 22777, the repetitive `debug1` lines cut.
    const NEW: &str = "\
debug1: Reading configuration data /dev/null
debug1: Connecting to 127.0.0.1 [127.0.0.1] port 22777.
debug1: Connection established.
debug1: Authenticating to 127.0.0.1:22777 as 'agape'
debug1: load_hostkeys: fopen /h/.murmur/known_hosts: No such file or directory
debug1: SSH2_MSG_KEX_ECDH_REPLY received
debug1: Server host key: ssh-ed25519 SHA256:o1ZfJGP92O6u9p5TtgrHLF1RmoW5ikzBN7omAFqfvrE
debug1: checking without port identifier
Warning: Permanently added '[127.0.0.1]:22777' (ED25519) to the list of known hosts.
debug1: SSH2_MSG_NEWKEYS sent
debug1: Authentications that can continue: publickey,password,keyboard-interactive
debug1: No more authentication methods to try.
agape@127.0.0.1: Permission denied (publickey,password,keyboard-interactive).
";
    const MATCHED: &str = "\
debug1: Connecting to 127.0.0.1 [127.0.0.1] port 22777.
debug1: Connection established.
debug1: Authenticating to 127.0.0.1:22777 as 'agape'
debug1: Server host key: ssh-ed25519 SHA256:o1ZfJGP92O6u9p5TtgrHLF1RmoW5ikzBN7omAFqfvrE
debug1: Host '[127.0.0.1]:22777' is known and matches the ED25519 host key.
debug1: Found key in /h/.murmur/known_hosts:1
debug1: Authentications that can continue: publickey,password,keyboard-interactive
debug1: No more authentication methods to try.
agape@127.0.0.1: Permission denied (publickey,password,keyboard-interactive).
";
    const CHANGED: &str = "\
debug1: Connecting to 127.0.0.1 [127.0.0.1] port 22777.
debug1: Connection established.
debug1: Authenticating to 127.0.0.1:22777 as 'agape'
debug1: Server host key: ssh-ed25519 SHA256:DbZLbSYq2CZTxgrP3g1olYbubx6hqZJmpRPI7+0WyMI
@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@
@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @
@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@
IT IS POSSIBLE THAT SOMEONE IS DOING SOMETHING NASTY!
Someone could be eavesdropping on you right now (man-in-the-middle attack)!
It is also possible that a host key has just been changed.
The fingerprint for the ED25519 key sent by the remote host is
SHA256:DbZLbSYq2CZTxgrP3g1olYbubx6hqZJmpRPI7+0WyMI.
Please contact your system administrator.
Add correct host key in /h/.murmur/.known_hosts-probe-x to get rid of this message.
Offending ED25519 key in /h/.ssh/known_hosts:3
  remove with:
  ssh-keygen -f '/h/.ssh/known_hosts' -R '[127.0.0.1]:22777'
Host key for [127.0.0.1]:22777 has changed and you have requested strict checking.
Host key verification failed.
";
    const OTHER_TYPE: &str = "\
debug1: Authenticating to 127.0.0.1:22777 as 'agape'
debug1: Server host key: ssh-ed25519 SHA256:DbZLbSYq2CZTxgrP3g1olYbubx6hqZJmpRPI7+0WyMI
@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@
@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @
@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@
The fingerprint for the ED25519 key sent by the remote host is
SHA256:DbZLbSYq2CZTxgrP3g1olYbubx6hqZJmpRPI7+0WyMI.
Offending ECDSA key in /h/.murmur/known_hosts:1
  remove with:
  ssh-keygen -f '/h/.murmur/known_hosts' -R '[127.0.0.1]:22777'
Host key for [127.0.0.1]:22777 has changed and you have requested strict checking.
Host key verification failed.
";
    const CONNECTION_REFUSED: &str = "\
debug1: Connecting to 127.0.0.1 [127.0.0.1] port 22778.
debug1: connect to address 127.0.0.1 port 22778: Connection refused
ssh: connect to host 127.0.0.1 port 22778: Connection refused
";
    const TIMED_OUT: &str = "\
debug1: Connecting to 10.255.255.1 [10.255.255.1] port 22.
debug1: connect to address 10.255.255.1 port 22: Connection timed out
ssh: connect to host 10.255.255.1 port 22: Connection timed out
";
    const PROXY_JUMP: &str = "\
debug1: Setting implicit ProxyCommand from ProxyJump: ssh -F jumpcfg -W '[%h]:%p' jump
debug1: Executing proxy command: exec ssh -F jumpcfg -W '[127.0.0.1]:22777' jump
debug1: Connecting to 127.0.0.1 [127.0.0.1] port 22779.
debug1: Authenticating to 127.0.0.1:22779 as 'agape'
debug1: Server host key: ssh-ed25519 SHA256:o1ZfJGP92O6u9p5TtgrHLF1RmoW5ikzBN7omAFqfvrE
Warning: Permanently added '[127.0.0.1]:22779' (ED25519) to the list of known hosts.
Authenticated to 127.0.0.1 ([127.0.0.1]:22779) using \"publickey\".
debug1: Authenticating to 127.0.0.1:22777 as 'agape'
debug1: Server host key: ssh-ed25519 SHA256:DbZLbSYq2CZTxgrP3g1olYbubx6hqZJmpRPI7+0WyMI
Warning: Permanently added '[127.0.0.1]:22777' (ED25519) to the list of known hosts.
debug1: No more authentication methods to try.
agape@127.0.0.1: Permission denied (publickey,password,keyboard-interactive).
Killed by signal 1.
";
    const NO_SERVER_KEY: &str = "\
debug1: Connecting to 127.0.0.1 [127.0.0.1] port 22777.
debug1: Connection established.
kex_exchange_identification: read: Connection reset by peer
Connection reset by 127.0.0.1 port 22777
";

    fn ed25519(fingerprint: &str) -> Presented {
        Presented {
            key_type: "ssh-ed25519".to_string(),
            fingerprint: fingerprint.to_string(),
        }
    }

    #[test]
    fn the_probe_reader_sorts_real_openssh_outputs() {
        let first = "SHA256:o1ZfJGP92O6u9p5TtgrHLF1RmoW5ikzBN7omAFqfvrE";
        let second = "SHA256:DbZLbSYq2CZTxgrP3g1olYbubx6hqZJmpRPI7+0WyMI";
        let unreachable = |line: &str| ProbeReading::Unreachable {
            last_line: line.to_string(),
        };
        for (name, stderr, expected) in [
            ("new", NEW, ProbeReading::Trusted(ed25519(first))),
            ("matched", MATCHED, ProbeReading::Trusted(ed25519(first))),
            (
                "changed",
                CHANGED,
                ProbeReading::Refused {
                    presented: Some(ed25519(second)),
                    offending: Some((PathBuf::from("/h/.ssh/known_hosts"), 3)),
                    remove_name: Some("[127.0.0.1]:22777".to_string()),
                },
            ),
            (
                "other key type",
                OTHER_TYPE,
                ProbeReading::Refused {
                    presented: Some(ed25519(second)),
                    offending: Some((PathBuf::from("/h/.murmur/known_hosts"), 1)),
                    remove_name: Some("[127.0.0.1]:22777".to_string()),
                },
            ),
            (
                "connection refused",
                CONNECTION_REFUSED,
                unreachable("ssh: connect to host 127.0.0.1 port 22778: Connection refused"),
            ),
            (
                "timeout",
                TIMED_OUT,
                unreachable("ssh: connect to host 10.255.255.1 port 22: Connection timed out"),
            ),
            (
                "ProxyJump",
                PROXY_JUMP,
                ProbeReading::Trusted(ed25519(second)),
            ),
            (
                "no Server host key line",
                NO_SERVER_KEY,
                unreachable("Connection reset by 127.0.0.1 port 22777"),
            ),
        ] {
            assert_eq!(read_probe(Some(255), stderr), expected, "{name}");
        }
        // A login that ran the command is trusted too; a key never named is not.
        assert_eq!(
            read_probe(Some(0), &MATCHED.replace("Permission denied", "")),
            ProbeReading::Trusted(ed25519(first))
        );
        assert!(matches!(
            read_probe(Some(0), "agape@127.0.0.1: Permission denied (publickey).\n"),
            ProbeReading::Unreachable { .. }
        ));
    }

    #[test]
    fn fingerprints_match_ssh_keygen_for_plain_hashed_and_marked_lines() {
        for line in [
            format!("[127.0.0.1]:22777 ssh-ed25519 {KEY_A}"),
            format!("host.example,203.0.113.9 ssh-ed25519 {KEY_A} a comment"),
            format!(
                "|1|IkmO6Z2lk3aJUlYc8lhotWhIjwQ=|y2XyEEsagGw7fHR0A/zZaMx8tlM= ssh-ed25519 {KEY_A}"
            ),
            format!("@cert-authority *.example ssh-ed25519 {KEY_A}"),
        ] {
            assert_eq!(
                fingerprint_of_line(&line).as_deref(),
                Some(KEY_A_FP),
                "{line}"
            );
        }
        assert_eq!(
            fingerprint_of_line(&format!("h ecdsa-sha2-nistp256 {ECDSA}")).as_deref(),
            Some(ECDSA_FP)
        );
        for not_a_key in ["", "# h ssh-ed25519 x", "h ssh-ed25519", "h ssh-ed25519 !!"] {
            assert_eq!(fingerprint_of_line(not_a_key), None, "{not_a_key:?}");
        }
    }

    #[test]
    fn merge_drops_only_lines_sharing_a_name_and_keeps_the_rest_byte_for_byte() {
        let existing = format!(
            "# kept comment\r\n\
             other.example ssh-ed25519 {KEY_A}\n\
             \n\
             [127.0.0.1]:22777 ssh-ed25519 {KEY_A}\n\
             alias,[127.0.0.1]:22777 ecdsa-sha2-nistp256 {ECDSA}\n\
             @revoked [127.0.0.1]:22777 ssh-ed25519 {KEY_A}\n\
             127.0.0.1 ssh-ed25519 {KEY_A}"
        );
        let new_line = format!("[127.0.0.1]:22777 ssh-ed25519 {KEY_B}\n");
        assert_eq!(
            merge_pin(&existing, &new_line),
            format!(
                "# kept comment\r\n\
                 other.example ssh-ed25519 {KEY_A}\n\
                 \n\
                 127.0.0.1 ssh-ed25519 {KEY_A}\n\
                 [127.0.0.1]:22777 ssh-ed25519 {KEY_B}\n"
            )
        );
        assert_eq!(merge_pin("", &new_line), new_line);
    }

    #[test]
    fn the_accepted_fingerprint_is_exactly_sha256_and_43_base64_characters() {
        assert_eq!(parse_fingerprint(KEY_A_FP).as_deref(), Ok(KEY_A_FP));
        for bad in [
            "kzr/y9EcuycCNU29fZzIaBMOyFCYpURfcG/V8p92o8k",
            "SHA256:kzr/y9EcuycCNU29fZzIaBMOyFCYpURfcG/V8p92o8",
            "SHA256:kzr/y9EcuycCNU29fZzIaBMOyFCYpURfcG/V8p92o8k=",
            "SHA256:kzr/y9EcuycCNU29fZzIaBMOyFCYpURfcG/V8p92o8-",
            "MD5:kzr/y9EcuycCNU29fZzIaBMOyFCYpURfcG/V8p92o8k",
        ] {
            assert!(parse_fingerprint(bad).is_err(), "{bad}");
        }
    }
}
