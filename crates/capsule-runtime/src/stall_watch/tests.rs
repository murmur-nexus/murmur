use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::*;
use crate::detached::{DetachPolicy, DetachedRegistry, KillRunningOnDrop};
use crate::sandbox::ShellEnforcement;
use crate::shell::test_support::{process_dead_within, read_pid, KillPidFileOnDrop};
use crate::shell::{execute_shell, run_shell, ForegroundStopReason, ShellOutcome};
use crate::types::CapabilityPolicy;

const SESSION_NODE: &str = "evt_stall_watch_tests";

fn bash_policy() -> CapabilityPolicy {
    CapabilityPolicy {
        shell_allow: vec!["bash".to_string()],
        ..CapabilityPolicy::default()
    }
}

fn stat_line(
    pid: i32,
    name: &str,
    state: char,
    ppid: i32,
    pgrp: i32,
    cpu: u64,
    start: u64,
) -> String {
    format!(
        "{pid} ({name}) {state} {ppid} {pgrp} {pgrp} 0 -1 4194304 100 0 0 0 {cpu} 0 0 0 20 0 1 0 \
         {start} 1000 100 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 17 3 0 0 0 0 0"
    )
}

fn process(pid: i32, state: char, ppid: i32, pgrp: i32, cpu: u64, start: u64) -> ProcStat {
    ProcStat {
        pid,
        name: format!("p{pid}"),
        state,
        ppid,
        pgrp,
        cpu_ticks: cpu,
        start_time: start,
    }
}

fn sample(processes: Vec<ProcStat>) -> Sample {
    Sample { processes }
}

// -- The progress rule ---------------------------------------------------------------------------

#[test]
fn stall_rule_counts_any_output_as_progress() {
    let quiet = sample(vec![process(10, 'S', 1, 10, 5, 100)]);
    assert!(interval_progressed(
        &quiet,
        &quiet,
        1,
        Duration::from_secs(1),
        100
    ));
    assert!(!interval_progressed(
        &quiet,
        &quiet,
        0,
        Duration::from_secs(1),
        100
    ));
}

#[test]
fn stall_rule_counts_cpu_above_one_percent_of_the_interval_as_progress() {
    let before = sample(vec![process(10, 'S', 1, 10, 5, 100)]);
    // 1 % of 1 s is 10 ms: one 10 ms tick is not above it, two are.
    let one_tick = sample(vec![process(10, 'S', 1, 10, 6, 100)]);
    let two_ticks = sample(vec![process(10, 'R', 1, 10, 7, 100)]);
    assert!(!interval_progressed(
        &before,
        &one_tick,
        0,
        Duration::from_secs(1),
        100
    ));
    assert!(interval_progressed(
        &before,
        &two_ticks,
        0,
        Duration::from_secs(1),
        100
    ));
    // A process that left the set does not count as negative CPU.
    let fewer = sample(vec![]);
    assert!(interval_progressed(
        &before,
        &fewer,
        0,
        Duration::from_secs(1),
        100
    ));
}

#[test]
fn stall_rule_counts_a_process_started_ended_or_replaced_as_progress() {
    let one = sample(vec![process(10, 'S', 1, 10, 0, 100)]);
    let two = sample(vec![
        process(10, 'S', 1, 10, 0, 100),
        process(11, 'S', 10, 10, 0, 150),
    ]);
    // Same pid, another start time: the pid was reused by a new process.
    let replaced = sample(vec![
        process(10, 'S', 1, 10, 0, 100),
        process(11, 'S', 10, 10, 0, 160),
    ]);
    let interval = Duration::from_secs(1);
    assert!(interval_progressed(&one, &two, 0, interval, 100));
    assert!(interval_progressed(&two, &one, 0, interval, 100));
    assert!(interval_progressed(&two, &replaced, 0, interval, 100));
    // A state change alone is not progress.
    let sleeping = sample(vec![process(10, 'D', 1, 10, 0, 100)]);
    assert!(!interval_progressed(&one, &sleeping, 0, interval, 100));
}

#[test]
fn stall_sample_interval_is_a_fifth_of_the_setting_within_its_bounds() {
    assert_eq!(
        StallWatchConfig::new(1, None).sample_interval(),
        MIN_SAMPLE_INTERVAL
    );
    assert_eq!(
        StallWatchConfig::new(2, None).sample_interval(),
        Duration::from_millis(400)
    );
    assert_eq!(
        StallWatchConfig::new(10, None).sample_interval(),
        Duration::from_secs(2)
    );
    assert_eq!(
        StallWatchConfig::new(600, None).sample_interval(),
        MAX_SAMPLE_INTERVAL
    );
}

