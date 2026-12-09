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

/// Probes the door at `url` from this machine, giving up at `deadline`: connects to its host and
/// port, sends one `GET /.well-known/agent-card.json HTTP/1.0`, and reads up to five bytes.
pub(crate) fn probe_door(url: &str, deadline: Instant) -> Liveness {
    let Some((host, port)) = url_host_port(url) else {
        return Liveness::Unreachable;
    };
    let Ok(addresses) = (host.as_str(), port).to_socket_addrs() else {
        return Liveness::Unreachable;
    };
    let addresses: Vec<SocketAddr> = addresses.collect();
    let mut refused = false;
    let mut stream = None;
    for address in &addresses {
        let Some(left) = remaining(deadline) else {
            break;
        };
        match TcpStream::connect_timeout(address, left) {
            Ok(connected) => {
                stream = Some(connected);
                break;
            }
            Err(error) => {
                refused |= matches!(
                    error.kind(),
                    std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::ConnectionReset
                );
            }
        }
    }
    let Some(mut stream) = stream else {
        return if refused {
            Liveness::NotAnswering
        } else {
            Liveness::Unreachable
        };
    };
    let request = format!("GET /.well-known/agent-card.json HTTP/1.0\r\nHost: {host}\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return Liveness::NotAnswering;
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
        Liveness::Running
    } else {
        Liveness::NotAnswering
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
