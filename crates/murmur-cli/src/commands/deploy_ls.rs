//! `mur deploy ls`: every deployment, with whether its door answers now, and for a door that does
//! not, whether its host says the capsule ended on purpose.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::os::unix::process::CommandExt;
use std::process::{Child, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use capsule_runtime::formation_launch::signal_group;

use crate::error::CliError;

use super::deploy::{build_ended_check, elevation_for, read_door_probe, read_ended_check};
use super::deploy_state::{load_deployments, url_host_port, DeploymentRecord};
use super::ssh_session::one_shot_command;

/// The bound on each door probe, from the moment every probe starts: name lookup, connect and the
/// first bytes of the answer together.
pub(crate) const LIVENESS_PROBE_BOUND: Duration = Duration::from_secs(3);

/// How long past [`LIVENESS_PROBE_BOUND`] the listing waits for a probe to report before it reads
/// as [`Liveness::Unreachable`] (a name lookup that blocks past the bound, say).
const COLLECT_MARGIN: Duration = Duration::from_millis(500);

/// How wide the STATUS column is: the widest label, `unknown (unreachable)`.
const STATUS_WIDTH: usize = 21;

/// The bound on asking the hosts whether their capsules ended, from the moment every read starts.
/// A read still running then has its `ssh` killed and reads as not ended.
const ENDED_CHECK_BOUND: Duration = Duration::from_secs(10);

/// How often the host reads are looked at while they run.
const ENDED_CHECK_POLL: Duration = Duration::from_millis(20);

/// How long a host read's output is waited for once its `ssh` has exited.
const ENDED_OUTPUT_WAIT: Duration = Duration::from_millis(500);

/// What a door probe found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Liveness {
    /// The door answered with an HTTP status line, any status.
    Running,
    /// The host refused the connection, or accepted it and sent no status line within the bound,
    /// and its host did not say the capsule ended on purpose.
    NotAnswering,
    /// The door does not answer, and the host holds the `ended` mark its unit writes when the
    /// capsule exited 0 without being asked to stop.
    Ended,
    /// No connection within the bound: a timeout, no route, a name that does not resolve, or a URL
    /// with no host and port.
    Unreachable,
}

impl Liveness {
    /// The label the STATUS column prints.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Liveness::Running => "running",
            Liveness::NotAnswering => "not answering",
            Liveness::Ended => "ended",
            Liveness::Unreachable => "unknown (unreachable)",
        }
    }
}

/// What a door probe found, finer than [`Liveness`]: `E-DEPLOY-015` names the cause from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DoorFinding {
    /// The door answered with an HTTP status line, any status.
    Answered,
    /// Every address refused or reset the connection, or one did and none connected.
    Refused,
    /// A connection, but no HTTP status line within the bound.
    NoHttpAnswer,
    /// The URL has no host and port, the name lookup failed, or it gave no address.
    Unresolved,
    /// No connection before the bound: the connect timed out, or the bound passed before one.
    TimedOut,
    /// The host or network is unreachable, or the connect failed some other way.
    NoRoute,
}

impl DoorFinding {
    /// The [`Liveness`] `mur deploy ls` shows for this finding.
    pub(crate) fn liveness(self) -> Liveness {
        match self {
            DoorFinding::Answered => Liveness::Running,
            DoorFinding::Refused | DoorFinding::NoHttpAnswer => Liveness::NotAnswering,
            DoorFinding::Unresolved | DoorFinding::TimedOut | DoorFinding::NoRoute => {
                Liveness::Unreachable
            }
        }
    }
}

/// What a failed connect says about the door: [`DoorFinding::Refused`],
/// [`DoorFinding::TimedOut`] or, for any other error, [`DoorFinding::NoRoute`].
fn classify_connect_error(error: &std::io::Error) -> DoorFinding {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::ConnectionRefused | ErrorKind::ConnectionReset => DoorFinding::Refused,
        ErrorKind::TimedOut | ErrorKind::WouldBlock => DoorFinding::TimedOut,
        _ => DoorFinding::NoRoute,
    }
}