#[test]
fn stall_stop_line_names_the_setting_and_its_value() {
    let line = stall_stop_line(3600);
    assert!(line.contains("3600 s"), "{line}");
    assert!(line.contains("lifecycle.shell_stall_stop_secs"), "{line}");
    assert!(!line.contains('\n'));
}

// -- Reading /proc ---------------------------------------------------------------------------------

#[cfg(target_os = "linux")]
fn constructed_proc(entries: &[(i32, String, Option<&str>)]) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    for (pid, stat, wchan) in entries {
        let dir = root.path().join(pid.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("stat"), stat).unwrap();
        if let Some(wchan) = wchan {
            std::fs::write(dir.join("wchan"), wchan).unwrap();
        }
    }
    root
}

#[test]
fn a_stat_line_with_spaces_and_parens_in_the_name_parses() {
    let parsed = parse_stat(&stat_line(42, "a (b) c)", 'S', 7, 42, 13, 9001)).unwrap();
    assert_eq!(parsed.pid, 42);
    assert_eq!(parsed.name, "a (b) c)");
    assert_eq!(parsed.state, 'S');
    assert_eq!(parsed.ppid, 7);
    assert_eq!(parsed.pgrp, 42);
    assert_eq!(parsed.cpu_ticks, 13);
    assert_eq!(parsed.start_time, 9001);

    let with_children = "5 (cargo) S 1 5 5 0 -1 0 0 0 0 0 3 4 5 6 20 0 1 0 77 0 0";
    let parsed = parse_stat(with_children).unwrap();
    assert_eq!(parsed.cpu_ticks, 3 + 4 + 5 + 6);
    assert_eq!(parsed.start_time, 77);
    assert_eq!(parse_stat("not a stat line"), None);
}

#[cfg(target_os = "linux")]
#[test]
fn a_stall_sample_holds_the_group_and_descendants_outside_it() {
    let root = constructed_proc(&[
        (100, stat_line(100, "bash", 'S', 1, 100, 0, 10), None),
        (101, stat_line(101, "sleep", 'S', 100, 100, 0, 11), None),
        // A test runner's child in a process group of its own.
        (102, stat_line(102, "nextest", 'S', 100, 102, 0, 12), None),
        (103, stat_line(103, "test bin", 'S', 102, 103, 0, 13), None),
        // Reparented out of the tree but still in the group.
        (104, stat_line(104, "orphan", 'S', 1, 100, 0, 14), None),
        // Unrelated.
        (200, stat_line(200, "other", 'S', 1, 200, 0, 15), None),
    ]);
    let proc = linux::ProcRoot::at(root.path());
    let pids: Vec<i32> = proc
        .sample(100, None)
        .unwrap()
        .processes
        .iter()
        .map(|process| process.pid)
        .collect();
    assert_eq!(pids, [100, 101, 102, 103, 104]);
    assert!(proc.sample(100, Some(10)).is_some());
    // The pid names a process that started at another time: not the command's leader.
    assert!(proc.sample(100, Some(9)).is_none());
    assert!(proc.sample(300, None).is_none());
}

