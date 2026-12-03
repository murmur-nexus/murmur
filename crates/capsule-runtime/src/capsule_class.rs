//! Whether each test of a nextest list passes as a command inside a contained capsule given only
//! what a capsule manifest can grant: what `mur __capsule-class-check` reports.
//!
//! On the host, every test runs under the enforcement a `mur run` of the reference manifest
//! (`.config/capsule-class.yaml`) gets here, through [`ProgramProbeRunner::run_command`]: the
//! shell tool's own spawn path, with the policy and staging derivations `stage_session` makes.
//! What the check adds to run tests at all (each test binary as an allowed program, a folder a
//! suite reads from outside the work folder) is a [`ProbeWidening`], listed in
//! [`Report::wider_than_reference`].
//!
//! Inside a capsule no namespace can be created, so each test runs under the enclosing capsule's
//! limits narrowed by the reference capsule's Landlock rules ([`ProgramProbeRunner::narrow`]).
//!
//! Per suite, the selected tests run in batches with `--exact` filters; a test that fails or does
//! not report in its batch runs alone, and only a test that fails alone counts as failing. A
//! failing test is then run unconfined on the host (a test that fails there is a host problem),
//! and with one candidate widening at a time from [`candidates`] to name the access it was denied.

use std::{
    collections::{BTreeMap, VecDeque},
    ffi::OsStr,
    io::Read as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};

use serde::Serialize;

use crate::{
    host_paths::{HostPath, HostPathAccess},
    program_probe::{
        CommandRun, ProbeCommand, ProbeInputs, ProbeWidening, ProgramProbeRunner, StepOutcome,
    },
    sandbox::HostProbe,
};

/// The `format` value of the JSON report.
pub const FORMAT: &str = "murmur.capsule-class-check/1";

/// The reference manifest, relative to the folder the check runs in, when none is named.
pub const DEFAULT_REFERENCE: &str = ".config/capsule-class.yaml";

/// How long one test runs alone before it is killed and reported `timed-out`.
pub const DEFAULT_TEST_TIMEOUT: Duration = Duration::from_secs(120);

/// How many tests of one suite run in one batch process.
pub const BATCH_SIZE: usize = 64;

/// The least time a batch runs before it is killed and its unreported tests run alone.
pub const MIN_BATCH_TIMEOUT: Duration = Duration::from_secs(600);

/// The grant text for an access no manifest key grants and the sealed tier binds.
pub const SEALED_BINDS_GRANT: &str = "no manifest key grants it; containment: sealed binds it";

/// The grant text for a folder outside the work folder that only the operator can lend.
pub const HOST_PATHS_GRANT: &str =
    "no manifest key grants it; host_paths in ~/.murmur/config.yaml lends a folder";

/// The grant text for running a program from the work folder or the temporary folder.
pub const WORKDIR_EXEC_GRANT: &str =
    "capabilities.filesystem.workdir_exec: true runs programs from the work and temporary folders";

/// The grant text for an access nothing but an unconfined launch gives.
pub const UNCONFINED_GRANT: &str = "only an unconfined launch";

/// Where the check ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RanIn {
    Host,
    Capsule,
}

impl RanIn {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Capsule => "capsule",
        }
    }
}

/// What the check decided for one test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    /// It passed under the reference capsule's limits.
    Passes,
    /// It fails alone under them. On the host it passes alone unconfined; inside a capsule a
    /// denied access was named for it.
    Refused,
    /// On the host, it fails alone unconfined too.
    FailsOnHost,
    /// Inside a capsule, it fails alone and no denied access could be named.
    Fails,
    /// It outran the per-test timeout alone.
    TimedOut,
}

/// The kind of access a test was denied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Access {
    Read,
    Write,
    Execute,
    Network,
    Socket,
    UnconfinedOnly,
}

impl Access {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Execute => "execute",
            Self::Network => "network",
            Self::Socket => "socket",
            Self::UnconfinedOnly => "unconfined-only",
        }
    }
}

/// How a denied access was found.
pub const HOW_ADDED: &str = "passes when only this is added";
/// How a denied access was found when the test's own output names it.
pub const HOW_OUTPUT: &str = "named in the test's output";

/// One access a test was denied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Denied {
    pub access: Access,
    /// The path the access is on, `None` for an access with none.
    pub target: Option<String>,
    /// [`HOW_ADDED`] or [`HOW_OUTPUT`].
    pub how: String,
    /// What would give it: a manifest key, or why none does.
    pub grant: String,
}

/// One test's line in the report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TestVerdict {
    pub binary_id: String,
    pub test: String,
    pub verdict: Verdict,
    pub denied: Vec<Denied>,
    /// The last few lines the test printed when it did not pass, empty when it passed.
    pub detail: String,
}

/// One way the limits the tests ran under are wider than the reference capsule's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Widened {
    pub what: String,
    pub why: String,
}

/// How many tests got each verdict.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub run: usize,
    pub passes: usize,
    pub refused: usize,
    pub fails_on_host: usize,
    pub fails: usize,
    pub timed_out: usize,
}

impl Counts {
    /// The counts of `tests`.
    #[must_use]
    pub fn of(tests: &[TestVerdict]) -> Self {
        let mut counts = Self {
            run: tests.len(),
            ..Self::default()
        };
        for test in tests {
            match test.verdict {
                Verdict::Passes => counts.passes += 1,
                Verdict::Refused => counts.refused += 1,
                Verdict::FailsOnHost => counts.fails_on_host += 1,
                Verdict::Fails => counts.fails += 1,
                Verdict::TimedOut => counts.timed_out += 1,
            }
        }
        counts
    }
}

/// The report, as `--json` prints it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub format: &'static str,
    pub ran_in: RanIn,
    /// The enclosing capsule's session, `None` on the host.
    pub session_id: Option<String>,
    /// The reference manifest as named on the command line.
    pub reference: String,
    pub containment: String,
    pub mechanism: String,
    pub wider_than_reference: Vec<Widened>,
    pub tests: Vec<TestVerdict>,
    pub counts: Counts,
}

impl Report {
    /// Whether every test passed.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.counts.passes == self.counts.run
    }
}

/// Why the check could not run: unusable input, or a host where no sandbox can be installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckError {
    /// The runtime's diagnostic code, when the refusal has one.
    pub code: Option<&'static str>,
    pub reason: String,
    pub hint: Option<String>,
}

impl CheckError {
    fn input(reason: String) -> Self {
        Self {
            code: None,
            reason,
            hint: None,
        }
    }
}

// ---- the nextest list -----------------------------------------------------------------------

/// One test a list selects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedTest {
    pub name: String,
    /// Marked `#[ignore]`: run with `--include-ignored`.
    pub ignored: bool,
}

/// One test binary of a list, with the tests it selects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suite {
    pub binary_id: String,
    pub binary_path: PathBuf,
    /// The package folder, where nextest starts the binary.
    pub cwd: PathBuf,
    pub package_name: Option<String>,
    pub package_version: Option<String>,
    /// The package's own programs, as `CARGO_BIN_EXE_<name>` names them.
    pub bin_exes: Vec<(String, PathBuf)>,
    pub tests: Vec<ListedTest>,
}

/// What [`parse_nextest_list`] read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TestList {
    pub suites: Vec<Suite>,
    /// `rust-build-meta.target-directory`, when the list carries it.
    pub target_directory: Option<PathBuf>,
}

impl TestList {
    /// How many tests the list selects.
    #[must_use]
    pub fn test_count(&self) -> usize {
        self.suites.iter().map(|suite| suite.tests.len()).sum()
    }
}