/// Probes the door at `url` from this machine, giving up at `deadline`, as [`find_door`] does.
pub(crate) fn probe_door(url: &str, deadline: Instant) -> Liveness {
    find_door(url, deadline).liveness()
}

/// Probes the door at `url` from this machine, giving up at `deadline`: connects to its host and
/// port, sends one `GET /.well-known/agent-card.json HTTP/1.0`, and reads up to five bytes. When
/// no address connects, a refusal on any of them is [`DoorFinding::Refused`]; otherwise the last
/// connect error decides.
pub(crate) fn find_door(url: &str, deadline: Instant) -> DoorFinding {
    let Some((host, port)) = url_host_port(url) else {
        return DoorFinding::Unresolved;
    };
    let Ok(addresses) = (host.as_str(), port).to_socket_addrs() else {
        return DoorFinding::Unresolved;
    };
    let addresses: Vec<SocketAddr> = addresses.collect();
    if addresses.is_empty() {
        return DoorFinding::Unresolved;
    }
    let mut refused = false;
    let mut failed = DoorFinding::TimedOut;
    let mut stream = None;
    for address in &addresses {
        let Some(left) = remaining(deadline) else {
            failed = DoorFinding::TimedOut;
            break;
        };
        match TcpStream::connect_timeout(address, left) {
            Ok(connected) => {
                stream = Some(connected);
                break;
            }
            Err(error) => {
                failed = classify_connect_error(&error);
                refused |= failed == DoorFinding::Refused;
            }
        }
    }
    let Some(mut stream) = stream else {
        return if refused {
            DoorFinding::Refused
        } else {
            failed
        };
    };
    let request = format!("GET /.well-known/agent-card.json HTTP/1.0\r\nHost: {host}\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return DoorFinding::NoHttpAnswer;
    }
    let mut answer = Vec::with_capacity(5);
    let mut buf = [0u8; 5];
    while answer.len() < 5 {
        let Some(left) = remaining(deadline) else {
            break;
        };
        if stream.set_read_timeout(Some(left)).is_err() {
            break;
        }
        match stream.read(&mut buf[..5 - answer.len()]) {
            Ok(0) | Err(_) => break,
            Ok(n) => answer.extend_from_slice(&buf[..n]),
        }
    }
    if read_door_probe(&String::from_utf8_lossy(&answer)) {
        DoorFinding::Answered
    } else {
        DoorFinding::NoHttpAnswer
    }
}

/// The time left until `deadline`, `None` once it has passed.
fn remaining(deadline: Instant) -> Option<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
}

/// Probes every door in `urls` at once, one thread each, and returns their [`Liveness`] in `urls`'
/// order. Returns within [`LIVENESS_PROBE_BOUND`] plus [`COLLECT_MARGIN`]; a probe that has not
/// reported by then is [`Liveness::Unreachable`], and its thread is left to finish on its own.
pub(crate) fn probe_doors(urls: &[String]) -> Vec<Liveness> {
    let start = Instant::now();
    let deadline = start + LIVENESS_PROBE_BOUND;
    let (sender, receiver) = mpsc::channel();
    for (index, url) in urls.iter().enumerate() {
        let sender = sender.clone();
        let url = url.clone();
        std::thread::spawn(move || {
            let _ = sender.send((index, probe_door(&url, deadline)));
        });
    }
    drop(sender);
    let mut found = vec![None; urls.len()];
    let collect_until = deadline + COLLECT_MARGIN;
    while found.iter().any(Option::is_none) {
        let Some(left) = remaining(collect_until) else {
            break;
        };
        match receiver.recv_timeout(left) {
            Ok((index, liveness)) => found[index] = Some(liveness),
            Err(_) => break,
        }
    }
    found
        .into_iter()
        .map(|liveness| liveness.unwrap_or(Liveness::Unreachable))
        .collect()
}