#[cfg(target_os = "linux")]
#[test]
fn a_hidden_wait_channel_is_reported_unavailable() {
    let root = constructed_proc(&[
        (
            100,
            stat_line(100, "bash", 'S', 1, 100, 0, 10),
            Some("do_wait\n"),
        ),
        (101, stat_line(101, "zero", 'S', 100, 100, 0, 11), Some("0")),
        (102, stat_line(102, "missing", 'D', 100, 100, 0, 12), None),
        (103, stat_line(103, "busy", 'R', 100, 100, 0, 13), Some("0")),
        (
            104,
            stat_line(104, "reader", 'S', 100, 100, 0, 14),
            Some("pipe_read"),
        ),
    ]);
    let proc = linux::ProcRoot::at(root.path());
    let sampled = proc.sample(100, None).unwrap();
    let (listed, omitted, unavailable) = proc.describe(100, false, &sampled.processes);
    assert_eq!(omitted, 0);
    let wait_of = |pid: u32| listed.iter().find(|p| p.pid == pid).unwrap().wait.clone();
    assert_eq!(wait_of(100).as_deref(), Some("do_wait"));
    assert_eq!(wait_of(101), None);
    assert_eq!(wait_of(102), None);
    assert_eq!(wait_of(103), None);
    assert_eq!(wait_of(104).as_deref(), Some("pipe_read"));
    let states: Vec<&str> = listed.iter().map(|p| p.state.as_str()).collect();
    assert_eq!(
        states,
        ["sleeping", "sleeping", "disk_wait", "running", "sleeping"]
    );
    let unavailable = unavailable.expect("two wait channels were hidden");
    assert!(unavailable.contains("/proc/<pid>/wchan"), "{unavailable}");
    assert!(unavailable.contains("101, 102"), "{unavailable}");
    assert!(
        !unavailable.contains("103"),
        "a running process waits on nothing: {unavailable}"
    );
    assert!(unavailable.contains("reading it failed"), "{unavailable}");
    assert!(listed.iter().all(|p| p.note.is_none()), "{listed:?}");

    // A relay leader whose wait channel reads `0`, as under the non-dumpable `mur` binary: it
    // carries the note, its wait is not read, and only the command's hidden waits are named.
    let root = constructed_proc(&[
        (
            100,
            stat_line(100, "tokio-rt-worker", 'S', 1, 100, 0, 10),
            Some("0"),
        ),
        (101, stat_line(101, "zero", 'S', 100, 100, 0, 11), Some("0")),
        (102, stat_line(102, "missing", 'D', 100, 100, 0, 12), None),
        (
            103,
            stat_line(103, "bash", 'S', 100, 100, 0, 13),
            Some("do_wait"),
        ),
    ]);
    let proc = linux::ProcRoot::at(root.path());
    let sampled = proc.sample(100, None).unwrap();
    let (listed, _, unavailable) = proc.describe(100, true, &sampled.processes);
    assert_eq!(listed[0].pid, 100);
    assert_eq!(listed[0].note, Some(RELAY_NOTE));
    assert_eq!(listed[0].wait, None);
    assert!(listed[1..].iter().all(|p| p.note.is_none()), "{listed:?}");
    assert_eq!(listed[3].wait.as_deref(), Some("do_wait"));
    let unavailable = unavailable.expect("the command's two wait channels were hidden");
    assert!(unavailable.contains("pid 101, 102,"), "{unavailable}");
    assert!(!unavailable.contains("100"), "{unavailable}");
    assert!(unavailable.contains("reading it failed"), "{unavailable}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_running_process_alone_causes_no_unavailable_wait() {
    let root = constructed_proc(&[(100, stat_line(100, "spin", 'R', 1, 100, 0, 10), Some("0"))]);
    let proc = linux::ProcRoot::at(root.path());
    let sampled = proc.sample(100, None).unwrap();
    let (listed, _, unavailable) = proc.describe(100, false, &sampled.processes);
    assert_eq!(listed[0].wait, None);
    assert_eq!(unavailable, None);
}

#[cfg(target_os = "linux")]
#[test]
fn a_stalled_line_lists_the_leader_first_and_caps_the_processes() {
    let mut entries = vec![(
        5000,
        stat_line(5000, "leader", 'S', 1, 5000, 0, 1),
        Some("do_wait"),
    )];
    for pid in 1..=40 {
        entries.push((
            pid,
            stat_line(pid, "child", 'S', 5000, 5000, 0, 2),
            Some("hrtimer"),
        ));
    }
    let root = constructed_proc(&entries);
    let proc = linux::ProcRoot::at(root.path());
    let sampled = proc.sample(5000, None).unwrap();
    let (listed, omitted, _) = proc.describe(5000, false, &sampled.processes);
    assert_eq!(listed.len(), MAX_REPORTED_PROCESSES);
    assert_eq!(omitted, 41 - 32);
    assert_eq!(listed[0].pid, 5000);
    assert_eq!(listed[1].pid, 1);
    assert_eq!(listed[31].pid, 31);
}

#[test]
fn stall_state_names_follow_the_kernel_letters() {
    for (letter, name) in [
        ('R', "running"),
        ('S', "sleeping"),
        ('D', "disk_wait"),
        ('T', "stopped"),
        ('t', "tracing_stop"),
        ('Z', "zombie"),
        ('I', "idle"),
        ('X', "dead"),
        ('W', "W"),
    ] {
        assert_eq!(state_name(letter), name);
    }
}

// -- Real commands ---------------------------------------------------------------------------------

/// An enforcement watching with `stall_secs` / `stop_secs`, writing through an appender on its own
/// records directory, and that directory's `trace.jsonl`.
fn watched_enforcement(
    stall_secs: u64,
    stop_secs: Option<u64>,
) -> (ShellEnforcement, std::path::PathBuf) {
    let enforcement = ShellEnforcement::environment_only().with_test_session_dirs();
    let records = enforcement
        .records_root()
        .expect("test session dirs hold records")
        .clone();
    let appender = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(crate::trace::ResourceTraceAppender::open(
            &records,
            "ses_stall_watch_tests".to_string(),
            SESSION_NODE.to_string(),
        ))
        .expect("the test records directory takes a trace");
    let trace = records.path().join(crate::trace::TRACE_FILE_NAME);
    let enforcement = enforcement.with_stall_watch(Some(
        StallWatchConfig::new(stall_secs, stop_secs).with_trace(Some(Arc::new(appender))),
    ));
    (enforcement, trace)
}

fn stalled_lines(trace: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(trace)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|line| line["event_type"] == "shell_stalled")
        .collect()
}

