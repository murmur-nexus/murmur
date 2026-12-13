//! A scripted browser for `mur auth login`: starts the login, reads the authorize URL `mur`
//! prints on stderr, and plays the provider's redirect back to the loopback listener as raw
//! HTTP/1.1, so a test controls every byte the listener receives. No real provider is contacted.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use url::Url;

/// How long any step of a login may take before the test fails.
const STEP_DEADLINE: Duration = Duration::from_secs(60);

/// A running `mur auth login`.
pub struct Login {
    child: Child,
    /// The authorize URL `mur` printed; `None` when it exited before printing one.
    pub url: Option<Url>,
    /// The stderr line holding the URL, as printed.
    pub url_line: Option<String>,
    stderr: Arc<Mutex<String>>,
    stderr_done: mpsc::Receiver<()>,
    stdout: thread::JoinHandle<String>,
}

/// What `mur auth login` left when it exited.
pub struct Finished {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

impl Finished {
    pub fn context(&self) -> String {
        format!(
            "status: {}\nstdout:\n{}\nstderr:\n{}",
            self.status, self.stdout, self.stderr
        )
    }

    /// The `error[CODE]` the run printed, if any.
    pub fn error_code(&self) -> Option<&str> {
        let start = self.stderr.find("error[")? + "error[".len();
        let end = start + self.stderr[start..].find(']')?;
        Some(&self.stderr[start..end])
    }
}

/// One answer the listener sent.
pub struct Answer {
    pub status: u16,
    /// Names lowercased.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Answer {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

impl Login {
    /// Starts `command`, a `mur auth login …`, with stdout and stderr piped, and reads stderr
    /// until a line starting with `authorize_prefix` or the end of stderr.
    pub fn start(mut command: Command, authorize_prefix: &str) -> Self {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("mur auth login starts");
        let mut stdout_pipe = child.stdout.take().unwrap();
        let stdout = thread::spawn(move || {
            let mut text = String::new();
            let _ = stdout_pipe.read_to_string(&mut text);
            text
        });
        let stderr = Arc::new(Mutex::new(String::new()));
        let (lines, url_lines) = mpsc::channel::<String>();
        let (done, stderr_done) = mpsc::channel();
        let collected = Arc::clone(&stderr);
        let stderr_pipe = child.stderr.take().unwrap();
        thread::spawn(move || {
            for line in BufReader::new(stderr_pipe).lines() {
                let Ok(line) = line else { break };
                collected.lock().unwrap().push_str(&format!("{line}\n"));
                let _ = lines.send(line);
            }
            let _ = done.send(());
        });
        let deadline = Instant::now() + STEP_DEADLINE;
        let mut url_line = None;
        while let Ok(line) =
            url_lines.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            if line.starts_with(authorize_prefix) {
                url_line = Some(line);
                break;
            }
        }
        let url = url_line.as_deref().map(|line| Url::parse(line).unwrap());
        Self {
            child,
            url,
            url_line,
            stderr,
            stderr_done,
            stdout,
        }
    }

    /// Every value of `key` in the authorize URL's query.
    pub fn param(&self, key: &str) -> Vec<String> {
        self.url
            .as_ref()
            .expect("an authorize URL")
            .query_pairs()
            .filter(|(name, _)| name == key)
            .map(|(_, value)| value.into_owned())
            .collect()
    }

    /// The single value of `key` in the authorize URL's query.
    pub fn one(&self, key: &str) -> String {
        let values = self.param(key);
        assert_eq!(values.len(), 1, "{key}: {values:?}");
        values.into_iter().next().unwrap()
    }

    /// The loopback port `redirect_uri` names.
    pub fn redirect_port(&self) -> u16 {
        Url::parse(&self.one("redirect_uri"))
            .unwrap()
            .port()
            .expect("a port")
    }

    /// Sends `GET <target> HTTP/1.1` to the redirect port and reads the whole answer.
    pub fn browse(&self, target: &str) -> Answer {
        let port = self.redirect_port();
        self.send(&format!(
            "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUser-Agent: scripted-browser\r\n\r\n"
        ))
    }

    /// Sends `request` as written to the redirect port and reads the whole answer.
    pub fn send(&self, request: &str) -> Answer {
        let mut stream = TcpStream::connect(("127.0.0.1", self.redirect_port())).unwrap();
        stream.set_read_timeout(Some(STEP_DEADLINE)).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        let raw = String::from_utf8(raw).unwrap();
        let (head, body) = raw.split_once("\r\n\r\n").expect("a whole answer");
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .and_then(|line| line.split(' ').nth(1))
            .and_then(|code| code.parse().ok())
            .expect("a status line");
        let headers = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_string()))
            .collect();
        Answer {
            status,
            headers,
            body: body.to_string(),
        }
    }

    /// Waits for `mur` to exit, within the step deadline.
    pub fn finish(mut self) -> Finished {
        let deadline = Instant::now() + STEP_DEADLINE;
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                panic!(
                    "mur auth login did not exit; stderr so far:\n{}",
                    self.stderr.lock().unwrap()
                );
            }
            thread::sleep(Duration::from_millis(20));
        };
        let _ = self.stderr_done.recv_timeout(STEP_DEADLINE);
        let stderr = self.stderr.lock().unwrap().clone();
        Finished {
            status,
            stdout: self.stdout.join().unwrap(),
            stderr,
        }
    }
}