/// Reads `cargo nextest list --message-format json` output. A test is selected when its
/// `filter-match.status` is `matches`; a suite selecting none is left out.
pub fn parse_nextest_list(text: &str) -> Result<TestList, String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|error| format!("not a nextest list: {error}"))?;
    let suites = value
        .get("rust-suites")
        .and_then(serde_json::Value::as_object)
        .ok_or("not a nextest list: no rust-suites object")?;
    let meta = value.get("rust-build-meta");
    let target_directory = meta
        .and_then(|meta| meta.get("target-directory"))
        .and_then(serde_json::Value::as_str)
        .map(PathBuf::from);
    let mut bin_exes: BTreeMap<String, Vec<(String, PathBuf)>> = BTreeMap::new();
    if let Some(binaries) = meta
        .and_then(|meta| meta.get("non-test-binaries"))
        .and_then(serde_json::Value::as_object)
    {
        for (package_id, entries) in binaries {
            for entry in entries.as_array().into_iter().flatten() {
                let kind = entry.get("kind").and_then(serde_json::Value::as_str);
                let (Some(name), Some(path)) = (
                    entry.get("name").and_then(serde_json::Value::as_str),
                    entry.get("path").and_then(serde_json::Value::as_str),
                ) else {
                    continue;
                };
                if kind.is_some_and(|kind| kind != "bin-exe") {
                    continue;
                }
                let path = match &target_directory {
                    Some(target) if Path::new(path).is_relative() => target.join(path),
                    _ => PathBuf::from(path),
                };
                bin_exes
                    .entry(package_id.clone())
                    .or_default()
                    .push((name.to_string(), path));
            }
        }
    }
    let mut list = TestList {
        suites: Vec::new(),
        target_directory,
    };
    for (key, suite) in suites {
        let text_of = |field: &str| {
            suite
                .get(field)
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        };
        let binary_id = text_of("binary-id").unwrap_or_else(|| key.clone());
        let binary_path =
            text_of("binary-path").ok_or_else(|| format!("suite {binary_id}: no binary-path"))?;
        let cwd = text_of("cwd").ok_or_else(|| format!("suite {binary_id}: no cwd"))?;
        let package_id = text_of("package-id");
        let package_version = package_id.as_deref().and_then(package_version_of);
        let mut tests: Vec<ListedTest> = Vec::new();
        if let Some(cases) = suite
            .get("testcases")
            .and_then(serde_json::Value::as_object)
        {
            for (name, case) in cases {
                let matches = case
                    .get("filter-match")
                    .and_then(|filter| filter.get("status"))
                    .and_then(serde_json::Value::as_str)
                    == Some("matches");
                if matches {
                    tests.push(ListedTest {
                        name: name.clone(),
                        ignored: case
                            .get("ignored")
                            .and_then(serde_json::Value::as_bool)
                            .unwrap_or(false),
                    });
                }
            }
        }
        if tests.is_empty() {
            continue;
        }
        list.suites.push(Suite {
            binary_id,
            binary_path: PathBuf::from(binary_path),
            cwd: PathBuf::from(cwd),
            package_name: text_of("package-name"),
            package_version,
            bin_exes: package_id
                .and_then(|id| bin_exes.get(&id).cloned())
                .unwrap_or_default(),
            tests,
        });
    }
    Ok(list)
}

/// The version a Cargo package id ends with: `path+file:///x#0.13.0-dev` or `…#name@0.13.0`.
fn package_version_of(package_id: &str) -> Option<String> {
    let fragment = package_id.rsplit_once('#')?.1;
    let version = fragment
        .rsplit_once('@')
        .map_or(fragment, |(_, version)| version);
    version
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit())
        .then(|| version.to_string())
}

/// The environment nextest gives a test of `suite` at run time.
fn harness_env(suite: &Suite) -> Vec<(String, String)> {
    let mut env = vec![
        (
            "CARGO_MANIFEST_DIR".to_string(),
            suite.cwd.display().to_string(),
        ),
        ("NEXTEST".to_string(), "1".to_string()),
        (
            "NEXTEST_EXECUTION_MODE".to_string(),
            "process-per-test".to_string(),
        ),
    ];
    if let Some(name) = &suite.package_name {
        env.push(("CARGO_PKG_NAME".to_string(), name.clone()));
    }
    if let Some(version) = &suite.package_version {
        env.push(("CARGO_PKG_VERSION".to_string(), version.clone()));
        let (core, pre) = version.split_once('-').unwrap_or((version, ""));
        let mut parts = core.split('.');
        for name in [
            "CARGO_PKG_VERSION_MAJOR",
            "CARGO_PKG_VERSION_MINOR",
            "CARGO_PKG_VERSION_PATCH",
        ] {
            env.push((name.to_string(), parts.next().unwrap_or("0").to_string()));
        }
        env.push(("CARGO_PKG_VERSION_PRE".to_string(), pre.to_string()));
    }
    for (name, path) in &suite.bin_exes {
        for prefix in ["CARGO_BIN_EXE_", "NEXTEST_BIN_EXE_"] {
            env.push((format!("{prefix}{name}"), path.display().to_string()));
        }
    }
    env
}

// ---- libtest output ---------------------------------------------------------------------------

/// What libtest printed for one test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestOutcome {
    Ok,
    Failed,
    Ignored,
}

/// Each `test <name> ... ok|FAILED|ignored` result in a libtest run's output. A result printed
/// on a later line than its `test <name> ... ` head, as when a test writes to its stderr
/// directly while it runs, is matched to the last head still open.
#[must_use]
pub fn parse_libtest_output(output: &str) -> BTreeMap<String, TestOutcome> {
    fn outcome_of(text: &str) -> Option<TestOutcome> {
        let text = text.trim();
        if text == "ok" {
            Some(TestOutcome::Ok)
        } else if text == "FAILED" {
            Some(TestOutcome::Failed)
        } else if text == "ignored" || text.starts_with("ignored, ") {
            Some(TestOutcome::Ignored)
        } else {
            None
        }
    }
    let mut results = BTreeMap::new();
    let mut open: Option<String> = None;
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("test ") {
            if let Some((name, after)) = rest.split_once(" ... ") {
                match outcome_of(after) {
                    Some(outcome) => {
                        results.insert(name.to_string(), outcome);
                        open = None;
                    }
                    None => open = Some(name.to_string()),
                }
                continue;
            }
            if let Some(name) = rest.strip_suffix(" ...") {
                open = Some(name.to_string());
                continue;
            }
        }
        if let Some(name) = &open {
            let tail = line.rsplit(' ').next().unwrap_or(line);
            if let Some(outcome) = outcome_of(line).or_else(|| outcome_of(tail)) {
                results.insert(name.clone(), outcome);
                open = None;
            }
        }
    }
    results
}

// ---- denied paths ----------------------------------------------------------------------------

/// Every absolute path `output` reports as denied, once each in order, with the access its line
/// suggests: a `Permission denied` line (read through [`crate::program_probe::denied_host_path`])
/// or a line saying the path `could not be read`.
#[must_use]
pub fn denied_paths(output: &str) -> Vec<(PathBuf, Access)> {
    let mut found: Vec<(PathBuf, Access)> = Vec::new();
    for line in output.lines() {
        let lower = line.to_ascii_lowercase();
        let named = crate::program_probe::denied_host_path(line)
            .or_else(|| path_before(line, "Permission denied").map(|path| (path, false)))
            .or_else(|| path_before(line, "could not be read").map(|path| (path, false)));
        let Some((path, executed)) = named else {
            continue;
        };
        let access = if executed || lower.contains("cannot execute") {
            Access::Execute
        } else if ["write", "create", "creat", "mkdir", "rename", "remove"]
            .iter()
            .any(|verb| lower.contains(verb))
        {
            Access::Write
        } else {
            Access::Read
        };
        if !found.iter().any(|(seen, _)| *seen == path) {
            found.push((path, access));
        }
    }
    found
}

/// The absolute path ending right before `marker` in `line`.
fn path_before(line: &str, marker: &str) -> Option<PathBuf> {
    let at = line.find(marker)?;
    let before = line[..at].trim_end();
    let start = before.rfind(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '`'));
    let word = &before[start.map_or(0, |start| start + 1)..];
    let word = word.trim_end_matches([':', ',', '\'', '"', '`']);
    (word.starts_with('/') && word.len() > 1).then(|| PathBuf::from(word))
}

// ---- verdicts -------------------------------------------------------------------------------

/// How a run of one test alone ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alone {
    Passed,
    Failed,
    TimedOut,
}

/// A host-mode verdict from the confined run alone and, when it did not pass, the unconfined one.
#[must_use]
pub fn host_verdict(confined: Alone, unconfined: Option<Alone>) -> Verdict {
    match (confined, unconfined) {
        (Alone::Passed, _) => Verdict::Passes,
        (Alone::TimedOut, _) => Verdict::TimedOut,
        (Alone::Failed, Some(Alone::Passed)) => Verdict::Refused,
        (Alone::Failed, _) => Verdict::FailsOnHost,
    }
}