fn actions(lines: &[serde_json::Value]) -> Vec<String> {
    lines
        .iter()
        .map(|line| line["action"].as_str().unwrap().to_string())
        .collect()
}

fn run_bash(
    workdir: &Path,
    enforcement: &ShellEnforcement,
    script: &str,
) -> crate::shell::ShellResult {
    execute_shell(
        "bash",
        &["-c", script],
        &[],
        &crate::workdir_fs::WorkdirRoot::open(workdir).unwrap(),
        &bash_policy(),
        enforcement,
    )
    .expect("bash runs")
}

#[test]
fn a_quiet_command_is_noted_as_stalled_with_its_processes() {
    let workdir = tempfile::tempdir().unwrap();
    let (enforcement, trace) = watched_enforcement(2, None);
    let started = Instant::now();
    // `; true` keeps `bash` from exec'ing `sleep`, so the command has two processes.
    let result = run_bash(workdir.path(), &enforcement, "sleep 8; true");
    assert!(started.elapsed() >= Duration::from_secs(8));
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.stopped, None);
    assert_eq!(result.resource_limit_hit, None);

    let lines = stalled_lines(&trace);
    let noted: Vec<&serde_json::Value> = lines.iter().filter(|l| l["action"] == "noted").collect();
    assert_eq!(noted.len(), 1, "{lines:#?}");
    assert!(
        !actions(&lines).contains(&"stopped".to_string()),
        "{lines:#?}"
    );
    let line = noted[0];
    assert_eq!(line["parent_id"], SESSION_NODE);
    assert_eq!(line["task_id"], serde_json::Value::Null);
    assert!(line.get("work_id").is_none());
    assert!(line["binary"].as_str().unwrap().ends_with("bash"), "{line}");
    assert_eq!(line["command"], "sleep 8; true");
    assert!(line["pid"].as_u64().unwrap() > 0);
    let age_ms = line["age_ms"].as_u64().unwrap();
    let quiet_ms = line["quiet_ms"].as_u64().unwrap();
    // Never before the setting; within the setting plus an interval, with room for a loaded host.
    assert!(quiet_ms >= 2000, "{line}");
    assert!(age_ms >= quiet_ms, "{line}");
    assert!(age_ms < 6000, "{line}");
    assert!(line["cpu_ms"].as_u64().unwrap() * 100 < quiet_ms, "{line}");
    assert_eq!(line["output_bytes"], 0);
    assert_eq!(line["stall_secs"], 2);
    assert!(line.get("stop_secs").is_none());
    assert!(line.get("processes_omitted").is_none());

    let processes = line["processes"].as_array().unwrap();
    assert_eq!(processes[0]["pid"], line["pid"], "the leader comes first");
    // On this tier the leader is `bash` itself, not a relay.
    assert!(processes.iter().all(|p| p.get("note").is_none()), "{line}");
    for name in ["bash", "sleep"] {
        let found = processes
            .iter()
            .find(|p| p["name"] == name)
            .unwrap_or_else(|| panic!("{name} missing from {line}"));
        assert_eq!(found["state"], "sleeping", "{line}");
        assert!(
            found["wait"].is_string() || line["wait_unavailable"].is_string(),
            "{line}"
        );
    }
}