/// One host read of [`read_ended`] while it runs: the row it is for, its `ssh`, and where its
/// stdout arrives once read to the end.
struct EndedRead {
    row: usize,
    child: Child,
    stdout: mpsc::Receiver<Vec<u8>>,
    /// When its `ssh` exited 0, while its stdout has not arrived yet.
    exited: Option<Instant>,
}

/// Starts the `ssh` that asks `record`'s host whether its capsule ended on purpose: the record's
/// own `ip`, `ssh_user` and `ssh_key`, the check run as root as `mur destroy` runs its commands,
/// in a process group of its own so the bound can kill all of it. `None` when `ssh` cannot start.
fn start_ended_read(row: usize, record: &DeploymentRecord) -> Option<EndedRead> {
    let check = elevation_for(&record.ssh_user).apply(&build_ended_check(&record.deployment_id));
    let mut ssh = one_shot_command(
        &record.ip,
        &record.ssh_user,
        record.ssh_key.as_deref(),
        &check,
    );
    let mut child = ssh
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .ok()?;
    let (sender, stdout) = mpsc::channel();
    if let Some(mut pipe) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut read = Vec::new();
            let _ = pipe.read_to_end(&mut read);
            let _ = sender.send(read);
        });
    }
    // Read and dropped: a host read prints nothing, whatever `ssh` says.
    if let Some(mut pipe) = child.stderr.take() {
        std::thread::spawn(move || std::io::copy(&mut pipe, &mut std::io::sink()));
    }
    Some(EndedRead {
        row,
        child,
        stdout,
        exited: None,
    })
}

/// Asks the host of each record in `rows` (indices into `records`) at once whether its capsule
/// ended on purpose, and returns the rows whose host said so. Returns within
/// [`ENDED_CHECK_BOUND`]: an `ssh` still running then has its process group killed and is reaped.
/// A read that exits non-zero, prints anything but the `ended` answer, is killed, or whose output
/// has not arrived [`ENDED_OUTPUT_WAIT`] after it exited (or by the bound) is not an end.
fn read_ended(records: &[DeploymentRecord], rows: &[usize]) -> Vec<usize> {
    let deadline = Instant::now() + ENDED_CHECK_BOUND;
    let mut running: Vec<EndedRead> = rows
        .iter()
        .filter_map(|&row| start_ended_read(row, &records[row]))
        .collect();
    let mut ended = Vec::new();
    loop {
        running.retain_mut(|read| {
            if read.exited.is_none() {
                match read.child.try_wait() {
                    Ok(None) => return true,
                    Ok(Some(status)) if status.success() => read.exited = Some(Instant::now()),
                    Ok(Some(_)) => return false,
                    Err(_) => {
                        kill_read(&mut read.child);
                        return false;
                    }
                }
            }
            match read.stdout.try_recv() {
                Ok(out) => {
                    if read_ended_check(&String::from_utf8_lossy(&out)) {
                        ended.push(read.row);
                    }
                    false
                }
                Err(mpsc::TryRecvError::Disconnected) => false,
                Err(mpsc::TryRecvError::Empty) => read
                    .exited
                    .is_some_and(|at| at.elapsed() < ENDED_OUTPUT_WAIT),
            }
        });
        if running.is_empty() {
            break;
        }
        if Instant::now() >= deadline {
            for read in &mut running {
                if read.exited.is_none() {
                    kill_read(&mut read.child);
                }
            }
            break;
        }
        std::thread::sleep(ENDED_CHECK_POLL);
    }
    ended
}

/// Kills the process group of a host read's `ssh` and reaps it. Signalled before it is reaped, so
/// the pid, which is the group's id, cannot have been reused.
fn kill_read(child: &mut Child) {
    signal_group(i64::from(child.id()), libc::SIGKILL);
    let _ = child.wait();
}