/// A capsule-mode verdict from the confined run alone and whether a denied access was named.
#[must_use]
pub fn capsule_verdict(confined: Alone, named: bool) -> Verdict {
    match confined {
        Alone::Passed => Verdict::Passes,
        Alone::TimedOut => Verdict::TimedOut,
        Alone::Failed if named => Verdict::Refused,
        Alone::Failed => Verdict::Fails,
    }
}

/// The grant text for `access` on `target`: what the sealed tier binds, a folder only
/// `host_paths` lends, or only an unconfined launch.
#[must_use]
pub fn grant_for(access: Access, target: Option<&Path>) -> String {
    match (access, target) {
        (Access::UnconfinedOnly, _) => UNCONFINED_GRANT.to_string(),
        (Access::Read, Some(target)) if sealed_etc_path(target) => SEALED_BINDS_GRANT.to_string(),
        (Access::Execute, None) => WORKDIR_EXEC_GRANT.to_string(),
        (Access::Execute, Some(_)) => "capabilities.shell.allow names programs on PATH; one \
             outside it is not grantable"
            .to_string(),
        (Access::Network, _) => "capabilities.network.allow".to_string(),
        (Access::Socket, _) => "capabilities.network.unix_sockets".to_string(),
        (_, Some(_)) => HOST_PATHS_GRANT.to_string(),
        (_, None) => "no manifest key grants it".to_string(),
    }
}

/// Whether `path` is one of the `/etc` entries the sealed tier binds.
fn sealed_etc_path(path: &Path) -> bool {
    crate::sealed::SEALED_ETC_PATHS
        .iter()
        .any(|entry| path == Path::new(entry.path))
}

// ---- rendering ------------------------------------------------------------------------------

/// The text report.
#[must_use]
pub fn render_text(report: &Report) -> String {
    let mut out = String::new();
    out.push_str(&format!("ran in: {}\n", report.ran_in.as_str()));
    match report.ran_in {
        RanIn::Host => out.push_str(&format!(
            "limits: {} as mur run applies it here (containment {}, {})\n",
            report.reference, report.containment, report.mechanism
        )),
        RanIn::Capsule => out.push_str(&format!(
            "limits: {} narrowed inside capsule {} (containment {}, {})\n",
            report.reference,
            report.session_id.as_deref().unwrap_or("unknown"),
            report.containment,
            report.mechanism
        )),
    }
    if report.wider_than_reference.is_empty() {
        out.push_str("wider than that capsule: nothing\n");
    } else {
        out.push_str("wider than that capsule:\n");
        for widened in &report.wider_than_reference {
            out.push_str(&format!("  - {} ({})\n", widened.what, widened.why));
        }
    }
    for test in &report.tests {
        let last_line = test.detail.lines().last().unwrap_or("").to_string();
        let line = match test.verdict {
            Verdict::Passes => continue,
            Verdict::Refused => {
                let denied: Vec<String> = test.denied.iter().map(render_denied).collect();
                format!(
                    "refused: {} {}: {}",
                    test.binary_id,
                    test.test,
                    if denied.is_empty() {
                        "no denied access named".to_string()
                    } else {
                        denied.join("; ")
                    }
                )
            }
            Verdict::FailsOnHost => {
                format!(
                    "fails on host: {} {}: {last_line}",
                    test.binary_id, test.test
                )
            }
            Verdict::Fails => format!("fails: {} {}: {last_line}", test.binary_id, test.test),
            Verdict::TimedOut => {
                format!("timed out: {} {}: {last_line}", test.binary_id, test.test)
            }
        };
        out.push_str(&line);
        out.push('\n');
    }
    let counts = &report.counts;
    out.push_str(&format!(
        "run {} passes {} refused {} fails-on-host {} fails {} timed-out {}\n",
        counts.run,
        counts.passes,
        counts.refused,
        counts.fails_on_host,
        counts.fails,
        counts.timed_out
    ));
    out.push_str(if report.passed() {
        "PASS\n"
    } else {
        "CHECK FAILED\n"
    });
    out
}

fn render_denied(denied: &Denied) -> String {
    match &denied.target {
        Some(target) => format!(
            "denied {} {target} ({})",
            denied.access.as_str(),
            denied.grant
        ),
        None => format!("denied {} ({})", denied.access.as_str(), denied.grant),
    }
}

// ---- where the check runs -------------------------------------------------------------------

/// The variable every capsule shell command is given: its session's runtime directory.
pub const RUNTIME_DIR_ENV: &str = "MURMUR_RUNTIME_DIR";

/// Where a process with `runtime_dir` (the value of [`RUNTIME_DIR_ENV`]) and `/proc/self/status`
/// text `status` runs: in a capsule only when both the variable is set and the status shows
/// `no_new_privs` and a seccomp filter, with the session named by the runtime directory's last
/// component. The variable alone never makes it a capsule.
#[must_use]
pub fn ran_in_from(runtime_dir: Option<&OsStr>, status: &str) -> (RanIn, Option<String>) {
    let field = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .map(str::trim)
    };
    let confined = field("NoNewPrivs:") == Some("1") && field("Seccomp:") == Some("2");
    match runtime_dir.filter(|dir| !dir.is_empty()) {
        Some(dir) if confined => {
            let path = Path::new(dir);
            let session = path
                .file_name()
                .filter(|name| *name != "runtime")
                .or_else(|| path.parent().and_then(Path::file_name))
                .map(|name| name.to_string_lossy().into_owned());
            (RanIn::Capsule, session)
        }
        _ => (RanIn::Host, None),
    }
}

/// [`ran_in_from`] for this process.
#[must_use]
pub fn detect_ran_in() -> (RanIn, Option<String>) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    ran_in_from(std::env::var_os(RUNTIME_DIR_ENV).as_deref(), &status)
}

// ---- running --------------------------------------------------------------------------------

/// What [`run_check`] needs besides the list.
#[derive(Debug, Clone)]
pub struct CheckOptions {
    /// The reference manifest as named, for the report.
    pub reference: String,
    /// Its text.
    pub manifest_yaml: String,
    /// The accessible root, as a capsule's work folder.
    pub work_folder: PathBuf,
    pub jobs: usize,
    pub timeout: Duration,
}

/// How tests are confined.
enum Confinement {
    /// Through the shell tool's spawn path, on the host.
    Host { runner: ProgramProbeRunner },
    /// Narrowed with Landlock inside the enclosing capsule, or under its limits alone when the
    /// narrowing was refused.
    Capsule {
        runner: ProgramProbeRunner,
        narrowed: bool,
        temp: Option<PathBuf>,
        home: Option<PathBuf>,
    },
}

/// Everything one check holds while it runs.
struct Check<'a> {
    confinement: Confinement,
    options: &'a CheckOptions,
    base: ProbeWidening,
}