#[test]
fn a_busy_command_is_not_marked_stalled() {
    let workdir = tempfile::tempdir().unwrap();
    let (enforcement, trace) = watched_enforcement(2, None);
    let result = run_bash(
        workdir.path(),
        &enforcement,
        "end=$((SECONDS + 6)); while [ $SECONDS -lt $end ]; do :; done",
    );
    assert_eq!(result.exit_code, 0);
    assert_eq!(stalled_lines(&trace), Vec::<serde_json::Value>::new());
}

#[test]
fn a_command_that_prints_is_not_marked_stalled() {
    let workdir = tempfile::tempdir().unwrap();
    let (enforcement, trace) = watched_enforcement(2, None);
    // `read -t` on a FIFO nobody writes sleeps a second without starting a process, so only the
    // output can count as progress.
    let result = run_bash(
        workdir.path(),
        &enforcement,
        "f=$PWD/quiet.fifo; mkfifo \"$f\"; exec 3<>\"$f\"; \
         for i in 1 2 3 4 5 6; do echo tick $i; read -t 1 -u 3 || true; done",
    );
    assert_eq!(result.exit_code, 0);
    assert!(result.stdout.contains("tick 6"));
    assert_eq!(stalled_lines(&trace), Vec::<serde_json::Value>::new());
}

#[test]
fn a_command_starting_processes_is_not_marked_stalled() {
    let workdir = tempfile::tempdir().unwrap();
    let (enforcement, trace) = watched_enforcement(4, None);
    // A `/proc` scan is not atomic: it can miss a child that ends while it runs, and children
    // that live about as long as the time between two samples can be missed by every one. These
    // live far longer than a scan, and together longer than `stall_secs`.
    let result = run_bash(
        workdir.path(),
        &enforcement,
        "for i in $(seq 1 4); do sleep 1.7; done",
    );
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.stdout, "");
    assert_eq!(stalled_lines(&trace), Vec::<serde_json::Value>::new());
}

#[test]
fn a_stall_that_ends_is_marked_resumed() {
    let workdir = tempfile::tempdir().unwrap();
    let (enforcement, trace) = watched_enforcement(2, None);
    let result = run_bash(workdir.path(), &enforcement, "sleep 4; echo done; sleep 1");
    assert_eq!(result.exit_code, 0);
    let lines = stalled_lines(&trace);
    assert_eq!(actions(&lines)[..2], ["noted", "resumed"], "{lines:#?}");
    assert!(
        !actions(&lines).contains(&"stopped".to_string()),
        "{lines:#?}"
    );
    let resumed = &lines[1];
    assert!(resumed["quiet_ms"].as_u64().unwrap() >= 2000, "{resumed}");
    assert!(resumed.get("processes").is_none(), "{resumed}");
    assert_eq!(resumed["command"], "sleep 4; echo done; sleep 1");
}

#[test]
fn a_command_stalled_past_the_stop_is_stopped_as_stalled() {
    let workdir = tempfile::tempdir().unwrap();
    let _sleep = KillPidFileOnDrop(workdir.path().join("sleep.pid"));
    let (enforcement, trace) = watched_enforcement(1, Some(3));
    let started = Instant::now();
    let result = run_bash(
        workdir.path(),
        &enforcement,
        "sleep 30 & echo $! > sleep.pid; wait",
    );
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(result.exit_code, 137);
    assert_eq!(result.stopped, Some(ForegroundStopReason::Stalled));
    assert_eq!(result.resource_limit_hit, None);
    let sleep = read_pid(&workdir.path().join("sleep.pid"));
    assert!(process_dead_within(sleep, Duration::from_secs(5)));

    let lines = stalled_lines(&trace);
    assert_eq!(actions(&lines), ["noted", "stopped"], "{lines:#?}");
    let stopped = &lines[1];
    assert!(stopped["quiet_ms"].as_u64().unwrap() >= 3000, "{stopped}");
    assert_eq!(stopped["stop_secs"], 3);
    assert!(
        stopped["processes"].as_array().unwrap().len() >= 2,
        "{stopped}"
    );
    assert!(process_dead_within(
        stopped["pid"].as_u64().unwrap() as u32,
        Duration::from_secs(5)
    ));
}