/// The STATUS of each record, in order: the door probe's [`Liveness`], and for a `manual`
/// deployment whose door does not answer, [`Liveness::Ended`] when its host says the capsule
/// ended on purpose ([`read_ended`]).
fn liveness_of(records: &[DeploymentRecord]) -> Vec<Liveness> {
    let urls: Vec<String> = records.iter().map(|r| r.url.clone()).collect();
    let mut liveness = probe_doors(&urls);
    let silent: Vec<usize> = liveness
        .iter()
        .enumerate()
        .filter(|(row, found)| {
            **found == Liveness::NotAnswering && records[*row].provider == "manual"
        })
        .map(|(row, _)| row)
        .collect();
    if !silent.is_empty() {
        for row in read_ended(records, &silent) {
            liveness[row] = Liveness::Ended;
        }
    }
    liveness
}

/// `mur deploy ls`: one row per record, in file order. The STATUS column is what a probe of each
/// door from this machine found now, `ended` for a door that does not answer when its host holds
/// the capsule's `ended` mark, or with `no_check` the stored status marked `(last known)`. Writes
/// nothing, here or on a host.
pub(crate) fn run_deploy_ls(no_check: bool) -> Result<(), CliError> {
    let records = load_deployments()?;

    if records.is_empty() {
        capsule_runtime::report_println!("no deployments");
        return Ok(());
    }

    let statuses: Vec<String> = if no_check {
        records
            .iter()
            .map(|r| format!("{} (last known)", r.status))
            .collect()
    } else {
        liveness_of(&records)
            .into_iter()
            .map(|liveness| liveness.label().to_string())
            .collect()
    };

    capsule_runtime::report_println!(
        "{:<38}  {:<12}  {:<12}  {:<STATUS_WIDTH$}  URL",
        "DEPLOYMENT_ID",
        "PROVIDER",
        "REGION",
        "STATUS"
    );
    capsule_runtime::report_println!("{}", "-".repeat(111));

    for (r, status) in records.iter().zip(&statuses) {
        capsule_runtime::report_println!(
            "{:<38}  {:<12}  {:<12}  {:<STATUS_WIDTH$}  {}",
            r.deployment_id,
            r.provider,
            r.region,
            status,
            r.url
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind};
    use std::net::TcpListener;

    #[test]
    fn door_probe_findings_name_why_no_door_answered() {
        // A failed connect is refused, timed out or no route.
        for (kind, finding) in [
            (ErrorKind::TimedOut, DoorFinding::TimedOut),
            (ErrorKind::ConnectionRefused, DoorFinding::Refused),
            (ErrorKind::ConnectionReset, DoorFinding::Refused),
            (ErrorKind::HostUnreachable, DoorFinding::NoRoute),
            (ErrorKind::NetworkUnreachable, DoorFinding::NoRoute),
            (ErrorKind::PermissionDenied, DoorFinding::NoRoute),
        ] {
            assert_eq!(
                classify_connect_error(&Error::from(kind)),
                finding,
                "{kind:?}"
            );
        }

        // A name that does not resolve.
        let soon = || Instant::now() + Duration::from_millis(300);
        assert_eq!(
            find_door("http://mur-unresolvable.invalid:9", soon()),
            DoorFinding::Unresolved
        );

        // A port that accepts the connection and sends nothing.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let silent = format!("http://{}", listener.local_addr().unwrap());
        let probe = std::thread::spawn(move || find_door(&silent, soon()));
        let held = listener.accept().unwrap();
        assert_eq!(probe.join().unwrap(), DoorFinding::NoHttpAnswer);
        drop(held);

        // A closed port.
        let closed = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}", listener.local_addr().unwrap())
        };
        assert_eq!(find_door(&closed, soon()), DoorFinding::Refused);

        for (finding, liveness) in [
            (DoorFinding::Answered, Liveness::Running),
            (DoorFinding::Refused, Liveness::NotAnswering),
            (DoorFinding::NoHttpAnswer, Liveness::NotAnswering),
            (DoorFinding::Unresolved, Liveness::Unreachable),
            (DoorFinding::TimedOut, Liveness::Unreachable),
            (DoorFinding::NoRoute, Liveness::Unreachable),
        ] {
            assert_eq!(finding.liveness(), liveness, "{finding:?}");
        }
    }
}