/// Runs every test `list` selects as [`run_check`]'s module documentation says, and reports.
pub fn run_check(list: &TestList, options: &CheckOptions) -> Result<Report, CheckError> {
    let manifest =
        murmur_artifact::RuntimeManifest::from_yaml_str_without_secrets(&options.manifest_yaml)
            .map_err(|error| CheckError::input(format!("{}: {error}", options.reference)))?;
    let policy = crate::capability_policy_from_runtime_manifest(&manifest);
    let work_folder = std::fs::canonicalize(&options.work_folder).map_err(|error| {
        CheckError::input(format!(
            "the work folder {}: {error}",
            options.work_folder.display()
        ))
    })?;
    let inputs = ProbeInputs {
        declared_floor: policy.containment_floor,
        policy,
        workdir: work_folder.clone(),
        pinned_tools: Vec::new(),
        declared_tools: Vec::new(),
    };
    let (ran_in, session_id) = detect_ran_in();
    let (base, mut wider) = base_widening(list, &work_folder);
    let confinement = match ran_in {
        RanIn::Host => {
            let runner = ProgramProbeRunner::new(inputs, HostProbe::probe());
            preflight(&runner, &work_folder)?;
            Confinement::Host { runner }
        }
        RanIn::Capsule => {
            let runner = ProgramProbeRunner::unprepared(inputs, HostProbe::probe());
            let temp = std::env::var_os("TMPDIR").map(PathBuf::from);
            let home = std::env::var_os("HOME").map(PathBuf::from);
            let narrowed = match narrowing_works(&runner, &work_folder, &base, &temp, &home) {
                Ok(()) => true,
                Err(error) => {
                    wider.push(Widened {
                        what: "filesystem: the enclosing capsule's".to_string(),
                        why: format!(
                            "the reference capsule's Landlock rules could not be added on top of \
                             it: {error}"
                        ),
                    });
                    false
                }
            };
            wider.push(Widened {
                what: "network reach: the enclosing capsule's".to_string(),
                why: "no network namespace can be created inside a capsule".to_string(),
            });
            wider.push(Widened {
                what: "environment: the enclosing capsule's".to_string(),
                why: "tests get the check's own environment plus nextest's".to_string(),
            });
            if narrowed {
                for folder in [&temp, &home].into_iter().flatten() {
                    wider.push(Widened {
                        what: format!("{} read-write", folder.display()),
                        why: "the enclosing capsule's temporary or home folder stands in for the \
                              reference capsule's own"
                            .to_string(),
                    });
                }
            }
            Confinement::Capsule {
                runner,
                narrowed,
                temp,
                home,
            }
        }
    };
    let (containment, mechanism) = match &confinement {
        Confinement::Host { runner } => (
            runner.containment().as_str().to_string(),
            runner.mechanism().to_string(),
        ),
        Confinement::Capsule {
            runner, narrowed, ..
        } => (
            runner.containment().as_str().to_string(),
            if *narrowed {
                "landlock (narrowed inside the capsule)".to_string()
            } else {
                "the enclosing capsule's".to_string()
            },
        ),
    };
    let check = Check {
        confinement,
        options,
        base,
    };
    let tests = check.run_all(list, ran_in);
    let counts = Counts::of(&tests);
    Ok(Report {
        format: FORMAT,
        ran_in,
        session_id,
        reference: options.reference.clone(),
        containment,
        mechanism,
        wider_than_reference: wider,
        tests,
        counts,
    })
}

/// What every test is given beyond the reference manifest, and the report's line for each part.
/// The repository of a git worktree at `workspace`: the folder its `.git` file points at, or that
/// folder's `commondir` when it names one. `None` when `.git` is a folder or absent.
fn worktree_repository(workspace: &Path) -> Option<PathBuf> {
    let pointer = std::fs::read_to_string(workspace.join(".git")).ok()?;
    let git_dir = workspace.join(pointer.strip_prefix("gitdir:")?.trim());
    let repository = match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(common) => git_dir.join(common.trim()),
        Err(_) => git_dir,
    };
    std::fs::canonicalize(repository).ok()
}

fn base_widening(list: &TestList, work_folder: &Path) -> (ProbeWidening, Vec<Widened>) {
    let mut widening = ProbeWidening::default();
    let mut wider: Vec<Widened> = Vec::new();
    let inside = |path: &Path| {
        std::fs::canonicalize(path)
            .unwrap_or_else(|_| path.to_path_buf())
            .starts_with(work_folder)
    };
    for suite in &list.suites {
        let programs =
            std::iter::once(&suite.binary_path).chain(suite.bin_exes.iter().map(|(_, path)| path));
        for program in programs {
            if widening.programs.contains(program) {
                continue;
            }
            widening.programs.push(program.clone());
            let folder = program
                .parent()
                .map_or_else(String::new, |folder| folder.display().to_string());
            wider.push(Widened {
                what: format!(
                    "{} runs as an allowed program (folder {folder})",
                    program.display()
                ),
                why: if *program == suite.binary_path {
                    format!("the test binary of {}", suite.binary_id)
                } else {
                    format!("a program of {}'s package its tests start", suite.binary_id)
                },
            });
        }
    }
    let mut read_root = |folder: &Path, why: String| {
        let folder = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
        if folder.is_dir()
            && !folder.starts_with(work_folder)
            && !widening
                .host_paths
                .iter()
                .any(|lent| folder.starts_with(&lent.path))
        {
            wider.push(Widened {
                what: format!("{} readable", folder.display()),
                why,
            });
            widening.host_paths.push(HostPath {
                declared: folder.display().to_string(),
                path: folder,
                access: HostPathAccess::Read,
                credential_locations: Vec::new(),
            });
        }
    };
    // The folder the suites' package folders and the build output folder share, as the list
    // spells them: the workspace, whose files a test reads beside its own package's.
    let spelled: Vec<&Path> = list
        .suites
        .iter()
        .map(|suite| suite.cwd.as_path())
        .chain(list.target_directory.as_deref())
        .collect();
    if let Some(workspace) = common_ancestor(&spelled) {
        if !inside(&workspace) {
            read_root(
                &workspace,
                "the workspace the suites' package folders lie in is outside the work folder"
                    .to_string(),
            );
        }
        if let Some(repository) = worktree_repository(&workspace) {
            read_root(
                &repository,
                "the workspace is a git worktree, and the repository `git` reads lies outside it"
                    .to_string(),
            );
        }
    }
    if let Some(target) = &list.target_directory {
        if !inside(target) {
            read_root(
                target,
                "the list's build output folder lies outside the work folder; a capsule building \
                 in its work folder has it inside"
                    .to_string(),
            );
            let temp = target.join("tmp");
            if let Ok(temp) = std::fs::canonicalize(&temp) {
                if temp.is_dir() {
                    wider.push(Widened {
                        what: format!("{} read-write", temp.display()),
                        why: "CARGO_TARGET_TMPDIR, inside the build output folder that lies \
                              outside the work folder"
                            .to_string(),
                    });
                    widening.host_paths.push(HostPath {
                        declared: temp.display().to_string(),
                        path: temp,
                        access: HostPathAccess::ReadWrite,
                        credential_locations: Vec::new(),
                    });
                }
            }
        }
    }
    (widening, wider)
}

/// The deepest folder every one of `paths` lies in, `None` for no paths or only `/` shared.
fn common_ancestor(paths: &[&Path]) -> Option<PathBuf> {
    let (first, rest) = paths.split_first()?;
    let mut shared = first.to_path_buf();
    while !rest.iter().all(|path| path.starts_with(&shared)) {
        if !shared.pop() {
            return None;
        }
    }
    (shared.parent().is_some()).then_some(shared)
}

/// Refuses a host where the reference capsule's sandbox cannot be prepared.
fn preflight(runner: &ProgramProbeRunner, work_folder: &Path) -> Result<(), CheckError> {
    if runner.unconfined() || runner.environment_only() {
        return Err(CheckError {
            code: None,
            reason: format!(
                "no kernel sandbox restricts a capsule's commands on this host (mechanism {})",
                runner.mechanism()
            ),
            hint: Some(
                "see the Host and Containment sections of mur doctor for what this host can back"
                    .to_string(),
            ),
        });
    }
    let command = ProbeCommand {
        argv: vec!["sh".to_string(), "-c".to_string(), "exit 0".to_string()],
        env: Vec::new(),
        cwd: None,
        timeout: Duration::from_secs(60),
    };
    match runner
        .run_command(Some(work_folder), &command, &ProbeWidening::default())
        .outcome
    {
        StepOutcome::NoSandbox { code, reason, hint } => Err(CheckError {
            code,
            reason,
            hint: Some(hint),
        }),
        StepOutcome::NotStarted { message } => Err(CheckError {
            code: None,
            reason: format!("no command can start in the reference capsule here: {message}"),
            hint: None,
        }),
        _ => Ok(()),
    }
}

/// Whether a command narrowed to the reference capsule's Landlock rules starts here.
fn narrowing_works(
    runner: &ProgramProbeRunner,
    work_folder: &Path,
    base: &ProbeWidening,
    temp: &Option<PathBuf>,
    home: &Option<PathBuf>,
) -> Result<(), String> {
    let command = ProbeCommand {
        argv: vec!["sh".to_string(), "-c".to_string(), "exit 0".to_string()],
        env: Vec::new(),
        cwd: None,
        timeout: Duration::from_secs(60),
    };
    let run = narrowed_run(runner, work_folder, &command, base, temp, home)?;
    match run.outcome {
        StepOutcome::Exited { exit_code: 0, .. } => Ok(()),
        StepOutcome::Exited { exit_code, stderr } => Err(format!(
            "a narrowed `sh -c 'exit 0'` exited {exit_code}: {}",
            crate::program_probe::tail_lines(&stderr)
        )),
        StepOutcome::NotStarted { message } => Err(message),
        StepOutcome::TimedOut { .. } => Err("a narrowed `sh -c 'exit 0'` timed out".to_string()),
        StepOutcome::NoSandbox { reason, .. } => Err(reason),
    }
}