#[test]
fn a_foreground_stop_run_stalled_past_the_stop_reports_stalled() {
    let workdir = tempfile::tempdir().unwrap();
    let (enforcement, trace) = watched_enforcement(1, Some(2));
    let run = crate::shell::run_shell_until_stopped(
        "bash",
        &["-c", "sleep 30; true"],
        &[],
        &crate::workdir_fs::WorkdirRoot::open(workdir.path()).unwrap(),
        &bash_policy(),
        &enforcement,
        crate::shell::ForegroundStop {
            canceled: crate::cancel::CancelSignal::new(),
            timeout: Duration::from_secs(60),
        },
    )
    .unwrap();
    assert_eq!(run.stopped, Some(ForegroundStopReason::Stalled));
    assert_eq!(run.result.exit_code, 137);
    assert_eq!(actions(&stalled_lines(&trace)), ["noted", "stopped"]);
}

#[test]
fn a_demoted_command_stalled_past_the_stop_is_stopped_as_stalled() {
    let workdir = tempfile::tempdir().unwrap();
    let _sleep = KillPidFileOnDrop(workdir.path().join("sleep.pid"));
    let (enforcement, trace) = watched_enforcement(1, Some(3));
    let (registry, mut receiver) = DetachedRegistry::new();
    let _kill = KillRunningOnDrop(Arc::clone(&registry));
    // `set -m` puts the background `sleep` in a process group of its own.
    let script = "set -m; sleep 30 & echo $! > sleep.pid; wait";
    let started = Instant::now();
    let outcome = run_shell(
        "bash",
        &["-c", script],
        &[],
        &crate::workdir_fs::WorkdirRoot::open(workdir.path()).unwrap(),
        &bash_policy(),
        &enforcement,
        Some(DetachPolicy {
            task_id: None,
            grace: Some(Duration::from_secs(1)),
            call_limit: None,
            tool_offered: true,
            delivered: true,
            registry: Arc::clone(&registry),
            command: script.to_string(),
            context_id: "ctx_stall_watch_tests".to_string(),
            provenance: None,
            abandoned: None,
            canceled: None,
        }),
    )
    .unwrap();
    let ShellOutcome::Detached(info) = outcome else {
        panic!("the command outran its grace and was demoted");
    };

    let deadline = Instant::now() + Duration::from_secs(30);
    let completion = loop {
        match receiver.try_recv() {
            Ok(crate::detached::DetachedReport::Completed(completion)) => break completion,
            Ok(other) => panic!("unexpected report {other:?}"),
            Err(_) => {
                assert!(Instant::now() < deadline, "no completion");
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    };
    assert!(
        started.elapsed() < Duration::from_secs(12),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(completion.work_id, info.work_id);
    assert_eq!(completion.stalled_after_secs, Some(3));
    assert_eq!(completion.exit_code, 137);
    assert_eq!(completion.resource_limit, None);
    assert_eq!(completion.status(), "error");
    let text = completion.message_text();
    assert!(text.contains(&stall_stop_line(3)), "{text}");
    assert!(text.contains("lifecycle.shell_stall_stop_secs"), "{text}");
    let snapshot = registry.read(&info.work_id).unwrap();
    assert_eq!(snapshot.state, crate::detached::CommandState::Stalled);
    assert_eq!(snapshot.state.as_str(), "stalled");
    let sleep = read_pid(&workdir.path().join("sleep.pid"));
    assert!(process_dead_within(sleep, Duration::from_secs(5)));

    let lines = stalled_lines(&trace);
    assert_eq!(actions(&lines), ["noted", "stopped"], "{lines:#?}");
    assert_eq!(lines[1]["work_id"], info.work_id.as_str());
    assert_eq!(lines[1]["command"], script);
}

// Each of these holds the watch thread back between its kill and its `stopped` line for longer
// than the waiter needs to reap the killed command, so the line is seen only if the caller waits
// for it.

fn delay_stop_write() -> impl Drop {
    crate::race::arm_delay(
        crate::race::point::STALL_STOP_WRITE,
        Duration::from_millis(1500),
    )
}

#[test]
fn a_stopped_line_is_in_the_trace_when_the_stopped_command_returns() {
    let workdir = tempfile::tempdir().unwrap();
    let _sleep = KillPidFileOnDrop(workdir.path().join("sleep.pid"));
    let _delay = delay_stop_write();
    let (enforcement, trace) = watched_enforcement(1, Some(3));
    let started = Instant::now();
    let result = run_bash(
        workdir.path(),
        &enforcement,
        "sleep 30 & echo $! > sleep.pid; wait",
    );
    let elapsed = started.elapsed();
    let lines = stalled_lines(&trace);
    assert_eq!(result.stopped, Some(ForegroundStopReason::Stalled));
    assert_eq!(result.exit_code, 137);
    assert_eq!(actions(&lines), ["noted", "stopped"], "{lines:#?}");
    // The stop at 3 s plus the held-back write.
    assert!(elapsed >= Duration::from_millis(4500), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(15), "{elapsed:?}");
    let sleep = read_pid(&workdir.path().join("sleep.pid"));
    assert!(process_dead_within(sleep, Duration::from_secs(5)));
}

#[test]
fn a_foreground_stop_run_writes_its_stopped_line_before_returning() {
    let workdir = tempfile::tempdir().unwrap();
    let _delay = delay_stop_write();
    let (enforcement, trace) = watched_enforcement(1, Some(2));
    let run = crate::shell::run_shell_until_stopped(
        "bash",
        &["-c", "sleep 30; true"],
        &[],
        &crate::workdir_fs::WorkdirRoot::open(workdir.path()).unwrap(),
        &bash_policy(),
        &enforcement,
        crate::shell::ForegroundStop {
            canceled: crate::cancel::CancelSignal::new(),
            timeout: Duration::from_secs(60),
        },
    )
    .unwrap();
    let lines = stalled_lines(&trace);
    assert_eq!(run.stopped, Some(ForegroundStopReason::Stalled));
    assert_eq!(run.result.exit_code, 137);
    assert_eq!(actions(&lines), ["noted", "stopped"], "{lines:#?}");
}

#[test]
fn a_demoted_stop_writes_its_stopped_line_before_the_completion() {
    let workdir = tempfile::tempdir().unwrap();
    let _sleep = KillPidFileOnDrop(workdir.path().join("sleep.pid"));
    let _delay = delay_stop_write();
    let (enforcement, trace) = watched_enforcement(1, Some(3));
    let (registry, mut receiver) = DetachedRegistry::new();
    let _kill = KillRunningOnDrop(Arc::clone(&registry));
    // `set -m` puts the background `sleep` in a process group of its own.
    let script = "set -m; sleep 30 & echo $! > sleep.pid; wait";
    let outcome = run_shell(
        "bash",
        &["-c", script],
        &[],
        &crate::workdir_fs::WorkdirRoot::open(workdir.path()).unwrap(),
        &bash_policy(),
        &enforcement,
        Some(DetachPolicy {
            task_id: None,
            grace: Some(Duration::from_secs(1)),
            call_limit: None,
            tool_offered: true,
            delivered: true,
            registry: Arc::clone(&registry),
            command: script.to_string(),
            context_id: "ctx_stall_watch_tests".to_string(),
            provenance: None,
            abandoned: None,
            canceled: None,
        }),
    )
    .unwrap();
    let ShellOutcome::Detached(info) = outcome else {
        panic!("the command outran its grace and was demoted");
    };

    let deadline = Instant::now() + Duration::from_secs(30);
    let (completion, lines) = loop {
        match receiver.try_recv() {
            Ok(crate::detached::DetachedReport::Completed(completion)) => {
                break (completion, stalled_lines(&trace));
            }
            Ok(other) => panic!("unexpected report {other:?}"),
            Err(_) => {
                assert!(Instant::now() < deadline, "no completion");
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    };
    assert_eq!(actions(&lines), ["noted", "stopped"], "{lines:#?}");
    assert_eq!(lines[1]["work_id"], info.work_id.as_str());
    assert_eq!(completion.work_id, info.work_id);
    assert_eq!(completion.stalled_after_secs, Some(3));
    assert_eq!(completion.exit_code, 137);
}

#[test]
fn no_stall_setting_starts_no_watcher() {
    let workdir = tempfile::tempdir().unwrap();
    let enforcement = ShellEnforcement::environment_only().with_test_session_dirs();
    assert!(enforcement.stall_watch.is_none());
    let before = watches_started_on_this_thread();
    let result = run_bash(workdir.path(), &enforcement, "sleep 1; true");
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.stopped, None);
    assert_eq!(watches_started_on_this_thread(), before);

    // The counter does count: the same command under a setting starts one watch.
    let (watched, _) = watched_enforcement(5, None);
    run_bash(workdir.path(), &watched, "true");
    assert_eq!(watches_started_on_this_thread(), before + 1);
}
