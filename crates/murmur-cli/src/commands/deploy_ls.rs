//! `mur deploy ls`: every deployment, with whether its door answers now.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::error::CliError;

use super::deploy::read_door_probe;
use super::deploy_state::{load_deployments, url_host_port};

/// The bound on each door probe, from the moment every probe starts: name lookup, connect and the
/// first bytes of the answer together.
pub(crate) const LIVENESS_PROBE_BOUND: Duration = Duration::from_secs(3);

/// How long past [`LIVENESS_PROBE_BOUND`] the listing waits for a probe to report before it reads
/// as [`Liveness::Unreachable`] (a name lookup that blocks past the bound, say).
const COLLECT_MARGIN: Duration = Duration::from_millis(500);

/// How wide the STATUS column is: the widest label, `unknown (unreachable)`.
const STATUS_WIDTH: usize = 21;

/// What a door probe found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Liveness {
    /// The door answered with an HTTP status line, any status.
    Running,
    /// The host refused the connection, or accepted it and sent no status line within the bound.
    NotAnswering,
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

/// `mur deploy ls`: one row per record, in file order. The STATUS column is what a probe of each
/// door from this machine found now, or with `no_check` the stored status marked `(last known)`.
/// Never writes `deployments.json`.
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
        let urls: Vec<String> = records.iter().map(|r| r.url.clone()).collect();
        probe_doors(&urls)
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