#[cfg(target_os = "linux")]
fn narrowed_run(
    runner: &ProgramProbeRunner,
    work_folder: &Path,
    command: &ProbeCommand,
    widening: &ProbeWidening,
    temp: &Option<PathBuf>,
    home: &Option<PathBuf>,
) -> Result<CommandRun, String> {
    let mut spawned = plain_command(work_folder, command)?;
    runner.narrow(
        &mut spawned,
        work_folder,
        widening,
        temp.as_deref(),
        home.as_deref(),
    )?;
    Ok(run_plain(spawned, command.timeout))
}

#[cfg(not(target_os = "linux"))]
fn narrowed_run(
    _runner: &ProgramProbeRunner,
    _work_folder: &Path,
    _command: &ProbeCommand,
    _widening: &ProbeWidening,
    _temp: &Option<PathBuf>,
    _home: &Option<PathBuf>,
) -> Result<CommandRun, String> {
    Err("Landlock exists only on Linux".to_string())
}

/// `command` as a plain process: this process's environment with the command's own added, in
/// its `cwd` (else `work_folder`), its own process group, output piped.
fn plain_command(work_folder: &Path, command: &ProbeCommand) -> Result<Command, String> {
    use std::os::unix::process::CommandExt as _;
    let (binary, args) = command
        .argv
        .split_first()
        .ok_or_else(|| "the command is empty".to_string())?;
    let mut spawned = Command::new(binary);
    spawned
        .args(args)
        .current_dir(command.cwd.as_deref().unwrap_or(work_folder))
        .envs(command.env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    Ok(spawned)
}

/// Runs a prepared plain process to its exit, or kills its group at `timeout`.
fn run_plain(mut command: Command, timeout: Duration) -> CommandRun {
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return CommandRun {
                outcome: StepOutcome::NotStarted {
                    message: error.to_string(),
                },
                stdout: String::new(),
            }
        }
    };
    let drain = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let stdout = drain(
        child
            .stdout
            .take()
            .map(|pipe| Box::new(pipe) as Box<dyn std::io::Read + Send>),
    );
    let stderr = drain(
        child
            .stderr
            .take()
            .map(|pipe| Box::new(pipe) as Box<dyn std::io::Read + Send>),
    );
    let started = Instant::now();
    let pgid = i64::from(child.id());
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() >= timeout => {
                timed_out = true;
                crate::formation_launch::signal_group(pgid, libc::SIGKILL);
                break child.wait().ok();
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => break None,
        }
    };
    // What the test left running holds its pipes open; it is killed with its group.
    crate::formation_launch::signal_group(pgid, libc::SIGKILL);
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    let outcome = if timed_out {
        StepOutcome::TimedOut { timeout, stderr }
    } else {
        StepOutcome::Exited {
            exit_code: status.as_ref().map_or(-1, crate::shell::exit_code_of),
            stderr,
        }
    };
    CommandRun { outcome, stdout }
}

/// One candidate widening: what it adds, and the access it names when it alone makes a failing
/// test pass.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub widening: ProbeWidening,
    pub access: Access,
    pub target: Option<PathBuf>,
}

/// The widenings tried, one at a time, for a test that fails under the reference capsule: each
/// path `named` in its output, `filesystem.workdir_exec`, each `/etc` entry the sealed tier binds
/// and `scoped` does not grant, the invoking user's real `home`, read, and the host `/tmp`, write.
/// An unconfined launch, the last candidate, is not a widening and is not listed.
#[must_use]
pub fn candidates(named: &[(PathBuf, Access)], home: Option<&Path>) -> Vec<Candidate> {
    candidates_of(named, home, true)
}

/// `folder` lent with `access`, as a `host_paths` entry would lend it.
fn lend(folder: PathBuf, access: HostPathAccess) -> HostPath {
    HostPath {
        declared: folder.display().to_string(),
        path: std::fs::canonicalize(&folder).unwrap_or(folder),
        access,
        credential_locations: Vec::new(),
    }
}

fn named_only(named: &[(PathBuf, Access)]) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    let folder_of = |path: &Path| {
        let mut folder = if path.is_dir() {
            path.to_path_buf()
        } else {
            path.parent().map(Path::to_path_buf).unwrap_or_default()
        };
        while !folder.as_os_str().is_empty() && !folder.is_dir() {
            folder = folder.parent().map(Path::to_path_buf).unwrap_or_default();
        }
        folder
    };
    for (path, access) in named {
        let candidate = match access {
            Access::Execute => Candidate {
                widening: ProbeWidening {
                    programs: vec![path.clone()],
                    ..ProbeWidening::default()
                },
                access: Access::Execute,
                target: Some(path.clone()),
            },
            Access::Write => {
                let folder = folder_of(path);
                if folder.as_os_str().is_empty() || folder == Path::new("/") {
                    continue;
                }
                Candidate {
                    widening: ProbeWidening {
                        host_paths: vec![lend(folder.clone(), HostPathAccess::ReadWrite)],
                        ..ProbeWidening::default()
                    },
                    access: Access::Write,
                    target: Some(folder),
                }
            }
            _ if path.is_file() => Candidate {
                widening: ProbeWidening {
                    read_files: vec![path.clone()],
                    ..ProbeWidening::default()
                },
                access: Access::Read,
                target: Some(path.clone()),
            },
            _ => {
                let folder = folder_of(path);
                if folder.as_os_str().is_empty() || folder == Path::new("/") {
                    continue;
                }
                Candidate {
                    widening: ProbeWidening {
                        host_paths: vec![lend(folder.clone(), HostPathAccess::Read)],
                        ..ProbeWidening::default()
                    },
                    access: Access::Read,
                    target: Some(folder),
                }
            }
        };
        out.push(candidate);
    }
    out
}

/// The candidates [`candidates`] tries first: one for each path `named` in a test's output, read
/// as a file, read as a folder, written as a folder or run as a program by the access named.
#[must_use]
pub fn named_candidates(named: &[(PathBuf, Access)]) -> Vec<Candidate> {
    candidates_of(named, None, false)
}

fn candidates_of(
    named: &[(PathBuf, Access)],
    home: Option<&Path>,
    catalogue: bool,
) -> Vec<Candidate> {
    let mut out = named_only(named);
    if !catalogue {
        return out;
    }
    out.push(Candidate {
        widening: ProbeWidening {
            workdir_exec: true,
            ..ProbeWidening::default()
        },
        access: Access::Execute,
        target: None,
    });
    for entry in crate::sealed::SEALED_ETC_PATHS {
        let path = PathBuf::from(entry.path);
        if crate::sandbox::SCOPED_NAME_RESOLUTION_PATHS.contains(&entry.path) || !path.exists() {
            continue;
        }
        let widening = if entry.directory && path.is_dir() {
            ProbeWidening {
                host_paths: vec![lend(path.clone(), HostPathAccess::Read)],
                ..ProbeWidening::default()
            }
        } else {
            ProbeWidening {
                read_files: vec![path.clone()],
                ..ProbeWidening::default()
            }
        };
        out.push(Candidate {
            widening,
            access: Access::Read,
            target: Some(path),
        });
    }
    if let Some(home) = home.filter(|home| home.is_dir()) {
        out.push(Candidate {
            widening: ProbeWidening {
                host_paths: vec![lend(home.to_path_buf(), HostPathAccess::Read)],
                ..ProbeWidening::default()
            },
            access: Access::Read,
            target: Some(home.to_path_buf()),
        });
    }
    out.push(Candidate {
        widening: ProbeWidening {
            host_paths: vec![lend(PathBuf::from("/tmp"), HostPathAccess::ReadWrite)],
            ..ProbeWidening::default()
        },
        access: Access::Write,
        target: Some(PathBuf::from("/tmp")),
    });
    out
}

/// One test still to decide after its batch, with the suite it belongs to.
struct Pending<'l> {
    suite: &'l Suite,
    test: &'l ListedTest,
}

impl Check<'_> {
    fn run_all(&self, list: &TestList, ran_in: RanIn) -> Vec<TestVerdict> {
        let mut batches: VecDeque<(&Suite, Vec<&ListedTest>)> = VecDeque::new();
        for suite in &list.suites {
            for chunk in suite.tests.chunks(BATCH_SIZE) {
                batches.push_back((suite, chunk.iter().collect()));
            }
        }
        let passed: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
        let pending: Mutex<Vec<Pending<'_>>> = Mutex::new(Vec::new());
        let queue = Mutex::new(batches);
        let jobs = self.options.jobs.max(1);
        std::thread::scope(|scope| {
            for _ in 0..jobs {
                scope.spawn(|| loop {
                    let next = lock(&queue).pop_front();
                    let Some((suite, tests)) = next else { break };
                    let results = self.run_batch(suite, &tests);
                    for test in tests {
                        if results.get(&test.name) == Some(&TestOutcome::Ok) {
                            lock(&passed).push((suite.binary_id.clone(), test.name.clone()));
                        } else {
                            lock(&pending).push(Pending { suite, test });
                        }
                    }
                });
            }
        });
        let pending = pending.into_inner().unwrap_or_else(|e| e.into_inner());
        let queue = Mutex::new(pending.into_iter().collect::<VecDeque<_>>());
        let decided: Mutex<Vec<TestVerdict>> = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..jobs {
                scope.spawn(|| loop {
                    let next = lock(&queue).pop_front();
                    let Some(Pending { suite, test }) = next else {
                        break;
                    };
                    let verdict = self.decide(suite, test, ran_in);
                    lock(&decided).push(verdict);
                });
            }
        });
        let mut tests: Vec<TestVerdict> = passed
            .into_inner()
            .unwrap_or_else(|e| e.into_inner())
            .into_iter()
            .map(|(binary_id, test)| TestVerdict {
                binary_id,
                test,
                verdict: Verdict::Passes,
                denied: Vec::new(),
                detail: String::new(),
            })
            .collect();
        tests.extend(decided.into_inner().unwrap_or_else(|e| e.into_inner()));
        tests.sort_by(|a, b| (&a.binary_id, &a.test).cmp(&(&b.binary_id, &b.test)));
        tests
    }

    fn batch_timeout(&self) -> Duration {
        (self.options.timeout * 5).max(MIN_BATCH_TIMEOUT)
    }

    /// The test binary's command for `names`, one at a time in the process.
    fn test_command(
        &self,
        suite: &Suite,
        names: &[&ListedTest],
        timeout: Duration,
    ) -> ProbeCommand {
        let mut argv = vec![
            suite.binary_path.display().to_string(),
            "--exact".to_string(),
        ];
        argv.extend(names.iter().map(|test| test.name.clone()));
        argv.extend(["--test-threads".to_string(), "1".to_string()]);
        if names.iter().any(|test| test.ignored) {
            argv.push("--include-ignored".to_string());
        }
        ProbeCommand {
            argv,
            env: harness_env(suite),
            cwd: Some(suite.cwd.clone()),
            timeout,
        }
    }

    fn run_batch(&self, suite: &Suite, tests: &[&ListedTest]) -> BTreeMap<String, TestOutcome> {
        let command = self.test_command(suite, tests, self.batch_timeout());
        let run = self.confined(&command, &self.base);
        parse_libtest_output(&run.stdout)
    }

    /// `command` under the reference capsule's limits with `widening`.
    fn confined(&self, command: &ProbeCommand, widening: &ProbeWidening) -> CommandRun {
        match &self.confinement {
            Confinement::Host { runner } => {
                runner.run_command(Some(&self.options.work_folder), command, widening)
            }
            Confinement::Capsule {
                runner,
                narrowed: true,
                temp,
                home,
            } => narrowed_run(
                runner,
                &self.options.work_folder,
                command,
                widening,
                temp,
                home,
            )
            .unwrap_or_else(|message| CommandRun {
                outcome: StepOutcome::NotStarted { message },
                stdout: String::new(),
            }),
            Confinement::Capsule { .. } => {
                match plain_command(&self.options.work_folder, command) {
                    Ok(spawned) => run_plain(spawned, command.timeout),
                    Err(message) => CommandRun {
                        outcome: StepOutcome::NotStarted { message },
                        stdout: String::new(),
                    },
                }
            }
        }
    }

    /// `command` on the host with nothing confining it.
    fn unconfined(&self, command: &ProbeCommand) -> CommandRun {
        match plain_command(&self.options.work_folder, command) {
            Ok(spawned) => run_plain(spawned, command.timeout),
            Err(message) => CommandRun {
                outcome: StepOutcome::NotStarted { message },
                stdout: String::new(),
            },
        }
    }

    /// Runs `test` alone and decides its verdict, naming what it was denied when it is refused.
    fn decide(&self, suite: &Suite, test: &ListedTest, ran_in: RanIn) -> TestVerdict {
        let command = self.test_command(suite, &[test], self.options.timeout);
        let alone = self.confined(&command, &self.base);
        let confined = alone_of(&alone, &test.name);
        let output = output_of(&alone);
        let named = denied_paths(&output);
        let mut verdict = TestVerdict {
            binary_id: suite.binary_id.clone(),
            test: test.name.clone(),
            verdict: Verdict::Passes,
            denied: Vec::new(),
            detail: if confined == Alone::Passed {
                String::new()
            } else {
                crate::program_probe::tail_lines(&output)
            },
        };
        match ran_in {
            RanIn::Host => {
                let unconfined = (confined == Alone::Failed).then(|| {
                    let run = self.unconfined(&command);
                    (alone_of(&run, &test.name), run)
                });
                verdict.verdict = host_verdict(confined, unconfined.as_ref().map(|(a, _)| *a));
                // A test outrunning its timeout may be waiting on what it was denied: when its
                // output names a path and it passes unconfined, the named paths alone are tried.
                if verdict.verdict == Verdict::TimedOut
                    && !named.is_empty()
                    && alone_of(&self.unconfined(&command), &test.name) == Alone::Passed
                {
                    let denied =
                        self.try_candidates(&command, &test.name, named_candidates(&named));
                    if !denied.is_empty() {
                        verdict.verdict = Verdict::Refused;
                        verdict.denied = denied;
                        add_output_named(&mut verdict.denied, &named);
                    }
                }
                match (&verdict.verdict, &unconfined) {
                    (Verdict::Refused, _) => {
                        verdict.denied = self.name_denied(&command, &test.name, &named);
                    }
                    (Verdict::FailsOnHost, Some((_, run))) => {
                        verdict.detail = crate::program_probe::tail_lines(&output_of(run));
                    }
                    _ => {}
                }
            }
            RanIn::Capsule => {
                let mut denied = if matches!(
                    self.confinement,
                    Confinement::Capsule { narrowed: true, .. }
                ) && confined == Alone::Failed
                {
                    self.name_denied_by_candidates(&command, &test.name, &named)
                } else {
                    Vec::new()
                };
                add_output_named(&mut denied, &named);
                verdict.verdict = capsule_verdict(confined, !denied.is_empty());
                if verdict.verdict == Verdict::Refused {
                    verdict.denied = denied;
                }
            }
        }
        verdict
    }

    /// What a refused test was denied: the first candidate that alone makes it pass, else
    /// `unconfined-only`, then each path its output names.
    fn name_denied(
        &self,
        command: &ProbeCommand,
        name: &str,
        named: &[(PathBuf, Access)],
    ) -> Vec<Denied> {
        let mut denied = self.name_denied_by_candidates(command, name, named);
        if denied.is_empty() {
            denied.push(Denied {
                access: Access::UnconfinedOnly,
                target: None,
                how: HOW_ADDED.to_string(),
                grant: UNCONFINED_GRANT.to_string(),
            });
        }
        add_output_named(&mut denied, named);
        denied
    }

    fn name_denied_by_candidates(
        &self,
        command: &ProbeCommand,
        name: &str,
        named: &[(PathBuf, Access)],
    ) -> Vec<Denied> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        self.try_candidates(command, name, candidates(named, home.as_deref()))
    }

    /// The first of `candidates` that alone makes test `name` pass, as its denied access.
    fn try_candidates(
        &self,
        command: &ProbeCommand,
        name: &str,
        candidates: Vec<Candidate>,
    ) -> Vec<Denied> {
        for candidate in candidates {
            let mut widening = self.base.clone();
            widening.programs.extend(candidate.widening.programs);
            widening.host_paths.extend(candidate.widening.host_paths);
            widening.read_files.extend(candidate.widening.read_files);
            widening.workdir_exec |= candidate.widening.workdir_exec;
            let run = self.confined(command, &widening);
            if alone_of(&run, name) == Alone::Passed {
                return vec![Denied {
                    access: candidate.access,
                    target: candidate
                        .target
                        .as_ref()
                        .map(|path| path.display().to_string()),
                    how: HOW_ADDED.to_string(),
                    grant: grant_for(candidate.access, candidate.target.as_deref()),
                }];
            }
        }
        Vec::new()
    }
}

/// Adds each path `named` in a test's output that `denied` does not already carry.
fn add_output_named(denied: &mut Vec<Denied>, named: &[(PathBuf, Access)]) {
    for (path, access) in named {
        let target = path.display().to_string();
        let covered = denied.iter().any(|entry| {
            entry
                .target
                .as_deref()
                .is_some_and(|seen| seen == target || path.starts_with(seen))
        });
        if !covered {
            denied.push(Denied {
                access: *access,
                target: Some(target),
                how: HOW_OUTPUT.to_string(),
                grant: grant_for(*access, Some(path)),
            });
        }
    }
}

/// How `run` of test `name` alone ended: passed only when libtest reported it `ok`.
fn alone_of(run: &CommandRun, name: &str) -> Alone {
    match &run.outcome {
        StepOutcome::TimedOut { .. } => Alone::TimedOut,
        _ if parse_libtest_output(&run.stdout).get(name) == Some(&TestOutcome::Ok) => Alone::Passed,
        _ => Alone::Failed,
    }
}

/// Everything `run` printed, stdout first.
fn output_of(run: &CommandRun) -> String {
    let stderr = match &run.outcome {
        StepOutcome::Exited { stderr, .. } | StepOutcome::TimedOut { stderr, .. } => stderr.clone(),
        StepOutcome::NotStarted { message } => message.clone(),
        StepOutcome::NoSandbox { reason, .. } => reason.clone(),
    };
    let stdout: Vec<&str> = run
        .stdout
        .lines()
        .filter(|line| {
            !line.starts_with("test result:")
                && !line.starts_with("running ")
                && line.trim() != "failures:"
        })
        .collect();
    format!("{}\n{stderr}", stdout.join("\n"))
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worktree_s_repository_is_the_common_folder_its_git_file_points_at() {
        let root = tempfile::tempdir().unwrap();
        let repository = root.path().join("main/.git");
        let git_dir = repository.join("worktrees/card");
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::write(git_dir.join("commondir"), "../..\n").unwrap();
        let workspace = root.path().join("card");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(
            workspace.join(".git"),
            format!("gitdir: {}\n", git_dir.display()),
        )
        .unwrap();
        assert_eq!(
            worktree_repository(&workspace),
            Some(std::fs::canonicalize(&repository).unwrap())
        );
        std::fs::create_dir_all(root.path().join("clone/.git")).unwrap();
        assert_eq!(worktree_repository(&root.path().join("clone")), None);
    }

    const LIST: &str = r#"{
      "rust-build-meta": {
        "target-directory": "/work/target",
        "non-test-binaries": {
          "path+file:///work/crates/murmur-cli#0.14.0-dev": [
            {"name": "mur", "kind": "bin-exe", "path": "debug/mur", "build-platform": "target"}
          ]
        }
      },
      "rust-suites": {
        "murmur-cli::trace_cmd": {
          "package-name": "murmur-cli",
          "binary-id": "murmur-cli::trace_cmd",
          "package-id": "path+file:///work/crates/murmur-cli#0.14.0-dev",
          "kind": "test",
          "binary-path": "/work/target/debug/deps/trace_cmd-0123",
          "cwd": "/work/crates/murmur-cli",
          "testcases": {
            "a_selected_test": {"kind": "test", "ignored": false, "filter-match": {"status": "matches"}},
            "an_ignored_fixture": {"kind": "test", "ignored": true, "filter-match": {"status": "matches"}},
            "an_unselected_test": {"kind": "test", "ignored": false, "filter-match": {"status": "mismatch", "reason": "ignored"}}
          }
        },
        "capsule-runtime": {
          "binary-id": "capsule-runtime",
          "binary-path": "/work/target/debug/deps/capsule_runtime-0123",
          "cwd": "/work/crates/capsule-runtime",
          "testcases": {
            "x::tests::filtered_out": {"kind": "test", "ignored": false, "filter-match": {"status": "mismatch"}}
          }
        }
      }
    }"#;

    #[test]
    fn a_list_selects_matching_tests_and_carries_each_suites_harness_facts() {
        let list = parse_nextest_list(LIST).unwrap();
        assert_eq!(
            list.suites.len(),
            1,
            "a suite selecting nothing is left out"
        );
        let suite = &list.suites[0];
        assert_eq!(suite.binary_id, "murmur-cli::trace_cmd");
        assert_eq!(suite.cwd, Path::new("/work/crates/murmur-cli"));
        assert_eq!(suite.package_version.as_deref(), Some("0.14.0-dev"));
        assert_eq!(
            suite.tests,
            vec![
                ListedTest {
                    name: "a_selected_test".to_string(),
                    ignored: false
                },
                ListedTest {
                    name: "an_ignored_fixture".to_string(),
                    ignored: true
                },
            ]
        );
        assert_eq!(
            suite.bin_exes,
            vec![("mur".to_string(), PathBuf::from("/work/target/debug/mur"))]
        );
        assert_eq!(list.target_directory, Some(PathBuf::from("/work/target")));
        let env = harness_env(suite);
        for expected in [
            ("CARGO_MANIFEST_DIR", "/work/crates/murmur-cli"),
            ("CARGO_PKG_VERSION_MINOR", "14"),
            ("CARGO_PKG_VERSION_PRE", "dev"),
            ("CARGO_BIN_EXE_mur", "/work/target/debug/mur"),
            ("NEXTEST", "1"),
        ] {
            assert!(
                env.iter().any(|(k, v)| k == expected.0 && v == expected.1),
                "{expected:?} in {env:?}"
            );
        }
    }

    #[test]
    fn the_workspace_is_the_folder_the_package_and_build_folders_share() {
        let paths = [
            Path::new("/w/crates/a"),
            Path::new("/w/crates/b"),
            Path::new("/w/target"),
        ];
        assert_eq!(common_ancestor(&paths), Some(PathBuf::from("/w")));
        assert_eq!(
            common_ancestor(&[Path::new("/w/crates/a")]),
            Some(PathBuf::from("/w/crates/a"))
        );
        assert_eq!(common_ancestor(&[Path::new("/a"), Path::new("/b")]), None);
        assert_eq!(common_ancestor(&[]), None);
    }

    #[test]
    fn a_list_that_is_not_json_or_has_no_suites_is_refused() {
        assert!(parse_nextest_list("not json").is_err());
        assert!(parse_nextest_list("{}")
            .unwrap_err()
            .contains("rust-suites"));
    }

    #[test]
    fn libtest_results_are_read_whole_or_split_across_lines() {
        let output = "\nrunning 4 tests\ntest a::one ... ok\ntest a::two ... FAILED\n\
             test a::three ... ignored, fixture\ntest a::four ... [x] warning: printed directly\n\
             ok\ntest a::five ... \nsome stderr\nFAILED\n\ntest result: FAILED.\n";
        let results = parse_libtest_output(output);
        assert_eq!(results.get("a::one"), Some(&TestOutcome::Ok));
        assert_eq!(results.get("a::two"), Some(&TestOutcome::Failed));
        assert_eq!(results.get("a::three"), Some(&TestOutcome::Ignored));
        assert_eq!(results.get("a::four"), Some(&TestOutcome::Ok));
        assert_eq!(results.get("a::five"), Some(&TestOutcome::Failed));
        assert_eq!(results.len(), 5);
    }

    #[test]
    fn denied_paths_are_read_from_permission_denied_and_could_not_be_read_lines() {
        let output = "thread panicked: could not read /etc/resolv.conf: Permission denied (os error 13)\n\
             [capsule-runtime] warning: no name resolver could be built: /etc/resolv.conf could not \
             be read: Permission denied\n\
             could not write /work/target/tmp/x.txt: Permission denied (os error 13)\n\
             gcc: fatal error: cannot execute '/usr/libexec/cc1': Permission denied\n";
        assert_eq!(
            denied_paths(output),
            vec![
                (PathBuf::from("/etc/resolv.conf"), Access::Read),
                (PathBuf::from("/work/target/tmp/x.txt"), Access::Write),
                (PathBuf::from("/usr/libexec/cc1"), Access::Execute),
            ]
        );
        assert_eq!(
            denied_paths("/etc/hosts could not be read: gone"),
            vec![(PathBuf::from("/etc/hosts"), Access::Read)]
        );
        assert_eq!(
            denied_paths(
                r#"NotStarted { error: "/tmp/.tmpQ9/mur: Permission denied (os error 13)" }"#
            ),
            vec![(PathBuf::from("/tmp/.tmpQ9/mur"), Access::Read)]
        );
        assert!(denied_paths("assertion failed: left == right").is_empty());
    }

    #[test]
    fn the_capsule_is_blamed_only_for_a_test_that_passes_unconfined() {
        assert_eq!(host_verdict(Alone::Passed, None), Verdict::Passes);
        assert_eq!(
            host_verdict(Alone::Failed, Some(Alone::Passed)),
            Verdict::Refused
        );
        assert_eq!(
            host_verdict(Alone::Failed, Some(Alone::Failed)),
            Verdict::FailsOnHost
        );
        assert_eq!(
            host_verdict(Alone::Failed, Some(Alone::TimedOut)),
            Verdict::FailsOnHost
        );
        assert_eq!(host_verdict(Alone::TimedOut, None), Verdict::TimedOut);
        assert_eq!(capsule_verdict(Alone::Failed, true), Verdict::Refused);
        assert_eq!(capsule_verdict(Alone::Failed, false), Verdict::Fails);
        assert_eq!(capsule_verdict(Alone::Passed, false), Verdict::Passes);
    }

    #[test]
    fn grants_name_the_sealed_bind_host_paths_or_an_unconfined_launch() {
        assert_eq!(
            grant_for(Access::Read, Some(Path::new("/etc/resolv.conf"))),
            SEALED_BINDS_GRANT
        );
        assert_eq!(
            grant_for(Access::Write, Some(Path::new("/work/target/tmp"))),
            HOST_PATHS_GRANT
        );
        assert_eq!(grant_for(Access::UnconfinedOnly, None), UNCONFINED_GRANT);
    }

    #[test]
    fn only_a_confined_process_with_a_runtime_directory_is_in_a_capsule() {
        let confined = "Name:\tmur\nNoNewPrivs:\t1\nSeccomp:\t2\nSeccomp_filters:\t1\n";
        let open = "Name:\tmur\nNoNewPrivs:\t0\nSeccomp:\t0\n";
        let dir = OsStr::new("/home/u/.murmur/sessions/ses_abc");
        assert_eq!(
            ran_in_from(Some(dir), confined),
            (RanIn::Capsule, Some("ses_abc".to_string()))
        );
        assert_eq!(ran_in_from(Some(dir), open), (RanIn::Host, None));
        assert_eq!(ran_in_from(None, confined), (RanIn::Host, None));
        assert_eq!(
            ran_in_from(Some(OsStr::new("")), confined),
            (RanIn::Host, None)
        );
        assert_eq!(
            ran_in_from(
                Some(OsStr::new("/home/u/.murmur/sessions/ses_abc/runtime")),
                confined
            ),
            (RanIn::Capsule, Some("ses_abc".to_string()))
        );
    }

    #[test]
    fn this_test_process_runs_on_the_host_unless_a_capsule_confines_it() {
        let (ran_in, session) = detect_ran_in();
        if std::env::var_os(RUNTIME_DIR_ENV).is_none() {
            assert_eq!((ran_in, session), (RanIn::Host, None));
        }
    }

    #[test]
    fn candidates_try_named_paths_first_then_sealed_etc_home_and_tmp() {
        let named = vec![(PathBuf::from("/nonexistent-x/y/file"), Access::Write)];
        let all = candidates(&named, None);
        // A named write whose folders do not exist up to `/` has nothing to lend.
        assert!(all
            .iter()
            .all(|c| c.target.as_deref() != Some(Path::new("/"))));
        let etc: Vec<_> = all
            .iter()
            .filter_map(|c| c.target.as_deref())
            .filter(|t| t.starts_with("/etc"))
            .collect();
        assert!(
            !etc.contains(&Path::new("/etc/hosts")),
            "scoped already grants it"
        );
        assert_eq!(
            all.last().unwrap().target.as_deref(),
            Some(Path::new("/tmp"))
        );
        assert_eq!(all.last().unwrap().access, Access::Write);
    }

    fn report(tests: Vec<TestVerdict>, wider: Vec<Widened>) -> Report {
        let counts = Counts::of(&tests);
        Report {
            format: FORMAT,
            ran_in: RanIn::Host,
            session_id: None,
            reference: ".config/capsule-class.yaml".to_string(),
            containment: "scoped".to_string(),
            mechanism: "landlock".to_string(),
            wider_than_reference: wider,
            tests,
            counts,
        }
    }

    #[test]
    fn the_text_report_names_each_denied_access_and_the_counts() {
        let tests = vec![
            TestVerdict {
                binary_id: "capsule-runtime".to_string(),
                test: "a::reads".to_string(),
                verdict: Verdict::Refused,
                denied: vec![Denied {
                    access: Access::Read,
                    target: Some("/etc/resolv.conf".to_string()),
                    how: HOW_ADDED.to_string(),
                    grant: SEALED_BINDS_GRANT.to_string(),
                }],
                detail: "panicked".to_string(),
            },
            TestVerdict {
                binary_id: "capsule-runtime".to_string(),
                test: "a::fails".to_string(),
                verdict: Verdict::FailsOnHost,
                denied: Vec::new(),
                detail: "one\ntwo".to_string(),
            },
            TestVerdict {
                binary_id: "capsule-runtime".to_string(),
                test: "a::passes".to_string(),
                verdict: Verdict::Passes,
                denied: Vec::new(),
                detail: String::new(),
            },
        ];
        let wider = vec![Widened {
            what: "/t/deps/x runs as an allowed program (folder /t/deps)".to_string(),
            why: "the test binary of capsule-runtime".to_string(),
        }];
        let text = render_text(&report(tests, wider));
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "ran in: host");
        assert_eq!(
            lines[1],
            "limits: .config/capsule-class.yaml as mur run applies it here (containment scoped, \
             landlock)"
        );
        assert_eq!(lines[2], "wider than that capsule:");
        assert!(lines[3].starts_with("  - /t/deps/x runs as an allowed program"));
        assert!(lines.contains(
            &"refused: capsule-runtime a::reads: denied read /etc/resolv.conf (no manifest key \
              grants it; containment: sealed binds it)"
        ));
        assert!(lines.contains(&"fails on host: capsule-runtime a::fails: two"));
        assert_eq!(
            lines[lines.len() - 2],
            "run 3 passes 1 refused 1 fails-on-host 1 fails 0 timed-out 0"
        );
        assert_eq!(lines[lines.len() - 1], "CHECK FAILED");
    }

    #[test]
    fn the_json_report_keeps_its_wire_names() {
        let tests = vec![TestVerdict {
            binary_id: "b".to_string(),
            test: "t".to_string(),
            verdict: Verdict::FailsOnHost,
            denied: vec![Denied {
                access: Access::UnconfinedOnly,
                target: None,
                how: HOW_ADDED.to_string(),
                grant: UNCONFINED_GRANT.to_string(),
            }],
            detail: String::new(),
        }];
        let json = serde_json::to_string(&report(tests, Vec::new())).unwrap();
        for needle in [
            "\"format\":\"murmur.capsule-class-check/1\"",
            "\"ran_in\":\"host\"",
            "\"session_id\":null",
            "\"verdict\":\"fails-on-host\"",
            "\"access\":\"unconfined-only\"",
            "\"target\":null",
            "\"fails_on_host\":1",
            "\"timed_out\":0",
        ] {
            assert!(json.contains(needle), "{needle} in {json}");
        }
        let empty = render_text(&report(Vec::new(), Vec::new()));
        assert!(empty.contains("wider than that capsule: nothing"));
        assert!(empty.ends_with("PASS\n"));
    }
}
